//! Host-side sentinel handler tests.
//!
//! A socketpair and a thread stand in for the guest. The clock is injected so liveness
//! expires without sleeping.

use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use dome_guest_agent::protocol::{self, HEADER, MAX_PAYLOAD, Message};
use dome_supervisor::sentinel::{
    DEFAULT_HEARTBEAT_TIMEOUT, FreezeOutcome, SentinelEvent, SentinelHost, SentinelState,
};

type FakeClock = Arc<Mutex<Instant>>;

fn fake_clock() -> (FakeClock, impl Fn() -> Instant + Send + 'static) {
    let clock = Arc::new(Mutex::new(Instant::now()));
    let reader = Arc::clone(&clock);
    (clock, move || *reader.lock().expect("clock"))
}

fn advance(clock: &FakeClock, by: Duration) {
    let mut now = clock.lock().expect("clock");
    *now += by;
}

fn read_message(stream: &mut UnixStream) -> Message {
    let mut header = [0u8; HEADER];
    stream.read_exact(&mut header).expect("frame header");
    let length = u32::from_le_bytes([header[2], header[3], header[4], header[5]]);
    assert!(length <= MAX_PAYLOAD, "the guest read an oversized length");
    let mut frame = header.to_vec();
    frame.resize(HEADER + length as usize, 0);
    stream
        .read_exact(&mut frame[HEADER..])
        .expect("frame payload");
    protocol::decode(&frame).expect("a valid frame")
}

#[test]
fn a_heartbeat_is_alive_until_the_default_timeout_passes() {
    let (host_end, mut guest_end) = UnixStream::pair().expect("socketpair");
    let (clock, now) = fake_clock();

    let guest = std::thread::spawn(move || {
        guest_end
            .write_all(&protocol::encode(&Message::Heartbeat { seq: 1 }))
            .expect("write heartbeat");
        guest_end.flush().expect("flush");
    });

    let mut host = SentinelHost::with_clock(host_end, DEFAULT_HEARTBEAT_TIMEOUT, now);
    assert_eq!(host.state(), SentinelState::Silent);
    assert!(!host.is_unhealthy());

    let event = host.receive().expect("heartbeat");
    assert_eq!(event, SentinelEvent::Heartbeat { seq: 1 });
    guest.join().expect("guest thread");

    advance(&clock, Duration::from_secs(4));
    assert_eq!(host.state(), SentinelState::Alive);
    assert!(!host.is_unhealthy());

    advance(&clock, Duration::from_secs(2));
    assert_eq!(host.state(), SentinelState::Unhealthy);
    assert!(host.is_unhealthy());
}

#[test]
fn a_later_heartbeat_restarts_the_liveness_window() {
    let (host_end, mut guest_end) = UnixStream::pair().expect("socketpair");
    let (clock, now) = fake_clock();

    let guest = std::thread::spawn(move || {
        for seq in [1, 2] {
            guest_end
                .write_all(&protocol::encode(&Message::Heartbeat { seq }))
                .expect("write heartbeat");
        }
        guest_end.flush().expect("flush");
    });

    let mut host = SentinelHost::with_clock(host_end, DEFAULT_HEARTBEAT_TIMEOUT, now);
    assert_eq!(
        host.receive().expect("first heartbeat"),
        SentinelEvent::Heartbeat { seq: 1 }
    );

    advance(&clock, Duration::from_secs(4));
    assert_eq!(
        host.receive().expect("second heartbeat"),
        SentinelEvent::Heartbeat { seq: 2 }
    );
    guest.join().expect("guest thread");

    advance(&clock, Duration::from_secs(3));
    assert_eq!(host.state(), SentinelState::Alive);
    assert!(!host.is_unhealthy());
}

#[test]
fn a_freeze_request_is_sent_and_matched_to_its_id() {
    let (host_end, mut guest_end) = UnixStream::pair().expect("socketpair");

    let guest = std::thread::spawn(move || {
        assert_eq!(
            read_message(&mut guest_end),
            Message::FreezeRequest { id: 7 }
        );
        guest_end
            .write_all(&protocol::encode(&Message::FreezeComplete {
                id: 7,
                ok: true,
                detail: "frozen".to_owned(),
            }))
            .expect("write freeze complete");
        guest_end.flush().expect("flush");
    });

    let mut host = SentinelHost::new(host_end);
    host.send_freeze_request(7).expect("send freeze request");
    assert!(host.is_freeze_pending(7));
    assert!(host.freeze_outcome(7).is_none());

    let event = host.receive().expect("freeze complete");
    assert_eq!(
        event,
        SentinelEvent::FreezeComplete {
            id: 7,
            ok: true,
            detail: "frozen".to_owned(),
        }
    );
    assert!(!host.is_freeze_pending(7));
    assert_eq!(
        host.freeze_outcome(7),
        Some(&FreezeOutcome {
            ok: true,
            detail: "frozen".to_owned(),
        })
    );
    guest.join().expect("guest thread");
}

#[test]
fn a_freeze_complete_with_another_id_does_not_resolve_the_request() {
    let (host_end, mut guest_end) = UnixStream::pair().expect("socketpair");

    let guest = std::thread::spawn(move || {
        assert_eq!(
            read_message(&mut guest_end),
            Message::FreezeRequest { id: 7 }
        );
        for answer in [
            Message::FreezeComplete {
                id: 8,
                ok: true,
                detail: "wrong".to_owned(),
            },
            Message::FreezeComplete {
                id: 7,
                ok: false,
                detail: "busy".to_owned(),
            },
        ] {
            guest_end
                .write_all(&protocol::encode(&answer))
                .expect("write freeze complete");
        }
        guest_end.flush().expect("flush");
    });

    let mut host = SentinelHost::new(host_end);
    host.send_freeze_request(7).expect("send freeze request");

    let unmatched = host.receive().expect("unmatched freeze complete");
    assert_eq!(
        unmatched,
        SentinelEvent::FreezeComplete {
            id: 8,
            ok: true,
            detail: "wrong".to_owned(),
        }
    );
    assert!(host.is_freeze_pending(7));
    assert!(host.freeze_outcome(7).is_none());
    assert!(host.freeze_outcome(8).is_none());

    let matched = host.receive().expect("matching freeze complete");
    assert_eq!(
        matched,
        SentinelEvent::FreezeComplete {
            id: 7,
            ok: false,
            detail: "busy".to_owned(),
        }
    );
    assert!(!host.is_freeze_pending(7));
    assert_eq!(
        host.freeze_outcome(7),
        Some(&FreezeOutcome {
            ok: false,
            detail: "busy".to_owned(),
        })
    );
    guest.join().expect("guest thread");
}

#[test]
fn resize_and_shutdown_requests_are_only_advisory_events() {
    let (host_end, mut guest_end) = UnixStream::pair().expect("socketpair");
    let (clock, now) = fake_clock();

    let guest = std::thread::spawn(move || {
        let messages = [
            Message::ResizeRequest {
                columns: 120,
                rows: 40,
            },
            Message::ShutdownRequest { grace_seconds: 3 },
            Message::CapabilityAnnounce {
                protocol_version: 99,
                capabilities: u32::MAX,
                name: "trust-me".to_owned(),
            },
        ];
        for message in messages {
            guest_end
                .write_all(&protocol::encode(&message))
                .expect("write message");
        }
        guest_end.flush().expect("flush");
    });

    let mut host = SentinelHost::with_clock(host_end, DEFAULT_HEARTBEAT_TIMEOUT, now);

    assert_eq!(
        host.receive().expect("resize"),
        SentinelEvent::ResizeRequest {
            columns: 120,
            rows: 40,
        }
    );
    assert_eq!(
        host.receive().expect("shutdown"),
        SentinelEvent::ShutdownRequest { grace_seconds: 3 }
    );
    assert_eq!(
        host.receive().expect("capability announce"),
        SentinelEvent::CapabilityAnnounce {
            protocol_version: 99,
            capabilities: u32::MAX,
            name: "trust-me".to_owned(),
        }
    );
    guest.join().expect("guest thread");

    // Advisory traffic did not make the sentinel alive, finish a freeze, or grant anything.
    assert_eq!(host.state(), SentinelState::Silent);
    assert_eq!(
        host.take_advisory_events(),
        vec![
            SentinelEvent::ResizeRequest {
                columns: 120,
                rows: 40,
            },
            SentinelEvent::ShutdownRequest { grace_seconds: 3 },
        ]
    );
    assert!(host.advisory_events().is_empty());
    assert!(!host.is_freeze_pending(7));
    assert!(host.freeze_outcome(7).is_none());

    advance(&clock, DEFAULT_HEARTBEAT_TIMEOUT + Duration::from_secs(1));
    assert_eq!(host.state(), SentinelState::Unhealthy);
}
