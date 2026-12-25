#!/usr/bin/env python3
"""Differential content-search checks against rg, with deterministic-record comparison."""

import argparse
import json
import os
import subprocess
import tempfile
from pathlib import Path

SIZES = (31, 32, 33, 16383, 16384, 16385, 65535, 65536, 65537)
CASES = [
    ["main"], ["-w", "main"], ["-i", "MAIN"], ["-F", "main()"],
    ["-l", "main"], ["-c", "main"], ["-C", "1", "main"],
    ["-A", "1", "-B", "1", "main"], ["-v", "main"], ["-o", "m[a-z]+n"],
    ["-r", "[$0]", "main"], ["--vimgrep", "main"],
    ["-e", "main", "-e", "cafe"], ["main", "sub"], ["--hidden", "main"],
    ["-F", "-e", "main", "-e", "cafe"],
    ["-Fi", "-e", "ALPHA|BETA", "-e", "a.b", "literals.txt"],
    ["-Fo", "-e", "alpha|beta", "-e", "a.b", "literals.txt"],
    ["-F", "-e", "missing", "-e", "", "literals.txt"],
    ["-F", "-e", "missing", "-e", "", "long.txt"],
    ["-Fw", "-e", "foo", "-e", "foobar", "literals.txt"],
    ["-Fw", "-e", "foo", "-e", "foobar", "long.txt"],
    ["--no-ignore", "main"], ["main", "binary.dat"], ["main", "invalid.txt"],
    ["main", "sub/empty.txt"], ["zzz"],
    *[["-i", "-F", "needle", f".edge-{size}"] for size in SIZES],
]


def run(exe, args, root):
    return subprocess.run(
        [exe, *args], cwd=root, stdin=subprocess.DEVNULL,
        stdout=subprocess.PIPE, stderr=subprocess.PIPE, check=False,
    )


def normalized_json(output):
    rows = []
    for line in output.splitlines():
        row = json.loads(line)
        if row.get("type") == "summary":
            continue
        if row.get("type") == "end":
            row.get("data", {}).get("stats", {}).pop("elapsed", None)
        rows.append(row)
    return sorted(rows, key=lambda row: json.dumps(row, sort_keys=True))


def cache_regression(blood, directory):
    """Refresh the shared index via another query before repeating a cached one."""
    root = Path(directory, "tree")
    root.mkdir()
    env = dict(os.environ, XDG_CACHE_HOME=str(Path(directory, "cache")))
    env.pop("FPT_NO_CACHE", None)

    def search(pattern):
        result = subprocess.run(
            [blood, "--grep", pattern, "."], cwd=root, env=env,
            stdin=subprocess.DEVNULL, capture_output=True, timeout=30,
        )
        return result.returncode, result.stdout

    (root / "a").write_text("other\n")
    if search("needle") != (1, b""):
        return False
    if not any(Path(directory, "cache/fpt/grep-v1").glob("*")):
        return False
    (root / "b").write_text("needle\n")
    if search("other")[0] != 0 or search("needle") != (0, b"b:needle\n"):
        return False

    (root / "c").write_text("needle\n")
    ignore = root / ".ignore"
    ignore.write_text("c\n")
    if search("needle") != (0, b"b:needle\n"):
        return False
    ignore.write_text("b\n")
    return search("other")[0] == 0 and search("needle") == (0, b"c:needle\n")


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--blood", required=True)
    parser.add_argument("--rg", default="rg")
    args = parser.parse_args()
    blood = str(Path(args.blood).resolve())
    errors = 0
    order_differences = 0

    with tempfile.TemporaryDirectory(prefix="fpt-grep-diff-") as root:
        os.makedirs(os.path.join(root, ".git", "info"))
        os.makedirs(os.path.join(root, "sub"))
        Path(root, ".gitignore").write_bytes(b"*.log\n")
        files = {
            "a.rs": b"fn main() { // TODO\n    let cafe = 1;\n}\n",
            "sub/b.txt": b"main\nmainland\nfoo bar\nbefore\nmain after\n",
            "sub/empty.txt": b"",
            ".hidden.txt": b"main hidden\n",
            "ignored.log": b"main ignored\n",
            "binary.dat": b"main\x00more\n",
            "invalid.txt": b"main\xff\n",
            "literals.txt": b"alpha|beta\na.b\naxb\nalpha\n\nfoobar\nfoo\nbar\n",
            "long.txt": b"foobar foo\n" + b"padding alpha beta gamma\n" * 3,
        }
        # A final unterminated match across SIMD, stack-buffer and mmap cutoffs.
        for size in SIZES:
            files[f".edge-{size}"] = b"x" * (size - 6) + b"NeEdLe"
        for name, data in files.items():
            path = Path(root, name)
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(data)

        for case in CASES:
            expected = run(args.rg, case, root)
            actual = run(blood, ["--grep", *case], root)
            same = (
                expected.returncode == actual.returncode
                and sorted(expected.stdout.splitlines()) == sorted(actual.stdout.splitlines())
            )
            exact = expected.stdout == actual.stdout
            errors += int(not same)
            order_differences += int(same and not exact)
            print("PASS" if same else "FAIL", case, "status", expected.returncode, actual.returncode)

        expected = run(args.rg, ["--json", "main"], root)
        actual = run(blood, ["--grep", "--json", "main"], root)
        same = (
            expected.returncode == actual.returncode
            and normalized_json(expected.stdout) == normalized_json(actual.stdout)
        )
        errors += int(not same)
        order_differences += int(expected.stdout != actual.stdout)
        print("PASS" if same else "FAIL", "normalized JSON", expected.returncode, actual.returncode)

        conflict = run(blood, ["--list", "--grep", "main"], root)
        same = conflict.returncode == 2 and not conflict.stdout
        errors += int(not same)
        print("PASS" if same else "FAIL", "mode conflict", conflict.returncode)

    with tempfile.TemporaryDirectory(prefix="fpt-cache-diff-") as directory:
        same = cache_regression(blood, directory)
        errors += int(not same)
        print("PASS" if same else "FAIL", "grep cache after shared index refresh")

    print(json.dumps({"errors": errors, "order_differences": order_differences, "work": len(CASES) + 3}))
    raise SystemExit(1 if errors else 0)


if __name__ == "__main__":
    main()
