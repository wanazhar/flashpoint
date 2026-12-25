# fpt — fuzzy file finder and content search

`fpt` is a fast, dependency-free file finder and content search tool. The
primary implementation is a pure Blood rewrite in [`blood/`](blood/). The
original Rust workspace remains in the repository as a behavioral and
performance reference.

## What it does

- Fuzzy path search with Nucleo-style query atoms and smart normalization.
- Fast flat filtering of large candidate lists with persistent result caching.
- Path listing and filtering with hidden/ignore, depth, type, extension, glob,
  and symlink options.
- Native content search with a local regex engine, context, counts, inversion,
  replacement, only-matching, vimgrep, JSON, and binary handling.
- Persistent memory-mapped path index and trigram Bloom content index.
- Resident Unix-socket daemon with automatic client fallback.
- Interactive terminal picker with async ranking, file previews, multi-select,
  help, and preview scrolling.
- Native git status annotations without spawning `git`.
- Shell completions for bash, zsh, fish, and PowerShell.
- No external Blood packages, no C sources, and no external runtime executables.

## Quick start

```sh
cd blood
blood build --release --opt 3 --lto thin -o fpt

./fpt                   # interactive picker on a TTY
./fpt PATTERN           # ranked path search
./fpt --filter PATTERN  # filter stdin candidates
./fpt --list [ROOT]     # list searchable files
./fpt --grep PATTERN    # ripgrep-style content search
./fpt --fuzzy-grep PATTERN
./fpt --index [ROOT]    # build path and content indexes
./fpt --info [ROOT]     # show index and cache statistics
./fpt --forget [ROOT]   # remove indexes and caches
```

Build requirements: the Blood compiler (`blood` on `PATH`) and its standard
library. The package has no package dependencies.

## Verification

Run from `blood/`:

```sh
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

## Current scope

- Verified on Linux aarch64.
- Zero external command executions in the Blood sources.
- `--grep` implements a practical ripgrep-compatible subset; it is not full
  PCRE2, and staged-vs-`HEAD` git status is still pending native object/pack
  decoding.
- Cross-platform support is intentionally out of scope for now.

See [`blood/README.md`](blood/README.md) for features and architecture,
[`blood/PERFORMANCE.md`](blood/PERFORMANCE.md) for measurements, and
[`blood/COMPATIBILITY.md`](blood/COMPATIBILITY.md) for the compatibility matrix.
