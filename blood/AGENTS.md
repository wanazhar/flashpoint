# Working on fpt (Blood)

This directory is the primary implementation. `package.blood` has no external
package dependencies and no FFI symbols; keep it that way. Supported targets are
Linux ARM64, Linux x86-64 and macOS on Apple Silicon.

## Commands

Run from `blood/`:

```sh
blood check
blood test
blood lint
blood build --release --opt 3 --lto thin -o fpt
```

Then from the repository root:

```sh
python3 bench/grep_diff.py --blood blood/fpt
python3 bench/regex_diff.py --blood blood/fpt --seed 173 --cases 250
python3 bench/picker_pty.py --blood blood/fpt
python3 bench/cache_stress.py --blood blood/fpt --steps 50
python3 bench/daemon_stress.py --blood blood/fpt --rounds 20
python3 bench/mcp_smoke.py --blood blood/fpt
python3 bench/compete.py --blood blood/fpt --corpus bench/corpus/paths-1m.txt --grep-root /usr/include
```

For release measurements, see `PERFORMANCE.md` for the edit workload and
`bench/scale.py` for the optional 100K and 1M path fixtures.

## Source map

| File | Responsibility |
|---|---|
| `main.blood` | CLI grammar, mode dispatch, output, exit status |
| `matcher.blood` / `unicode_normalize.blood` | Query atoms, normalization, ranking |
| `flat_filter.blood` | Arena-free parallel stdin filtering |
| `walker.blood` / `walk.blood` | Traversal, filters, ignore rules, globs, raw dirents |
| `paths.blood` | Raw byte arena and candidate IDs |
| `grep.blood` | File discovery, parallel search and result aggregation |
| `grep_options.blood` | Argument translation and option parsing |
| `grep_compile.blood` | Pattern parsing and compilation |
| `grep_match.blood` | Regex execution and literal matching |
| `grep_render.blood` | Line formatting and per-file output selection |
| `grep_literal.blood` | Literal fast paths for whole files, context and spans |
| `grep_json.blood` | JSON records and summary statistics |
| `filter_cache.blood` / `grep_cache.blood` | Warm result caches and eviction |
| `path_index.blood` / `path_refresh.blood` | Persistent mmap path index and shallow refresh |
| `content_index.blood` / `content_refresh.blood` / `content_delta.blood` | Trigram Bloom index and incremental publication |
| `daemon.blood` | Unix socket server/client and refresh polling |
| `git_status.blood` / `git_objects.blood` | Native git status annotations and HEAD object reader |
| `config.blood` / `init_script.blood` | Config defaults, presets, and shell integration |
| `mcp.blood` | Stdio MCP server |
| `picker.blood`, `grid_picker.blood`, `interactive.blood`, `terminal.blood` | Interactive picker |
| `preview.blood`, `preview_worker.blood`, `rank_worker.blood`, `picker_rank.blood` | Async previews/ranking |
| `frecency.blood`, `completions.blood`, `globs.blood` | Supporting features |
| `*_tests.blood` | Tests |

## Invariants

- No external Blood packages, C sources, FFI symbols, or runtime subprocesses.
- Keep raw path bytes lossless in traversal, caches, and output.
- Caches must validate freshness before serving; `--no-cache` and
  `FPT_NO_CACHE=1` must bypass result caches.
- Fast literal paths must preserve matching sets and exit codes; update
  differential tests whenever semantics change.
- Deterministic output ordering where practical; parallel buckets restore
  original file order before rendering.
- Keep `blood check`, `blood test`, `grep_diff.py`, and `picker_pty.py` green.
- Keep platform-specific behavior covered on Linux and macOS.
