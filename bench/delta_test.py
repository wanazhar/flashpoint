#!/usr/bin/env python3
"""Check that edited records persist without rewriting the base Bloom index."""

import argparse
import os
import subprocess
import tempfile
from pathlib import Path


def exercise(binary, tmp):
    root = tmp / "repo"
    root.mkdir()
    cache = tmp / "cache"
    env = dict(os.environ, XDG_CACHE_HOME=str(cache))

    def run(*args):
        return subprocess.check_output([binary, *args], cwd=root, env=env, timeout=20)

    for i in range(300):
        (root / str(i)).write_bytes(b"needle\n")
    assert len(run("--grep", "--no-cache", "needle", ".").splitlines()) == 300
    base, = (cache / "fpt/content-index-v1").iterdir()
    delta = base.with_suffix(".delta")
    initial = base.stat().st_ino
    for i in range(2):
        (root / str(i)).write_bytes(b"changed data\n")
        assert len(run("--grep", "--no-cache", "changed", ".").splitlines()) == i + 1
        assert base.stat().st_ino == initial
        assert delta.stat().st_size < base.stat().st_size // 10
    stable = delta.stat().st_ino
    assert len(run("--grep", "--no-cache", "needle", ".").splitlines()) == 298
    assert delta.stat().st_ino == stable
    damaged = bytearray(delta.read_bytes())
    damaged[100] ^= 1
    delta.write_bytes(damaged)
    assert len(run("--grep", "--no-cache", "changed", ".").splitlines()) == 2
    assert delta.read_bytes() != damaged
    for i in range(2, 65):
        (root / str(i)).write_bytes(b"changed data\n")
    assert len(run("--grep", "--no-cache", "changed", ".").splitlines()) == 65
    assert not delta.exists() and base.stat().st_ino != initial
    (root / "100").write_bytes(b"changed data\n")
    assert len(run("--grep", "--no-cache", "changed", ".").splitlines()) == 66
    assert delta.exists()
    run("--forget", ".")
    assert not delta.exists() and not base.exists()


def exercise_bloom_tier(binary, tmp):
    root = tmp / "tier"
    root.mkdir()
    cache = tmp / "tier-cache"
    env = dict(os.environ, XDG_CACHE_HOME=str(cache))

    def run(*args):
        return subprocess.check_output([binary, *args], cwd=root, env=env, timeout=20)

    (root / "a.txt").write_bytes(b"needle\n")
    assert len(run("--grep", "--no-cache", "needle", ".").splitlines()) == 1
    base, = (cache / "fpt/content-index-v1").iterdir()
    delta = base.with_suffix(".delta")
    initial = base.stat().st_ino
    # Cross the 8-to-16 Bloom word threshold and force a full snapshot rewrite.
    (root / "a.txt").write_bytes(b"needle padding\n" * 13)
    assert len(run("--grep", "--no-cache", "padding", ".").splitlines()) == 13
    assert not delta.exists() and base.stat().st_ino != initial
    assert len(run("--grep", "--no-cache", "padding", ".").splitlines()) == 13


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--blood", type=Path, required=True)
    args = parser.parse_args()
    with tempfile.TemporaryDirectory() as directory:
        exercise(args.blood.resolve(), Path(directory))
        exercise_bloom_tier(args.blood.resolve(), Path(directory))
    print("PASS delta reuse, recovery, compaction, bloom tiers and cleanup")
