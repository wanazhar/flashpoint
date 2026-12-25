# fpt repository guide

The primary implementation is the pure Blood rewrite in [`blood/`](blood/).
The Rust workspace (`crates/`, `Cargo.toml`) is retained as a behavioral and
performance reference only.

## Where to work

- Blood code: `blood/`. See [`blood/AGENTS.md`](blood/AGENTS.md) for commands,
  source layout, and invariants.
- Benchmarks and differential harnesses: `bench/`.
- Measurements and compatibility: [`blood/PERFORMANCE.md`](blood/PERFORMANCE.md)
  and [`blood/COMPATIBILITY.md`](blood/COMPATIBILITY.md).

## Core rules for Blood changes

- Run `blood check` and `blood test` from `blood/` after edits.
- Keep `package.blood` dependency-free and avoid external command execution in
  Blood sources.
- Verify content-search changes with `bench/grep_diff.py` and picker changes
  with `bench/picker_pty.py`.
- Do not silently change matching semantics or cache invalidation rules; record
  deliberate compatibility differences in `blood/README.md` and
  `blood/COMPATIBILITY.md`.
