//! A sealed disk, and the things that must not open it.

use dome_engine::devices::virtio_blk::{BlockBackend, MemoryBackend};
use dome_engine::disk_crypto::{DATA_START, Header, Sealed, seal, unseal};
use x25519_dalek::StaticSecret;

fn keypair() -> (StaticSecret, [u8; 32]) {
    let secret = StaticSecret::random_from_rng(rand::thread_rng());
    let public = x25519_dalek::PublicKey::from(&secret).to_bytes();
    (secret, public)
}

fn sealed_disk() -> (Sealed<MemoryBackend>, StaticSecret) {
    let (secret, public) = keypair();
    let data_key = [7u8; 32];

    let header = seal(&data_key, &public).expect("sealed");

    let mut inner = MemoryBackend::new(DATA_START + 4 * 4096);
    dome_engine::disk_crypto::format(&mut inner, &data_key, &public).expect("formatted");

    // The header, as it was written, parsed back: that is what a reopened image has to work with.
    let mut raw = vec![0u8; header.to_bytes().len()];
    assert!(inner.read_at(0, &mut raw));
    let parsed = Header::from_bytes(&raw).expect("parsed");
    let recovered = unseal(&parsed, &secret).expect("unsealed");
    assert_eq!(recovered, data_key, "the key survives the header");

    (Sealed::new(inner, recovered), secret)
}

#[test]
fn what_is_written_can_be_read_back() {
    let (mut disk, _) = sealed_disk();

    assert!(disk.write_at(0, b"inside the chamber"));
    assert!(disk.write_at(4090, b"across two units"));

    let mut first = [0u8; 18];
    assert!(disk.read_at(0, &mut first));
    assert_eq!(&first, b"inside the chamber");

    let mut second = [0u8; 16];
    assert!(disk.read_at(4090, &mut second));
    assert_eq!(&second, b"across two units");
}

#[test]
fn the_media_does_not_contain_what_was_written() {
    // The property that matters: someone who copies the image gets no plaintext.
    let (_secret, public) = keypair();
    let data_key = [7u8; 32];

    let mut media = MemoryBackend::new(DATA_START + 4096);
    dome_engine::disk_crypto::format(&mut media, &data_key, &public).expect("formatted");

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
    let (secret, public) = keypair();
    let data_key = [9u8; 32];
    let header = seal(&data_key, &public).expect("sealed");

    let (other, _) = keypair();
    let error = unseal(&header, &other).expect_err("another key must not open it");
    assert!(error.contains("does not open"), "{error}");

    // And the right one does.
    assert_eq!(unseal(&header, &secret).expect("opened"), data_key);
}

#[test]
fn a_corrupted_sector_is_refused_rather_than_decrypted() {
    let (secret, public) = keypair();
    let data_key = [3u8; 32];
    let mut header = seal(&data_key, &public).expect("sealed");

    // One byte of the wrapped key is enough: an AEAD checks before it says anything.
    header.wrapped[0] ^= 0xff;

    assert!(
        unseal(&header, &secret).is_err(),
        "tampering must not decrypt"
    );
}

#[test]
fn a_header_round_trips_and_a_foreign_file_is_refused() {
    let (_, public) = keypair();
    let header = seal(&[1u8; 32], &public).expect("sealed");

    let parsed = Header::from_bytes(&header.to_bytes()).expect("parsed");
    assert_eq!(parsed, header);

    assert!(Header::from_bytes(b"not a disk at all").is_err());
}
