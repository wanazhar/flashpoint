# Rust vs Blood measurements

Local measurements on Linux aarch64, 2 vCPU, 11 GiB RAM. Rust is `target/release/fpt`; Blood is the Blood rewrite binary built with `--release --opt 3 --lto thin`.

Wall times are noisy under shared-host load. Ratios use runs from the same measurement batch.

## Warm R1 filter race

One million paths (`bench/corpus/paths-1m.txt`, 42,095,386 bytes). Repeated queries over an unchanged regular file use Blood's warm result cache. Five-run medians from `final-post-features.json`.

| Query | Rust median | Blood median | Speedup |
|---|---:|---:|---:|
| `ini` | 317.106 ms | 21.373 ms | 14.837x |
| `src/main` | 192.897 ms | 3.823 ms | 50.459x |
| `kernel` | 226.012 ms | 8.636 ms | 26.170x |
| **Geometric mean** | | | **26.958x** |

Earlier five-run warm targets measured 24.211x, and an eleven-run confirmation measured 36.762x. The spread is host-load noise, not a code change.

## Cold R1 filter race

`FPT_NO_CACHE=1`, cache disabled. These timings include the write/streaming output cost.

| Query | Rust median | Blood median | Speedup |
|---|---:|---:|---:|
| `ini` | 208.819 ms | 135.716 ms | 1.539x |
| `src/main` | 127.175 ms | 86.867 ms | 1.464x |
| `kernel` | 140.998 ms | 92.105 ms | 1.531x |
| **Geometric mean** | | | **1.511x** |

## Peak memory and wall time

Peak RSS reported by Hyperfine for the same command pairs.

### Warm R1

| Query | Rust RSS | Blood RSS | Memory change | Rust mean | Blood mean |
|---|---:|---:|---:|---:|---:|
| `ini` | 93.8 MiB | 34.4 MiB | 2.7x less | 520.5 ms | 39.2 ms |
| `src/main` | 93.8 MiB | 5.3 MiB | 17.8x less | 320.2 ms | 4.3 ms |
| `kernel` | 93.8 MiB | 14.5 MiB | 6.5x less | 249.3 ms | 7.5 ms |

Warm Blood memory scales with the cached result payload. Small result sets stay around 5 MiB. Rust keeps its path arena near 94 MiB regardless of result size.

### Cold R1

| Query | Rust RSS | Blood RSS | Memory change | Rust mean | Blood mean |
|---|---:|---:|---:|---:|---:|
| `ini` | 93.8 MiB | 95.7 MiB | +2.1% | 522.0 ms | 203.3 ms |
| `src/main` | 93.8 MiB | 76.6 MiB | 18.3% less | 323.3 ms | 159.2 ms |
| `kernel` | 93.8 MiB | 77.9 MiB | 17.0% less | 251.6 ms | 101.6 ms |

### Secondary operations

| Workload | Rust RSS | Blood RSS | Rust mean | Blood mean |
|---|---:|---:|---:|---:|
| `--list` on the Blood checkout | 5.7 MiB | 5.8 MiB | 49.7 ms | 27.9 ms |
| Ordinary no-index search | 5.5 MiB | 5.2 MiB | 42.1 ms | 25.4 ms |

## Path index and content search

Persistent path index on the Blood checkout (7,397 paths):

- Walking search: 12.2 ms
- Indexed search: 4.0 ms
- Gain: 3.1x

Content search on the full Blood checkout (`getattrlistbulk`):

| Engine | Time |
|---|---:|
| Blood cached | 16.3 ms |
| Blood uncached | 75.8 ms |
| `rg` 16.0.0 | 93.6 ms |

Cached Blood content search is 4.7x faster than uncached Blood and 5.7x faster than `rg` in that run.

## Project storage

Disk usage after current debug/release builds.

| Storage | Rust | Blood |
|---|---:|---:|
| Project build directory | 923 MiB (`target/`) | 855 MiB (`.blood/`) |
| Debug/incremental artifacts | 743 MiB | Included in store |
| Release artifacts | 180 MiB | 4.6 MiB binary |
| Shared compiler/dependency cache | 934 MiB (`~/.cargo/registry`) | 1,135 MiB (`~/.cache/blood` + `~/.blood`) |
| Total measured retained | 1,857 MiB | 1,990 MiB |

Blood build breakdown: `.blood/store-main` 845 MiB, `.blood/pkgs` 9.6 MiB, package cache 929 MiB, compiler toolchain 231 MiB.

## Final binary size

| Binary | Bytes | Human |
|---|---:|---:|
| Rust `target/release/fpt` | 3,219,720 | 3.07 MiB |
| Blood `blood/fpt` | 4,751,888 | 4.53 MiB |

Blood is 1.48x larger. Both are stripped, dynamically linked ARM64 Linux executables.

## Compile times

Source and toolchain caches were warm. "Cold" means a fresh project build directory.

| Build case | Rust | Blood | Difference |
|---|---:|---:|---:|
| Cold release build | 234.9 s | 173.4 s | Blood 1.35x faster |
| Single-file incremental build | 40.5 s | 1.6 s | Blood about 25x faster |
| No-op rebuild | 0.19 s | 0.20 s | Equal |
| Cold build output size | 180 MiB | 174 MiB | Blood 3% smaller |

Rust uses its Cargo release profile (fat LTO, one codegen unit, stripped). Blood used `--release --opt 3 --lto thin`.
