#!/bin/bash
#
# Build the Devine kernel for one architecture.
#
#   ./build.sh            # x86_64
#   ./build.sh x86_64
#   ./build.sh arm64
#
# Exits non-zero when cargo fails, so callers (tests, CI) can rely on the
# status instead of guessing from leftover files.

set -euo pipefail

ARCH=${1:-x86_64}
BUILD_DIR="build/${ARCH}"
PROJECT_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"

# This crate uses JSON target specs plus `build-std`, which both need nightly.
# The exact compiler is pinned in rust-toolchain.toml; rustup selects it.
export PATH="$HOME/.cargo/bin:$PATH"

mkdir -p "$BUILD_DIR"

cd "$PROJECT_ROOT"

# Build one target and place its ELF at build/<arch>/kernel.elf.
#
# Arguments: JSON target spec, human-readable label.
build_target() {
    local target="$1"
    local label="$2"
    local produced="target/${target%.json}/release/kernel"

    # Remove the previous artefact first: an old kernel must never be reported
    # as the result of a build that failed.
    rm -f "$BUILD_DIR/kernel.elf"

    echo "Building ${label} kernel..."

    # `pipefail` (set above) propagates cargo's status through `tee`, so a
    # compile error fails this script.
    cargo build \
        -Zjson-target-spec \
        --target "$target" \
        --release \
        2>&1 | tee "$BUILD_DIR/build.log"

    if [ ! -f "$produced" ]; then
        echo "ERROR: cargo exited 0 but produced no kernel at $produced"
        find target -name "kernel" -type f 2>/dev/null | head -5
        exit 1
    fi

    cp "$produced" "$BUILD_DIR/kernel.elf"
    echo "${label} kernel built: $BUILD_DIR/kernel.elf"
}

case "$ARCH" in
    x86_64)
        build_target x86_64-devine.json "x86_64"
        ;;

    arm64)
        build_target aarch64-devine.json "ARM64"
        ;;

    *)
        echo "Unknown architecture: $ARCH"
        echo "Supported: x86_64, arm64"
        exit 1
        ;;
esac
