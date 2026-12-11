//! A key file, and the disk it opens.

use dome_engine::devices::virtio_blk::{BlockBackend, MemoryBackend};
use dome_engine::disk_crypto::{DATA_START, Header, Sealed, format, unseal};
use dome_engine::key::Pair;

#[test]
fn a_key_file_round_trips() {
    let pair = Pair::generate();
    let text = pair.to_text();

    let read = Pair::from_text(&text).expect("a key file reads back");

    // Both halves have to survive the file, because a disk is sealed to both.
    assert_eq!(read.public().x25519, pair.public().x25519);
    assert_eq!(read.public().ml_kem, pair.public().ml_kem);
}

#[test]
fn a_file_that_is_not_a_key_is_refused() {
    assert!(Pair::from_text("hello").is_err());
    assert!(Pair::from_text("dome-key-v2\nnothex\n").is_err());
    assert!(
        Pair::from_text("dome-key-v2\n00\n00\n").is_err(),
        "a short key is not a key"
    );
}

#[test]
fn a_disk_is_opened_by_its_own_key_and_no_other() {
    let owner = Pair::generate();
    let stranger = Pair::generate();

    let mut media = MemoryBackend::new(DATA_START + 8 * 4096);
    let header = format(&mut media, &[42u8; 32], &owner.public(), None).expect("formatted");

    let mut raw = vec![0u8; header.to_bytes().len()];
    assert!(media.read_at(0, &mut raw));
    let parsed = Header::from_bytes(&raw).expect("parsed");

    let opened = unseal(&parsed, &owner).expect("the owner opens it");
    assert_eq!(opened, [42u8; 32]);

    assert!(
        unseal(&parsed, &stranger).is_err(),
        "a stranger's key must not open the disk"
    );

    // And the disk writes through once opened.
    let mut disk = Sealed::new(media, opened);
    assert!(disk.write_at(0, b"sealed at rest"));
}
