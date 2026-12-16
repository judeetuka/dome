//! Deterministic robustness tests for the .dome structural parsers and reader framing.
//!
//! These feed malformed bytes through the public header, manifest, bundle and container
//! entry points without adding a fuzzing dependency. A fixed-seed LCG supplies repeatable
//! pseudo-random bytes and bit-flipped valid fixtures; every call is wrapped so a panic fails
//! with the offending input. Malformed inputs are asserted to return `Err`; random or mutated
//! bytes that happen to be valid are allowed to parse and only have to avoid panicking.

use std::panic::{AssertUnwindSafe, catch_unwind};

use dome_core::{FoundationName, StorageSize};
use dome_image::FoundationFormat;
use dome_image::bundle::Bundle;
use dome_image::format::{HEADER_PREFIX_LEN, NONCE_LEN, SUITE_CLASSICAL, SUITE_HYBRID, TAG_LEN};
use dome_image::header::DomeHeader;
use dome_image::manifest::{decode_manifest, encode_manifest};
use dome_image::reader::read_container;

const ITERATIONS: usize = 2_500;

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

fn without_panic<T>(what: &str, bytes: &[u8], run: impl FnOnce() -> T) -> T {
    match catch_unwind(AssertUnwindSafe(run)) {
        Ok(result) => result,
        Err(_) => panic!("{what} panicked on bytes {}", hex(bytes)),
    }
}

fn valid_header_bytes() -> Vec<u8> {
    DomeHeader::with_suite(TAG_LEN as u32, [7u8; NONCE_LEN], SUITE_CLASSICAL).write()
}

fn valid_manifest_bytes() -> Vec<u8> {
    let name = FoundationName::new("dome/alpine:3.20").expect("valid name");
    let size = StorageSize::from_mib(2048).expect("valid size");
    encode_manifest(
        &name,
        FoundationFormat::DomeFoundation,
        size,
        "/var/lib/dome/foundations/alpine.img",
    )
    .expect("manifest encodes")
}

fn valid_bundle_bytes() -> Vec<u8> {
    let mut bundle = Bundle::new();
    bundle
        .set("format", b"dome-export-v1".to_vec())
        .expect("valid section");
    bundle
        .set("payload", b"bytes".to_vec())
        .expect("valid section");
    bundle.encode()
}

#[test]
fn truncated_header_manifest_and_bundle_prefixes_are_rejected_without_panicking() {
    let header = valid_header_bytes();
    assert_eq!(header.len(), HEADER_PREFIX_LEN);

    for keep in 0..HEADER_PREFIX_LEN {
        let bytes = &header[..keep];
        let result = without_panic("DomeHeader::parse", bytes, || DomeHeader::parse(bytes));
        assert!(
            result.is_err(),
            "header prefix of {keep} bytes decoded: {result:?}"
        );
    }

    let manifest = valid_manifest_bytes();
    for keep in 0..manifest.len() {
        let bytes = &manifest[..keep];
        let result = without_panic("decode_manifest", bytes, || decode_manifest(bytes));
        assert!(
            result.is_err(),
            "manifest prefix of {keep} bytes decoded: {result:?}"
        );
    }

    let bundle = valid_bundle_bytes();
    for keep in 0..bundle.len() {
        let bytes = &bundle[..keep];
        let result = without_panic("Bundle::decode", bytes, || Bundle::decode(bytes));
        assert!(
            result.is_err(),
            "bundle prefix of {keep} bytes decoded: {result:?}"
        );
    }
}

#[test]
fn bit_flipped_and_random_bytes_never_panic_across_structural_decoders() {
    let seeds = [
        valid_header_bytes(),
        valid_manifest_bytes(),
        valid_bundle_bytes(),
    ];
    let mut rng = Lcg::new(0x5EED_0056_0000_0003);

    for _ in 0..ITERATIONS {
        let mut bytes = seeds[rng.below(seeds.len())].clone();
        let flips = 1 + rng.below(4);
        for _ in 0..flips {
            let index = rng.below(bytes.len());
            let bit = rng.below(8);
            bytes[index] ^= 1u8 << bit;
        }
        // A flip can leave a structurally valid value, so only no-panic is asserted.
        let _ = without_panic("DomeHeader::parse", &bytes, || DomeHeader::parse(&bytes));
        let _ = without_panic("decode_manifest", &bytes, || decode_manifest(&bytes));
        let _ = without_panic("Bundle::decode", &bytes, || Bundle::decode(&bytes));
    }

    for _ in 0..ITERATIONS {
        let len = rng.below(300);
        let bytes = rng.bytes(len);
        let _ = without_panic("DomeHeader::parse", &bytes, || DomeHeader::parse(&bytes));
        let _ = without_panic("decode_manifest", &bytes, || decode_manifest(&bytes));
        let _ = without_panic("Bundle::decode", &bytes, || Bundle::decode(&bytes));
    }
}

#[test]
fn bad_lengths_and_extreme_counts_are_rejected_without_panicking() {
    for manifest_length in 0..TAG_LEN as u32 {
        let mut bytes = valid_header_bytes();
        bytes[8..12].copy_from_slice(&manifest_length.to_le_bytes());
        let result = without_panic("DomeHeader::parse", &bytes, || DomeHeader::parse(&bytes));
        assert!(
            result.is_err(),
            "manifest length {manifest_length} was accepted"
        );
    }

    let manifest_cases: Vec<Vec<u8>> = vec![
        Vec::new(),
        vec![0xff, 0xff],
        vec![1, 0, b'a'],
        vec![1, 0, b'a', 0],
        vec![1, 0, b'a', 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
        vec![2, 0, 0xff, 0xfe],
        vec![1, 0, b'a', 1, 1, 0, 0, 0, 0, 0, 0, 0, 0xff, 0xff],
    ];
    for bytes in &manifest_cases {
        let result = without_panic("decode_manifest", bytes, || decode_manifest(bytes));
        assert!(
            result.is_err(),
            "malformed manifest decoded: {result:?} ({bytes:?})"
        );
    }

    let bundle_cases: Vec<Vec<u8>> = vec![
        Vec::new(),
        vec![0xff, 0xff, 0xff, 0xff],
        vec![1, 0, 0, 0],
        vec![1, 0, 0, 0, 0xff, 0xff],
        vec![1, 0, 0, 0, 1, 0, 0xff],
        vec![1, 0, 0, 0, 1, 0, b'/', 0, 0, 0, 0, 0, 0, 0, 0],
        vec![
            1, 0, 0, 0, 1, 0, b'a', 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
        ],
        vec![1, 0, 0, 0, 1, 0, b'a', 8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
        vec![2, 0, 0, 0, 1, 0, b'a', 0, 0, 0, 0, 0, 0, 0, 0],
    ];
    for bytes in &bundle_cases {
        let result = without_panic("Bundle::decode", bytes, || Bundle::decode(bytes));
        assert!(
            result.is_err(),
            "malformed bundle decoded: {result:?} ({bytes:?})"
        );
    }
}

#[test]
fn container_reader_rejects_malformed_or_unauthenticated_bytes_without_panicking() {
    let key = [0u8; 32];
    let public = [0u8; 32];
    let header = valid_header_bytes();

    for keep in 0..HEADER_PREFIX_LEN {
        let bytes = &header[..keep];
        let result = without_panic("read_container", bytes, || {
            read_container(bytes, &key, &public)
        });
        assert!(
            result.is_err(),
            "truncated container prefix of {keep} bytes decoded"
        );
    }

    // Header with a footer one byte short: the footer length comes from the suite.
    let mut truncated_footer = header.clone();
    truncated_footer.resize(HEADER_PREFIX_LEN + 64 - 1, 0);
    let result = without_panic("read_container", &truncated_footer, || {
        read_container(&truncated_footer, &key, &public)
    });
    assert!(result.is_err(), "container with truncated footer decoded");

    // Header, body and signature are all present but the signature is zeros.
    let mut unauthenticated = header.clone();
    unauthenticated.resize(HEADER_PREFIX_LEN + TAG_LEN + 4 + 64, 0);
    let result = without_panic("read_container", &unauthenticated, || {
        read_container(&unauthenticated, &key, &public)
    });
    assert!(result.is_err(), "container with invalid signature decoded");

    // A huge declared manifest length is not trusted before authentication.
    let mut huge = header.clone();
    huge[8..12].copy_from_slice(&u32::MAX.to_le_bytes());
    huge.resize(HEADER_PREFIX_LEN + 64, 0);
    let result = without_panic("read_container", &huge, || {
        read_container(&huge, &key, &public)
    });
    assert!(
        result.is_err(),
        "container with huge manifest length decoded"
    );

    // Suite 2 framed with enough bytes for its hybrid footer is refused by the suite-1 reader.
    let suite_header = DomeHeader::with_suite(TAG_LEN as u32, [0u8; NONCE_LEN], SUITE_HYBRID);
    let mut suite2 = vec![0u8; HEADER_PREFIX_LEN + 16 + 4 + 64 + 3309];
    suite2[..HEADER_PREFIX_LEN].copy_from_slice(&suite_header.write());
    let result = without_panic("read_container", &suite2, || {
        read_container(&suite2, &key, &public)
    });
    assert!(
        result.is_err(),
        "suite-2 container was opened by the suite-1 reader"
    );

    // Random malformed bytes: no panic at the top-level reader either.
    let mut rng = Lcg::new(0x5EED_0056_0000_0004);
    for _ in 0..500 {
        let len = rng.below(300);
        let bytes = rng.bytes(len);
        let _ = without_panic("read_container", &bytes, || {
            read_container(&bytes, &key, &public)
        });
    }
}
