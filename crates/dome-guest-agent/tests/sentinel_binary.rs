//! The `dome-sentinel` binary over its stdio transport.

use std::io::{BufReader, Read, Write};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use dome_guest_agent::SentinelCapability;
use dome_guest_agent::protocol::{self, Message};

const BIN: &str = env!("CARGO_BIN_EXE_dome-sentinel");
const WAIT: Duration = Duration::from_secs(10);

fn read_frame(reader: &mut impl Read) -> Option<Vec<u8>> {
    let mut header = [0u8; protocol::HEADER];
    reader.read_exact(&mut header).ok()?;
    let length = u32::from_le_bytes([header[2], header[3], header[4], header[5]]) as usize;
    let mut frame = Vec::with_capacity(protocol::HEADER + length);
    frame.extend_from_slice(&header);
    frame.resize(protocol::HEADER + length, 0);
    reader.read_exact(&mut frame[protocol::HEADER..]).ok()?;
    Some(frame)
}

#[test]
fn the_binary_speaks_the_protocol_over_stdio_and_exits_after_shutdown() {
    // Given the built sentinel running on stdin/stdout.
    let mut child = Command::new(BIN)
        .args(["--transport", "stdio", "--interval-ms", "20"])
        .env_remove("DOME_SENTINEL_VSOCK_PORT")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn dome-sentinel");

    let mut input = child.stdin.take().expect("stdin pipe");
    let stdout = child.stdout.take().expect("stdout pipe");
    let (frames_tx, frames_rx) = mpsc::channel();
    let reader = std::thread::spawn(move || {
        let mut stdout = BufReader::new(stdout);
        while let Some(frame) = read_frame(&mut stdout) {
            if frames_tx.send(frame).is_err() {
                break;
            }
        }
    });

    // When it starts, the first frame is the announcement.
    let announce = frames_rx
        .recv_timeout(WAIT)
        .expect("the sentinel announces itself");
    assert_eq!(
        protocol::decode(&announce).expect("a valid announce"),
        Message::CapabilityAnnounce {
            protocol_version: 1,
            capabilities: SentinelCapability::FilesystemFreeze.bit(),
            name: "dome-sentinel".to_owned(),
        }
    );

    // Then a heartbeat arrives on the interval the flag asked for.
    let heartbeat = frames_rx
        .recv_timeout(WAIT)
        .expect("the sentinel heartbeats");
    assert_eq!(
        protocol::decode(&heartbeat).expect("a valid heartbeat"),
        Message::Heartbeat { seq: 1 }
    );

    // When the host asks for shutdown, the binary flushes its answer and exits zero.
    input
        .write_all(&protocol::encode(&Message::ShutdownRequest {
            grace_seconds: 0,
        }))
        .expect("send shutdown");
    input.flush().expect("flush");
    drop(input);

    let output = child.wait_with_output().expect("wait for dome-sentinel");
    assert!(
        output.status.success(),
        "a clean shutdown exits zero: {}\n{}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    reader.join().expect("stdout reader thread");
}

#[test]
fn an_unknown_transport_is_rejected_with_a_clear_error() {
    let output = Command::new(BIN)
        .args(["--transport", "serial"])
        .env_remove("DOME_SENTINEL_VSOCK_PORT")
        .output()
        .expect("run dome-sentinel");

    assert!(!output.status.success(), "a bad transport is refused");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("unknown transport `serial`"),
        "the error names the bad value: {stderr}"
    );
}
