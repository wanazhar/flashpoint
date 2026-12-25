#!/usr/bin/env python3
"""Replay seeded mutations against ripgrep with an isolated, persistent fpt cache."""

import argparse
import concurrent.futures
import os
import sys
import random
import subprocess
import tempfile
from pathlib import Path


def check(binary, root, env, pattern):
    def run(cmd):
        result = subprocess.run(cmd, env=env, cwd=root, stdin=subprocess.DEVNULL,
                                capture_output=True, timeout=15)
        if result.returncode not in (0, 1):
            raise RuntimeError((cmd, result.returncode, result.stderr))
        return result.returncode, sorted(result.stdout.splitlines())

    expected = run(["rg", "--no-config", "--with-filename", pattern, "."])
    expected = expected[0], sorted(line.removeprefix(b"./") for line in expected[1])
    for flags in ([], ["--no-cache"]):
        got = run([binary, "--grep", *flags, pattern, "."])
        if got != expected:
            raise AssertionError((pattern, flags, expected, got))


def exercise(binary, tmp, seed, steps):
    rng = random.Random(seed)
    root, cache = tmp / "tree", tmp / "cache"
    (root / "sub").mkdir(parents=True)
    env = {k: v for k, v in os.environ.items() if not k.startswith("FPT_")}
    env.update(HOME=str(tmp), XDG_CACHE_HOME=str(cache))
    files = [root / name for name in ("a", "b", "sub/a", "sub/b", "sub/raw-中" if sys.platform == "darwin" else os.fsdecode(b"sub/raw-\xff"))]
    for path in files:
        path.write_bytes(b"needle\n")
    patterns = ("needle", "absent", "n[e]+dle")
    for pattern in patterns:
        check(binary, root, env, pattern)
    # Keep the old inode allocated until the replacement is ready. A Bloom
    # entry keyed only by length and mtime would hide the new match.
    victim = files[2]
    original = victim.stat()
    replacement = tmp / "replacement"
    replacement.write_bytes(b"absent\n")
    os.utime(replacement, ns=(original.st_atime_ns, original.st_mtime_ns))
    replacement.replace(victim)
    check(binary, root, env, "absent")
    check(binary, root, env, "needle")
    # Same inode, size, and restored mtime: ctime is the remaining invalidation signal.
    inplace = files[3]
    inplace_original = inplace.stat()
    inplace.write_bytes(b"absent\n")
    os.utime(inplace, ns=(inplace_original.st_atime_ns, inplace_original.st_mtime_ns))
    check(binary, root, env, "needle")
    check(binary, root, env, "absent")
    for step in range(steps):
        path = rng.choice(files)
        op = rng.choice(("write", "remove", "replace", "rename", "ignore", "truncate"))
        if op == "write":
            path.write_bytes(rng.choice((b"needle\n", b"absent\n", b"")))
        elif op == "remove":
            path.unlink(missing_ok=True)
        elif op == "replace":
            (tmp / "new").write_bytes(rng.choice((b"needle\n", b"absent\n")))
            (tmp / "new").replace(path)
        elif op == "rename" and path.exists():
            path.replace(rng.choice(files))
        elif op == "ignore":
            (root / ".ignore").write_text(rng.choice(("a\n", "b\n", "sub/\n", "")))
        elif op == "truncate":
            entries = sorted(p for p in (cache / "fpt").glob("*/*") if p.is_file())
            if entries:
                entry = rng.choice(entries)
                entry.write_bytes(entry.read_bytes()[:rng.randrange(0, 17)])
        try:
            # A different pattern can refresh shared indexes before a cached repeat.
            for pattern in rng.sample(patterns, len(patterns)):
                check(binary, root, env, pattern)
        except Exception as exc:
            raise RuntimeError(f"{seed=} {step=} {op=} {path=}") from exc

    # Force parallel validation and invalidate records in different shards.
    batch = root / "batch"
    batch.mkdir()
    for i in range(1100):
        (batch / str(i)).write_bytes(b"absent\n")
    for i in (0, 549, 1099):
        check(binary, root, env, "needle")
        (batch / str(i)).write_bytes(b"needle\n")
        check(binary, root, env, "needle")
    check(binary, root, env, "needle")

    # Race cold cache publication on a fixed tree with independent readers.
    for p in (cache / "fpt").glob("*/*"):
        if p.is_file():
            p.unlink()
    with concurrent.futures.ThreadPoolExecutor(4) as pool:
        list(pool.map(lambda pat: check(binary, root, env, pat), patterns * 4))


def exercise_unreadable(binary, tmp):
    if hasattr(os, "geteuid") and os.geteuid() == 0:
        return
    root, cache = tmp / "unreadable", tmp / "unreadable-cache"
    root.mkdir()
    env = {k: v for k, v in os.environ.items() if not k.startswith("FPT_")}
    env.update(HOME=str(tmp), XDG_CACHE_HOME=str(cache))
    (root / "a").write_bytes(b"needle\n")
    locked = root / "locked"
    locked.write_bytes(b"needle\n")
    locked.chmod(0)
    try:
        result = subprocess.run(
            [binary, "--grep", "needle", "."], cwd=root, env=env,
            stdin=subprocess.DEVNULL, capture_output=True, timeout=15,
        )
        if result.returncode != 0 or sorted(result.stdout.splitlines()) != [b"a:needle"]:
            raise AssertionError((result.returncode, result.stdout, result.stderr))
        if not any((cache / "fpt/grep-v1").glob("*")):
            raise AssertionError("unreadable file suppressed grep caching")
        locked.chmod(0o644)
        result = subprocess.run(
            [binary, "--grep", "needle", "."], cwd=root, env=env,
            stdin=subprocess.DEVNULL, capture_output=True, timeout=15,
        )
        if result.returncode != 0 or sorted(result.stdout.splitlines()) != [b"a:needle", b"locked:needle"]:
            raise AssertionError((result.returncode, result.stdout, result.stderr))
    finally:
        locked.chmod(0o644)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--blood", type=Path, required=True)
    parser.add_argument("--seed", type=int, default=104729)
    parser.add_argument("--steps", type=int, default=50)
    args = parser.parse_args()
    with tempfile.TemporaryDirectory() as directory:
        exercise(args.blood.resolve(), Path(directory), args.seed, args.steps)
        exercise_unreadable(args.blood.resolve(), Path(directory))
    print(f"PASS seed={args.seed} steps={args.steps}")
