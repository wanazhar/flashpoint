# Compatibility matrix

| Area | Status |
|---|---|
| Path listing / filtering / multi-select | supported |
| Raw POSIX path bytes | supported in paths/match/render; directory listing uses UTF-8 names from the std Fs layer |
| Hidden / ignore files | local `.gitignore`, `.ignore`, `.git/info/exclude`; full gitignore corpus pending |
| Path index | memory-mapped snapshot, directory and ignore-file stamps |
| Content index | trigram Bloom index, auto-built for literal search |
| Content search | common ripgrep options, literal/class/quantifier regex subset |
| Capture groups / PCRE | parser accepts flags; not full PCRE2 |
| JSON output | begin/match/end/summary compatible for tested fixtures |
| Interactive picker | async ranking/preview, multi-select, help, preview scroll |
| Git status | native modified/deleted/typechange/untracked; staged-vs-HEAD pending |
| Shell completions | bash, zsh, fish, PowerShell |
| Platforms | Linux verified; macOS/Windows build paths present, CI verification pending |
| External executables at runtime | none |
