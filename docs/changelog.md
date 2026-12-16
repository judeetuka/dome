# Changelog

Dome workspace version 0.1.0, milestones M1-M9. Dates covered: 2026-11-21 to 2026-12-16.

This entry is derived from the commit history and the recorded evidence under `evidence/`; where
the plan and the code differ, the code and the evidence are what is described here. It lists
features that exist in the tree, not intentions. Known limits are recorded at the end.

## Wave 0 - risk retirement and decisions

- **KVM spike (T59).** A real Linux kernel boots on KVM with no QEMU involved: 64 MiB of guest
  RAM via `vm-memory`, bzImage loaded through `linux-loader`, a 16550 UART MMIO region serviced
  on `KVM_EXIT_MMIO`, one vCPU in real mode booting through the Linux boot protocol. Recorded
  in `docs/spike-kvm.md` and `crates/dome-engine/examples/kvm_spike.rs`.
- **Privilege model (T60).** ADR 0001 settles M4 on zero privilege: user-owned delegated cgroups
  and user namespaces, no daemon and no root.
- **CLI contract (T61).** `docs/cli-contract.md` freezes the command grammar, flag style and
  stable exit codes (0 success, 2 usage, 3 validation, 4 host capability missing, 5 engine
  failure).
- **Repo hygiene (T62).** LICENSE files, `assets/`, and the evidence policy are in place.

## M1 - Blueprint, validation, CLI and CI

- **Verification pipeline (T1).** GitHub Actions runs the four-command baseline: `cargo fmt
  --check`, `cargo check`, `cargo test --workspace`, `cargo clippy --workspace --all-targets --
  -D warnings`.
- **Typed errors (T3).** Per-crate error types built with `thiserror`; `dome-core::DomeError`
  covers shared validation.
- **Blueprint model (T4).** `dome-config` parses `.cell.toml` into a typed `Blueprint` (a
  `CellSpec` plus device aperture declarations) and renders it back through the same schema.
- **Validation (T6).** Blueprint rules are checked in one pass and every fault is reported at
  once: required fields, minimum memory and storage, CPU count, port conflicts, duplicate
  publications, blocked host roots, aperture shape and device-access opt-in.
- **CLI (T5).** The `dome` binary is migrated to clap with subcommands and stable exit codes.
  `dome validate <cell.toml>` parses and validates without touching the host;
  `dome doctor [--format toml|human] [--fixtures PATH]` reports read-only host capabilities.
- **Host probes (T7).** `dome-host-linux` reads procfs and sysfs (KVM, CPU virtualization
  flags, IOMMU groups, VFIO, cgroups v2, seccomp, Landlock, network namespaces, assembler) and
  enumerates PCI candidates through `dome-device`; the TOML report has schema version 1.
- **Test utilities (T8).** `dome-test-utils` provides shared fixtures, a fake Linux host root,
  embedded blueprint fixtures and a TOML round-trip assertion.
- **M1 integration tests (T9).** Blueprint parse and validate, CLI contract, doctor output and
  round-trip tests, including edge cases.

## M2 - The `.dome` format and cryptography

- **`dome-crypto` (T10).** A thin wrapper over reviewed primitives: AES-256-GCM for
  authenticated encryption, SHA-256 digests, Ed25519 signatures and age X25519 key wrapping.
  Every public function names the primitive it wraps; no cipher, mode, KDF or signature scheme
  is invented. See `crates/dome-crypto/SECURITY.md`.
- **Container layout (T11).** A fixed-width header (magic `DOME`, version, manifest length,
  suite byte and manifest nonce) and a footer whose length depends on the suite.
- **Writer (T12).** The manifest is encrypted with AES-256-GCM; the payload is split into
  64 KiB chunks, each sealed with a random nonce and accompanied by a SHA-256 plaintext hash in
  the chunk table; the whole signed region is signed before the footer is appended.
- **Reader (T13).** Parses the fixed header, derives the footer length from the suite, verifies
  the signature before believing any declared length or offset, decrypts the manifest, bounds-
  checks the chunk table, decrypts each chunk and checks its hash. Wrong key, tampered bytes,
  truncated files, a moved chunk, unknown versions and unknown suites are typed errors.
- **M2 integration (T14).** Round trips spanning multiple chunks, wrong-key and wrong-signature
  rejection, moved-chunk detection, truncation, stable framing, and a container surviving
  age key wrap and unwrap.
- **Post-quantum suite 2 (T68).** A header suite byte, suite-aware footer framing, dual
  signatures (Ed25519 **and** ML-DSA-65, both required) and a suite-2 file-key wrapping
  primitive (X25519 + ML-KEM-768 per RFC 10024, HKDF-SHA256, AES-256-GCM) in
  `dome-crypto::pq`. Suite-1 readers refuse suite-2 containers and vice versa. See the limits
  section: the CLI release and export path still wraps file keys with age X25519.

## M3 - Linux KVM engine

- **KVM back end (T15-T16).** `LinuxEngine` talks to KVM through `kvm-ioctls`; the portable
  `Engine` trait, `EngineCapabilities`, host OS and architecture, acceleration, storage modes,
  `ConfidentialMemory` and IOMMU reporting are in `dome-engine`. A missing hypervisor is a
  reported capability, never a fabricated success.
- **Guest memory (T17).** Guest RAM via `vm-memory` behind bounds-checked accessors.
- **Kernel loading (T18).** bzImage parsing, placement, the zero page, e820 map and boot
  protocol setup; a real Linux kernel boots in-engine.
- **vCPU lifecycle (T19).** vCPU creation, register setup, a run loop with typed exits, and a
  deny-by-default CPUID policy that clears CET and other unsupported features.
- **Process cage (T20).** The engine process is caged with user, mount and network namespaces,
  Landlock, seccomp, `no_new_privs`, non-dumpable and no core dumps, in the order the kernel
  requires (single-threaded prepare, cage, then threads). `cage_probe` exercises individual
  layers from a fresh process.
- **M3 integration (T21).** A real kernel is booted through the engine inside the cage and its
  console is captured; capability and failure paths are tested.
- **Device substrate (T63).** The pinned device model: 16550 UART and virtio-mmio transport
  with routing, plus the initramfs boot path. Later milestones add devices behind the same
  transport.

## M4 - Chamber lifecycle

- **cgroups v2 (T22).** Per-chamber limits (memory, CPU, pids) are written into the user's
  delegated cgroup subtree with no privilege; processes are attached and the group is
  destroyed with the chamber.
- **Network namespace and perimeter (T23).** Each chamber plans and owns its network namespace;
  port publications are validated (privileged ports, duplicates, unsupported protocols). A
  framed socketpair relay carries host ports into the chamber's namespace, multiplexing
  connections without leaving a host listener inside the namespace.
- **Chamber orchestrator (T24).** Creation is ordered: cgroup, relay channel, engine child with
  the control channel on fd 3, cgroup attachment, then namespace work in the child.
- **Run, stop and health (T25).** Docker-shaped lifecycle: a chamber runs until its main
  process exits; `dome stop` sends a signal, waits a grace period and then forces; health is a
  status alongside the main state, not a terminator; `dome ps` lists chambers from the
  registry.
- **Seal (T26).** Post-mortem capture of guest memory and vCPU registers, stored as a suite-2
  `.dome` container with named sections (chamber, time, foundation, cell, memory, registers);
  tampering breaks the signature and a wrong key does not open it.
- **Export and import (T27).** A self-contained package of a chamber: cell blueprint, foundation
  name, seal, its wrapped key, logs and provenance, in one signed suite-2 container. Host-
  specific absolute paths are refused and the manifest base path is rewritten to a portable
  name. `dome export` and `dome import` are implemented.
- **Release loop and protection tiers (T28).** Two release models from ADR 0004: a **sealed**
  release that runs only where guest memory is confidential (TDX, SEV-SNP or a shielded VM),
  and a **portable** release that runs anywhere and reports the protection it actually got.
  Provenance (`distribution`, `protection`, `degraded`) is written inside the signed payload.
  `dome keygen`, `dome release` and `dome inspect` are implemented; `dome release --seal`
  produces a sealed release, and the default is portable.
- **Restart policy (T69).** `no`, `on-failure[:max]`, `always` and `unless-stopped`; durable
  state records are written atomically, a corrupt record does not hide the others, and host
  restart reconciliation resumes what was running without overriding an operator stop.
- **Content-addressed store (T64).** Foundations are stored once by SHA-256 of architecture and
  bytes; chambers get writable layers (reflink where the filesystem supports it, copy
  otherwise); commits turn a layer into a reusable foundation; `dome foundation
  list|commit|prune` manages the store.

## M5 - Foundation builder and in-chamber installation

- **Foundation recipes (T71, T29-T31).** There is no base image: a foundation is the dependency
  closure of what the recipe names. The recipe model has sections for release and build
  packages, version pins, shell, init, static linking (the default; the C library is added when
  dynamic linking is chosen), base, installer, artifacts and discovery includes. Build-stage
  packages never ship. Stacks (`.stack.toml`) declare services, their dependencies and ordering;
  cycles and unknown dependencies are refused. An empty recipe builds a kernel plus an init.
- **Kernel profiles (T31).** `dome kernel build` fetches a pinned kernel, applies the checked-in
  fragment and installs the image under a profile; `dome kernel import` and `list` do the rest.
  The `dome-minimal` profile (Linux 7.3.6) builds with the drivers the engine exposes, no
  modules, and SMP disabled because the engine describes no CPU topology.
- **Foundation build (T32, T83).** `dome build --recipe` writes a foundation directory: kernel,
  gzipped cpio initramfs, manifest, optional disk. The initramfs builder writes the kernel's
  `newc` format and compresses with gzip; paths that escape the root are refused. The disk
  formatter writes ext2 (journal-less) without a host tool, producing a disk the kernel's ext4
  driver mounts; `dome-init` mounts it at `/data`, and writes outlive the chamber.
- **Distribution bases (T84).** `base = "alpine"` fetches a pinned Alpine minirootfs, verifies
  the published SHA-256 and merges it into the initramfs; the Alpine busybox shell runs in a
  chamber. The default foundation stays minimal and carries no distribution.
- **Shells, userland and trust (T74-T75).** `dome shell import` installs only statically linked
  shell profiles (bash and busybox were built for this); the image carries the shell it names.
  `dome-userland` is a static multi-call binary providing `chmod`, `chown`, `sync`, `env`, `id`
  and `whoami`. The builder records the host user as the chamber identity and copies the host
  CA bundle into the image as a data file, with no package manager needed.
- **Mise as the package source (T30, T74).** Recipes name tools and options; the builder writes
  the configuration the way mise reads it, covering mise's backends and per-tool options, and
  several package managers can be needed at once. `mise install` inside the chamber performs
  the install; the host contributes no toolchains.
- **In-chamber fetch (T32, T73).** `dome-fetch` is a static fetcher that speaks HTTPS through
  `ureq`/`rustls`, uses Dome's own tar and gzip reader, and verifies the publisher's SHA-256
  before installing a release archive. `--get`, `--unpack`, `--install` and `--dns-probe` are
  implemented. A recipe with packages but no static installer is refused.
- **Network path for the chamber (T76).** The packet layer parses and builds Ethernet, IPv4,
  ICMP, UDP and TCP by hand; user-mode NAT answers ARP, ICMP and DNS and relays TCP through a
  socket side in `dome-supervisor`; virtio-net has receive and transmit queues and no offloads;
  the engine announces virtio-mmio windows on the kernel command line and raises interrupts via
  irqfd; guest addressing is static (10.0.2.15/24, gateway 10.0.2.2). Measured in a chamber:
  DNS, TCP and TLS to a real host; mise installed, then `node@20` installed and ran.
- **Buildroot recipe (T29).** `foundations/buildroot/` has a minimal config, a build script and
  a README; the config and script shape are tested, but the build has not been exercised here.

## M6 - Sentinel protocol and display

- **Sentinel protocol (T33).** A framed protocol: `u16` type, `u32` length, little-endian, then
  payload. Messages are Heartbeat, FreezeRequest, FreezeComplete, ResizeRequest,
  ShutdownRequest and CapabilityAnnounce. A declared length is refused before allocation;
  malformed frames are typed errors; golden-byte tests pin endianness. Trust model in
  `docs/sentinel.md`: telemetry is advisory, a compromised chamber can lie.
- **Guest sentinel (T34).** `dome-sentinel`: virtio-vsock (CID 2) by default or `--transport
  stdio`; announces protocol version 1 and only the FilesystemFreeze capability; heartbeats;
  on FreezeRequest syncs and issues `FIFREEZE` on `/data` only when `/data` is a separate
  mount; on ShutdownRequest syncs and exits. Built foundations embed it at
  `usr/bin/dome-sentinel`.
- **Host handler (T35).** Liveness from heartbeats with an injectable clock, freeze request
  id correlation, advisory resize and shutdown events. Nothing received is used for security,
  resource enforcement or audit authority.
- **Display (T36).** `dome-display`: RFB 3.8 over loopback TCP, Raw encoding only, 32bpp BGRA
  framebuffer, `SharedFramebuffer`, `SetPixelFormat` repacking, raw key and pointer events, and
  a `DisplayBackend` trait. Security type None, and the listener is always `127.0.0.1`; SPICE
  and Wayland seamless display are not implemented.
- **M6 integration (T37).** Sentinel embedded in a built foundation, host and guest sentinel
  speaking over stdio, a freeze answer reaching a sealed artifact, and an RFB handshake over
  real TCP.

## M7 - Hardware apertures

- **File aperture (T38).** A 9P2000.L server behind virtio-9p. One resolver confines every
  name inside the share root: no absolute paths, `..` is refused, symlinks cannot escape.
  Measured in a chamber: host directory mounted at `/work`, read and write in both directions.
  Recipes take `[share]` with `mode = "read-only"` or `"read-write"`; a read-only share refuses
  writes, creates, removes and open-for-write at the server. ADR 0005 records the design.
- **GPIO broker (T39).** `GpioBroker` over declared apertures: guest-to-host line mapping,
  direction enforcement, a write rate limit with an injectable clock, and refusal of unknown or
  duplicate lines. It is proxying, not board emulation. No libgpiod FFI and no virtio-gpio
  device exist yet.
- **PCI/USB aperture policy (T41).** `PciAperture` and `UsbAperture` declarations; validation
  requires `device_access = "explicit_apertures"`; a host without an enforced IOMMU is refused
  with a typed error. This is a policy model: no passthrough device is wired.
- **Threat model (T40).** `docs/threat-model/hardware-apertures.md` states that hardware
  apertures are HIGH RISK, need explicit opt-in, and are refused unless the IOMMU contains
  DMA; it covers PCI, USB, GPU and GPIO and records enforcement status and open limits. No
  hardware aperture is enabled on this host.
- **M7 integration (T42).** A read-only share is exercised in a real chamber (read succeeds,
  write refused, no host-side file appears); share mode parsing and the threat-model document
  are asserted.

## M8 - macOS and Windows capability detection

- **Platform engine shapes (T43-T47).** `HostOs`, `CpuArch` and the portable
  `EngineCapabilities` matrix. `MacOSEngine` probes Apple Hypervisor support
  (`sysctl -n kern.hv_support`); `WindowsEngine` probes `WinHvPlatform.dll` under System32.
  Both are compiled only on their own platform and refuse every launch with
  `EngineError::DeviceUnavailable`; engine names are `linux-kvm`, `macos-hypervisor` and
  `windows-whp`. `dome doctor` reports a `platform_engine` record in TOML and human output.
- **M8 tests (T48).** Capability matrix over OS, architecture and hypervisor availability;
  probe parsers; LinuxEngine conformance; doctor platform record; cross-target compile checks.
  No macOS or Windows VMM back end exists yet.

## M9 - ARM64 foundations

- **ARM64 kernel (T49).** The `dome-minimal-arm64` profile (allnoconfig base plus an arm64
  fragment) builds Linux 7.3.6; the image importer accepts the arm64 header; the kernel boots
  under QEMU TCG to an aarch64 init. An ignored boot test covers it. The Dome engine has no
  arm64 back end.
- **Device trees (T65).** `dome kernel dtb` writes a flattened device tree (nodes, properties,
  a strings block, memory reservations, big-endian cells). `dtc -I dtb -O dts` accepts it and
  a kernel boots from it under QEMU; the fixes recorded include PSCI, interrupt parents,
  PL011 clocks and GIC selection.
- **ARM64 recipes (T50).** The Alpine aarch64 base builds an approximately 12 MB foundation
  and its busybox ELF is checked; the Buildroot arm64 config is written but not exercised. The
  foundation still embeds the host-built (x86_64) sentinel.
- **Raspberry Pi OS foundation (T51).** A build script pins an image and its SHA-256, extracts
  the root filesystem with guestfish, keeps `vcgencmd`, stubs `raspistill` and writes a marker.
  It built an approximately 1.5 GiB initramfs on an external disk; it has not been booted.
  No board emulation is claimed; GPIO is proxying.
- **M9 tests (T49-T51, T65).** arm64 boot (ignored), arm64 recipe tests, Raspberry Pi recipe
  tests and device-tree tests.

## Cross-cutting additions

- **Sealed disks (T81).** `dome build` can seal a chamber disk: a fresh data key, a hybrid
  X25519 + ML-KEM-768 key wrap, ChaCha20-Poly1305 units with the unit index as nonce and AAD,
  and optional binding to the chamber measurement (SHA-256 over kernel and initramfs). The
  plaintext image is formatted in `/dev/shm` and removed after sealing; the key file uses the
  `dome-key-v2` text format. Measured in a chamber: the sentence written by the guest is absent
  from the sealed media. The key file itself is plain text.
- **Access-point design (T77).** ADR 0006 records the outbound-tunnel access-point design; the
  relay and resolver groundwork in `dome-supervisor::user_net` is tested. The access point
  itself (tunnels, SNI passthrough, certificates, domain verification) is not implemented.
- **Documentation (T54, T58).** Crate-level `//!` documentation for all 19 crates,
  `crates/dome-crypto/SECURITY.md`, a refreshed `crates/dome-image/SECURITY.md`, and this
  changelog.
- **Design records.** ADR 0001 (privilege), 0002 (isolation), 0003 (post-quantum), 0004
  (release models and tiers), 0005 (shared filesystems), 0006 (access points); `docs/device-set.md`,
  `docs/foundations.md`, `docs/sentinel.md`, `docs/threat-model/hardware-apertures.md`,
  `docs/spike-kvm.md`, `docs/kernel.md` and `docs/cli-contract.md`.

## Release notes and known limits

- **Only Linux/KVM launches a chamber.** macOS and Windows are capability-detection stubs; ARM64
  has recipes and a kernel boot under QEMU but no engine back end. A foundation never runs
  across CPU architectures.
- **Unbuilt recipes.** The Buildroot minimal recipe and the arm64 Buildroot config are written
  but not built; the arm64 Alpine foundation was not booted; the Raspberry Pi OS foundation was
  built but not booted.
- **Seals are local cache.** No portability across engines, hosts or architectures, and no
  migration promise; the capture is post-mortem (memory and registers only) and holds the whole
  guest memory in host RAM while sealing.
- **Post-quantum status.** Suite-2 signatures are hybrid (Ed25519 + ML-DSA-65), but `dome
  release` and `dome export` still wrap the file key with age X25519 (classical). The hybrid
  suite-2 key-wrap primitive in `dome-crypto::pq` is tested but not wired into the CLI. No
  published known-answer vectors for the RFC 10024 composition are checked in (T68 criterion
  open).
- **Sealed-disk key file** is plain text and not permission-managed by the code; protect it as a
  private key.
- **Hardware apertures.** PCI, USB and GPU passthrough are policy and threat-model only, not
  implemented; GPIO is a broker model with no host pin backend and no virtio-gpio device; file
  sharing is 9P only (no virtio-fs).
- **Stacks** are configuration only; no stack runtime orchestration is implemented.
- **In-chamber install** needs a static `dome-fetch`, which needs a musl C toolchain to build;
  the workspace configures `musl-gcc` for that target.
- **Plugins and obfuscation.** `dome-plugin` is contract types only (no loader, signing or
  runtime), and `dome-obfuscation` is anti-strings hygiene, not a security boundary.
- **Open in `PLAN.md` at this point:** T55 benchmarks, T56 cargo-fuzz targets, T57
  macOS/Windows CI matrix, T66 portability and size-budget spec, and T67 maximal-isolation
  baseline remain unticked. Documentation (T54) and this changelog (T58) are delivered.
