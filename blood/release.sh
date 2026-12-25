#!/usr/bin/env bash
# Build a release binary and package the current host platform artifact.
set -euo pipefail
cd "$(dirname "$0")"
export PATH="$HOME/.blood/bin:$PATH"
BLOOD_PKG_ALLOW_LOCAL=1 blood build --release --opt 3 --lto thin -o fpt
version="0.1.0"
os="$(uname -s | tr '[:upper:]' '[:lower:]')"
arch="$(uname -m)"
name="fpt-${version}-${os}-${arch}"
mkdir -p dist
tar -czf "dist/${name}.tar.gz" fpt README.md PERFORMANCE.md COMPATIBILITY.md CHANGELOG.md fpt.1 install.sh integrations
sha256sum "dist/${name}.tar.gz" | tee "dist/${name}.sha256"
echo "packaged dist/${name}.tar.gz"
