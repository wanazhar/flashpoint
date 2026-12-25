#!/usr/bin/env python3
"""Live PTY smoke tests for the interactive path picker."""

import argparse
import shlex
import subprocess
import tempfile
import time
from pathlib import Path


def command(blood, root, log):
    return f"cd {shlex.quote(str(root))} && {shlex.quote(str(blood))}"


def log_path(root, name):
    return root.parent / f"{root.name}-{name}.log"


def run_case(blood, root, log, payload, settle=0):
    if settle:
        proc = subprocess.Popen(["script", "-qec", command(blood, root, log)], stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
        time.sleep(settle)
        proc.stdin.write(payload)
        proc.stdin.flush()
        time.sleep(0.3)
        proc.stdin.close()
        code = proc.wait(timeout=30)
        data = Path(log).read_bytes() if Path(log).exists() else proc.stdout.read() + proc.stderr.read()
        Path(log).unlink(missing_ok=True)
        return code, data
    proc = subprocess.run(
        ["script", "-qec", command(blood, root, log)],
        input=payload, stdout=subprocess.PIPE, stderr=subprocess.PIPE, timeout=30,
    )
    data = Path(log).read_bytes() if Path(log).exists() else proc.stdout + proc.stderr
    Path(log).unlink(missing_ok=True)
    return proc.returncode, data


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

        code, out = run_case(blood, root, log_path(root, "accept"), b"main\r")
        ok = code == 0 and b"\x1b[?1049lmain.rs\r\n" in out
        errors += int(not ok)
        print("PASS" if ok else "FAIL", "enter accepts after terminal restore", code)

        code, out = run_case(blood, root, log_path(root, "multi"), b"\t\r")
        ok = code == 0 and b"\x1b[?1049lmain.rs\r\n" in out
        errors += int(not ok)
        print("PASS" if ok else "FAIL", "multi-select accepts checked path", code)

        code, out = run_case(blood, root, log_path(root, "escape"), b"\x1b", settle=1)
        ok = code == 0 and b"\x1b[?1049lmain.rs\r\n" not in out
        errors += int(not ok)
        print("PASS" if ok else "FAIL", "escape cancels without accepted output", code)

        code, out = run_case(blood, root, log_path(root, "ctrl-c"), b"\x03", settle=1)
        ok = b"\x1b[?1049lmain.rs\r\n" not in out
        errors += int(not ok)
        print("PASS" if ok else "FAIL", "ctrl-c leaves without accepted output", code)

    print(f"errors={errors} work=4")
    raise SystemExit(1 if errors else 0)


if __name__ == "__main__":
    main()
