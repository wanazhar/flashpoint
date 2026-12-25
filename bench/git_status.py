#!/usr/bin/env python3
"""Check Git filters against loose and packed history, including an empty walk."""
import argparse
import os
from pathlib import Path
import subprocess
import tempfile


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--blood", required=True, type=Path)
    binary = parser.parse_args().blood.resolve()
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp, "repo")
        sub = root / "sub"
        sub.mkdir(parents=True)
        env = dict(os.environ, HOME=tmp, XDG_CONFIG_HOME=tmp, XDG_CACHE_HOME=tmp)

        def git(*args):
            subprocess.run(["git", *args], cwd=root, env=env, check=True)

        def paths(*args, cwd=root):
            result = subprocess.run([binary, "--git-status", *args, "txt"], cwd=cwd,
                                    env=env, capture_output=True, timeout=10, check=True)
            return sorted(result.stdout.splitlines())

        git("init", "-q")
        for name in ["a.txt", "sub/b.txt", "c.txt", "d.txt"]:
            (root / name).write_text("old\n")
        git("add", ".")
        git("-c", "user.name=Test", "-c", "user.email=test@example.org", "commit", "-qm", "init")
        (root / "a.txt").write_text("modified\n")
        git("add", "a.txt")
        git("rm", "-q", "sub/b.txt")
        sub.mkdir(exist_ok=True)
        (root / "d.txt").unlink()
        for packed in (False, True):
            if packed:
                git("gc", "--quiet")
            assert paths("--status", "staged") == [b"a.txt S", b"sub/b.txt D"]
            assert paths("--changed") == [b"a.txt S", b"d.txt D", b"sub/b.txt D"]
            assert paths("--status", "deleted") == [b"d.txt D", b"sub/b.txt D"]
            assert paths("--changed", cwd=sub) == [b"b.txt D"]
            assert paths() == [b"a.txt S", b"c.txt"]
    print("PASS Git deletion discovery and directory scope")


if __name__ == "__main__":
    main()
