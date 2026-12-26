#!/usr/bin/env python3
"""Live PTY smoke tests for the interactive path picker."""

import argparse
import json
import math
import os
import pty
import select
import statistics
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


class PickerSession:
    def __init__(self, blood, root, env):
        self.master, self.slave = pty.openpty()
        termios.tcsetwinsize(self.slave, (40, 120))
        self.proc = subprocess.Popen([blood], cwd=root, env=env,
                                     stdin=self.slave, stdout=self.slave, stderr=self.slave)
        self.buffer = b""

    def close(self):
        if self.proc.poll() is None:
            self.proc.kill()
        self.proc.wait()
        os.close(self.master)
        os.close(self.slave)

    def read_available(self, timeout):
        if select.select([self.master], [], [], timeout)[0]:
            chunk = os.read(self.master, 65536)
            if chunk:
                self.buffer += chunk
                if len(self.buffer) > 4 * 1024 * 1024:
                    self.buffer = self.buffer[-2 * 1024 * 1024:]
                return True
        return False

    def wait_frame(self, query, hits, total, tokens=(), timeout=30, start=0):
        expected = (b"Query: " + query if query else b"Query:") + b"\n"
        header = f"{hits}/{total} matches".encode()
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            tail = self.buffer[start:]
            at = tail.rfind(b"\x1b[H")
            if at >= 0:
                frame = tail[at + 3:].replace(b"\r\n", b"\n")
                if frame.startswith(expected) and header in frame and all(token in frame for token in tokens):
                    return frame
            if self.proc.poll() is not None:
                raise RuntimeError((self.proc.returncode, self.buffer[-500:]))
            self.read_available(min(0.05, max(0.0, deadline - time.monotonic())))
        raise TimeoutError((query, hits, total, tokens, self.buffer[-500:]))

    def send(self, payload, query, hits, total, tokens=(), timeout=30):
        start = len(self.buffer)
        began = time.perf_counter_ns()
        os.write(self.master, payload)
        frame = self.wait_frame(query, hits, total, tokens, timeout, start)
        return (time.perf_counter_ns() - began) / 1e6, frame

    def drain(self, timeout=0.5):
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            if select.select([self.master], [], [], 0.05)[0]:
                try:
                    chunk = os.read(self.master, 65536)
                except OSError:
                    break
                if not chunk:
                    break
                self.buffer += chunk
            else:
                break

    def settle(self, query, hits, total, tokens=(), delay=0.05):
        end = time.monotonic() + delay
        while time.monotonic() < end:
            self.read_available(min(0.02, max(0.0, end - time.monotonic())))
        return self.wait_frame(query, hits, total, tokens, timeout=1, start=0)


def preview_body(index):
    return f"PREVIEW-{index}\n".encode() + b"preview line\n" * 5200


def check_rapid_input_preview(blood):
    with tempfile.TemporaryDirectory(prefix="fpt-picker-race-") as tmp:
        root = Path(tmp)
        env = dict(os.environ, HOME=tmp, XDG_CONFIG_HOME=tmp, XDG_CACHE_HOME=tmp)
        for name in ("z.rs", "zz.rs", "zzz.rs"):
            (root / name).write_text("fn main() {}\n")
        for i in range(4):
            (root / f"preview-{i}.rs").write_bytes(preview_body(i))
        session = PickerSession(blood, root, env)
        try:
            session.wait_frame(b"", 7, 7)
            session.send(b"zzz", b"zzz", 1, 7, [b"zzz.rs"])
            session.settle(b"zzz", 1, 7, [b"zzz.rs"])
            session.send(b"\x7f\x7f\x7f", b"", 7, 7)
            session.settle(b"", 7, 7)
            session.send(b"preview", b"preview", 4, 7, [b"preview-0.rs", b"PREVIEW-0"])
            session.send(b"\x1b[B\x1b[B\x1b[A\x1b[B\x1b[B", b"preview", 4, 7,
                         [b"preview-3.rs", b"PREVIEW-3"])
            frame = session.settle(b"preview", 4, 7, [b"preview-3.rs", b"PREVIEW-3"])
            if b"PREVIEW-0" in frame or b"PREVIEW-1" in frame or b"PREVIEW-2" in frame:
                raise AssertionError(frame[-500:])
            os.write(session.master, b"\r")
            if session.proc.wait(timeout=10) != 0:
                raise RuntimeError(session.proc.returncode)
            session.drain()
            at = session.buffer.rfind(b"\x1b[?1049l")
            tail = session.buffer[at:] if at >= 0 else session.buffer[-500:]
            if b"preview-3.rs" not in tail:
                raise AssertionError(tail)
        finally:
            session.close()
    print("PASS rapid typing, backspacing, and stale preview selection")


def make_large_tree(tmp, size):
    if size < 16:
        raise ValueError("size must be at least 16")
    root = Path(tmp, f"paths-{size}")
    root.mkdir()
    source = Path(tmp, "source.rs")
    source.write_bytes(b"fn main() {}\n")
    extras = ["z.rs", "zz.rs", "zzz.rs", "target.rs"] + [f"preview-{i}.rs" for i in range(4)]
    modules = size - len(extras)
    package = None
    for i in range(modules):
        if i % 500 == 0:
            package = root / "packages" / f"pkg{i // 500}"
            package.mkdir(parents=True)
            package = package / "src"
            package.mkdir()
        os.link(source, package / f"module{i}.rs")
    for name in extras[:4]:
        (root / name).write_text("fn main() {}\n")
    for i in range(4):
        (root / f"preview-{i}.rs").write_bytes(preview_body(i))
    return root


def percentile(values, fraction):
    return sorted(values)[math.ceil(fraction * len(values)) - 1]


def summarize(samples):
    return {name: {"median": statistics.median(values), "p95": percentile(values, 0.95), "samples": values}
            for name, values in samples.items()}


def bench_picker_size(blood, tmp, size, rounds):
    root = make_large_tree(tmp, size)
    env = dict(os.environ, HOME=tmp, XDG_CONFIG_HOME=tmp, XDG_CACHE_HOME=str(Path(tmp, "cache")))
    hits_broad = min(512, size - 8)
    samples = {name: [] for name in ("type_z1", "type_z2", "type_z3", "backspace_z2", "backspace_z1",
                                     "backspace_all", "broad_query")}
    session = PickerSession(blood, root, env)
    try:
        session.wait_frame(b"", min(512, size), size, timeout=60)
        def cycle(record):
            steps = [
                ("type_z1", b"z", b"z", 3, [b"z.rs"], False),
                ("type_z2", b"z", b"zz", 2, [b"zz.rs"], False),
                ("type_z3", b"z", b"zzz", 1, [b"zzz.rs"], False),
                ("backspace_z2", b"\x7f", b"zz", 2, [b"zz.rs"], False),
                ("backspace_z1", b"\x7f", b"z", 3, [b"z.rs"], False),
                ("backspace_all", b"\x7f", b"", min(512, size), [b"module0.rs"], False),
                ("broad_query", b"module", b"module", hits_broad, [b"module0.rs"], True),
            ]
            for name, payload, query, hits, tokens, clear_first in steps:
                if clear_first:
                    session.send(b"\x15", b"", min(512, size), size, timeout=60)
                elapsed, _ = session.send(payload, query, hits, size, tokens, timeout=60)
                if record:
                    samples[name].append(elapsed)
            session.send(b"\x15", b"", min(512, size), size, timeout=60)
        cycle(False)
        for _ in range(rounds):
            cycle(True)
        os.write(session.master, b"\x1b")
    finally:
        session.close()
    return summarize(samples)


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
    parser.add_argument("--sizes", nargs="*", type=int, default=[],
                        help="optional path counts for latency benchmarks, for example 100000 1000000")
    parser.add_argument("--rounds", type=int, default=5)
    args = parser.parse_args()
    if args.rounds < 1 or any(size < 16 for size in args.sizes):
        parser.error("rounds must be positive and sizes at least 16")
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
    check_rapid_input_preview(blood)
    if args.sizes:
        with tempfile.TemporaryDirectory(prefix="fpt-picker-bench-") as bench_tmp:
            report = {"settings": {"sizes": args.sizes, "rounds": args.rounds},
                      "milliseconds": {}}
            for size in args.sizes:
                metrics = bench_picker_size(blood, bench_tmp, size, args.rounds)
                for name, data in metrics.items():
                    report["milliseconds"][f"{size}/{name}"] = data
            print(json.dumps(report, indent=2))
    print(f"errors={errors} work=6")
    raise SystemExit(1 if errors else 0)


if __name__ == "__main__":
    main()
