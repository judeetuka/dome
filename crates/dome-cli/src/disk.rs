//! The disk a chamber writes to.
//!
//! The root filesystem is an initramfs: RAM, gone when the chamber is. A disk is the part that
//! survives, so it is created here, beside the image, and handed to the engine as a file.
//!
//! The filesystem is ext4 with the journal switched off. It keeps what makes ext4 fast - extents
//! instead of block maps, a multiblock allocator, htree directory indexing - and declines what a
//! sandbox does not need: a journal, which costs a write on every metadata change to buy durability
//! for the last one.

use std::path::{Path, PathBuf};
use std::process::Command;

/// The name a disk image is given inside a foundation directory.
pub const DISK_IMAGE: &str = "disk.img";

/// A directory a plaintext image may exist in without being written to a disk.
///
/// Sealing copies a formatted image through the encrypted layer, so the plaintext has to exist for
/// a moment. On a memory file system it exists only in RAM - a crash leaves nothing behind, and the
/// host's disk never holds a readable copy at any point.
pub fn scratch_dir() -> Option<std::path::PathBuf> {
    let candidate = std::path::PathBuf::from("/dev/shm");

    if candidate.is_dir()
        && candidate
            .metadata()
            .map(|meta| !meta.permissions().readonly())
            .unwrap_or(false)
    {
        Some(candidate)
    } else {
        None
    }
}

/// Create a disk image of the given size.
///
/// Returns the path, or a reason the image could not be made. A missing formatter is a missing
/// build tool, not a broken recipe, so the message says which tool and what it is for.
pub fn create(directory: &Path, size_mib: u64) -> Result<PathBuf, String> {
    if size_mib == 0 {
        return Err("a disk of zero megabytes is no disk at all".to_owned());
    }

    let path = directory.join(DISK_IMAGE);
    let blocks = size_mib.saturating_mul(1024);

    // The image is sparse until the guest writes to it, so a 64 MiB disk costs the metadata it
    // actually touches rather than 64 MiB of the host's space.
    let file = std::fs::File::create(&path)
        .map_err(|error| format!("cannot create {}: {error}", path.display()))?;
    file.set_len(size_mib.saturating_mul(1024 * 1024))
        .map_err(|error| format!("cannot size {}: {error}", path.display()))?;
    drop(file);

    // mke2fs writes the superblock, the group descriptors and an empty root directory. Writing that
    // by hand is a later task: it is a formatter, not a feature, and a wrong superblock is a disk
    // that looks fine until it is mounted.
    let output = Command::new("mke2fs")
        .args([
            "-q", "-F", "-t", "ext2", "-b", "1024", "-L", "dome", "-m", "0",
        ])
        .arg(&path)
        .arg(blocks.to_string())
        .output()
        .map_err(|error| {
            format!(
                "cannot run mke2fs, which formats a disk image at build time: {error}. \
                 Install e2fsprogs, or build with storage disabled."
            )
        })?;

    if !output.status.success() {
        return Err(format!(
            "mke2fs failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }

    Ok(path)
}

/// Seal an image for a recipient, writing the result beside it.
///
/// The plaintext image already exists - mke2fs wrote it - so sealing is a copy through the encrypted
/// layer, unit by unit. The plaintext file is removed afterwards: a build that leaves both has
/// produced the thing it was trying to prevent.
pub fn seal(
    plain: &Path,
    recipient: &Path,
    output: &Path,
    measurement: Option<[u8; 32]>,
) -> Result<(std::path::PathBuf, String), String> {
    use dome_engine::devices::virtio_blk::{BlockBackend, FileBackend};
    use dome_engine::disk_crypto::{Sealed, format};
    use dome_engine::key::Pair;

    let pair = Pair::from_text(
        &std::fs::read_to_string(recipient)
            .map_err(|error| format!("cannot read {}: {error}", recipient.display()))?,
    )?;

    // Only the public half is needed to seal; the secret is here because both live in one key file.
    let public = pair.public();

    let size = size_of(plain);
    let sealed_path = output.to_path_buf();

    // Each unit spends sixteen bytes on its tag, so the sealed file is larger than the plaintext by
    // one tag per unit - and a sealed view that claimed the plaintext's size would lose its tail.
    let units = size.div_ceil(dome_engine::disk_crypto::PAYLOAD);
    let capacity =
        dome_engine::disk_crypto::DATA_START + units * dome_engine::disk_crypto::UNIT_SIZE;

    let file = std::fs::File::create(&sealed_path)
        .map_err(|error| format!("cannot create {}: {error}", sealed_path.display()))?;
    file.set_len(capacity)
        .map_err(|error| format!("cannot size {}: {error}", sealed_path.display()))?;
    drop(file);

    let mut media = FileBackend::open(&sealed_path)
        .map_err(|error| format!("cannot open {}: {error}", sealed_path.display()))?;

    let data_key = dome_engine::disk_crypto::new_data_key();
    let header = format(&mut media, &data_key, &public, measurement)?;

    // The plaintext is copied through the sealed view, so the media only ever holds ciphertext.
    let mut source = FileBackend::open(plain)
        .map_err(|error| format!("cannot open {}: {error}", plain.display()))?;

    let mut disk = Sealed::new(&mut media, data_key);
    let mut buffer = vec![0u8; 64 * 1024];
    let mut at = 0u64;

    while at < size {
        let take = (size - at).min(buffer.len() as u64) as usize;

        if !BlockBackend::read_at(&mut source, at, &mut buffer[..take]) {
            return Err(format!("cannot read {} at {at}", plain.display()));
        }

        if !disk.write_at(at, &buffer[..take]) {
            return Err(format!("cannot seal {} at {at}", plain.display()));
        }

        at += take as u64;
    }

    // A build that leaves the plaintext behind has produced what it was trying to prevent.
    std::fs::remove_file(plain)
        .map_err(|error| format!("cannot remove {}: {error}", plain.display()))?;

    // The caller prints this: the units and the suite are what a person needs to see to know the
    // image is sealed and by which scheme.
    Ok((sealed_path, format!("{}", header.suite)))
}

/// The size of an image already on disk, in bytes.
pub fn size_of(path: &Path) -> u64 {
    std::fs::metadata(path).map(|meta| meta.len()).unwrap_or(0)
}
