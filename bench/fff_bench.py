#!/usr/bin/env python3
"""Head-to-head harness for fff (dmtrKovalenko's file search SDK).

Modes:
  lib  in-process Python bindings: scan time + warm query latencies (their best case)
  mcp  spawn fff-mcp (stdio JSON-RPC): cold start, first result, warm queries

Usage:
  fff_bench.py lib <root> [query ...]
  fff_bench.py mcp <root> [query ...]
"""

import json
import os
import subprocess
import sys
import time

FFF_MCP = os.path.join(os.path.dirname(__file__), "tools", "fff-mcp")


def lib_mode(root: str, queries: list[str]) -> None:
    from fff import FileFinder

    started = time.perf_counter()
    finder = FileFinder(root, watch=False)
    finder.wait_for_scan_blocking(timeout_ms=900_000)
    scan = time.perf_counter() - started
    print(f"fff-lib scan+build: {scan:.3f}s")

    for query in queries:
        times = []
        hits = None
        for _ in range(12):
            mark = time.perf_counter()
            result = finder.search(query)
            times.append(time.perf_counter() - mark)
            hits = len(result.items)
        times.sort()
        print(
            f"fff-lib query {query!r}: median {times[len(times)//2]*1000:.1f}ms "
            f"min {times[0]*1000:.1f}ms (n={len(times)}, {hits} items returned)"
        )
    if hasattr(finder, "destroy"):
        finder.destroy()


class Mcp:
    def __init__(self, root: str) -> None:
        self.proc = subprocess.Popen(
            [FFF_MCP],
            cwd=root,
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.DEVNULL,
            text=True,
            bufsize=1,
        )
        self.next_id = 1

    def rpc(self, method: str, params=None, notify: bool = False):
        message = {"jsonrpc": "2.0", "method": method}
        if params is not None:
            message["params"] = params
        if notify:
            self.proc.stdin.write(json.dumps(message) + "\n")
            self.proc.stdin.flush()
            return None
        request_id = self.next_id
        self.next_id += 1
        message["id"] = request_id
        self.proc.stdin.write(json.dumps(message) + "\n")
        self.proc.stdin.flush()
        while True:
            line = self.proc.stdout.readline()
            if not line:
                raise RuntimeError("fff-mcp closed the stream")
            response = json.loads(line)
            if response.get("id") == request_id:
                return response


def mcp_mode(root: str, queries: list[str]) -> None:
    started = time.perf_counter()
    mcp = Mcp(root)
    init = mcp.rpc(
        "initialize",
        {
            "protocolVersion": "2024-11-05",
            "capabilities": {},
            "clientInfo": {"name": "fpt-bench", "version": "0.1"},
        },
    )
    print(f"fff-mcp initialize: {time.perf_counter() - started:.3f}s ({init['result'].get('serverInfo')})")
    mcp.rpc("notifications/initialized", {}, notify=True)

    tools = mcp.rpc("tools/list")
    names = [tool["name"] for tool in tools["result"]["tools"]]
    print(f"fff-mcp tools: {names}")
    finder_tool = next(
        (tool for tool in tools["result"]["tools"] if tool["name"] in ("find_files", "fffind")),
        None,
    )
    if finder_tool is not None:
        print(f"schema: {json.dumps(finder_tool['inputSchema'])[:600]}")

    for index, query in enumerate(queries):
        mark = time.perf_counter()
        reply = mcp.rpc(
            "tools/call",
            {"name": finder_tool["name"], "arguments": {"query": query}},
        )
        elapsed = time.perf_counter() - mark
        tag = "cold first call" if index == 0 else "warm call"
        content = reply.get("result", {}).get("content", [])
        text = content[0].get("text", "") if content else json.dumps(reply)[:200]
        print(f"fff-mcp {tag} {query!r}: {elapsed*1000:.1f}ms -> {text[:120]!r}")

    mcp.proc.terminate()


def main() -> None:
    mode, root, *queries = sys.argv[1:]
    if not queries:
        queries = ["ini", "src/main", "kernel"]
    if mode == "lib":
        lib_mode(root, queries)
    elif mode == "mcp":
        mcp_mode(root, queries)
    else:
        raise SystemExit("mode must be lib or mcp")


if __name__ == "__main__":
    main()
