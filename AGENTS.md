# AGENTS.md — working on fpt

This is the contributor and coding-agent guide for **fpt**, an indexed fuzzy file
finder and content search tool. Read it before changing behavior. `README.md`
has the user-facing story; this file records the invariants that are easy to
break.

## Stack and layout

- Rust workspace, edition 2024, MSRV 1.89, Unix-only (Unix sockets, `std::os::unix`).
- `crates/fpt-core` — engine: walk, path/index, matcher, content index, grep,
  paths, daemon client/freshness, frecency, git status, session.
- `crates/fpt-cli` — the `fpt` binary: lexopt parsing, output formatting, TUI,
  daemon server, shell completions.
- `bench/` — corpus builders, comparison harness, tracked results.
- `fpt.1`, `install.sh`, `build-static.sh`, `contrib/fptd.service` — packaging.

Key modules:

| Path | Responsibility |
|---|---|
| `fpt-core/src/paths.rs` | `PathSource`, arena (`Paths`), owned walk/index sources |
| `fpt-core/src/walk.rs` | `ignore`-based traversal + filters (`WalkConfig`) |
| `fpt-core/src/index.rs` | mmap v2 path index, atomic build, cache paths |
| `fpt-core/src/content.rs` | trigram content index and fuzzy grep |
| `fpt-core/src/matcher.rs` | nucleo ranking, byte-mask prefilter, parallel scan |
| `fpt-core/src/search.rs` | ripgrep-compatible compilation, pruning, formatting data |
| `fpt-core/src/daemon.rs` | daemon socket protocol, freshness probes |
| `fpt-core/src/frecency.rs` | per-root access history and score boost |
| `fpt-cli/src/main.rs` | CLI grammar and mode dispatch |
| `fpt-cli/src/output.rs` | all grep output formats, including ANSI colour |
| `fpt-cli/src/daemon.rs` | `--serve`: watcher, rebuilds, request handling |
| `fpt-cli/src/tui.rs` | ratatui interactive picker |

## Commands

Run from the repository root:

```bash
cargo build
cargo test
cargo fmt --check
cargo clippy --all-targets -- -D warnings
RUSTDOCFLAGS='-D warnings' cargo doc --no-deps --workspace
```

The workspace is kept warning-free. Fix the cause of a lint; do not add
`#[allow(...)]` to silence it. Formatting is enforced.

Functional debugging uses the debug binary at `target/debug/fpt`. Release builds
use fat LTO and are expensive; build release only when benchmarking or packaging.

## Non-negotiable invariants

### Grep output must match ripgrep

`fpt --grep` is a ripgrep-compatible surface, not merely "similar". When changing
search behavior, compare against `rg` with the same flags and file set:

- `-w` is exactly `\b(?:pat)\b`; `-x` is `^(?:pat)$`; both are zero-width.
- `-r` rewrites only the matching line and expands `$0`, `$1`, `${name}`, `$$`.
- `-m` limits matching *lines*, not individual matches; `-c` takes precedence
  over `-l`/`-L`.
- Context windows never duplicate lines; `--` separates non-contiguous groups.
- `-v` and `--files-without-match` must not use content-index pruning: their
  candidate set is the complement, not the matches.
- Output modes (`-l`, `-c`, `--json`, default, heading) all render from the same
  `FileResult`/`OutputLine` set. Do not add a second formatting path that can
  disagree about what matched.
- Output order must be deterministic and independent of rayon scheduling.

Always verify with both ANSI stripped and `--color never` when testing colour.
For `--color auto`, use a PTY (`script -qec '...' /dev/null`) and confirm piped
output has no escape bytes.

### Colour lives in two places

- `Searcher` resolves `ColorChoice` once at construction (`auto` checks stdout
  once, not per file) and records match spans in `OutputLine::highlights` only
  when colour/summary mode needs them.
- `fpt-cli/src/output.rs` only applies those spans. If you add an output shape,
  either paint `highlights` or deliberately leave them unused.
- `--json`, summary modes, and `-v` do not need per-line spans.
- `--pretty` means `--color always --heading`; value-taking compatibility flags
  must consume their argument so it is not parsed as a pattern.

### Path index

- Format v2, memory-mapped, written atomically via a unique temp file plus
  `rename(2)`. Writers hold `index.lock`; readers never lock.
- `Index::open` validates section bounds/overlap/alignment, not every span.
  Spans are bounds-checked in `Index::get`; a corrupt span reads as an empty
  path rather than panicking. **Do not add an eager O(path-count) span pass to
  `open`** — on a 1M-path index it turns sub-millisecond opening into a
  measurable per-query cost.
- `Paths` and `Index` tie-break differently: `index_tie_break()` is true for
  path-sorted indexes and input-order lists (`Paths::from_lines`, e.g. stdin or
  daemon responses), false for walk arenas, which then compare path bytes.
- The index and daemon only know the default walk configuration. Any filter that
  changes the candidate set (`--hidden`, `-e`, `-g`, `-d`, `-t`, `-E`, ...) must
  bypass both and use a fresh walk.
- Freshness uses whole-second mtimes (`built_at` and stored `root_mtime`) plus
  immediate children. Never compare a sub-second mtime against the truncated
  watermark; that marks a freshly built index stale. Deep edits are expected to
  be caught by the daemon watcher, not by the CLI probe.

### Content index

- 24-bit trigram key space; `MAX_DF` drops postings above 65,536 files.
- The offsets table stores the **start** of each key's run plus a final end
  entry. Storing run ends silently shifts every lookup to the next key.
- Frequent keys get no posting list and their cursors must stay monotonic.
- Case-insensitive regexes are pruned using a case-neutral literal copy (regex
  syntax lowers `(?i)` literals into classes, which expose no literal run).
- Patterns with no safe literal prune nothing and must scan everything. Pure
  negation/syntax queries must not produce an empty candidate list.

### Daemon

- Wire format is `FPT1` + little-endian u32 length + body. Commands: `PING`,
  `INFO`, `QUERY`, `SHUTDOWN`; `QUERY` carries the limit as its final line.
- Rank and serialize under the same index snapshot. A rebuild may swap a
  shorter index between ranking and writing; reading a second locked guard can
  index past its end.
- The daemon does not track frecency. The client re-ranks a daemon response
  locally when history exists, keeping daemon order as the tie-break.
- `fpt --serve` watches the tree and rebuilds on change/inotify overflow.

### CLI and durability

- `fpt ... | head` is normal termination. All stdout paths must tolerate
  `BrokenPipe`; `main` maps it to success. Prefer `write_stdout` or explicit
  `map_err` over `println!` in code that may write after a pipe closes.
- `fpt --grep` currently requires a directory root (ripgrep also accepts files).
- Preserve `rg --files` parity for `--list`: no root prints relative paths;
  an explicit root keeps the prefix.
- The TUI writes to `/dev/tty`, restores the terminal before printing results,
  and has a panic hook. Redirected stdout must contain no escape bytes.

### Frecency

Stored per root in the cache directory (`<root>/.ff/frecency.bin` with
`--index-local`, otherwise `$XDG_CACHE_HOME/fpt/<hash>/frecency.bin`). The TUI
records selections; path search applies boosts whether the answer came from a
walk, an index, or the daemon.

## Adding a flag or mode

1. Parse it in `main.rs` with lexopt; extend `HELP` and `completions.rs`.
2. If it affects traversal, add it to `WalkConfig` and make sure
   `is_default()` turns false (forcing a walk when an index exists).
3. If it affects grep, add a field to `GrepOptions`, implement it in
   `Searcher`/`search_file`, and make sure every output mode is consistent.
4. Add a focused unit test near the implementation; use `tempfile` for files.
5. Verify against `rg` for search changes and against the previous binary for
   ranking changes.

## Tests and fixtures

- Unit tests live in `#[cfg(test)] mod tests` in each module; CLI tests live in
  `main.rs`, `output.rs`, and `daemon.rs`.
- Core fixture tree: `crates/fpt-core/tests/fixtures/tree` (with `.ignore`).
- Tests must not require network access, a real daemon, or a TTY.
- Do not weaken assertions, skip tests, or swallow errors to make a check pass.
- `cargo test` currently runs 94 core + 19 CLI tests; all should pass.

## Benchmarks and disk

- `bench/corpus/` is gitignored and **multi-GB** (~5.5 GB: ~4.1 GB 1M-file tree,
  ~1.3 GB Linux clone, 42 MB path list). Do not delete it without asking; it is
  regenerable with `bench/corpus.sh` but costs a network clone and several
  minutes.
- `bench/compare.sh` expects `./target/release/fpt` and writes to
  `bench/results/`, which is tracked. Do not delete historical results.
- `target/` is typically ~2 GB. Removing `target/debug/incremental` is a safe
  way to reclaim ~0.7 GB without deleting compiled dependencies.
- `cargo clean` frees the whole build cache; only run it when the user asks or
  disk pressure requires it.

## Known limitations (do not silently regress)

- Deep index staleness is detected only by the daemon watcher; the CLI checks
  the root and its immediate children.
- Some obscure ripgrep flags are accepted as no-ops (`--crlf`,
  `--one-file-system`, `--sort`, custom colour/separator/hyperlink flags).
- `--list` is not colourised by `--color`; `--grep` does not accept a single
  file as the root.
- A corrupt index span degrades to an empty path; it is not rejected at open.
