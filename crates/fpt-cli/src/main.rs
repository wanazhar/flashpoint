use std::io::{self, BufWriter, IsTerminal, Read, Write};
use std::path::Path;
use std::process::ExitCode;

use fpt_core::paths::PathSource;
use fpt_core::walk::{FileType, WalkConfig};
use lexopt::prelude::*;

const HELP: &str = "\
fpt — indexed fuzzy file finder and content search

USAGE:
    fpt                        interactive TUI (type to filter, Enter to print)
    fpt PATTERN                print ranked matches (uses the index when present)
    fpt --filter PATTERN       like `fpt PATTERN`, but reads candidates from stdin
    fpt --list [ROOT]          print every searchable file path under ROOT
    fpt --grep PATTERN         search file contents (uses the content index when present)
    fpt --fuzzy-grep PATTERN   fuzzy content search (time-budgeted, nucleo-scored lines)
    fpt --index [ROOT]         build or refresh the index for ROOT (default: cwd)
    fpt --refresh [ROOT]       rebuild the index for ROOT
    fpt --serve                run the background index daemon (watches + Unix socket)
    fpt --completions SHELL    print shell completions (bash|zsh|fish)

OPTIONS:
    --stdin                   read the candidate list from stdin (with --filter)
    --no-index                ignore any existing index / daemon
    --index-local             store indexes in <root>/.fpt/ instead of XDG cache
    --git-status              show git status suffixes (M=modified, S=staged, ?=untracked)
    -H, --hidden              include hidden files and directories
    -I, --no-ignore           don't respect .gitignore and ignore files
    -d, --max-depth DEPTH     maximum directory depth to traverse
    -t, --type TYPE           filter by type (file, dir, symlink, executable, empty)
    -e, --extension EXT       filter by file extension (e.g., .rs, .toml)
    -E, --exclude PATTERN     exclude matching paths (glob pattern)
    -h, --help                print help
    -V, --version             print version
";

#[derive(Debug)]
enum Mode {
    Interactive { query: Option<String> },
    Filter(String),
    List { root: Option<String> },
    Grep(String),
    FuzzyGrep(String),
    Index { root: Option<String> },
    Serve,
    Completions(String),
}

#[derive(Debug)]
struct Options {
    mode: Mode,
    stdin: bool,
    no_index: bool,
    index_local: bool,
    git_status: bool,
    walk_config: WalkConfig,
    max_file_size: Option<u64>,
}

enum ParseResult {
    Help,
    Version,
    Run(Options),
}

fn main() -> ExitCode {
    let opts = match parse() {
        Ok(ParseResult::Help) => {
            print!("{HELP}");
            return ExitCode::SUCCESS;
        }
        Ok(ParseResult::Version) => {
            println!("fpt {}", fpt_core::VERSION);
            return ExitCode::SUCCESS;
        }
        Ok(ParseResult::Run(opts)) => opts,
        Err(err) => {
            eprintln!("fpt: {err}");
            eprintln!("Try 'fpt --help' for more information.");
            return ExitCode::from(2);
        }
    };

    if opts.index_local {
        fpt_core::index::set_index_local(true);
    }

    let result = match &opts.mode {
        Mode::Filter(pattern) => run_filter(pattern, &opts),
        Mode::Interactive { query: Some(query) } => {
            search_cwd(query, opts.no_index, opts.git_status, &opts.walk_config)
        }
        Mode::List { root } => run_list(root.as_deref().unwrap_or("."), &opts.walk_config),
        Mode::Index { root } => run_index(root.as_deref().unwrap_or(".")),
        Mode::Interactive { query: None } => {
            if !io::stdin().is_terminal() {
                let input = match read_stdin() {
                    Ok(v) => v,
                    Err(err) => {
                        eprintln!("fpt: {err}");
                        return ExitCode::from(2);
                    }
                };
                let paths = fpt_core::paths::Paths::from_lines(input);
                let ranked = fpt_core::matcher::rank_parallel(&paths, "");
                match print_ranked(&paths, &ranked) {
                    Ok(()) => return ExitCode::SUCCESS,
                    Err(err) => {
                        eprintln!("fpt: {err}");
                        return ExitCode::from(2);
                    }
                }
            }
            tui::run_tui(None, opts.no_index)
        }
        Mode::Grep(pattern) => run_grep(pattern, &opts),
        Mode::FuzzyGrep(pattern) => run_fuzzy_grep(pattern, &opts),
        Mode::Serve => run_serve(&opts),
        Mode::Completions(shell) => print_completions(shell),
    };

    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("fpt: {err}");
            ExitCode::from(2)
        }
    }
}

fn run_list(root: &str, walk_config: &WalkConfig) -> Result<(), String> {
    let root = Path::new(root);
    if !root.is_dir() {
        return Err(format!("{}: not a directory", root.display()));
    }
    let paths = fpt_core::walk::collect_files_with_config(root, walk_config);
    write_all_paths(&paths)
}

fn run_index(root: &str) -> Result<(), String> {
    let root = Path::new(root);
    if !root.is_dir() {
        return Err(format!("{}: not a directory", root.display()));
    }
    let dest = fpt_core::index::index_path_for(root).map_err(|err| err.to_string())?;
    let stats = fpt_core::index::build(root, &dest).map_err(|err| err.to_string())?;
    println!(
        "fpt: indexed {} files, {:.1} MiB of paths, in {:.2?}",
        stats.files,
        stats.arena_bytes as f64 / (1024.0 * 1024.0),
        stats.elapsed
    );

    let index = fpt_core::index::Index::open(&dest, root).map_err(|err| err.to_string())?;
    let content_dest = fpt_core::content::index_path_for(root).map_err(|err| err.to_string())?;
    let content = fpt_core::content::build(&index, &content_dest).map_err(|err| err.to_string())?;
    println!(
        "fpt: content index: {} files indexed, {} live, {} trigrams, {:.1} MiB postings, in {:.2?} -> {}",
        content.indexed,
        content.live,
        content.keys,
        content.postings_bytes as f64 / (1024.0 * 1024.0),
        content.elapsed,
        content_dest.display()
    );
    Ok(())
}

fn run_grep(pattern: &str, opts: &Options) -> Result<(), String> {
    let max_file_size = max_file_size(opts);
    if pattern.is_empty() {
        return Err("empty pattern".to_string());
    }
    if pattern.contains('\n') {
        return Err("patterns cannot contain newlines".to_string());
    }
    let mut timing = Timing::new();
    let cwd = std::env::current_dir().map_err(|err| err.to_string())?;

    if !opts.no_index {
        let paths_file = fpt_core::index::index_path_for(&cwd);
        let content_file = fpt_core::content::index_path_for(&cwd);
        if let (Ok(paths_file), Ok(content_file)) = (paths_file, content_file) {
            if let (Ok(index), Ok(content)) = (
                fpt_core::index::Index::open(&paths_file, &cwd),
                fpt_core::content::ContentIndex::open(&content_file, &cwd),
            ) {
                timing.mark("index load");
                let candidates = content.candidates(pattern, index.len());
                timing.mark(&format!("candidates ({} files)", candidates.len()));
                let hits = fpt_core::content::grep(
                    &index,
                    index.root(),
                    &candidates,
                    pattern,
                    max_file_size,
                );
                timing.mark(&format!("verify ({} hits)", hits.len()));
                let result = print_hits(&index, &hits);
                timing.mark("print");
                return result;
            }
        }
    }

    let paths = fpt_core::walk::collect_files_relative(&cwd);
    timing.mark("walk");
    let candidates: Vec<u32> = (0..paths.len() as u32).collect();
    let hits = fpt_core::content::grep(&paths, &cwd, &candidates, pattern, max_file_size);
    timing.mark(&format!("verify ({} hits)", hits.len()));
    let result = print_hits(&paths, &hits);
    timing.mark("print");
    result
}

fn run_fuzzy_grep(pattern: &str, opts: &Options) -> Result<(), String> {
    if pattern.is_empty() {
        return Err("empty pattern".to_string());
    }
    if pattern.contains('\n') {
        return Err("patterns cannot contain newlines".to_string());
    }
    let mut timing = Timing::new();
    let cwd = std::env::current_dir().map_err(|err| err.to_string())?;
    let budget = std::time::Duration::from_millis(250);
    let limit = 200;
    let skeleton = fpt_core::content::fuzzy_skeleton(pattern);

    if !opts.no_index {
        let paths_file = fpt_core::index::index_path_for(&cwd);
        let content_file = fpt_core::content::index_path_for(&cwd);
        if let (Ok(paths_file), Ok(content_file)) = (paths_file, content_file) {
            if let (Ok(index), Ok(content)) = (
                fpt_core::index::Index::open(&paths_file, &cwd),
                fpt_core::content::ContentIndex::open(&content_file, &cwd),
            ) {
                timing.mark("index load");
                let candidates = fuzzy_candidates(&content, index.len(), &skeleton);
                timing.mark(&format!("candidates ({} files)", candidates.len()));
                let hits = fpt_core::content::fuzzy_grep(
                    &index,
                    index.root(),
                    &candidates,
                    pattern,
                    budget,
                    limit,
                );
                timing.mark(&format!("fuzzy ({} hits)", hits.len()));
                let result = print_hits(&index, &hits);
                timing.mark("print");
                return result;
            }
        }
    }

    let paths = fpt_core::walk::collect_files_relative(&cwd);
    timing.mark("walk");
    let candidates: Vec<u32> = (0..paths.len() as u32).collect();
    let hits = fpt_core::content::fuzzy_grep(&paths, &cwd, &candidates, pattern, budget, limit);
    timing.mark(&format!("fuzzy ({} hits)", hits.len()));
    let result = print_hits(&paths, &hits);
    timing.mark("print");
    result
}

/// Per-file byte ceiling for content search; `None` means the built-in cap.
fn max_file_size(opts: &Options) -> u64 {
    opts.max_file_size
        .unwrap_or(fpt_core::content::MAX_FILE_SIZE)
}

fn fuzzy_candidates(
    content: &fpt_core::content::ContentIndex,
    total: usize,
    skeleton: &[String],
) -> Vec<u32> {
    if skeleton.is_empty() {
        return (0..total as u32).collect();
    }
    let mut lists: Vec<Vec<u32>> = skeleton
        .iter()
        .map(|lit| content.candidates(lit, total))
        .collect();
    lists.sort_by_key(Vec::len);
    let mut result = lists.remove(0);
    for list in &lists {
        result.retain(|id| list.binary_search(id).is_ok());
        if result.is_empty() {
            break;
        }
    }
    result
}

fn print_completions(shell: &str) -> Result<(), String> {
    match shell {
        "bash" => print!(
            r#"_ff() {{
  local cur prev
  COMPREPLY=()
  cur="${{COMP_WORDS[COMP_CWORD]}}"
  prev="${{COMP_WORDS[COMP_CWORD-1]}}"
  local opts="--help --version --filter --list --grep --fuzzy-grep --index --refresh --serve --completions --stdin --no-index --index-local --git-status"
  case "$prev" in
    --completions) COMPREPLY=( $(compgen -W "bash zsh fish" -- "$cur") ); return ;;
    --filter|--grep|--fuzzy-grep) return ;;
  esac
  if [[ "$cur" == -* ]]; then
    COMPREPLY=( $(compgen -W "$opts" -- "$cur") )
  else
    COMPREPLY=( $(compgen -f -- "$cur") )
  fi
}}
complete -F _ff fpt
"#
        ),
        "zsh" => print!(
            r#"#compdef fpt
_arguments -s \
  '(-h --help)'{{-h,--help}}'[print help]' \
  '(-V --version)'{{-V,--version}}'[print version]' \
  '--filter[fzf-compatible filter]:pattern:' \
  '--list[list files]:root:_files -/' \
  '--grep[literal content search]:pattern:' \
  '--fuzzy-grep[fuzzy content search]:pattern:' \
  '--index[build index]:root:_files -/' \
  '--refresh[rebuild index]:root:_files -/' \
  '--serve[run index daemon]' \
  '--completions[print completions]:shell:(bash zsh fish)' \
  '--stdin[read candidates from stdin]' \
  '--no-index[ignore index/daemon]' \
  '--index-local[store index in .fpt/]' \
  '--git-status[show git status suffixes]' \
  '*:path:_files'
"#
        ),
        "fish" => print!(
            r#"complete -c fpt -f
complete -c fpt -s h -l help -d 'print help'
complete -c fpt -s V -l version -d 'print version'
complete -c fpt -l filter -r -d 'fzf-compatible filter'
complete -c fpt -l list -r -d 'list files'
complete -c fpt -l grep -r -d 'literal content search'
complete -c fpt -l fuzzy-grep -r -d 'fuzzy content search'
complete -c fpt -l index -r -d 'build index'
complete -c fpt -l refresh -r -d 'rebuild index'
complete -c fpt -l serve -d 'run index daemon'
complete -c fpt -l completions -r -a 'bash zsh fish' -d 'print completions'
complete -c fpt -l stdin -d 'read candidates from stdin'
complete -c fpt -l no-index -d 'ignore index/daemon'
complete -c fpt -l index-local -d 'store index in .fpt/'
complete -c fpt -l git-status -d 'show git status suffixes'
"#
        ),
        other => return Err(format!("unsupported shell '{other}' (try bash|zsh|fish)")),
    }
    Ok(())
}

fn print_hits<S: fpt_core::paths::PathSource>(
    source: &S,
    hits: &[fpt_core::content::GrepHit],
) -> Result<(), String> {
    let mut out = BufWriter::with_capacity(512 * 1024, io::stdout().lock());
    for hit in hits {
        out.write_all(source.get(hit.file as usize))
            .map_err(|err| err.to_string())?;
        write!(out, ":{}:", hit.line).map_err(|err| err.to_string())?;
        out.write_all(&hit.text).map_err(|err| err.to_string())?;
        out.write_all(b"\n").map_err(|err| err.to_string())?;
    }
    out.flush().map_err(|err| err.to_string())
}

fn run_filter(pattern: &str, opts: &Options) -> Result<(), String> {
    if opts.stdin || !io::stdin().is_terminal() {
        let mut timing = Timing::new();
        let input = read_stdin()?;
        timing.mark("stdin read");
        let paths = fpt_core::paths::Paths::from_lines(input);
        timing.mark("stdin parse");
        let ranked = fpt_core::matcher::rank_parallel(&paths, pattern);
        timing.mark(&format!("rank ({} hits)", ranked.len()));
        let result = print_ranked(&paths, &ranked);
        timing.mark("print");
        result
    } else {
        search_cwd(pattern, opts.no_index, opts.git_status, &opts.walk_config)
    }
}

fn search_cwd(
    query: &str,
    no_index: bool,
    git_status: bool,
    walk_config: &WalkConfig,
) -> Result<(), String> {
    let mut timing = Timing::new();
    let cwd = std::env::current_dir().map_err(|err| err.to_string())?;

    // Warm resident lane: prefer a live daemon when one is serving this root.
    if !no_index {
        if let Some(paths) = fpt_core::daemon::query(&cwd, query, 0) {
            timing.mark(&format!("daemon ({} hits)", paths.len()));
            if git_status {
                let path_vecs: Vec<Vec<u8>> =
                    (0..paths.len()).map(|i| paths.get(i).to_vec()).collect();
                let statuses = fpt_core::git::batch_status(&cwd, &path_vecs);
                let mut out = BufWriter::with_capacity(512 * 1024, io::stdout().lock());
                for (path, status) in path_vecs.iter().zip(statuses.iter()) {
                    out.write_all(path).map_err(|err| err.to_string())?;
                    let suffix = status.suffix();
                    if !suffix.is_empty() {
                        out.write_all(b" ").map_err(|err| err.to_string())?;
                        out.write_all(suffix.as_bytes())
                            .map_err(|err| err.to_string())?;
                    }
                    out.write_all(b"\n").map_err(|err| err.to_string())?;
                }
                out.flush().map_err(|err| err.to_string())?;
            } else {
                write_all_paths(&paths)?;
            }
            timing.mark("print");
            return Ok(());
        }
    }

    if !no_index {
        if let Ok(index_file) = fpt_core::index::index_path_for(&cwd) {
            if let Ok(index) = fpt_core::index::Index::open(&index_file, &cwd) {
                timing.mark("index load");
                if fpt_core::daemon::index_looks_stale(index.root(), index.built_at()) {
                    maybe_spawn_refresh(&cwd);
                }
                let frecency = fpt_core::frecency::FrecencyStore::load_for(&cwd);
                let ranked = fpt_core::matcher::rank_parallel_with_boost(&index, query, |i| {
                    frecency.boost(index.get(i))
                });
                timing.mark(&format!("rank ({} hits)", ranked.len()));
                let result = if git_status {
                    print_ranked_with_status(&index, &ranked, &cwd)
                } else {
                    print_ranked(&index, &ranked)
                };
                timing.mark("print");
                return result;
            }
        }
    }
    let paths = fpt_core::walk::collect_files_with_config(&cwd, walk_config);
    timing.mark("walk");
    let frecency = fpt_core::frecency::FrecencyStore::load_for(&cwd);
    let ranked = fpt_core::matcher::rank_parallel_with_boost(&paths, query, |i| {
        frecency.boost(paths.get(i))
    });
    timing.mark(&format!("rank ({} hits)", ranked.len()));
    let result = if git_status {
        print_ranked_with_status(&paths, &ranked, &cwd)
    } else {
        print_ranked(&paths, &ranked)
    };
    timing.mark("print");
    result
}

fn maybe_spawn_refresh(root: &Path) {
    // Detached best-effort refresh so interactive/query latency stays low.
    let root = root.to_path_buf();
    let _ = std::thread::Builder::new()
        .name("fpt-refresh".into())
        .spawn(move || {
            if let Ok(dest) = fpt_core::index::index_path_for(&root) {
                let _ = fpt_core::index::build(&root, &dest);
            }
        });
}

fn print_ranked<S: fpt_core::paths::PathSource>(
    source: &S,
    ranked: &[fpt_core::matcher::Ranked],
) -> Result<(), String> {
    let mut out = BufWriter::with_capacity(512 * 1024, io::stdout().lock());
    for hit in ranked {
        out.write_all(source.get(hit.index as usize))
            .map_err(|err| err.to_string())?;
        out.write_all(b"\n").map_err(|err| err.to_string())?;
    }
    out.flush().map_err(|err| err.to_string())
}

fn print_ranked_with_status<S: fpt_core::paths::PathSource>(
    source: &S,
    ranked: &[fpt_core::matcher::Ranked],
    root: &Path,
) -> Result<(), String> {
    let mut out = BufWriter::with_capacity(512 * 1024, io::stdout().lock());
    let paths: Vec<Vec<u8>> = ranked
        .iter()
        .map(|hit| source.get(hit.index as usize).to_vec())
        .collect();
    let statuses = fpt_core::git::batch_status(root, &paths);
    for (path, status) in paths.iter().zip(statuses.iter()) {
        out.write_all(path).map_err(|err| err.to_string())?;
        let suffix = status.suffix();
        if !suffix.is_empty() {
            out.write_all(b" ").map_err(|err| err.to_string())?;
            out.write_all(suffix.as_bytes())
                .map_err(|err| err.to_string())?;
        }
        out.write_all(b"\n").map_err(|err| err.to_string())?;
    }
    out.flush().map_err(|err| err.to_string())
}

fn write_all_paths(paths: &fpt_core::paths::Paths) -> Result<(), String> {
    let mut out = BufWriter::with_capacity(512 * 1024, io::stdout().lock());
    for index in 0..paths.len() {
        out.write_all(paths.get(index))
            .map_err(|err| err.to_string())?;
        out.write_all(b"\n").map_err(|err| err.to_string())?;
    }
    out.flush().map_err(|err| err.to_string())
}

fn read_stdin() -> Result<Vec<u8>, String> {
    // Opening /dev/stdin turns redirected files into `File`s, whose
    // `read_to_end` uses the file size as an allocation hint — one buffer, no
    // growth doubling. Pipes and terminals work through the same path.
    if let Ok(mut file) = std::fs::File::open("/dev/stdin") {
        let hint = file.metadata().map(|meta| meta.len() as usize).unwrap_or(0);
        let mut input = Vec::with_capacity(hint.max(1 << 16));
        file.read_to_end(&mut input)
            .map_err(|err| err.to_string())?;
        return Ok(input);
    }
    let mut input = Vec::new();
    io::stdin()
        .lock()
        .read_to_end(&mut input)
        .map_err(|err| err.to_string())?;
    Ok(input)
}

fn parse() -> Result<ParseResult, String> {
    let mut parser = lexopt::Parser::from_env();
    let mut mode: Option<Mode> = None;
    let mut positional: Option<String> = None;
    let mut stdin = false;
    let mut no_index = false;
    let mut index_local = false;
    let mut git_status = false;
    let mut walk_config = WalkConfig::new();
    let mut max_file_size: Option<u64> = None;

    while let Some(arg) = parser.next().map_err(|err| err.to_string())? {
        match arg {
            Short('h') | Long("help") => return Ok(ParseResult::Help),
            Short('V') | Long("version") => return Ok(ParseResult::Version),
            Long("stdin") => stdin = true,
            Long("no-index") => no_index = true,
            Long("index-local") => index_local = true,
            Long("git-status") => git_status = true,
            Long("max-filesize") => {
                let value = parser.value().map_err(|err| err.to_string())?;
                let raw = value.string().map_err(|err| err.to_string())?;
                max_file_size = Some(parse_size(&raw)?);
            }
            Short('H') | Long("hidden") => walk_config = walk_config.hidden(true),
            Short('I') | Long("no-ignore") => walk_config = walk_config.no_ignore(true),
            Short('d') | Long("max-depth") => {
                let value = parser.value().map_err(|err| err.to_string())?;
                let depth = value.string().map_err(|err| err.to_string())?;
                let depth = depth
                    .parse::<usize>()
                    .map_err(|_| "max-depth must be a number")?;
                walk_config = walk_config.max_depth(Some(depth));
            }
            Short('t') | Long("type") => {
                let value = parser.value().map_err(|err| err.to_string())?;
                let type_str = value.string().map_err(|err| err.to_string())?;
                let ft = match type_str.to_lowercase().as_str() {
                    "f" | "file" => FileType::File,
                    "d" | "dir" | "directory" => FileType::Directory,
                    "l" | "symlink" => FileType::Symlink,
                    "x" | "executable" => FileType::Executable,
                    "e" | "empty" => FileType::Empty,
                    _ => return Err(format!("unknown file type: {type_str}")),
                };
                walk_config = walk_config.file_type(ft);
            }
            Short('e') | Long("extension") => {
                let value = parser.value().map_err(|err| err.to_string())?;
                let ext = value.string().map_err(|err| err.to_string())?;
                walk_config = walk_config.add_extension(ext);
            }
            Short('E') | Long("exclude") => {
                let value = parser.value().map_err(|err| err.to_string())?;
                let pattern = value.string().map_err(|err| err.to_string())?;
                walk_config = walk_config.add_exclude(pattern);
            }
            Long("index") | Long("refresh") => set_mode(&mut mode, Mode::Index { root: None })?,
            Long("serve") => set_mode(&mut mode, Mode::Serve)?,
            Long("list") => set_mode(&mut mode, Mode::List { root: None })?,
            Short('g') | Long("grep") => {
                let value = parser.value().map_err(|err| err.to_string())?;
                set_mode(
                    &mut mode,
                    Mode::Grep(value.string().map_err(|err| err.to_string())?),
                )?;
            }
            Long("fuzzy-grep") => {
                let value = parser.value().map_err(|err| err.to_string())?;
                set_mode(
                    &mut mode,
                    Mode::FuzzyGrep(value.string().map_err(|err| err.to_string())?),
                )?;
            }
            Long("completions") => {
                let value = parser.value().map_err(|err| err.to_string())?;
                set_mode(
                    &mut mode,
                    Mode::Completions(value.string().map_err(|err| err.to_string())?),
                )?;
            }
            Long("filter") => {
                let value = parser.value().map_err(|err| err.to_string())?;
                set_mode(
                    &mut mode,
                    Mode::Filter(value.string().map_err(|err| err.to_string())?),
                )?;
            }
            Value(value) if positional.is_none() => {
                positional = Some(value.string().map_err(|err| err.to_string())?);
            }
            other => return Err(other.unexpected().to_string()),
        }
    }

    // Validate globs up front. Silently dropping a user's `-E` pattern is the
    // exact failure mode the glob rewrite was meant to eliminate.
    fpt_core::walk::WalkConfig {
        exclude: walk_config.exclude.clone(),
        include: walk_config.include.clone(),
        ..WalkConfig::new()
    }
    .validate()?;

    let mode = match mode {
        Some(Mode::List { .. }) => Mode::List {
            root: positional.take(),
        },
        Some(Mode::Index { .. }) => Mode::Index {
            root: positional.take(),
        },
        Some(mode) => {
            if let Some(arg) = positional {
                return Err(format!("unexpected argument '{arg}'"));
            }
            mode
        }
        None => Mode::Interactive { query: positional },
    };
    Ok(ParseResult::Run(Options {
        mode,
        stdin,
        no_index,
        index_local,
        git_status,
        walk_config,
        max_file_size,
    }))
}

/// Parse a human byte size: plain bytes, or a `K`/`M`/`G` suffix (also `KiB`,
/// `KB`, …). Accepts the same spellings as `rg --max-filesize`.
fn parse_size(raw: &str) -> Result<u64, String> {
    let trimmed = raw.trim();
    let split = trimmed
        .find(|c: char| !c.is_ascii_digit() && c != '.')
        .unwrap_or(trimmed.len());
    let (number, suffix) = trimmed.split_at(split);
    let value: f64 = number
        .parse()
        .map_err(|_| format!("invalid size '{raw}'"))?;
    if value < 0.0 {
        return Err(format!("invalid size '{raw}'"));
    }
    let unit = suffix.trim().to_ascii_lowercase();
    let multiplier: f64 = match unit.as_str() {
        "" | "b" => 1.0,
        "k" | "kb" | "kib" => 1024.0,
        "m" | "mb" | "mib" => 1024.0 * 1024.0,
        "g" | "gb" | "gib" => 1024.0 * 1024.0 * 1024.0,
        "t" | "tb" | "tib" => 1024f64.powi(4),
        _ => return Err(format!("unknown size suffix in '{raw}'")),
    };
    Ok((value * multiplier) as u64)
}

fn set_mode(slot: &mut Option<Mode>, mode: Mode) -> Result<(), String> {
    if slot.is_some() {
        return Err("only one mode can be used at a time".to_string());
    }
    *slot = Some(mode);
    Ok(())
}

fn run_serve(_opts: &Options) -> Result<(), String> {
    let cwd = std::env::current_dir().map_err(|e| e.to_string())?;
    let cwd = cwd.canonicalize().map_err(|e| e.to_string())?;
    let idx = daemon::ensure_index(&cwd)?;
    let socket = fpt_core::daemon::socket_path(&cwd).map_err(|e| e.to_string())?;
    let d = daemon::Daemon::new(cwd, idx);
    d.run(&socket)
}

/// Phase timings on stderr when `FPT_TIMING=1` is set.
struct Timing {
    enabled: bool,
    last: std::time::Instant,
}

impl Timing {
    fn new() -> Self {
        Self {
            enabled: std::env::var_os("FPT_TIMING").is_some(),
            last: std::time::Instant::now(),
        }
    }

    fn mark(&mut self, label: &str) {
        if self.enabled {
            let now = std::time::Instant::now();
            eprintln!("fpt timing: {label}: {:.1?}", now - self.last);
            self.last = now;
        }
    }
}
mod daemon;
mod tui;
