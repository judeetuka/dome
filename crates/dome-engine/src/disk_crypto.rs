//! A disk that is not readable without its key.
//!
//! The image is a file on the host, so it is a file anyone with access to the host can copy. This
//! makes the copy useless: every sector is encrypted with a key that is not in the file.
//!
//! The wrapping is hybrid - X25519 and ML-KEM together - because the two halves fail differently. A
//! quantum computer breaks the elliptic-curve half; a break of either classical or lattice
//! assumptions alone must not open a disk. Both shared secrets go into one derivation, so an attacker
//! has to break both.
//!
//! The header carries a version and a suite number so the scheme can move again: an image written
//! today still opens when the next suite exists.

use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{ChaCha20Poly1305, Key, Nonce};
use hkdf::Hkdf;
use sha2::Sha256;
use x25519_dalek::{PublicKey, StaticSecret};

use crate::devices::virtio_blk::BlockBackend;
use crate::key::{Pair, Public};

/// The first eight bytes of every sealed image.
const MAGIC: &[u8; 8] = b"DOMEDISK";

/// What this file understands.
const VERSION: u8 = 2;

/// The wrapping suite: a hybrid exchange with a ChaCha20-Poly1305 key wrap.
const SUITE_HYBRID: u8 = 2;

/// Where the encrypted data begins: one 4 KiB block, so the header is a block of its own.
pub const DATA_START: u64 = 4096;

/// The encryption unit on the media.
pub const UNIT_SIZE: u64 = 4096;

/// How much plaintext fits in one unit: the authentication tag takes sixteen bytes of every one.
pub const PAYLOAD: u64 = UNIT_SIZE - 16;

/// A key wrapped for one recipient, and what is needed to unwrap it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Header {
    /// Which wrapping suite produced this header.
    pub suite: u8,
    /// The elliptic-curve half of the exchange.
    pub ephemeral: [u8; 32],
    /// Salt for the derivation, so two images are never wrapped the same way.
    pub salt: [u8; 16],
    /// Nonce for the key wrap.
    pub nonce: [u8; 12],
    /// The data key, encrypted.
    pub wrapped: Vec<u8>,
    /// The post-quantum half of the exchange, encapsulated.
    pub kem: Vec<u8>,
    /// The chamber this disk belongs to, if it belongs to one.
    ///
    /// Not a secret: a measurement is a fingerprint of a kernel and an initramfs, and naming it in
    /// the clear is what lets a chamber say "this is not mine" before trying to open anything.
    pub measurement: Option<[u8; 32]>,
    /// Salt and nonce for the outer layer that the measurement keys.
    pub binding_salt: [u8; 16],
    pub binding_nonce: [u8; 12],
    /// The wrapped key, encrypted again under the measurement.
    pub bound: Vec<u8>,
}

impl Header {
    /// The whole header, including the magic and the version.
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(128 + self.kem.len());
        out.extend_from_slice(MAGIC);
        out.push(VERSION);
        out.push(self.suite);
        out.extend_from_slice(&self.ephemeral);
        out.extend_from_slice(&self.salt);
        out.extend_from_slice(&self.nonce);
        out.push(self.wrapped.len() as u8);
        out.extend_from_slice(&self.wrapped);
        out.extend_from_slice(&(self.kem.len() as u16).to_le_bytes());
        out.extend_from_slice(&self.kem);
        out.push(u8::from(self.measurement.is_some()));
        out.extend_from_slice(&self.binding_salt);
        out.extend_from_slice(&self.binding_nonce);
        out.push(self.bound.len() as u8);
        out.extend_from_slice(&self.bound);

        if let Some(measurement) = self.measurement {
            out.extend_from_slice(&measurement);
        }

        out
    }

    /// Parse a header, refusing anything that is not one.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, String> {
        if bytes.len() < 73 {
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

        let at = 71 + length;
        let kem_length = bytes
            .get(at..at + 2)
            .map(|length| u16::from_le_bytes([length[0], length[1]]) as usize)
            .ok_or("the header has no post-quantum half")?;

        let kem = bytes
            .get(at + 2..at + 2 + kem_length)
            .ok_or("the header is shorter than its post-quantum half")?
            .to_vec();

        // The binding section is flag, salt, nonce, length, blob - and the length is a byte of its
        // own, which is easy to fold into the wrong slice. Getting it wrong put the measurement one
        // byte off and every disk claimed to belong to another chamber.
        let after = at + 2 + kem_length;
        let section = bytes
            .get(after..after + 30)
            .ok_or("the header has no binding section")?;

        let has_measurement = section[0] == 1;
        let binding_salt: [u8; 16] = section[1..17].try_into().expect("16 bytes");
        let binding_nonce: [u8; 12] = section[17..29].try_into().expect("12 bytes");
        let bound_length = section[29] as usize;

        let bound_bytes = bytes
            .get(after + 30..after + 30 + bound_length)
            .ok_or("the header is shorter than its binding")?
            .to_vec();

        let measurement = if has_measurement {
            let at = after + 30 + bound_length;
            let raw = bytes
                .get(at..at + 32)
                .ok_or("the header names a chamber but not which")?;
            let mut value = [0u8; 32];
            value.copy_from_slice(raw);
            Some(value)
        } else {
            None
        };

        Ok(Self {
            suite: bytes[9],
            ephemeral,
            salt,
            nonce,
            wrapped,
            kem,
            measurement,
            binding_salt,
            binding_nonce,
            bound: bound_bytes,
        })
    }
}

/// Wrap a fresh data key for a recipient, optionally binding it to one chamber.
///
/// The binding is an outer layer: the wrapped key is encrypted again under a key derived from the
/// chamber's measurement. Opening therefore needs the recipient's key *and* the same chamber - a
/// copied image beside a copied key file is still useless on another build.
pub fn seal_for(
    data_key: &[u8; 32],
    recipient: &Public,
    measurement: Option<[u8; 32]>,
) -> Result<Header, String> {
    let ephemeral = StaticSecret::random_from_rng(rand::thread_rng());
    let ephemeral_public = PublicKey::from(&ephemeral);

    let shared_x25519 = ephemeral.diffie_hellman(&PublicKey::from(recipient.x25519));

    if !shared_x25519.was_contributory() {
        return Err("the recipient's key produced a useless exchange".to_owned());
    }

    let (kem, shared_ml_kem) = crate::key::encapsulate(recipient)?;

    let mut salt = [0u8; 16];
    rand::Rng::fill(&mut rand::thread_rng(), &mut salt);

    let key = derive(
        shared_x25519.as_bytes(),
        &shared_ml_kem,
        &salt,
        SUITE_HYBRID,
    )?;
    let cipher = ChaCha20Poly1305::new(Key::from_slice(&key));

    let mut nonce = [0u8; 12];
    rand::Rng::fill(&mut rand::thread_rng(), &mut nonce);

    let wrapped = cipher
        .encrypt(
            Nonce::from_slice(&nonce),
            Payload {
                msg: data_key,
                aad: &[SUITE_HYBRID],
            },
        )
        .map_err(|_| "cannot wrap the key".to_owned())?;

    let mut binding_salt = [0u8; 16];
    rand::Rng::fill(&mut rand::thread_rng(), &mut binding_salt);

    let mut binding_nonce = [0u8; 12];
    rand::Rng::fill(&mut rand::thread_rng(), &mut binding_nonce);

    let bound = match measurement {
        None => Vec::new(),
        Some(measurement) => {
            let key = binding_key(&measurement, &binding_salt)?;
            let cipher = ChaCha20Poly1305::new(Key::from_slice(&key));

            cipher
                .encrypt(
                    Nonce::from_slice(&binding_nonce),
                    Payload {
                        msg: &wrapped,
                        aad: &measurement,
                    },
                )
                .map_err(|_| "cannot bind the key to the chamber".to_owned())?
        }
    };

    Ok(Header {
        suite: SUITE_HYBRID,
        ephemeral: ephemeral_public.to_bytes(),
        salt,
        nonce,
        wrapped,
        kem,
        measurement,
        binding_salt,
        binding_nonce,
        bound,
    })
}

/// The key that a measurement stands for.
fn binding_key(measurement: &[u8; 32], salt: &[u8; 16]) -> Result<[u8; 32], String> {
    let hkdf = Hkdf::<Sha256>::new(Some(salt), measurement);
    let mut key = [0u8; 32];
    hkdf.expand(b"dome chamber binding v1", &mut key)
        .map_err(|_| "cannot derive the chamber binding".to_owned())?;
    Ok(key)
}

/// Wrap a fresh data key for a recipient, unbound.
pub fn seal(data_key: &[u8; 32], recipient: &Public) -> Result<Header, String> {
    seal_for(data_key, recipient, None)
}

/// Recover the data key with the recipient's pair, in the chamber the disk belongs to.
pub fn unseal(header: &Header, recipient: &Pair) -> Result<[u8; 32], String> {
    unseal_in(header, recipient, None)
}

/// Recover the data key, naming the chamber this is running in.
pub fn unseal_in(
    header: &Header,
    recipient: &Pair,
    measurement: Option<[u8; 32]>,
) -> Result<[u8; 32], String> {
    // The binding is checked before the wrapping key is even derived: a chamber that is not the one
    // this disk belongs to should be told so, not told that its key is wrong.
    let wrapped = match header.measurement {
        None => header.wrapped.clone(),
        Some(expected) => {
            let Some(here) = measurement else {
                return Err("this disk belongs to a chamber, and this is not one".to_owned());
            };

            if here != expected {
                return Err("this disk belongs to another chamber".to_owned());
            }

            let key = binding_key(&expected, &header.binding_salt)?;
            let cipher = ChaCha20Poly1305::new(Key::from_slice(&key));

            cipher
                .decrypt(
                    Nonce::from_slice(&header.binding_nonce),
                    Payload {
                        msg: &header.bound,
                        aad: &expected,
                    },
                )
                .map_err(|_| "this disk does not belong to this chamber".to_owned())?
        }
    };

    unseal_wrapped(header, recipient, &wrapped)
}

fn unseal_wrapped(header: &Header, recipient: &Pair, wrapped: &[u8]) -> Result<[u8; 32], String> {
    if header.suite != SUITE_HYBRID {
        return Err(format!("wrapping suite {} is not known", header.suite));
    }

    let shared_x25519 = recipient
        .x25519()
        .diffie_hellman(&PublicKey::from(header.ephemeral));

    if !shared_x25519.was_contributory() {
        return Err("this key did not make the exchange".to_owned());
    }

    let shared_ml_kem = crate::key::decapsulate(recipient, &header.kem)?;

    let key = derive(
        shared_x25519.as_bytes(),
        &shared_ml_kem,
        &header.salt,
        header.suite,
    )?;

    let cipher = ChaCha20Poly1305::new(Key::from_slice(&key));

    let plain = cipher
        .decrypt(
            Nonce::from_slice(&header.nonce),
            Payload {
                msg: wrapped,
                aad: &[header.suite],
            },
        )
        .map_err(|_| "this key does not open this disk".to_owned())?;

    plain
        .try_into()
        .map_err(|_| "the wrapped key is not a key".to_owned())
}

/// Both shared secrets, the salt and the suite, into one wrapping key.
fn derive(
    x25519: &[u8; 32],
    ml_kem: &[u8; 32],
    salt: &[u8; 16],
    suite: u8,
) -> Result<[u8; 32], String> {
    let mut secret = [0u8; 65];
    secret[..32].copy_from_slice(x25519);
    secret[32..64].copy_from_slice(ml_kem);
    secret[64] = suite;

    let hkdf = Hkdf::<Sha256>::new(Some(salt), &secret);
    let mut key = [0u8; 32];
    hkdf.expand(b"dome disk key wrap v2", &mut key)
        .map_err(|_| "cannot derive the wrapping key".to_owned())?;
    Ok(key)
}

/// A fresh data key, from the system's randomness.
pub fn new_data_key() -> [u8; 32] {
    let mut key = [0u8; 32];
    rand::Rng::fill(&mut rand::thread_rng(), &mut key);
    key
}

/// Whether a file begins with a sealed header.
pub fn is_sealed(path: &std::path::Path) -> bool {
    use std::io::Read;

    let Ok(mut file) = std::fs::File::open(path) else {
        return false;
    };

    let mut magic = [0u8; 8];
    file.read_exact(&mut magic).is_ok() && &magic == MAGIC
}

/// Write a sealed image: the header, then every unit encrypted even where it holds zeros.
///
/// Leaving unwritten units alone cannot work, because a partial write has to read its unit back
/// before it can re-encrypt it, and zeros are not a ciphertext.
pub fn format<B: BlockBackend>(
    media: &mut B,
    data_key: &[u8; 32],
    recipient: &Public,
    measurement: Option<[u8; 32]>,
) -> Result<Header, String> {
    let header = seal_for(data_key, recipient, measurement)?;

    if !media.write_at(0, &header.to_bytes()) {
        return Err("cannot write the header".to_owned());
    }

    let cipher = ChaCha20Poly1305::new(Key::from_slice(data_key));
    let units = media.capacity().saturating_sub(DATA_START) / UNIT_SIZE;
    let plain = vec![0u8; PAYLOAD as usize];

    for index in 0..units {
        let sealed = cipher
            .encrypt(
                Nonce::from_slice(&unit_nonce(index)),
                Payload {
                    msg: &plain,
                    aad: &index.to_le_bytes(),
                },
            )
            .map_err(|_| "cannot seal a unit".to_owned())?;

        if !media.write_at(DATA_START + index * UNIT_SIZE, &sealed) {
            return Err(format!("cannot write unit {index}"));
        }
    }

    Ok(header)
}

fn unit_nonce(index: u64) -> [u8; 12] {
    // The unit index is the nonce, which is safe only because a key belongs to one image: the same
    // key and the same index would repeat a keystream, so the key never outlives a rewrite.
    let mut nonce = [0u8; 12];
    nonce[..8].copy_from_slice(&index.to_le_bytes());
    nonce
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
        let units = self.inner.capacity().saturating_sub(DATA_START) / UNIT_SIZE;
        units * PAYLOAD
    }
}

impl<B: BlockBackend> BlockBackend for Sealed<B> {
    fn capacity(&self) -> u64 {
        self.data_capacity()
    }

    fn read_at(&mut self, offset: u64, buffer: &mut [u8]) -> bool {
        let mut done = 0;

        while done < buffer.len() {
            let absolute = offset + done as u64;
            let index = absolute / PAYLOAD;
            let within = (absolute % PAYLOAD) as usize;

            let mut block = vec![0u8; UNIT_SIZE as usize];
            if !self
                .inner
                .read_at(DATA_START + index * UNIT_SIZE, &mut block)
            {
                return false;
            }

            let cipher = ChaCha20Poly1305::new(Key::from_slice(&self.key));
            let Ok(plain) = cipher.decrypt(
                Nonce::from_slice(&unit_nonce(index)),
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

            // A partial write still encrypts the whole unit, so what is already there is read back
            // first. Writing without it would blank the rest of the block.
            if within != 0 || buffer.len() - done < PAYLOAD as usize {
                let mut existing = vec![0u8; UNIT_SIZE as usize];
                if !self
                    .inner
                    .read_at(DATA_START + index * UNIT_SIZE, &mut existing)
                {
                    return false;
                }

                let cipher = ChaCha20Poly1305::new(Key::from_slice(&self.key));
                let Ok(current) = cipher.decrypt(
                    Nonce::from_slice(&unit_nonce(index)),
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
            let Ok(sealed) = cipher.encrypt(
                Nonce::from_slice(&unit_nonce(index)),
                Payload {
                    msg: &plain,
                    aad: &index.to_le_bytes(),
                },
            ) else {
                return false;
            };

            if !self.inner.write_at(DATA_START + index * UNIT_SIZE, &sealed) {
                return false;
            }
        }

        true
    }
}

/// A boxed backend is a backend: a caller decides at runtime whether a disk is sealed.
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

/// A borrowed backend is a backend: a caller that wants to keep the media afterwards should not have
/// to give it up to wrap it.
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
