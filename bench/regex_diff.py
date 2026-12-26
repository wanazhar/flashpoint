#!/usr/bin/env python3
"""Seeded, replayable comparisons within fpt's byte-regex subset."""

import argparse
import os
import random
import subprocess
import tempfile
from pathlib import Path


def branch(rng):
    # Require at least one consuming atom to compare -o records directly.
    atoms = ["a", "b", "x", "[ab]", "[0-9]", "[a-c]", ".", "_"]
    count = rng.randint(1, 5)
    required = rng.randrange(count)
    pieces = [rng.choice(["", "", "^"])]
    for i in range(count):
        quantifier = rng.choice(["", "+", "{2}"] if i == required
                                else ["", "?", "+", "*", "{2}"])
        pieces.append(rng.choice(atoms) + quantifier)
    pieces.append(rng.choice(["", "", "$"]))
    return "".join(pieces)


def run(binary, seed, cases, root):
    rng = random.Random(seed)
    data = ["", "a", "aaaaab", "1a2b", "ABC_101", "aa bb aa", "abab ababcd aab aaab"]
    for _ in range(60):
        data.append("".join(rng.choices("aabbcx019 _ABC", k=rng.randrange(40))))
    (root / "input").write_text("\n".join(data) + "\n")
    (root / "unicode").write_text("café\nпривет\n中文\n١٢٣\n123\n")
    env = dict(os.environ, XDG_CACHE_HOME=str(root / ".cache"))
    for i in range(cases):
        pattern = branch(rng)
        if rng.randrange(3) == 0:
            pattern += "|" + branch(rng)
        flags = rng.choice([[], ["-i"], ["-n"], ["-o"], ["-i", "-o"]])
        args = [*flags, pattern, "input"]

        def result(cmd):
            proc = subprocess.run([*cmd, *args], cwd=root, env=env, capture_output=True,
                                  stdin=subprocess.DEVNULL, timeout=5)
            if proc.returncode not in (0, 1):
                raise RuntimeError((seed, i, args, proc.returncode, proc.stderr))
            return proc.returncode, proc.stdout

        expected = result(["rg", "--no-config"])
        actual = result([binary, "--grep", "--no-cache"])
        if expected != actual:
            raise AssertionError((seed, i, args, expected[0], actual[0],
                                  expected[1][:200], actual[1][:200]))
    for pattern in ["(ab)+", "(a|b){2,3}", "^(ab|cd)+$", "(a{1,2}b|ab{2})+", "(ab|a){1,}", "(a)?b{2,}"]:
        for flags in [[], ["-o"], ["-n"]]:
            args = [*flags, pattern, "input"]
            expected = result(["rg", "--no-config"])
            actual = result([binary, "--grep", "--no-cache"])
            if expected != actual:
                raise AssertionError((seed, "grouped", args, expected[0], actual[0],
                                      expected[1][:200], actual[1][:200]))
    for extra in [
        ["-e", "a|", "-e", "b"],
        ["-e", "^(a)", "-e", "(b)$"],
        ["-e", "[a-c]+", "-e", "[0-9]+"],
        ["-o", "-e", "(ab)+", "-e", "a+b"],
    ]:
        args = [*extra, "input"]
        expected = result(["rg", "--no-config"])
        actual = result([binary, "--grep", "--no-cache"])
        if expected != actual:
            raise AssertionError((seed, "multi-pattern", args, expected[0], actual[0],
                                  expected[1][:200], actual[1][:200]))
    for pattern in [r"\p{L}+", r"\p{N}+", r"^\p{L}+$", r"\w+", r"\b\w+\b", "café"]:
        for flags in [[], ["-o"], ["-n"], ["-o", "-w"]]:
            args = [*flags, pattern, "unicode"]
            expected = result(["rg", "--no-config"])
            actual = result([binary, "--grep", "--no-cache"])
            if expected != actual:
                raise AssertionError((seed, "unicode", args, expected[0], actual[0],
                                      expected[1][:200], actual[1][:200]))

    for pattern, replacement in [
        ("(a|b)(b)", "$2-$1"),
        ("((a)|(b))(b)", "[$1][$2][$3][$4]"),
        ("(a)(b)?", "$1:$2"),
        ("[ab]+", "$0!"),
    ]:
        args = ["-r", replacement, pattern, "input"]
        expected = result(["rg", "--no-config"])
        actual = result([binary, "--grep", "--no-cache"])
        if expected != actual:
            raise AssertionError((seed, "replace", args, expected[0], actual[0],
                                  expected[1][:200], actual[1][:200]))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--blood", required=True, type=Path)
    parser.add_argument("--seed", type=int, default=173)
    parser.add_argument("--cases", type=int, default=250)
    args = parser.parse_args()
    if args.cases <= 0:
        parser.error("cases must be positive")
    with tempfile.TemporaryDirectory(prefix="fpt-regex-") as directory:
        run(args.blood.resolve(), args.seed, args.cases, Path(directory))
    print(f"PASS seed={args.seed} cases={args.cases}")
