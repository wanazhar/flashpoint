# fpt — indexed fuzzy file finder and content search

A CLI-first search tool built to beat `fd` / `fzf` pipelines / `fff` on fresh-process
path search, and `ripgrep` on repeated content search, via a persistent memory-mapped
index. Working name; rename before 1.0.

Status: **M6 Complete** — path index, parallel matcher, content trigram search, interactive
TUI (with live preview pane), freshness daemon, fuzzy grep, git status annotations,
frecency ranking, shell completions (bash/zsh/fish), man page, and cross-arch static
build support are in. Full plan: `~/.commandcode/plans/fpt-fuzzy-finder.md`.

Current scoreboard (kernel + 1M-file corpora, warm cache, 2 vCPU):

- `fpt --list` on the kernel: **154.8 ms mean (143 ms min)** — vs `find` 144.9 ms
  (statistical parity), `fd` 181.0 ms, `rg --files` 230.9 ms; was 342.9 ms
- `fpt PATTERN` on a 1M-file tree: **43–130x faster** than `rg --files | fzf --filter`
- `fpt --filter` on a 1M-path list: **2.4–3.1x faster** than `fzf --filter` and
  half the RSS (53.8 MiB vs 169 MiB on `ini`)
- `fpt --grep` on the kernel: **3.9–16.8x faster** than `ripgrep`, byte-identical results
- vs `fff` v0.11.0: fresh process beats `fff-mcp`'s cold first call; our queries
  on 1M paths beat its warm resident lane while returning all matches
- daemon (`fpt --serve`): keeps the index resident and answers over a Unix socket
  so repeated `fpt PATTERN` calls skip process start + mmap
- frecency: files you pick in the TUI rank higher next session, stored per-root
  in the cache dir

```
fpt                        # interactive TUI (type to filter, Enter to print)
fpt PATTERN                # ranked matches (daemon if live, else mmap index)
fpt --filter PATTERN       # fzf-compatible non-interactive mode (stdin candidates)
fpt --list [ROOT]          # rg --files-compatible listing
fpt --grep PATTERN         # trigram-pruned content search
fpt --fuzzy-grep PATTERN   # fuzzy content search (time-budgeted)
fpt --index [ROOT]         # build or refresh paths + content index
fpt --refresh [ROOT]       # rebuild the index for ROOT
fpt --serve                # watch ROOT, serve queries on $XDG_CACHE_HOME/fpt/<hash>/daemon.sock
fpt --git-status           # show git status suffixes (M=modified, S=staged, ?=untracked)
```

## Build

    cargo build --release

## Blood rewrite

An independent Blood rewrite lives in [`blood/`](blood/). It currently supports ordinary fuzzy path queries, `--filter`, `--list`/`--files`, walk filters, raw non-UTF-8 paths, NUL output, and JSON lines. Build it with:

```sh
cd blood
blood build -o fpt
blood test
```

The Rust workspace remains the behavioral and performance reference. On the one-million-path R1 filter race, the Blood rewrite measured **24.211x geometric-mean speedup on warm regular-file cache hits** and **1.511x with caching disabled**. Listing and ordinary no-index search measured 2.5x and 2.4x respectively. The rewrite includes `bgrep`-backed `--grep` content search with ripgrep-compatible output. It includes an interactive TUI with query editing, ranked selection, multi-select, file previews, and clean accept/cancel behavior. It does not yet include indexes, the daemon, or frecency. See [`blood/README.md`](blood/README.md) for the benchmark details and compatibility boundary.

## Installation

    ./install.sh       # installs to ~/.local/bin by default
    ./build-static.sh  # builds a static musl binary

Man page: `fpt.1` (install via `install.sh` or copy to your man directory).

## Daemon

    fpt --index            # once
    fpt --serve &          # watches the tree; auto-rebuilds on change / inotify overflow
    fpt PATTERN            # auto-detects the socket for cwd

Optional user unit: `contrib/fptd.service` (set `WorkingDirectory` to the project,
`loginctl enable-linger $USER` if it should survive logout). Raise
`fs.inotify.max_user_watches` on large trees.

## Benchmarks

    bench/corpus.sh    # one-time: linux v6.12 shallow clone + deterministic 1M-path list
    bench/compare.sh   # hyperfine runs, raw output + JSON land in bench/results/

Both corpora live under `bench/corpus/` and are gitignored.

## Layout

- `crates/fpt-core` — walk / index / match / grep / session / frecency / daemon client / git status
- `crates/fpt-cli` — the `fpt` binary (args, TUI, `--serve`)
- `bench/` — corpus builder, path generator, comparison harness, results
- `contrib/` — systemd user unit
- `fpt.1` — man page
- `install.sh` — installation script
- `build-static.sh` — static musl build script
