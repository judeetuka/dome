//! Installing a package manager from its release, without a script.
//!
//! A vendor's install script is arbitrary code from the network, and running it needs a userland a
//! foundation does not have. A release archive needs neither: resolve the version, download the
//! asset, check the digest the publisher states, unpack it. The checks are the point, so anything
//! unreadable is refused rather than guessed at.

use sha2::{Digest, Sha256};

/// Where a manager's release index lives.
pub const INDEX: &str = "https://mise.jdx.dev/releases.tsv";

/// What a release is made of.
pub struct Plan {
    /// The version, without its leading v.
    pub version: String,
    /// The archive for this platform.
    pub url: String,
    /// The publisher's checksum file, which is data rather than instructions.
    pub checksums: String,
    /// The asset's file name, which is how the checksum is looked up.
    pub asset: String,
}

/// What this machine needs from a release.
///
/// Static is preferred: a chamber has no C library of its own to satisfy a dynamic binary.
const TARGETS: &[&str] = &[
    "linux-x64-musl.tar.gz",
    "linux-x64.tar.gz",
    "linux-arm64-musl.tar.gz",
    "linux-arm64.tar.gz",
];

/// The newest version in the index.
///
/// The index is a plain list, newest first, which keeps this small enough to fetch inside a
/// chamber where a JSON API response would be a hundred kilobytes.
pub fn newest(index: &str) -> Result<String, String> {
    let version = index
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .ok_or("the release index is empty")?
        // The index is tab separated: the version is the first field.
        .split_whitespace()
        .next()
        .ok_or("the release index line is empty")?
        .trim_start_matches('v')
        .to_owned();

    // A version goes into a URL, so it is checked rather than trusted.
    if !version
        .chars()
        .all(|character| character.is_ascii_digit() || character == '.')
    {
        return Err(format!("the index names an impossible version: {version}"));
    }

    Ok(version)
}

/// Where the release for a version lives.
pub fn plan(version: &str) -> Result<Plan, String> {
    let Some(asset) = TARGETS.iter().find(|target| {
        cfg!(target_arch = "x86_64") == target.starts_with("linux-x64")
            || cfg!(target_arch = "aarch64") == target.starts_with("linux-arm64")
    }) else {
        return Err("no release asset for this platform".to_owned());
    };

    let url =
        format!("https://github.com/jdx/mise/releases/download/v{version}/mise-v{version}-{asset}");

    Ok(Plan {
        version: version.to_owned(),
        url,
        checksums: format!("https://github.com/jdx/mise/releases/download/v{version}/install.sh"),
        asset: format!("mise-v{version}-{asset}"),
    })
}

/// The checksum the publisher states for one asset.
///
/// The checksum lives in the install script, and it is read as text: the file is data here, never
/// code. A line that names the asset with a 64-character hex digest is the one that counts.
pub fn checksum_for(script: &str, asset: &str) -> Result<String, String> {
    for line in script.lines() {
        if !line.contains(asset) {
            continue;
        }

        for word in line.split(|character: char| !character.is_ascii_hexdigit()) {
            if word.len() == 64 && word.chars().all(|character| character.is_ascii_hexdigit()) {
                return Ok(word.to_ascii_lowercase());
            }
        }
    }

    Err(format!("the publisher states no checksum for {asset}"))
}

/// The digest of some bytes.
pub fn digest(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    format!("{:x}", hasher.finalize())
}

/// Refuse a download that is not what the publisher said it would be.
pub fn verify(bytes: &[u8], expected: &str) -> Result<(), String> {
    let actual = digest(bytes);

    if actual != expected {
        return Err(format!(
            "the archive is not the published one: {actual} != {expected}"
        ));
    }

    Ok(())
}
