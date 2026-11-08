//! ripgrep-compatible output formatting.
//!
//! Every mode renders from the same [`FileResult`] set, so `-l`, `-c`, `--json`
//! and the default `path:line:text` can never disagree about what matched.

use std::io::{self, Write};
use std::path::Path;

use fpt_core::paths::PathSource;
use fpt_core::search::{FileResult, Searcher, Stats};

/// ANSI sequences used by `--color`; the leading reset clears whatever style
/// the terminal (or a previous field) left active.
const RESET: &[u8] = b"\x1b[0m";
const PATH_COLOR: &[u8] = b"\x1b[0m\x1b[35m";
const LINE_COLOR: &[u8] = b"\x1b[0m\x1b[32m";
const MATCH_COLOR: &[u8] = b"\x1b[0m\x1b[1m\x1b[31m";

/// Write every result in the configured format.
pub fn write_matches<S: PathSource>(
    source: &S,
    root: &Path,
    results: &[FileResult],
    searcher: &Searcher,
    stats: &Stats,
) -> Result<(), String> {
    let options = searcher.options();
    let color = options.color.enabled();
    let mut out = io::BufWriter::with_capacity(512 * 1024, io::stdout().lock());

    if options.json {
        for result in results {
            let raw = source.get(result.file as usize);
            write_json_file(&mut out, raw, root, result)?;
        }
    } else if options.count || options.count_matches {
        // `-c` takes precedence over `-l`/`-L` (ripgrep does the same).
        let record = record_separator(options.null_separator);
        for result in results {
            let count = if options.count_matches {
                result.match_count
            } else {
                result.count as u64
            };
            write_path(&mut out, source.get(result.file as usize), color).map_err(err)?;
            write!(out, ":{count}").map_err(err)?;
            out.write_all(record).map_err(err)?;
        }
    } else if options.files_with_matches || options.files_without_match {
        let record = record_separator(options.null_separator);
        for result in results.iter().filter(|result| result.matched) {
            write_path(&mut out, source.get(result.file as usize), color).map_err(err)?;
            out.write_all(record).map_err(err)?;
        }
    } else if !options.heading {
        // One record per line. With context, a `--` separates non-contiguous
        // groups, including at file boundaries (as ripgrep does).
        let record = record_separator(options.null_separator);
        let has_context = options.before_context > 0 || options.after_context > 0;
        let mut wrote_file = false;
        for result in results {
            if wrote_file && has_context {
                out.write_all(b"--\n").map_err(err)?;
            }
            wrote_file = true;
            let raw = source.get(result.file as usize);
            let mut previous_group: Option<u32> = None;
            for line in &result.lines {
                if has_context && previous_group.is_some_and(|group| group != line.group) {
                    out.write_all(b"--\n").map_err(err)?;
                }
                previous_group = Some(line.group);
                write_record(&mut out, raw, line, record, searcher, color)?;
            }
        }
    } else {
        // Heading mode: the filename once per file, a blank line between files,
        // and `--` between non-contiguous context groups.
        let mut wrote_file = false;
        for result in results {
            if result.lines.is_empty() {
                continue;
            }
            if wrote_file {
                out.write_all(b"\n").map_err(err)?;
            }
            wrote_file = true;
            let raw = source.get(result.file as usize);
            if !options.no_filename {
                let path = String::from_utf8_lossy(raw);
                write_path(&mut out, path.as_bytes(), color).map_err(err)?;
                out.write_all(b"\n").map_err(err)?;
            }
            let mut previous_group: Option<u32> = None;
            for line in &result.lines {
                if previous_group.is_some_and(|g| g != line.group) {
                    out.write_all(b"--\n").map_err(err)?;
                }
                previous_group = Some(line.group);
                write_context_record(&mut out, line, searcher, color)?;
            }
        }
    }

    out.flush().map_err(err)?;
    if options.stats {
        let mut stderr = io::stderr();
        stats.report(&mut stderr).map_err(err)?;
    }
    Ok(())
}

fn err(error: io::Error) -> String {
    error.to_string()
}

fn record_separator(null: bool) -> &'static [u8] {
    if null { b"\0" } else { b"\n" }
}

fn write_path<W: Write>(out: &mut W, path: &[u8], color: bool) -> io::Result<()> {
    if color {
        out.write_all(PATH_COLOR)?;
        out.write_all(path)?;
        out.write_all(RESET)
    } else {
        out.write_all(path)
    }
}

fn write_line_number<W: Write>(out: &mut W, line: u32, color: bool) -> io::Result<()> {
    if color {
        out.write_all(LINE_COLOR)?;
        write!(out, "{line}")?;
        out.write_all(RESET)
    } else {
        write!(out, "{line}")
    }
}

fn write_record<W: Write>(
    out: &mut W,
    raw: &[u8],
    line: &fpt_core::search::OutputLine,
    record: &[u8],
    searcher: &Searcher,
    color: bool,
) -> Result<(), String> {
    let options = searcher.options();
    let separator = if line.matched { ':' } else { '-' };
    if !options.no_filename {
        write_path(out, raw, color).map_err(err)?;
        write!(out, "{separator}").map_err(err)?;
    }
    write_line_number(out, line.line, color).map_err(err)?;
    // Context lines never carry column/offset fields, even when requested.
    if line.matched && (options.column || options.vimgrep) {
        write!(out, "{separator}{}", line.column).map_err(err)?;
    }
    if line.matched && options.byte_offset {
        write!(out, "{separator}{}", line.byte_offset).map_err(err)?;
    }
    write!(out, "{separator}").map_err(err)?;
    write_line_text(out, line, color).map_err(err)?;
    out.write_all(record).map_err(err)
}

/// A record under a filename heading: the path is printed once above, so the
/// line begins with the line number and uses `:` for matches / `-` for context.
fn write_context_record<W: Write>(
    out: &mut W,
    line: &fpt_core::search::OutputLine,
    searcher: &Searcher,
    color: bool,
) -> Result<(), String> {
    let options = searcher.options();
    let separator = if line.matched { ':' } else { '-' };
    write_line_number(out, line.line, color).map_err(err)?;
    if line.matched && (options.column || options.vimgrep) {
        write!(out, "{separator}{}", line.column).map_err(err)?;
    }
    if line.matched && options.byte_offset {
        write!(out, "{separator}{}", line.byte_offset).map_err(err)?;
    }
    write!(out, "{separator}").map_err(err)?;
    write_line_text(out, line, color).map_err(err)?;
    out.write_all(b"\n").map_err(err)
}

/// Emit a record's bytes, wrapping the spans recorded during search in match
/// colour when `--color` is active.
fn write_line_text<W: Write>(
    out: &mut W,
    line: &fpt_core::search::OutputLine,
    color: bool,
) -> io::Result<()> {
    match (&line.highlights, color && line.matched) {
        (Some(ranges), true) => write_highlighted(out, &line.text, ranges),
        _ => out.write_all(&line.text),
    }
}

fn write_highlighted<W: Write>(
    out: &mut W,
    text: &[u8],
    ranges: &[(usize, usize)],
) -> io::Result<()> {
    let mut at = 0usize;
    for &(start, end) in ranges {
        let start = start.min(text.len());
        let end = end.min(text.len());
        if start < at || start >= end {
            continue;
        }
        out.write_all(&text[at..start])?;
        out.write_all(MATCH_COLOR)?;
        out.write_all(&text[start..end])?;
        out.write_all(RESET)?;
        at = end;
    }
    out.write_all(&text[at..])
}

fn write_json_file<W: Write>(
    out: &mut W,
    raw: &[u8],
    root: &Path,
    result: &FileResult,
) -> Result<(), String> {
    let rel = String::from_utf8_lossy(raw).into_owned();
    let quoted = json_string(&rel);
    // Built by concatenation rather than `format!`: JSON is mostly braces, and
    // escaping every one of them makes the template unreadable.
    writeln!(
        out,
        "{{\"type\":\"begin\",\"data\":{{\"path\":{}}}}}",
        quoted
    )
    .map_err(err)?;
    for line in &result.lines {
        let kind = if line.matched { "match" } else { "context" };
        writeln!(
            out,
            "{{\"type\":\"{kind}\",\"data\":{{\"path\":{},\"lines\":{{\"begin\":{}}},\"line_number\":{},\"text\":{}}}}}",
            quoted,
            line.line,
            line.line,
            json_bytes(&line.text)
        )
        .map_err(err)?;
    }
    writeln!(
        out,
        "{{\"type\":\"end\",\"data\":{{\"path\":{},\"stats\":{{\"matches\":{}}}}}}}",
        quoted, result.match_count
    )
    .map_err(err)?;
    let _ = root;
    Ok(())
}

/// Quote a string as a JSON string literal, including the surrounding quotes.
/// Non-ASCII is passed through: `fpt` reports raw bytes like ripgrep does, and
/// the payload is UTF-8 in every case we emit.
pub fn json_string(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for ch in value.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Quote raw bytes as a JSON string, replacing invalid UTF-8 with U+FFFD so
/// the output is always well-formed JSON.
fn json_bytes(bytes: &[u8]) -> String {
    json_string(&String::from_utf8_lossy(bytes))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_string_escapes_control_characters() {
        assert_eq!(json_string("plain"), "\"plain\"");
        assert_eq!(json_string("a\"b\\c"), "\"a\\\"b\\\\c\"");
        assert_eq!(json_string("line\nnext"), "\"line\\nnext\"");
        assert_eq!(json_string("bell\u{7}"), "\"bell\\u0007\"");
        assert_eq!(json_string("caf\u{e9}"), "\"caf\u{e9}\"");
    }

    #[test]
    fn json_bytes_never_emits_invalid_utf8() {
        assert_eq!(json_bytes(&[0xff, 0xfe]), "\"\u{fffd}\u{fffd}\"");
        assert_eq!(json_bytes(b"ok"), "\"ok\"");
    }

    #[test]
    fn record_separator_honours_null() {
        assert_eq!(record_separator(true), b"\0");
        assert_eq!(record_separator(false), b"\n");
    }

    #[test]
    fn highlighting_wraps_matches_and_ignores_out_of_range_spans() {
        let mut out = Vec::new();
        write_highlighted(&mut out, b"a needle b", &[(2, 8), (50, 60)]).unwrap();
        let mut expected = Vec::new();
        expected.extend_from_slice(b"a ");
        expected.extend_from_slice(MATCH_COLOR);
        expected.extend_from_slice(b"needle");
        expected.extend_from_slice(RESET);
        expected.extend_from_slice(b" b");
        assert_eq!(out, expected);
    }

    #[test]
    fn highlighted_records_paint_only_the_recorded_spans() {
        use fpt_core::search::OutputLine;
        let line = OutputLine {
            line: 1,
            text: b"HEYneedle x HEYneedle".to_vec(),
            matched: true,
            group: 0,
            column: 1,
            byte_offset: 0,
            highlights: Some(vec![(0, 9), (12, 21)].into_boxed_slice()),
        };
        let mut out = Vec::new();
        write_line_text(&mut out, &line, true).unwrap();
        let mut expected = Vec::new();
        expected.extend_from_slice(MATCH_COLOR);
        expected.extend_from_slice(b"HEYneedle");
        expected.extend_from_slice(RESET);
        expected.extend_from_slice(b" x ");
        expected.extend_from_slice(MATCH_COLOR);
        expected.extend_from_slice(b"HEYneedle");
        expected.extend_from_slice(RESET);
        assert_eq!(out, expected);
    }
}
