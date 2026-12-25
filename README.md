<div align="center">

# 🩸 fpt ⚡

### The pure-Blood fuzzy file finder and content search

*Fast, raw-byte-safe, dependency-free. No external Blood packages. No C. No runtime subprocesses.*

![Blood](https://img.shields.io/badge/Blood-0.0.23-8B0000?style=flat-square&labelColor=1a0000)
![Dependencies](https://img.shields.io/badge/dependencies-zero-8B0000?style=flat-square&labelColor=1a0000)
![Runtime](https://img.shields.io/badge/runtime-subprocess--free-8B0000?style=flat-square&labelColor=1a0000)
![Platform](https://img.shields.io/badge/platforms-Linux%20%7C%20macOS-8B0000?style=flat-square&labelColor=1a0000)

```text
            ▄▄▄▄▄▄▄            
         ▄████████▀██▄         
       ▄████████▀▄█████▄       
       ███████▀ ▄███████       
      ██████▀  ▀▀▀▀▀█████      
      █████▄▄▄▄▄  ▄██████      
       ███████▀ ▄███████       
       ▀█████▀▄████████▀       
         ▀██▄████████▀         
            ▀▀▀▀▀▀▀            
                               
f p t   /   f l a s h p o i n t
```

</div>

`fpt` is a file finder and content search tool rewritten from scratch in
[Blood](https://github.com/anomalyco/blood). This repository is the `fpt`
project; the Blood implementation lives in [`blood/`](blood/). The original Rust
workspace remains in the repository as a behavioral and performance reference.

---

## Get fpt

Download the archive and checksum for Linux ARM64, Linux x86-64 or macOS on Apple Silicon from the
[latest release](https://github.com/wanazhar/flashpoint/releases/latest).
Follow the [verification and installation guide](blood/RELEASE.md) or build
from source.

### Build from source

The implementation is in `blood/`. Requires the Blood compiler (`0.0.23`
verified) and its native Clang toolchain on `PATH`:

```sh
cd blood
blood build --release --opt 3 --lto thin -o fpt
cd ..
```

### Install it

Install the built binary, man page, and completions into `~/.local` (or set
`PREFIX`):

```sh
./blood/install.sh
```

The installed command is `fpt`. To run it directly from the build tree instead:

```sh
./blood/fpt --help
```

### Use it

```sh
fpt                     # interactive picker on a TTY
fpt PATTERN             # ranked path search
fpt --filter PATTERN    # filter stdin candidates
fpt --list [ROOT]       # list searchable files
fpt --grep PATTERN      # ripgrep-style content search
fpt --fuzzy-grep PAT    # time-budgeted fuzzy content search
fpt --index [ROOT]      # build path and content indexes
fpt --info [ROOT]       # inspect indexes and caches
fpt --forget [ROOT]     # clear indexes and caches
```

---

## Why fpt

| Feature | Details |
|---|---|
| **Fast where it matters** | Warm flat filtering is roughly 28x faster than Rust Flashpoint and roughly 68x faster than `fzf --filter` on the 1M-path corpus. |
| **Pure Blood native** | Matcher, walker, globs, content search, regex engine, indexes, daemon, terminal UI, git status, and caches are implemented locally in Blood. |
| **Zero external dependencies** | `blood/package.blood` has `deps: []`, `grants: []`, `ffi: Ffi {}`. No package dependencies and no C sources. |
| **Raw-byte safe** | Invalid UTF-8 paths, raw stdin records, NUL output, and non-UTF-8 directory entries are preserved end to end. |
| **Smart matching** | Nucleo-style atoms, fuzzy subsequences, smart case, negation, escaped markers, and 453-scalar smart normalization. |
| **Offline indexes** | Memory-mapped path index and trigram Bloom content index with validated caches. |
| **Resident daemon** | Unix-socket query server with staleness polling and silent client fallback. |
| **Native picker** | Async ranking and previews, multi-select, help, mouse support, and preview scrolling. |
| **Native git status** | Parsed from `.git/index` and worktree metadata without spawning `git`. |

---

## Benchmarks

Measured on Linux aarch64, 2 vCPU, on a shared host. Absolute milliseconds vary
with host load; ratios come from the same measurement batch. Full tables and
raw records are in [`blood/PERFORMANCE.md`](blood/PERFORMANCE.md).

| Benchmark | fpt | Baseline | Result |
|---|---:|---:|---:|
| Warm filter, 1M paths (Rust comparison) | ~17–21 ms | Rust ~213–318 ms | **~27x** |
| Warm filter, 1M paths (`fzf --filter`) | ~2–16 ms | fzf ~239–759 ms | **~68x** |
| Cold filter (`FPT_NO_CACHE=1`) | — | Rust — | **~1.5x** |
| `--list /usr/include` | **3.3 ms** | `find` 10.4 ms | **3.16x** |
| `--grep main /usr/include` (indexed) | **38.6 ms** | `rg` 54.4 ms | **1.41x** |
| Warm `--grep main /usr/include` | **11.6 ms** | `rg` 54.4 ms | **4.68x** |

Warm throughput relies on persistent result caches and is most useful for
repeated queries against an unchanged file or tree.

---

## Command surface

```text
fpt                        interactive picker on a TTY
fpt PATTERN                ranked path search
fpt --filter PATTERN       filter stdin candidates, or search cwd on a TTY
fpt --grep [OPTS] PATTERN  native content search
fpt --fuzzy-grep PATTERN   time-budgeted fuzzy content search
fpt --list [ROOT]          list searchable files
fpt --stdin --filter PAT   force stdin filter mode
fpt --index [ROOT]         build path and content indexes
fpt --info [ROOT]          inspect index and cache stats
fpt --forget [ROOT]        remove indexes and caches
fpt --serve [ROOT]         run the resident path daemon
fpt --mcp                  run a stdio MCP server
fpt --init SHELL           bash, zsh, or fish shell integration
fpt --preset NAME          files, changed, all, or git defaults
fpt --completions SHELL    bash, zsh, fish, or PowerShell completions
```

Path filters: `-H/--hidden`, `-I/--no-ignore`, `-d/--max-depth`,
`-t/--type`, `-L/--follow`, `-e/--extension`, `-E/--exclude`, `-g/--glob`,
`--iglob`, `--and-glob`, `--no-glob`, `-0/--null`, `--json-lines`,
`--git-status`, `--status`, `--changed`, `--index-local`.

Content flags include literal, regex, ignore-case, word, invert, context,
count, files-with-matches, only-matching, vimgrep, JSON, replacement,
multiple `-e`, `-m`, `--hidden`, `--no-ignore`, globs, and common
ripgrep-compatible formatting switches. See
[`blood/COMPATIBILITY.md`](blood/COMPATIBILITY.md) for the exact surface.

---

## Verification (contributors)

```sh
cd blood
blood check
blood test
blood build --release --opt 3 --lto thin -o fpt
```

Differential and benchmark harnesses live in `bench/`:

```sh
python3 bench/blood_race.py --rust target/release/fpt --blood blood/fpt --corpus bench/corpus/paths-1m.txt
python3 bench/compete.py --blood blood/fpt --corpus bench/corpus/paths-1m.txt --grep-root /usr/include
python3 bench/grep_diff.py --blood blood/fpt
python3 bench/picker_pty.py --blood blood/fpt
python3 bench/all_tools.py
```

---

## Scope and limits

- Release builds target Linux ARM64, Linux x86-64 and macOS on Apple Silicon.
- `--grep` implements a practical ripgrep-compatible subset with grouped and
  named captures, backreferences, lookarounds, and UTF-8 Unicode classes.
- Native git status handles worktree and staged additions, modifications,
  deletions, and type changes against `HEAD` from loose or packed objects.
- Interactive picker queries support `status:`, `*.ext`, and `/path/` filters.
- `fpt --mcp` exposes paginated `find_files` and `grep` tools over stdio.
- No external executables are invoked by `fpt` itself. `blood/release.sh` uses
  host `tar`/`sha256sum` for packaging, and editor/shell integrations invoke `fpt`.

Full compatibility matrix: [`blood/COMPATIBILITY.md`](blood/COMPATIBILITY.md).  
Release checklist: [`blood/RELEASE.md`](blood/RELEASE.md).  
Contributor guide: [`blood/AGENTS.md`](blood/AGENTS.md).

---

<div align="center">

### 🩸 fpt — find fast, stay pure. ⚡

</div>
