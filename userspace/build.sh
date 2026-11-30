#!/bin/bash
set -euo pipefail

ARCH=${1:-x86_64}
ROOT_DIR=$(cd "$(dirname "$0")" && pwd)
LIBC_DIR="$ROOT_DIR/libc"
APPS_DIR="$ROOT_DIR/apps"
PREBUILT_DIR="$ROOT_DIR/prebuilt/$ARCH"
ROOTFS_DIR="$ROOT_DIR/rootfs/$ARCH"

mkdir -p "$PREBUILT_DIR" "$ROOTFS_DIR"

# arm64 needs a cross toolchain; x86_64 builds with the host compiler.
MAKE_ARGS=(ARCH=$ARCH)
if [ "$ARCH" = "arm64" ]; then
    if command -v aarch64-linux-gnu-gcc >/dev/null 2>&1; then
        MAKE_ARGS+=(CC=aarch64-linux-gnu-gcc AR=aarch64-linux-gnu-ar)
    else
        echo "error: arm64 userspace needs aarch64-linux-gnu-gcc" >&2
        echo "       install gcc-aarch64-linux-gnu / binutils-aarch64-linux-gnu" >&2
        exit 1
    fi
fi

pushd "$LIBC_DIR" >/dev/null
make "${MAKE_ARGS[@]}"
popd >/dev/null

pushd "$APPS_DIR" >/dev/null
make "${MAKE_ARGS[@]}" LIBC_DIR="$LIBC_DIR/build/$ARCH"
popd >/dev/null

cp "$APPS_DIR/build/$ARCH"/*.elf "$PREBUILT_DIR"/

rm -rf "$ROOTFS_DIR"
mkdir -p "$ROOTFS_DIR"/sbin "$ROOTFS_DIR"/bin "$ROOTFS_DIR"/usr/bin
cp "$PREBUILT_DIR"/init.elf "$ROOTFS_DIR"/sbin/init
cp "$PREBUILT_DIR"/shell.elf "$ROOTFS_DIR"/bin/sh
cp "$PREBUILT_DIR"/cat.elf "$ROOTFS_DIR"/bin/cat
cp "$PREBUILT_DIR"/ls.elf "$ROOTFS_DIR"/bin/ls
cp "$PREBUILT_DIR"/stress.elf "$ROOTFS_DIR"/usr/bin/stress
cp "$PREBUILT_DIR"/ptrcheck.elf "$ROOTFS_DIR"/usr/bin/ptrcheck
cp "$PREBUILT_DIR"/mmapcheck.elf "$ROOTFS_DIR"/usr/bin/mmapcheck
cp "$PREBUILT_DIR"/faultcheck.elf "$ROOTFS_DIR"/usr/bin/faultcheck
cp "$PREBUILT_DIR"/isocheck.elf "$ROOTFS_DIR"/usr/bin/isocheck

IMAGE_DIR="$ROOT_DIR/build/$ARCH"
mkdir -p "$IMAGE_DIR"
IMAGE_PATH="$IMAGE_DIR/rootfs.ext2"

if command -v genext2fs >/dev/null 2>&1; then
    genext2fs -d "$ROOTFS_DIR" -b 65536 "$IMAGE_PATH"
else
    tar -C "$ROOTFS_DIR" -cf "$IMAGE_DIR/rootfs.tar" .
fi

echo "Userspace binaries for $ARCH are in $PREBUILT_DIR"
