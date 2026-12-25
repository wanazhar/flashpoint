#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"
prefix="${PREFIX:-$HOME/.local}"
install -d "$prefix/bin" "$prefix/share/man/man1" "$prefix/share/fpt/completions"
install -m755 fpt "$prefix/bin/fpt"
install -m644 fpt.1 "$prefix/share/man/man1/fpt.1"
for sh in bash zsh fish; do
  "$prefix/bin/fpt" --completions "$sh" > "$prefix/share/fpt/completions/fpt.$sh" 2>/dev/null || true
done
echo "installed fpt to $prefix/bin/fpt"
