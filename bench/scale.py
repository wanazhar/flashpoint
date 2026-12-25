#!/usr/bin/env python3
"""Measure large path sets and single-pass literal searches. See blood/PERFORMANCE.md."""

import argparse
import json
import math
import os
import statistics
import subprocess
import tempfile
import time
from collections import defaultdict
from pathlib import Path

from workloads import elapsed, picker


def timed(cmd, env, cwd):
    start = time.perf_counter_ns()
    proc = subprocess.run(cmd, cwd=cwd, env=env, stdin=subprocess.DEVNULL,
                          capture_output=True, timeout=180)
    duration = elapsed(start)
    if proc.returncode not in (0, 1):
        raise RuntimeError((cmd, proc.returncode, proc.stderr[:500]))
    return duration, (proc.returncode, sorted(proc.stdout.splitlines()))


def cold(binary, root, env, rounds, samples, base_binary=None):
    # --no-ignore prevents lazy content indexing. OS pages can be warm.
    for query in ("main", "fpt_absent_92831"):
        args = ["--no-ignore", "-F", query, root]
        cmds = {"rg": ["rg", "--no-config", *args],
                "fpt": [binary, "--grep", "--no-cache", *args]}
        if base_binary:
            cmds["base"] = [base_binary, "--grep", "--no-cache", *args]
        for i in range(rounds + 1):
            outputs = {}
            for name in (list(cmds) if i % 2 else list(reversed(cmds))):
                duration, outputs[name] = timed(cmds[name], env, root)
                if i:
                    samples[f"scan/{query}/{name}"].append(duration)
            if any(output != outputs["rg"] for output in outputs.values()):
                raise AssertionError(f"status or line mismatch for {query!r} in {root}")


def large(binary, base, count, rounds, env, samples):
    root = base / str(count)
    root.mkdir()
    # Hard links save disk space while exercising real directory traversal.
    for i in range(count - 3):
        if i % 500 == 0:
            package = root / f"pkg{i // 500}"
            package.mkdir()
            source = package / "main.rs"
            source.write_bytes(b"fn main() {}\n")
        else:
            os.link(source, package / f"module{i}.rs")
    for n in range(1, 4):
        (root / ("z" * n + ".rs")).write_bytes(b"fn marker() {}\n")

    def listing():
        start = time.perf_counter_ns()
        output = subprocess.check_output([binary, "--list"], cwd=root, env=env, timeout=180)
        duration = elapsed(start)
        if output.count(b"\n") != count:
            raise AssertionError(f"expected {count} listed paths")
        return duration

    samples[f"{count}/first_list"].append(listing())
    frames = defaultdict(list)
    for _ in range(rounds):
        samples[f"{count}/repeat_list"].append(listing())
        modules = count - 3 - math.ceil((count - 3) / 500)
        picker(binary, root, env, count, frames, broad_hits=modules)
    for key, values in frames.items():
        samples[f"{count}/{key}"] = values


def summarize(samples):
    return {k: {"median": statistics.median(v), "p95": sorted(v)[math.ceil(.95 * len(v)) - 1],
                "samples": v} for k, v in samples.items()}


def compare(report, baseline, limit):
    if report["settings"] != baseline["settings"]:
        raise ValueError("baseline settings differ")
    failures = []
    for name, previous in baseline["milliseconds"].items():
        current = report["milliseconds"][name]
        if name.endswith(("/rg", "/first_list")):
            continue
        ratio = current["median"] / previous["median"]
        if ratio > limit:
            failures.append(f"{name} took {ratio:.2f}x baseline")
    return failures


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--blood", required=True, type=Path)
    parser.add_argument("--sizes", nargs="*", type=int, default=[100000, 1000000])
    parser.add_argument("--grep-root", type=Path, default=Path("/usr/include"))
    parser.add_argument("--rounds", type=int, default=5)
    parser.add_argument("--baseline", type=Path)
    parser.add_argument("--max-ratio", type=float, default=1.25)
    args = parser.parse_args()
    if (args.rounds < 1 or any(n < 4 for n in args.sizes)
            or len(set(args.sizes)) != len(args.sizes) or not args.grep_root.is_dir()
            or not math.isfinite(args.max_ratio) or args.max_ratio <= 0):
        parser.error("need positive rounds and ratio, unique sizes >= 4 and a readable grep directory")
    binary, root = args.blood.resolve(), args.grep_root.resolve()
    samples = defaultdict(list)
    with tempfile.TemporaryDirectory(prefix="fpt-scale-") as directory:
        base = Path(directory)
        env = {k: v for k, v in os.environ.items() if not k.startswith("FPT_")}
        env.update(XDG_CACHE_HOME=str(base / "cache"), HOME=str(base))
        cold(binary, root, env, args.rounds, samples)
        for size in args.sizes:
            large(binary, base, size, args.rounds, env, samples)
    report = {"settings": {"sizes": args.sizes, "rounds": args.rounds, "root": str(root)},
              "milliseconds": summarize(samples)}
    print(json.dumps(report, indent=2))
    if args.baseline:
        failures = compare(report, json.loads(args.baseline.read_text()), args.max_ratio)
        if failures:
            raise SystemExit("\n".join(failures))


if __name__ == "__main__":
    main()
