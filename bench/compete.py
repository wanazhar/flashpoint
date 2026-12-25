#!/usr/bin/env python3
"""Head-to-head correctness and timing against fzf and ripgrep."""

import argparse
import json
import math
import statistics
import subprocess
import time
from pathlib import Path

FILTER_QUERIES = ("ini", "src/main", "kernel")

GREP_CASES = [
    ["main"],
    ["-i", "MAIN"],
    ["-w", "main"],
    ["-l", "main"],
    ["-c", "main"],
    ["-C", "1", "main"],
    ["-o", "m[a-z]+n"],
    ["-e", "main", "-e", "cafe"],
    ["zzz"],
]


def run_stdin(exe, args, data):
    return subprocess.run(
        [exe, *args], input=data, stdout=subprocess.PIPE,
        stderr=subprocess.PIPE, check=False,
    )


def run_cmd(exe, args, cwd):
    return subprocess.run(
        [exe, *args], cwd=cwd, stdin=subprocess.DEVNULL,
        stdout=subprocess.PIPE, stderr=subprocess.PIPE, check=False,
    )


def timed_stdin(exe, args, corpus, sink):
    with open(corpus, "rb") as source:
        started = time.perf_counter_ns()
        proc = subprocess.run(
            [exe, *args], stdin=source, stdout=sink,
            stderr=subprocess.PIPE, check=False,
        )
    return (time.perf_counter_ns() - started) / 1_000_000, proc.returncode


def timed_cmd(exe, args, cwd, sink):
    started = time.perf_counter_ns()
    proc = subprocess.run(
        [exe, *args], cwd=cwd, stdin=subprocess.DEVNULL, stdout=sink,
        stderr=subprocess.PIPE, check=False,
    )
    return (time.perf_counter_ns() - started) / 1_000_000, proc.returncode


def interleaved_pair(exe_a, args_a, exe_b, args_b, runs, cwd, corpus, sink):
    for _ in range(2):
        if corpus is None:
            timed_cmd(exe_a, args_a, cwd, sink)
            timed_cmd(exe_b, args_b, cwd, sink)
        else:
            timed_stdin(exe_a, args_a, corpus, sink)
            timed_stdin(exe_b, args_b, corpus, sink)
    times_a, times_b = [], []
    for i in range(runs):
        pair = ((exe_a, args_a, times_a), (exe_b, args_b, times_b))
        if i % 2:
            pair = tuple(reversed(pair))
        for exe, args, samples in pair:
            if corpus is None:
                elapsed, _ = timed_cmd(exe, args, cwd, sink)
            else:
                elapsed, _ = timed_stdin(exe, args, corpus, sink)
            samples.append(elapsed)
    return statistics.median(times_a), statistics.median(times_b)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--blood", required=True)
    parser.add_argument("--fzf", default="fzf")
    parser.add_argument("--rg", default="rg")
    parser.add_argument("--corpus", required=True, type=Path)
    parser.add_argument("--grep-root", type=Path)
    parser.add_argument("--runs", type=int, default=5)
    parser.add_argument("--output", type=Path)
    args = parser.parse_args()
    if args.runs < 3 or args.runs % 2 == 0:
        parser.error("--runs must be an odd number >= 3")

    blood = str(Path(args.blood).resolve())
    data = args.corpus.read_bytes()
    corpus = str(args.corpus.resolve())
    report = {"filter": {}, "grep": {}, "errors": 0}

    with open("/dev/null", "wb") as sink:
        ratios = []
        for query in FILTER_QUERIES:
            expected = run_stdin(args.fzf, ["--filter", query], data)
            actual = run_stdin(blood, ["--filter", query], data)
            expected_lines = sorted(expected.stdout.splitlines())
            actual_lines = sorted(actual.stdout.splitlines())
            ok = expected.returncode == actual.returncode and expected_lines == actual_lines
            if not ok:
                report["errors"] += 1
            blood_ms, fzf_ms = interleaved_pair(
                blood, ["--filter", query], args.fzf, ["--filter", query],
                args.runs, ".", corpus, sink,
            )
            speedup = fzf_ms / blood_ms if blood_ms else 0.0
            ratios.append(speedup)
            report["filter"][query] = {
                "hits": len(expected_lines),
                "errors": 0 if ok else 1,
                "blood_ms": round(blood_ms, 3),
                "fzf_ms": round(fzf_ms, 3),
                "speedup": round(speedup, 3),
            }
        report["filter_geomean_speedup"] = round(
            math.exp(sum(math.log(x) for x in ratios) / len(ratios)), 3
        ) if ratios else 0.0

        if args.grep_root:
            root = str(args.grep_root.resolve())
            grep_ratios = []
            for case in GREP_CASES:
                expected = run_cmd(args.rg, case, root)
                actual = run_cmd(blood, ["--grep", *case], root)
                ok = (
                    expected.returncode == actual.returncode
                    and sorted(expected.stdout.splitlines()) == sorted(actual.stdout.splitlines())
                )
                if not ok:
                    report["errors"] += 1
                blood_ms, rg_ms = interleaved_pair(
                    blood, ["--grep", *case], args.rg, case,
                    args.runs, root, None, sink,
                )
                speedup = rg_ms / blood_ms if blood_ms else 0.0
                grep_ratios.append(speedup)
                report["grep"][" ".join(case)] = {
                    "errors": 0 if ok else 1,
                    "blood_ms": round(blood_ms, 3),
                    "rg_ms": round(rg_ms, 3),
                    "speedup": round(speedup, 3),
                }
            report["grep_geomean_speedup"] = round(
                math.exp(sum(math.log(x) for x in grep_ratios) / len(grep_ratios)), 3
            ) if grep_ratios else 0.0

    text = json.dumps(report, indent=2, sort_keys=True)
    print(text)
    if args.output:
        args.output.write_text(text + "\n")
    raise SystemExit(1 if report["errors"] else 0)


if __name__ == "__main__":
    main()
