#!/usr/bin/env python3
"""Exercise the live daemon over its socket without CLI fallback."""

import argparse
import concurrent.futures
import os
import sys
import socket
import subprocess
import tempfile
import threading
import time
from pathlib import Path


def exact(conn, n):
    data = bytearray()
    while len(data) < n:
        part = conn.recv(n - len(data))
        if not part:
            raise EOFError(f"received {len(data)} of {n} bytes")
        data += part
    return bytes(data)


def query(sock, pattern, delay=0):
    with socket.socket(socket.AF_UNIX) as conn:
        conn.settimeout(10)
        conn.connect(str(sock))
        frame = len(pattern).to_bytes(8, "little") + pattern
        conn.sendall(frame[:3])
        if delay:
            time.sleep(delay)
        conn.sendall(frame[3:])
        size = int.from_bytes(exact(conn, 8), "little")
        if size > 1024 * 1024:
            raise AssertionError(f"unexpected response size {size}")
        payload = exact(conn, size)
        if payload and not payload.endswith(b"\0"):
            raise AssertionError("missing final NUL")
        return sorted(payload.split(b"\0")[:-1])


def run(binary, base, rounds):
    root = base / "repo"
    root.mkdir()
    cache = base / "cache"
    env = {k: v for k, v in os.environ.items() if not k.startswith("FPT_")}
    env.update(XDG_CACHE_HOME=str(cache), HOME=str(base))
    names = [f"item-{i}.rs".encode() for i in range(150)] + ["item-中.rs".encode() if sys.platform == "darwin" else b"item-\xff.rs"]
    for name in names:
        (root / os.fsdecode(name)).touch()
    with subprocess.Popen([binary, "--serve", "."], cwd=root, env=env,
                          stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL) as server:
        try:
            deadline = time.monotonic() + 10
            while time.monotonic() < deadline:
                if server.poll() is not None:
                    raise RuntimeError(f"daemon exited {server.returncode}")
                sock = next(cache.glob("fpt/daemon-v1/*.sock"), None)
                if sock:
                    try:
                        if query(sock, b"item") == sorted(names):
                            break
                    except (FileNotFoundError, ConnectionRefusedError):
                        pass
                time.sleep(.01)
            else:
                raise TimeoutError("daemon did not answer")

            # Ensure the server waits for a partial header even when no more
            # bytes are immediately readable after accept.
            assert query(sock, b"item", delay=0.1) == sorted(names)
            # A client that never completes its header must not stall others.
            with socket.socket(socket.AF_UNIX) as stalled:
                stalled.settimeout(5)
                stalled.connect(str(sock))
                stalled.sendall(b"\x04\x00")
                started = time.monotonic()
                assert query(sock, b"item") == sorted(names)
                if time.monotonic() - started > 5:
                    raise AssertionError("stalled client blocked the accept loop")
            # A slow trickle must hit the total connection deadline, not reset forever.
            with socket.socket(socket.AF_UNIX) as slow:
                slow.settimeout(5)
                slow.connect(str(sock))
                def trickle():
                    try:
                        for b in (1000).to_bytes(8, "little") + b"x" * 40:
                            slow.sendall(bytes([b]))
                            time.sleep(0.3)
                    except OSError:
                        pass
                sender = threading.Thread(target=trickle)
                sender.start()
                started = time.monotonic()
                assert query(sock, b"item") == sorted(names)
                if time.monotonic() - started > 4:
                    raise AssertionError("slow client exceeded the connection deadline")
                try:
                    slow.shutdown(socket.SHUT_RDWR)
                except OSError:
                    pass
                sender.join(timeout=5)
                if sender.is_alive():
                    raise AssertionError("slow client thread did not stop")
            with concurrent.futures.ThreadPoolExecutor(8) as pool:
                for i in range(rounds):
                    added = root / "item-extra.rs"
                    if i % 2:
                        added.unlink()
                    else:
                        added.touch()
                    (root / ".ignore").write_text("item-0.rs\n" if i % 3 else "")
                    expected = names + ([] if i % 2 else [b"item-extra.rs"])
                    if i % 3:
                        expected.remove(b"item-0.rs")
                    # End a partial request, then check that the listener recovers.
                    with socket.socket(socket.AF_UNIX) as conn:
                        conn.settimeout(5)
                        conn.connect(str(sock))
                        conn.sendall(b"\x04\x00")
                    requests = [b"item", b"never", b".rs$", b""] * 4
                    futures = [pool.submit(query, sock, pattern) for pattern in requests]
                    for pattern, result in zip(requests, futures):
                        wanted = [] if pattern == b"never" else sorted(expected)
                        if result.result(timeout=15) != wanted:
                            raise AssertionError((i, pattern))
        finally:
            server.terminate()
            try:
                server.wait(timeout=5)
            except subprocess.TimeoutExpired:
                server.kill()
                server.wait()


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--blood", required=True, type=Path)
    parser.add_argument("--rounds", type=int, default=20)
    args = parser.parse_args()
    if args.rounds <= 0:
        parser.error("rounds must be positive")
    with tempfile.TemporaryDirectory(prefix="fpt-d-", dir="/tmp") as tmp:
        run(args.blood.resolve(), Path(tmp), args.rounds)
    print(f"PASS {args.rounds * 16} daemon replies")
