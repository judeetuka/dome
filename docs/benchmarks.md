# Performance benchmarks

Baseline numbers for the four measurements T55 names: `.dome` read/write throughput, seal
time, chamber boot time, and host memory during a boot. They are **indicative numbers from
one machine and one run, not a CI gate**. No benchmark framework is used: `criterion` is not
in the offline lockfile, so the harness is an example that adds no dependencies and no
`[[bench]]` target. `cargo bench` is therefore not wired; the command is below.

## Run

```sh
HOME=/home/iam CARGO_NET_OFFLINE=true cargo run -q -p dome-cli --example bench -j2
```

- **When:** 2026-12-16 19:20 UTC (unix 1797448805).
- **Host:** Linux 7.3.8-zen1-1-zen, x86_64, Intel(R) Core(TM) Ultra 7 255U, 14 logical
  CPUs, 15404 MiB RAM, `/dev/kvm` present.
- **Build:** dev profile (workspace `opt-level = 1`), cargo/rustc 1.100.1.
- **Load:** shared host, `loadavg` 4.05 9.35 12.29 at start (the preceding minutes were busier).
  Earlier runs during a busy period (loadavg near 19) had much wider ranges and medians up
  to ~10x slower; both median and best (minimum) are listed so runs can be compared.
- **Wall time:** 11.7 s for the whole harness (3 boot runs at the 3 s timeout + image + seal).
- **Scope:** new files only under `crates/dome-cli/examples/bench/`, this document, and
  `evidence/task-55-benchmarks.txt`. `crates/dome-cli/Cargo.toml` is unchanged; no
  dependency was added.

## Results

| Measurement | Result | How it was measured |
|---|---:|---|
| Minimal chamber boot | **1.34 s median** (1.32–1.36 s, 3 boots) | guest kernel printk timestamp when `dome-init` reports it is idle; 128 MiB guest |
| Host memory during that boot | **+79.0 MiB peak** (VmHWM 5.8 → 84.9 MiB) | harness process high-water mark before/after three boots; 128 MiB guest configured |
| `.dome` suite 1 write (4 MiB) | **111.7 MiB/s median, 113.6 best** (35.8 ms median; 35.2–38.0 ms) | `write_container` + `fs::write`, 5 runs after a warm-up |
| `.dome` suite 1 read (4 MiB) | **173.7 MiB/s median, 178.9 best** (23.0 ms median; 22.4–23.3 ms) | `fs::read` + `read_container`, 5 runs |
| `.dome` suite 2 write (4 MiB) | **70.2 MiB/s median, 74.7 best** (56.9 ms median; 53.6–58.7 ms) | `write_container_suite2` + `fs::write`, 5 runs |
| `.dome` suite 2 read (4 MiB) | **91.2 MiB/s median, 97.3 best** (43.8 ms median; 41.1–48.8 ms) | `fs::read` + `read_container_with`, 5 runs |
| Seal write (`write_seal`) | **59.8 ms median** (59.0–370.2 ms); 66.9 MiB/s median, 67.8 best | suite 2 seal of a synthetic 4 MiB memory section + metadata (4,194,444 bytes), 5 runs |
| Seal read (`read_seal`) | **40.4 ms median** (39.8–58.0 ms); 99.0 MiB/s median, 100.6 best | same artifact, verification + opening, 5 runs |

MiB/s is over plaintext payload (or the seal's encoded size). The raw harness output is in
`evidence/task-55-benchmarks.txt`.

## What each measurement is

- **`.dome` read/write** — a 4 MiB deterministic payload through the container writer and
  reader. Write includes container construction, per-chunk AES-256-GCM + SHA-256 and the
  file write; read includes the file read, signature verification (Ed25519 for suite 1;
  Ed25519 + ML-DSA-65 for suite 2) and decryption. Files live in the system temp directory
  (tmpfs here), there is no `fsync`, and the payload is small, so this is not a cold-disk or
  large-image number. It runs in the dev profile (`opt-level = 1`), so release throughput
  would be higher; a release build was not attempted on this memory-tight host.
- **Seal** — a synthetic `Seal` with a 4 MiB memory section, chamber/created/registers
  metadata, and the suite-2 container (`write_seal`, host tier `UNPROTECTED`). This measures
  the seal envelope (signing + chunk encryption), not a live chamber capture or memory
  export, and it does not exercise the hybrid key wrap.
- **Boot** — the `dome-minimal` kernel profile plus the static
  `target/x86_64-unknown-linux-musl/release/dome-init` wrapped in a fresh initramfs, booted
  with 128 MiB of guest RAM through `LinuxEngine::launch`. The recorded time is the guest
  kernel's own printk timestamp when `dome-init` prints `nothing to run, staying alive`.
  That marker is the closest available equivalent to a shell prompt: the minimal image has
  no shell, and this is the same ready state the foundation boot test waits for. The
  timestamp starts at guest kernel entry and excludes host engine setup before the vCPU
  runs. The idle guest cannot power the VM off under this engine (`Power off not available:
  System halted instead`), so each launch call ends at the 3 s watchdog timeout; the guest
  timestamp, not the timeout, is the boot time.
- **Memory** — `/proc/self/status` `VmHWM` of the harness process before and after the three
  boots. `LinuxEngine`/`BootOutcome` expose no per-chamber memory report, so this is the
  process high-water mark: kernel and initramfs reads, KVM structures, touched guest RAM
  and harness allocations. Untouched guest pages stay non-resident, which is why the delta
  (+79.0 MiB) is below the configured 128 MiB guest size. It is not an engine accounting API.

## Prerequisites and skips

The image and seal measurements need no special host. The boot and memory measurements
need Linux, `/dev/kvm`, an installed `dome-minimal` kernel profile
(`~/.local/share/dome/kernels/dome-minimal/vmlinuz`), and the static init built with
`cargo build --release --target x86_64-unknown-linux-musl -p dome-init`. When any of these
is missing, the harness prints an explicit `skipped: ...` line for boot and memory and
still records the image and seal numbers. On non-Linux the boot is skipped as
`the KVM engine is Linux-only`.

Scratch files are created under `std::env::temp_dir()` as `dome-bench-<pid>-<nanos>` and
removed on drop; nothing is written into the repository or a fixed shared path.

## Limits

- **Shared-host noise.** The host is shared with other builds. This run was near loadavg 4
  and most ranges are narrow, but one seal write sample was 370 ms (median 59.8 ms); earlier
  runs at loadavg ~19 were 2–10x slower on medians. Rerun on a quiet machine before
  comparing.
- **Dev profile.** Numbers were taken with `opt-level = 1`; do not compare them with release
  builds or other tools without re-running with the same profile.
- **Small sizes.** 4 MiB containers and seals; no parallelism, no `fsync`, no cold cache.
- **Boot definition.** In-guest time from kernel entry to dome-init ready, not wall-clock
  from process start; no shell prompt; idle guest ends at the 3 s timeout.
- **Memory is not per-chamber.** It is process `VmHWM`, not an engine report, and excludes
  anything done by a separate engine process or supervisor.
- **Not covered.** Sealed-disk/hybrid key-wrap throughput, release profile, cold disk I/O,
  multi-chamber concurrency, and Windows/macOS engines.
