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
| Content search | Literal search and a byte-oriented regex subset; see below |
| Capture groups / PCRE | No capture groups or PCRE2 support. Both `$0` and `$1` expand to the whole match |
| JSON output | `begin`, `match`, `end`, and `summary` records compatible with tested fixtures |
| Interactive picker | Async ranking and previews, multi-select, help, mouse, and preview scrolling |
| Git status | Native `.git/index` v2/v3 plus worktree metadata: staged additions, modifications, deletions and type changes against `HEAD` from loose or packed objects; worktree modifications, deletions, type changes, and untracked files |
| Shell completions | Bash, zsh, fish, and PowerShell |
| Daemon | Unix socket, validated snapshot refresh by polling, silent client fallback |
| Platforms | Linux aarch64 verified; other platforms are intentionally out of scope for now |
| External executables at runtime | None in Blood sources |

## Regex subset

- Unescaped parentheses outside character classes are ignored. They do not
  scope `|` or group atoms for repetition. For example, `(ab)+` does not
  repeat `ab`, and `(foo|bar)baz` behaves like `foo|barbaz`.
- Ordinary atoms support `*`, `+`, `?`, and exact `{n}` repeats. Range
  repeats `{m,n}` and open-ended repeats `{m,}` are not supported.
  Character-type escapes such as `\d` and `\p{L}` do not accept repeats.
- `\p{L}` recognizes ASCII letters and `\p{N}` recognizes ASCII digits.
  Both also accept every byte at or above `0x80`. `\w` recognizes ASCII
  letters, digits, underscores, and those same high bytes. `\b` and `-w`
  use that word-byte rule. These tests do not decode Unicode code points.

Quantified regexes use iterative suffix matching with work proportional to
token count times subject length and linear temporary storage in subject
length. Oversized decimal repeat counts saturate and cannot match. Plain
sequences use a cursor.
