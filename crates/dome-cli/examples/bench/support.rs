//! Shared fixtures, timing helpers, and host facts for the T55 benchmark example.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use dome_core::{FoundationName, StorageSize};
use dome_crypto::pq::suite2_generate_mldsa_key;
use dome_crypto::{generate_file_key, generate_signing_keypair, signing_key_from_pkcs8};
use dome_image::reader::ContainerVerifier;
use dome_image::{FoundationFormat, FoundationManifest};

/// A scratch directory under the system temp directory, removed on drop.
pub struct Scratch(PathBuf);

impl Scratch {
    pub fn new() -> Result<Self, String> {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|since| since.as_nanos())
            .unwrap_or(0);
        let path = std::env::temp_dir().join(format!("dome-bench-{}-{nanos}", std::process::id()));
        fs::create_dir_all(&path)
            .map_err(|error| format!("cannot create {}: {error}", path.display()))?;
        Ok(Self(path))
    }

    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Keys for the suite-1 and suite-2 containers and for a suite-2 seal.
pub struct Keys {
    pub file_key: [u8; 32],
    pub ed_signing: dome_crypto::Ed25519KeyPair,
    pub ed_public: Vec<u8>,
    pub ml_signing: dome_crypto::pq::PqdsaKeyPair,
    pub ml_public: Vec<u8>,
}

impl Keys {
    pub fn generate() -> Result<Self, String> {
        let (document, ed_public) =
            generate_signing_keypair().map_err(|error| error.to_string())?;
        let ed_signing = signing_key_from_pkcs8(&document).map_err(|error| error.to_string())?;
        let (ml_signing, ml_public) =
            suite2_generate_mldsa_key().map_err(|error| error.to_string())?;
        let file_key = generate_file_key().map_err(|error| error.to_string())?;
        Ok(Self {
            file_key,
            ed_signing,
            ed_public,
            ml_signing,
            ml_public,
        })
    }

    pub fn hybrid_verifier(&self) -> ContainerVerifier<'_> {
        ContainerVerifier::Hybrid {
            ed25519_public: &self.ed_public,
            mldsa_public: &self.ml_public,
        }
    }
}

pub fn manifest() -> Result<FoundationManifest, String> {
    let name = FoundationName::new("dome/bench:1").map_err(|error| error.to_string())?;
    let virtual_size = StorageSize::from_mib(64).map_err(|error| error.to_string())?;
    Ok(FoundationManifest::new(
        name,
        FoundationFormat::DomeFoundation,
        virtual_size,
        "/tmp/dome-bench.img",
    ))
}

/// Deterministic bytes, so every run seals and hashes the same payload.
pub fn pattern(len: usize) -> Vec<u8> {
    let mut state = 0x9e37_79b9_7f4a_7c15_u64;
    let mut bytes = Vec::with_capacity(len);
    for _ in 0..len {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        bytes.push((state >> 33) as u8);
    }
    bytes
}

/// Median, minimum and maximum of a non-empty sample.
pub fn summarize(mut samples: Vec<Duration>) -> (Duration, Duration, Duration) {
    samples.sort();
    let median = samples[samples.len() / 2];
    let min = samples[0];
    let max = samples[samples.len() - 1];
    (median, min, max)
}

pub fn millis(duration: Duration) -> f64 {
    duration.as_secs_f64() * 1000.0
}

pub fn mib_per_second(mib: f64, duration: Duration) -> f64 {
    mib / duration.as_secs_f64()
}

pub fn path_error(operation: &str, path: &Path, error: std::io::Error) -> String {
    format!("cannot {operation} {}: {error}", path.display())
}

pub fn host_summary() -> String {
    let model = fs::read_to_string("/proc/cpuinfo")
        .ok()
        .and_then(|text| {
            text.lines()
                .find(|line| line.starts_with("model name"))
                .and_then(|line| line.split_once(':'))
                .map(|(_, value)| value.trim().to_owned())
        })
        .unwrap_or_else(|| "unknown CPU".to_owned());
    let kernel = fs::read_to_string("/proc/sys/kernel/osrelease")
        .map(|value| value.trim().to_owned())
        .unwrap_or_else(|_| "unknown kernel".to_owned());
    let cpus = std::thread::available_parallelism()
        .map(|count| count.get())
        .unwrap_or(0);
    format!(
        "{} {}, {model}, {cpus} logical CPUs, kernel {kernel}",
        std::env::consts::OS,
        std::env::consts::ARCH
    )
}

pub fn load_average() -> String {
    fs::read_to_string("/proc/loadavg")
        .map(|value| {
            value
                .split_whitespace()
                .take(3)
                .collect::<Vec<_>>()
                .join(" ")
        })
        .unwrap_or_else(|_| "unknown".to_owned())
}
