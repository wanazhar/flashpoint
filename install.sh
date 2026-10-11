#!/bin/bash
set -e

INSTALL_DIR="${INSTALL_DIR:-$HOME/.local/bin}"
MAN_DIR="${MAN_DIR:-$HOME/.local/share/man/man1}"

echo "Installing fpt to $INSTALL_DIR"
echo "Installing man page to $MAN_DIR"

# Create directories if they don't exist
mkdir -p "$INSTALL_DIR"
mkdir -p "$MAN_DIR"

ARCH=$(uname -m)
# Determine which binary to use
if [ -f "target/${ARCH}-unknown-linux-musl/release/fpt" ]; then
    BINARY="target/${ARCH}-unknown-linux-musl/release/fpt"
elif [ -f "target/x86_64-unknown-linux-musl/release/fpt" ]; then
    BINARY="target/x86_64-unknown-linux-musl/release/fpt"
elif [ -f "target/release/fpt" ]; then
    BINARY="target/release/fpt"
else
    echo "Error: No built binary found. Run 'cargo build --release' first."
    exit 1
fi

# Copy binary
cp "$BINARY" "$INSTALL_DIR/fpt"
chmod +x "$INSTALL_DIR/fpt"

# Copy man page
if [ -f "fpt.1" ]; then
    cp fpt.1 "$MAN_DIR/fpt.1"
    echo "Man page installed. Run 'mandb' to update the man database."
else
    echo "Warning: fpt.1 not found, skipping man page installation."
fi

echo "Installation complete!"
echo "Add $INSTALL_DIR to your PATH if not already there."
