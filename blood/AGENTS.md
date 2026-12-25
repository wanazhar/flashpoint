# Working on fpt (Blood)

This directory is the primary implementation. `package.blood` has no external
package dependencies and no FFI symbols; keep it that way.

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
python3 bench/picker_pty.py --blood blood/fpt
python3 bench/compete.py --blood blood/fpt --corpus bench/corpus/paths-1m.txt --grep-root /usr/include
```

## Source map

| File | Responsibility |
|---|---|
| `main.blood` | CLI grammar, mode dispatch, output, exit status |
| `matcher.blood` / `unicode_normalize.blood` | query atoms, normalization, ranking |
| `flat_filter.blood` | arena-free parallel stdin filter |
| `walker.blood` / `walk.blood` | traversal, filters, ignore rules, globs, raw dirents |
| `paths.blood` | raw byte arena and candidate IDs |
| `grep.blood` | content search, regex engine, output modes |
| `filter_cache.blood` / `grep_cache.blood` | warm result caches and eviction |
| `path_index.blood` / `content_index.blood` | persistent mmap path index and Trigram Bloom index |
| `daemon.blood` | Unix socket server/client and refresh polling |
| `git_status.blood` | native git index/worktree annotations |
| `picker.blood`, `grid_picker.blood`, `interactive.blood`, `terminal.blood` | interactive picker |
| `preview.blood`, `preview_worker.blood`, `rank_worker.blood` | async previews/ranking |
| `frecency.blood`, `completions.blood`, `globs.blood` | supporting features |
| `*_tests.blood` | tests |

## Invariants

- No external Blood packages, C sources, FFI symbols, or runtime subprocesses.
- Keep raw path bytes lossless in traversal, caches, and output.
- Caches must validate freshness before serving; `--no-cache` /
  `FPT_NO_CACHE=1` must bypass result caches.
- Fast literal paths must preserve matching sets and exit codes; update
  differential tests whenever semantics change.
- Deterministic output ordering where practical; parallel buckets restore
  original file order before rendering.
- Keep `blood check`, `blood test`, `grep_diff.py`, and `picker_pty.py` green.
- Linux aarch64 is the only supported target for now.
