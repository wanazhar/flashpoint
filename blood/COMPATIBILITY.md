# Compatibility matrix

| Area | Status |
|---|---|
| Path listing / filtering / multi-select | supported |
| Raw POSIX path bytes | supported end-to-end; direct `getdents64` preserves non-UTF-8 directory names |
| Hidden / ignore files | `.gitignore`, `.ignore`, `.git/info/exclude`; anchored, negation, directory-only, leading `**/`, trailing `/**`, and `a/**/b` forms |
| Path index | memory-mapped snapshot with directory and ignore-file freshness stamps |
| Content index | trigram Bloom index, lazily built for literal search, validated per file |
| Filter cache | content/file-identity keyed; pre-read hit; `FPT_CACHE_MAX_BYTES` eviction |
| Grep cache | invocation-keyed; path-index + per-file length/mtime/inode validation |
| Content search | literal, classes, quantifiers, alternation, anchors, word boundaries, `\p{L}`/`\p{N}`; common ripgrep flags |
| Capture groups / PCRE | `$0`/`$1` replacement fallback; full PCRE2 capture semantics not implemented |
| JSON output | begin/match/end/summary compatible for tested fixtures |
| Interactive picker | async ranking/preview, multi-select, help, preview scroll, mouse |
| Git status | native `.git/index` + worktree: modified, deleted, type-change, untracked; staged-vs-`HEAD` object/pack decoding pending |
| Shell completions | bash, zsh, fish, PowerShell |
| Daemon | Unix socket, validated snapshot refresh by polling, client fallback |
| Platforms | Linux aarch64 verified; other platforms intentionally out of scope for now |
| External executables at runtime | none in Blood sources |
