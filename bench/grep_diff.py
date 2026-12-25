#!/usr/bin/env python3
"""Differential content-search checks against rg, with deterministic-record comparison."""

import argparse
import json
import os
import subprocess
import tempfile
from pathlib import Path

CASES = [
    ["main"], ["-w", "main"], ["-i", "MAIN"], ["-F", "main()"],
    ["-l", "main"], ["-c", "main"], ["-C", "1", "main"],
    ["-A", "1", "-B", "1", "main"], ["-v", "main"], ["-o", "m[a-z]+n"],
    ["-r", "[$0]", "main"], ["--vimgrep", "main"],
    ["-e", "main", "-e", "cafe"], ["main", "sub"], ["--hidden", "main"],
    ["--no-ignore", "main"], ["main", "binary.dat"], ["main", "invalid.txt"],
    ["main", "sub/empty.txt"], ["zzz"],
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
        }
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

    print(json.dumps({"errors": errors, "order_differences": order_differences, "work": len(CASES) + 2}))
    raise SystemExit(1 if errors else 0)


if __name__ == "__main__":
    main()
