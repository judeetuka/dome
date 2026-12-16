#!/bin/sh
# Build a foundation with Buildroot.
#
# Buildroot is a prerequisite, not something this script fetches: it is a large tree, and a build
# system that downloads its own build system is a build system nobody can audit.
#
#   BUILDROOT_DIR=/path/to/buildroot ./build.sh                 # x86_64
#   ARCH=arm64 BUILDROOT_DIR=/path/to/buildroot ./build.sh      # aarch64
#
# The output is a foundation directory in the shape the rest of Dome expects: a kernel, an
# initramfs, and a manifest answering the questions a directory cannot.
#
# ARCH is x86_64 (the default) or arm64. An arm64 build writes output-arm64, uses the
# dome-minimal-arm64 defconfig with the arm64 kernel fragment, and produces Buildroot's arm64
# `Image`. Buildroot's internal toolchain builds the cross compiler itself, so a host with the
# usual Buildroot prerequisites is enough; an arm64 host works too.

set -eu

here=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)

arch="${ARCH:-x86_64}"
case "$arch" in
    x86_64|amd64)
        arch=x86_64
        out="${OUT:-$here/output}"
        defconfig="$here/dome-minimal.config"
        kernel_image=bzImage
        profile=dome-minimal
        kernel_config=""
        ;;
    arm64|aarch64)
        arch=aarch64
        out="${OUT:-$here/output-arm64}"
        defconfig="$here/dome-minimal-arm64.config"
        kernel_image=Image
        profile=dome-minimal-arm64
        kernel_config="$here/../../kernels/dome-minimal-arm64.fragment"
        ;;
    *)
        echo "unknown ARCH=$arch: use x86_64 or arm64" >&2
        exit 2
        ;;
esac

if [ -z "${BUILDROOT_DIR:-}" ]; then
    echo "set BUILDROOT_DIR to a Buildroot checkout" >&2
    exit 2
fi

if [ ! -f "$BUILDROOT_DIR/Makefile" ]; then
    echo "$BUILDROOT_DIR does not look like a Buildroot checkout" >&2
    exit 2
fi

if [ -n "$kernel_config" ] && [ ! -f "$kernel_config" ]; then
    echo "missing the arm64 kernel fragment: $kernel_config" >&2
    exit 2
fi

mkdir -p "$out"

# The defconfig is handed to Buildroot explicitly, so the build does not depend on where this
# script was run from.
if [ -n "$kernel_config" ]; then
    # The fragment is passed as an absolute path as well: the defconfig records a path relative
    # to this external tree for a reader, but the build must find the same file whatever output
    # directory it runs from.
    make -C "$BUILDROOT_DIR" O="$out" BR2_EXTERNAL="$here" \
        defconfig BR2_DEFCONFIG="$defconfig" \
        BR2_LINUX_KERNEL_CUSTOM_CONFIG_FILE="$kernel_config"

    make -C "$BUILDROOT_DIR" O="$out" -j"$(nproc)" \
        BR2_LINUX_KERNEL_CUSTOM_CONFIG_FILE="$kernel_config"
else
    make -C "$BUILDROOT_DIR" O="$out" BR2_EXTERNAL="$here" \
        defconfig BR2_DEFCONFIG="$defconfig"

    make -C "$BUILDROOT_DIR" O="$out" -j"$(nproc)"
fi

kernel="$out/images/$kernel_image"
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
    echo "arch=$arch"
    echo "init=/sbin/init"
    echo "kernel=$profile"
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
