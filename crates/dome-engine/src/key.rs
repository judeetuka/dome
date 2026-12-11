//! The key that opens a sealed disk.
//!
//! A key is two secrets: an X25519 one and an ML-KEM one. Both are needed and neither alone opens
//! anything - that is what "hybrid" means, and it is the shape TLS uses while post-quantum
//! algorithms settle. An attacker has to break both.
//!
//! A key file is three lines of text: what it is, and the two seeds. It is not encrypted itself,
//! because a key stored beside its own password is a key with no password.

use ml_kem::kem::{Decapsulate, Encapsulate, KeyExport};
use ml_kem::{Ciphertext, EncapsulationKey, Key, MlKem768, Seed};
use x25519_dalek::{PublicKey, StaticSecret};

/// The first line of a key file.
const MAGIC: &str = "dome-key-v2";

/// What a disk is sealed to.
pub struct Public {
    /// The elliptic-curve half.
    pub x25519: [u8; 32],
    /// The post-quantum half.
    pub ml_kem: Vec<u8>,
}

/// The pair: what opens a disk, and what a disk is sealed to.
pub struct Pair {
    x25519: StaticSecret,
    ml_kem_seed: [u8; 64],
}

impl Pair {
    /// A new pair, from the system's randomness.
    pub fn generate() -> Self {
        let mut seed = [0u8; 64];
        rand::Rng::fill(&mut rand::thread_rng(), &mut seed);

        Self {
            x25519: StaticSecret::random_from_rng(rand::thread_rng()),
            ml_kem_seed: seed,
        }
    }

    /// The half a disk is sealed to.
    pub fn public(&self) -> Public {
        let encapsulation = self.ml_kem().encapsulation_key().clone();

        Public {
            x25519: PublicKey::from(&self.x25519).to_bytes(),
            ml_kem: encapsulation.to_bytes().to_vec(),
        }
    }

    /// The elliptic-curve secret.
    pub fn x25519(&self) -> &StaticSecret {
        &self.x25519
    }

    /// The post-quantum secret.
    pub fn ml_kem(&self) -> ml_kem::DecapsulationKey<MlKem768> {
        // The seed type is fixed by the parameter set, so it is converted rather than named.
        let seed =
            Seed::try_from(self.ml_kem_seed.as_slice()).expect("a seed is the size of a seed");

        <MlKem768 as ml_kem::kem::FromSeed>::from_seed(&seed).0
    }

    /// The file that holds it.
    pub fn to_text(&self) -> String {
        format!(
            "{MAGIC}\n{}\n{}\n",
            hex(&self.x25519.to_bytes()),
            hex(&self.ml_kem_seed)
        )
    }

    /// Read a key file, refusing anything that is not one.
    pub fn from_text(text: &str) -> Result<Self, String> {
        let mut lines = text.lines();

        if lines.next() != Some(MAGIC) {
            return Err("this is not a dome key file".to_owned());
        }

        let x25519 = lines.next().ok_or("the key file has no key in it")?;
        let seed = lines.next().ok_or("the key file has only half a key")?;

        Ok(Self {
            x25519: StaticSecret::from(array(&unhex(x25519)?)?),
            ml_kem_seed: array(&unhex(seed)?)?,
        })
    }
}

/// One encapsulated key and what it hides.
pub fn encapsulate(public: &Public) -> Result<(Vec<u8>, [u8; 32]), String> {
    let key: Key<EncapsulationKey<MlKem768>> = public
        .ml_kem
        .as_slice()
        .try_into()
        .map_err(|_| "the post-quantum public key is not the right size".to_owned())?;

    let encapsulation = EncapsulationKey::<MlKem768>::new(&key)
        .map_err(|_| "the post-quantum public key is not valid".to_owned())?;

    let (ciphertext, shared) = encapsulation.encapsulate();

    Ok((ciphertext.as_slice().to_vec(), *shared.as_ref()))
}

/// The other end: recover what was encapsulated.
pub fn decapsulate(pair: &Pair, ciphertext: &[u8]) -> Result<[u8; 32], String> {
    let ciphertext: Ciphertext<MlKem768> = ciphertext
        .try_into()
        .map_err(|_| "the encapsulated key is not the right size".to_owned())?;

    Ok(*pair.ml_kem().decapsulate(&ciphertext).as_ref())
}

fn array<const N: usize>(bytes: &[u8]) -> Result<[u8; N], String> {
    bytes.try_into().map_err(|_| format!("a key is {N} bytes"))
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
