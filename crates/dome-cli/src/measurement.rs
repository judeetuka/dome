//! What a chamber is, as one number.
//!
//! A measurement is a hash over the things that decide what runs: the kernel and the image it boots.
//! It is not a secret and it is not a signature - it says "this exact pair of files", which is what
//! a disk needs to know before it agrees to open.
//!
//! Both sides compute it the same way, from files: the build from what it wrote, the launcher from
//! what it is about to boot. Anything that changes either file changes the measurement, which is the
//! property that makes binding a key to a chamber mean something.

use std::path::Path;

use sha2::{Digest, Sha256};

/// The measurement of a chamber built from these two files.
pub fn of_files(kernel: &Path, initramfs: &Path) -> Result<[u8; 32], String> {
    let mut hasher = Sha256::new();

    // The names are not hashed, only the contents, and the order is fixed: a measurement that
    // depended on how it was called would be a measurement of the caller.
    for path in [kernel, initramfs] {
        let bytes = std::fs::read(path)
            .map_err(|error| format!("cannot measure {}: {error}", path.display()))?;

        hasher.update((bytes.len() as u64).to_le_bytes());
        hasher.update(&bytes);
    }

    Ok(hasher.finalize().into())
}

/// The measurement as a person reads it: the first bytes, in hex.
pub fn short(measurement: &[u8; 32]) -> String {
    measurement[..8]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}
