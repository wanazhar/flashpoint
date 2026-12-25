#!/usr/bin/env python3
"""Interleaved release benchmark for the Blood rewrite's R1 filter race."""

import argparse
import json
import math
import statistics
import subprocess
import time
from pathlib import Path

QUERIES = ("ini", "src/main", "kernel")


def run_checked(exe, query, corpus):
    proc = subprocess.run(
        [exe, "--filter", query],
        stdin=corpus.open("rb"),
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        check=False,
    )
    if proc.returncode not in (0, 1):
        raise RuntimeError(f"{exe} --filter {query}: {proc.stderr.decode(errors='replace')}")
    return proc.returncode, proc.stdout


def timed(exe, query, corpus):
    with corpus.open("rb") as source, open("/dev/null", "wb") as sink:
        started = time.perf_counter_ns()
        proc = subprocess.run(
            [exe, "--filter", query], stdin=source, stdout=sink,
            stderr=subprocess.PIPE, check=False,
        )
        elapsed = time.perf_counter_ns() - started
    if proc.returncode not in (0, 1):
        raise RuntimeError(f"{exe} --filter {query}: {proc.stderr.decode(errors='replace')}")
    return elapsed / 1_000_000


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--rust", required=True)
    parser.add_argument("--blood", required=True)
    parser.add_argument("--corpus", required=True, type=Path)
    parser.add_argument("--runs", type=int, default=7)
    parser.add_argument("--output", type=Path)
    parser.add_argument("--target", type=float)
    args = parser.parse_args()
    if args.runs < 3 or args.runs % 2 == 0:
        parser.error("--runs must be an odd number >= 3")

    rust = str(Path(args.rust).resolve())
    blood = str(Path(args.blood).resolve())
    corpus = args.corpus.resolve()
    report = {"queries": {}, "errors": 0, "order_differences": 0, "work": 0}
    ratios = []

    for query in QUERIES:
        rust_code, rust_out = run_checked(rust, query, corpus)
        blood_code, blood_out = run_checked(blood, query, corpus)
        rust_lines = sorted(rust_out.splitlines())
        blood_lines = sorted(blood_out.splitlines())
        errors = int(rust_code != blood_code or rust_lines != blood_lines)
        order_diff = int(errors == 0 and rust_out != blood_out)
        report["errors"] += errors
        report["order_differences"] += order_diff
        report["work"] += 1_000_000

        for _ in range(2):
            timed(rust, query, corpus)
            timed(blood, query, corpus)
        rust_times, blood_times = [], []
        for iteration in range(args.runs):
            pair = ((rust, rust_times), (blood, blood_times))
            if iteration % 2:
                pair = tuple(reversed(pair))
            for exe, samples in pair:
                samples.append(timed(exe, query, corpus))
        rust_med = statistics.median(rust_times)
        blood_med = statistics.median(blood_times)
        ratio = rust_med / blood_med
        ratios.append(ratio)
        report["queries"][query] = {
            "hits": len(rust_lines), "errors": errors,
            "order_difference": bool(order_diff),
            "rust_ms": round(rust_med, 3), "blood_ms": round(blood_med, 3),
            "speedup": round(ratio, 3),
            "rust_samples_ms": [round(x, 3) for x in rust_times],
            "blood_samples_ms": [round(x, 3) for x in blood_times],
        }

    geomean = math.exp(sum(math.log(x) for x in ratios) / len(ratios))
    report["geomean_speedup"] = round(geomean, 3)
    text = json.dumps(report, indent=2, sort_keys=True)
    print(text)
    if args.output:
        args.output.write_text(text + "\n")
    if report["errors"]:
        raise SystemExit(1)
    if args.target is not None and geomean < args.target:
        raise SystemExit(2)


if __name__ == "__main__":
    main()
