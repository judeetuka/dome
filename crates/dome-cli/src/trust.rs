//! The trust store an image carries.
//!
//! A tool that speaks TLS needs to know which certificates to believe. Left alone it trusts its own
//! bundled roots and says so in a warning - the warning is the sign that the image is incomplete,
//! not that the tool is wrong. A store is data, not code: it is copied from this host, which keeps
//! it current the same way the host is.

use std::path::PathBuf;

/// The Mozilla bundle this host uses, if it has one.
pub fn bundle() -> Option<PathBuf> {
    // The paths distributions agree on, in the order they are usually found.
    for path in [
        "/etc/ssl/certs/ca-certificates.crt",
        "/etc/pki/tls/certs/ca-bundle.crt",
        "/etc/ssl/ca-bundle.pem",
        "/etc/ssl/cert.pem",
    ] {
        let candidate = PathBuf::from(path);

        if candidate.is_file() {
            return Some(candidate);
        }
    }

    None
}

/// The environment variable every TLS stack honours.
pub const ENV: &str = "SSL_CERT_FILE";

/// Where the bundle lives inside an image.
pub const PATH: &str = "/etc/ssl/certs/ca-certificates.crt";
