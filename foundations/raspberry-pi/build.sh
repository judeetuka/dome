#!/bin/sh
# Build a Dome foundation from a Raspberry Pi OS Lite (arm64) userland.
#
# Raspberry Pi OS supplies the userland; Dome supplies the arm64 kernel and PID 1. This does
# not emulate a Raspberry Pi board: see README.md, "No full board emulation".
#
#   ./build.sh                                      fetch the pinned image, verify it, build
#   RPI_OS_IMAGE=/path/to/image.img.xz ./build.sh   use a local image, still verified
#   RPI_OS_IMAGE=/path/to/image.img RPI_OS_SHA256=<digest> ./build.sh
#                                                   use an already-decompressed image; its
#                                                   digest is the one you supply
#
# Output: ${OUT:-./output}/foundation/{vmlinuz,initramfs.cpio.gz,foundation.toml}

set -eu

here=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
out="${OUT:-$here/output}"

# The pinned Raspberry Pi OS Lite arm64 image. Changing the image means changing both the URL
# and the digest; RPI_OS_SHA256 exists only for a locally supplied image of another release.
release="2026-12-16"
image_name="2026-12-16-raspios-trixie-arm64-lite.img.xz"
image_url="https://downloads.raspberrypi.org/raspios_lite_arm64/images/raspios_lite_arm64-$release/$image_name"
image_sha256="2e140981dbf6fd89b1eaae434229b35cd263a25347a95d7bd87021fcf7da970f"

cache="${RPI_CACHE:-$HOME/.cache/dome/bases}"

kernel="${RPI_KERNEL:-${XDG_DATA_HOME:-$HOME/.local/share}/dome/kernels/dome-minimal-arm64/vmlinuz}"
init="${RPI_INIT:-$here/../../target/aarch64-unknown-linux-musl/release/dome-init}"
# RPI_OS_SHA256 exists for a locally supplied image of another release. It is not a way to
# accept a different file from the pinned URL: the URL and the digest are a pair, so overriding
# the digest while fetching the pinned release is refused rather than quietly trusted.
if [ -n "${RPI_OS_SHA256:-}" ] && [ -z "${RPI_OS_IMAGE:-}" ]; then
    die "RPI_OS_SHA256 applies only to a locally supplied image (RPI_OS_IMAGE); the fetched $release release is verified against its pinned digest $image_sha256"
fi

expected="${RPI_OS_SHA256:-$image_sha256}"

say() {
    printf '%s\n' "$*"
}

die() {
    printf 'error: %s\n' "$*" >&2
    exit 1
}

# --- 1. the image -----------------------------------------------------------
# A path from RPI_OS_IMAGE, or the pinned release in the shared base cache. Nothing is downloaded
# without being checked: the digest is verified below for cached and local files as well.

image="${RPI_OS_IMAGE:-}"
if [ -z "$image" ]; then
    image="$cache/$image_name"
    if [ ! -f "$image" ]; then
        mkdir -p "$cache"
        partial="$image.part"
        rm -f "$partial"
        say "fetching $image_url"
        if command -v curl >/dev/null 2>&1; then
            if ! curl -fsSL --retry 3 --retry-delay 5 --connect-timeout 30 -o "$partial" "$image_url"; then
                rm -f "$partial"
                die "cannot download $image_url"
            fi
        elif command -v wget >/dev/null 2>&1; then
            if ! wget -q -O "$partial" "$image_url"; then
                rm -f "$partial"
                die "cannot download $image_url"
            fi
        else
            die "need curl or wget to fetch $image_url (or set RPI_OS_IMAGE to a local image)"
        fi
        mv "$partial" "$image"
    fi
fi

if [ ! -f "$image" ]; then
    die "no image at $image"
fi

# --- 2. verify the checksum before reading a byte of it ---------------------
# The digest is the only thing that says the file is the release the recipe was written for.

if command -v sha256sum >/dev/null 2>&1; then
    actual=$(sha256sum -- "$image" | awk '{print $1}')
elif command -v shasum >/dev/null 2>&1; then
    actual=$(shasum -a 256 -- "$image" | awk '{print $1}')
elif command -v openssl >/dev/null 2>&1; then
    actual=$(openssl dgst -sha256 "$image" | awk '{print $NF}')
else
    die "need sha256sum, shasum or openssl to verify $image"
fi

expected=$(printf '%s' "$expected" | tr 'A-F' 'a-f')
actual=$(printf '%s' "$actual" | tr 'A-F' 'a-f')

case "$expected" in
    ''|*[!0-9a-f]*) die "the expected sha256 for $image is not a 64-character hex digest: $expected" ;;
esac
if [ "${#expected}" -ne 64 ]; then
    die "the expected sha256 for $image is not a 64-character hex digest: $expected"
fi

if [ "$actual" != "$expected" ]; then
    printf '%s\n' \
        "error: checksum mismatch for $image" \
        "  expected: $expected" \
        "  actual:   $actual" \
        "refusing to build from an image that is not the pinned release" >&2
    exit 1
fi
say "verified sha256 $actual"

case "$image" in
    *.zip|*.img.xz|*.img) ;;
    *) die "RPI_OS_IMAGE must be a .zip, .img.xz or .img: $image" ;;
esac

# --- 3. extract the root filesystem ----------------------------------------
# No root and no loop mount: guestfish reads the ext4 partition through its own appliance.
# This is the step that needs tools beyond a shell, and the step that fails loudly if they are
# absent. The FAT boot partition and the Raspberry Pi firmware are not extracted; Dome boots its
# own kernel and initramfs.

if ! command -v guestfish >/dev/null 2>&1; then
    die "extracting the root filesystem needs guestfish (libguestfs); install it, or extract the image's ext4 root partition yourself (debugfs and sfdisk can, by hand) and use the builder directly"
fi

for tool in tar cpio gzip; do
    if ! command -v "$tool" >/dev/null 2>&1; then
        die "need $tool to assemble the initramfs"
    fi
done

mkdir -p "$out"
work="$out/.work.$$"
rootfs="$work/rootfs"
disk="$work/raspios.img"
disk_is_input=0
rm -rf "$work"
mkdir -p "$work" "$rootfs"

cleanup() {
    rm -rf "$work"
}
trap cleanup EXIT HUP INT TERM

case "$image" in
    *.img.xz)
        if ! command -v xz >/dev/null 2>&1; then
            die "need xz to decompress $image (install xz-utils)"
        fi
        say "decompressing $image (several GiB; this takes a while)"
        if ! xz -dc "$image" > "$disk"; then
            die "cannot decompress $image; is it an .img.xz?"
        fi
        ;;
    *.zip)
        if ! command -v unzip >/dev/null 2>&1; then
            die "need unzip to read $image"
        fi
        entry=$(unzip -Z1 "$image" | awk '/\.img$/ {print; exit}')
        if [ -z "$entry" ]; then
            die "no .img inside $image"
        fi
        say "extracting $entry from $image"
        if ! unzip -p "$image" "$entry" > "$disk"; then
            die "cannot extract $entry from $image"
        fi
        ;;
    *.img)
        # Already decompressed, often by the tool that wrote it to an SD card. Read it in place:
        # copying several GiB to make a copy is not a step this script needs.
        disk="$image"
        disk_is_input=1
        say "using the decompressed image $image"
        ;;
esac

if ! filesystems=$(guestfish --ro --format=raw -a "$disk" run : list-filesystems); then
    die "guestfish could not read $disk"
fi
rootdev=$(printf '%s\n' "$filesystems" | awk -F: '$2 ~ /ext[234]/ {print $1; exit}' | tr -d '[:space:]')
if [ -z "$rootdev" ]; then
    die "no ext2/ext3/ext4 root filesystem in $disk; is this a Raspberry Pi OS Lite arm64 image?"
fi

say "extracting $rootdev (the large userland)"
if ! guestfish --ro --format=raw -a "$disk" -m "$rootdev" tar-out / - > "$work/rootfs.tar"; then
    die "guestfish could not extract $rootdev from $disk"
fi

# Device nodes are left out: dome-init mounts devtmpfs, and tar cannot mknod as an ordinary user.
if ! tar -xf "$work/rootfs.tar" --no-same-owner --same-permissions \
    --exclude='dev/*' --exclude='./dev/*' -C "$rootfs"; then
    die "cannot unpack the extracted root filesystem"
fi
rm -f "$work/rootfs.tar"
if [ "$disk_is_input" = 0 ]; then
    rm -f "$disk"
fi

# --- 4. our init, our kernel ------------------------------------------------
# dome-init is the only program the kernel runs. It is static, so the userland's libraries cannot
# stop it starting; the Pi OS /sbin/init remains in the image but is not run.

if [ ! -f "$init" ]; then
    die "no aarch64 dome-init at $init; build one with: cargo build --release --target aarch64-unknown-linux-musl -p dome-init (or set RPI_INIT)"
fi

machine=$(od -An -tx1 -j18 -N2 "$init" | tr -d '[:space:]')
if [ "$machine" != "b700" ]; then
    die "$init is not an aarch64 ELF (e_machine is 0x$machine); build dome-init for aarch64-unknown-linux-musl"
fi

rm -f "$rootfs/init"
cp "$init" "$rootfs/init"
chmod 0755 "$rootfs/init"

if [ ! -f "$kernel" ]; then
    die "no arm64 kernel at $kernel; build one with: dome kernel build --version 7.3.6 --profile dome-minimal-arm64 --arch arm64 (or cargo run -p dome-cli -- ...), or set RPI_KERNEL"
fi

magic=$(od -An -tx1 -j56 -N4 "$kernel" | tr -d '[:space:]')
if [ "$magic" != "41524d64" ]; then
    die "$kernel is not an arm64 kernel image (expected the ARMd magic at offset 56, found $magic)"
fi

# --- 5. Pi-specific userland tools, as stubs where the image has none ------
# vcgencmd and raspistill need the VideoCore firmware and mailbox, which no Dome chamber has.
# An honest stub is better than a silently missing tool. Existing binaries or symlinks in the
# image are kept: they are the image's userland, even though they cannot work without the board.

for tool in vcgencmd raspistill; do
    target="$rootfs/usr/bin/$tool"
    if [ -e "$target" ] || [ -L "$target" ]; then
        say "keeping the image's $tool"
    else
        mkdir -p "$rootfs/usr/bin"
        {
            printf '%s\n' '#!/bin/sh'
            printf '%s\n' '# Dome Raspberry Pi OS foundation: no full board emulation.'
            printf '%s\n' '# This tool needs Raspberry Pi firmware/VideoCore hardware, which Dome does not emulate.'
            printf '%s\n' 'echo "${0##*/}: not available: Dome does not emulate the Raspberry Pi VideoCore or BCM2835/BCM2711 hardware" >&2'
            printf '%s\n' 'exit 1'
        } > "$target"
        chmod 0755 "$target"
        say "added a $tool stub (the image does not carry one)"
    fi
done

mkdir -p "$rootfs/etc/dome"
{
    printf '%s\n' "base=raspberry-pi-os-lite"
    printf '%s\n' "release=$release"
    printf '%s\n' "arch=aarch64"
    printf '%s\n' "board_emulation=none"
    printf '%s\n' "gpio=brokered"
} > "$rootfs/etc/dome/raspberry-pi"

for directory in dev proc sys tmp; do
    mkdir -p "$rootfs/$directory"
done

# --- 6. pack and assemble ---------------------------------------------------

say "packing the userland into initramfs.cpio.gz (gzip -1: the cheapest compression is the fastest to unpack on an emulated CPU)"
cpio_file="$work/rootfs.cpio"
if ! (cd "$rootfs" && find . -mindepth 1 -print0 | LC_ALL=C cpio --null -o --format=newc --quiet) > "$cpio_file"; then
    die "cannot pack the root filesystem into a cpio archive"
fi

if ! gzip -1 -c "$cpio_file" > "$work/initramfs.cpio.gz"; then
    die "cannot compress the initramfs"
fi
rm -f "$cpio_file"

foundation="$out/foundation"
stage="$work/foundation"
mkdir -p "$stage"
cp "$kernel" "$stage/vmlinuz"
cp "$work/initramfs.cpio.gz" "$stage/initramfs.cpio.gz"

{
    printf '%s\n' "name=dome/raspberry-pi"
    printf '%s\n' "arch=aarch64"
    printf '%s\n' "init=/init"
    printf '%s\n' "kernel=dome-minimal-arm64"
    printf '%s\n' "created=$(date +%s)"
    printf '%s\n' "static_linking=false"
} > "$stage/foundation.toml"

rm -rf "$foundation"
mv "$stage" "$foundation"

size=$(du -sk "$foundation" | cut -f1)
say "built $foundation: $size KiB"
say "  kernel:      $kernel"
say "  init:        $init"
say "  userland:    Raspberry Pi OS Lite $release (aarch64), dynamically linked"
say "  board:       no SoC emulation; GPIO is brokered, not raw registers (README.md)"
