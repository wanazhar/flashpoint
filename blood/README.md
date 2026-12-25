# Flashpoint in Blood

This directory is the primary `fpt` implementation: a pure Blood fuzzy file
finder and content search tool with no external Blood packages and no C sources.
The Rust workspace at the repository root is retained as a reference.

## Build and test

```sh
blood check
blood test
blood lint
blood build --release --opt 3 --lto thin -o fpt
```

All source modules live in this directory. `package.blood` has empty `deps`,
empty `grants`, and empty `ffi` symbols.

## Modes

```text
fpt                        interactive picker on a TTY
fpt PATTERN                ranked path search
fpt --filter PATTERN       filter stdin candidates, or search cwd on a TTY
fpt --grep [OPTS] PATTERN  native content search
fpt --fuzzy-grep PATTERN   time-budgeted fuzzy content search
fpt --list [ROOT]          list searchable files
fpt --stdin --filter PAT   force stdin filter mode
fpt --index [ROOT]         build path and content indexes
fpt --info [ROOT]          show index and cache statistics
fpt --forget [ROOT]        remove indexes and caches for ROOT
fpt --serve [ROOT]         run the Unix-socket path daemon
fpt --completions SHELL    emit bash, zsh, fish, or PowerShell completions
```

## Features

### Path search

- Raw POSIX path bytes, including non-UTF-8 directory entries via direct
  `getdents64` traversal and raw candidate I/O.
- Nucleo-style query atoms: fuzzy, substring, prefix, suffix, exact, negation,
  escaped markers, and smart case.
- Nucleo-compatible smart normalization for 453 accented and compatibility
  scalars.
- Filters: hidden files, ignore files, depth, type, extension, globs, case
  insensitive globs, and loop-safe symlink following.
- Exit `0` on matches, `1` on no matches, `2` on usage or I/O errors.

### Content search

- Literal and regex search with classes, quantifiers, alternation, anchors,
  word boundaries, `\p{L}` / `\p{N}` properties, and `$0`/`$1` replacement
  handling.
- Context, counts, inversion, only-matching, vimgrep, NUL output, JSON output,
  binary handling, multiple `-e` patterns, and panic-free no-match exit.
- Native persistence:
  - `--list` and default search use a memory-mapped path index when fresh.
  - Literal `--grep` uses a trigram Bloom content index, built by `--index` or
    lazily on first use.
  - Warm repeat searches use validated filter and grep result caches keyed by
    file identity and invocation.
- `--no-cache` / `FPT_NO_CACHE=1` bypass result caches; `--no-index` bypasses the
  path index.

### Daemon, picker, and git

- `--serve` maintains a validated snapshot index and polls for staleness while
  serving ranked queries over a Unix socket; clients fall back silently.
- Interactive picker includes async ranking and preview workers, newest-query
  coalescing, stable multi-select IDs, help, raw-byte selection output, and
  preview scrolling (`Ctrl-E` / `Ctrl-Y`).
- Git annotations are parsed natively from `.git/index` plus worktree metadata
  (`M`, `D`, `T`, `?`); parser also recognizes `S`, `MS`, `R`, `C`, `I`, `U`.
  Staged-vs-`HEAD` object/pack decoding is not yet implemented.
- No shelling out: the Blood sources contain no `std.sys.command`, `run_bytes`,
  or `Process.run` calls.

## Correctness and ranking

- Differential harnesses live under `../bench/`: `grep_diff.py` against `rg`,
  `blood_race.py` against Rust, `compete.py` against `fzf`/`rg`, `all_tools.py`
  against installed tools, and `picker_pty.py` for PTY behavior.
- Query scoring is Blood-native and does not promise exact Nucleo order.
- Smart Latin normalization follows Nucleo's table; where Rust prefiltering
  rejects an accented match, Blood may accept it deliberately.

## Performance summary

Measured on Linux aarch64, 2 vCPU, under a loaded shared host. See
[`PERFORMANCE.md`](PERFORMANCE.md) for commands and full tables.

- Warm R1 filter race vs Rust: **~27x geomean**; vs `fzf --filter`: **~68x
  geomean**.
- Cold R1 filter race vs Rust: **~1.5x**.
- Path listing on `/usr/include` (warm path index): **3.3 ms** vs `find`
  10.4 ms, `rg --files` 13.3 ms, `fd` 19.7 ms.
- Content search `main` on `/usr/include`: **1.41x faster than `rg`** with
  index, **~4.7x** with validated warm cache.

## Packaging and integrations

- `release.sh` builds and archives the current host binary with a SHA-256.
- `install.sh` installs `fpt`, man page, and completions.
- `integrations/` contains Vim, Emacs, VS Code, and shell snippets.
- `fpt.1` is the man page; `ci.sh` and `.github/workflows/ci.yml` run checks.

## Layout

| File | Responsibility |
|---|---|
| `main.blood` | CLI grammar, dispatch, output, exit behavior |
| `matcher.blood` | query atoms, normalization, ranking |
| `flat_filter.blood` | arena-free parallel stdin filtering |
| `walker.blood` / `walk.blood` | traversal, filters, ignore rules, globs, raw dirents |
| `paths.blood` | raw byte arena and stable IDs |
| `grep.blood` | content search, regex engine, output modes |
| `grep_cache.blood` | validated repeated grep result cache |
| `filter_cache.blood` | filter cache plus eviction/pruning helpers |
| `content_index.blood` | trigram Bloom index |
| `path_index.blood` | mmap path index and freshness stamps |
| `daemon.blood` | socket server/client and polling refresh |
| `git_status.blood` | native git index/worktree annotations |
| `picker.blood` / `grid_picker.blood` / `interactive.blood` | picker state, rendering, event loop |
| `terminal.blood` | raw mode, grid rendering, ANSI/key/mouse decoding |
| `preview.blood` / `preview_worker.blood` | bounded preview loading |
| `rank_worker.blood` | background ranking |
| `frecency.blood` | per-root frecency |
| `globs.blood` / `completions.blood` | glob validation and shell completions |
| `*_tests.blood` | unit, integration, robustness tests |
