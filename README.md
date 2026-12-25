<div align="center">

# 🩸 fpt

### The pure-Blood fuzzy file finder and content search

*Fast, raw-byte-safe, dependency-free. No external Blood packages. No C. No runtime subprocesses.*

![Blood](https://img.shields.io/badge/Blood-0.0.22-8B0000?style=flat-square&labelColor=1a0000)
![Dependencies](https://img.shields.io/badge/dependencies-zero-8B0000?style=flat-square&labelColor=1a0000)
![Runtime](https://img.shields.io/badge/runtime-subprocess--free-8B0000?style=flat-square&labelColor=1a0000)
![Platform](https://img.shields.io/badge/verified-Linux%20aarch64-8B0000?style=flat-square&labelColor=1a0000)

```text
          ▄███▄
         ███████
        █████████
        █████████
         ███████
          ▀███▀
       f p t   /   f l a s h p o i n t
```

</div>

`fpt` is a fast file finder and content search tool rewritten from scratch in
[Blood](https://github.com/anomalyco/blood). This repository is the `fpt`
project; the Blood implementation source is under [`blood/`](blood/). The
original Rust workspace stays in the repository as a behavioral and
performance reference.

---

## ⚡ Install and run fpt

`fpt` is the program you install. Blood is the language it is written in; you do
not need a Blood compiler to use a release build.

### Install a release

Download the archive for your platform from the releases page, verify its
SHA-256, and put `fpt` on your `PATH`:

```sh
tar xzf fpt-0.1.0-linux-aarch64.tar.gz
./fpt --version
```

Or install into `~/.local` from a source checkout after building:

```sh
./blood/install.sh
```

### Use it

```sh
fpt                     # interactive picker on a TTY
fpt PATTERN             # ranked path search
fpt --filter PATTERN    # filter stdin candidates
fpt --list [ROOT]       # list searchable files
fpt --grep PATTERN      # ripgrep-style content search
fpt --fuzzy-grep PAT    # time-budgeted fuzzy content search
fpt --index [ROOT]      # build path + content indexes
fpt --info [ROOT]       # inspect indexes and caches
fpt --forget [ROOT]     # clear indexes and caches
```

### Build from source (contributors)

Building `fpt` from source requires the Blood compiler (`>= 0.0.22`) on `PATH`.
The source lives under `blood/`:

```sh
cd blood
blood build --release --opt 3 --lto thin -o fpt
./fpt --help
```

Then return to the repository root to run the install script or benchmarks.

---

## 🩸 Why fpt

|  |  |
|---|---|
| 🚀 **Fast where it matters** | Warm flat filtering is ~28x faster than Rust Flashpoint and ~68x faster than `fzf --filter` on the 1M-path corpus. |
| 🧬 **Pure Blood native** | Matcher, walker, globs, content search, regex engine, indexes, daemon, terminal UI, git status, and caches are all implemented locally in Blood. |
| 🗑 **Zero external dependencies** | `blood/package.blood` has `deps: []`, `grants: []`, `ffi: Ffi {}`. No C sources. |
| 🔐 **Raw-byte safe** | Invalid UTF-8 paths, raw stdin records, NUL output, and non-UTF-8 directory entries are preserved end to end. |
| 🧠 **Smart matching** | Nucleo-style atoms, fuzzy subsequences, smart case, negation, escaped markers, and 453-scalar smart normalization. |
| 📦 **Offline indexes** | Memory-mapped path index and trigram Bloom content index with validated caches. |
| 👻 **Resident daemon** | Unix-socket query server with automatic staleness refresh and silent client fallback. |
| 🖥 **Native picker** | Async ranking and previews, multi-select, help, mouse support, and preview scrolling. |
| 🌿 **Native git status** | Parsed from `.git/index` and worktree metadata without spawning `git`. |

---

## 📊 Scoreboard

Measured on Linux aarch64, 2 vCPU, shared host. Full tables and raw records live in
[`blood/PERFORMANCE.md`](blood/PERFORMANCE.md).

| Benchmark | fpt | Baseline | Result |
|---|---:|---:|---:|
| Warm filter geomean, 1M paths | **~17–21 ms** | Rust ~213–318 ms | **~27x** |
| Warm filter geomean vs `fzf --filter` | **~2–16 ms** | fzf ~239–759 ms | **~68x** |
| Cold filter geomean | — | Rust — | **~1.5x** |
| `--list /usr/include` | **3.3 ms** | `find` 10.4 ms | **3.16x** |
| `--grep main /usr/include` (indexed) | **38.6 ms** | `rg` 54.4 ms | **1.41x** |
| Warm `--grep main /usr/include` | **11.6 ms** | `rg` 54.4 ms | **4.68x** |

![filter race](https://img.shields.io/badge/R1%20filter%20race-warm%20%2F%20uncached%20separate-8B0000?style=flat-square&labelColor=1a0000)
Warm throughput relies on persistent result caches and is most useful for repeated
queries against an unchanged input file.

---

## 🧰 Command surface

```text
fpt                        interactive picker on a TTY
fpt PATTERN                ranked path search
fpt --filter PATTERN       filter stdin candidates, or search cwd on a TTY
fpt --grep [OPTS] PATTERN  native content search
fpt --fuzzy-grep PATTERN   converge-time fuzzy content search
fpt --list [ROOT]          list searchable files
fpt --stdin --filter PAT   force stdin filter mode
fpt --index [ROOT]         build path + content indexes
fpt --info [ROOT]          inspect index and cache stats
fpt --forget [ROOT]        remove indexes and caches
fpt --serve [ROOT]         run the resident path daemon
fpt --completions SHELL    bash, zsh, fish, or PowerShell completions
```

Path filters: `-H/--hidden`, `-I/--no-ignore`, `-d/--max-depth`,
`-t/--type`, `-L/--follow`, `-e/--extension`, `-E/--exclude`, `-g/--glob`,
`--iglob`, `--and-glob`, `--no-glob`, `-0/--null`, `--json-lines`,
`--git-status`, `--index-local`.

Content flags include literal, regex, ignore-case, word, invert, context,
count, files-with-matches, only-matching, vimgrep, JSON, replacement,
multiple `-e`, `-m`, `--hidden`, `--no-ignore`, globs, and common
ripgrep-compatible formatting switches.

---

## 🧪 Verification (contributors)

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

## 🩸 Scope and limits

- Linux aarch64 is verified; other platforms are intentionally out of scope for now.
- `--grep` implements a practical ripgrep-compatible subset, not full PCRE2.
- Native git status handles worktree modifications, deletions, type changes,
  and untracked files; staged-vs-`HEAD` object/pack decoding is not yet implemented.
- No external executables are invoked by `fpt` itself. `release.sh` uses host
  `tar`/`sha256sum` for packaging, and editor/shell integrations invoke `fpt`.

Full compatibility matrix: [`blood/COMPATIBILITY.md`](blood/COMPATIBILITY.md).  
Release checklist: [`blood/RELEASE.md`](blood/RELEASE.md).  
Contributor guide: [`blood/AGENTS.md`](blood/AGENTS.md).

---

<div align="center">

### 🩸 fpt — find fast. stay pure.

</div>
