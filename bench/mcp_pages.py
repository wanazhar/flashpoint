#!/usr/bin/env python3
"""Compare indexed MCP pages to uncached results before and after mutations."""
import argparse
import json
import os
from pathlib import Path
import subprocess
import tempfile


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--blood", type=Path, required=True)
    binary = parser.parse_args().blood.resolve()
    with tempfile.TemporaryDirectory() as tmp:
        env = dict(os.environ, HOME=tmp, XDG_CACHE_HOME=tmp, XDG_CONFIG_HOME=tmp)
        env.pop("FPT_NO_CACHE", None)
        root = Path(tmp, "repo")
        root.mkdir()
        for i in range(25):
            (root / f"n{i}.txt").write_text("absent\n" if i % 2 else "needle\n")
        subprocess.run([binary, "--index", root], env=env, check=True, timeout=15)

        def call(name, uncached=False, **args):
            req = {"jsonrpc": "2.0", "id": 1, "method": "tools/call",
                   "params": {"name": name, "arguments": {"path": str(root), **args}}}
            data = subprocess.check_output([binary, "--mcp"], input=json.dumps(req).encode(),
                                           env={**env, "FPT_NO_CACHE": "1"} if uncached else env,
                                           timeout=10)
            result = json.loads(data)["result"]
            return result["content"][0]["text"].splitlines(), result.get("nextCursor")

        def pages(name, **args):
            expected, last = call(name, uncached=True, limit=1000, **args)
            assert expected and last is None
            rows = []
            for offset in range(0, len(expected), 5):
                page, cursor = call(name, limit=5, cursor=str(offset), **args)
                rows.extend(page)
                assert cursor == (str(offset + 5) if offset + 5 < len(expected) else None)
            assert rows == expected
            return rows

        assert len(pages("find_files", query="nt")) == 25
        assert len(pages("find_files", query="")) == 25
        assert len(pages("grep", pattern="needle")) == 13
        (root / "n1.txt").write_text("needle\n")
        assert len(pages("grep", pattern="needle")) == 14
        (root / "new.txt").write_text("needle\n")
        assert len(pages("find_files", query="nt")) == 26
        assert len(pages("grep", pattern="needle")) == 15
        assert call("find_files", cursor=str(2**64 - 1)) == ([], None)
    print("PASS indexed MCP pages, file edits and new paths")


if __name__ == "__main__":
    main()
