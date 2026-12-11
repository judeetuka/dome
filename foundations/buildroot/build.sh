#!/bin/sh
# Build a foundation with Buildroot.
#
# Buildroot is a prerequisite, not something this script fetches: it is a large tree, and a build
# system that downloads its own build system is a build system nobody can audit.
#
#   BUILDROOT_DIR=/path/to/buildroot ./build.sh
#
# The output is a foundation directory in the shape the rest of Dome expects: a kernel, an
# initramfs, and a manifest answering the questions a directory cannot.

set -eu

here=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
out="${OUT:-$here/output}"

if [ -z "${BUILDROOT_DIR:-}" ]; then
    echo "set BUILDROOT_DIR to a Buildroot checkout" >&2
    exit 2
fi

if [ ! -f "$BUILDROOT_DIR/Makefile" ]; then
    echo "$BUILDROOT_DIR does not look like a Buildroot checkout" >&2
    exit 2
fi

mkdir -p "$out"

# The defconfig is handed to Buildroot explicitly, so the build does not depend on where this
# script was run from.
make -C "$BUILDROOT_DIR" O="$out" BR2_EXTERNAL="$here" \
    defconfig BR2_DEFCONFIG="$here/dome-minimal.config"

make -C "$BUILDROOT_DIR" O="$out" -j"$(nproc)"

kernel="$out/images/bzImage"
initramfs="$out/images/rootfs.cpio.gz"

for file in "$kernel" "$initramfs"; do
    if [ ! -f "$file" ]; then
        echo "the build did not produce $file" >&2
        exit 1
    fi
done

foundation="$out/foundation"
mkdir -p "$foundation"
cp "$kernel" "$foundation/vmlinuz"
cp "$initramfs" "$foundation/initramfs.cpio.gz"

{
    echo "name=dome/buildroot"
    echo "arch=x86_64"
    echo "init=/sbin/init"
    echo "kernel=dome-minimal"
    echo "created=$(date +%s)"
    echo "static_linking=true"
} > "$foundation/foundation.toml"

size=$(du -sk "$foundation" | cut -f1)
echo "built $foundation: $size KiB"

# Fifty megabytes is the ceiling a foundation should fit under; past it, the image is carrying
# something nobody asked for.
if [ "$size" -gt 51200 ]; then
    echo "larger than a foundation should be: 50 MiB is the ceiling" >&2
    exit 1
fi
