#!/usr/bin/env python3
"""Benchmark fpt against installed path/content search tools."""
import json, os, statistics, subprocess, time
from pathlib import Path

ROOT = "/usr/include"
REPO = str(Path.cwd())
BLOOD = str(Path("blood/fpt").resolve())

def run(cmd, cwd=None, env=None, timeout=30):
    return subprocess.run(cmd, cwd=cwd, env=env, stdin=subprocess.DEVNULL,
                          stdout=subprocess.PIPE, stderr=subprocess.PIPE, timeout=timeout)

def bench(cmd, cwd=None, env=None, runs=5):
    for _ in range(1):
        run(cmd, cwd=cwd, env=env)
    samples = []
    for _ in range(runs):
        t = time.perf_counter_ns()
        p = run(cmd, cwd=cwd, env=env)
        samples.append((time.perf_counter_ns() - t) / 1_000_000)
    return round(statistics.median(samples), 3), p.returncode

env_cold = dict(os.environ, FPT_NO_CACHE="1")
report = {"listing": {}, "content": {}, "repo": {}, "notes": {}}

listing = {
    "fpt": [BLOOD, "--list", ROOT],
    "fd": ["fd", "--type", "f", ".", ROOT],
    "find": ["find", ROOT, "-type", "f"],
    "rg --files": ["rg", "--files", ROOT],
    "tree": ["tree", "-f", "-i", "--noreport", ROOT],
}
for name, cmd in listing.items():
    ms, rc = bench(cmd)
    lines = len(run(cmd).stdout.splitlines())
    report["listing"][name] = {"ms": ms, "rc": rc, "lines": lines}

content = {
    "fpt --no-cache (indexed)": ([BLOOD, "--grep", "main", ROOT], env_cold),
    "fpt warm": ([BLOOD, "--grep", "main", ROOT], None),
    "rg": (["rg", "main", ROOT], None),
    "grep -r": (["grep", "-r", "main", ROOT], None),
    "ack": (["ack", "main", ROOT], None),
}
for name, (cmd, env) in content.items():
    ms, rc = bench(cmd, env=env)
    lines = len(run(cmd, env=env).stdout.splitlines())
    report["content"][name] = {"ms": ms, "rc": rc, "lines": lines}

repo = {
    "fpt --list": ([BLOOD, "--list", "."], None),
    "git ls-files": (["git", "ls-files"], None),
    "fpt --grep --no-cache": ([BLOOD, "--grep", "--no-cache", "main", "."], env_cold),
    "git grep": (["git", "grep", "-n", "main"], None),
}
for name, (cmd, env) in repo.items():
    ms, rc = bench(cmd, cwd=REPO, env=env)
    lines = len(run(cmd, cwd=REPO, env=env).stdout.splitlines())
    report["repo"][name] = {"ms": ms, "rc": rc, "lines": lines}

report["notes"]["sg"] = "system /usr/bin/sg is newgrp, not ast-grep; skipped"
try:
    ms, rc = bench(["broot", "--cmd", ":quit", ROOT], runs=3)
    report["notes"]["broot"] = {"ms_startup_quit": ms, "rc": rc}
except Exception as e:
    report["notes"]["broot"] = {"error": str(e)}

print(json.dumps(report, indent=2, sort_keys=True))
