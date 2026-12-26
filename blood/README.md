# Flashpoint in Blood

This directory is the primary `fpt` implementation: a pure Blood file finder and
content search tool with no external Blood packages and no C sources. The Rust
workspace at the repository root is retained as a behavioral and performance
reference.

## Build and test

```sh
blood check
blood test
blood lint
blood build --release --opt 3 --lto thin -o fpt
```

All implementation sources live in this directory. `package.blood` has empty
`deps`, empty `grants`, and empty `ffi` symbols. Release targets are Linux ARM64,
Linux x86-64 and macOS on Apple Silicon.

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

- Raw POSIX path bytes, including non-UTF-8 directory entries where the filesystem allows them, via
  Blood’s native directory cursor and raw candidate I/O.
- Nucleo-style query atoms: fuzzy, substring, prefix, suffix, exact, negation,
  escaped markers, and smart case.
- Nucleo-compatible smart normalization for 453 accented and compatibility
  scalars.
- Filters: hidden files, ignore files, depth, type, extension, globs,
  case-insensitive globs, and loop-safe symlink following.
- Exit `0` on matches, `1` on no matches, and `2` on usage or I/O errors.

### Content search

- Literal search and a [byte-oriented regex subset](COMPATIBILITY.md#regex-subset)
  with grouping, classes, greedy repeats, alternation, anchors, and UTF-8
  decoding for word and Unicode classes. Numbered and named groups support
  `$N` replacements, backreferences, and lookahead/lookbehind assertions.
- Context, counts, inversion, only-matching, vimgrep, NUL output, JSON output,
  binary handling, multiple `-e` patterns, and no-match exit status.
- Native persistence:
  - `--list` and default path search use a memory-mapped path index when fresh.
  - Up to 32 changed directories can refresh direct files together. Ignore rules,
    changes to directory topology or larger batches trigger a full walk.
    Creating a root `.git/info/exclude` also invalidates a previously fresh index.
    Grep stores file identities observed before scanning and skips result
    cache writes for incomplete reads.
  - Literal `--grep` uses a trigram Bloom content index, built by `--index` or
    lazily on first use. Grep rebuilds missing or stale records while scanning
    and atomically publishes the updated snapshot. Older FPTCTX03 files are
    discarded on next use because FPTCTX08 also checks the inode and ctime.
    For small edits, a checksummed `.delta` file holds up to 64 changed records
    and at most one quarter of the base index by count. Larger batches and
    membership changes rewrite the snapshot. Missing or invalid deltas fall
    back to the base records and normal per-file validation.
  - Warm repeat searches use validated filter and grep result caches keyed by
    file identity and invocation. Grep also checks the complete ordered file
    list against the fresh path index after other searches rebuild it. Each
    result-cache directory is limited to 64 MiB by default, with
    `FPT_CACHE_MAX_BYTES` overriding the cap.
- `--preset files|changed|all|git` applies built-in defaults.
- `$XDG_CONFIG_HOME/fpt/config` accepts `hidden`, `no_ignore`, `git_status`,
  `preset`, and `status` key/value defaults.
- `--status changed|modified|staged|untracked|deleted|clean` filters path
  results; changed files rank ahead of clean files.
- `--no-cache` and `FPT_NO_CACHE=1` bypass result caches. `--no-index` bypasses
  the path index and daemon for path search; `--hidden`, filters, and other
  non-default walk settings also bypass them.

### Daemon, picker, and git

- `--mcp` runs a stdio MCP server exposing `find_files` and `grep` with
  cursor pagination and grep context lines.
- The picker accepts `status:`, `*.ext`, and `/path/` query tokens and cycles
  git status filters with `Ctrl-G` while retaining other terms. Use `Ctrl-Space`
  to separate terms, Space to check a row and `Ctrl-U` to clear the query.
- `--init bash|zsh|fish` emits path selection, history search, and completion
  shell integration snippets.
- `--serve` serves ranked paths over a Unix socket from a validated snapshot
  index, refreshes stale directory stamps by polling, and falls back silently
  when no daemon is available.
- The interactive picker provides asynchronous ranking and preview workers,
  newest-query coalescing, stable multi-select IDs, help, raw-byte selection
  output, mouse input, and preview scrolling (`Ctrl-E` / `Ctrl-Y`).
- Git annotations compare `.git/index` with `HEAD` and worktree metadata for
  staged and worktree modifications, deletions, type changes, and untracked
  files. HEAD trees are read from loose objects and packfiles including deltas.
- No shelling out: Blood sources contain no `std.sys.command`, `run_bytes`, or
  `Process.run` calls.

## Correctness and ranking

- Differential harnesses live under `../bench/`: `grep_diff.py` against `rg`,
  `blood_race.py` against Rust, `compete.py` against `fzf` and `rg`,
  `all_tools.py` against installed tools, and `picker_pty.py` for PTY behavior.
- Query scoring is Blood-native and does not promise exact Nucleo order.
- Smart Latin normalization follows Nucleo's table; where Rust prefiltering
  rejects an accented match, Blood may accept it deliberately.

## Performance summary

Measured on Linux aarch64, 2 vCPU, under a loaded shared host. See
[`PERFORMANCE.md`](PERFORMANCE.md) for commands and full tables.

- Warm R1 filter race versus Rust: roughly **27x** geomean; versus
  `fzf --filter`: roughly **68x** geomean.
- Cold R1 filter race versus Rust: roughly **1.5x**.
- Path listing on `/usr/include` with a warm path index: **3.3 ms** versus
  `find` 10.4 ms, `rg --files` 13.3 ms, and `fd` 19.7 ms.
- Content search `main` on `/usr/include`: **1.41x faster than `rg`** with the
  index and **4.68x** with the validated warm cache.
- Without the content index, cold single-pass content search is near parity
  with `rg` (roughly 0.7x–0.9x depending on query and host load).

## Packaging and integrations

- `release.sh` builds and archives the current host binary with a SHA-256.
- `install.sh` installs `fpt`, the man page, and completions under `$PREFIX`.
- `integrations/` contains Vim, Emacs, VS Code, and shell snippets.
- `fpt.1` is the man page; `ci.sh` and `.github/workflows/ci.yml` run checks.

## Layout

| File | Responsibility |
|---|---|
| `main.blood` | CLI grammar, mode dispatch, output, exit status |
| `config.blood` / `init_script.blood` | configuration defaults, presets, shell snippets |
| `mcp.blood` | stdio MCP server and paginated search tools |
| `matcher.blood` / `unicode_normalize.blood` | query atoms, normalization, ranking |
| `flat_filter.blood` | arena-free parallel stdin filtering |
| `walker.blood` / `walk.blood` | traversal, filters, ignore rules, globs, raw dirents |
| `paths.blood` | raw byte arena and candidate IDs |
| `grep.blood` | File discovery, parallel search and result aggregation |
| `grep_options.blood` | Argument translation and option parsing |
| `grep_compile.blood` | Pattern parsing and compilation |
| `grep_match.blood` | Regex execution and literal matching |
| `grep_render.blood` | Line formatting and per-file output selection |
| `grep_literal.blood` | Literal fast paths for whole files, context and spans |
| `grep_json.blood` | JSON records and summary statistics |
| `grep_cache.blood` | validated repeated grep result cache |
| `filter_cache.blood` | filter cache plus eviction/pruning helpers |
| `content_index.blood` / `content_refresh.blood` | trigram Bloom index and atomic updates |
| `path_index.blood` / `path_refresh.blood` | mmap path index, freshness stamps and incremental refresh |
| `daemon.blood` | socket server/client and polling refresh |
| `git_status.blood` / `git_objects.blood` | native git status annotations and HEAD object reader |
| `picker.blood` / `grid_picker.blood` / `interactive.blood` | picker state, rendering, event loop |
| `terminal.blood` | raw mode, grid rendering, ANSI/key/mouse decoding |
| `preview.blood` / `preview_worker.blood` | bounded preview loading |
| `rank_worker.blood` | background ranking |
| `frecency.blood` | per-root frecency |
| `globs.blood` / `completions.blood` | glob validation and shell completions |
| `*_tests.blood` | unit, integration, robustness tests |

Regex execution uses iterative matching. Quantified patterns keep greedy
suffix results per byte. Very long individual lines and patterns that can
cross line boundaries can still require substantial memory. Overflowing
decimal repeat counts are treated as unsatisfiable.

Explicit `--changed`, `--status staged` and `--status deleted` searches
also discover missing tracked paths under the search root. A staged
deletion displays as `D` and matches all three. Plain searches and the
picker continue to offer existing paths.

The grouped regex compiler accepts up to 64 nested groups and 65,536
expanded syntax nodes. Expressions beyond these bounds return no matches.
Git object lookup stops beyond 64 pack delta links or 128 tree levels.
