//! A fake host over a UnixStream pair drives the guest side of the sentinel.

use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use dome_guest_agent::SentinelCapability;
use dome_guest_agent::freeze::Filesystems;
use dome_guest_agent::protocol::{self, Message, ProtocolError};
use dome_guest_agent::sentinel::{Outcome, Sentinel, SentinelError};

const WAIT: Duration = Duration::from_secs(5);

/// What the session asked the filesystems to do, in order.
type Calls = Arc<Mutex<Vec<&'static str>>>;

#[derive(Clone)]
struct FakeFilesystems {
    calls: Calls,
    freeze: Result<String, String>,
}

impl FakeFilesystems {
    fn returning(freeze: Result<&str, &str>) -> (Self, Calls) {
        let calls: Calls = Arc::new(Mutex::new(Vec::new()));
        let freeze = freeze.map(str::to_owned).map_err(str::to_owned);
        (
            Self {
                calls: Arc::clone(&calls),
                freeze,
            },
            calls,
        )
    }

    fn frozen() -> (Self, Calls) {
        Self::returning(Ok("synced; froze /data"))
    }
}

impl Filesystems for FakeFilesystems {
    fn sync(&mut self) {
        self.calls.lock().expect("calls lock").push("sync");
    }

    fn freeze_mount(&mut self) -> Result<String, String> {
        self.calls.lock().expect("calls lock").push("freeze");
        self.freeze.clone()
    }
}

struct Session {
    host: UnixStream,
    done: Receiver<Result<Outcome, SentinelError>>,
    thread: JoinHandle<()>,
}

impl Session {
    fn start(interval: Duration, mut filesystems: FakeFilesystems) -> Self {
        let (host, guest) = UnixStream::pair().expect("a UnixStream pair");
        host.set_read_timeout(Some(WAIT)).expect("read timeout");
        let guest_writer = guest.try_clone().expect("a second handle on the guest end");
        let (done_tx, done) = mpsc::channel();

        let thread = std::thread::spawn(move || {
            let sentinel = Sentinel::new(interval);
            let outcome = sentinel.run(guest, guest_writer, &mut filesystems);
            let _ = done_tx.send(outcome);
        });

        Self { host, done, thread }
    }

    fn announce(&mut self) -> Message {
        read_message(&mut self.host)
    }

    fn send(&mut self, message: &Message) {
        self.host
            .write_all(&protocol::encode(message))
            .expect("send to the sentinel");
        self.host.flush().expect("flush");
    }

    fn send_raw(&mut self, bytes: &[u8]) {
        self.host.write_all(bytes).expect("send raw bytes");
        self.host.flush().expect("flush");
    }

    fn finish(self) -> Result<Outcome, SentinelError> {
        let outcome = self.done.recv_timeout(WAIT).expect("the session ended");
        self.thread
            .join()
            .expect("the session thread did not panic");
        outcome
    }
}

fn read_frame(stream: &mut UnixStream) -> Vec<u8> {
    let mut header = [0u8; protocol::HEADER];
    stream.read_exact(&mut header).expect("a frame header");
    let length = u32::from_le_bytes([header[2], header[3], header[4], header[5]]) as usize;
    let mut frame = Vec::with_capacity(protocol::HEADER + length);
    frame.extend_from_slice(&header);
    frame.resize(protocol::HEADER + length, 0);
    stream
        .read_exact(&mut frame[protocol::HEADER..])
        .expect("a frame payload");
    frame
}

fn read_message(stream: &mut UnixStream) -> Message {
    protocol::decode(&read_frame(stream)).expect("a valid frame from the sentinel")
}

fn expected_announce() -> Message {
    Message::CapabilityAnnounce {
        protocol_version: 1,
        capabilities: SentinelCapability::FilesystemFreeze.bit(),
        name: "dome-sentinel".to_owned(),
    }
}

#[test]
fn announce_reports_the_sentinel_name_version_and_capabilities_when_it_starts() {
    // Given a fake host connected to a sentinel.
    let (filesystems, _) = FakeFilesystems::frozen();
    let mut session = Session::start(Duration::from_secs(60), filesystems);

    // When the sentinel starts.
    let announce = session.announce();

    // Then it says what it is and the one capability it actually implements.
    assert_eq!(announce, expected_announce());

    session.send(&Message::ShutdownRequest { grace_seconds: 0 });
    assert_eq!(
        session.finish().expect("shutdown ends the session"),
        Outcome::Shutdown { grace_seconds: 0 }
    );
}

#[test]
fn heartbeats_rise_by_one_each_interval() {
    // Given a sentinel whose heartbeat interval is short enough to observe.
    let (filesystems, _) = FakeFilesystems::frozen();
    let mut session = Session::start(Duration::from_millis(5), filesystems);
    session.announce();

    // When the host reads the next two messages.
    let first = read_message(&mut session.host);
    let second = read_message(&mut session.host);

    // Then they are heartbeats with rising sequence numbers.
    assert_eq!(first, Message::Heartbeat { seq: 1 });
    assert_eq!(second, Message::Heartbeat { seq: 2 });

    session.send(&Message::ShutdownRequest { grace_seconds: 0 });
    assert!(session.finish().is_ok());
}

#[test]
fn a_freeze_request_for_id_7_is_answered_with_complete_for_id_7() {
    // Given a sentinel with filesystems that can freeze.
    let (filesystems, calls) = FakeFilesystems::frozen();
    let mut session = Session::start(Duration::from_secs(60), filesystems);
    session.announce();

    // When the host asks it to freeze.
    session.send(&Message::FreezeRequest { id: 7 });

    // Then it flushes and freezes, and the answer repeats the id.
    assert_eq!(
        read_message(&mut session.host),
        Message::FreezeComplete {
            id: 7,
            ok: true,
            detail: "synced; froze /data".to_owned(),
        }
    );
    assert_eq!(&*calls.lock().expect("calls lock"), &["sync", "freeze"]);

    session.send(&Message::ShutdownRequest { grace_seconds: 0 });
    assert!(session.finish().is_ok());
}

#[test]
fn a_failed_freeze_is_reported_as_not_ok() {
    let (filesystems, _) =
        FakeFilesystems::returning(Err("could not freeze /data: permission denied"));
    let mut session = Session::start(Duration::from_secs(60), filesystems);
    session.announce();

    session.send(&Message::FreezeRequest { id: 3 });

    assert_eq!(
        read_message(&mut session.host),
        Message::FreezeComplete {
            id: 3,
            ok: false,
            detail: "could not freeze /data: permission denied".to_owned(),
        }
    );

    session.send(&Message::ShutdownRequest { grace_seconds: 0 });
    assert!(session.finish().is_ok());
}

#[test]
fn a_shutdown_request_ends_the_session_after_syncing() {
    // Given a sentinel with filesystems to flush.
    let (filesystems, calls) = FakeFilesystems::frozen();
    let mut session = Session::start(Duration::from_secs(60), filesystems);
    session.announce();

    // When the host asks it to shut down with a grace period.
    session.send(&Message::ShutdownRequest { grace_seconds: 30 });
    let Session { host, done, thread } = session;
    let outcome = done.recv_timeout(WAIT).expect("the session ended");
    thread.join().expect("the session thread did not panic");

    // Then the session ends, the host connection closes, and the filesystems were synced.
    assert_eq!(
        outcome.expect("shutdown ends the session"),
        Outcome::Shutdown { grace_seconds: 30 }
    );
    assert_eq!(&*calls.lock().expect("calls lock"), &["sync"]);
    let mut host = host;
    let mut byte = [0u8; 1];
    assert_eq!(
        host.read(&mut byte).expect("the host end reads EOF"),
        0,
        "the sentinel closed its end of the connection"
    );
}

#[test]
fn a_closed_host_ends_the_session_cleanly() {
    let (filesystems, calls) = FakeFilesystems::frozen();
    let mut session = Session::start(Duration::from_secs(60), filesystems);
    session.announce();
    let Session { host, done, thread } = session;
    drop(host);

    let outcome = done.recv_timeout(WAIT).expect("the session ended");
    thread.join().expect("the session thread did not panic");

    assert_eq!(
        outcome.expect("a closed host is a clean end"),
        Outcome::Closed
    );
    assert!(calls.lock().expect("calls lock").is_empty());
}

#[test]
fn a_malformed_frame_is_refused_without_panicking() {
    let (filesystems, _) = FakeFilesystems::frozen();
    let mut session = Session::start(Duration::from_secs(60), filesystems);
    session.announce();

    let mut frame = protocol::encode(&Message::Heartbeat { seq: 0 });
    frame[0..2].copy_from_slice(&999u16.to_le_bytes());
    session.send_raw(&frame);

    let outcome = session.finish();
    assert!(
        matches!(
            &outcome,
            Err(SentinelError::Protocol(ProtocolError::UnknownType(999)))
        ),
        "the session refused the frame with {outcome:?}"
    );
}

#[test]
fn an_oversized_length_is_refused_before_a_payload_is_read() {
    let (filesystems, _) = FakeFilesystems::frozen();
    let mut session = Session::start(Duration::from_secs(60), filesystems);
    session.announce();

    let mut header = [0u8; protocol::HEADER];
    header[0..2].copy_from_slice(&1u16.to_le_bytes());
    header[2..6].copy_from_slice(&(protocol::MAX_PAYLOAD + 1).to_le_bytes());
    session.send_raw(&header);

    let outcome = session.finish();
    assert!(
        matches!(&outcome, Err(SentinelError::Protocol(ProtocolError::PayloadTooLarge(length))) if *length == protocol::MAX_PAYLOAD + 1),
        "the session refused the oversized length with {outcome:?}"
    );
}
