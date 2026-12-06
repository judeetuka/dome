//! The key that opens a sealed disk.
//!
//! A key file is two lines of text: what it is, and the secret. It is not encrypted itself, because a
//! key that is stored beside its own password is a key with no password - if a secret needs a
//! passphrase it belongs behind one, and that is a separate decision.

use x25519_dalek::{PublicKey, StaticSecret};

/// The first line of a key file, so a wrong file is refused before its bytes are used.
const MAGIC: &str = "dome-key-v1";

/// A key pair: what opens a disk, and what a disk is sealed to.
pub struct Pair {
    secret: StaticSecret,
}

impl Pair {
    /// A new pair, from the system's randomness.
    pub fn generate() -> Self {
        Self {
            secret: StaticSecret::random_from_rng(rand::thread_rng()),
        }
    }

    /// The public half, which a disk is sealed to.
    pub fn public(&self) -> [u8; 32] {
        PublicKey::from(&self.secret).to_bytes()
    }

    /// The secret half, for opening.
    pub fn secret(&self) -> &StaticSecret {
        &self.secret
    }

    /// The file that holds it.
    pub fn to_text(&self) -> String {
        format!("{MAGIC}\n{}\n", hex(&self.secret.to_bytes()))
    }

    /// Read a key file, refusing anything that is not one.
    pub fn from_text(text: &str) -> Result<Self, String> {
        let mut lines = text.lines();

        if lines.next() != Some(MAGIC) {
            return Err("this is not a dome key file".to_owned());
        }

        let secret = lines.next().ok_or("the key file has no key in it")?.trim();

        let bytes = unhex(secret)?;
        let bytes: [u8; 32] = bytes
            .try_into()
            .map_err(|_| "a key is thirty-two bytes".to_owned())?;

        Ok(Self {
            secret: StaticSecret::from(bytes),
        })
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn unhex(text: &str) -> Result<Vec<u8>, String> {
    if !text.len().is_multiple_of(2) {
        return Err("the key is not an even number of hex digits".to_owned());
    }

    (0..text.len())
        .step_by(2)
        .map(|at| {
            u8::from_str_radix(&text[at..at + 2], 16)
                .map_err(|_| "the key is not hexadecimal".to_owned())
        })
        .collect()
}
