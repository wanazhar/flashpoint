# Changelog

## Unreleased

## 0.1.0

- MCP decodes UTF-8 and escaped JSON strings, reports protocol errors and
  uses validated indexes for paginated file and content searches.
- Picker filters apply before the result cap. Editing clears removed tokens,
  Ctrl-G preserves other terms and Git boosts load in the background.
- Explicit Git status searches include missing tracked paths and distinguish
  staged deletions from worktree deletions.
- Git record and regex expansion checks bound malformed input handling.
- Shell history selection preserves commands. Release verification installs
  the extracted binary, manual and completions in an isolated prefix.
- Native `.git/index` v2/v3 parser and worktree status annotations; removed the
  `git` subprocess dependency.
- Native directory traversal and verified release packaging for Linux ARM64,
  Linux x86-64 and macOS on Apple Silicon.
- Expanded ignore rules: anchored paths, negation, directory-only rules, `**`
  patterns, and `.git/info/exclude`.
- Cache eviction via `FPT_CACHE_MAX_BYTES` and `cache_dir_prune`.
- Picker preview scrolling with `Ctrl-E` / `Ctrl-Y`.
- Regex extensions: `\p{L}` / `\p{N}` property tokens, `$1` replacement
  handling, and acceptance of common ripgrep formatting flags.
- Native content search fast paths, mmap reads, compact Bloom index layout,
  and validated warm grep result cache.
- Man page, compatibility matrix, release guide, install script, CI script and
  workflow, shell/editor integrations, and robustness tests.

- Pure Blood rewrite with zero external Blood package dependencies.
- Native fuzzy matcher, normalization, walker, ignore rules, and glob filtering.
- Native content search, regex subset, content Bloom index, and warm caches.
- Memory-mapped path index, resident Unix-socket daemon, frecency, and
  completions.
- Native terminal UI with async ranking, previews, and multi-select.
- Benchmark harnesses for Rust, fzf, ripgrep, fd, find, tree, grep, ack, and git.
