//! Host-side sentinel handler.
//!
//! # Trust model
//!
//! **Sentinel telemetry is useful but not authoritative. A compromised chamber can lie.**
//!
//! Every frame this module reads comes from inside the chamber and is untrusted input.
//! Heartbeats are a liveness hint, a freeze answer is a hint that the guest believes it has
//! flushed its disks, and resize or shutdown requests are requests the caller may follow
//! only under the host's own policy. None of it is evidence:
//!
//! - the host never frees a resource because a chamber said it was done,
//! - the host never grants a capability because a chamber asked,
//! - the host never skips a check because a chamber promised.
//!
//! Nothing here makes a security or resource decision. Enforcement is the host's own limits
//! over memory, CPU, devices and time; the advisory state below is for reporting and for
//! deciding where to look, never for deciding whether a chamber may run.
//!
//! The carrier is any duplex byte stream. virtio-vsock is the first transport and a
//! virtio-serial port is the fallback for hypervisors without vsock, so nothing here names a
//! transport. Frames come from [`dome_guest_agent::protocol`]; a declared payload length is
//! checked against [`MAX_PAYLOAD`] before the reader allocates its buffer.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{Read, Write};
use std::time::{Duration, Instant};

use dome_guest_agent::protocol::{HEADER, MAX_PAYLOAD, Message, ProtocolError, decode, encode};
use thiserror::Error;

/// Time without a heartbeat after which the advisory state becomes unhealthy.
pub const DEFAULT_HEARTBEAT_TIMEOUT: Duration = Duration::from_secs(5);

/// Why talking to the sentinel stream failed.
#[derive(Debug, Error)]
pub enum SentinelError {
    /// The peer closed the stream between frames.
    #[error("the sentinel stream closed")]
    Closed,
    /// A frame was not valid for the protocol.
    #[error(transparent)]
    Protocol(#[from] ProtocolError),
    /// The stream itself failed.
    #[error("sentinel stream io failed: {0}")]
    Io(#[from] std::io::Error),
}

/// Advisory liveness of the sentinel peer.
///
/// Reported alongside a chamber's real state and never used to decide it.
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum SentinelState {
    /// No heartbeat has arrived yet and the initial window has not passed.
    Silent,
    /// A heartbeat arrived within the liveness window.
    Alive,
    /// No heartbeat arrived within the liveness window.
    Unhealthy,
}

/// What the guest claimed about a correlated freeze request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FreezeOutcome {
    /// Whether the guest says it locked its file systems.
    pub ok: bool,
    /// The guest's own explanation.
    pub detail: String,
}

/// A received message as advisory information for the caller.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SentinelEvent {
    /// Liveness hint; refreshes the heartbeat clock.
    Heartbeat {
        /// Guest counter.
        seq: u64,
    },
    /// Answer to a freeze request, with the id it claims to answer.
    FreezeComplete {
        /// Request id the guest is answering.
        id: u32,
        /// Whether the guest claims it froze.
        ok: bool,
        /// The guest's explanation.
        detail: String,
    },
    /// Advisory request to change the display size.
    ResizeRequest {
        /// Requested columns.
        columns: u16,
        /// Requested rows.
        rows: u16,
    },
    /// Advisory request to stop.
    ShutdownRequest {
        /// Grace the guest asks for.
        grace_seconds: u16,
    },
    /// What the guest claims it supports; never used to grant anything.
    CapabilityAnnounce {
        /// Claimed protocol version.
        protocol_version: u16,
        /// Claimed capability bits.
        capabilities: u32,
        /// Claimed guest name.
        name: String,
    },
    /// A message that is only meaningful from host to guest.
    Unexpected {
        /// The frame the guest sent anyway.
        message: Message,
    },
}

/// Host side of the sentinel conversation over any duplex byte stream.
pub struct SentinelHost<S> {
    stream: S,
    timeout: Duration,
    opened_at: Instant,
    last_heartbeat: Option<Instant>,
    now: Box<dyn Fn() -> Instant + Send>,
    pending_freezes: BTreeSet<u32>,
    freeze_outcomes: BTreeMap<u32, FreezeOutcome>,
    advisory_events: Vec<SentinelEvent>,
}

impl<S: Read + Write> SentinelHost<S> {
    /// Wrap a stream, using the default five second liveness window.
    pub fn new(stream: S) -> Self {
        Self::with_timeout(stream, DEFAULT_HEARTBEAT_TIMEOUT)
    }

    /// Wrap a stream with an explicit liveness window.
    pub fn with_timeout(stream: S, timeout: Duration) -> Self {
        Self::with_clock(stream, timeout, Instant::now)
    }

    /// Wrap a stream with an explicit liveness window and clock.
    ///
    /// Tests inject a clock so liveness can be checked without sleeping.
    pub fn with_clock<C>(stream: S, timeout: Duration, now: C) -> Self
    where
        C: Fn() -> Instant + Send + 'static,
    {
        Self {
            stream,
            timeout,
            opened_at: now(),
            last_heartbeat: None,
            now: Box::new(now),
            pending_freezes: BTreeSet::new(),
            freeze_outcomes: BTreeMap::new(),
            advisory_events: Vec::new(),
        }
    }

    /// Send one message to the guest.
    pub fn send(&mut self, message: &Message) -> Result<(), SentinelError> {
        self.stream.write_all(&encode(message))?;
        self.stream.flush()?;
        Ok(())
    }

    /// Send `FreezeRequest { id }` and remember that its answer is expected.
    pub fn send_freeze_request(&mut self, id: u32) -> Result<(), SentinelError> {
        self.send(&Message::FreezeRequest { id })?;
        self.pending_freezes.insert(id);
        Ok(())
    }

    /// Read one frame and fold it into advisory state.
    pub fn receive(&mut self) -> Result<SentinelEvent, SentinelError> {
        let message = self.read_frame()?;
        Ok(self.observe(message))
    }

    /// The advisory liveness state, computed from the last heartbeat.
    pub fn state(&self) -> SentinelState {
        let since = self.last_heartbeat.unwrap_or(self.opened_at);
        let elapsed = (self.now)().saturating_duration_since(since);
        if elapsed >= self.timeout {
            SentinelState::Unhealthy
        } else if self.last_heartbeat.is_some() {
            SentinelState::Alive
        } else {
            SentinelState::Silent
        }
    }

    /// Whether the advisory liveness state is unhealthy.
    pub fn is_unhealthy(&self) -> bool {
        self.state() == SentinelState::Unhealthy
    }

    /// Whether a freeze request with `id` is still unanswered.
    pub fn is_freeze_pending(&self, id: u32) -> bool {
        self.pending_freezes.contains(&id)
    }

    /// The claimed outcome of a freeze request answered with this id.
    pub fn freeze_outcome(&self, id: u32) -> Option<&FreezeOutcome> {
        self.freeze_outcomes.get(&id)
    }

    /// Resize and shutdown requests recorded in arrival order.
    pub fn advisory_events(&self) -> &[SentinelEvent] {
        &self.advisory_events
    }

    /// Take recorded advisory requests, leaving the list empty.
    pub fn take_advisory_events(&mut self) -> Vec<SentinelEvent> {
        std::mem::take(&mut self.advisory_events)
    }

    fn read_frame(&mut self) -> Result<Message, SentinelError> {
        let mut header = [0u8; HEADER];
        let mut filled = 0;
        while filled < HEADER {
            match self.stream.read(&mut header[filled..]) {
                Ok(0) if filled == 0 => return Err(SentinelError::Closed),
                Ok(0) => return Err(ProtocolError::Truncated(filled).into()),
                Ok(count) => filled += count,
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
                Err(error) => return Err(error.into()),
            }
        }

        let length = u32::from_le_bytes([header[2], header[3], header[4], header[5]]);
        // Check the limit before allocating: a hostile header must not choose the buffer size.
        if length > MAX_PAYLOAD {
            return Err(ProtocolError::PayloadTooLarge(length).into());
        }

        let payload_len = length as usize;
        let mut frame = Vec::with_capacity(HEADER + payload_len);
        frame.extend_from_slice(&header);
        frame.resize(HEADER + payload_len, 0);

        let mut filled = 0;
        while filled < payload_len {
            match self.stream.read(&mut frame[HEADER + filled..]) {
                Ok(0) => {
                    return Err(ProtocolError::ShortPayload {
                        expected: length,
                        actual: filled,
                    }
                    .into());
                }
                Ok(count) => filled += count,
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
                Err(error) => return Err(error.into()),
            }
        }

        Ok(decode(&frame)?)
    }

    fn observe(&mut self, message: Message) -> SentinelEvent {
        match message {
            Message::Heartbeat { seq } => {
                let now = (self.now)();
                self.last_heartbeat = Some(now);
                SentinelEvent::Heartbeat { seq }
            }
            Message::FreezeRequest { id } => SentinelEvent::Unexpected {
                message: Message::FreezeRequest { id },
            },
            Message::FreezeComplete { id, ok, detail } => {
                if self.pending_freezes.remove(&id) {
                    self.freeze_outcomes.insert(
                        id,
                        FreezeOutcome {
                            ok,
                            detail: detail.clone(),
                        },
                    );
                }
                SentinelEvent::FreezeComplete { id, ok, detail }
            }
            Message::ResizeRequest { columns, rows } => {
                let event = SentinelEvent::ResizeRequest { columns, rows };
                self.advisory_events.push(event.clone());
                event
            }
            Message::ShutdownRequest { grace_seconds } => {
                let event = SentinelEvent::ShutdownRequest { grace_seconds };
                self.advisory_events.push(event.clone());
                event
            }
            Message::CapabilityAnnounce {
                protocol_version,
                capabilities,
                name,
            } => SentinelEvent::CapabilityAnnounce {
                protocol_version,
                capabilities,
                name,
            },
        }
    }
}
