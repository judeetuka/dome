//! Dependency-free performance benchmarks for T55.
//!
//! Run with:
//!   cargo run -q -p dome-cli --example bench -j2
//!
//! Measures `.dome` container read/write throughput, seal creation/opening, minimal KVM
//! chamber boot time, and host high-water memory during that boot. The numbers are
//! indicative for one machine and run; they are not a CI gate. Everything written lands in
//! a scratch directory under the system temp directory and is removed on exit.

mod boot;
mod support;

use std::fs;
use std::path::Path;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use dome_image::FoundationManifest;
use dome_image::reader::{ReadContainer, read_container, read_container_with};
use dome_image::seal::{
    SECTION_CHAMBER, SECTION_CREATED, SECTION_MEMORY, SECTION_REGISTERS, Seal, read_seal,
    write_seal,
};
use dome_image::tier::HostProtection;
use dome_image::writer::{write_container, write_container_suite2};

use support::{
    Keys, Scratch, host_summary, load_average, manifest, mib_per_second, millis, path_error,
    pattern, summarize,
};

const PAYLOAD_MIB: usize = 4;
const SEAL_MEMORY_MIB: usize = 4;
const IO_RUNS: usize = 5;
const SEAL_RUNS: usize = 5;

#[derive(Clone, Copy)]
enum Suite {
    Classical,
    Hybrid,
}

impl Suite {
    fn label(self) -> &'static str {
        match self {
            Self::Classical => "suite 1 (Ed25519)",
            Self::Hybrid => "suite 2 (Ed25519 + ML-DSA-65)",
        }
    }
}

fn image_throughput(
    scratch: &Path,
    keys: &Keys,
    manifest: &FoundationManifest,
) -> Result<(), String> {
    let payload = pattern(PAYLOAD_MIB * 1024 * 1024);
    let mib = PAYLOAD_MIB as f64;
    let path = scratch.join("bench.dome");
    println!(
        "[image] .dome container, {PAYLOAD_MIB} MiB payload, {IO_RUNS} timed runs after one warm-up"
    );
    println!(
        "        write = container build + fs::write; read = fs::read + signature verify + decrypt"
    );
    for suite in [Suite::Classical, Suite::Hybrid] {
        let write = |data: &[u8]| -> Result<Vec<u8>, String> {
            let result = match suite {
                Suite::Classical => {
                    write_container(manifest, data, &keys.file_key, &keys.ed_signing)
                }
                Suite::Hybrid => write_container_suite2(
                    manifest,
                    data,
                    &keys.file_key,
                    &keys.ed_signing,
                    &keys.ml_signing,
                ),
            };
            result.map_err(|error| error.to_string())
        };
        let read = |bytes: &[u8]| -> Result<ReadContainer, String> {
            let result = match suite {
                Suite::Classical => read_container(bytes, &keys.file_key, &keys.ed_public),
                Suite::Hybrid => read_container_with(bytes, &keys.file_key, keys.hybrid_verifier()),
            };
            result.map_err(|error| error.to_string())
        };
        let check = |bytes: &[u8]| -> Result<(), String> {
            let readback = read(bytes)?;
            if readback.payload != payload {
                return Err(format!("{} did not round-trip the payload", suite.label()));
            }
            Ok(())
        };
        let warm = write(&payload)?;
        fs::write(&path, &warm).map_err(|error| path_error("write", &path, error))?;
        let on_disk = fs::read(&path).map_err(|error| path_error("read", &path, error))?;
        check(&on_disk)?;
        let mut writes = Vec::with_capacity(IO_RUNS);
        let mut reads = Vec::with_capacity(IO_RUNS);
        for _ in 0..IO_RUNS {
            let started = Instant::now();
            let bytes = write(&payload)?;
            fs::write(&path, &bytes).map_err(|error| path_error("write", &path, error))?;
            writes.push(started.elapsed());
            let started = Instant::now();
            let bytes = fs::read(&path).map_err(|error| path_error("read", &path, error))?;
            check(&bytes)?;
            reads.push(started.elapsed());
        }
        let (median, min, max) = summarize(writes);
        println!(
            "  {} write: {:.1} MiB/s median, {:.1} MiB/s best (median {:.1} ms, range {:.1}..{:.1} ms)",
            suite.label(),
            mib_per_second(mib, median),
            mib_per_second(mib, min),
            millis(median),
            millis(min),
            millis(max)
        );
        let (median, min, max) = summarize(reads);
        println!(
            "  {} read:  {:.1} MiB/s median, {:.1} MiB/s best (median {:.1} ms, range {:.1}..{:.1} ms)",
            suite.label(),
            mib_per_second(mib, median),
            mib_per_second(mib, min),
            millis(median),
            millis(min),
            millis(max)
        );
    }
    Ok(())
}

fn seal_benchmark(keys: &Keys, manifest: &FoundationManifest) -> Result<(), String> {
    let memory = pattern(SEAL_MEMORY_MIB * 1024 * 1024);
    let mut seal = Seal::new();
    seal.set_text(SECTION_CHAMBER, "bench-chamber")
        .map_err(|error| error.to_string())?;
    seal.set_text(SECTION_CREATED, "0")
        .map_err(|error| error.to_string())?;
    seal.set(SECTION_MEMORY, memory.clone())
        .map_err(|error| error.to_string())?;
    seal.set(SECTION_REGISTERS, vec![0u8; 48])
        .map_err(|error| error.to_string())?;
    let encoded = seal.encode();
    let mib = encoded.len() as f64 / (1024.0 * 1024.0);
    println!(
        "[seal] suite-2 seal of a synthetic artifact: {SEAL_MEMORY_MIB} MiB memory + metadata ({} bytes); {SEAL_RUNS} timed runs after one warm-up",
        encoded.len()
    );
    println!("       write_seal builds and signs the container; read_seal verifies and opens it");
    let seal_once = || -> Result<Vec<u8>, String> {
        write_seal(
            &seal,
            manifest,
            HostProtection::UNPROTECTED,
            &keys.file_key,
            &keys.ed_signing,
            &keys.ml_signing,
        )
        .map_err(|error| error.to_string())
    };
    let open_once = |bytes: &[u8]| -> Result<Seal, String> {
        let (opened, _container) = read_seal(bytes, &keys.file_key, keys.hybrid_verifier())
            .map_err(|error| error.to_string())?;
        if opened.section(SECTION_MEMORY) != Some(memory.as_slice()) {
            return Err("the seal did not round-trip its memory section".to_owned());
        }
        Ok(opened)
    };
    let warm = seal_once()?;
    let _ = open_once(&warm)?;
    let mut seal_times = Vec::with_capacity(SEAL_RUNS);
    let mut open_times = Vec::with_capacity(SEAL_RUNS);
    for _ in 0..SEAL_RUNS {
        let started = Instant::now();
        let bytes = seal_once()?;
        seal_times.push(started.elapsed());
        let started = Instant::now();
        let _ = open_once(&bytes)?;
        open_times.push(started.elapsed());
    }
    let (median, min, max) = summarize(seal_times);
    println!(
        "  write_seal: {:.1} MiB/s median, {:.1} MiB/s best (median {:.1} ms, range {:.1}..{:.1} ms)",
        mib_per_second(mib, median),
        mib_per_second(mib, min),
        millis(median),
        millis(min),
        millis(max)
    );
    let (median, min, max) = summarize(open_times);
    println!(
        "  read_seal:  {:.1} MiB/s median, {:.1} MiB/s best (median {:.1} ms, range {:.1}..{:.1} ms)",
        mib_per_second(mib, median),
        mib_per_second(mib, min),
        millis(median),
        millis(min),
        millis(max)
    );
    Ok(())
}

fn run() -> Result<(), String> {
    let scratch = Scratch::new()?;
    let when = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|since| since.as_secs())
        .unwrap_or(0);
    println!("dome T55 benchmarks — dependency-free harness; numbers are not a CI gate");
    println!("host: {}", host_summary());
    println!("when: unix {when} (UTC); loadavg: {}", load_average());
    println!("scratch: {}", scratch.path().display());
    let keys = Keys::generate()?;
    let manifest = manifest()?;
    boot::boot_and_memory(scratch.path())?;
    image_throughput(scratch.path(), &keys, &manifest)?;
    seal_benchmark(&keys, &manifest)?;
    println!("done: see docs/benchmarks.md for the recorded run and its limits");
    Ok(())
}

fn main() {
    if let Err(error) = run() {
        eprintln!("benchmark failed: {error}");
        std::process::exit(1);
    }
}
