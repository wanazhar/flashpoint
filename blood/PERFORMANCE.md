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

[Blood 0.0.23 release sample](../bench/results/release-metrics-7c560be.json) at
`7c560be` on shared Linux aarch64 (2 vCPU). These are single runs, not
medians. No Rust build was measured alongside this sample.

| Measurement | Result |
|---|---:|
| Release executable | 1.45 MiB (1,517,872 bytes) |
| Isolated Blood compiler cache after release build | 130.4 MiB |
| Cold release build | 40.61 s |
| No-op release build | 0.01 s |
| Single-file incremental release build | 3.32 s |
| 100K uncached stdin paths, peak RSS | 11.09 MiB |
| Unindexed `/usr/include` literal scan, peak RSS | 8.66 MiB |

Build timing starts in a fresh worktree with Blood already installed and
`XDG_CACHE_HOME` set to an empty, private directory. Time the release command
with GNU time, repeat it unchanged for the no-op, then change one error string
in `main.blood` and time it again. OS page caches are not flushed. Cache
storage is allocated space (`du -s -B1 "$XDG_CACHE_HOME/blood"`) after the
first build, including generated toolchain and codegen caches. It excludes
the installed compiler and output executable. RSS comes from `bench/memory.py`
and uses different workloads from the historical warm and cold R1 figures.

## Harnesses

- `bench/blood_race.py` — interleaved R1 filter race versus Rust with
  matching-set and exit-code verification.
- `bench/compete.py` — fzf filter and ripgrep content-search comparison.
- `bench/all_tools.py` — fd, find, tree, rg --files, rg, grep -r, ack, git
  ls-files, git grep, and broot startup.
- `bench/grep_diff.py` — deterministic output checks against `rg`.
- `bench/picker_pty.py` — PTY accept, multi-select, escape, and Ctrl-C checks.

## Search during edits and interactive ranking

Run `python3 bench/workloads.py --blood blood/fpt --modules 10000 --rounds 10`
from the repository root with Python 3.11+ on Linux. Increase `--modules` to
scale the tree and `--rounds` for more stable tail estimates. The harness
creates 100 modules per package plus three picker targets in a temporary
directory. It isolates the home and cache directories and checks grep output
and exit status after each change. Timings include process startup and exclude
fixture writes. The first query starts with empty fpt caches, with file data
already in the OS page cache.

[Local samples](../bench/results/workloads-2026-12-25.json) from Linux aarch64,
Blood 0.0.22, **development build** (`blood build`, cache fix 8dd269a combined
with refactor e70e9ad), 10,003 small synthetic files. The first search took
149.5 ms once. With ten rounds the nearest-rank p95 is the maximum.

| Operation | Median ms | p95 ms |
|---|---:|---:|
| Repeat unchanged query | 17.35 | 20.08 |
| Same-length edit toggling a match | 65.41 | 169.22 |
| Add a nonmatching file | 153.39 | 217.66 |
| Delete that file | 154.49 | 177.33 |
| Picker launch to first result count | 3.36 | 5.15 |
| Type z (3 hits) | 16.39 | 16.82 |
| Type second z (2 hits) | 16.32 | 17.60 |
| Type third z (1 hit) | 16.27 | 16.35 |

Each picker starts after grep has refreshed the path index. A keystroke ends
when the PTY receives both the new query and the expected hit count in one
frame. This includes background ranking and excludes terminal display time.
The three prefixes narrow quickly. Broad queries and real repositories with
large files can behave differently.

### Release baseline for the edit workload

[Release samples](../bench/results/release-6003ef8.json) use the same 10,003
files and ten rounds as above on Linux aarch64 at 6003ef8 (identical source
tree to 097b43a). Build with Blood 0.0.22 and
`blood build --release --opt 3 --lto thin -o fpt`. The first search is a
single observation. Repeat the entire run for comparisons on a different host.

| Operation | Median ms | p95 ms |
|---|---:|---:|
| first_search | 155.43 | 155.43 |
| repeat | 17.07 | 21.55 |
| after_edit | 65.20 | 129.91 |
| after_add | 155.27 | 257.52 |
| after_delete | 153.28 | 157.32 |
| picker_open | 3.43 | 4.35 |
| rank_1 | 16.33 | 16.70 |
| rank_2 | 16.34 | 16.80 |
| rank_3 | 16.30 | 16.39 |

### Release follow-up

[Ten rounds after the changes](../bench/results/workloads-43d809a.json)
on the same host with the same build flags and fixture show the largest
gains after file additions and removals. Every edit still requires checking
file identities and publishing a complete snapshot if a Bloom record changes.
Timings include process startup. Runs were separate on a shared host, so small
differences can reflect load.

| 10,003 files | Baseline ms | Updated ms |
|---|---:|---:|
| First search (one sample) | 155.43 | 87.27 |
| Repeat | 17.07 | 18.18 |
| Edit | 65.20 | 63.40 |
| Add | 155.27 | 54.92 |
| Delete | 153.28 | 63.56 |
| Picker open | 3.43 | 4.07 |
| First ranked query | 16.33 | 1.28 |

### Scale and regression checks

Run the following from the repository root on Linux with Python 3.11+,
ripgrep, a release binary and a temporary filesystem supporting hard links.
Use a stable tree and the same machine for both runs.

```sh
python3 bench/scale.py --blood blood/fpt --rounds 5 > /tmp/fpt-baseline.json
# Rebuild the version under test, then compare against the saved run.
python3 bench/scale.py --blood blood/fpt --rounds 5 --baseline /tmp/fpt-baseline.json --max-ratio 1.25 > /tmp/fpt-current.json
```

The default fixture creates 1.1 million directory entries in a disposable
tree. Every package shares one small source inode among up to 500 filenames.
This measures listing and picking. Use `--sizes 1000 10000` for a smaller
run or `--sizes` alone to skip path fixtures. The harness validates listing
counts and ranked PTY frames. It reports every sample, median and nearest-rank
p95. A median above the configured ratio exits nonzero. One-shot listing and
ripgrep reference times are excluded. CI runs a small correctness smoke test
without timing limits.

[Five rounds on the release build](../bench/results/scale-43d809a.json)
measured the following medians in milliseconds. The initial listing builds
the path index once before the picker measurements.

| Paths | First list | Repeat list | Picker open | z | zz | zzz |
|---|---:|---:|---:|---:|---:|---:|
| 100,000 | 104.97 | 8.94 | 8.18 | 4.56 | 1.25 | 1.32 |
| 1,000,000 | 1069.53 | 90.66 | 75.08 | 38.65 | 1.28 | 0.14 |

The first query scans all candidates. The next two refine three and two
hits respectively. Broad queries can cost more.

For literal scanning, `--grep-root` defaults to `/usr/include`. Both tools
use `--no-ignore -F` and fpt uses `--no-cache`, which together bypass result
caching and content indexing. OS pages can be warm. Each run checks exit
status and sorted output lines against ripgrep, alternating tool order after
a warmup. In the ten-round [before](../bench/results/scan-before.json) and
[after](../bench/results/scan-after.json) runs, fpt moved from 48.44 to
46.18 ms for `main` and 48.17 to 47.85 ms for an absent string. Ripgrep
measured 52.79 and 39.20 ms respectively in the latter run.

## Allocation and memory baseline

Run `python3 bench/memory.py --blood blood/fpt` on Linux with GNU time and
glibc memusage. The [Blood 0.0.23 release samples](../bench/results/memory-0.0.23.json)
use 100,000 matching stdin paths and an unindexed literal scan of /usr/include.
RSS is the maximum resident set of a separate, uninstrumented process in KiB.
Heap figures cover malloc, calloc and realloc observed by memusage. They exclude
direct mappings and cannot count suballocations inside arenas. The harness
requires identical output from both runs. No profiler ships with fpt.

## Blood 0.0.23 PR reports

The pull request workflow builds the merge commit and its first parent with
the same compiler and release flags. The job summary flags median ratios above
1.25 and the `fpt-performance` artifact retains raw samples for 14 days. Timing
flags are advisory on shared runners. Failed correctness checks fail the job.
For a local report, build both versions and run from the repository root with
Python 3.11+, ripgrep, GNU time, glibc memusage and a populated /usr/include.

```sh
python3 bench/report.py --base /tmp/fpt-base --blood blood/fpt --rounds 7 --out comparison.json
```

Use `--fail-on-regression --max-ratio 1.25` for a strict local gate. Header
scans alternate the builds within each workload. Listing, PTY, mutation and
memory workloads run in separate temporary trees for each binary. Heap and
RSS numbers are individual observations. Compare repeated runs before drawing
conclusions about small changes.

[Seven-round comparison](../bench/results/comparison-23.json) on Linux aarch64
with Blood 0.0.23, comparing the original ad1aa73 sources against the engine
at 4085934. Both are release builds. Values below are medians in milliseconds.

| Workload | Before | After |
|---|---:|---:|
| 100K picker launch | 8.21 | 6.70 |
| 100K first query | 4.61 | 1.32 |
| 100K broad query | 41.20 | 7.79 |
| 10K repeated grep | 16.99 | 11.81 |
| 10K same-size edit | 63.75 | 32.56 |
| 10K addition | 53.16 | 45.35 |
| 10K deletion | 49.54 | 51.61 |
| Unindexed main | 47.87 | 47.59 |
| Unindexed absent literal | 44.46 | 43.46 |

[Five-round scale run](../bench/results/scale-23.json) on the updated engine
used the same hard-link layout described above. At one million paths launch
took 56.59 ms and the first query `z` took 4.37 ms. The query finds three
paths. Replacing `zzz` with `module` in a single input batch matches 997,997
paths and took 71.99 ms. The latter includes scoring candidates and selecting
the visible top 512. These timings cover different query selectivities.
