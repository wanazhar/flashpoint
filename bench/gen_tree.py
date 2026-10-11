#!/usr/bin/env python3
"""Create a real file tree from a newline-separated path list.

Usage: gen_tree.py <paths-file> <target-dir> [workers]

Idempotent: skips work when <target-dir>/.gen-complete already records the
source hash and path count. The marker is a dotfile, so walkers skip it.
"""

import hashlib
import os
import sys
from concurrent.futures import ProcessPoolExecutor
from functools import partial

CONTENT = b"fpt bench fixture\n"


def shard(lines: list[str], target: str) -> int:
    made = 0
    seen_dirs: set[str] = set()
    for rel in lines:
        full = os.path.join(target, rel)
        directory = os.path.dirname(full)
        if directory not in seen_dirs:
            os.makedirs(directory, exist_ok=True)
            seen_dirs.add(directory)
        fd = os.open(full, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o644)
        try:
            os.write(fd, CONTENT)
        finally:
            os.close(fd)
        made += 1
    return made


def main() -> None:
    paths_file, target = sys.argv[1], sys.argv[2]
    workers = int(sys.argv[3]) if len(sys.argv) > 3 else 4

    with open(paths_file, "rb") as fh:
        data = fh.read()
    digest = hashlib.sha256(data).hexdigest()[:16]
    lines = list(dict.fromkeys(line for line in data.decode().split("\n") if line))

    marker = os.path.join(target, ".gen-complete")
    recorded = f"{digest} {len(lines)}"
    if os.path.exists(marker):
        with open(marker) as fh:
            if fh.read().strip() == recorded:
                print(f"tree: up to date ({len(lines)} files)")
                return

    os.makedirs(target, exist_ok=True)
    shard_size = (len(lines) + workers - 1) // workers
    shards = [lines[i : i + shard_size] for i in range(0, len(lines), shard_size)]
    work = partial(shard, target=target)
    with ProcessPoolExecutor(max_workers=workers) as pool:
        made = sum(pool.map(work, shards))

    with open(marker, "w") as fh:
        fh.write(recorded)
    print(f"tree: created {made} files under {target}")


if __name__ == "__main__":
    main()
