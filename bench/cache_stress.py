#!/usr/bin/env python3
"""Replay seeded mutations and deterministic cache cases against ripgrep."""

import argparse
import concurrent.futures
import os
import shutil
import socket
import subprocess
import sys
import random
import tempfile
import threading
import time
from pathlib import Path


def run_grep(command, root, env, pattern):
    result = subprocess.run(
        [*command, pattern, "."], env=env, cwd=root, stdin=subprocess.DEVNULL,
        capture_output=True, timeout=15,
    )
    if result.returncode not in (0, 1):
        raise RuntimeError((command, pattern, result.returncode, result.stderr))
    return result.returncode, sorted(result.stdout.splitlines())


def fresh_cache_env(tmp, env):
    cache = Path(tempfile.mkdtemp(prefix="fresh-", dir=tmp))
    fresh = dict(env)
    fresh["XDG_CACHE_HOME"] = str(cache)
    return fresh, cache


def check(binary, root, env, tmp, pattern, include_fresh=True):
    expected_rc, expected_lines = run_grep(["rg", "--no-config", "--with-filename"], root, env, pattern)
    expected = expected_rc, sorted(line.removeprefix(b"./") for line in expected_lines)
    for flags in ([], ["--no-cache"]):
        got = run_grep([binary, "--grep", *flags], root, env, pattern)
        if got != expected:
            raise AssertionError((pattern, flags, expected, got))
    if include_fresh:
        fresh, cache = fresh_cache_env(tmp, env)
        try:
            got = run_grep([binary, "--grep"], root, fresh, pattern)
            if got != expected:
                raise AssertionError((pattern, "fresh-index", expected, got))
        finally:
            shutil.rmtree(cache, ignore_errors=True)


def exercise_deterministic(binary, tmp):
    root, cache = tmp / "deterministic", tmp / "deterministic-cache"
    (root / "sub").mkdir(parents=True)
    env = {k: v for k, v in os.environ.items() if not k.startswith("FPT_")}
    env.update(HOME=str(tmp), XDG_CACHE_HOME=str(cache))
    files = {
        "inplace.txt": b"needle 111\n",
        "replace.txt": b"needle 222\n",
        "rename-me.txt": b"needle 333\n",
        "sub/nested.txt": b"needle 444\n",
    }
    for name, data in files.items():
        (root / name).write_bytes(data)
    for pattern in ("needle", "absent", "n[e]+dle"):
        check(binary, root, env, tmp, pattern)

    # Same-size in-place edit with restored mtime: ctime must invalidate caches.
    inplace = root / "inplace.txt"
    before = inplace.stat()
    inplace.write_bytes(b"absent 111\n")
    os.utime(inplace, ns=(before.st_atime_ns, before.st_mtime_ns))
    for pattern in ("needle", "absent"):
        check(binary, root, env, tmp, pattern)

    # Atomic replacement keeps the old inode allocated and preserves mtime.
    replace = root / "replace.txt"
    before = replace.stat()
    staged = tmp / "replacement"
    staged.write_bytes(b"absent 222\n")
    os.utime(staged, ns=(before.st_atime_ns, before.st_mtime_ns))
    staged.replace(replace)
    for pattern in ("needle", "absent"):
        check(binary, root, env, tmp, pattern)

    # Renames invalidate both path and result caches.
    (root / "rename-me.txt").rename(root / "renamed.txt")
    for pattern in ("needle", "absent"):
        check(binary, root, env, tmp, pattern)

    # Ignore-rule changes invalidate path index, content index and result caches.
    ignore = root / ".ignore"
    for rule in (b"renamed.txt\n", b"sub/\n", b""):
        ignore.write_bytes(rule)
        for pattern in ("needle", "absent"):
            check(binary, root, env, tmp, pattern)
    ignore.unlink()
    for pattern in ("needle", "absent"):
        check(binary, root, env, tmp, pattern)


def exercise_edit_during_indexing(binary, tmp):
    root, cache = tmp / "racing", tmp / "racing-cache"
    root.mkdir()
    env = {k: v for k, v in os.environ.items() if not k.startswith("FPT_")}
    env.update(HOME=str(tmp), XDG_CACHE_HOME=str(cache))
    for i in range(200):
        (root / f"file-{i:03}.txt").write_text("needle\n" if i % 2 else "absent\n")
    race = root / "race.txt"
    race.write_bytes(b"needle 000\n")
    stop = threading.Event()

    def writer():
        state = 0
        while not stop.is_set():
            race.write_bytes(b"needle 000\n" if state == 0 else b"absent 000\n")
            state ^= 1

    thread = threading.Thread(target=writer)
    thread.start()
    try:
        for i in range(12):
            result = subprocess.run(
                [binary, "--grep", "needle" if i % 2 else "absent", "."],
                env=env, cwd=root, stdin=subprocess.DEVNULL,
                capture_output=True, timeout=15,
            )
            if result.returncode not in (0, 1):
                raise RuntimeError((i, result.returncode, result.stderr))
    finally:
        stop.set()
        thread.join(timeout=5)
        if thread.is_alive():
            raise AssertionError("racing writer did not stop")
    race.write_bytes(b"absent 000\n")
    for pattern in ("needle", "absent"):
        check(binary, root, env, tmp, pattern)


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
        check(binary, root, env, tmp, pattern)
    # Keep the old inode allocated until the replacement is ready. A Bloom
    # entry keyed only by length and mtime would hide the new match.
    victim = files[2]
    original = victim.stat()
    replacement = tmp / "replacement"
    replacement.write_bytes(b"absent\n")
    os.utime(replacement, ns=(original.st_atime_ns, original.st_mtime_ns))
    replacement.replace(victim)
    check(binary, root, env, tmp, "absent")
    check(binary, root, env, tmp, "needle")
    # Same inode, size, and restored mtime: ctime is the remaining invalidation signal.
    inplace = files[3]
    inplace_original = inplace.stat()
    inplace.write_bytes(b"absent\n")
    os.utime(inplace, ns=(inplace_original.st_atime_ns, inplace_original.st_mtime_ns))
    check(binary, root, env, tmp, "needle")
    check(binary, root, env, tmp, "absent")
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
                check(binary, root, env, tmp, pattern)
        except Exception as exc:
            raise RuntimeError(f"{seed=} {step=} {op=} {path=}") from exc

    # Force parallel validation and invalidate records in different shards.
    batch = root / "batch"
    batch.mkdir()
    for i in range(1100):
        (batch / str(i)).write_bytes(b"absent\n")
    for i in (0, 549, 1099):
        check(binary, root, env, tmp, "needle")
        (batch / str(i)).write_bytes(b"needle\n")
        check(binary, root, env, tmp, "needle")
    check(binary, root, env, tmp, "needle")

    # Race cold cache publication on a fixed tree with independent readers.
    for p in (cache / "fpt").glob("*/*"):
        if p.is_file():
            p.unlink()
    with concurrent.futures.ThreadPoolExecutor(4) as pool:
        list(pool.map(lambda pat: check(binary, root, env, tmp, pat, False), patterns * 4))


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


def exact(conn, n):
    data = bytearray()
    while len(data) < n:
        part = conn.recv(n - len(data))
        if not part:
            raise EOFError(f"received {len(data)} of {n} bytes")
        data += part
    return bytes(data)


def daemon_query(sock, pattern):
    with socket.socket(socket.AF_UNIX) as conn:
        conn.settimeout(10)
        conn.connect(str(sock))
        frame = len(pattern).to_bytes(8, "little") + pattern
        conn.sendall(frame)
        size = int.from_bytes(exact(conn, 8), "little")
        if size > 1024 * 1024:
            raise AssertionError(f"unexpected response size {size}")
        payload = exact(conn, size)
        if payload and not payload.endswith(b"\0"):
            raise AssertionError("missing final NUL")
        return sorted(payload.split(b"\0")[:-1])


def exercise_daemon_refresh(binary, tmp):
    root, cache = tmp / "daemon-tree", tmp / "daemon-cache"
    root.mkdir()
    env = {k: v for k, v in os.environ.items() if not k.startswith("FPT_")}
    env.update(HOME=str(tmp), XDG_CACHE_HOME=str(cache))
    for name in ("alpha-111.rs", "beta-222.rs", "gamma-333.rs"):
        (root / name).write_bytes(b"needle\n")
    with subprocess.Popen(
        [binary, "--serve", "."], cwd=root, env=env,
        stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
    ) as server:
        try:
            deadline = time.monotonic() + 10
            sock = None
            while time.monotonic() < deadline:
                if server.poll() is not None:
                    raise RuntimeError(f"daemon exited {server.returncode}")
                candidate = next(cache.glob("fpt/daemon-v1/*.sock"), None)
                if candidate:
                    try:
                        if daemon_query(candidate, b"alpha-111") == [b"alpha-111.rs"]:
                            sock = candidate
                            break
                    except (FileNotFoundError, ConnectionRefusedError):
                        pass
                time.sleep(.01)
            if sock is None:
                raise TimeoutError("daemon did not answer")

            # Same-size in-place edit with restored mtime keeps the path visible.
            alpha = root / "alpha-111.rs"
            before = alpha.stat()
            alpha.write_bytes(b"absent 111\n")
            os.utime(alpha, ns=(before.st_atime_ns, before.st_mtime_ns))
            assert daemon_query(sock, b"alpha-111") == [b"alpha-111.rs"]

            # Rename and atomic replacement should appear after refresh.
            alpha.rename(root / "omega-555.rs")
            time.sleep(0.3)
            assert daemon_query(sock, b"omega-555") == [b"omega-555.rs"]
            assert daemon_query(sock, b"alpha-111") == []
            staged = tmp / "atomic.tmp"
            staged.write_bytes(b"needle\n")
            os.replace(staged, root / "atomic-444.rs")
            time.sleep(0.3)
            assert daemon_query(sock, b"atomic-444") == [b"atomic-444.rs"]

            # Ignore-rule changes must refresh the resident path index.
            ignore = root / ".ignore"
            ignore.write_text("beta-222.rs\n")
            time.sleep(0.3)
            assert daemon_query(sock, b"beta-222") == []
            ignore.write_text("gamma-333.rs\n")
            time.sleep(0.3)
            assert daemon_query(sock, b"beta-222") == [b"beta-222.rs"]
            assert daemon_query(sock, b"gamma-333") == []
            ignore.unlink()
            time.sleep(0.3)
            assert daemon_query(sock, b"gamma-333") == [b"gamma-333.rs"]
        finally:
            server.terminate()
            try:
                server.wait(timeout=5)
            except subprocess.TimeoutExpired:
                server.kill()
                server.wait()


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--blood", type=Path, required=True)
    parser.add_argument("--seed", type=int, default=104729)
    parser.add_argument("--steps", type=int, default=50)
    args = parser.parse_args()
    with tempfile.TemporaryDirectory() as directory:
        tmp = Path(directory)
        binary = args.blood.resolve()
        exercise_deterministic(binary, tmp)
        exercise_edit_during_indexing(binary, tmp)
        exercise(binary, tmp, args.seed, args.steps)
        exercise_unreadable(binary, tmp)
        exercise_daemon_refresh(binary, tmp)
    print(f"PASS seed={args.seed} steps={args.steps}")
