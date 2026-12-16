#!/bin/sh
# Build an arm64 foundation from Alpine's aarch64 minirootfs.
#
# The built dome CLI does the work: it fetches the pinned minirootfs when the cache does not have
# it, verifies Alpine's digest, and merges the userland under our arm64 kernel and init.
#
#   cargo build --release -p dome-cli
#   cargo build --release --target aarch64-unknown-linux-musl -p dome-init
#   ./build-arm64.sh
#
# Overrides: DOME_BIN, DOME_INIT, OUT.
#
# Output: ${OUT:-./output-arm64}/foundation/{vmlinuz,initramfs.cpio.gz,foundation.toml}

set -eu

here=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
repo=$(CDPATH= cd -- "$here/../.." && pwd)
out="${OUT:-$here/output-arm64}"

dome="${DOME_BIN:-$repo/target/release/dome}"
init="${DOME_INIT:-$repo/target/aarch64-unknown-linux-musl/release/dome-init}"
recipe="$here/dome-arm64.toml"

if [ ! -x "$dome" ]; then
    echo "no dome CLI at $dome" >&2
    echo "build it with: cargo build --release -p dome-cli" >&2
    exit 2
fi

if [ ! -f "$init" ]; then
    echo "no aarch64 init at $init" >&2
    echo "build it with: cargo build --release --target aarch64-unknown-linux-musl -p dome-init" >&2
    exit 2
fi

mkdir -p "$out"
foundation="$out/foundation"

"$dome" build --recipe "$recipe" --output "$foundation" --init "$init"

archive="${HOME:-}/.cache/dome/bases/alpine-minirootfs-3.25.0-aarch64.tar.gz"
if [ -f "$archive" ]; then
    bytes=$(wc -c < "$archive" | tr -d ' ')
    echo "alpine base: $archive ($bytes bytes; digest verified by the build)"
fi

for file in vmlinuz initramfs.cpio.gz foundation.toml; do
    if [ ! -f "$foundation/$file" ]; then
        echo "the build did not produce $foundation/$file" >&2
        exit 1
    fi
done

size=$(du -sk "$foundation" | cut -f1)
echo "built $foundation: $size KiB"
