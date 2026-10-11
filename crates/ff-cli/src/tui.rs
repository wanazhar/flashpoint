use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use crossterm::execute;
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;
use ratatui::layout::{Constraint, Direction, Layout};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, List, ListItem, Paragraph, Wrap};

use ff_core::index::Index;
use ff_core::paths::{OwnedSource, PathSource};
use ff_core::session::Session;

/// Enough headroom for scrolling without retaining hundreds of thousands of hits.
const RESULT_LIMIT: usize = 512;
const PREVIEW_BYTES: usize = 16 * 1024;

pub fn run_tui(_seed_index: Option<Index>, no_index: bool) -> Result<(), String> {
    let cwd = std::env::current_dir().map_err(|err| err.to_string())?;
    let source = load_source(&cwd, no_index)?;
    let root = match &source {
        OwnedSource::Index(index) => index.root().to_path_buf(),
        OwnedSource::Paths(_) => cwd.clone(),
    };
    let stale = match &source {
        OwnedSource::Index(index) => {
            ff_core::daemon::index_looks_stale(index.root(), index.built_at())
        }
        OwnedSource::Paths(_) => false,
    };

    enable_raw_mode().map_err(|e| e.to_string())?;
    let mut stdout = io::stdout();
    execute!(stdout, EnterAlternateScreen).map_err(|e| e.to_string())?;
    let backend = CrosstermBackend::new(stdout);
    let mut terminal = Terminal::new(backend).map_err(|e| e.to_string())?;

    // Borrow the source through an Arc so the 'static boost closure can also
    // resolve index → path without copying the arena.
    let source = std::sync::Arc::new(source);
    let mut session = Session::with_limit(source.as_ref(), RESULT_LIMIT);
    // Boost previously-selected files: load the frecency map once, then look
    // each candidate up lazily inside the ranking closure.
    let frecency = std::sync::Arc::new(ff_core::frecency::FrecencyStore::load_for(&cwd));
    let boost_table = Arc::clone(&frecency);
    let boost_source = Arc::clone(&source);
    session.set_boost(move |index| {
        let path = boost_source.get(index);
        boost_table.boost(path)
    });
    let _ = session.set_query("");
    let mut input = String::new();
    let mut selected: usize = 0;
    let mut dirty = true;
    let mut show_preview = true;
    let mut chosen: Option<Vec<u8>> = None;

    let result = (|| -> Result<(), String> {
        loop {
            if dirty {
                draw(
                    &mut terminal,
                    &source,
                    &root,
                    &session,
                    &input,
                    selected,
                    stale,
                    show_preview,
                )?;
                dirty = false;
            }

            if !event::poll(Duration::from_millis(50)).map_err(|e| e.to_string())? {
                continue;
            }
            let Event::Key(key) = event::read().map_err(|e| e.to_string())? else {
                continue;
            };
            if key.kind != KeyEventKind::Press {
                continue;
            }

            match key.code {
                KeyCode::Esc => break,
                KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => break,
                KeyCode::Char('q') if key.modifiers.contains(KeyModifiers::CONTROL) => break,
                KeyCode::Char('p') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                    show_preview = !show_preview;
                    dirty = true;
                }
                KeyCode::Enter => {
                    let res = session.results();
                    if !res.is_empty() {
                        let idx = selected.min(res.len() - 1);
                        chosen = Some(source.get(res[idx].index as usize).to_vec());
                    }
                    break;
                }
                KeyCode::Backspace => {
                    if input.pop().is_some() {
                        let started = Instant::now();
                        let _ = session.set_query(&input);
                        trace_keystroke(started);
                        selected = 0;
                        dirty = true;
                    }
                }
                KeyCode::Char('u') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                    if !input.is_empty() {
                        input.clear();
                        let _ = session.set_query("");
                        selected = 0;
                        dirty = true;
                    }
                }
                KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                    input.push(c);
                    let started = Instant::now();
                    let _ = session.set_query(&input);
                    trace_keystroke(started);
                    selected = 0;
                    dirty = true;
                }
                KeyCode::Down | KeyCode::Tab => {
                    let n = session.results().len();
                    if n > 0 {
                        selected = (selected + 1).min(n - 1);
                        dirty = true;
                    }
                }
                KeyCode::Up | KeyCode::BackTab => {
                    if selected > 0 {
                        selected -= 1;
                        dirty = true;
                    }
                }
                KeyCode::PageDown => {
                    let n = session.results().len();
                    if n > 0 {
                        selected = (selected + 10).min(n - 1);
                        dirty = true;
                    }
                }
                KeyCode::PageUp => {
                    selected = selected.saturating_sub(10);
                    dirty = true;
                }
                _ => {}
            }
        }
        Ok(())
    })();

    disable_raw_mode().map_err(|e| e.to_string())?;
    execute!(terminal.backend_mut(), LeaveAlternateScreen).map_err(|e| e.to_string())?;

    result?;
    if let Some(path) = chosen {
        // Record the selection so the next session ranks this file higher.
        ff_core::frecency::record(&cwd, &path);
        let mut out = io::stdout().lock();
        out.write_all(&path).map_err(|e| e.to_string())?;
        out.write_all(b"\n").map_err(|e| e.to_string())?;
    }
    Ok(())
}

fn load_source(cwd: &Path, no_index: bool) -> Result<OwnedSource, String> {
    if !no_index {
        if let Ok(idx_path) = ff_core::index::index_path_for(cwd) {
            if let Ok(idx) = Index::open(&idx_path, cwd) {
                return Ok(OwnedSource::from_index(idx));
            }
        }
    }
    Ok(OwnedSource::from_paths(ff_core::walk::collect_files_relative(
        cwd,
    )))
}

#[allow(clippy::too_many_arguments)]
fn draw(
    terminal: &mut Terminal<CrosstermBackend<io::Stdout>>,
    source: &OwnedSource,
    root: &Path,
    session: &Session<'_, OwnedSource>,
    input: &str,
    selected: usize,
    stale: bool,
    show_preview: bool,
) -> Result<(), String> {
    let results = session.results();
    let preview_path = results.get(selected).map(|r| {
        let mut full = PathBuf::from(root);
        full.push(std::ffi::OsStr::from_bytes(source.get(r.index as usize)));
        full
    });
    let preview_text = preview_path
        .as_ref()
        .map(|p| read_preview(p))
        .unwrap_or_default();

    terminal
        .draw(|f| {
            let outer = Layout::default()
                .direction(Direction::Vertical)
                .constraints([
                    Constraint::Length(3),
                    Constraint::Min(1),
                    Constraint::Length(1),
                ])
                .split(f.area());

            let title = if stale {
                "ff  [index may be stale — run ff --refresh]"
            } else {
                "ff  (Enter select · Esc quit · ↑↓ move · Ctrl-p preview)"
            };
            let query_line = format!("> {input}");
            let p = Paragraph::new(query_line)
                .block(Block::default().borders(Borders::ALL).title(title));
            f.render_widget(p, outer[0]);

            let body = if show_preview {
                Layout::default()
                    .direction(Direction::Horizontal)
                    .constraints([Constraint::Percentage(55), Constraint::Percentage(45)])
                    .split(outer[1])
            } else {
                Layout::default()
                    .direction(Direction::Horizontal)
                    .constraints([Constraint::Percentage(100)])
                    .split(outer[1])
            };

            let height = body[0].height.saturating_sub(2) as usize;
            let height = height.max(1);
            let view_start = selected.saturating_sub(height.saturating_sub(1));
            let items: Vec<ListItem> = results
                .iter()
                .skip(view_start)
                .take(height)
                .enumerate()
                .map(|(row, r)| {
                    let absolute = view_start + row;
                    let pstr = String::from_utf8_lossy(source.get(r.index as usize));
                    let style = if absolute == selected {
                        Style::default()
                            .fg(Color::Black)
                            .bg(Color::Cyan)
                            .add_modifier(Modifier::BOLD)
                    } else {
                        Style::default()
                    };
                    ListItem::new(Line::from(Span::styled(pstr.to_string(), style)))
                })
                .collect();
            let list = List::new(items).block(Block::default().borders(Borders::ALL).title("files"));
            f.render_widget(list, body[0]);

            if show_preview {
                let preview_title = preview_path
                    .as_ref()
                    .map(|p| {
                        p.strip_prefix(root)
                            .unwrap_or(p)
                            .display()
                            .to_string()
                    })
                    .unwrap_or_else(|| "(no selection)".into());
                let preview = Paragraph::new(preview_text.clone())
                    .wrap(Wrap { trim: false })
                    .block(
                        Block::default()
                            .borders(Borders::ALL)
                            .title(format!("preview · {preview_title}")),
                    );
                f.render_widget(preview, body[1]);
            }

            let status = format!(
                " {} matches (cap {RESULT_LIMIT}) · {} files indexed ",
                results.len(),
                source.len(),
            );
            f.render_widget(Paragraph::new(status), outer[2]);
        })
        .map_err(|e| e.to_string())?;
    Ok(())
}

fn read_preview(path: &Path) -> String {
    use std::io::Read;
    let Ok(mut file) = std::fs::File::open(path) else {
        return String::from("<unreadable>");
    };
    let mut buf = vec![0u8; PREVIEW_BYTES];
    let Ok(n) = file.read(&mut buf) else {
        return String::from("<unreadable>");
    };
    buf.truncate(n);
    if buf.iter().take(512).any(|&b| b == 0) {
        return String::from("<binary>");
    }
    let text = String::from_utf8_lossy(&buf);
    // Cap displayed lines so ratatui stays snappy.
    text.lines().take(200).collect::<Vec<_>>().join("\n")
}

fn trace_keystroke(started: Instant) {
    if std::env::var_os("FF_TIMING").is_some() {
        eprintln!("ff tui: keystroke→rank: {:.1?}", started.elapsed());
    }
}

// OsStrExt for from_bytes on Unix.
use std::os::unix::ffi::OsStrExt;
