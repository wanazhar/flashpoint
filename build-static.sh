#!/bin/bash
set -e

echo "Building static musl release of fpt..."

ARCH=$(uname -m)
TARGET="${ARCH}-unknown-linux-musl"

# Check if musl target is installed
if ! rustup target list --installed | grep -q "$TARGET"; then
    echo "Installing musl target for $TARGET..."
    rustup target add "$TARGET"
fi

# Build static binary with rustflags
RUSTFLAGS="-C target-feature=+crt-static" cargo build --release --target "$TARGET"

echo "Static binary built: target/$TARGET/release/fpt"
echo "Binary size: $(du -h target/$TARGET/release/fpt | cut -f1)"

