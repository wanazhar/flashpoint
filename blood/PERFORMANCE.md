# Performance measurements

Host: Linux aarch64, 2 vCPU, shared machine. Host load is often above 2, so
absolute milliseconds drift between batches; compare ratios from the same batch.

Binary: `blood/fpt`, built with `--release --opt 3 --lto thin`.

## Filter race — 1M paths

Corpus: `bench/corpus/paths-1m.txt`, 1,000,000 paths, about 41 MiB.

### Warm result cache versus Rust Flashpoint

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
file-identity-keyed caching, and checking a regular-file cache entry before
consuming stdin.

### Warm result cache versus fzf

Harness: `bench/compete.py --corpus bench/corpus/paths-1m.txt`.

| Query | fzf `--filter` | fpt `--filter` | Speedup |
|---|---:|---:|---:|
| `ini` | 759.3 ms | 15.8 ms | 48.0x |
| `src/main` | 239.3 ms | 2.2 ms | 110.6x |
| `kernel` | 411.7 ms | 7.0 ms | 58.6x |
| **Geometric mean** | | | **67.8x** |

### Cold filter path (`FPT_NO_CACHE=1`)

Measured against Rust in an earlier retained batch: **1.511x geomean**
(`ini` 1.54x, `src/main` 1.46x, `kernel` 1.53x).

Cold against fzf: fpt remained roughly **2.7x–3.2x faster** in direct
file-input runs, but the warm cache is the primary advantage.

## Content search

### All-tools comparison — `/usr/include` (5,798 files, 79 MiB)

Harness: `bench/all_tools.py`. Raw record:
[`bench/results/all-tools-2026-12-25.md`](../bench/results/all-tools-2026-12-25.md).
The fpt content run was `FPT_NO_CACHE=1 fpt --grep main /usr/include`; the
content index was built during the harness correctness/warmup pass.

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

With `FPT_NO_CACHE=1` over the full nine-case `compete.py` content suite,
fpt with the content index measured **1.12x geomean** versus rg; individual
results ranged from 0.85x for `-o m[a-z]+n` to 1.54x for `zzz`. Without the
content index, cold single-pass search is near parity with rg, roughly
0.7x–0.9x depending on query and host load.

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

Earlier retained measurement batch, before the final pure-Blood modules were
added; re-measure these figures before making release claims:

- Warm R1 peak RSS: `ini` 34.4 MiB, `src/main` 5.3 MiB, `kernel` 14.5 MiB
  versus Rust about 93.8 MiB; cold R1 RSS was 76.6–95.7 MiB.
- Binary size: Rust 3.07 MiB, Blood 4.53 MiB (Blood 1.48x larger).
- Project build storage: Rust `target/` 923 MiB, Blood `.blood/` 855 MiB.
- Compile times: cold release 234.9 s versus 173.4 s; single-file incremental
  40.5 s versus 1.6 s; no-op 0.19 s versus 0.20 s.

## Harnesses

- `bench/blood_race.py` — interleaved R1 filter race versus Rust with
  matching-set and exit-code verification.
- `bench/compete.py` — fzf filter and ripgrep content-search comparison.
- `bench/all_tools.py` — fd, find, tree, rg --files, rg, grep -r, ack, git
  ls-files, git grep, and broot startup.
- `bench/grep_diff.py` — deterministic output checks against `rg`.
- `bench/picker_pty.py` — PTY accept, multi-select, escape, and Ctrl-C checks.
