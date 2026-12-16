//! A sealed disk, and the things that must not open it.

use dome_engine::devices::virtio_blk::{BlockBackend, MemoryBackend};
use dome_engine::disk_crypto::{DATA_START, Header, Sealed, format, is_sealed, unseal};
use dome_engine::key::Pair;

fn sealed_disk() -> (Sealed<MemoryBackend>, Pair) {
    let pair = Pair::generate();
    let data_key = [7u8; 32];

    let mut inner = MemoryBackend::new(DATA_START + 8 * 4096);
    format(&mut inner, &data_key, &pair.public(), None).expect("formatted");

    // The header as written, parsed back: what a reopened image has to work with.
    let mut raw = vec![0u8; 4096];
    assert!(inner.read_at(0, &mut raw));
    let parsed = Header::from_bytes(&raw).expect("parsed");
    let recovered = unseal(&parsed, &pair).expect("unsealed");
    assert_eq!(recovered, data_key, "the key survives the header");

    (Sealed::new(inner, recovered), pair)
}

#[test]
fn what_is_written_can_be_read_back() {
    let (mut disk, _) = sealed_disk();

    assert!(disk.write_at(0, b"inside the chamber"));
    assert!(disk.write_at(4000, b"across two units"));

    let mut first = [0u8; 18];
    assert!(disk.read_at(0, &mut first));
    assert_eq!(&first, b"inside the chamber");

    let mut second = [0u8; 16];
    assert!(disk.read_at(4000, &mut second));
    assert_eq!(&second, b"across two units");
}

#[test]
fn the_media_does_not_contain_what_was_written() {
    let pair = Pair::generate();
    let data_key = [7u8; 32];

    let mut media = MemoryBackend::new(DATA_START + 4096);
    format(&mut media, &data_key, &pair.public(), None).expect("formatted");

    {
        let mut disk = Sealed::new(&mut media, data_key);
        assert!(disk.write_at(0, b"a secret worth keeping"));
    }

    let mut raw = vec![0u8; DATA_START as usize + 4096];
    assert!(media.read_at(0, &mut raw));

    let needle = b"a secret worth keeping";
    assert!(
        !raw.windows(needle.len()).any(|window| window == needle),
        "the plaintext is on the media"
    );
}

#[test]
fn the_wrong_key_does_not_open_the_disk() {
    let owner = Pair::generate();
    let stranger = Pair::generate();

    let data_key = [9u8; 32];
    let header = dome_engine::disk_crypto::seal(&data_key, &owner.public()).expect("sealed");

    let error = unseal(&header, &stranger).expect_err("another key must not open it");
    assert!(error.contains("does not open"), "{error}");

    assert_eq!(unseal(&header, &owner).expect("opened"), data_key);
}

#[test]
fn a_corrupted_wrap_is_refused_rather_than_decrypted() {
    let owner = Pair::generate();
    let mut header = dome_engine::disk_crypto::seal(&[3u8; 32], &owner.public()).expect("sealed");

    // One byte of the wrapped key is enough: an AEAD checks before it says anything.
    header.wrapped[0] ^= 0xff;

    assert!(
        unseal(&header, &owner).is_err(),
        "tampering must not decrypt"
    );
}

#[test]
fn a_corrupted_post_quantum_half_is_refused() {
    let owner = Pair::generate();
    let mut header = dome_engine::disk_crypto::seal(&[3u8; 32], &owner.public()).expect("sealed");

    // The hybrid means the classical half alone is not enough: damage the lattice half and the disk
    // still does not open, which is the property being bought.
    let last = header.kem.len() - 1;
    header.kem[last] ^= 0xff;

    assert!(
        unseal(&header, &owner).is_err(),
        "the post-quantum half matters"
    );
}

#[test]
fn a_header_round_trips_and_a_foreign_file_is_refused() {
    let owner = Pair::generate();
    let header = dome_engine::disk_crypto::seal(&[1u8; 32], &owner.public()).expect("sealed");

    let parsed = Header::from_bytes(&header.to_bytes()).expect("parsed");
    assert_eq!(parsed, header);
    assert_eq!(parsed.suite, 2, "the hybrid suite");

    assert!(Header::from_bytes(b"not a disk at all").is_err());
}

#[test]
fn a_sealed_file_is_recognised_by_its_magic() {
    let dir = std::env::temp_dir().join(format!("dome-disk-sealed-magic-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("scratch");

    let pair = Pair::generate();
    let mut media = MemoryBackend::new(DATA_START + 4096);
    format(&mut media, &[1u8; 32], &pair.public(), None).expect("formatted");

    let path = dir.join("disk.sealed");
    std::fs::write(&path, media.contents()).expect("write");

    assert!(is_sealed(&path));

    let plain = dir.join("disk.img");
    std::fs::write(&plain, b"just a file").expect("write");
    assert!(!is_sealed(&plain));

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_disk_bound_to_a_chamber_opens_only_in_that_chamber() {
    let owner = Pair::generate();
    let here = [0x11u8; 32];
    let elsewhere = [0x22u8; 32];

    let mut media = MemoryBackend::new(DATA_START + 4096);
    format(&mut media, &[5u8; 32], &owner.public(), Some(here)).expect("formatted");

    let mut raw = vec![0u8; 4096];
    assert!(media.read_at(0, &mut raw));
    let parsed = Header::from_bytes(&raw).expect("parsed");

    assert_eq!(
        parsed.measurement,
        Some(here),
        "the header names its chamber"
    );

    // The right key in the right chamber opens it.
    assert_eq!(
        dome_engine::disk_crypto::unseal_in(&parsed, &owner, Some(here)).expect("opened"),
        [5u8; 32]
    );

    // The right key in another chamber does not.
    let error = dome_engine::disk_crypto::unseal_in(&parsed, &owner, Some(elsewhere))
        .expect_err("another chamber must not open it");
    assert!(error.contains("another chamber"), "{error}");

    // And neither does a chamber with no measurement at all.
    assert!(
        dome_engine::disk_crypto::unseal_in(&parsed, &owner, None).is_err(),
        "a chamber that cannot say what it is must not open a bound disk"
    );
}
