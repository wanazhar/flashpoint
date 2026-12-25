#!/usr/bin/env python3
"""Build an advisory same-host PR comparison and retain the raw measurements."""

import argparse
import json
import math
import os
import platform
import tempfile
from collections import defaultdict
import subprocess
import sys
from pathlib import Path

from scale import cold, large, summarize

HERE = Path(__file__).resolve().parent


def collect(binary, rounds, scans):
    def run(script, *args):
        command = [sys.executable, HERE / script, "--blood", binary, *args]
        return json.loads(subprocess.check_output(command, timeout=300))

    with tempfile.TemporaryDirectory(prefix="fpt-report-") as tmp:
        env = {k: v for k, v in os.environ.items() if not k.startswith("FPT_")}
        env.update(HOME=tmp, XDG_CACHE_HOME=tmp + "/cache")
        large(binary, Path(tmp), 100000, rounds, env, scans)
    return {
        "scale": {"milliseconds": summarize(scans)},
        "edits": run("workloads.py", "--rounds", str(rounds), "--modules", "10000"),
        "memory": run("memory.py"),
    }


def metrics(data):
    for suite in ("scale", "edits"):
        for key, row in data[suite]["milliseconds"].items():
            if len(row["samples"]) > 1 and not key.endswith("/rg"):
                yield f"{suite}/{key} (ms)", row["median"], row["p95"]
    for mode in ("filter", "grep"):
        for name in ("peak_rss_kib", "peak_heap_bytes", "allocation_calls"):
            yield f"{mode}/{name}", data["memory"][mode][name], None


def summary(report, threshold):
    print("## Flashpoint performance comparison\n")
    print(f"{report['host']} · {report['rounds']} rounds · lower is better. "
          "Timing columns use medians. Memory and allocation counts use individual runs.\n")
    print("| Workload | Base | Head | Head p95 | Head/base |")
    print("|---|---:|---:|---:|---:|")
    alerts = []
    for before, after in zip(metrics(report["base"]), metrics(report["head"]), strict=True):
        key, old, _ = before
        name, new, p95 = after
        if name != key:
            raise ValueError("inconsistent workloads")
        ratio = new / old if old else None
        flag = ratio is not None and ratio > threshold
        ratio_text = f"{ratio:.2f}×" if ratio is not None else "—"
        if flag:
            alerts.append(key)
            ratio_text = f"**{ratio_text}**"
        tail = "—" if p95 is None else f"{p95:.2f}"
        print(f"| `{key}` | {old:.2f} | {new:.2f} | {tail} | {ratio_text} |")
    print(f"\n{len(alerts)} metrics exceeded {threshold:.2f}× baseline. "
          "Recheck on an idle host before attributing a change to the PR.")
    return alerts


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--base", type=Path, required=True)
    parser.add_argument("--blood", type=Path, required=True)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--rounds", type=int, default=5)
    parser.add_argument("--max-ratio", type=float, default=1.25)
    parser.add_argument("--fail-on-regression", action="store_true")
    args = parser.parse_args()
    if args.rounds < 2 or not math.isfinite(args.max_ratio) or args.max_ratio <= 0:
        parser.error("use at least two rounds and a positive finite ratio")
    # Alternate binaries within each literal workload so changes in machine
    # load do not systematically favor the first build.
    head = defaultdict(list)
    base = defaultdict(list)
    with tempfile.TemporaryDirectory() as tmp:
        env = dict(os.environ, HOME=tmp, XDG_CACHE_HOME=tmp + "/cache")
        cold(args.blood.resolve(), Path("/usr/include"), env, args.rounds, head, args.base.resolve())
    for key in list(head):
        if key.endswith("/base"):
            base[key.removesuffix("/base") + "/fpt"] = head.pop(key)
    report = {"host": f"{platform.system()} {platform.machine()}", "rounds": args.rounds,
              "base": collect(args.base.resolve(), args.rounds, base),
              "head": collect(args.blood.resolve(), args.rounds, head)}
    args.out.write_text(json.dumps(report, indent=2) + "\n")
    if summary(report, args.max_ratio) and args.fail_on_regression:
        raise SystemExit(1)


if __name__ == "__main__":
    main()
