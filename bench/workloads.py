#!/usr/bin/env python3
"""Measure search and interactive ranking on a disposable multi-package tree."""

import argparse
import json
import math
import os
import pty
import re
import select
import statistics
import subprocess
import tempfile
import termios
import time
from collections import defaultdict
from pathlib import Path


def wait_frame(fd, query, hits, total):
    pattern = re.compile(rb"\x1b\[HQuery: *" + query + rb"\r?\n" +
                         f"{hits}/{total} matches".encode())
    deadline = time.monotonic() + 30
    data = b""
    while not pattern.search(data):
        remaining = deadline - time.monotonic()
        if remaining <= 0 or not select.select([fd], [], [], remaining)[0]:
            raise TimeoutError(f"waiting for {pattern.pattern!r}, last frame {data[-300:]!r}")
        data = data[-256:] + os.read(fd, 65536)


def picker(binary, root, env, total, samples, broad_hits=None):
    master, slave = pty.openpty()
    try:
        termios.tcsetwinsize(slave, (32, 120))
        start = time.perf_counter_ns()
        with subprocess.Popen([binary], cwd=root, env=env, stdin=slave,
                              stdout=slave, stderr=slave) as proc:
            try:
                # The picker limits displayed hits to PICKER_HIT_CAP.
                wait_frame(master, b"", min(512, total), total)
                samples["picker_open"].append(elapsed(start))
                for n in range(1, 4):
                    start = time.perf_counter_ns()
                    os.write(master, b"z")
                    wait_frame(master, b"z" * n, 4 - n, total)
                    samples[f"rank_{n}"].append(elapsed(start))
                if broad_hits is not None:
                    # Replace the one-hit query in a single input batch. Checking
                    # the changed count prevents timing only the query echo.
                    start = time.perf_counter_ns()
                    os.write(master, b"\x7f" * 3 + b"module")
                    wait_frame(master, b"module", min(512, broad_hits), total)
                    samples["rank_broad"].append(elapsed(start))
                os.write(master, b"\x1b")
                if proc.wait(timeout=5) != 0:
                    raise RuntimeError(f"picker exited {proc.returncode}")
            finally:
                if proc.poll() is None:
                    proc.kill()
    finally:
        os.close(master)
        os.close(slave)


def elapsed(start):
    return (time.perf_counter_ns() - start) / 1e6


def run(binary, base, count, rounds):
    root = base / "repo"
    env = {k: v for k, v in os.environ.items() if not k.startswith("FPT_")}
    env.update(XDG_CACHE_HOME=str(base / "cache"), HOME=str(base))
    samples = defaultdict(list)
    for i in range(count):
        folder = root / f"packages/pkg{i // 100}/src"
        if i % 100 == 0:
            folder.mkdir(parents=True)
        (folder / f"module{i}.rs").write_text(f"pub fn item_{i}() {{}}\n")
    for n in range(1, 4):
        (root / ("z" * n + ".rs")).write_text("fn main() {}\n")

    def measure(label, matches):
        start = time.perf_counter_ns()
        result = subprocess.run([binary, "--grep", "needle", "."], cwd=root,
                                env=env, capture_output=True, timeout=180)
        duration = elapsed(start)
        expected = b"zzz.rs:needle\n" if matches else b""
        if result.returncode != int(not matches) or result.stdout != expected:
            raise RuntimeError(f"{label}: {result!r}")
        samples[label].append(duration)

    measure("first_search", False)
    for i in range(rounds):
        measure("repeat", bool(i % 2))
        (root / "zzz.rs").write_text("absent\n" if i % 2 else "needle\n")
        measure("after_edit", i % 2 == 0)
        extra = root / "added.rs"
        extra.write_text("fn added() {}\n")
        measure("after_add", i % 2 == 0)
        extra.unlink()
        measure("after_delete", i % 2 == 0)
        picker(binary, root, env, count + 3, samples)
    return {k: {"median": statistics.median(v), "p95": sorted(v)[math.ceil(.95 * len(v)) - 1],
                "samples": v} for k, v in samples.items()}


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--blood", type=Path, required=True)
    parser.add_argument("--modules", type=int, default=10000)
    parser.add_argument("--rounds", type=int, default=10)
    args = parser.parse_args()
    if min(args.modules, args.rounds) < 1:
        parser.error("modules and rounds must be positive")
    with tempfile.TemporaryDirectory(prefix="fpt-workloads-") as tmp:
        results = run(args.blood.resolve(), Path(tmp), args.modules, args.rounds)
        print(json.dumps({"files": args.modules + 3, "rounds": args.rounds,
                          "milliseconds": results}, indent=2))
