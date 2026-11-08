//! ripgrep-compatible content search.
//!
//! The pipeline is the same three stages as before — prune, verify, format —
//! but every stage grew up:
//!
//! 1. **Prune.** The trigram index still answers "which files could contain
//!    this?". For regex patterns the literals are extracted from the parsed HIR
//!    (see [`prune_literals`]), so `foo(bar)?baz` prunes on the longer of its
//!    literal runs instead of falling back to a full scan.
//! 2. **Verify.** `regex-automata`'s meta engine — the same DFA/hybrid engine
//!    ripgrep uses — over each candidate file.
//! 3. **Format.** `path:line:text`, context, counts, JSON, NUL separators, and
//!    the exit codes callers script against.
//!
//! Output is collected and emitted in path order rather than streamed, which
//! costs memory proportional to the result set but makes parallel scanning
//! deterministic. `--max-count` bounds that; so does the default of one line
//! per matching line.

use std::collections::BTreeSet;
use std::io::{self, IsTerminal, Write};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

use rayon::prelude::*;
use regex_automata::meta::Regex;

use crate::paths::PathSource;

/// How much of a file to sniff for NUL bytes before declaring it binary.
const BINARY_SNIFF: usize = 8192;

/// What to do with files that look binary.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BinaryMode {
    /// Sniff, then skip. Matches ripgrep's default.
    #[default]
    Auto,
    /// Search binary files as if they were text.
    Text,
    /// Skip anything not valid UTF-8.
    Never,
}

/// How to treat the working tree's binary files.
#[derive(Debug, Clone, Default)]
pub struct GrepOptions {
    /// One or more patterns; all must be able to match (they are OR'd, and
    /// each is reported separately).
    pub patterns: Vec<String>,
    /// Treat patterns as literal strings.
    pub fixed_strings: bool,
    /// Case-insensitive matching.
    pub ignore_case: bool,
    /// Force case sensitivity, overriding smart-case.
    pub case_sensitive: bool,
    /// Report non-matching lines instead.
    pub invert_match: bool,
    /// Only match whole words.
    pub word: bool,
    /// Require the pattern to match a whole line.
    pub line_regexp: bool,
    /// Print only the matched text (`-o`).
    pub only_matching: bool,
    /// Stop after this many matches per file.
    pub max_count: Option<usize>,
    /// Refuse files larger than this.
    pub max_filesize: Option<u64>,
    /// Lines of leading context.
    pub before_context: usize,
    /// Lines of trailing context.
    pub after_context: usize,
    /// Print only the paths that matched (`-l`).
    pub files_with_matches: bool,
    /// Print only the paths that did not match (`-L`).
    pub files_without_match: bool,
    /// Print `path:count` instead of lines (`-c`).
    pub count: bool,
    /// Count individual matches rather than matching lines.
    pub count_matches: bool,
    /// Group context under a filename header (ripgrep's default).
    pub heading: bool,
    /// Emit `--` between non-contiguous context groups.
    pub context_separator: bool,
    /// Use NUL instead of newline as the record separator.
    pub null_separator: bool,
    /// Include the 1-based byte column in each record.
    pub column: bool,
    /// Include the absolute byte offset of the reported range.
    pub byte_offset: bool,
    /// One `path:line:column:text` record per match (vim's quickfix format).
    pub vimgrep: bool,
    /// Omit the filename prefix.
    pub no_filename: bool,
    /// Emit line-delimited JSON events.
    pub json: bool,
    /// Print a summary to stderr.
    pub stats: bool,
    /// Replace the matched text with this string.
    pub replace: Option<String>,
    /// Binary-file policy.
    pub binary: BinaryMode,
    /// Whether to emit ANSI colour escapes.
    pub color: ColorChoice,
}

/// `--color` policy, matching ripgrep's three-valued flag.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ColorChoice {
    Always,
    Never,
    /// Colour only when stdout is a terminal.
    #[default]
    Auto,
}

impl ColorChoice {
    /// True when output written to stdout should carry ANSI escapes.
    pub fn enabled(self) -> bool {
        match self {
            ColorChoice::Always => true,
            ColorChoice::Never => false,
            ColorChoice::Auto => io::stdout().is_terminal(),
        }
    }
}

impl GrepOptions {
    /// True when the mode only needs a yes/no answer per file, so matches can
    /// be discarded instead of formatted.
    pub fn is_summary_mode(&self) -> bool {
        self.files_with_matches || self.files_without_match || self.count || self.count_matches
    }

    /// The effective pattern for smart-case resolution.
    fn is_insensitive(&self) -> bool {
        if self.case_sensitive {
            return false;
        }
        if self.ignore_case {
            return true;
        }
        // Smart case: a pattern with any uppercase byte is case sensitive.
        !self
            .patterns
            .iter()
            .any(|p| p.bytes().any(|b| b.is_ascii_uppercase()))
    }
}

/// A compiled search: the matcher plus whatever prunes can be applied.
pub struct Searcher {
    regex: Regex,
    prune: Vec<Vec<u8>>,
    insensitive: bool,
    /// Resolved once: `--color auto` must not re-probe stdout per file.
    color: bool,
    options: GrepOptions,
}

impl std::fmt::Debug for Searcher {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Searcher")
            .field("prune_keys", &self.prune.len())
            .field("insensitive", &self.insensitive)
            .field("patterns", &self.options.patterns)
            .finish()
    }
}

/// Counters surfaced by `--stats`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Stats {
    pub files_searched: u64,
    pub files_matched: u64,
    pub bytes_searched: u64,
    pub lines_searched: u64,
    pub matched_lines: u64,
    pub matches: u64,
    pub elapsed_micros: u64,
}

impl Searcher {
    /// Compile `options`, reporting a pattern error the way ripgrep would.
    pub fn new(options: GrepOptions) -> Result<Self, String> {
        let insensitive = options.is_insensitive();
        let mut sources = Vec::with_capacity(options.patterns.len());
        // Prune keys are parsed from a copy without the `(?i)` prefix we add
        // for smart case: regex-syntax lowers a case-insensitive literal to a
        // class, which carries no literal run to prune on. The trigram index
        // folds case itself, so the case-preserving copy is still sound.
        let mut prune_sources = Vec::with_capacity(options.patterns.len());
        for pattern in &options.patterns {
            if pattern.is_empty() {
                return Err("empty pattern".to_string());
            }
            if pattern.contains('\n') {
                return Err(format!(
                    "pattern '{pattern}' contains a newline, which cannot match a line"
                ));
            }
            let body = if options.fixed_strings {
                regex_syntax::escape(pattern)
            } else {
                pattern.clone()
            };
            let wrap = |prefix: &str| {
                let mut out = String::with_capacity(body.len() + 8);
                if insensitive {
                    out.push_str(prefix);
                }
                if options.line_regexp {
                    // `-x`: the whole line, not just a line containing a match.
                    out.push_str("^(?:");
                    out.push_str(&body);
                    out.push_str(")$");
                } else if options.word {
                    // `-w` is exactly `\b(?:pat)\b` in ripgrep: zero-width, so
                    // `-o` and `-r` see the match itself, not its delimiters.
                    out.push_str("\\b(?:");
                    out.push_str(&body);
                    out.push_str(")\\b");
                } else {
                    out.push_str("(?:");
                    out.push_str(&body);
                    out.push(')');
                }
                out
            };
            sources.push(wrap("(?i)"));
            prune_sources.push(wrap(""));
        }
        let combined = sources.join("|");
        let prune_combined = prune_sources.join("|");
        // `(?m)` makes `^`/`$` anchor per line in every mode. Unicode stays on:
        // that is what ripgrep does, and it is what makes `(?i)` fold non-ASCII
        // the same way. Note `(?m-u)` is *not* valid syntax — a bare flag group
        // may only enable flags.
        let mut anchored = String::with_capacity(combined.len() + 4);
        anchored.push_str("(?m)");
        anchored.push_str(&combined);
        let regex = Regex::builder()
            .build(&anchored)
            .map_err(|err| format!("regex parse error: {err:#}"))?;

        let prune = if options.fixed_strings {
            patterns_literals(&options.patterns)
        } else {
            prune_literals(&prune_combined)
        };
        // Summary modes colour paths only, so they never need per-line spans.
        let color = options.color.enabled() && !options.json && !options.is_summary_mode();
        Ok(Self {
            regex,
            prune,
            insensitive,
            color,
            options,
        })
    }

    /// The literal byte runs safe to use for trigram pruning.
    ///
    /// Empty when nothing can be pruned (no literal ≥3 bytes, or the pattern
    /// can match the empty string), which tells the caller to scan everything.
    pub fn prune_keys(&self) -> &[Vec<u8>] {
        &self.prune
    }

    /// True when matching is case-insensitive (used by trigram key folding).
    pub fn is_insensitive(&self) -> bool {
        self.insensitive
    }

    pub fn options(&self) -> &GrepOptions {
        &self.options
    }

    /// Byte ranges of every match in `line`, for colouring a whole-line
    /// record. Empty matches are skipped: ANSI escapes around zero bytes would
    /// only add noise to the output.
    pub fn highlight_ranges(&self, line: &[u8]) -> Vec<(usize, usize)> {
        self.regex
            .find_iter(line)
            .filter(|found| found.start() < found.end())
            .map(|found| (found.start(), found.end()))
            .collect()
    }

    /// Byte ranges to colour in the *replaced* form of `line`.
    ///
    /// ripgrep paints the replacement text as part of the match, so each range
    /// spans the substituted bytes rather than the original match. The offsets
    /// mirror `Searcher::replace_range`, which is what produced the text
    /// being printed.
    pub fn replacement_ranges(&self, line: &[u8], replacement: &str) -> Vec<(usize, usize)> {
        let mut out = Vec::new();
        let mut offset = 0usize;
        let mut last = 0usize;
        for captures in self.regex.captures_iter(line) {
            let Some(found) = captures.get_match() else {
                continue;
            };
            offset += found.start() - last;
            let mut expanded = Vec::new();
            expand_replacement(&captures, line, replacement, &mut expanded);
            let start = offset;
            offset += expanded.len();
            if start < offset {
                out.push((start, offset));
            }
            last = found.end();
        }
        out
    }

    /// Search `source` for the paths in `candidates`.
    ///
    /// Results are returned per file, ascending by path id, so parallel
    /// scanning still produces deterministic output.
    pub fn search<S: PathSource>(
        &self,
        source: &S,
        root: &Path,
        candidates: &[u32],
    ) -> Vec<FileResult> {
        let matches: Vec<Option<FileResult>> = candidates
            .par_iter()
            .map(|&id| self.search_file(source, root, id))
            .collect();
        let mut out: Vec<FileResult> = matches.into_iter().flatten().collect();
        // Index-backed sources are already path-sorted and can tie-break on
        // the id; a walk-backed arena is not, so compare the paths themselves.
        // Either way the output order is independent of rayon scheduling.
        if source.index_tie_break() {
            out.sort_unstable_by_key(|result| result.file);
        } else {
            out.sort_unstable_by(|a, b| {
                source.get(a.file as usize).cmp(source.get(b.file as usize))
            });
        }
        out
    }

    fn search_file<S: PathSource>(&self, source: &S, root: &Path, id: u32) -> Option<FileResult> {
        let full = root.join(std::ffi::OsStr::from_bytes(source.get(id as usize)));
        // Unreadable, oversized, or binary files are simply not results; that
        // is rg's behaviour and keeps one bad file from failing the search.
        let raw = read_file(&full, self.options.max_filesize, self.options.binary).ok()?;
        let data = strip_bom(&raw);
        let mut result = FileResult {
            file: id,
            matched: false,
            lines: Vec::new(),
            count: 0,
            match_count: 0,
            matched_lines: 0,
            bytes: data.len() as u64,
        };

        // `-l` / `-L` decide on one `is_match` and never format anything —
        // unless `-c` was also given, which overrides them (as in ripgrep).
        if (self.options.files_with_matches || self.options.files_without_match)
            && !self.options.count
            && !self.options.count_matches
        {
            let hit = self.regex.is_match(data);
            result.matched = if self.options.files_without_match {
                !hit
            } else {
                hit
            };
            return Some(result);
        }

        let mut line_starts = vec![0usize];
        for at in memchr::memchr_iter(b'\n', data) {
            line_starts.push(at + 1);
        }
        // "a\nb\n" has two lines, not three: drop the empty tail the final
        // newline would otherwise introduce, or `-v` reports a phantom line.
        if line_starts.len() > 1 && *line_starts.last().unwrap() == data.len() {
            line_starts.pop();
        }

        // Inverted matching is line-oriented and never replaced. Without it,
        // `-r` reports the whole line exactly like the default mode (one
        // record per matching line); `-o` still reports individual matches.
        let (mut hits, match_count) = if self.options.invert_match {
            self.collect_non_matching_lines(data, &line_starts)
        } else if self.options.replace.is_some() && !self.options.only_matching {
            self.collect_matching_lines(data, &line_starts)
        } else if self.options.only_matching
            || self.options.replace.is_some()
            || self.options.vimgrep
        {
            self.collect_matches(data, &line_starts)
        } else {
            self.collect_matching_lines(data, &line_starts)
        };

        // vimgrep reports one record per match but prints the whole line (or
        // just the match under `-o`), keeping the match's column.
        if self.options.vimgrep && !self.options.only_matching && !self.options.invert_match {
            for hit in &mut hits {
                let index = hit.line as usize - 1;
                let start = line_starts[index];
                hit.end = line_end(data, start, &line_starts, index);
                hit.start = start;
                hit.whole_line = true;
            }
        }

        let color = self.color;
        result.count = hits.len();
        result.match_count = match_count;
        // Hits are emitted in ascending line order; count distinct lines so
        // `--stats` can report matches and matched lines separately.
        let mut previous = u32::MAX;
        for hit in &hits {
            if hit.line != previous {
                result.matched_lines += 1;
                previous = hit.line;
            }
        }
        result.matched = !hits.is_empty();

        if !result.matched {
            return None;
        }
        if self.options.before_context > 0 || self.options.after_context > 0 {
            result.lines = self.expand_context(data, &line_starts, &hits, color);
        } else {
            result.lines = hits
                .iter()
                .map(|hit| self.render_hit(data, hit, color))
                .collect();
        }
        Some(result)
    }

    /// Materialise one hit: a whole line, a single match, or either with the
    /// replacement applied. Replacement is scoped to the line (or match) it
    /// belongs to, never to the rest of the file.
    fn render_hit(&self, data: &[u8], hit: &LineHit, color: bool) -> OutputLine {
        let text = if let Some(replacement) = &self.options.replace {
            if hit.whole_line {
                self.replace_range(data, hit.start, hit.end, replacement)
            } else {
                self.replace_one(data, hit.start, hit.end, replacement)
            }
        } else {
            data[hit.start..hit.end].to_vec()
        };
        // Colour spans are captured while the original line is still at hand;
        // the printer only ever sees this owned text. Ranges refer to `text`.
        let highlights = if color && !self.options.invert_match {
            let ranges = if self.options.only_matching {
                vec![(0usize, text.len())]
            } else if let Some(replacement) = &self.options.replace {
                self.replacement_ranges(&data[hit.start..hit.end], replacement)
            } else {
                self.highlight_ranges(&text)
            };
            (!ranges.is_empty()).then(|| ranges.into_boxed_slice())
        } else {
            None
        };
        OutputLine {
            line: hit.line,
            text,
            matched: true,
            group: 0,
            column: hit.column,
            byte_offset: hit.byte_offset,
            highlights,
        }
    }

    /// Apply every match in `data[start..end]` with `replacement`, returning
    /// the whole range with the substitutions spliced in.
    fn replace_range(&self, data: &[u8], start: usize, end: usize, replacement: &str) -> Vec<u8> {
        let line = &data[start..end];
        let mut out = Vec::with_capacity(line.len());
        let mut last = 0usize;
        for captures in self.regex.captures_iter(line) {
            let Some(found) = captures.get_match() else {
                continue;
            };
            out.extend_from_slice(&line[last..found.start()]);
            expand_replacement(&captures, line, replacement, &mut out);
            last = found.end();
        }
        out.extend_from_slice(&line[last..]);
        out
    }

    /// Expand the replacement for exactly one match (`-o -r`).
    fn replace_one(&self, data: &[u8], start: usize, end: usize, replacement: &str) -> Vec<u8> {
        let matched = &data[start..end];
        let mut out = Vec::with_capacity(replacement.len());
        if let Some(captures) = self.regex.captures_iter(matched).next() {
            expand_replacement(&captures, matched, replacement, &mut out);
            return out;
        }
        // The isolated match did not re-match (anchors, look-around-like
        // word boundaries): fall back to the literal replacement.
        out.extend_from_slice(replacement.as_bytes());
        out
    }

    /// One window per hit, but never print a line twice when adjacent hits'
    /// context windows overlap.
    fn expand_context(
        &self,
        data: &[u8],
        line_starts: &[usize],
        hits: &[LineHit],
        color: bool,
    ) -> Vec<OutputLine> {
        let matched_lines: Vec<u32> = hits.iter().map(|hit| hit.line).collect();
        let mut out = Vec::new();
        let mut group = 0u32;
        let mut previous: Option<usize> = None;
        let mut emitted_through = 0usize;
        for hit in hits {
            if let Some(prev) = previous {
                let gap = hit.line as usize - prev;
                if gap > self.options.before_context + self.options.after_context + 1 {
                    group += 1;
                }
            }
            let first = (hit.line as usize)
                .saturating_sub(self.options.before_context)
                .max(1);
            let last = (hit.line as usize + self.options.after_context).min(line_starts.len());
            for number in first..=last {
                if number <= emitted_through {
                    continue;
                }
                let index = number - 1;
                let start = line_starts[index];
                let end = line_end(data, start, line_starts, index);
                let mut line = if matched_lines.binary_search(&(number as u32)).is_ok() {
                    match hits
                        .iter()
                        .find(|candidate| candidate.line as usize == number)
                    {
                        Some(matched) => self.render_hit(data, matched, color),
                        None => OutputLine {
                            line: number as u32,
                            text: data[start..end].to_vec(),
                            matched: true,
                            group: 0,
                            column: 1,
                            byte_offset: start as u64,
                            highlights: None,
                        },
                    }
                } else {
                    OutputLine {
                        line: number as u32,
                        text: data[start..end].to_vec(),
                        matched: false,
                        group: 0,
                        column: 1,
                        byte_offset: start as u64,
                        highlights: None,
                    }
                };
                line.group = group;
                out.push(line);
                emitted_through = number;
            }
            previous = Some(hit.line as usize);
        }
        out
    }

    /// One record per individual match, carrying the match's byte range so
    /// `-o` and `-r` can print exactly the matched text.
    ///
    /// `--max-count` limits matching *lines* (as in ripgrep), so every match
    /// on an accepted line is still reported: `-o -m1` on "foo foo" prints
    /// both matches from the first line.
    fn collect_matches(&self, data: &[u8], line_starts: &[usize]) -> (Vec<LineHit>, u64) {
        let mut hits = Vec::new();
        let mut match_count = 0u64;
        let mut lines_emitted = 0usize;
        let mut last_line = 0u32;
        for found in self.regex.find_iter(data) {
            let line = (line_index_of(line_starts, found.start()) + 1) as u32;
            if line != last_line {
                if self
                    .options
                    .max_count
                    .is_some_and(|max| lines_emitted >= max)
                {
                    break;
                }
                lines_emitted += 1;
                last_line = line;
            }
            match_count += 1;
            let line_start = line_starts[line as usize - 1];
            hits.push(LineHit {
                line,
                start: found.start(),
                end: found.end(),
                whole_line: false,
                column: (found.start() - line_start + 1) as u32,
                byte_offset: found.start() as u64,
            });
        }
        (hits, match_count)
    }

    /// One record per line containing at least one match, carrying the whole
    /// line's range. This is ripgrep's default output shape.
    fn collect_matching_lines(&self, data: &[u8], line_starts: &[usize]) -> (Vec<LineHit>, u64) {
        let mut hits: Vec<LineHit> = Vec::new();
        let mut match_count = 0u64;
        let mut last_line = 0u32;
        for found in self.regex.find_iter(data) {
            let line = (line_index_of(line_starts, found.start()) + 1) as u32;
            if line == last_line {
                // Additional matches on an accepted line still count.
                match_count += 1;
                continue;
            }
            if self.limit_reached(hits.len()) {
                break;
            }
            match_count += 1;
            last_line = line;
            let index = line as usize - 1;
            let start = line_starts[index];
            hits.push(LineHit {
                line,
                start,
                end: line_end(data, start, line_starts, index),
                whole_line: true,
                // The column of the first match on the line, as ripgrep
                // reports for line-oriented output.
                column: (found.start() - start + 1) as u32,
                byte_offset: start as u64,
            });
        }
        (hits, match_count)
    }

    /// Every line that does *not* match. `-v` is inherently line-oriented:
    /// ripgrep applies it per line, not to the whole file.
    fn collect_non_matching_lines(
        &self,
        data: &[u8],
        line_starts: &[usize],
    ) -> (Vec<LineHit>, u64) {
        // An empty file has no lines at all; the `line_starts` sentinel would
        // otherwise make `-v` report one phantom empty line.
        if data.is_empty() {
            return (Vec::new(), 0);
        }
        let mut hits = Vec::new();
        for index in 0..line_starts.len() {
            let start = line_starts[index];
            let end = line_end(data, start, line_starts, index);
            if self.regex.is_match(&data[start..end]) {
                continue;
            }
            if self.limit_reached(hits.len()) {
                break;
            }
            hits.push(LineHit {
                line: (index + 1) as u32,
                start,
                end,
                whole_line: true,
                column: 1,
                byte_offset: start as u64,
            });
        }
        // With `-v`, `--count-matches` counts the lines that were reported
        // (the non-matching ones), not the lines that matched the pattern.
        let reported = hits.len() as u64;
        (hits, reported)
    }

    fn limit_reached(&self, emitted: usize) -> bool {
        self.options.max_count.is_some_and(|max| emitted >= max)
    }
}

/// One record to print: a byte range plus the line it belongs to.
///
/// `whole_line` distinguishes the default line-oriented output from `-o`/`-r`,
/// which print only the matched bytes.
#[derive(Debug, Clone, Copy)]
struct LineHit {
    line: u32,
    start: usize,
    end: usize,
    whole_line: bool,
    /// 1-based byte column of the reported range within its line.
    column: u32,
    /// Absolute byte offset of the reported range in the file.
    byte_offset: u64,
}

/// Expand `$0`, `$1`, `${name}` and `$$` against one match.
///
/// `haystack` is the buffer the capture offsets refer to (a line slice, or a
/// single match for `-o -r`).
fn expand_replacement(
    captures: &regex_automata::util::captures::Captures,
    haystack: &[u8],
    replacement: &str,
    out: &mut Vec<u8>,
) {
    let bytes = replacement.as_bytes();
    let mut at = 0usize;
    while at < bytes.len() {
        if bytes[at] != b'$' {
            out.push(bytes[at]);
            at += 1;
            continue;
        }
        at += 1;
        if at >= bytes.len() {
            out.push(b'$');
            break;
        }
        match bytes[at] {
            b'$' => {
                out.push(b'$');
                at += 1;
            }
            b'{' => {
                let start = at + 1;
                let Some(close) = bytes[start..].iter().position(|&b| b == b'}') else {
                    // Unterminated: treat the `$` literally.
                    out.extend_from_slice(&bytes[at - 1..]);
                    break;
                };
                let name = &replacement[start..start + close];
                append_capture(captures, haystack, name, out);
                at = start + close + 1;
            }
            byte if byte.is_ascii_alphanumeric() || byte == b'_' => {
                let start = at;
                while at < bytes.len() && (bytes[at].is_ascii_alphanumeric() || bytes[at] == b'_') {
                    at += 1;
                }
                let name = &replacement[start..at];
                append_capture(captures, haystack, name, out);
            }
            _ => out.push(b'$'),
        }
    }
}

fn append_capture(
    captures: &regex_automata::util::captures::Captures,
    haystack: &[u8],
    name: &str,
    out: &mut Vec<u8>,
) {
    let group = match name.parse::<usize>() {
        Ok(index) => captures.get_group(index),
        Err(_) => captures.get_group_by_name(name),
    };
    if let Some(span) = group {
        out.extend_from_slice(&haystack[span.start..span.end]);
    }
}

/// One printable record.
///
/// The printed bytes are owned rather than referenced: results are formatted
/// after every file has been scanned in parallel, and re-reading files at print
/// time would trade one full pass of IO for the memory this avoids. Summary
/// modes (`-l`, `-c`) never build these at all, so the cost is paid only when
/// there is output to print — and `--max-count` bounds it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutputLine {
    /// 1-based line number.
    pub line: u32,
    /// The bytes to print: the whole line, or just the match for `-o`/`-r`.
    pub text: Vec<u8>,
    /// False for `-A`/`-B` context lines.
    pub matched: bool,
    /// Identifies a contiguous context group; a change means print `--`.
    pub group: u32,
    /// 1-based byte column of the reported range.
    pub column: u32,
    /// Absolute byte offset of the reported range.
    pub byte_offset: u64,
    /// Byte ranges to paint when `--color` is active, relative to `text`.
    /// `None` outside colour mode (or for lines with nothing to highlight), so
    /// piped output pays nothing for the ANSI machinery.
    pub highlights: Option<Box<[(usize, usize)]>>,
}

/// Everything one file contributed.
#[derive(Debug, Clone, Default)]
pub struct FileResult {
    pub file: u32,
    pub matched: bool,
    pub lines: Vec<OutputLine>,
    /// Matching lines (or matches, with `--count-matches`).
    pub count: usize,
    pub match_count: u64,
    /// Distinct lines that matched (or, with `-v`, were reported).
    pub matched_lines: usize,
    pub bytes: u64,
}

/// Running totals for `--stats`.
#[derive(Debug, Default)]
pub struct Tally {
    pub files_searched: AtomicU64,
    pub files_matched: AtomicU64,
    pub bytes_searched: AtomicU64,
    pub matches: AtomicU64,
}

impl Tally {
    pub fn add(&self, result: &FileResult) {
        self.files_searched.fetch_add(1, Ordering::Relaxed);
        self.bytes_searched
            .fetch_add(result.bytes, Ordering::Relaxed);
        if result.matched {
            self.files_matched.fetch_add(1, Ordering::Relaxed);
            self.matches
                .fetch_add(result.match_count.max(1), Ordering::Relaxed);
        }
    }

    pub fn snapshot(&self, elapsed_micros: u64) -> Stats {
        Stats {
            files_searched: self.files_searched.load(Ordering::Relaxed),
            files_matched: self.files_matched.load(Ordering::Relaxed),
            bytes_searched: self.bytes_searched.load(Ordering::Relaxed),
            lines_searched: 0,
            matched_lines: 0,
            matches: self.matches.load(Ordering::Relaxed),
            elapsed_micros,
        }
    }
}

impl Stats {
    /// Render ripgrep's `--stats` block to stderr.
    pub fn report(&self, out: &mut impl Write) -> io::Result<()> {
        let secs = self.elapsed_micros as f64 / 1_000_000.0;
        writeln!(out)?;
        writeln!(
            out,
            "{} matches\n{} matched lines\n{} files contained matches\n{} files searched\n{} bytes searched\n{secs:.6} seconds",
            self.matches,
            self.matched_lines,
            self.files_matched,
            self.files_searched,
            self.bytes_searched
        )?;
        Ok(())
    }
}

fn line_index_of(line_starts: &[usize], offset: usize) -> usize {
    match line_starts.binary_search(&offset) {
        Ok(exact) => exact,
        Err(next) => next.saturating_sub(1),
    }
}

fn line_end(data: &[u8], start: usize, line_starts: &[usize], index: usize) -> usize {
    let next = line_starts.get(index + 1).copied();
    match next {
        Some(at) => {
            // Exclude the newline itself.
            let mut end = at - 1;
            if end > start && data[end - 1] == b'\r' {
                end -= 1;
            }
            end
        }
        None => {
            // The final line has no successor span. Its text still ends before
            // the file's trailing newline (if any), otherwise every last-line
            // record gains a blank line.
            let mut end = data.len();
            if end > start && data[end - 1] == b'\n' {
                end -= 1;
            }
            if end > start && data[end - 1] == b'\r' {
                end -= 1;
            }
            end
        }
    }
}

/// Literal runs long enough to prune on, for literal patterns.
fn patterns_literals(patterns: &[String]) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    for pattern in patterns {
        if pattern.len() >= 3 {
            out.push(pattern.as_bytes().to_vec());
        }
    }
    out
}

/// Extract the longest required literal runs from a parsed regex.
///
/// Only *required* literals are usable: a literal under an alternation branch
/// that may not be taken would prune away real matches. Walking the HIR and
/// keeping literals that are reached without crossing an alternation or a
/// repetition is the conservative, sound rule.
pub fn prune_literals(pattern: &str) -> Vec<Vec<u8>> {
    let Ok(hir) = regex_syntax::ParserBuilder::new()
        .utf8(false)
        .build()
        .parse(pattern)
    else {
        return Vec::new();
    };
    let mut out = Vec::new();
    collect_literals(&hir, &mut out);
    // Longest first: the caller intersects the shortest list first, so leading
    // with the most selective literal is what makes pruning cheap.
    out.sort_by_key(|literal| std::cmp::Reverse(literal.len()));
    out.truncate(4);
    out
}

fn collect_literals(hir: &regex_syntax::hir::Hir, out: &mut Vec<Vec<u8>>) {
    use regex_syntax::hir::{HirKind, Literal};
    match hir.kind() {
        HirKind::Literal(Literal(bytes)) => {
            if bytes.len() >= 3 {
                out.push(bytes.to_vec());
            }
        }
        HirKind::Concat(sub) => {
            // A run of adjacent literals can be glued into one longer key.
            let mut run: Vec<u8> = Vec::new();
            for item in sub.iter() {
                match item.kind() {
                    HirKind::Literal(Literal(bytes)) => run.extend_from_slice(bytes),
                    _ => {
                        flush(&mut run, out);
                        collect_literals(item, out);
                    }
                }
            }
            flush(&mut run, out);
        }
        HirKind::Capture(group) => collect_literals(&group.sub, out),
        // A minimum of 0 means the literal is not required.
        HirKind::Repetition(rep) if rep.min >= 1 => collect_literals(&rep.sub, out),
        // Alternation, classes, look-around, and anchors can all skip the
        // literal entirely, so nothing under them is a safe prune key.
        _ => {}
    }
}

fn flush(run: &mut Vec<u8>, out: &mut Vec<Vec<u8>>) {
    if run.len() >= 3 {
        out.push(std::mem::take(run));
    } else {
        run.clear();
    }
}

/// Read a file for search, honouring the size cap and binary policy.
pub fn read_file(
    path: &Path,
    max_filesize: Option<u64>,
    binary: BinaryMode,
) -> io::Result<Vec<u8>> {
    let meta = std::fs::metadata(path)?;
    if !meta.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "not a regular file",
        ));
    }
    if let Some(limit) = max_filesize
        && meta.len() > limit
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "file exceeds --max-filesize",
        ));
    }
    let bytes = std::fs::read(path)?;
    if binary == BinaryMode::Auto && looks_binary(&bytes) {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "binary file"));
    }
    if binary == BinaryMode::Never && std::str::from_utf8(&bytes).is_err() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "not valid UTF-8",
        ));
    }
    Ok(bytes)
}

fn looks_binary(data: &[u8]) -> bool {
    data.iter().take(BINARY_SNIFF).any(|&b| b == 0)
}

pub fn strip_bom(data: &[u8]) -> &[u8] {
    data.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(data)
}

/// Set of file paths that matched, for `-l` / `-L`.
pub fn matched_paths<'a, S: PathSource>(source: &'a S, results: &[FileResult]) -> Vec<&'a [u8]> {
    results
        .iter()
        .filter(|result| result.matched)
        .map(|result| source.get(result.file as usize))
        .collect()
}

/// Sorted union of the line numbers a set of results touches, for tests.
pub fn touched_lines(results: &[FileResult]) -> BTreeSet<u32> {
    results
        .iter()
        .flat_map(|result| result.lines.iter())
        .filter(|line| line.matched)
        .map(|line| line.line)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paths::Paths;

    fn corpus() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("a.txt"),
            b"alpha needle one\nbeta line\nneedle again here\nlast\n",
        )
        .unwrap();
        std::fs::write(dir.path().join("b.txt"), b"no match here\n").unwrap();
        std::fs::write(
            dir.path().join("c.txt"),
            b"start\ncontext above\nneedle line\ncontext below\nend\n",
        )
        .unwrap();
        dir
    }

    fn run(dir: &tempfile::TempDir, options: GrepOptions) -> Vec<(String, Vec<u32>)> {
        let mut names: Vec<String> = std::fs::read_dir(dir.path())
            .unwrap()
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        let mut paths = Paths::new();
        for name in &names {
            paths.push(name.as_bytes());
        }
        let searcher = Searcher::new(options).unwrap();
        let ids: Vec<u32> = (0..paths.len() as u32).collect();
        searcher
            .search(&paths, dir.path(), &ids)
            .into_iter()
            .map(|result| {
                let name = String::from_utf8(paths.get(result.file as usize).to_vec()).unwrap();
                let lines = result.lines.iter().map(|l| l.line).collect();
                (name, lines)
            })
            .collect()
    }

    fn base(patterns: &[&str]) -> GrepOptions {
        GrepOptions {
            patterns: patterns.iter().map(|p| p.to_string()).collect(),
            ..GrepOptions::default()
        }
    }

    #[test]
    fn highlight_ranges_cover_each_match_and_replacement() {
        let options = GrepOptions {
            patterns: vec!["needle".to_string()],
            ..GrepOptions::default()
        };
        let searcher = Searcher::new(options).unwrap();
        assert_eq!(
            searcher.highlight_ranges(b"needle x needle"),
            vec![(0, 6), (9, 15)]
        );
        assert_eq!(
            searcher.replacement_ranges(b"needle x needle", "HEY$0"),
            vec![(0, 9), (12, 21)]
        );
    }

    #[test]
    fn finds_matching_lines_in_path_order() {
        let dir = corpus();
        let got = run(&dir, base(&["needle"]));
        assert_eq!(
            got,
            vec![
                ("a.txt".to_string(), vec![1, 3]),
                ("c.txt".to_string(), vec![3]),
            ]
        );
    }

    #[test]
    fn alternation_and_quantifiers_match_like_ripgrep() {
        let dir = corpus();
        assert_eq!(run(&dir, base(&["alpha|beta"]))[0].1, vec![1, 2]);
        assert_eq!(run(&dir, base(&["ne+dle"]))[0].1, vec![1, 3]);
        assert_eq!(run(&dir, base(&["need.e"]))[0].1, vec![1, 3]);
        assert_eq!(run(&dir, base(&["^beta"]))[0].1, vec![2]);
        assert_eq!(run(&dir, base(&["here$"]))[0].1, vec![3]);
    }

    #[test]
    fn smart_case_matches_ripgrep() {
        let dir = corpus();
        // Lowercase pattern -> case-insensitive.
        assert_eq!(run(&dir, base(&["needle"]))[0].1, vec![1, 3]);
        // Uppercase anywhere in the pattern -> case-sensitive, so `NEEDLE`
        // finds nothing in a lowercase corpus. This is rg's smart case.
        assert!(run(&dir, base(&["NEEDLE"])).is_empty());
        // ...unless the user forces it.
        let mut opts = base(&["NEEDLE"]);
        opts.ignore_case = true;
        assert_eq!(run(&dir, opts)[0].1, vec![1, 3]);
        let mut opts = base(&["needle"]);
        opts.case_sensitive = true;
        assert_eq!(run(&dir, opts)[0].1, vec![1, 3]);
    }

    #[test]
    fn invert_match_on_an_empty_file_reports_nothing() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("empty.txt"), b"").unwrap();
        let mut opts = base(&["needle"]);
        opts.invert_match = true;
        assert!(run(&dir, opts).is_empty());
    }

    #[test]
    fn invert_match_reports_other_lines() {
        let dir = corpus();
        let mut opts = base(&["needle"]);
        opts.invert_match = true;
        let got = run(&dir, opts);
        assert_eq!(got[0].1, vec![2, 4]);
        assert_eq!(got[1], ("b.txt".to_string(), vec![1]));
    }

    #[test]
    fn context_surrounds_matches() {
        let dir = corpus();
        let mut opts = base(&["needle"]);
        opts.before_context = 1;
        opts.after_context = 1;
        let got = run(&dir, opts);
        assert_eq!(got[1].1, vec![2, 3, 4]);
    }

    #[test]
    fn max_count_limits_per_file() {
        let dir = corpus();
        let mut opts = base(&["needle"]);
        opts.max_count = Some(1);
        assert_eq!(run(&dir, opts)[0].1, vec![1]);
    }

    #[test]
    fn empty_pattern_is_rejected() {
        assert!(Searcher::new(base(&[""])).is_err());
        assert!(Searcher::new(base(&["a\nb"])).is_err());
    }

    #[test]
    fn invalid_regex_is_reported() {
        let err = Searcher::new(base(&["a(b"])).unwrap_err();
        assert!(err.contains("regex"), "{err}");
    }

    #[test]
    fn fixed_strings_escapes_metacharacters() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("f.txt"), b"a.b\naxb\n").unwrap();
        let mut opts = base(&["a.b"]);
        opts.fixed_strings = true;
        assert_eq!(run(&dir, opts)[0].1, vec![1]);
        // As a regex, `.` matches any byte, so both lines match.
        assert_eq!(run(&dir, base(&["a.b"]))[0].1, vec![1, 2]);
    }

    fn texts(dir: &tempfile::TempDir, options: GrepOptions) -> Vec<String> {
        let mut paths = Paths::new();
        paths.push(b"f.txt");
        let searcher = Searcher::new(options).unwrap();
        let results = searcher.search(&paths, dir.path(), &[0]);
        results
            .into_iter()
            .flat_map(|result| result.lines)
            .map(|line| String::from_utf8(line.text).unwrap())
            .collect()
    }

    #[test]
    fn line_regexp_anchors_the_whole_line() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("f.txt"), b"foo\nfoobar\n foo\n").unwrap();
        let mut opts = base(&["foo"]);
        opts.line_regexp = true;
        assert_eq!(texts(&dir, opts), vec!["foo"]);
    }

    #[test]
    fn word_regexp_reports_the_match_without_its_delimiters() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("f.txt"), b"foo foobar bar foo\n").unwrap();
        let mut opts = base(&["foo"]);
        opts.word = true;
        opts.only_matching = true;
        assert_eq!(texts(&dir, opts), vec!["foo", "foo"]);
    }

    #[test]
    fn replace_rewrites_the_whole_line_and_expands_captures() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("f.txt"), b"a foo b\nfoo again\n").unwrap();
        let mut opts = base(&["foo"]);
        opts.replace = Some("X".to_string());
        assert_eq!(texts(&dir, opts), vec!["a X b", "X again"]);

        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("f.txt"), b"a1 b2\n").unwrap();
        let mut opts = base(&["([a-z])([0-9])"]);
        opts.replace = Some("[$1]".to_string());
        assert_eq!(texts(&dir, opts), vec!["[a] [b]"]);
    }

    #[test]
    fn only_matching_with_replace_prints_only_the_replacement() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("f.txt"), b"a foo b\nfoo again\n").unwrap();
        let mut opts = base(&["foo"]);
        opts.replace = Some("Y".to_string());
        opts.only_matching = true;
        assert_eq!(texts(&dir, opts), vec!["Y", "Y"]);
    }

    #[test]
    fn overlapping_context_windows_do_not_repeat_lines() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("f.txt"), b"hit\nhit\nmid\nhit\n").unwrap();
        let mut opts = base(&["hit"]);
        opts.before_context = 1;
        opts.after_context = 1;
        let got = run(&dir, opts);
        assert_eq!(got[0].1, vec![1, 2, 3, 4]);
    }

    #[test]
    fn only_matching_and_replace_report_the_match_not_the_line() {
        let dir = corpus();
        let mut opts = base(&["needle"]);
        opts.only_matching = true;
        assert_eq!(run(&dir, opts)[0].1, vec![1, 3]);

        let mut opts = base(&["needle"]);
        opts.replace = Some("[HIT]".to_string());
        assert_eq!(run(&dir, opts)[0].1, vec![1, 3]);
    }

    #[test]
    fn prune_literals_are_never_unsound() {
        assert_eq!(prune_literals("needle"), vec![b"needle".to_vec()]);
        // `ne+dle` always ends in "dle", so that is a sound required key even
        // though the "e" run is unbounded.
        assert_eq!(prune_literals("ne+dle"), vec![b"dle".to_vec()]);
        // Alternation: neither branch is required, so nothing can be pruned.
        assert!(prune_literals("needle|other").is_empty());
        assert!(prune_literals("ab").is_empty());
        // The parser already collapses a plain concat into one literal.
        assert_eq!(prune_literals("(?:foo)barbaz"), vec![b"foobarbaz".to_vec()]);
        // Optional and optional-bounded literals are not required.
        assert!(prune_literals(".*").is_empty());
        assert!(prune_literals("a{2,3}").is_empty());
        // An optional prefix does not make the suffix optional: "def" is
        // required by both branches, so pruning on it is sound.
        assert_eq!(prune_literals("(abc)?def"), vec![b"def".to_vec()]);
    }

    #[test]
    fn regex_searcher_prunes_on_its_required_literal() {
        let searcher = Searcher::new(base(&["needle"])).unwrap();
        assert_eq!(searcher.prune_keys(), &[b"needle".to_vec()]);

        // Smart case adds `(?i)` to the matcher; pruning must still see the
        // literal (the trigram index folds case itself).
        let sensitive = Searcher::new(base(&["Needle"])).unwrap();
        assert_eq!(sensitive.prune_keys(), &[b"Needle".to_vec()]);
    }

    #[test]
    fn fixed_string_searcher_prunes_on_the_literal() {
        let searcher = Searcher::new({
            let mut options = base(&["needle"]);
            options.fixed_strings = true;
            options
        })
        .unwrap();
        assert_eq!(searcher.prune_keys(), &[b"needle".to_vec()]);
    }

    #[test]
    fn summary_modes_decide_without_formatting() {
        let dir = corpus();
        let mut opts = base(&["needle"]);
        opts.files_with_matches = true;
        let results = {
            let mut paths = Paths::new();
            for name in ["a.txt", "b.txt", "c.txt"] {
                paths.push(name.as_bytes());
            }
            let searcher = Searcher::new(opts).unwrap();
            let ids: Vec<u32> = (0..paths.len() as u32).collect();
            searcher.search(&paths, dir.path(), &ids)
        };
        let matched: Vec<u32> = results
            .iter()
            .filter(|r| r.matched)
            .map(|r| r.file)
            .collect();
        assert_eq!(matched, vec![0, 2]);
    }

    #[test]
    fn summary_reports_are_well_formed() {
        let stats = Stats {
            files_searched: 10,
            files_matched: 3,
            bytes_searched: 4096,
            lines_searched: 0,
            matched_lines: 4,
            matches: 7,
            elapsed_micros: 1_500_000,
        };
        let mut buf = Vec::new();
        stats.report(&mut buf).unwrap();
        let text = String::from_utf8(buf).unwrap();
        assert!(text.contains("7 matches"), "{text}");
        assert!(text.contains("4 matched lines"), "{text}");
        assert!(text.contains("3 files contained matches"), "{text}");
        assert!(text.contains("1.500000 seconds"), "{text}");
    }

    #[test]
    fn oversized_files_are_skipped_not_read() {
        let dir = tempfile::tempdir().unwrap();
        let big = dir.path().join("big.bin");
        std::fs::write(&big, vec![b'a'; 4096]).unwrap();
        let err = read_file(&big, Some(1024), BinaryMode::Text).unwrap_err();
        assert!(err.to_string().contains("max-filesize"), "{err}");
        assert!(read_file(&big, None, BinaryMode::Text).is_ok());
    }

    #[test]
    fn binary_policy_is_respected() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("bin");
        std::fs::write(&path, b"needle\0more").unwrap();
        assert!(read_file(&path, None, BinaryMode::Auto).is_err());
        assert!(read_file(&path, None, BinaryMode::Text).is_ok());
    }

    #[test]
    fn line_indexing_is_correct_at_boundaries() {
        let starts = vec![0usize, 6, 11];
        assert_eq!(line_index_of(&starts, 0), 0);
        assert_eq!(line_index_of(&starts, 5), 0);
        assert_eq!(line_index_of(&starts, 6), 1);
        assert_eq!(line_index_of(&starts, 10), 1);
        assert_eq!(line_index_of(&starts, 11), 2);
    }
}
