# Changelog

## Unreleased

- Native `.git/index` v2/v3 parser and worktree status annotations; removed the
  `git` subprocess dependency.
- Lossless raw-byte traversal through direct `getdents64` parsing.
- Expanded ignore rules: anchored paths, negation, directory-only, `**`
  patterns, and `.git/info/exclude`.
- Cache eviction via `FPT_CACHE_MAX_BYTES` and `cache_dir_prune`.
- Picker preview scrolling with `Ctrl-E` / `Ctrl-Y`.
- Regex extensions: Unicode `\p{L}` / `\p{N}` tokens, `$1` replacement
  fallback, common ripgrep formatting flag acceptance.
- Native content search fast paths, mmap reads, compact mmap-style Bloom index,
  and validated warm grep result cache.
- Man page, compatibility matrix, release guide, install script, CI script and
  workflow, shell/editor integrations, robustness tests.

## 0.1.0

- Pure Blood rewrite with zero external Blood package dependencies.
- Native fuzzy matcher, normalization, walker, ignore rules, glob filtering.
- Native content search, regex subset, content Bloom index, warm result caches.
- Memory-mapped path index, resident Unix-socket daemon, frecency, completions.
- Native terminal UI with async ranking, previews, multi-select.
- Benchmark harnesses for Rust, fzf, ripgrep, fd, find, tree, grep, ack, git.
