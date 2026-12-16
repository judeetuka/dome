//! Sentinel stream framing refusals.
//!
//! These tests feed a socketpair a hostile header or a frame that ends early and assert the
//! host refuses it with a typed error instead of panicking or waiting for a payload.

use std::io::Write;
use std::os::unix::net::UnixStream;
use std::sync::mpsc;
use std::time::Duration;

use dome_guest_agent::protocol::{HEADER, MAX_PAYLOAD, ProtocolError, Type};
use dome_supervisor::sentinel::{SentinelError, SentinelHost, SentinelState};

#[test]
fn a_length_above_the_limit_is_refused_before_a_payload_is_read() {
    let (host_end, mut guest_end) = UnixStream::pair().expect("socketpair");
    host_end
        .set_read_timeout(Some(Duration::from_millis(250)))
        .expect("read timeout");

    let declared = MAX_PAYLOAD + 1;
    let (release, wait) = mpsc::channel::<()>();
    let guest = std::thread::spawn(move || {
        let mut header = [0u8; HEADER];
        header[..2].copy_from_slice(&Type::Heartbeat.number().to_le_bytes());
        header[2..].copy_from_slice(&declared.to_le_bytes());
        guest_end.write_all(&header).expect("write header");
        guest_end.flush().expect("flush");
        // Hold the socket open with no payload. A reader that allocated or waited for the
        // payload would hit the read timeout instead of refusing the header.
        let _ = wait.recv();
    });

    let mut host = SentinelHost::new(host_end);
    let error = host.receive().expect_err("oversized length is refused");
    match &error {
        SentinelError::Protocol(ProtocolError::PayloadTooLarge(length)) => {
            assert_eq!(*length, declared);
        }
        other => panic!("unexpected error: {other:?}"),
    }
    assert_eq!(host.state(), SentinelState::Silent);
    release.send(()).expect("release guest");
    guest.join().expect("guest thread");
}

#[test]
fn a_truncated_header_is_refused_without_panicking() {
    let (host_end, mut guest_end) = UnixStream::pair().expect("socketpair");
    let guest = std::thread::spawn(move || {
        guest_end.write_all(&[1, 0, 8]).expect("partial header");
        guest_end.flush().expect("flush");
    });

    let mut host = SentinelHost::new(host_end);
    let error = host.receive().expect_err("truncated header");
    guest.join().expect("guest thread");
    match error {
        SentinelError::Protocol(ProtocolError::Truncated(count)) => assert_eq!(count, 3),
        other => panic!("unexpected error: {other:?}"),
    }
}

#[test]
fn a_truncated_payload_is_refused_without_panicking() {
    let (host_end, mut guest_end) = UnixStream::pair().expect("socketpair");
    let guest = std::thread::spawn(move || {
        let mut header = [0u8; HEADER];
        header[..2].copy_from_slice(&Type::Heartbeat.number().to_le_bytes());
        header[2..].copy_from_slice(&8u32.to_le_bytes());
        guest_end.write_all(&header).expect("write header");
        guest_end
            .write_all(&[1, 2, 3])
            .expect("write short payload");
        guest_end.flush().expect("flush");
    });

    let mut host = SentinelHost::new(host_end);
    let error = host.receive().expect_err("truncated payload");
    guest.join().expect("guest thread");
    match error {
        SentinelError::Protocol(ProtocolError::ShortPayload { expected, actual }) => {
            assert_eq!(expected, 8);
            assert_eq!(actual, 3);
        }
        other => panic!("unexpected error: {other:?}"),
    }
}

#[test]
fn a_malformed_frame_is_refused_without_panicking() {
    let (host_end, mut guest_end) = UnixStream::pair().expect("socketpair");
    let guest = std::thread::spawn(move || {
        // A heartbeat carries eight bytes; four is the wrong payload for the type.
        let mut frame = [0u8; HEADER + 4];
        frame[..2].copy_from_slice(&Type::Heartbeat.number().to_le_bytes());
        frame[2..6].copy_from_slice(&4u32.to_le_bytes());
        guest_end.write_all(&frame).expect("write malformed frame");
        guest_end.flush().expect("flush");
    });

    let mut host = SentinelHost::new(host_end);
    let error = host.receive().expect_err("malformed frame");
    guest.join().expect("guest thread");
    match error {
        SentinelError::Protocol(ProtocolError::WrongLength {
            kind,
            expected,
            actual,
        }) => {
            assert_eq!(kind, Type::Heartbeat);
            assert_eq!(expected, 8);
            assert_eq!(actual, 4);
        }
        other => panic!("unexpected error: {other:?}"),
    }
}
