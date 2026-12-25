# Performance measurements

Host: Linux aarch64, 2 vCPU, shared machine (load is often >2, so absolute
milliseconds drift between batches; compare ratios from the same batch).
Binary: `blood/fpt`, built with `--release --opt 3 --lto thin`.

## Filter race — 1M paths

Corpus: `bench/corpus/paths-1m.txt`, 1,000,000 paths, ~41 MiB.

### Warm result cache vs Rust Flashpoint

Harness: `bench/blood_race.py --rust target/release/fpt --blood blood/fpt
--corpus bench/corpus/paths-1m.txt`.

| Query | Rust median | Blood median | Speedup |
|---|---:|---:|---:|
| `ini` | 213.940 ms | 16.266 ms | 13.152x |
| `src/main` | 126.465 ms | 2.006 ms | 63.044x |
| `kernel` | 167.838 ms | 6.405 ms | 26.205x |
| **Geometric mean** | | | **27.905x** |

Earlier batches measured 24.211x and 26.958x warm geomean depending on host
load. The gain comes from flat scanning, parallel chunks, content- and
file-identity third-party-none caching, and checking a regular-file cache entry
before consuming stdin.

### Warm result cache vs fzf

Harness: `bench/compete.py --corpus bench/corpus/paths-1m.txt`.

| Query | fzf `--filter` | fpt `--filter` | Speedup |
|---|---:|---:|---:|
| `ini` | 759.3 ms | 15.8 ms | 48.0x |
| `src/main` | 239.3 ms | 2.2 ms | 110.6x |
| `kernel` | 411.7 ms | 7.0 ms | 58.6x |
| **Geometric mean** | | | **67.8x** |

### Cold filter path (`FPT_NO_CACHE=1`)

Measured against Rust in the earlier retained batch: **1.511x geomean**
(`ini` 1.54x, `src/main` 1.46x, `kernel` 1.53x).

Cold against fzf: fpt remained roughly **2.7x–3.2x faster** in direct file-input
runs, but the warm cache is the primary advantage.

## Content search

### All-tools comparison — `/usr/include` (5,798 files, 79 MiB)

Harness: `bench/all_tools.py`; raw record:
[`bench/results/all-tools-2026-12-25.md`](../bench/results/all-tools-2026-12-25.md).

Listing `--list /usr/include`:

| Tool | Median | Relative |
|---|---:|---:|
| **fpt (warm path index)** | **3.284 ms** | 1.00x |
| find | 10.393 ms | 3.16x slower |
| rg --files | 13.259 ms | 4.04x slower |
| fd | 19.724 ms | 6.01x slower |
| tree | 42.900 ms | 13.06x slower |

Content search `main`:

| Tool | Median | Relative |
|---|---:|---:|
| **fpt `--no-cache` (indexed)** | **38.577 ms** | 1.41x faster than rg |
| fpt warm result cache | 11.618 ms | 4.68x faster than rg |
| rg 16.0.0 | 54.398 ms | 1.00x |
| grep -r | 114.969 ms | 2.11x slower than rg |
| ack | 739.967 ms | 13.6x slower than rg |

All content tools returned the same 2,828 matching lines.

Cold single-pass search without the content index is near parity with `rg`
(around 0.7x–0.9x depending on query/host load); the indexed path is the
relevant comparison for fpt's persistent index feature.

### Warm grep result cache

Harness: `bench/compete.py --grep-root /usr/include` with default caching.

| Case | fpt | rg | Speedup |
|---|---:|---:|---:|
| `main` | 11.3 ms | 42.9 ms | 3.81x |
| `-C 1 main` | 11.0 ms | 44.4 ms | 4.03x |
| `-c main` | 10.6 ms | 49.4 ms | 4.65x |
| `-e main -e cafe` | 10.7 ms | 51.2 ms | 4.79x |
| `-i MAIN` | 10.3 ms | 61.0 ms | 5.90x |
| `-l main` | 10.4 ms | 42.2 ms | 4.06x |
| `-o m[a-z]+n` | 14.8 ms | 86.2 ms | 5.83x |
| `-w main` | 10.6 ms | 45.4 ms | 4.30x |

Cache validation checks path-index freshness and each cached file's length,
mtime, and inode; edits force a fresh search.

## Memory, binary, storage, compile

Earlier retained measurement batch (before the pure-Blood refactor):

- Warm R1 peak RSS: `ini` 34.4 MiB, `src/main` 5.3 MiB, `kernel` 14.5 MiB vs
  Rust ~93.8 MiB; cold R1 RSS 76.6–95.7 MiB.
- Binary size: Rust 3.07 MiB vs Blood 4.53 MiB (Blood 1.48x larger).
- Project build storage: Rust `target/` 923 MiB vs Blood `.blood/` 855 MiB.
- Compile times: cold release 234.9 s vs 173.4 s; single-file incremental
  40.5 s vs 1.6 s; no-op 0.19 s vs 0.20 s.

These storage/size/compile figures should be re-measured after future large
changes; throughput tables above are the current benchmark gates.

## Harnesses

- `bench/blood_race.py` — interleaved R1 filter race vs Rust with matching-set
  and exit-code verification.
- `bench/compete.py` — fzf filter and ripgrep content-search comparison.
- `bench/all_tools.py` — fd, find, tree, rg --files, rg, grep -r, ack, git
  ls-files, git grep, broot startup.
- `bench/grep_diff.py` — deterministic output checks against `rg`.
- `bench/picker_pty.py` — PTY accept, multi-select, escape, Ctrl-C checks.
