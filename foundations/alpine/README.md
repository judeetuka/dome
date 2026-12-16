# An arm64 foundation from Alpine

The recipe is `dome-arm64.toml`: an aarch64 foundation whose userland is Alpine's aarch64
minirootfs, merged with our arm64 kernel profile (`dome-minimal-arm64`) and an aarch64
`dome-init` as PID 1. Alpine answers for the shell, busybox and its package signing keys; the
kernel and the init are ours.

## Prerequisites

- A built `dome` CLI: `cargo build --release -p dome-cli`
- An aarch64 static init:

  ```sh
  cargo build --release --target aarch64-unknown-linux-musl -p dome-init
  ```

  This is the binary the recipe's init is replaced with. It goes to
  `target/aarch64-unknown-linux-musl/release/dome-init`; the x86_64 init from the default
  target is not an arm64 program and is not used here.
- The arm64 kernel profile installed under `dome-minimal-arm64` (see `docs/kernel.md`). The
  recipe names the profile; the CLI resolves it from
  `${XDG_DATA_HOME:-$HOME/.local/share}/dome/kernels/dome-minimal-arm64/vmlinuz`.
- `curl`, which the CLI uses to fetch the minirootfs on the first build.

## Build

```sh
cargo build --release -p dome-cli
./build-arm64.sh
```

Overrides: `DOME_BIN` (default `target/release/dome`), `DOME_INIT` (default the aarch64
`dome-init` above), `OUT` (default `foundations/alpine/output-arm64`). The script runs:

```sh
dome build --recipe foundations/alpine/dome-arm64.toml \
    --output "$OUT/foundation" --init "$DOME_INIT"
```

Output: `output-arm64/foundation/` - `vmlinuz`, `initramfs.cpio.gz`, `foundation.toml`.

## The Alpine aarch64 minirootfs

The version is pinned in `crates/dome-cli/src/alpine.rs` (`VERSION`, currently 3.25.0). The
archive is:

```text
https://dl-cdn.alpinelinux.org/alpine/v3.25/releases/aarch64/alpine-minirootfs-3.25.0-aarch64.tar.gz
```

`dome build` with `base = "alpine"` resolves `arch = "aarch64"` to Alpine's `aarch64`
naming, keeps the archive in `~/.cache/dome/bases/` and keeps the digest file beside it:

```text
~/.cache/dome/bases/alpine-minirootfs-3.25.0-aarch64.tar.gz
~/.cache/dome/bases/alpine-minirootfs-3.25.0-aarch64.tar.gz.sha256
```

On the first build the CLI downloads both; on every build it verifies the archive against the
`.sha256` Alpine publishes beside it, cached or fresh, before a byte of it reaches the image. A
wrong digest fails the build. The tar entries are unpacked into the initramfs with their modes
and symlinks; device nodes are left for init to create, and paths are normalized from the
archive's `./` roots. The base's entries are added first, then the builder writes our `/init`,
directories and metadata, so ours win where names coincide.

## Status, honestly

The recipe, its configuration and the aarch64 merge are exercised by
`cargo test -p dome-cli --test arm64_recipes`, which builds a foundation from this recipe when
the archive is cached and checks that `bin/busybox` in the initramfs is an aarch64 ELF
(`e_machine` 183).

What this does not do: the builder's optional defaults for the sentinel, fetcher and userland
are still the x86_64 workspace builds (`crates/dome-cli/src/foundation_build.rs`), so an image
built here has an aarch64 kernel, init and Alpine userland but may also carry an x86_64
`usr/bin/dome-sentinel` if that binary exists in `target/x86_64-unknown-linux-musl/release/`.
Booting the arm64 image is covered by `crates/dome-cli/tests/arm64_boot.rs` under QEMU TCG, not
by this recipe; our own engine has no arm64 support yet.
