#!/usr/bin/env python3
"""Compare PCRE-style groups, backreferences, and lookarounds with Python re."""

import argparse
import re
import subprocess
import tempfile
from pathlib import Path

LINES = [
    "foo123 foobar foox",
    "foo foo",
    "foo bar",
    "cbar foobar",
    "bar bar",
]

CASES = [
    (r"(?P<first>foo)(?P<num>[0-9]+)", ["-r", "$num-$first"]),
    (r"(?P<first>foo)(?P<num>[0-9]+)", ["-r", "${first}:${num}"]),
    (r"(foo|bar) \1", ["-o"]),
    (r"(?P<word>foo|bar) \k<word>", ["-o"]),
    (r"foo(?=bar)", ["-o"]),
    (r"foo(?!bar)", ["-o"]),
    (r"(?<=foo)bar", ["-o"]),
    (r"(?<!foo)bar", ["-o"]),
]


def py_pattern(pattern):
    return re.sub(r"\\k<([^>]+)>", r"(?P=\1)", pattern)


def py_replacement(rep):
    return re.sub(r"\$(\{[^}]+\}|[A-Za-z0-9_]+)",
                  lambda m: "\\g<" + m.group(1).strip("{}") + ">", rep)


def expected(pattern, flags):
    out = []
    pattern = py_pattern(pattern)
    for line_no, line in enumerate(LINES, 1):
        if "-r" in flags:
            rep = py_replacement(flags[flags.index("-r") + 1])
            if re.search(pattern, line):
                out.append(re.sub(pattern, rep, line))
            continue
        for m in re.finditer(pattern, line):
            out.append(f"{line_no}:{m.group(0)}" if "-n" in flags else m.group(0))
    return out


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--blood", required=True, type=Path)
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="fpt-pcre-diff-") as root:
        Path(root, "input").write_text("\n".join(LINES) + "\n")
        for pattern, flags in CASES:
            proc = subprocess.run(
                [str(args.blood.resolve()), "--grep", "--no-cache", *flags, pattern, "input"],
                cwd=root, capture_output=True, timeout=10,
            )
            want = expected(pattern, flags)
            got = proc.stdout.decode("utf-8", "replace").splitlines()
            if proc.returncode not in (0, 1) or got != want:
                raise AssertionError((pattern, flags, want, got, proc.returncode))
    print("PASS groups, backreferences, lookarounds and named replacements")


if __name__ == "__main__":
    main()
