#!/usr/bin/env python3
"""Regression cases for stack depth, ambiguous repeats and large -o scans."""

import argparse
import subprocess
import tempfile
from pathlib import Path


def verify(binary, root):
    def check(pattern, data, expected, flags=()):
        (root / "input").write_bytes(data)
        proc = subprocess.run([binary, "--grep", "--no-cache", *flags, pattern, "input"],
                              cwd=root, capture_output=True, timeout=10)
        if proc.returncode != int(not expected) or proc.stdout != expected:
            raise AssertionError((pattern[:60], proc.returncode, proc.stdout[:100], proc.stderr[:200]))

    check("a*" * 80 + "b", b"a" * 8192 + b"\n", b"")
    check("a{" + "9" * 500 + "}", b"aaa\n", b"")
    check("(" * 4000 + "a" + ")" * 4000, b"a\n", b"")
    check("((a{256}){256}){256}", b"a\n", b"")
    check("(a){5,2}", b"aaaaa\n", b"")
    check("(a)\\" + "9" * 500, b"aa\n", b"")
    check(r"(?P<café>a)\k<café>", b"aa\n", b"aa\n")
    deep = b"a" * 12000 + b"b\n"
    check("a" * 12000 + ".", deep, deep)
    data = (b"nope\n" * 15000 + b"aaaab\n") * 3
    check("a+b", data, b"15001:aaaab\n30002:aaaab\n45003:aaaab\n", ["-n", "-o"])
    check("(a+)\\1", b"a" * 1000 + b"\n", b"a" * 1000 + b"\n")
    check("(?P<w>a+)\\k<w>", b"a" * 1000 + b"\n", b"a" * 1000 + b"\n")
    check("(?<=a{20})b", b"a" * 20000 + b"b\n", b"a" * 20000 + b"b\n")
    check("(?=a+b)a+", b"a" * 20000 + b"\n", b"")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--blood", required=True, type=Path)
    args = parser.parse_args()
    with tempfile.TemporaryDirectory() as tmp:
        verify(args.blood.resolve(), Path(tmp))
    print("PASS deep sequences, repeated failures, oversized counts and chunk offsets")
