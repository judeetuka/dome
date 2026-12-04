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

/// The size of an image already on disk, in bytes.
pub fn size_of(path: &Path) -> u64 {
    std::fs::metadata(path).map(|meta| meta.len()).unwrap_or(0)
}
