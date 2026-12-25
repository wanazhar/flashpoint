#!/usr/bin/env python3
"""Verify stdio framing, errors and recovery on one long-lived MCP connection."""
import argparse
import json
from pathlib import Path
import subprocess
import tempfile


def request(key, method, **params):
    return {"jsonrpc": "2.0", "id": key, "method": method, "params": params}


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--blood", type=Path, required=True)
    binary = parser.parse_args().blood.resolve()
    with tempfile.TemporaryDirectory() as tmp:
        Path(tmp, "a.txt").write_bytes(b"before\r\nneedle\r\nafter\r\n")
        Path(tmp, "binary").write_bytes(b"needle\0")
        invalid = [{"limit": 0}, {"limit": -1}, {"limit": 1.5}, {"context": "2"},
                   {"cursor": "oops"}, {"cursor": "18446744073709551616"},
                   {"path": False}, {"mode": "bogus"}, {"pattern": []}]
        frames = [
            {"jsonrpc": "2.0", "method": "notifications/initialized"},
            {"jsonrpc": "2.0", "method": "tools/list"},
            [], request(True, "ping"), request(1, "unknown"),
            request(2, "tools/call", name="unknown"),
            request(3, "tools/call", name="grep"),
            *(request(i, "tools/call", name="grep", arguments={"pattern": "needle", **args})
              for i, args in enumerate(invalid, 4)),
            request("ok", "tools/call", name="grep", arguments={
                "mode": "regex", "pattern": "n.e+dl.", "context": 1}),
            request(0, "ping"),
        ]
        data = b"\n{bad\n" + b"\r\n".join(json.dumps(r).encode() for r in frames)
        output = subprocess.check_output([binary, "--mcp"], input=data, cwd=tmp, timeout=15)
        rows = [json.loads(line) for line in output.splitlines()]
        assert all(r["jsonrpc"] == "2.0" for r in rows)
        assert [r["id"] for r in rows] == [None] * 3 + list(range(1, 4 + len(invalid))) + ["ok", 0]
        assert [r["error"]["code"] for r in rows[:-2]] == (
            [-32700, -32600, -32600, -32601] + [-32602] * (2 + len(invalid)))
        assert rows[-2]["result"]["content"][0]["text"].splitlines() == [
            "a.txt:1: before", "a.txt:2: needle", "a.txt:3: after"]
        assert rows[-1]["result"] == {}
    print("PASS MCP notifications, errors, recovery, context, binary skipping and ping")


if __name__ == "__main__":
    main()
