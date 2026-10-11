# ff — indexed fuzzy file finder and content search

A CLI-first search tool built to beat `fd` / `fzf` pipelines / `fff` on fresh-process
path search, and `ripgrep` on repeated content search, via a persistent memory-mapped
index. Working name; rename before 1.0.

Status: **M6 Complete** — path index, parallel matcher, content trigram search, interactive
TUI (with live preview pane), freshness daemon, fuzzy grep, git status annotations,
frecency ranking, shell completions (bash/zsh/fish), man page, and cross-arch static
build support are in. Full plan: `~/.commandcode/plans/ff-fuzzy-finder.md`.

Current scoreboard (kernel + 1M-file corpora, warm cache, 2 vCPU):

- `ff --list` on the kernel: **154.8 ms mean (143 ms min)** — vs `find` 144.9 ms
  (statistical parity), `fd` 181.0 ms, `rg --files` 230.9 ms; was 342.9 ms
- `ff PATTERN` on a 1M-file tree: **43–130x faster** than `rg --files | fzf --filter`
- `ff --filter` on a 1M-path list: **2.4–3.1x faster** than `fzf --filter` and
  half the RSS (53.8 MiB vs 169 MiB on `ini`)
- `ff --grep` on the kernel: **3.9–16.8x faster** than `ripgrep`, byte-identical results
- vs `fff` v0.11.0: fresh process beats `fff-mcp`'s cold first call; our queries
  on 1M paths beat its warm resident lane while returning all matches
- daemon (`ff --serve`): keeps the index resident and answers over a Unix socket
  so repeated `ff PATTERN` calls skip process start + mmap
- frecency: files you pick in the TUI rank higher next session, stored per-root
  in the cache dir

```
ff                        # interactive TUI (type to filter, Enter to print)
ff PATTERN                # ranked matches (daemon if live, else mmap index)
ff --filter PATTERN       # fzf-compatible non-interactive mode (stdin candidates)
ff --list [ROOT]          # rg --files-compatible listing
ff --grep PATTERN         # trigram-pruned content search
ff --fuzzy-grep PATTERN   # fuzzy content search (time-budgeted)
ff --index [ROOT]         # build or refresh paths + content index
ff --refresh [ROOT]       # rebuild the index for ROOT
ff --serve                # watch ROOT, serve queries on $XDG_CACHE_HOME/ff/<hash>/daemon.sock
ff --git-status           # show git status suffixes (M=modified, S=staged, ?=untracked)
```

## Build

    cargo build --release

## Installation

    ./install.sh       # installs to ~/.local/bin by default
    ./build-static.sh  # builds a static musl binary

Man page: `ff.1` (install via `install.sh` or copy to your man directory).

## Daemon

    ff --index            # once
    ff --serve &          # watches the tree; auto-rebuilds on change / inotify overflow
    ff PATTERN            # auto-detects the socket for cwd

Optional user unit: `contrib/ffd.service` (set `WorkingDirectory` to the project,
`loginctl enable-linger $USER` if it should survive logout). Raise
`fs.inotify.max_user_watches` on large trees.

## Benchmarks

    bench/corpus.sh    # one-time: linux v6.12 shallow clone + deterministic 1M-path list
    bench/compare.sh   # hyperfine runs, raw output + JSON land in bench/results/

Both corpora live under `bench/corpus/` and are gitignored.

## Layout

- `crates/ff-core` — walk / index / match / grep / session / frecency / daemon client / git status
- `crates/ff-cli` — the `ff` binary (args, TUI, `--serve`)
- `bench/` — corpus builder, path generator, comparison harness, results
- `contrib/` — systemd user unit
- `ff.1` — man page
- `install.sh` — installation script
- `build-static.sh` — static musl build script
