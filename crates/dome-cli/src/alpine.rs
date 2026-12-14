//! The Alpine base: a userland somebody else built, fetched and verified.
//!
//! A base is a compatibility choice. Alpine's answer is musl and busybox - about 3.7 MB compressed,
//! a shell, a package manager and a signed release - and it is the smallest of the distribution
//! bases this project measured. It is a download, so it is checked against the digest Alpine
//! publishes beside it before a single byte of it reaches an image.
//!
//! The version is pinned. A base that moved under a build would be a foundation that differs
//! because the calendar moved.

use std::path::{Path, PathBuf};

use dome_image::initramfs::Entry;

/// The Alpine release this build uses.
pub const VERSION: &str = "3.25.0";

/// The series directory on the mirror.
const SERIES: &str = "v3.25";

/// The architecture name Alpine uses, from the name a recipe uses.
pub fn alpine_arch(arch: &str) -> Result<&'static str, String> {
    match arch {
        "x86_64" | "amd64" => Ok("x86_64"),
        "arm64" | "aarch64" => Ok("aarch64"),
        other => Err(format!(
            "Alpine publishes no userland for {other}: the architectures are x86_64 and arm64"
        )),
    }
}

/// Where the archive lives on the mirror.
pub fn url(arch: &str) -> Result<String, String> {
    let arch = alpine_arch(arch)?;

    Ok(format!(
        "https://dl-cdn.alpinelinux.org/alpine/{SERIES}/releases/{arch}/alpine-minirootfs-{VERSION}-{arch}.tar.gz"
    ))
}

/// The digest Alpine publishes beside the archive.
pub fn digest_url(arch: &str) -> Result<String, String> {
    Ok(format!("{}.sha256", url(arch)?))
}

/// Where the archive is kept once fetched.
pub fn cache_dir() -> PathBuf {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_default();
    home.join(".cache").join("dome").join("bases")
}

/// The path a fetched archive lives at.
pub fn cached(arch: &str) -> Result<PathBuf, String> {
    let arch = alpine_arch(arch)?;
    Ok(cache_dir().join(format!("alpine-minirootfs-{VERSION}-{arch}.tar.gz")))
}

/// The archive, fetched if this machine does not have it, and verified either way.
///
/// Verification is not only for what was just downloaded: a file that has sat in a cache is still
/// a file, and the digest is what says it is the right one.
pub fn ensure(arch: &str) -> Result<PathBuf, String> {
    let path = cached(arch)?;

    if !path.is_file() {
        let directory = cache_dir();
        std::fs::create_dir_all(&directory)
            .map_err(|error| format!("cannot create {}: {error}", directory.display()))?;

        let digest_path = beside(&path);
        crate::kernel_build::fetch(&digest_url(arch)?, &digest_path)?;
        crate::kernel_build::fetch(&url(arch)?, &path)?;
    }

    verify(&path, arch)?;
    Ok(path)
}

/// The digest file that sits beside an archive: the archive's name with .sha256 after it.
///
/// Not a change of extension: the archive is a .tar.gz and its digest is a .tar.gz.sha256.
fn beside(path: &Path) -> PathBuf {
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();

    path.with_file_name(format!("{name}.sha256"))
}

/// Check the archive against the digest beside it.
pub fn verify(path: &Path, arch: &str) -> Result<(), String> {
    use sha2::{Digest, Sha256};

    let digest_path = beside(path);
    let published = std::fs::read_to_string(&digest_path)
        .map_err(|error| format!("cannot read {}: {error}", digest_path.display()))?;

    // The file is one line: the digest, a space, and the file name.
    let expected = published
        .split_whitespace()
        .next()
        .ok_or("Alpine's digest file is empty")?;

    let bytes =
        std::fs::read(path).map_err(|error| format!("cannot read {}: {error}", path.display()))?;

    let mut hasher = Sha256::new();
    hasher.update(&bytes);
    let actual: String = hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();

    if actual != expected {
        return Err(format!(
            "the Alpine base for {arch} does not match the digest Alpine published\n  expected: {expected}\n  actual:   {actual}"
        ));
    }

    Ok(())
}

/// The archive unpacked into entries an image can hold.
pub fn entries(arch: &str) -> Result<Vec<Entry>, String> {
    let path = ensure(arch)?;
    let bytes =
        std::fs::read(&path).map_err(|error| format!("cannot read {}: {error}", path.display()))?;

    let entries = dome_core::tar::read_gzip(&bytes)?;
    let mut out = Vec::with_capacity(entries.len());

    for entry in entries {
        // The archive names everything from the root, and the image names nothing from it.
        let path = entry
            .path
            .trim_start_matches("./")
            .trim_end_matches('/')
            .to_owned();

        if path.is_empty() || path == "." {
            continue;
        }

        // Device nodes are left for the init to create, with the permissions it decides on.
        out.push(if let Some(target) = entry.symlink {
            Entry::symlink(&path, &target)
        } else if entry.directory {
            Entry::directory(&path)
        } else if entry.mode & 0o111 != 0 {
            Entry::executable(&path, entry.data)
        } else {
            Entry::file(&path, entry.data)
        });
    }

    Ok(out)
}

/// Read the archive and count its entries, for a test that must not download.
pub fn cached_entries(arch: &str) -> Option<Result<Vec<Entry>, String>> {
    let path = cached(arch).ok()?;

    if !path.is_file() || !beside(&path).is_file() {
        return None;
    }

    Some(entries(arch))
}
