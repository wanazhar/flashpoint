#!/usr/bin/env bash
# Build benchmark corpora. Idempotent: re-running only fills in what is missing.
#
#   bench/corpus/linux/          Linux kernel v6.12 (shallow clone, ~1.3 GB)
#   bench/corpus/linux.commit    pinned commit hash
#   bench/corpus/paths-1m.txt    1,000,000 synthetic paths (deterministic)
#   bench/corpus/paths-1m.txt.sha256
set -euo pipefail

cd "$(dirname "$0")/.."

CORPUS=bench/corpus
KERNEL_TAG=v6.12
mkdir -p "$CORPUS"

if [ -d "$CORPUS/linux/.git" ]; then
    echo ">> linux corpus: present ($(cat "$CORPUS/linux.commit" 2>/dev/null || echo 'commit unknown'))"
else
    echo ">> linux corpus: cloning $KERNEL_TAG"
    git clone --depth 1 --branch "$KERNEL_TAG" https://github.com/torvalds/linux "$CORPUS/linux"
    git -C "$CORPUS/linux" rev-parse HEAD > "$CORPUS/linux.commit"
fi

if [ -f "$CORPUS/paths-1m.txt" ]; then
    echo ">> synthetic paths: present ($(wc -l < "$CORPUS/paths-1m.txt") lines)"
else
    echo ">> synthetic paths: generating 1,000,000"
    python3 bench/gen_paths.py 1000000 > "$CORPUS/paths-1m.txt.tmp"
    mv "$CORPUS/paths-1m.txt.tmp" "$CORPUS/paths-1m.txt"
    sha256sum "$CORPUS/paths-1m.txt" > "$CORPUS/paths-1m.txt.sha256"
fi

TREE="$CORPUS/tree-1m"
if [ -f "$TREE/.gen-complete" ]; then
    echo ">> tree corpus: present ($(cat "$TREE/.gen-complete"))"
else
    echo ">> tree corpus: generating from paths-1m.txt (takes a few minutes)"
    python3 bench/gen_tree.py "$CORPUS/paths-1m.txt" "$TREE" 4
fi

echo ">> corpora ready:"
du -sh "$CORPUS/linux" "$CORPUS/paths-1m.txt" "$TREE" 2>/dev/null || true
