use std::io::{self, BufWriter, IsTerminal, Read, Write};
use std::path::Path;
use std::process::ExitCode;

use fpt_core::paths::PathSource;
use fpt_core::search::{BinaryMode, ColorChoice, GrepOptions, Searcher, Stats};
use fpt_core::walk::{FileType, WalkConfig};
use lexopt::prelude::*;

mod completions;
mod daemon;
mod output;
mod tui;

const HELP: &str = "\
fpt — indexed fuzzy file finder and content search

USAGE:
    fpt                        interactive TUI (type to filter, Enter to accept)
    fpt PATTERN                print ranked matches (uses the index when present)
    fpt --filter PATTERN       fzf-compatible filter mode; candidates on stdin
    fpt --grep [OPTIONS] PATTERN   search file contents (ripgrep-compatible)
    fpt --fuzzy-grep PATTERN   fuzzy content search (time-budgeted)
    fpt --list [ROOT]          print every searchable file path under ROOT
    fpt --files [ROOT]         alias for --list
    fpt --index [ROOT]         build or refresh the path + content index
    fpt --forget [ROOT]        delete the index for ROOT
    fpt --serve                run the index daemon (watch + Unix socket)
    fpt --info [ROOT]          index freshness and size information
    fpt --completions SHELL    print shell completions (bash|zsh|fish)

PATH OPTIONS:
    -H, --hidden              include hidden files and directories
    -I, --no-ignore           don't respect .gitignore and ignore files
    -d, --max-depth DEPTH     maximum directory depth
    -t, --type TYPE           file, dir, symlink, executable, or empty
    -e, --extension EXT       filter by extension (repeatable)
    -E, --exclude PATTERN     exclude paths matching a glob (repeatable)
    -g, --glob PATTERN        only search paths matching a glob (repeatable)
        --and-glob PATTERN    additional glob that must also match
        --no-glob PATTERN     glob to exclude
    -L, --follow              follow symlinks (path search)

OUTPUT OPTIONS:
    -0, --null                NUL-separated output (safe for xargs -0)
    -o, --only-matching       print only the matching part of the line
    -r, --replace STR         print STR in place of each match
        --vimgrep             `path:line:col:text` per match, trimmed
        --column              include the byte column
        --byte-offset         include the byte offset
        --no-filename         omit the filename prefix
        --with-filename       always include the filename prefix
        --no-heading          one line per match, no grouped headings
        --heading             group context under a filename heading
        --null-data           treat input as NUL-separated (stdin modes)

GREP OPTIONS:
    -i, --ignore-case         case-insensitive (smart-case by default)
    -s, --case-sensitive      force case-sensitive
    -F, --fixed-strings       treat the pattern as a literal string
    -w, --word-regexp         match whole words only
    -x, --line-regexp         match whole lines only
    -v, --invert-match        show non-matching lines
    -m, --max-count NUM       stop after NUM matches per file
        --max-filesize NUM    skip files larger than NUM
    -A, --after-context NUM   NUM lines after a match
    -B, --before-context NUM  NUM lines before a match
    -C, --context NUM         NUM lines around a match
    -l, --files-with-matches  print only paths that matched
        --files-without-match print only paths that did not match
    -c, --count               print `path:count` of matching lines
        --count-matches       print the number of individual matches
    -a, --text                search binary files as text
        --binary              skip binary files (default)
        --json                emit line-delimited JSON events
        --stats               print search statistics to stderr
        --color WHEN          always/never/auto colouring (default: auto)
        --pretty              colour + heading, the interactive default shape

INDEX OPTIONS:
        --no-index            ignore any existing index or daemon
        --index-local         store indexes in <root>/.ff/ instead of XDG cache
        --git-status          annotate path results with git state
        --json-lines          path results as JSON lines

    -h, --help                print this help
    -V, --version             print version
";

#[derive(Debug, Clone)]
enum Mode {
    Interactive {
        query: Option<String>,
    },
    Filter(String),
    List {
        root: Option<String>,
        json: bool,
    },
    Grep {
        pattern: Option<String>,
        root: Option<String>,
    },
    FuzzyGrep {
        pattern: Option<String>,
        root: Option<String>,
    },
    Index {
        root: Option<String>,
    },
    Forget {
        root: Option<String>,
    },
    Stats {
        root: Option<String>,
    },
    Serve,
    Completions(String),
}

#[derive(Debug, Default)]
struct Options {
    mode: Option<Mode>,
    positional: Option<String>,
    stdin: bool,
    no_index: bool,
    index_local: bool,
    git_status: bool,
    json_lines: bool,
    null_separator: bool,
    walk_config: WalkConfig,
    grep: GrepOptions,
    max_file_size: Option<u64>,
}

enum ParseResult {
    Help,
    Version,
    // Boxed so the parse result does not carry the whole option set through
    // every early-return path; `Options` is several hundred bytes.
    Run(Box<Options>),
}

/// Exit codes follow ripgrep: 0 = at least one match, 1 = none, 2 = error.
const EXIT_MATCH: u8 = 0;
const EXIT_NO_MATCH: u8 = 1;
const EXIT_ERROR: u8 = 2;

fn main() -> ExitCode {
    let opts = match parse() {
        Ok(ParseResult::Help) => {
            write_stdout(HELP);
            return ExitCode::SUCCESS;
        }
        Ok(ParseResult::Version) => {
            write_stdout(&format!("fpt {}\n", fpt_core::VERSION));
            return ExitCode::SUCCESS;
        }
        Ok(ParseResult::Run(opts)) => *opts,
        Err(err) => {
            eprintln!("fpt: {err}");
            eprintln!("Try 'fpt --help' for more information.");
            return ExitCode::from(EXIT_ERROR);
        }
    };

    if opts.index_local {
        fpt_core::index::set_index_local(true);
    }

    let result = dispatch(&opts);
    match result {
        Ok(matched) => ExitCode::from(if matched { EXIT_MATCH } else { EXIT_NO_MATCH }),
        // `fpt ... | head` closes stdout early; that is a normal end of output,
        // not an error to report (and certainly not a reason to panic).
        Err(err) if err.contains("Broken pipe") => ExitCode::from(EXIT_MATCH),
        Err(err) => {
            eprintln!("fpt: {err}");
            ExitCode::from(EXIT_ERROR)
        }
    }
}

/// Write to stdout without panicking when the reader has gone away.
fn write_stdout(text: &str) {
    let mut out = io::stdout().lock();
    let _ = out.write_all(text.as_bytes());
    let _ = out.flush();
}

fn dispatch(opts: &Options) -> Result<bool, String> {
    match opts
        .mode
        .clone()
        .unwrap_or(Mode::Interactive { query: None })
    {
        Mode::Filter(pattern) => run_filter(&pattern, opts),
        Mode::Interactive { query: Some(query) } => search_cwd(
            &query,
            opts.no_index,
            opts.git_status,
            &opts.walk_config,
            opts,
        ),
        Mode::Interactive { query: None } => {
            if !io::stdin().is_terminal() {
                let input = read_stdin()?;
                let paths = fpt_core::paths::Paths::from_lines(input);
                let ranked = fpt_core::matcher::rank_parallel(&paths, "");
                write_paths(&paths, &ranked, opts)?;
                return Ok(true);
            }
            tui::run(opts.no_index)
        }
        Mode::List { root, json } => run_list(root.as_deref(), opts, json),
        Mode::Grep { pattern, root } => run_grep(pattern.as_deref(), root.as_deref(), opts),
        Mode::FuzzyGrep { pattern, root } => {
            run_fuzzy_grep(pattern.as_deref(), root.as_deref(), opts)
        }
        Mode::Index { root } => run_index(root.as_deref().unwrap_or(".")),
        Mode::Forget { root } => run_forget(root.as_deref().unwrap_or(".")),
        Mode::Stats { root } => run_stats(root.as_deref().unwrap_or(".")),
        Mode::Serve => daemon::serve(opts),
        Mode::Completions(shell) => completions::print(&shell),
    }
}

// ---------------------------------------------------------------- path search

fn run_list(root: Option<&str>, opts: &Options, json: bool) -> Result<bool, String> {
    // With no ROOT, list the cwd relatively (`rg --files`); with an explicit
    // ROOT, keep it as a prefix (`rg --files ROOT`).
    let paths = match root {
        Some(root) => {
            let root = Path::new(root);
            if !root.is_dir() {
                return Err(format!("{}: not a directory", root.display()));
            }
            fpt_core::walk::collect_files_with_config_prefixed(root, &opts.walk_config)
        }
        None => {
            let cwd = std::env::current_dir().map_err(io_err)?;
            fpt_core::walk::collect_files_with_config(&cwd, &opts.walk_config)
        }
    };
    let mut out = BufWriter::with_capacity(512 * 1024, io::stdout().lock());
    for index in 0..paths.len() {
        if json || opts.json_lines {
            let path = String::from_utf8_lossy(paths.get(index));
            writeln!(out, "{{\"text\":{}}}", output::json_string(&path)).map_err(io_err)?;
        } else {
            out.write_all(paths.get(index)).map_err(io_err)?;
            out.write_all(if opts.null_separator { b"\0" } else { b"\n" })
                .map_err(io_err)?;
        }
    }
    out.flush().map_err(io_err)?;
    Ok(true)
}

fn run_filter(pattern: &str, opts: &Options) -> Result<bool, String> {
    if opts.stdin || !io::stdin().is_terminal() {
        let input = read_stdin()?;
        let paths = fpt_core::paths::Paths::from_lines(input);
        let ranked = fpt_core::matcher::rank_parallel(&paths, pattern);
        let found = !ranked.is_empty();
        write_paths(&paths, &ranked, opts)?;
        return Ok(found);
    }
    search_cwd(
        pattern,
        opts.no_index,
        opts.git_status,
        &opts.walk_config,
        opts,
    )
}

/// Rank `query` against the cwd, preferring a live daemon, then the on-disk
/// index, and finally a fresh walk.
fn search_cwd(
    query: &str,
    no_index: bool,
    git_status: bool,
    walk_config: &WalkConfig,
    opts: &Options,
) -> Result<bool, String> {
    let cwd = std::env::current_dir().map_err(io_err)?;

    // The daemon and on-disk index only know the default walk: they cannot
    // honour --hidden, --extension, --max-depth, --exclude and friends, and
    // answering from them would silently return the wrong set of paths.
    let use_index = !no_index && walk_config.is_default();
    if use_index {
        if let Some(response) = fpt_core::daemon::query(&cwd, query) {
            // The daemon ranked these with the same matcher, but it does not
            // track frecency (that belongs to the client's history). Re-rank
            // its matching set locally so daemon-backed and index-backed
            // queries order paths identically. The response keeps daemon order
            // for equal scores via `Paths::from_lines`' input-order tie-break.
            let paths = response.paths;
            let frecency = fpt_core::frecency::FrecencyStore::load_for(&cwd);
            let ranked = rank_daemon_paths(&paths, query, &frecency);
            return emit_paths(&paths, &ranked, &cwd, git_status, opts);
        }
        if let Ok(index_file) = fpt_core::index::index_path_for(&cwd)
            && let Ok(index) = fpt_core::index::Index::open(&index_file, &cwd)
        {
            if fpt_core::daemon::index_is_stale(&index) {
                maybe_spawn_refresh(&cwd);
            }
            let frecency = fpt_core::frecency::FrecencyStore::load_for(&cwd);
            let ranked = if frecency.is_empty() {
                fpt_core::matcher::rank_parallel(&index, query)
            } else {
                fpt_core::matcher::rank_parallel_with_boost(&index, query, |i| {
                    frecency.boost(index.get(i))
                })
            };
            return emit_paths_owned(index, &ranked, &cwd, git_status, opts);
        }
    }

    let paths = fpt_core::walk::collect_files_with_config(&cwd, walk_config);
    let frecency = fpt_core::frecency::FrecencyStore::load_for(&cwd);
    let ranked = if frecency.is_empty() {
        fpt_core::matcher::rank_parallel(&paths, query)
    } else {
        fpt_core::matcher::rank_parallel_with_boost(&paths, query, |i| frecency.boost(paths.get(i)))
    };
    emit_paths(&paths, &ranked, &cwd, git_status, opts)
}

/// Order a daemon's matching paths locally.
///
/// With no frecency history the daemon's order is already final. Otherwise the
/// set is re-ranked with the client's boosts; the response's input order is the
/// tie-break (`Paths::from_lines`), so equal scores stay exactly as the daemon
/// returned them.
fn rank_daemon_paths(
    paths: &fpt_core::paths::Paths,
    query: &str,
    frecency: &fpt_core::frecency::FrecencyStore,
) -> Vec<fpt_core::matcher::Ranked> {
    if frecency.is_empty() {
        return (0..paths.len() as u32)
            .map(|index| fpt_core::matcher::Ranked { index, score: 0 })
            .collect();
    }
    fpt_core::matcher::rank_parallel_with_boost(paths, query, |index| {
        frecency.boost(paths.get(index))
    })
}

fn emit_paths<S: PathSource>(
    source: &S,
    ranked: &[fpt_core::matcher::Ranked],
    root: &Path,
    git_status: bool,
    opts: &Options,
) -> Result<bool, String> {
    let statuses = if git_status {
        let owned: Vec<Vec<u8>> = ranked
            .iter()
            .map(|hit| source.get(hit.index as usize).to_vec())
            .collect();
        Some(fpt_core::git::batch_status(root, &owned))
    } else {
        None
    };

    let mut out = BufWriter::with_capacity(512 * 1024, io::stdout().lock());
    for (position, hit) in ranked.iter().enumerate() {
        let bytes = source.get(hit.index as usize);
        if opts.json_lines {
            let text = String::from_utf8_lossy(bytes);
            let suffix = statuses
                .as_ref()
                .and_then(|s| s.get(position))
                .map(|status| output::json_string(status.suffix()))
                .unwrap_or_else(|| "\"\"".to_string());
            writeln!(
                out,
                "{{\"text\":{},\"git\":{suffix}}}",
                output::json_string(&text)
            )
            .map_err(io_err)?;
        } else {
            out.write_all(bytes).map_err(io_err)?;
            if let Some(status) = statuses.as_ref().and_then(|s| s.get(position)) {
                let suffix = status.suffix();
                if !suffix.is_empty() {
                    out.write_all(b" ").map_err(io_err)?;
                    out.write_all(suffix.as_bytes()).map_err(io_err)?;
                }
            }
            out.write_all(if opts.null_separator { b"\0" } else { b"\n" })
                .map_err(io_err)?;
        }
    }
    out.flush().map_err(io_err)?;
    Ok(!ranked.is_empty())
}

fn emit_paths_owned<S: PathSource>(
    source: S,
    ranked: &[fpt_core::matcher::Ranked],
    root: &Path,
    git_status: bool,
    opts: &Options,
) -> Result<bool, String> {
    emit_paths(&source, ranked, root, git_status, opts)
}

fn write_paths<S: PathSource>(
    source: &S,
    ranked: &[fpt_core::matcher::Ranked],
    opts: &Options,
) -> Result<(), String> {
    let mut out = BufWriter::with_capacity(512 * 1024, io::stdout().lock());
    for hit in ranked {
        out.write_all(source.get(hit.index as usize))
            .map_err(io_err)?;
        out.write_all(if opts.null_separator { b"\0" } else { b"\n" })
            .map_err(io_err)?;
    }
    out.flush().map_err(io_err)
}

/// Kick off a detached index rebuild when we notice the index is stale.
///
/// Spawning a thread here would be useless: the process exits as soon as the
/// query is printed, taking the thread with it. The refresh has to be its own
/// process that outlives us.
fn maybe_spawn_refresh(root: &Path) {
    let Some(exe) = std::env::current_exe().ok() else {
        return;
    };
    let Ok(canonical) = root.canonicalize() else {
        return;
    };
    // A lock file next to the index is the cheapest way to avoid every
    // concurrent query launching its own rebuild.
    let guard = fpt_core::index::cache_dir_for(&canonical)
        .ok()
        .map(|dir| dir.join("refresh.pid"));
    if let Some(path) = &guard
        && let Ok(existing) = std::fs::read_to_string(path)
        && let Ok(pid) = existing.trim().parse::<u32>()
        && Path::new(&format!("/proc/{pid}")).exists()
    {
        return;
    }
    let mut command = std::process::Command::new(exe);
    command
        .arg("--index")
        .arg(&canonical)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    if let Some(path) = &guard {
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let _ = std::fs::write(path, std::process::id().to_string());
    }
    match command.spawn() {
        Ok(mut child) => {
            let _ = std::thread::spawn(move || {
                let _ = child.wait();
                if let Some(path) = guard {
                    let _ = std::fs::remove_file(path);
                }
            });
        }
        Err(_) => {
            if let Some(path) = guard {
                let _ = std::fs::remove_file(path);
            }
        }
    }
}

// ------------------------------------------------------------------- indexing

fn run_index(root: &str) -> Result<bool, String> {
    let root = Path::new(root);
    if !root.is_dir() {
        return Err(format!("{}: not a directory", root.display()));
    }
    let dest = fpt_core::index::index_path_for(root).map_err(io_err)?;
    let stats = fpt_core::index::build(root, &dest).map_err(io_err)?;
    eprintln!(
        "fpt: indexed {} files ({:.1} MiB) in {:.2?}",
        stats.files,
        stats.bytes as f64 / (1024.0 * 1024.0),
        stats.elapsed
    );

    let index = fpt_core::index::Index::open(&dest, root).map_err(io_err)?;
    let content_dest = fpt_core::content::index_path_for(root).map_err(io_err)?;
    match fpt_core::content::build(&index, &content_dest) {
        Ok(content) => eprintln!(
            "fpt: content index: {} files, {} live, {} trigrams, {:.1} MiB, in {:.2?}",
            content.indexed,
            content.live,
            content.keys,
            content.bytes as f64 / (1024.0 * 1024.0),
            content.elapsed
        ),
        Err(err) => eprintln!(
            "fpt: warning: content index failed ({err}); \
             path search still works, `fpt --grep` will scan instead"
        ),
    }
    Ok(true)
}

fn run_forget(root: &str) -> Result<bool, String> {
    let root = Path::new(root);
    if !root.is_dir() {
        return Err(format!("{}: not a directory", root.display()));
    }
    let removed = fpt_core::index::remove_for(root).map_err(io_err)?;
    write_stdout(if removed {
        "fpt: index removed\n"
    } else {
        "fpt: no index to remove\n"
    });
    Ok(true)
}

fn run_stats(root: &str) -> Result<bool, String> {
    let root = Path::new(root);
    if !root.is_dir() {
        return Err(format!("{}: not a directory", root.display()));
    }
    let index_file = fpt_core::index::index_path_for(root).map_err(io_err)?;
    let content_file = fpt_core::content::index_path_for(root).map_err(io_err)?;

    // Build the report first: a `println!` per line panics when stdout is a
    // pipe whose reader (e.g. `head`) has already exited.
    let mut report = String::new();
    use std::fmt::Write as _;
    match fpt_core::index::Index::open(&index_file, root) {
        Ok(index) => {
            let stale = fpt_core::daemon::index_is_stale(&index);
            let _ = writeln!(report, "root          {}", index.root().display());
            let _ = writeln!(report, "files         {}", index.len());
            let _ = writeln!(
                report,
                "index size    {:.1} MiB",
                index.bytes() as f64 / (1024.0 * 1024.0)
            );
            let _ = writeln!(report, "built         {}", unix(index.built_at()));
            let _ = writeln!(
                report,
                "freshness     {}",
                if stale { "STALE" } else { "current" }
            );
            match fpt_core::content::ContentIndex::open(&content_file, root) {
                Ok(content) => {
                    let _ = writeln!(
                        report,
                        "content index {:.1} MiB ({} live files)",
                        content.bytes() as f64 / (1024.0 * 1024.0),
                        content.live_count()
                    );
                }
                Err(_) => {
                    let _ = writeln!(report, "content index absent");
                }
            }
            write_stdout(&report);
            Ok(true)
        }
        Err(_) => {
            let _ = writeln!(report, "root          {}", root.display());
            let _ = writeln!(report, "index         absent — run `fpt --index`");
            write_stdout(&report);
            Ok(false)
        }
    }
}

fn unix(seconds: i64) -> String {
    let Some(time) =
        std::time::UNIX_EPOCH.checked_add(std::time::Duration::from_secs(seconds.max(0) as u64))
    else {
        return "unknown".to_string();
    };
    let secs = time
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    // Minimal civil-date conversion; avoids pulling in a time crate for one line.
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02}:{:02} UTC",
        rem / 3600,
        (rem % 3600) / 60,
        rem % 60
    )
}

/// Howard Hinnant's days-from-epoch → civil date algorithm.
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

// ----------------------------------------------------------------- content search

fn run_grep(pattern: Option<&str>, root: Option<&str>, opts: &Options) -> Result<bool, String> {
    let root = root.map(Path::new).map_or_else(
        || std::env::current_dir().map_err(io_err),
        |path| Ok(path.to_path_buf()),
    )?;
    if !root.is_dir() {
        return Err(format!("{}: not a directory", root.display()));
    }

    let mut patterns = opts.grep.patterns.clone();
    if let Some(pattern) = pattern {
        patterns.insert(0, pattern.to_string());
    }
    if patterns.is_empty() {
        return Err("no pattern given".to_string());
    }
    let mut grep = opts.grep.clone();
    grep.patterns = patterns;
    grep.max_filesize = opts.max_file_size;
    let searcher = Searcher::new(grep)?;

    // Both lanes are concrete types, so the searcher is monomorphised twice
    // rather than going through a trait object.
    match load_grep_source(&root, opts) {
        Some((index, candidates)) => {
            let started = std::time::Instant::now();
            let results = searcher.search(&index, &root, &candidates);
            let elapsed = started.elapsed().as_micros() as u64;
            let files = candidates.len() as u64;
            finish_grep(index, &root, results, files, elapsed, searcher)
        }
        None => {
            let walked = fpt_core::walk::collect_files_with_config(&root, &opts.walk_config);
            let ids: Vec<u32> = (0..walked.len() as u32).collect();
            let started = std::time::Instant::now();
            let results = searcher.search(&walked, &root, &ids);
            let elapsed = started.elapsed().as_micros() as u64;
            let files = ids.len() as u64;
            finish_grep(walked, &root, results, files, elapsed, searcher)
        }
    }
}

/// Fuzzy content search: nucleo-ranked lines, bounded by a time budget.
fn run_fuzzy_grep(
    pattern: Option<&str>,
    root: Option<&str>,
    opts: &Options,
) -> Result<bool, String> {
    let root = root.map(Path::new).map_or_else(
        || std::env::current_dir().map_err(io_err),
        |path| Ok(path.to_path_buf()),
    )?;
    if !root.is_dir() {
        return Err(format!("{}: not a directory", root.display()));
    }
    let pattern = pattern
        .filter(|pattern| !pattern.is_empty())
        .ok_or_else(|| "no pattern given".to_string())?;

    // Fuzzy matching allows arbitrary gaps, so a literal trigram cannot prune
    // candidates. Still prefer the resident index for the file list.
    let indexed = if !opts.no_index && opts.walk_config.is_default() {
        fpt_core::index::index_path_for(&root)
            .ok()
            .and_then(|path| fpt_core::index::Index::open(&path, &root).ok())
            .map(fpt_core::paths::OwnedSource::from_index)
    } else {
        None
    };
    let source = indexed.unwrap_or_else(|| {
        fpt_core::paths::OwnedSource::from_paths(fpt_core::walk::collect_files_with_config(
            &root,
            &opts.walk_config,
        ))
    });
    let candidates: Vec<u32> = (0..source.len() as u32).collect();
    let hits = fpt_core::content::fuzzy_grep(
        &source,
        &root,
        &candidates,
        pattern,
        std::time::Duration::from_millis(200),
        1_000,
    );

    let mut out = BufWriter::with_capacity(512 * 1024, io::stdout().lock());
    for hit in &hits {
        out.write_all(source.get(hit.file as usize))
            .map_err(io_err)?;
        write!(out, ":{}:", hit.line).map_err(io_err)?;
        out.write_all(&hit.text).map_err(io_err)?;
        out.write_all(b"\n").map_err(io_err)?;
    }
    out.flush().map_err(io_err)?;
    Ok(!hits.is_empty())
}

/// Write results and report ripgrep-compatible exit status.
fn finish_grep<S: PathSource>(
    source: S,
    root: &Path,
    results: Vec<fpt_core::search::FileResult>,
    files_searched: u64,
    elapsed_micros: u64,
    searcher: Searcher,
) -> Result<bool, String> {
    let bytes_searched: u64 = results.iter().map(|result| result.bytes).sum();
    let stats = Stats {
        files_searched,
        files_matched: results.iter().filter(|r| r.matched).count() as u64,
        bytes_searched,
        lines_searched: 0,
        matched_lines: results.iter().map(|r| r.matched_lines as u64).sum(),
        matches: results.iter().map(|r| r.match_count).sum(),
        elapsed_micros,
    };
    output::write_matches(&source, root, &results, &searcher, &stats)?;
    Ok(results.iter().any(|result| result.matched))
}

/// Prune with the content index when the search's literals allow it.
fn load_grep_source(root: &Path, opts: &Options) -> Option<(fpt_core::index::Index, Vec<u32>)> {
    if opts.no_index || !opts.walk_config.is_default() {
        return None;
    }
    let index =
        fpt_core::index::Index::open(&fpt_core::index::index_path_for(root).ok()?, root).ok()?;
    // Pruning against an index older than the files it claims to describe
    // produces false negatives, which are worse than a full scan.
    if fpt_core::daemon::index_is_stale(&index) {
        return None;
    }
    let content =
        fpt_core::content::ContentIndex::open(&fpt_core::content::index_path_for(root).ok()?, root)
            .ok()?;
    content.check_postings().ok()?;
    // A content index rebuilt after/before its path index may be missing files
    // that the path index now contains.
    if content.built_at() < index.built_at() {
        return None;
    }

    // Inverted searches answer "which files do NOT contain this", so keeping
    // only files that do contain it would be exactly backwards. The same goes
    // for --files-without-match.
    let literals = if opts.grep.invert_match || opts.grep.files_without_match {
        Vec::new()
    } else {
        opts.grep_prune_keys()
    };
    let total = index.len();
    let candidates = if literals.is_empty() {
        (0..total as u32).collect()
    } else {
        let mut lists: Vec<Vec<u32>> = literals
            .iter()
            .map(|literal| match std::str::from_utf8(literal) {
                Ok(text) => content.candidates(text, total),
                // A non-UTF-8 literal cannot be spelled as a &str, so fall
                // back to the whole tree rather than pruning wrongly.
                Err(_) => (0..total as u32).collect(),
            })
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
    };
    Some((index, candidates))
}

// ------------------------------------------------------------------------ io

fn read_stdin() -> Result<Vec<u8>, String> {
    if let Ok(mut file) = std::fs::File::open("/dev/stdin") {
        let hint = file.metadata().map(|meta| meta.len() as usize).unwrap_or(0);
        let mut input = Vec::with_capacity(hint.max(1 << 16));
        file.read_to_end(&mut input).map_err(io_err)?;
        return Ok(input);
    }
    let mut input = Vec::new();
    io::stdin().lock().read_to_end(&mut input).map_err(io_err)?;
    Ok(input)
}

fn io_err(err: impl std::fmt::Display) -> String {
    err.to_string()
}

// -------------------------------------------------------------------- parsing

fn parse() -> Result<ParseResult, String> {
    let mut parser = lexopt::Parser::from_env();
    let mut opts = Options::default();
    let mut grep_patterns: Vec<String> = Vec::new();
    let mut explicit_root: Option<String> = None;
    let mut and_globs: Vec<String> = Vec::new();
    let mut no_globs: Vec<String> = Vec::new();
    let mut types: Vec<String> = Vec::new();
    // `-e` means --extension for path search but --regexp for grep. Look ahead
    // for an unambiguous grep marker so `fpt -e foo --grep bar` and
    // `fpt --grep bar -e foo` agree; otherwise the first `-e` would be read as
    // a file extension before grep mode is entered.
    let grep_declared = std::env::args_os()
        .skip(1)
        .take_while(|arg| arg.to_string_lossy() != "--")
        .any(|arg| {
            let arg = arg.to_string_lossy();
            arg == "--grep" || arg.starts_with("--grep=") || arg == "--regexp"
        });
    let mut grep_mode = grep_declared;
    let mut context: Option<usize> = None;
    let mut after: Option<usize> = None;
    let mut before: Option<usize> = None;

    while let Some(arg) = parser.next().map_err(io_err)? {
        match arg {
            Short('h') | Long("help") => return Ok(ParseResult::Help),
            Short('V') | Long("version") => return Ok(ParseResult::Version),

            // modes
            Long("stdin") => opts.stdin = true,
            Long("no-index") => opts.no_index = true,
            Long("index-local") => opts.index_local = true,
            Long("git-status") => opts.git_status = true,
            Long("json-lines") => opts.json_lines = true,
            Short('0') | Long("null") | Long("null-data") => opts.null_separator = true,
            Long("index") | Long("refresh") => {
                set_mode(&mut opts.mode, Mode::Index { root: None })?
            }
            Long("forget") => set_mode(&mut opts.mode, Mode::Forget { root: None })?,
            Long("serve") => set_mode(&mut opts.mode, Mode::Serve)?,
            Long("info") | Long("index-stats") => {
                set_mode(&mut opts.mode, Mode::Stats { root: None })?
            }
            Long("list") | Long("files") => {
                let json = matches!(opts.mode.as_ref(), Some(Mode::List { json: true, .. }));
                set_mode(&mut opts.mode, Mode::List { root: None, json })?
            }
            Long("completions") => {
                let value = parser.value().map_err(io_err)?;
                set_mode(
                    &mut opts.mode,
                    Mode::Completions(value.string().map_err(io_err)?),
                )?;
            }
            Long("filter") => {
                let value = parser.value().map_err(io_err)?;
                set_mode(
                    &mut opts.mode,
                    Mode::Filter(value.string().map_err(io_err)?),
                )?;
            }
            Long("fuzzy-grep") => {
                let value = parser.value().map_err(io_err)?;
                set_mode(
                    &mut opts.mode,
                    Mode::FuzzyGrep {
                        pattern: Some(value.string().map_err(io_err)?),
                        root: None,
                    },
                )?;
            }
            Long("grep") => {
                // `--grep PATTERN` (the documented form) leaves the pattern as
                // the next positional, so options may appear after it:
                // `fpt --grep -w foo` works. `--grep=foo` carries it inline.
                grep_mode = true;
                enable_grep_mode(&mut opts.mode)?;
                if !grep_patterns.is_empty() {
                    // A later `--grep` is another `-e`-style pattern.
                    let value = parser.value().map_err(io_err)?;
                    grep_patterns.push(value.string().map_err(io_err)?);
                } else if let Some(value) = parser.optional_value() {
                    grep_patterns.push(value.string().map_err(io_err)?);
                }
            }
            Short('e') if !grep_mode => {
                let value = parser.value().map_err(io_err)?;
                opts.walk_config = opts
                    .walk_config
                    .add_extension(value.string().map_err(io_err)?);
            }
            Short('e') | Long("regexp") => {
                let value = parser.value().map_err(io_err)?;
                grep_mode = true;
                grep_patterns.push(value.string().map_err(io_err)?);
                enable_grep_mode(&mut opts.mode)?;
            }

            // path filters
            Short('H') | Long("hidden") => opts.walk_config = opts.walk_config.hidden(true),
            Short('I') | Long("no-ignore") | Long("unrestricted") => {
                opts.walk_config = opts.walk_config.no_ignore(true)
            }
            Short('L') | Long("follow") => opts.walk_config.follow_links = true,
            Short('d') | Long("max-depth") => {
                let value = parser.value().map_err(io_err)?;
                let depth = value
                    .string()
                    .map_err(io_err)?
                    .parse::<usize>()
                    .map_err(|_| "--max-depth must be a non-negative integer")?;
                opts.walk_config = opts.walk_config.max_depth(Some(depth));
            }
            Short('t') | Long("type") => {
                let value = parser.value().map_err(io_err)?;
                types.push(value.string().map_err(io_err)?);
            }
            Short('E') | Long("exclude") | Long("glob-exclude") => {
                let value = parser.value().map_err(io_err)?;
                opts.walk_config = opts
                    .walk_config
                    .add_exclude(value.string().map_err(io_err)?);
            }
            Short('g') | Long("glob") => {
                let value = parser.value().map_err(io_err)?;
                let pattern = value.string().map_err(io_err)?;
                match pattern.strip_prefix('!') {
                    Some(rest) => no_globs.push(rest.to_string()),
                    None => opts.walk_config = opts.walk_config.add_include(pattern),
                }
            }
            Long("and-glob") => {
                let value = parser.value().map_err(io_err)?;
                and_globs.push(value.string().map_err(io_err)?);
            }
            Long("no-glob") => {
                let value = parser.value().map_err(io_err)?;
                no_globs.push(value.string().map_err(io_err)?);
            }
            Long("glob-case-insensitive") | Long("iglob") => {
                let value = parser.value().map_err(io_err)?;
                let pattern = value.string().map_err(io_err)?;
                let lowered = to_lower_glob(&pattern);
                match lowered.strip_prefix('!') {
                    Some(rest) => no_globs.push(rest.to_string()),
                    None => opts.walk_config = opts.walk_config.add_include(lowered),
                }
            }
            Long("max-filesize") => {
                let value = parser.value().map_err(io_err)?;
                opts.max_file_size = Some(parse_size(&value.string().map_err(io_err)?)?);
            }

            // grep behaviour
            Short('i') | Long("ignore-case") => opts.grep.ignore_case = true,
            Short('s') | Long("case-sensitive") => opts.grep.case_sensitive = true,
            Short('F') | Long("fixed-strings") => opts.grep.fixed_strings = true,
            Short('w') | Long("word-regexp") => opts.grep.word = true,
            Short('x') | Long("line-regexp") => opts.grep.line_regexp = true,
            Short('v') | Long("invert-match") => opts.grep.invert_match = true,
            Short('o') | Long("only-matching") => opts.grep.only_matching = true,
            Short('l') | Long("files-with-matches") => opts.grep.files_with_matches = true,
            Long("files-without-match") => opts.grep.files_without_match = true,
            Short('c') | Long("count") => opts.grep.count = true,
            Long("count-matches") => opts.grep.count_matches = true,
            Short('a') | Long("text") => opts.grep.binary = BinaryMode::Text,
            Long("binary") => opts.grep.binary = BinaryMode::Auto,
            Long("no-binary") => opts.grep.binary = BinaryMode::Never,
            Short('m') | Long("max-count") => {
                let value = parser.value().map_err(io_err)?;
                let n = value
                    .string()
                    .map_err(io_err)?
                    .parse::<usize>()
                    .map_err(|_| "--max-count must be a non-negative integer")?;
                opts.grep.max_count = Some(n);
            }
            Short('A') | Long("after-context") => {
                after = Some(parse_count(&mut parser)?);
            }
            Short('B') | Long("before-context") => {
                before = Some(parse_count(&mut parser)?);
            }
            Short('C') | Long("context") => {
                context = Some(parse_count(&mut parser)?);
            }
            Short('r') | Long("replace") => {
                let value = parser.value().map_err(io_err)?;
                opts.grep.replace = Some(value.string().map_err(io_err)?);
            }
            Long("json") => opts.grep.json = true,
            Long("stats") => opts.grep.stats = true,
            Long("color") => {
                let value = parser.value().map_err(io_err)?;
                opts.grep.color = match value.string().map_err(io_err)?.as_str() {
                    "always" => ColorChoice::Always,
                    "never" => ColorChoice::Never,
                    "auto" => ColorChoice::Auto,
                    other => {
                        return Err(format!("--color expects always|never|auto, got '{other}'"));
                    }
                };
            }
            Long("pretty") => {
                opts.grep.color = ColorChoice::Always;
                opts.grep.heading = true;
            }
            Long("no-heading") => opts.grep.heading = false,
            Long("heading") | Long("group") => opts.grep.heading = true,
            Long("context-separator") => opts.grep.context_separator = true,
            Long("vimgrep") => {
                opts.grep.vimgrep = true;
                // vimgrep always carries the column.
                opts.grep.column = true;
                opts.grep.no_filename = false;
            }
            Long("column") => opts.grep.column = true,
            Long("byte-offset") => opts.grep.byte_offset = true,
            Long("no-filename") => opts.grep.no_filename = true,
            Long("with-filename") => opts.grep.no_filename = false,

            // Flag-only compatibility options: already the default, or
            // covered by the structured output path.
            Long("no-numbers")
            | Long("crlf")
            | Long("mmap")
            | Long("auto-hybrid-regex")
            | Long("one-file-system") => {}
            // Value-taking compatibility options. Consume the value so the
            // next argument is not mistaken for a pattern or root.
            Long("engine")
            | Long("sort")
            | Long("field-context-separator")
            | Long("field-match-separator")
            | Long("path-separator")
            | Long("colors")
            | Long("colors-config")
            | Long("hyperlink-format") => {
                let _ = parser.value().map_err(io_err)?;
            }

            Value(value) => {
                let text = value.string().map_err(io_err)?;
                if grep_mode {
                    // The first bare argument is the pattern; a second one is
                    // the root to search.
                    if grep_patterns.is_empty() {
                        grep_patterns.push(text);
                    } else if explicit_root.is_none() {
                        explicit_root = Some(text);
                    } else {
                        return Err(format!("unexpected argument '{text}'"));
                    }
                } else if opts.positional.is_none() {
                    opts.positional = Some(text);
                } else {
                    return Err(format!("unexpected argument '{text}'"));
                }
            }
            other => return Err(other.unexpected().to_string()),
        }
    }

    if !types.is_empty() {
        opts.walk_config.file_type = Some(resolve_types(&types)?);
    }
    for pattern in and_globs {
        opts.walk_config = opts.walk_config.add_include(pattern);
    }
    for pattern in no_globs {
        opts.walk_config = opts.walk_config.add_exclude(pattern);
    }

    if let Some(context) = context {
        opts.grep.before_context = context;
        opts.grep.after_context = context;
    }
    if let Some(after) = after {
        opts.grep.after_context = after;
    }
    if let Some(before) = before {
        opts.grep.before_context = before;
    }

    opts.grep.patterns = grep_patterns;
    // Validate globs up front: silently dropping a user's pattern is exactly
    // the failure the glob rewrite was meant to eliminate.
    opts.walk_config.validate()?;

    let root = explicit_root;
    let positional = opts.positional.take();
    let mode = match opts.mode.take() {
        Some(Mode::List { json, .. }) => Mode::List {
            root: positional.or(root),
            json,
        },
        Some(Mode::Index { .. }) => Mode::Index {
            root: positional.or(root),
        },
        Some(Mode::Forget { .. }) => Mode::Forget {
            root: positional.or(root),
        },
        Some(Mode::Stats { .. }) => Mode::Stats {
            root: positional.or(root),
        },
        Some(Mode::Grep { pattern, .. }) => {
            if let Some(arg) = positional.clone() {
                return Err(format!("unexpected argument '{arg}'"));
            }
            Mode::Grep { pattern, root }
        }
        Some(Mode::FuzzyGrep { pattern, .. }) => Mode::FuzzyGrep {
            pattern,
            root: positional.or(root),
        },
        Some(mode) => {
            if let Some(arg) = positional {
                return Err(format!("unexpected argument '{arg}'"));
            }
            mode
        }
        None => Mode::Interactive { query: positional },
    };

    Ok(ParseResult::Run(Box::new(Options {
        mode: Some(mode),
        ..opts
    })))
}

fn set_mode(slot: &mut Option<Mode>, mode: Mode) -> Result<(), String> {
    if slot.is_some() {
        return Err("only one mode can be used at a time".to_string());
    }
    *slot = Some(mode);
    Ok(())
}

/// Enter grep mode without rejecting a second `-e`/`--grep` (they accumulate
/// patterns, as in ripgrep).
fn enable_grep_mode(slot: &mut Option<Mode>) -> Result<(), String> {
    match slot {
        None => {
            *slot = Some(Mode::Grep {
                pattern: None,
                root: None,
            });
            Ok(())
        }
        Some(Mode::Grep { .. }) => Ok(()),
        Some(_) => Err("only one mode can be used at a time".to_string()),
    }
}

fn parse_count(parser: &mut lexopt::Parser) -> Result<usize, String> {
    let value = parser.value().map_err(io_err)?;
    let raw = value.string().map_err(io_err)?;
    // rg accepts `--context=3` and bare `-C 3`; both arrive here as a string.
    raw.parse::<usize>()
        .map_err(|_| format!("context must be a non-negative integer, got '{raw}'"))
}

/// Parse a human byte size: plain bytes or a `K`/`M`/`G` suffix.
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
    let multiplier = match unit.as_str() {
        "" | "b" => 1.0,
        "k" | "kb" | "kib" => 1024.0,
        "m" | "mb" | "mib" => 1024.0 * 1024.0,
        "g" | "gb" | "gib" => 1024f64.powi(3),
        "t" | "tb" | "tib" => 1024f64.powi(4),
        _ => return Err(format!("unknown size suffix in '{raw}'")),
    };
    Ok((value * multiplier) as u64)
}

/// Fold a glob to lower case without allocating a String per input byte where
/// the byte is already lower case.
fn to_lower_glob(pattern: &str) -> String {
    pattern.to_lowercase()
}

/// Map `-t` names to a file type. Everything ripgrep understands as a named
/// type is approximated by a known extension set.
fn resolve_types(names: &[String]) -> Result<FileType, String> {
    if names.len() != 1 {
        return Err("only one -t/--type may be given".to_string());
    }
    let name = names[0].to_lowercase();
    match name.as_str() {
        "f" | "file" => Ok(FileType::File),
        "d" | "dir" | "directory" => Ok(FileType::Directory),
        "l" | "symlink" => Ok(FileType::Symlink),
        "x" | "executable" => Ok(FileType::Executable),
        "e" | "empty" => Ok(FileType::Empty),
        other => Err(format!(
            "unknown file type '{other}'; fpt supports file, dir, symlink, executable, empty"
        )),
    }
}

impl Options {
    /// Literal keys the trigram index may prune on for this grep, or empty when
    /// nothing can be pruned safely.
    fn grep_prune_keys(&self) -> Vec<Vec<u8>> {
        match Searcher::new(self.grep.clone()) {
            Ok(searcher) => searcher.prune_keys().to_vec(),
            // If it does not compile, `run_grep` will report that; here we just
            // decline to prune.
            Err(_) => Vec::new(),
        }
    }
}

/// Phase timings on stderr when `FPT_TIMING=1` is set.
pub struct Timing {
    enabled: bool,
    last: std::time::Instant,
}

impl Timing {
    pub fn new() -> Self {
        Self {
            enabled: std::env::var_os("FPT_TIMING").is_some(),
            last: std::time::Instant::now(),
        }
    }

    pub fn mark(&mut self, label: &str) {
        if self.enabled {
            let now = std::time::Instant::now();
            eprintln!("fpt timing: {label}: {:.1?}", now - self.last);
            self.last = now;
        }
    }
}

impl Default for Timing {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fpt_core::frecency::FrecencyStore;
    use fpt_core::paths::Paths;

    #[test]
    fn daemon_results_keep_their_order_without_history() {
        let paths = Paths::from_lines(b"src/a.rs\nsrc/b.rs\n".to_vec());
        let ranked = rank_daemon_paths(&paths, "rs", &FrecencyStore::default());
        assert_eq!(
            ranked.iter().map(|hit| hit.index).collect::<Vec<_>>(),
            vec![0, 1]
        );
    }

    #[test]
    fn daemon_results_apply_frecency_boosts() {
        let paths = Paths::from_lines(b"src/a.rs\nsrc/b.rs\n".to_vec());
        let mut frecency = FrecencyStore::default();
        frecency.record_access(b"src/b.rs");
        let ranked = rank_daemon_paths(&paths, "rs", &frecency);
        assert_eq!(ranked.len(), 2);
        assert_eq!(paths.get(ranked[0].index as usize), b"src/b.rs");
    }
}
