# A foundation from Buildroot

The pieces answer: musl, busybox, our kernel profile, no distribution and no package manager on
the device. Buildroot assembles the userland; `kernels/dome-minimal.fragment` decides the kernel.

## Prerequisites

- Buildroot **2024.02 or newer**, unpacked somewhere. Not bundled here.
- The usual host tool set for a kernel and a C library: `make`, a C compiler, `bison`, `flex`,
  `bc`, `libssl-dev`, `rsync`, `cpio`, `unzip`.

## Build

```sh
BUILDROOT_DIR=/path/to/buildroot ./build.sh
```

Output: `output/foundation/` - `vmlinuz`, `initramfs.cpio.gz`, `foundation.toml`. The script
refuses to finish above 50 MiB.

## Status, honestly

The recipe is written and its shape is checked by `cargo test -p dome-cli --test buildroot_recipe`,
which validates the defconfig, the script's syntax and the file layout. **The build itself has not
been exercised here**: Buildroot is not installed, and fetching it is a download this project's
budget does not assume.

What that means: the recipe is untested, not wrong. Someone with Buildroot can run it, and the
script will report exactly where it fails.
