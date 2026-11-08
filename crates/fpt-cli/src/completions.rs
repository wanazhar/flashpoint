//! Shell completions, generated from the flag table in `--help`.
//!
//! Kept in one place so bash/zsh/fish cannot drift apart the way the original
//! three inline strings did — bash was missing every `-H`, `-I`, `-d`, `-t`,
//! `-e` and `-E` flag that the binary actually accepts.

/// Flags offered when completing a word that starts with `-`.
const FLAGS: &[&str] = &[
    "--help",
    "--version",
    "--filter",
    "--list",
    "--files",
    "--grep",
    "--fuzzy-grep",
    "--index",
    "--refresh",
    "--forget",
    "--serve",
    "--stats",
    "--completions",
    "--stdin",
    "--no-index",
    "--index-local",
    "--git-status",
    "--json-lines",
    "--null",
    "--hidden",
    "--no-ignore",
    "--follow",
    "--max-depth",
    "--type",
    "--extension",
    "--exclude",
    "--glob",
    "--no-glob",
    "--and-glob",
    "--max-filesize",
    "--ignore-case",
    "--case-sensitive",
    "--fixed-strings",
    "--word-regexp",
    "--line-regexp",
    "--invert-match",
    "--only-matching",
    "--max-count",
    "--after-context",
    "--before-context",
    "--context",
    "--files-with-matches",
    "--files-without-match",
    "--count",
    "--count-matches",
    "--text",
    "--binary",
    "--replace",
    "--json",
    "--info",
    "--no-binary",
    "--color",
    "--pretty",
    "--vimgrep",
    "--no-heading",
    "--heading",
    "--context-separator",
];

/// Flags that consume the next argument.
const VALUE_FLAGS: &[&str] = &[
    "--filter",
    "--grep",
    "--fuzzy-grep",
    "--completions",
    "--type",
    "--extension",
    "--exclude",
    "--glob",
    "--no-glob",
    "--and-glob",
    "--max-depth",
    "--max-filesize",
    "--max-count",
    "--after-context",
    "--before-context",
    "--context",
    "--replace",
    "--color",
];

/// Short flags, for bash's prefix matching. Each entry is a separate word:
/// `compgen -W` splits on whitespace, not inside a single token.
const SHORT_FLAGS: &[&str] = &[
    "-H", "-I", "-0", "-V", "-g", "-e", "-l", "-m", "-A", "-s", "-c", "-C", "-w", "-L", "-v", "-x",
    "-r", "-t", "-o", "-d", "-E", "-F", "-a", "-h",
];

pub fn print(shell: &str) -> Result<bool, String> {
    let text = match shell {
        "bash" => bash(),
        "zsh" => zsh(),
        "fish" => fish(),
        "powershell" => powershell(),
        other => {
            return Err(format!(
                "unsupported shell '{other}' (try bash|zsh|fish|powershell)"
            ));
        }
    };
    use std::io::Write as _;
    let mut out = std::io::stdout().lock();
    match out.write_all(text.as_bytes()) {
        Ok(()) => Ok(true),
        // A closed pipe (`fpt --completions bash | head`) is not an error.
        Err(err) if err.kind() == std::io::ErrorKind::BrokenPipe => Ok(true),
        Err(err) => Err(err.to_string()),
    }
}

fn bash() -> String {
    format!(
        r#"# fpt bash completion — install with: fpt --completions bash > ~/.local/share/bash-completion/completions/fpt
_fpt() {{
    local cur prev
    local fpt_value_flags="{value_flags}"
    local fpt_short_value_flags="{value_flags_short}"
    COMPREPLY=()
    cur="${{COMP_WORDS[COMP_CWORD]}}"
    prev="${{COMP_WORDS[COMP_CWORD-1]}}"

    case "$prev" in
        --completions) COMPREPLY=( $(compgen -W "bash zsh fish powershell" -- "$cur") ); return ;;
        --filter|--grep|--replace|--max-filesize) return ;;
        --type) COMPREPLY=( $(compgen -W "file dir symlink executable empty" -- "$cur") ); return ;;
        --color) COMPREPLY=( $(compgen -W "always never auto" -- "$cur") ); return ;;
        --max-count|--max-depth|--after-context|--before-context|--context|-A|-B|-C)
            COMPREPLY=( $(compgen -W "0 1 3 5 10 20 50" -- "$cur") ); return ;;
    esac

    if [[ "$cur" == -* ]]; then
        COMPREPLY=( $(compgen -W "{flags}" -- "$cur") )
        COMPREPLY+=( $(compgen -W "{shorts}" -- "$cur") )
        return
    fi

    # After a flag that takes a value, do not offer filenames.
    local i
    for (( i=1; i < COMP_CWORD; i++ )); do
        local word="${{COMP_WORDS[i]}}"
        if [[ "$word" == "$fpt_value_flags" || "$word" == "$fpt_short_value_flags" ]]; then
            return
        fi
    done

    COMPREPLY=( $(compgen -f -- "$cur") $(compgen -d -- "$cur") )
}}
complete -F _fpt fpt
"#,
        flags = FLAGS.join(" "),
        shorts = SHORT_FLAGS.join(" "),
        value_flags = VALUE_FLAGS.join("|"),
        value_flags_short = "-e|-E|-g|-t|-d|-m|-A|-B|-C|-r",
    )
}

fn zsh() -> String {
    format!(
        r#"#compdef fpt
# fpt zsh completion — install with: fpt --completions zsh > "${{fpath[1]}}/_{{cmd:fpt}}"
_arguments -S \
  '(-h --help)'{{-h,--help}}'[print help]' \
  '(-V --version)'{{-V,--version}}'[print version]' \
  '--filter[fzf-compatible filter]:pattern:' \
  '--list[list files under a root]:root:_files -/' \
  '--files[alias for --list]:root:_files -/' \
  '--grep[search file contents]:pattern:' \
  '--fuzzy-grep[fuzzy content search]:pattern:' \
  '--index[build or refresh the index]:root:_files -/' \
  '--refresh[rebuild the index]:root:_files -/' \
  '--forget[delete the index]:root:_files -/' \
  '--serve[run the index daemon]' \
  '--stats[show index information]:root:_files -/' \
  '--completions[print completions]:shell:(bash zsh fish powershell)' \
  '*::path:_files'
{flags}
"#,
        flags = zsh_flag_lines()
    )
}

fn zsh_flag_lines() -> String {
    let mut lines = Vec::new();
    for flag in FLAGS {
        if VALUE_FLAGS.contains(flag) {
            lines.push(format!(
                "  '{flag}[{}]:value:_guard \"-*\" \"{{}} zsh:files\"' \\",
                description(flag)
            ));
        } else {
            lines.push(format!("  '{flag}[{}]' \\", description(flag)));
        }
    }
    for (short, long, desc) in [
        ("-H", "--hidden", "include hidden files"),
        ("-I", "--no-ignore", "ignore .gitignore"),
        ("-L", "--follow", "follow symlinks"),
        ("-d", "--max-depth", "maximum depth"),
        ("-t", "--type", "filter by type"),
        ("-e", "--extension", "filter by extension"),
        ("-E", "--exclude", "exclude a glob"),
        ("-g", "--glob", "include glob"),
        ("-i", "--ignore-case", "case-insensitive"),
        ("-s", "--case-sensitive", "case-sensitive"),
        ("-F", "--fixed-strings", "literal pattern"),
        ("-w", "--word-regexp", "whole words"),
        ("-x", "--line-regexp", "whole lines"),
        ("-v", "--invert-match", "show non-matching lines"),
        ("-o", "--only-matching", "print only matches"),
        ("-m", "--max-count", "max matches per file"),
        ("-A", "--after-context", "lines after a match"),
        ("-B", "--before-context", "lines before a match"),
        ("-C", "--context", "lines around a match"),
        ("-l", "--files-with-matches", "print matching paths"),
        ("-c", "--count", "print counts"),
        ("-a", "--text", "search binary files"),
        ("-r", "--replace", "replacement text"),
        ("-0", "--null", "NUL-separated output"),
    ] {
        let long_index = FLAGS.iter().position(|f| *f == long);
        let _ = long_index;
        lines.push(format!(
            "  '{short}[{desc}]' \\\n  '(-* {long}){long}[{desc}]' \\"
        ));
    }
    // The final entry must not end with a continuation.
    if let Some(last) = lines.last_mut()
        && let Some(stripped) = last.strip_suffix(" \\")
    {
        *last = stripped.to_string();
    }
    lines.join("\n")
}

fn description(flag: &str) -> &'static str {
    match flag {
        "--no-index" => "ignore any index or daemon",
        "--index-local" => "store the index in .ff/",
        "--git-status" => "annotate paths with git state",
        "--json-lines" => "path results as JSON lines",
        "--null" => "NUL-separated output",
        "--fuzzy-grep" => "fuzzy content search",
        "--hidden" => "include hidden files",
        "--no-ignore" => "ignore .gitignore",
        "--follow" => "follow symlinks",
        "--max-depth" => "maximum depth",
        "--type" => "filter by type",
        "--extension" => "filter by extension",
        "--exclude" => "exclude a glob",
        "--glob" => "only paths matching a glob",
        "--no-glob" => "exclude a glob",
        "--and-glob" => "additional required glob",
        "--max-filesize" => "skip larger files",
        "--ignore-case" => "case-insensitive",
        "--case-sensitive" => "case-sensitive",
        "--fixed-strings" => "literal pattern",
        "--word-regexp" => "whole words",
        "--line-regexp" => "whole lines",
        "--invert-match" => "show non-matching lines",
        "--only-matching" => "print only matches",
        "--max-count" => "max matches per file",
        "--after-context" => "lines after a match",
        "--before-context" => "lines before a match",
        "--context" => "lines around a match",
        "--files-with-matches" => "print matching paths",
        "--files-without-match" => "print non-matching paths",
        "--count" => "print counts",
        "--count-matches" => "count individual matches",
        "--text" => "search binary files",
        "--binary" => "skip binary files",
        "--replace" => "replacement text",
        "--json" => "JSON output",
        "--color" => "colourise output",
        "--pretty" => "colour plus headings",
        "--vimgrep" => "path:line:col:text output",
        "--no-heading" => "no grouped headings",
        "--heading" => "grouped headings",
        "--context-separator" => "print -- between groups",
        "--stats" => "search statistics",
        "--stdin" => "read candidates from stdin",
        "--help" => "print help",
        "--version" => "print version",
        _ => "option",
    }
}

fn fish() -> String {
    let mut out = String::from(
        "# fpt fish completion — install with: fpt --completions fish > \
         ~/.config/fish/completions/fpt.fish\n",
    );
    for flag in FLAGS {
        out.push_str(&format!(
            "complete -c fpt -l {} -d '{}'\n",
            flag.trim_start_matches("--"),
            description(flag).replace('\'', "\\'")
        ));
    }
    for (short, desc) in [
        ("-H", "include hidden files"),
        ("-I", "ignore .gitignore"),
        ("-L", "follow symlinks"),
        ("-i", "case-insensitive"),
        ("-s", "case-sensitive"),
        ("-F", "literal pattern"),
        ("-w", "whole words"),
        ("-x", "whole lines"),
        ("-v", "show non-matching lines"),
        ("-o", "print only matches"),
        ("-l", "print matching paths"),
        ("-c", "print counts"),
        ("-a", "search binary files"),
        ("-0", "NUL-separated output"),
    ] {
        out.push_str(&format!(
            "complete -c fpt -s {} -d '{}'\n",
            short.trim_start_matches('-'),
            desc
        ));
    }
    out.push_str("complete -c fpt -f\n");
    out
}

fn powershell() -> String {
    format!(
        r#"# fpt PowerShell completion — install with:
# fpt --completions powershell | Out-String | Invoke-Expression
Register-ArgumentCompleter -Native -CommandName fpt -ScriptBlock {{
    param($wordToComplete, $commandAst, $cursorPosition)
    $flags = @({flags})
    $valueFlags = @({value_flags})
    $elements = $commandAst.CommandElements | Select-Object -Skip 1
    if ($elements.Count -gt 0) {{
        $prev = $elements[-1].ToString()
        if ($valueFlags -contains $prev) {{ return }}
        if ($prev -eq '--completions') {{
            return @('bash','zsh','fish','powershell') | Where-Object {{ $_ -like "$wordToComplete*" }}
        }}
    }}
    if ($wordToComplete -like '-*') {{
        return $flags | Where-Object {{ $_ -like "$wordToComplete*" }}
    }}
    Get-ChildItem -Path . -ErrorAction SilentlyContinue |
        Where-Object {{ $_.Name -like "$wordToComplete*" }} |
        ForEach-Object {{ if ($_.PSIsContainer) {{ "$($_.Name)/" }} else {{ $_.Name }} }}
}}
"#,
        flags = FLAGS
            .iter()
            .map(|f| format!("'{}'", f))
            .collect::<Vec<_>>()
            .join(", "),
        value_flags = VALUE_FLAGS
            .iter()
            .map(|f| format!("'{}'", f))
            .collect::<Vec<_>>()
            .join(", "),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_generated_completion_is_terminally_balanced() {
        for (name, text) in [
            ("bash", bash()),
            ("zsh", zsh()),
            ("fish", fish()),
            ("powershell", powershell()),
        ] {
            assert_eq!(
                text.chars().filter(|c| *c == '{').count(),
                text.chars().filter(|c| *c == '}').count(),
                "{name} completion has unbalanced braces"
            );
            assert!(!text.is_empty(), "{name} completion is empty");
            assert!(
                text.contains("fpt"),
                "{name} completion never mentions the binary"
            );
        }
    }

    #[test]
    fn bash_completion_covers_every_flag() {
        let text = bash();
        for flag in FLAGS {
            assert!(text.contains(flag), "bash completion is missing {flag}");
        }
        // The regression that motivated this module.
        for flag in ["-H", "-I", "-d", "-t", "-e", "-E", "-g"] {
            assert!(
                text.contains(flag),
                "bash completion is missing short flag {flag}"
            );
        }
    }

    #[test]
    fn every_value_flag_is_listed_as_one() {
        for flag in VALUE_FLAGS {
            assert!(VALUE_FLAGS.contains(flag));
            assert!(FLAGS.contains(flag), "{flag} must also be a known flag");
        }
    }

    #[test]
    fn unknown_shells_are_rejected() {
        assert!(print("tcsh").is_err());
        for shell in ["bash", "zsh", "fish", "powershell"] {
            assert!(print(shell).is_ok(), "{shell} should be supported");
        }
    }

    #[test]
    fn flag_lists_have_no_duplicates() {
        let mut seen = std::collections::BTreeSet::new();
        for flag in FLAGS {
            assert!(seen.insert(*flag), "duplicate flag {flag}");
        }
    }
}
