#!/usr/bin/env python3
"""Measure uninstrumented peak RSS and glibc allocation calls in separate processes."""

import argparse
import json
import os
import re
import shutil
import subprocess
import tempfile
from pathlib import Path


def measure(cmd, data, env):
    def capture(prefix):
        return subprocess.run([*prefix, *cmd], env=env, input=data, capture_output=True,
                              check=True, timeout=120)

    plain = capture(["/usr/bin/time", "-f", "%M"])
    traced = capture(["memusage"])
    if traced.stdout != plain.stdout or not plain.stdout:
        raise RuntimeError(f"inconsistent workload output for {cmd}")
    log = re.sub(rb"\x1b\[[0-9;]*m", b"", traced.stderr)
    summary = re.search(rb"heap total: (\d+), heap peak: (\d+)", log)
    calls = re.findall(rb"(malloc|calloc|realloc)\|\s+(\d+)", log)
    if not summary or len(calls) != 3:
        raise RuntimeError(log[:512])
    return {"peak_rss_kib": int(plain.stderr.strip().splitlines()[-1]),
            "heap_total_bytes": int(summary[1]), "peak_heap_bytes": int(summary[2]),
            "allocation_calls": sum(int(n) for _, n in calls),
            "output_bytes": len(plain.stdout)}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--blood", required=True, type=Path)
    parser.add_argument("--paths", type=int, default=100000)
    parser.add_argument("--root", type=Path, default=Path("/usr/include"))
    args = parser.parse_args()
    if args.paths < 1 or not shutil.which("memusage") or not Path("/usr/bin/time").exists():
        parser.error("need positive path count, glibc memusage and GNU time")
    with tempfile.TemporaryDirectory() as tmp:
        env = {k: v for k, v in os.environ.items() if not k.startswith("FPT_")}
        env.update(XDG_CACHE_HOME=tmp, LC_ALL="C", FPT_NO_CACHE="1")
        paths = b"".join(f"pkg/{i}/main.rs\n".encode() for i in range(args.paths))
        binary = args.blood.resolve()
        print(json.dumps({"paths": args.paths, "root": str(args.root.resolve()),
                          "filter": measure([binary, "--filter", "main"], paths, env),
                          "grep": measure([binary, "--grep", "--no-ignore", "-F", "main",
                                           args.root.resolve()], b"", env)}, indent=2))


if __name__ == "__main__":
    main()
