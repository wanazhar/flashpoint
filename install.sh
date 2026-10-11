#!/bin/bash
set -e

INSTALL_DIR="${INSTALL_DIR:-$HOME/.local/bin}"
MAN_DIR="${MAN_DIR:-$HOME/.local/share/man/man1}"

echo "Installing ff to $INSTALL_DIR"
echo "Installing man page to $MAN_DIR"

# Create directories if they don't exist
mkdir -p "$INSTALL_DIR"
mkdir -p "$MAN_DIR"

ARCH=$(uname -m)
# Determine which binary to use
if [ -f "target/${ARCH}-unknown-linux-musl/release/ff" ]; then
    BINARY="target/${ARCH}-unknown-linux-musl/release/ff"
elif [ -f "target/x86_64-unknown-linux-musl/release/ff" ]; then
    BINARY="target/x86_64-unknown-linux-musl/release/ff"
elif [ -f "target/release/ff" ]; then
    BINARY="target/release/ff"
else
    echo "Error: No built binary found. Run 'cargo build --release' first."
    exit 1
fi

# Copy binary
cp "$BINARY" "$INSTALL_DIR/ff"
chmod +x "$INSTALL_DIR/ff"

# Copy man page
if [ -f "ff.1" ]; then
    cp ff.1 "$MAN_DIR/ff.1"
    echo "Man page installed. Run 'mandb' to update the man database."
else
    echo "Warning: ff.1 not found, skipping man page installation."
fi

echo "Installation complete!"
echo "Add $INSTALL_DIR to your PATH if not already there."
