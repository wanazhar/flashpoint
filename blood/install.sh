#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"
prefix="${PREFIX:-$HOME/.local}"
stage="$(mktemp -d)"
trap 'rm -rf "$stage"' EXIT

# Finish generation before touching an existing installation.
for shell in bash zsh fish; do
  ./fpt --completions "$shell" > "$stage/fpt.$shell"
  test -s "$stage/fpt.$shell"
done
install -d "$prefix/bin" "$prefix/share/man/man1" "$prefix/share/fpt/completions"
install -m755 fpt "$prefix/bin/fpt"
install -m644 fpt.1 "$prefix/share/man/man1/fpt.1"
install -m644 "$stage"/fpt.* "$prefix/share/fpt/completions/"
echo "installed fpt to $prefix/bin/fpt"
