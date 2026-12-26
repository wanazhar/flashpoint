# Compatibility matrix

| Area | Status |
|---|---|
| Path listing / filtering / multi-select | Supported |
| Raw POSIX path bytes | Supported end to end; native directory cursors preserve non-UTF-8 names where the filesystem permits them |
| Hidden / ignore files | Local `.gitignore`, `.ignore`, and `.git/info/exclude`; anchored paths, negation, directory-only rules, leading `**/`, trailing `/**`, and `a/**/b` forms |
| Path index | Memory-mapped FPTIDX02 snapshot whose directory and ignore-file stamps validate kind, device, inode, length, mtime, and ctime; shallow refresh for file changes across up to 32 directories; checks newly created root `.git/info/exclude` |
| Content index | Trigram Bloom index, lazily built for literal search, validated per file by length, mtime, inode, and ctime. FPTCTX08 replaces older records lazily and reuses unchanged Bloom filters. A bounded optional `.delta` stores edits and is removed by `--forget` |
| Filter cache | Content/file-identity keyed; pre-read hit touches mtime; `FPT_CACHE_MAX_BYTES` eviction with a 64 MiB default per result-cache directory |
| Grep cache | Invocation-keyed; ordered path list checked against fresh index plus per-file device, inode, length, mtime, and ctime validation. Complete scans use pre-read identities; unreadable paths use validated unavailable markers. Hits touch mtime. `FPT_CACHE_MAX_BYTES` eviction with a 64 MiB default per result-cache directory |
| Content search | Literal search and a byte-oriented regex subset; see below |
| Capture groups / PCRE | Numbered and named groups, `$N` / `$name` replacements, numeric and named backreferences, and lookahead/lookbehind assertions are supported |
| JSON output | `begin`, `match`, `end`, and `summary` records compatible with tested fixtures |
| Interactive picker | Async ranking and previews, multi-select, help, mouse, and preview scrolling |
| Git status | Native `.git/index` v2/v3 plus worktree metadata: staged additions, modifications, deletions and type changes against `HEAD` from loose or packed objects; worktree modifications, deletions, type changes, and untracked files |
| Git ranking and filters | Changed, staged, untracked, and modified paths rank ahead; `--status`, `--changed`, and picker `status:` tokens filter results; `Ctrl-G` cycles picker status filters |
| Picker query tokens | Nucleo-style fuzzy atoms plus `status:`, `*.ext`, and `/path/` filters |
| Shell integration | `--init bash|zsh|fish` emits path selection, history search, and completion snippets |
| Config and presets | `$XDG_CONFIG_HOME/fpt/config` key/value defaults and `--preset files|changed|all|git` |
| MCP | Stdio MCP server with `find_files` and `grep`, cursor pagination, and context lines |
| Shell completions | Bash, zsh, fish, and PowerShell |
| Daemon | Unix socket, validated snapshot refresh by polling, silent client fallback |
| Platforms | Linux ARM64, Linux x86-64 and macOS on Apple Silicon |
| External executables at runtime | None in Blood sources |

## Regex subset

- Unescaped parentheses group subexpressions and scope alternation. Greedy
  `*`, `+`, `?`, exact `{n}`, bounded `{m,n}`, and open-ended `{m,}` repeats
  apply to atoms or parenthesized groups.
- `\p{L}`, `\p{N}`, `\w`, `\b`, and `-w` decode UTF-8 scalar values and use
  Unicode alphabetic and numeric classes, with ASCII `_` also a word character.
  Malformed UTF-8 bytes remain word bytes for boundaries but do not match
  `\p{L}`, `\p{N}`, or `\w`.
- Parenthesized groups capture numbered spans for `$N` replacement; named groups
  support `$name` / `${name}` replacement. Numeric and named backreferences use
  `\1` and `\k<name>`. Lookahead and lookbehind assertions use `(?=...)`,
  `(?!...)`, `(?<=...)`, and `(?<!...)`; variable lookarounds inspect at most
  1 KiB around the current position.

Quantified regexes use iterative suffix matching with work proportional to
token count times subject length and linear temporary storage in subject
length. Oversized decimal repeat counts saturate and cannot match. Plain
sequences use a cursor.

Picker filters are part of the query. Backspace and Ctrl-U remove them.
Ctrl-Space inserts a separator and plain Space still toggles selection.

Git deletion discovery applies to explicit changed, staged and deleted
path searches. Missing tracked names respect hidden, depth, extension
and glob options. Tracked deletions remain visible despite ignore rules.

Grouped regex patterns with reversed repeat bounds, more than 64 nested
groups or more than 65,536 expanded syntax nodes produce no matches.
Git annotations skip malformed indexes. Native object traversal limits
pack delta chains to 64 links and tree descent to 128 levels.
