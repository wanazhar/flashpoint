# Flashpoint rewritten in Blood

This package is an independent Blood rewrite of Flashpoint's path-search front end. It is not a line-by-line port. The Rust workspace remains intact as the behavioral and performance reference.

## Build and test

```sh
blood build --release --opt 3 --lto thin -o fpt
blood test
blood check
blood lint
```

The package has no external Blood dependencies. Matcher, traversal, glob filtering, content search, content indexing, terminal rendering, and the interactive loop are implemented locally in pure Blood under this directory.

## Implemented

```text
fpt                        interactive picker on a TTY
fpt PATTERN
fpt --filter PATTERN
fpt --grep [OPTIONS] PATTERN [ROOT]
fpt --fuzzy-grep PATTERN [ROOT]
fpt --list [ROOT]
fpt --files [ROOT]
fpt --stdin --filter PATTERN
```

Content search is implemented natively in `grep.blood` with a local byte regex engine. It supports literal and regex search, word/ignore-case matching, context, counts, inversion, replacement, only-matching, vimgrep, NUL and JSON output, binary handling, and hidden/ignore traversal. Traversal and rendering are deterministic, so the differential harness compares unordered records against parallel `rg`.

Also implemented:

- Raw POSIX path bytes, including invalid UTF-8 and NUL bytes in stdin candidates.
- Nucleo-compatible smart normalization for 453 accented and compatibility scalars; non-ASCII input uses the normalization-aware general matcher.
- Nucleo-style query atoms: fuzzy, substring, prefix, suffix, exact, negation, and escaped markers.
- Empty-query passthrough and source-dependent tie-breaking.
- `-H`/`--hidden`, `-I`/`--no-ignore`, `-d`/`--max-depth`, `-t`/`--type` (`file`, `dir`, `symlink`, `executable`, `empty`), `-L`/`--follow` (loop-safe symlink following), `-e`/`--extension`, `-E`/`--exclude`, `-g`/`--glob`, `--iglob`/`--glob-case-insensitive`, `--and-glob`, and `--no-glob`.
- Time-budgeted fuzzy content search (`--fuzzy-grep`) with multi-term, syntax-aware, normalization-aware scoring, raw `path:line:text` output, binary skipping, and index-backed file candidates.
- Resident Unix-socket daemon (`--serve`) serving ranked paths from a validated snapshot index, with nonblocking listener polling that refreshes stale directory stamps and automatic client fallback.
- Persistent memory-mapped path index with `--index`/`--refresh`, `--forget`, `--info`, `--no-index`, and `--index-local` (`FPT_INDEX_LOCAL`); automatically used by default-config search and the interactive picker when fresh.
- Native trigram Bloom content index built by `--index` or lazily on the first literal `--grep`, used to prune literal searches, and managed by `--info`/`--forget` along with the filter and grep result caches.
- Validated repeated `--grep` result cache keyed by invocation and guarded by path-index freshness plus per-file length, mtime, and inode checks; `--no-cache` and `FPT_NO_CACHE=1` bypass it.
- `-0`/`--null`, `--json-lines`, `--no-cache`, `--help`, and `--version`.
- Native Git status annotations parsed from `.git/index` and worktree metadata without invoking `git` (`M`, `S`, `MS`, `D`, `R`, `C`, `?`, `I`, `U`, `T`).
- Interactive query editing, navigation, ranked results, stable multi-select IDs, help, asynchronous bounded file previews, background ranking, and raw-byte accept/cancel output.
- Background ranking with newest-query coalescing, stale-result rejection, UI wakeups, and close-then-cancel worker shutdown.
- Exit `0` on matches, `1` on no search matches, and `2` on usage or I/O errors. Broken output pipes exit successfully.

`--filter` emits raw LF- or NUL-delimited records. `--json-lines` applies to list and ordinary path-search output.

## Correctness and ranking

Differential checks use release Rust at `target/release/fpt`. The permanent R1 harness is `bench/blood_race.py` in the repository root. It checks matching sets and exit codes, reports output-order differences separately, and benchmarks interleaved runs.

The rewrite does not promise Nucleo-compatible scores or result order. Its general matcher uses Blood's fuzzy engine, whose scores differ for some case-folded queries. Smart Latin normalization follows Nucleo's table; Rust's path prefilter currently rejects some accented matches that Blood now accepts. The current walker honors `.fdignore` but not `.rgignore`. Fast paths must preserve the matching set and exit status unless a deliberate semantic change is documented here.

## Measurements

Full Rust-vs-Blood measurements for throughput, memory, storage, binary size, and compile times are in [`PERFORMANCE.md`](PERFORMANCE.md).

## Performance target

The primary workload is the R1 filter race over one million paths with `ini`, `src/main`, and `kernel`. The target is at least 10x geometric-mean speedup over release Rust, with no workload regressing more than 5%. Baseline artifacts and the attempt decision log live under `.git/info/blood-perf/` during development.

The frozen baseline measured by `bench/blood_race.py` was **0.726x**, meaning the initial Blood implementation was slower than Rust.

Final measurements on this machine:

| Workload | Rust | Blood | Speedup |
|---|---:|---:|---:|
| Warm R1 geometric mean | — | — | **24.211x** |
| Warm `ini` | 222.898 ms | 16.767 ms | 13.294x |
| Warm `src/main` | 127.968 ms | 2.976 ms | 43.003x |
| Warm `kernel` | 142.014 ms | 5.721 ms | 24.825x |
| Cold geometric mean with `FPT_NO_CACHE=1` | — | — | **1.511x** |
| `--list` on the Blood checkout | 30.0 ms | 12.2 ms | 2.5x |
| Ordinary no-index `main` search | 28.6 ms | 12.0 ms | 2.4x |

The 10x result is specifically for repeated queries against an unchanged regular input file. It is not a claim that every Flashpoint mode is 10x faster. An earlier 11-run warm confirmation measured 36.762x. Raw artifacts and the attempt decision log are under `.git/info/blood-perf/`.

Large eligible inputs use a persistent raw-result cache in `$XDG_CACHE_HOME/fpt/filter-v1` or `~/.cache/fpt/filter-v1`. Regular files are keyed by device, inode, length, mtime, and ctime. Other streams use full-content BLAKE3 keys. Cache hits for regular files happen before stdin is consumed. Use `--no-cache` or `FPT_NO_CACHE=1` to bypass the cache. Entries have no eviction policy, so clear that directory when reclaiming disk space.

Six accepted attempts landed: flat scanning, byte-search primitives, parallel chunks, content caching, file-identity caching, and pre-read cache hits. A separate no-sort isolation experiment showed that sorting was not the dominant remaining cost.

## Packaging and editors

Run `./release.sh` to build a release binary, tar the current host artifact, and write its SHA-256 checksum under `dist/`. Minimal Vim, Emacs, and VS Code integrations live under `integrations/`.

## Layout

- `paths.blood`: raw byte arena and stable candidate IDs.
- `matcher.blood`: query atom parsing and general fuzzy ranking.
- `grep.blood`: native ripgrep-compatible content search and local regex matching.
- `fuzzy_grep.blood`: timed fuzzy line scanning and raw output.
- `flat_filter.blood`: arena-free flat scanning, greedy ranking, and parallel chunks.
- `filter_cache.blood`: content- and file-identity-addressed warm caching.
- `grep_cache.blood`: validated repeated content-search result cache.
- `globs.blood`: upfront glob syntax validation.
- `git_status.blood`: raw-byte porcelain status parsing and batch annotations.
- `path_index.blood`: memory-mapped persistent path index with directory and ignore-file freshness stamps.
- `content_index.blood`: trigram Bloom content index with per-file freshness validation.
- `daemon.blood`: resident Unix-socket query server and client fallback.
- `walker.blood`: raw directory traversal and path filters.
- `main.blood`: typed CLI, output, process exit behavior, and system layers.
- `picker.blood`: headless interactive state and retained-frame rendering.
- `interactive.blood`: explicit hosted event loop and accepted-path output.
- `grid_picker.blood`: direct terminal-grid rendering without layout-settling churn.
- `rank_worker.blood`: bounded background query ranking and wake-on-result.
- `preview.blood`: bounded raw-path preview loading.
- `preview_worker.blood`: background newest-path preview reader.
- `release.sh`: host release packaging and checksum generation.
- `integrations/`: Vim, Emacs, and VS Code wrappers.
- `*_tests.blood`: unit and real-filesystem integration tests.
