//! The userland a foundation carries.
//!
//! A shell is not enough for an operating system: Arch's own `base` metapackage names coreutils,
//! findutils, gawk, grep, sed, tar and the rest as the minimum an installation relies on. This
//! store holds that userland as a single multi-call binary where a memory-safe implementation
//! exists, and it is addressed by profile the same way a kernel and a shell are.

use std::path::{Path, PathBuf};

/// Profile name for the Rust coreutils userland.
pub const COREUTILS: &str = "coreutils";

/// Where userland profiles live.
pub fn userland_root() -> PathBuf {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/"));
    home.join(".local/share/dome/userland")
}

/// The multi-call binary for one profile, if it is installed.
pub fn resolve(root: &Path, profile: &str) -> Result<PathBuf, String> {
    let path = root.join("bin").join(profile);

    if path.is_file() {
        return Ok(path);
    }

    Err(format!(
        "no userland profile {profile} at {}; import one with dome userland import",
        path.display()
    ))
}

/// The tools uutils does not provide, implemented in this workspace.
pub const OWN: &[&str] = &["chmod", "chown", "env", "id", "sync", "whoami"];

/// The applets worth linking into a foundation.
///
/// Not every applet: a userland is a contract about what can be relied on, and a short list that
/// is always there is more useful than a long one nobody can predict. Each name here is one the
/// binary actually provides and an installation script or package manager reaches for.
pub const APPLETS: &[&str] = &[
    "basename",
    "cat",
    "cksum",
    "cp",
    "cut",
    "date",
    "dd",
    "dirname",
    "echo",
    "head",
    "ln",
    "ls",
    "mkdir",
    "mktemp",
    "mv",
    "od",
    "printf",
    "pwd",
    "readlink",
    "realpath",
    "rm",
    "rmdir",
    "seq",
    "sha256sum",
    "sleep",
    "sort",
    "split",
    "sum",
    "tail",
    "tee",
    "test",
    "touch",
    "tr",
    "true",
    "false",
    "uname",
    "uniq",
    "wc",
];
