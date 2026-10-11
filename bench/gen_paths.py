#!/usr/bin/env python3
"""Generate a deterministic synthetic path corpus for path-filter benchmarks.

Writes one relative path per line to stdout. Default 1,000,000 lines.
The corpus is seeded, so repeated runs produce identical output.
"""

import random
import sys

TOP = [
    "src", "lib", "tests", "test", "docs", "examples", "scripts", "config",
    "build", "vendor", "third_party", "node_modules", "target", "include",
    "crates", "packages", "apps", "tools", "kernel", "drivers",
]
WORDS = [
    "kernel", "driver", "device", "engine", "index", "search", "query",
    "server", "client", "handler", "parser", "lexer", "render", "buffer",
    "socket", "stream", "config", "settings", "model", "schema", "migrate",
    "router", "middleware", "session", "cache", "worker", "queue", "task",
    "scheduler", "thread", "memory", "alloc", "arena", "hash", "crypto",
    "encode", "decode", "compress", "archive", "image", "audio", "video",
    "matcher", "walker", "scanner", "reader", "writer", "filter", "sort",
    "merge", "split", "trace", "metric", "log", "error", "panic", "signal",
    "time", "date", "format", "unicode", "text", "path", "file", "dir",
    "user", "auth", "token", "permission", "role", "policy", "event",
    "message", "channel", "frame", "packet", "protocol", "wire", "codec",
]
EXTS = [
    "rs", "c", "h", "cc", "py", "ts", "tsx", "js", "md", "json", "toml",
    "yml", "yaml", "go", "java", "rb", "lua", "sh", "sql", "proto", "lock",
    "txt", "cfg", "ini", "cmake", "mk", "asm", "S",
]


def main() -> None:
    n = int(sys.argv[1]) if len(sys.argv) > 1 else 1_000_000
    rng = random.Random(0xF1F1)
    out = sys.stdout
    chunk: list[str] = []
    for i in range(n):
        depth = rng.choices([1, 2, 3, 4, 5, 6], weights=[8, 22, 28, 22, 14, 6])[0]
        parts = [rng.choice(TOP)]
        for _ in range(depth - 1):
            parts.append(rng.choice(WORDS))
        stem = f"{rng.choice(WORDS)}_{rng.choice(WORDS)}"
        if rng.random() < 0.35:
            stem += f"_{i}"
        parts.append(f"{stem}.{rng.choice(EXTS)}")
        chunk.append("/".join(parts))
        if len(chunk) == 8192:
            out.write("\n".join(chunk) + "\n")
            chunk.clear()
    if chunk:
        out.write("\n".join(chunk) + "\n")


if __name__ == "__main__":
    main()
