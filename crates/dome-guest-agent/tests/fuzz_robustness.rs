//! Deterministic robustness tests for the sentinel protocol frame decoder.
//!
//! These feed malformed frames through `protocol::decode` without adding a fuzzing
//! dependency. A fixed-seed LCG gives repeatable pseudo-random inputs; every call is wrapped
//! so a panic fails with the bytes that triggered it. Malformed frames are asserted to return
//! `Err`, and the only other property asserted is that decoding never panics.

use std::panic::{AssertUnwindSafe, catch_unwind};

use dome_guest_agent::protocol::{HEADER, MAX_PAYLOAD, Message, ProtocolError, decode, encode};

const ITERATIONS: usize = 3_000;

struct Lcg(u64);

impl Lcg {
    const fn new(seed: u64) -> Self {
        Self(seed)
    }

    fn next_u32(&mut self) -> u32 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (self.0 >> 32) as u32
    }

    fn below(&mut self, bound: usize) -> usize {
        if bound <= 1 {
            0
        } else {
            self.next_u32() as usize % bound
        }
    }

    fn byte(&mut self) -> u8 {
        (self.next_u32() >> 24) as u8
    }

    fn bytes(&mut self, len: usize) -> Vec<u8> {
        (0..len).map(|_| self.byte()).collect()
    }
}

fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut text = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        text.push(DIGITS[(byte >> 4) as usize] as char);
        text.push(DIGITS[(byte & 0x0f) as usize] as char);
    }
    text
}

fn without_panic(bytes: &[u8]) -> Result<Message, ProtocolError> {
    match catch_unwind(AssertUnwindSafe(|| decode(bytes))) {
        Ok(result) => result,
        Err(_) => panic!("protocol::decode panicked on frame {}", hex(bytes)),
    }
}

fn sample_messages() -> Vec<Message> {
    vec![
        Message::Heartbeat { seq: 0 },
        Message::Heartbeat { seq: u64::MAX },
        Message::FreezeRequest { id: 7 },
        Message::FreezeComplete {
            id: 7,
            ok: true,
            detail: "synced /data".to_owned(),
        },
        Message::FreezeComplete {
            id: 8,
            ok: false,
            detail: String::new(),
        },
        Message::ResizeRequest {
            columns: 80,
            rows: 24,
        },
        Message::ShutdownRequest { grace_seconds: 30 },
        Message::CapabilityAnnounce {
            protocol_version: 1,
            capabilities: 0b1011,
            name: "dome-sentinel".to_owned(),
        },
    ]
}

fn header(kind: u16, length: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity(HEADER);
    out.extend_from_slice(&kind.to_le_bytes());
    out.extend_from_slice(&length.to_le_bytes());
    out
}

#[test]
fn truncated_frame_prefixes_are_rejected_without_panicking() {
    for message in sample_messages() {
        let frame = encode(&message);
        for keep in 0..frame.len() {
            let result = without_panic(&frame[..keep]);
            assert!(
                result.is_err(),
                "prefix of {keep} bytes of a valid {message:?} frame decoded: {result:?}"
            );
        }
    }
}

#[test]
fn bit_flipped_and_random_frames_never_panic() {
    let frames: Vec<Vec<u8>> = sample_messages().iter().map(encode).collect();
    let mut rng = Lcg::new(0x5EED_0056_0000_0001);

    for _ in 0..ITERATIONS {
        let mut bytes = frames[rng.below(frames.len())].clone();
        let flips = 1 + rng.below(4);
        for _ in 0..flips {
            let index = rng.below(bytes.len());
            let bit = rng.below(8);
            bytes[index] ^= 1u8 << bit;
        }
        // A flip can land in payload data and leave a valid message, so this only
        // requires that decoding does not panic.
        let _ = without_panic(&bytes);
    }

    for _ in 0..ITERATIONS {
        let len = rng.below(300);
        let bytes = rng.bytes(len);
        let _ = without_panic(&bytes);
    }
}

#[test]
fn bad_lengths_types_and_flags_are_rejected_without_panicking() {
    let mut cases: Vec<Vec<u8>> = Vec::new();

    // Every known type with a zero-length payload, and unknown type numbers.
    for kind in 1u16..=6 {
        cases.push(header(kind, 0));
    }
    for kind in [0u16, 7, 42, 999, u16::MAX] {
        cases.push(header(kind, 0));
    }

    // Declared payload lengths above the protocol ceiling, and the ceiling with no payload.
    for length in [MAX_PAYLOAD + 1, u32::MAX, MAX_PAYLOAD] {
        cases.push(header(1, length));
    }

    // A complete frame followed by trailing bytes.
    let mut trailing = encode(&Message::FreezeRequest { id: 1 });
    trailing.push(0);
    cases.push(trailing);

    // FreezeComplete claiming a 65535-byte detail that is not there.
    let mut freeze = header(3, 7);
    freeze.extend_from_slice(&1u32.to_le_bytes());
    freeze.push(1);
    freeze.extend_from_slice(&u16::MAX.to_le_bytes());
    cases.push(freeze);

    // CapabilityAnnounce claiming a 65535-byte name that is not there.
    let mut announce = header(6, 8);
    announce.extend_from_slice(&1u16.to_le_bytes());
    announce.extend_from_slice(&0u32.to_le_bytes());
    announce.extend_from_slice(&u16::MAX.to_le_bytes());
    cases.push(announce);

    // Every flag byte outside 0 and 1 is refused.
    for flag in 2u8..=u8::MAX {
        let mut frame = header(3, 7);
        frame.extend_from_slice(&0u32.to_le_bytes());
        frame.push(flag);
        frame.extend_from_slice(&0u16.to_le_bytes());
        cases.push(frame);
    }

    for bytes in &cases {
        let result = without_panic(bytes);
        assert!(
            result.is_err(),
            "malformed frame decoded: {result:?} ({bytes:?})"
        );
    }
}
