//! Minimal KVM chamber boot time and host peak-memory measurement.

use std::path::Path;

#[cfg(target_os = "linux")]
use std::fs;
#[cfg(target_os = "linux")]
use std::time::{Duration, Instant};

#[cfg(target_os = "linux")]
use crate::support::{millis, path_error, summarize};

#[cfg(target_os = "linux")]
const BOOT_RUNS: usize = 3;
#[cfg(target_os = "linux")]
const BOOT_MEMORY_MIB: u64 = 128;
#[cfg(target_os = "linux")]
const BOOT_TIMEOUT: Duration = Duration::from_secs(3);

#[cfg(target_os = "linux")]
struct Boot {
    times: Vec<Duration>,
    before_hwm: Option<u64>,
    after_hwm: Option<u64>,
}

/// Boot a minimal chamber and report the guest's ready time and the host's peak RSS.
#[cfg(target_os = "linux")]
pub fn boot_and_memory(scratch: &Path) -> Result<(), String> {
    println!(
        "[boot] minimal KVM chamber: dome-minimal kernel + static dome-init, {BOOT_MEMORY_MIB} MiB guest RAM, {BOOT_RUNS} runs"
    );
    let Some(boot) = measure_boot(scratch)? else {
        println!("[memory] skipped: no boot");
        return Ok(());
    };
    let (median, min, max) = summarize(boot.times);
    println!(
        "  dome-init ready: {:.1} ms median (range {:.1}..{:.1} ms), guest kernel printk timestamp; {BOOT_RUNS} boots",
        millis(median),
        millis(min),
        millis(max)
    );
    println!(
        "  note: the guest timestamp starts at kernel entry and excludes host engine setup before vCPU entry."
    );
    println!(
        "        The minimal image has no shell, and the idle guest does not exit, so each boot ends at the 3 s timeout."
    );
    match (boot.before_hwm, boot.after_hwm) {
        (Some(before), Some(after)) if after >= before => println!(
            "[memory] host process VmHWM {:.1} MiB -> {:.1} MiB: +{:.1} MiB peak during the {BOOT_MEMORY_MIB} MiB guest boot",
            before as f64 / 1024.0,
            after as f64 / 1024.0,
            (after - before) as f64 / 1024.0
        ),
        _ => println!("[memory] skipped: /proc/self/status VmHWM unavailable"),
    }
    println!(
        "         VmHWM is the harness process high-water mark (kernel/initramfs read, KVM, touched guest RAM, harness);"
    );
    println!(
        "         LinuxEngine/BootOutcome exposes no per-chamber memory report, and untouched guest pages are not resident."
    );
    Ok(())
}

#[cfg(target_os = "linux")]
fn measure_boot(scratch: &Path) -> Result<Option<Boot>, String> {
    use dome_core::MemorySize;
    use dome_engine::launch::LaunchRequest;
    use dome_engine::linux::LinuxEngine;
    use dome_image::initramfs::{Entry, Initramfs};

    let kernel = match dome_cli::kernel::resolve(&dome_cli::kernel::kernel_root(), "dome-minimal") {
        Ok(path) => path,
        Err(reason) => {
            println!("  skipped: {reason}");
            return Ok(None);
        }
    };
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let init = workspace.join("target/x86_64-unknown-linux-musl/release/dome-init");
    if !init.is_file() {
        println!(
            "  skipped: static dome-init not found at {}",
            init.display()
        );
        return Ok(None);
    }
    if !Path::new("/dev/kvm").exists() {
        println!("  skipped: /dev/kvm is not present");
        return Ok(None);
    }

    let mut image = Initramfs::new();
    for directory in ["dev", "proc", "sys", "tmp"] {
        image
            .add(Entry::directory(directory))
            .map_err(|error| error.to_string())?;
    }
    let init_bytes = fs::read(&init).map_err(|error| path_error("read", &init, error))?;
    image
        .add(Entry::executable("init", init_bytes))
        .map_err(|error| error.to_string())?;
    let archive = image.to_gzip().map_err(|error| error.to_string())?;
    let initramfs = scratch.join("initramfs.cpio.gz");
    fs::write(&initramfs, archive).map_err(|error| path_error("write", &initramfs, error))?;

    let engine = match LinuxEngine::open() {
        Ok(engine) => engine,
        Err(error) => {
            println!("  skipped: {error}");
            return Ok(None);
        }
    };
    let memory = MemorySize::from_mib(BOOT_MEMORY_MIB).map_err(|error| error.to_string())?;
    let mut request = LaunchRequest::new(&kernel, memory);
    request = request.with_initramfs(&initramfs);
    request.timeout = BOOT_TIMEOUT;
    let before_hwm = proc_status_kib("VmHWM");
    let mut times = Vec::with_capacity(BOOT_RUNS);
    for index in 0..BOOT_RUNS {
        let started = Instant::now();
        let outcome = match engine.launch(&request) {
            Ok(outcome) => outcome,
            Err(error) => {
                println!("  skipped: launch failed: {error}");
                if times.is_empty() {
                    return Ok(None);
                }
                break;
            }
        };
        let elapsed = started.elapsed();
        let Some(ready) = boot_ready_from_console(&outcome.console) else {
            println!(
                "  skipped: run {} did not reach the dome-init ready marker before the timeout (stopped={}, timed_out={})",
                index + 1,
                outcome.stopped,
                outcome.timed_out
            );
            let tail: Vec<&str> = outcome.console.lines().rev().take(4).collect();
            println!(
                "  console tail: {}",
                tail.into_iter().rev().collect::<Vec<_>>().join(" | ")
            );
            if times.is_empty() {
                return Ok(None);
            }
            break;
        };
        if index == 0 {
            println!(
                "  first run: guest kernel timestamp at ready {:.1} ms; launch call returned after {:.1} ms at the timeout",
                millis(ready),
                millis(elapsed)
            );
        }
        times.push(ready);
    }
    if times.is_empty() {
        return Ok(None);
    }
    Ok(Some(Boot {
        times,
        before_hwm,
        after_hwm: proc_status_kib("VmHWM"),
    }))
}

/// Guest kernel time from the dome-init ready line (`[    1.234567] ...`).
#[cfg(target_os = "linux")]
fn boot_ready_from_console(console: &str) -> Option<Duration> {
    let line = console
        .lines()
        .find(|line| line.contains("dome-init: nothing to run, staying alive"))?;
    let inside = line.trim_start().strip_prefix('[')?.split(']').next()?;
    Some(Duration::from_secs_f64(inside.trim().parse::<f64>().ok()?))
}

#[cfg(target_os = "linux")]
fn proc_status_kib(field: &str) -> Option<u64> {
    let status = fs::read_to_string("/proc/self/status").ok()?;
    let prefix = format!("{field}:");
    let line = status.lines().find(|line| line.starts_with(&prefix))?;
    line.split_whitespace().nth(1)?.parse().ok()
}

#[cfg(not(target_os = "linux"))]
pub fn boot_and_memory(_scratch: &Path) -> Result<(), String> {
    println!("[boot] skipped: the KVM engine is Linux-only");
    println!("[memory] skipped: no boot");
    Ok(())
}
