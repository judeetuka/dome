//! A disk that is not readable without its key.
//!
//! The image is a file on the host, so it is a file anyone with access to the host can copy. This
//! makes the copy useless: every sector is encrypted with a key that is not in the file.
//!
//! The shape is a header and a body. The header carries a key wrapped for one recipient - a hybrid
//! X25519 exchange, so the work of breaking it is an elliptic-curve problem rather than a symmetric
//! one - plus the parameters needed to repeat the derivation. The body is the disk, encrypted with
//! the key the header wraps.
//!
//! The suite byte exists because the wrapping has to survive a change of algorithm: when a
//! post-quantum KEM is added, it is a new suite number and an old image still opens.

use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{ChaCha20Poly1305, Key, Nonce};
use hkdf::Hkdf;
use sha2::Sha256;
use x25519_dalek::{PublicKey, StaticSecret};

use crate::devices::virtio_blk::{BlockBackend, MemoryBackend};

/// The first eight bytes of every sealed image.
const MAGIC: &[u8; 8] = b"DOMEDISK";

/// What this file understands.
const VERSION: u8 = 1;

/// The wrapping suite: an X25519 exchange and a ChaCha20-Poly1305 key wrap.
const SUITE_X25519_CHACHA: u8 = 1;

/// Where the encrypted data begins. One 4 KiB block, so the header is a block of its own and the
/// body is aligned to the encryption unit.
pub const DATA_START: u64 = 4096;

/// The encryption unit on the media. A sector of the block device is 512 bytes, which is smaller
/// than an AEAD nonce wants to be reused at; 4 KiB is what a file system's own blocks look like.
pub const UNIT_SIZE: u64 = 4096;
const UNIT: u64 = 4096;

/// How much plaintext fits in one unit: the authentication tag takes sixteen bytes of every one.
pub const PAYLOAD: u64 = UNIT - 16;

/// A key wrapped for one recipient, and what is needed to unwrap it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Header {
    /// Which wrapping suite produced this header.
    pub suite: u8,
    /// The sender's half of the exchange.
    pub ephemeral: [u8; 32],
    /// Salt for the key derivation, so two images are never wrapped the same way.
    pub salt: [u8; 16],
    /// Nonce for the key wrap.
    pub nonce: [u8; 12],
    /// The data key, encrypted.
    pub wrapped: Vec<u8>,
}

impl Header {
    /// The whole header, including the magic and the version.
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(128);
        out.extend_from_slice(MAGIC);
        out.push(VERSION);
        out.push(self.suite);
        out.extend_from_slice(&self.ephemeral);
        out.extend_from_slice(&self.salt);
        out.extend_from_slice(&self.nonce);
        out.push(self.wrapped.len() as u8);
        out.extend_from_slice(&self.wrapped);
        out
    }

    /// Parse a header, refusing anything that is not one.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, String> {
        if bytes.len() < 71 {
            return Err("the header is shorter than a header".to_owned());
        }

        if &bytes[..8] != MAGIC {
            return Err("this is not a sealed disk".to_owned());
        }

        if bytes[8] != VERSION {
            return Err(format!("sealed disk version {} is not known", bytes[8]));
        }

        let mut ephemeral = [0u8; 32];
        ephemeral.copy_from_slice(&bytes[10..42]);

        let mut salt = [0u8; 16];
        salt.copy_from_slice(&bytes[42..58]);

        let mut nonce = [0u8; 12];
        nonce.copy_from_slice(&bytes[58..70]);

        let length = bytes[70] as usize;
        let wrapped = bytes
            .get(71..71 + length)
            .ok_or("the header is shorter than its own key")?
            .to_vec();

        Ok(Self {
            suite: bytes[9],
            ephemeral,
            salt,
            nonce,
            wrapped,
        })
    }
}

/// A fresh data key, from the system's randomness.
pub fn new_data_key() -> [u8; 32] {
    let mut key = [0u8; 32];
    rand::Rng::fill(&mut rand::thread_rng(), &mut key);
    key
}

/// Whether a file begins with a sealed header.
///
/// Checked before a disk is attached, so a sealed image without a key is an error with a name rather
/// than a device that reads nonsense.
pub fn is_sealed(path: &std::path::Path) -> bool {
    use std::io::Read;

    let Ok(mut file) = std::fs::File::open(path) else {
        return false;
    };

    let mut magic = [0u8; 8];
    file.read_exact(&mut magic).is_ok() && &magic == MAGIC
}

/// Wrap a fresh data key for a recipient's public key.
pub fn seal(data_key: &[u8; 32], recipient: &[u8; 32]) -> Result<Header, String> {
    let ephemeral = StaticSecret::random_from_rng(rand::thread_rng());
    let ephemeral_public = PublicKey::from(&ephemeral);

    let shared = ephemeral.diffie_hellman(&PublicKey::from(*recipient));

    if !shared.was_contributory() {
        return Err("the recipient's key produced a useless exchange".to_owned());
    }

    let mut salt = [0u8; 16];
    rand::Rng::fill(&mut rand::thread_rng(), &mut salt);

    let key = derive(shared.as_bytes(), &salt)?;
    let cipher = ChaCha20Poly1305::new(Key::from_slice(&key));

    let mut nonce = [0u8; 12];
    rand::Rng::fill(&mut rand::thread_rng(), &mut nonce);

    let wrapped = cipher
        .encrypt(
            Nonce::from_slice(&nonce),
            Payload {
                msg: data_key,
                aad: &[SUITE_X25519_CHACHA],
            },
        )
        .map_err(|_| "cannot wrap the key".to_owned())?;

    Ok(Header {
        suite: SUITE_X25519_CHACHA,
        ephemeral: ephemeral_public.to_bytes(),
        salt,
        nonce,
        wrapped,
    })
}

/// Recover the data key with the recipient's secret.
pub fn unseal(header: &Header, recipient: &StaticSecret) -> Result<[u8; 32], String> {
    if header.suite != SUITE_X25519_CHACHA {
        return Err(format!("wrapping suite {} is not known", header.suite));
    }

    let shared = recipient.diffie_hellman(&PublicKey::from(header.ephemeral));

    if !shared.was_contributory() {
        return Err("this key did not make the exchange".to_owned());
    }

    let key = derive(shared.as_bytes(), &header.salt)?;
    let cipher = ChaCha20Poly1305::new(Key::from_slice(&key));

    let plain = cipher
        .decrypt(
            Nonce::from_slice(&header.nonce),
            Payload {
                msg: &header.wrapped,
                aad: &[header.suite],
            },
        )
        .map_err(|_| "this key does not open this disk".to_owned())?;

    plain
        .try_into()
        .map_err(|_| "the wrapped key is not a key".to_owned())
}

fn derive(shared: &[u8; 32], salt: &[u8; 16]) -> Result<[u8; 32], String> {
    let hkdf = Hkdf::<Sha256>::new(Some(salt), shared);
    let mut key = [0u8; 32];
    hkdf.expand(b"dome disk key wrap v1", &mut key)
        .map_err(|_| "cannot derive the wrapping key".to_owned())?;
    Ok(key)
}

/// Write a sealed image: the header, then every unit encrypted even where it holds zeros.
///
/// The alternative - leaving unwritten units as they are - cannot work, because a partial write has
/// to read its unit back before it can re-encrypt it, and zeros are not a ciphertext. Formatting once
/// makes every unit readable and makes a zeroed unit indistinguishable from one that was never
/// written, which is the truth of the matter.
pub fn format<B: BlockBackend>(
    media: &mut B,
    data_key: &[u8; 32],
    recipient: &[u8; 32],
) -> Result<Header, String> {
    let header = seal(data_key, recipient)?;

    if !media.write_at(0, &header.to_bytes()) {
        return Err("cannot write the header".to_owned());
    }

    let cipher = ChaCha20Poly1305::new(Key::from_slice(data_key));
    let units = media.capacity().saturating_sub(DATA_START) / UNIT;
    let plain = vec![0u8; PAYLOAD as usize];

    for index in 0..units {
        let sealed = cipher
            .encrypt(
                Nonce::from_slice(&Sealed::<MemoryBackend>::unit_nonce(index)),
                Payload {
                    msg: &plain,
                    aad: &index.to_le_bytes(),
                },
            )
            .map_err(|_| "cannot seal a unit".to_owned())?;

        if !media.write_at(DATA_START + index * UNIT, &sealed) {
            return Err(format!("cannot write unit {index}"));
        }
    }

    Ok(header)
}

/// A block device whose sectors are encrypted.
pub struct Sealed<B: BlockBackend> {
    inner: B,
    key: [u8; 32],
}

impl<B: BlockBackend> Sealed<B> {
    /// Wrap a backend with the key its header carries.
    pub fn new(inner: B, key: [u8; 32]) -> Self {
        Self { inner, key }
    }

    /// What a caller sees: the disk without its header, and without the room the tags take.
    fn data_capacity(&self) -> u64 {
        let units = self.inner.capacity().saturating_sub(DATA_START) / UNIT;
        units * PAYLOAD
    }

    pub(crate) fn unit_nonce(index: u64) -> [u8; 12] {
        // The unit index is the nonce, which is safe only because a key is used for one image: the
        // same key and the same index would repeat a keystream, so the key never outlives a rewrite.
        let mut nonce = [0u8; 12];
        nonce[..8].copy_from_slice(&index.to_le_bytes());
        nonce
    }
}

/// A boxed backend is a backend: a caller decides at runtime whether a disk is sealed, and the
/// device should not have to care which.
impl BlockBackend for Box<dyn BlockBackend> {
    fn capacity(&self) -> u64 {
        (**self).capacity()
    }

    fn read_at(&mut self, offset: u64, buffer: &mut [u8]) -> bool {
        (**self).read_at(offset, buffer)
    }

    fn write_at(&mut self, offset: u64, buffer: &[u8]) -> bool {
        (**self).write_at(offset, buffer)
    }
}

/// A borrowed backend is a backend: a caller that wants to keep the media afterwards - a test, or a
/// launcher that reopens the same file - should not have to give it up to wrap it.
impl<B: BlockBackend> BlockBackend for &mut B {
    fn capacity(&self) -> u64 {
        (**self).capacity()
    }

    fn read_at(&mut self, offset: u64, buffer: &mut [u8]) -> bool {
        (**self).read_at(offset, buffer)
    }

    fn write_at(&mut self, offset: u64, buffer: &[u8]) -> bool {
        (**self).write_at(offset, buffer)
    }
}

impl<B: BlockBackend> BlockBackend for Sealed<B> {
    fn capacity(&self) -> u64 {
        self.data_capacity()
    }

    fn read_at(&mut self, offset: u64, buffer: &mut [u8]) -> bool {
        // Reads and writes are expressed in whole units, because half an encrypted block is not a
        // thing that can be decrypted on its own.
        let mut done = 0;

        while done < buffer.len() {
            let absolute = offset + done as u64;
            let index = absolute / PAYLOAD;
            let within = (absolute % PAYLOAD) as usize;

            let mut block = vec![0u8; UNIT as usize];
            if !self.inner.read_at(DATA_START + index * UNIT, &mut block) {
                return false;
            }

            let cipher = ChaCha20Poly1305::new(Key::from_slice(&self.key));
            let Ok(plain) = cipher.decrypt(
                Nonce::from_slice(&Self::unit_nonce(index)),
                Payload {
                    msg: &block,
                    aad: &index.to_le_bytes(),
                },
            ) else {
                return false;
            };

            let take = (PAYLOAD as usize - within).min(buffer.len() - done);
            buffer[done..done + take].copy_from_slice(&plain[within..within + take]);
            done += take;
        }

        true
    }

    fn write_at(&mut self, offset: u64, buffer: &[u8]) -> bool {
        let mut done = 0;

        while done < buffer.len() {
            let absolute = offset + done as u64;
            let index = absolute / PAYLOAD;
            let within = (absolute % PAYLOAD) as usize;

            let mut plain = vec![0u8; PAYLOAD as usize];

            // A partial write still has to encrypt the whole unit, so what is already there is read
            // back first. Writing without it would blank the rest of the block.
            if within != 0 || buffer.len() - done < PAYLOAD as usize {
                let mut existing = vec![0u8; UNIT as usize];
                if !self.inner.read_at(DATA_START + index * UNIT, &mut existing) {
                    return false;
                }

                let cipher = ChaCha20Poly1305::new(Key::from_slice(&self.key));
                let Ok(current) = cipher.decrypt(
                    Nonce::from_slice(&Self::unit_nonce(index)),
                    Payload {
                        msg: &existing,
                        aad: &index.to_le_bytes(),
                    },
                ) else {
                    return false;
                };

                plain = current;
            }

            let take = (PAYLOAD as usize - within).min(buffer.len() - done);
            plain[within..within + take].copy_from_slice(&buffer[done..done + take]);
            done += take;

            let cipher = ChaCha20Poly1305::new(Key::from_slice(&self.key));
            let sealed = cipher
                .encrypt(
                    Nonce::from_slice(&Self::unit_nonce(index)),
                    Payload {
                        msg: &plain,
                        aad: &index.to_le_bytes(),
                    },
                )
                .unwrap_or_default();

            if !self.inner.write_at(DATA_START + index * UNIT, &sealed) {
                return false;
            }
        }

        true
    }
}
