# A foundation from Buildroot

The pieces answer: musl, busybox, our kernel profile, no distribution and no package manager on
the device. Buildroot assembles the userland; the kernel profile in `kernels/` decides the kernel.

Two architectures are wired in:

| `ARCH` | Defconfig | Kernel profile / fragment | Output | Kernel image |
| --- | --- | --- | --- | --- |
| `x86_64` (default) | `dome-minimal.config` | `dome-minimal` / `kernels/dome-minimal.fragment` | `output/` | `bzImage` |
| `arm64` | `dome-minimal-arm64.config` | `dome-minimal-arm64` / `kernels/dome-minimal-arm64.fragment` | `output-arm64/` | `Image` |

The arm64 defconfig sets `BR2_aarch64=y` and points
`BR2_LINUX_KERNEL_CUSTOM_CONFIG_FILE` at `kernels/dome-minimal-arm64.fragment`; `build.sh`
also passes that fragment as an absolute path to `make`, so the build finds it whatever output
directory it runs from. The x86_64 path and its output are unchanged.

## Prerequisites

- Buildroot **2024.02 or newer**, unpacked somewhere. Not bundled here.
- The usual host tool set for a kernel and a C library: `make`, a C compiler, `bison`, `flex`,
  `bc`, `libssl-dev`, `rsync`, `cpio`, `unzip`.
- For arm64: an aarch64 cross toolchain, or an arm64 host. Buildroot's internal toolchain builds
  the cross compiler itself; an external cross-compiler is not bundled or required by this
  recipe. Buildroot's build is a host-side cross build either way.

## Build

```sh
# x86_64
BUILDROOT_DIR=/path/to/buildroot ./build.sh

# arm64
ARCH=arm64 BUILDROOT_DIR=/path/to/buildroot ./build.sh
```

`ARCH` accepts `x86_64`/`amd64` and `arm64`/`aarch64`. `OUT` overrides the output directory.

Output: `output/foundation/` (x86_64) or `output-arm64/foundation/` (arm64) - `vmlinuz`,
`initramfs.cpio.gz`, `foundation.toml`. The manifest says `arch=aarch64` and
`kernel=dome-minimal-arm64` for the arm64 build. The script refuses to finish above 50 MiB.

## Status, honestly

The recipes are written and their shape is checked by
`cargo test -p dome-cli --test buildroot_recipe` (the x86_64 defconfig and script) and
`cargo test -p dome-cli --test arm64_recipes` (the arm64 defconfig, the fragment reference and
both scripts' syntax). **Neither Buildroot build has been exercised here**: Buildroot is not
installed, and fetching it is a download this project's budget does not assume. The arm64
recipe is untested, not proven; someone with Buildroot can run it, and the script will report
exactly where it fails.

The Alpine arm64 route in `foundations/alpine/` builds and merges a real aarch64 userland today
without Buildroot; this directory is for a Buildroot-assembled one.
