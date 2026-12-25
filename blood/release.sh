#!/usr/bin/env bash
# Build and verify a local release archive for the current platform.
set -euo pipefail
cd "$(dirname "$0")"
export PATH="$HOME/.blood/bin:$PATH"
version=$(python3 version.py)
BLOOD_PKG_ALLOW_LOCAL=1 blood build --release --opt 3 --lto thin -o fpt
test "$(./fpt --version)" = "fpt $version"
os="$(uname -s | tr '[:upper:]' '[:lower:]')"
if [[ "$os" == darwin ]]; then os=macos; fi
arch="$(uname -m)"
name="fpt-${version}-${os}-${arch}"
mkdir -p dist
stage=$(mktemp -d dist/.release.XXXXXXXX)
trap 'rm -rf "$stage"' EXIT
tar -czf "$stage/$name.tar.gz" fpt README.md PERFORMANCE.md COMPATIBILITY.md CHANGELOG.md fpt.1 install.sh integrations
(
  cd "$stage"
  if command -v sha256sum >/dev/null; then
    checksum=(sha256sum)
  else
    checksum=(shasum -a 256)
  fi
  "${checksum[@]}" "$name.tar.gz" > "$name.sha256"
  "${checksum[@]}" -c "$name.sha256"
  mkdir unpacked
  tar -xzf "$name.tar.gz" -C unpacked
  prefix="$PWD/install test"
  PREFIX="$prefix" ./unpacked/install.sh
  cmp ../../fpt "$prefix/bin/fpt"
  cmp ../../fpt.1 "$prefix/share/man/man1/fpt.1"
  test "$("$prefix/bin/fpt" --version)" = "fpt $version"
  test "$(printf 'alpha\nbeta\n' | "$prefix/bin/fpt" --no-cache --filter beta)" = beta
  for shell in bash zsh fish; do
    file="$prefix/share/fpt/completions/fpt.$shell"
    if [[ "${FPT_CHECK_SHELLS:-0}" == 1 ]]; then "$shell" -n "$file"; fi
    test -s "$file"
    "$prefix/bin/fpt" --completions "$shell" | cmp - "$file"
  done
)
mv "$stage/$name.tar.gz" "$stage/$name.sha256" dist/
echo "verified dist/$name.tar.gz"
