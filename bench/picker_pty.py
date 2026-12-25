#!/usr/bin/env python3
"""Live PTY smoke tests for the interactive path picker."""

import argparse
import os
import pty
import select
import termios
import subprocess
import tempfile
import time
from pathlib import Path


def run_case(blood, root, payload):
    master, slave = pty.openpty()
    termios.tcsetwinsize(slave, (30, 100))
    proc = subprocess.Popen([blood], cwd=root, stdin=slave, stdout=slave, stderr=slave)
    try:
        data = b""
        sent = False
        deadline = time.monotonic() + 30
        while time.monotonic() < deadline:
            if select.select([master], [], [], 0.1)[0]:
                data += os.read(master, 65536)
                if not sent and b"2/2 matches" in data:
                    os.write(master, payload)
                    sent = True
            elif proc.poll() is not None:
                return proc.returncode, data
        raise TimeoutError(data[-500:])
    finally:
        if proc.poll() is None:
            proc.kill()
        proc.wait()
        os.close(master)
        os.close(slave)


def check_git_refresh(blood):
    """Type before metadata settles, then wait for a real filtered frame."""
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp, "repo")
        root.mkdir()
        env = dict(os.environ, HOME=tmp, XDG_CONFIG_HOME=tmp, XDG_CACHE_HOME=tmp)
        subprocess.run(["git", "init", "-q"], cwd=root, env=env, check=True)
        for i in range(600):
            (root / f"a{i:03}.txt").touch()
        (root / "z.rs").touch()
        subprocess.run(["git", "add", "z.rs"], cwd=root, env=env, check=True)
        master, slave = pty.openpty()
        termios.tcsetwinsize(slave, (30, 100))
        proc = subprocess.Popen([blood], cwd=root, env=env, stdin=slave, stdout=slave, stderr=slave)

        def wait_for(*tokens):
            deadline = time.monotonic() + 15
            data = b""
            while time.monotonic() < deadline and proc.poll() is None:
                if select.select([master], [], [], 0.1)[0]:
                    data += os.read(master, 65536)
                    if all(token in data for token in tokens):
                        return
            raise AssertionError((tokens, data[-500:]))

        try:
            wait_for(b"512/601")
            os.write(master, b"*.rs\x07\x07")
            wait_for(b"status:staged *.rs", b"1/601", b"z.rs")
            os.write(master, b"\x15")
            wait_for(b"512/601")
            os.write(master, b"\r")
            assert proc.wait(timeout=10) == 0
            print("PASS Git metadata refresh and filter reset")
        finally:
            if proc.poll() is None:
                proc.kill()
            proc.wait()
            os.close(master)
            os.close(slave)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--blood", required=True)
    args = parser.parse_args()
    blood = str(Path(args.blood).resolve())
    errors = 0

    with tempfile.TemporaryDirectory(prefix="fpt-picker-pty-") as root_str:
        root = Path(root_str)
        Path(root, "main.rs").write_text("fn main() {}\n")
        Path(root, "other.txt").write_text("other\n")

        code, out = run_case(blood, root, b"main\r")
        ok = code == 0 and b"\x1b[?1049lmain.rs\r\n" in out
        errors += int(not ok)
        print("PASS" if ok else "FAIL", "enter accepts after terminal restore", code)

        code, out = run_case(blood, root, b"\t\r")
        ok = code == 0 and b"\x1b[?1049lmain.rs\r\n" in out
        errors += int(not ok)
        print("PASS" if ok else "FAIL", "multi-select accepts checked path", code)

        code, out = run_case(blood, root, b"\x1b")
        ok = code == 0 and b"\x1b[?1049lmain.rs\r\n" not in out
        errors += int(not ok)
        print("PASS" if ok else "FAIL", "escape cancels without accepted output", code)

        code, out = run_case(blood, root, b"\x03")
        ok = b"\x1b[?1049lmain.rs\r\n" not in out
        errors += int(not ok)
        print("PASS" if ok else "FAIL", "ctrl-c leaves without accepted output", code)

    check_git_refresh(blood)
    print(f"errors={errors} work=5")
    raise SystemExit(1 if errors else 0)


if __name__ == "__main__":
    main()
