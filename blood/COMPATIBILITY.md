# Compatibility matrix

| Area | Status |
|---|---|
| Path listing / filtering / multi-select | Supported |
| Raw POSIX path bytes | Supported end to end; direct `getdents64` traversal preserves non-UTF-8 directory names |
| Hidden / ignore files | Local `.gitignore`, `.ignore`, and `.git/info/exclude`; anchored paths, negation, directory-only rules, leading `**/`, trailing `/**`, and `a/**/b` forms |
| Path index | Memory-mapped snapshot with directory and ignore-file freshness stamps, shallow refresh for file changes across up to 32 directories, checks newly created root `.git/info/exclude` |
| Content index | Trigram Bloom index, lazily built for literal search, validated per file by length, mtime and inode. FPTCTX04 replaces older records lazily and reuses unchanged Bloom filters. A bounded optional `.delta` stores edits and is removed by `--forget` |
| Filter cache | Content/file-identity keyed; pre-read hit; `FPT_CACHE_MAX_BYTES` eviction |
| Grep cache | Invocation-keyed; ordered path list checked against fresh index plus per-file length, mtime, and inode validation. Only complete scans are cached using pre-read identities |
| Content search | Literal search, classes, quantifiers, alternation, anchors, word boundaries, `\p{L}` / `\p{N}` properties, and common ripgrep flags |
| Capture groups / PCRE | `$0` / `$1` replacement handling only; full PCRE2 capture semantics are not implemented |
| JSON output | `begin`, `match`, `end`, and `summary` records compatible with tested fixtures |
| Interactive picker | Async ranking and previews, multi-select, help, mouse, and preview scrolling |
| Git status | Native `.git/index` v2/v3 plus worktree metadata: modified, deleted, type change, and untracked; staged-vs-`HEAD` object/pack decoding pending |
| Shell completions | Bash, zsh, fish, and PowerShell |
| Daemon | Unix socket, validated snapshot refresh by polling, silent client fallback |
| Platforms | Linux aarch64 verified; other platforms are intentionally out of scope for now |
| External executables at runtime | None in Blood sources |

Quantified regexes use iterative suffix matching with work proportional to
token count times subject length and linear temporary storage in subject
length. Oversized decimal repeat counts saturate and cannot match. Plain
sequences use a cursor. The supported grouping and Unicode subset is unchanged.
