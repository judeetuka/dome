# Raspberry Pi OS userland foundation

Raspberry Pi OS Lite (arm64) as the userland of an arm64 foundation. Dome supplies the arm64
kernel (`kernels/dome-minimal-arm64.fragment`, profile `dome-minimal-arm64`) and our static
`dome-init` as PID 1; Raspberry Pi OS supplies its userland. The image's `/sbin/init` remains in
the root filesystem and is not run.

## No full board emulation

**No full board emulation.** No BCM2835/BCM2711 SoC emulation, no VideoCore firmware, no
hardware claim for `vcgencmd` or `raspistill` - they need the VideoCore mailbox and, where the
image carries them, they are kept or an honest failing stub is put in their place. **GPIO is
proxying via the broker** (see `docs/threat-model/hardware-apertures.md`), not board registers.
This is a userland foundation for arm64 chambers, not a Raspberry Pi emulator.

## Prerequisites

- The arm64 kernel profile: `dome kernel build --version 7.3.6 --profile dome-minimal-arm64 --arch arm64`
- A static aarch64 init: `cargo build --release --target aarch64-unknown-linux-musl -p dome-init`
- `guestfish` (libguestfs) with `xz`, `tar`, `cpio`, `gzip` for extracting the root filesystem
  (the FAT boot partition and firmware are not extracted)
- A Raspberry Pi OS Lite arm64 image (release pinned in `build.sh`, sha256 checked before use).
  ~560 MB compressed on disk (2026-12-16 raspios_lite_arm64 trixie).

## Build

```sh
./build.sh                                   # fetch the pinned image, verify, build
RPI_OS_IMAGE=/path/to/raspios.img.xz ./build.sh
RPI_OS_IMAGE=/path/to/raspios.img RPI_OS_SHA256=<digest> ./build.sh   # local decompressed image
```

Output: `${OUT:-./output}/foundation/{vmlinuz,initramfs.cpio.gz,foundation.toml}`.

## Status (measured)

- Pinned image downloaded and verified: sha256 `2e140981...` matched.
- A `guestfish` extraction of `/dev/sda2` from the image was attempted on 2026-12-16 and failed
  while unpacking firmware into the working rootfs: `tar: Cannot write: Disk quota exceeded`.
  That is a host quota limit, not a script failure - **the Pi foundation has not been built or
  booted here**. Free host quota (or run on a machine with room for the ~3.5 GiB rootfs) and
  rerun `./build.sh`. The script verifies the image digest and aarch64 init/kernel ELF before
  packing, and refuses a mismatched checksum.

## What was exercised

- `sh -n build.sh` parses; checksum mismatch is refused (tested with a temp file);
- structure checks for the expected foundation files (vmlinuz, initramfs.cpio.gz, foundation.toml);
- the README's no-board-emulation and GPIO-proxy statements are asserted by `crates/dome-cli/tests/raspberry_pi_recipe.rs`.
