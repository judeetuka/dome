//! The guest side of the sentinel protocol.
//!
//! A sentinel connects to its host, announces what it is, then listens. It sends a heartbeat every
//! interval, answers freeze requests, and stops on a shutdown request. Nothing here decides a
//! security question: the host treats every message as a hint (see `docs/sentinel.md`).
//!
//! # Shutdown
//!
//! `ShutdownRequest { grace_seconds }` makes the sentinel flush every filesystem with `sync(2)`,
//! stop its heartbeat, close the connection and return [`Outcome::Shutdown`]. It does not sleep for
//! `grace_seconds`: that number is the host's budget for the guest to leave, and the sentinel has
//! no processes of its own to stop. The binary then exits with status 0.

use std::io::{self, Read, Write};
use std::sync::Mutex;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::Duration;

use crate::freeze::Filesystems;
use crate::protocol::{self, HEADER, MAX_PAYLOAD, Message, ProtocolError};
use crate::{SentinelCapability, SentinelContract};

/// Version of the sentinel protocol this guest speaks.
pub const PROTOCOL_VERSION: u16 = 1;

/// The name announced to the host.
pub const SENTINEL_NAME: &str = "dome-sentinel";

/// The host port the sentinel connects to unless told otherwise.
pub const DEFAULT_VSOCK_PORT: u32 = 1025;

/// How often heartbeats are sent unless the command line says otherwise.
pub const DEFAULT_INTERVAL_MS: u64 = 1000;

/// The default heartbeat interval.
pub const DEFAULT_INTERVAL: Duration = Duration::from_millis(DEFAULT_INTERVAL_MS);

/// The capabilities this sentinel actually implements.
///
/// Filesystem freeze is the one request it answers; display resize, clipboard sync and seamless
/// window metadata are not implemented by this binary, so it does not claim them.
pub const CAPABILITIES: [SentinelCapability; 1] = [SentinelCapability::FilesystemFreeze];

/// Why the sentinel stopped talking to its host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// The host closed the connection.
    Closed,
    /// The host asked the sentinel to shut down; its filesystems have been synced.
    Shutdown { grace_seconds: u16 },
}

/// A session that could not continue.
#[derive(Debug, thiserror::Error)]
pub enum SentinelError {
    /// The byte stream failed.
    #[error("the sentinel transport failed: {0}")]
    Io(#[from] io::Error),
    /// The host sent a frame this protocol refuses.
    #[error("the host sent a malformed frame: {0}")]
    Protocol(#[from] ProtocolError),
}

/// One guest session over one host connection.
pub struct Sentinel {
    interval: Duration,
}

impl Sentinel {
    /// A sentinel that sends a heartbeat every `interval`.
    pub fn new(interval: Duration) -> Self {
        Self { interval }
    }

    /// Run a session until the host closes the connection or asks for shutdown.
    ///
    /// `reader` and `writer` are the two directions of one byte stream. The session is generic
    /// over them, so tests drive it with a UnixStream pair and the binary uses stdin/stdout or a
    /// vsock socket.
    ///
    /// # Errors
    ///
    /// Returns [`SentinelError::Io`] when the transport fails and [`SentinelError::Protocol`] when
    /// the host sends a frame the protocol refuses, including a payload length above
    /// [`MAX_PAYLOAD`].
    pub fn run<R, W, F>(
        &self,
        mut reader: R,
        writer: W,
        filesystems: &mut F,
    ) -> Result<Outcome, SentinelError>
    where
        R: Read,
        W: Write + Send,
        F: Filesystems,
    {
        let writer = Mutex::new(writer);
        send(&writer, &announcement())?;

        let (stop_tx, stop_rx) = mpsc::channel();
        thread::scope(|scope| {
            let heartbeat = scope.spawn(|| {
                heartbeat_loop(&writer, stop_rx, self.interval);
            });

            let result = self.serve(&mut reader, &writer, filesystems);

            drop(stop_tx);
            let _ = heartbeat.join();
            result
        })
    }

    fn serve<R, W, F>(
        &self,
        reader: &mut R,
        writer: &Mutex<W>,
        filesystems: &mut F,
    ) -> Result<Outcome, SentinelError>
    where
        R: Read,
        W: Write,
        F: Filesystems,
    {
        loop {
            let Some(frame) = read_frame(reader)? else {
                return Ok(Outcome::Closed);
            };
            let message = protocol::decode(&frame)?;

            match message {
                Message::FreezeRequest { id } => {
                    filesystems.sync();
                    let (ok, detail) = match filesystems.freeze_mount() {
                        Ok(detail) => (true, detail),
                        Err(detail) => (false, detail),
                    };
                    send(writer, &Message::FreezeComplete { id, ok, detail })?;
                }
                Message::ShutdownRequest { grace_seconds } => {
                    filesystems.sync();
                    return Ok(Outcome::Shutdown { grace_seconds });
                }
                Message::Heartbeat { .. }
                | Message::ResizeRequest { .. }
                | Message::FreezeComplete { .. }
                | Message::CapabilityAnnounce { .. } => {
                    // The host's own heartbeat is its business, display resize is not a capability
                    // this sentinel announced, and answers and announcements are messages for the
                    // host rather than requests to the guest. Nothing to do, keep listening.
                }
            }
        }
    }
}

/// The message a sentinel sends first: what it is, what protocol it speaks, and what it can do.
pub fn announcement() -> Message {
    let contract = SentinelContract::new(PROTOCOL_VERSION, CAPABILITIES.to_vec());

    Message::CapabilityAnnounce {
        protocol_version: contract.protocol_version(),
        capabilities: contract.mask(),
        name: SENTINEL_NAME.to_owned(),
    }
}

fn heartbeat_loop<W: Write>(writer: &Mutex<W>, stop: mpsc::Receiver<()>, interval: Duration) {
    let mut seq: u64 = 0;

    loop {
        match stop.recv_timeout(interval) {
            Ok(()) | Err(RecvTimeoutError::Disconnected) => return,
            Err(RecvTimeoutError::Timeout) => {}
        }

        seq = seq.wrapping_add(1);
        if send(writer, &Message::Heartbeat { seq }).is_err() {
            // The host side is gone; the reader sees the same failure or EOF and ends the session.
            return;
        }
    }
}

fn send<W: Write>(writer: &Mutex<W>, message: &Message) -> Result<(), SentinelError> {
    let mut writer = match writer.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    writer.write_all(&protocol::encode(message))?;
    writer.flush()?;
    Ok(())
}

fn read_frame<R: Read>(reader: &mut R) -> Result<Option<Vec<u8>>, SentinelError> {
    let mut header = [0u8; HEADER];

    let mut filled = 0;
    while filled < HEADER {
        match reader.read(&mut header[filled..]) {
            Ok(0) if filled == 0 => return Ok(None),
            Ok(0) => {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "the host closed the connection inside a frame header",
                )
                .into());
            }
            Ok(read) => filled += read,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error.into()),
        }
    }

    let length = u32::from_le_bytes([header[2], header[3], header[4], header[5]]);
    if length > MAX_PAYLOAD {
        return Err(ProtocolError::PayloadTooLarge(length).into());
    }

    let mut frame = Vec::with_capacity(HEADER + length as usize);
    frame.extend_from_slice(&header);
    frame.resize(HEADER + length as usize, 0);
    reader.read_exact(&mut frame[HEADER..])?;

    Ok(Some(frame))
}
