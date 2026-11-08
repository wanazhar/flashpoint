//! Interactive TUI.
//!
//! Design points that matter more than they look:
//!
//! * **The terminal is always restored.** Raw mode and the alternate screen are
//!   released by a guard whose `Drop` runs on the normal path, the error path,
//!   *and* a panic — and a panic hook covers the abort case too. The old code
//!   restored state only on the happy path, so any panic left the user with a
//!   broken shell.
//! * **Ranking and previewing happen off the event loop.** A keystroke never
//!   waits on disk. Results come from a worker thread keyed by query, so slow
//!   keystrokes simply discard stale answers instead of blocking input.
//! * **Scrolling anchors like every other list.** The old view recomputed
//!   `view_start` from the selection, which pinned the cursor to the bottom row.

use std::fs::File;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant};

use crossterm::event::{
    self, DisableMouseCapture, EnableMouseCapture, Event, KeyCode, KeyEvent, KeyEventKind,
    KeyModifiers, MouseButton, MouseEventKind,
};
use crossterm::execute;
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;
use ratatui::layout::{Constraint, Direction, Layout, Rect, Size};
use ratatui::style::{Color, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, List, ListItem, Paragraph, Wrap};

use fpt_core::index::Index;
use fpt_core::matcher::{Ranked, rank_top_k_with_boost};
use fpt_core::paths::{OwnedSource, PathSource};
use fpt_core::session::Session;

/// Rows of results kept in memory. Interactive queries never need more, and a
/// bounded set keeps keystroke latency flat on million-path trees.
const RESULT_LIMIT: usize = 512;
const PREVIEW_BYTES: usize = 64 * 1024;
const MAX_PREVIEW_LINES: usize = 400;
/// Below this width the preview pane is dropped rather than squeezed.
const MIN_SPLIT_WIDTH: u16 = 72;
/// Width of the preview pane once there is room for one.
const PREVIEW_WIDTH: u16 = 46;

/// Restores the terminal no matter how we leave.
///
/// The TUI draws on `/dev/tty`, never stdout: `fpt` is commonly used as
/// `selection=$(fpt)`, where stdout is the pipe the shell reads and only stdin
/// is still the terminal. Drawing on stdout would inject escape sequences into
/// the captured value.
struct TerminalGuard {
    tty: File,
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        let _ = disable_raw_mode();
        let _ = execute!(self.tty, LeaveAlternateScreen, DisableMouseCapture);
        let _ = self.tty.flush();
    }
}

fn open_tty() -> io::Result<File> {
    std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open("/dev/tty")
}

/// Work sent to the background threads.
enum Command {
    /// Re-rank for a new query.
    Rank(String),
    /// (Re)load the preview for a path. `generation` changes whenever the
    /// selection or query changes, so identical requests are cache hits.
    Preview { path: String, generation: u64 },
}

/// A ranking result, tagged so stale answers can be discarded.
struct RankUpdate {
    query: String,
    results: Vec<Ranked>,
    took: Duration,
}

/// A loaded preview.
struct PreviewUpdate {
    path: String,
    text: String,
}

pub fn run(no_index: bool) -> Result<bool, String> {
    let cwd = std::env::current_dir().map_err(|e| e.to_string())?;
    let source = Arc::new(load_source(&cwd, no_index)?);
    let root = match source.as_ref() {
        OwnedSource::Index(index) => index.root().to_path_buf(),
        OwnedSource::Paths(_) => cwd.clone(),
    };
    let stale = match source.as_ref() {
        OwnedSource::Index(index) => fpt_core::daemon::index_is_stale(index),
        OwnedSource::Paths(_) => false,
    };

    install_panic_hook();
    enable_raw_mode().map_err(|e| e.to_string())?;
    let mut tty = open_tty().map_err(|e| e.to_string())?;
    let guard_tty = tty.try_clone().map_err(|e| e.to_string())?;
    execute!(tty, EnterAlternateScreen, EnableMouseCapture).map_err(|e| e.to_string())?;
    let guard = TerminalGuard { tty: guard_tty };
    let mut terminal = Terminal::new(CrosstermBackend::new(tty)).map_err(|e| e.to_string())?;

    let frecency = Arc::new(fpt_core::frecency::FrecencyStore::load_for(&cwd));
    let (rank_tx, rank_rx) = mpsc::channel::<RankUpdate>();
    let (preview_tx, preview_rx) = mpsc::channel::<PreviewUpdate>();
    // One command channel per worker: a single shared `Receiver` cannot be
    // handed to two consumers.
    let (rank_work_tx, rank_work_rx) = mpsc::channel::<Command>();
    let (preview_work_tx, preview_work_rx) = mpsc::channel::<Command>();
    spawn_ranker(
        Arc::clone(&source),
        Arc::clone(&frecency),
        rank_tx,
        rank_work_rx,
    );
    spawn_previewer(
        Arc::clone(&source),
        root.clone(),
        preview_tx,
        preview_work_rx,
    );

    let mut app = App {
        source,
        stale,
        rank_tx: rank_work_tx,
        preview_tx: preview_work_tx,
        input: String::new(),
        query: String::new(),
        results: Vec::new(),
        selected: 0,
        offset: 0,
        checked: Vec::new(),
        show_preview: true,
        show_help: false,
        busy: Duration::ZERO,
        preview: String::new(),
        preview_path: String::new(),
        preview_key: String::new(),
        row_height: 20,
        last_keystroke: Duration::ZERO,
    };
    // The initial (empty-query) ranking, so the list is populated on open.
    let _ = app.rank_tx.send(Command::Rank(String::new()));

    let outcome = event_loop(&mut terminal, &mut app, &rank_rx, &preview_rx);

    // Leave the alternate screen and raw mode *before* printing the accepted
    // paths; output written while the alternate screen is active is discarded
    // when the terminal is restored.
    drop(terminal);
    drop(guard);

    if let Some(paths) = outcome? {
        for path in &paths {
            fpt_core::frecency::record(&cwd, path);
        }
        let mut out = io::stdout().lock();
        for path in &paths {
            out.write_all(path).map_err(|e| e.to_string())?;
            out.write_all(
                b"
",
            )
            .map_err(|e| e.to_string())?;
        }
        out.flush().map_err(|e| e.to_string())?;
    }
    Ok(true)
}

/// Restore the terminal before a panic unwinds, so the shell stays usable.
fn install_panic_hook() {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let _ = disable_raw_mode();
        if let Ok(mut tty) = open_tty() {
            let _ = execute!(tty, LeaveAlternateScreen, DisableMouseCapture);
            let _ = tty.flush();
        }
        previous(info);
    }));
}

struct App {
    source: Arc<OwnedSource>,
    stale: bool,
    rank_tx: Sender<Command>,
    preview_tx: Sender<Command>,
    input: String,
    /// The query the current `results` correspond to.
    query: String,
    results: Vec<Ranked>,
    selected: usize,
    /// First visible row, maintained by scrolling rather than recomputed.
    offset: usize,
    checked: Vec<u32>,
    show_preview: bool,
    show_help: bool,
    busy: Duration,
    preview: String,
    preview_path: String,
    /// `generation:path` the preview currently shows, to avoid refetching.
    preview_key: String,
    /// Viewport height in rows, learned at draw time.
    row_height: usize,
    last_keystroke: Duration,
}

impl App {
    fn selected_path(&self) -> Option<&[u8]> {
        self.results
            .get(self.selected)
            .map(|hit| self.source.get(hit.index as usize))
    }

    fn toggle(&mut self, row: usize) {
        if let Some(hit) = self.results.get(row) {
            let index = hit.index;
            match self.checked.iter().position(|&i| i == index) {
                Some(at) => {
                    self.checked.remove(at);
                }
                None => self.checked.push(index),
            }
        }
    }

    /// Checked paths if any, otherwise the current selection.
    fn accepted(&self) -> Vec<Vec<u8>> {
        if !self.checked.is_empty() {
            return self
                .checked
                .iter()
                .map(|&index| self.source.get(index as usize).to_vec())
                .collect();
        }
        let mut out: Vec<Vec<u8>> = Vec::new();
        if let Some(path) = self.selected_path() {
            out.push(path.to_vec());
        }
        out
    }
}

/// Rank on a worker thread so the event loop never blocks on a large scan.
fn spawn_ranker(
    source: Arc<OwnedSource>,
    frecency: Arc<fpt_core::frecency::FrecencyStore>,
    tx: Sender<RankUpdate>,
    commands: Receiver<Command>,
) {
    std::thread::spawn(move || {
        // The boost closure and the session both need the arena; clone the Arc
        // so the closure does not move out from under the session's borrow.
        let for_boost = Arc::clone(&source);
        let mut session = Session::with_limit(source.as_ref(), RESULT_LIMIT);
        // With no history the boost is always zero; skipping it keeps the
        // initial empty-query ranking from hashing a million paths.
        if !frecency.is_empty() {
            session.set_boost(move |index| frecency.boost(for_boost.get(index)));
        }
        while let Ok(Command::Rank(query)) = commands.recv() {
            let started = Instant::now();
            let results = session.set_query(&query).to_vec();
            let took = started.elapsed();
            if tx
                .send(RankUpdate {
                    query,
                    results,
                    took,
                })
                .is_err()
            {
                break;
            }
        }
    });
}

/// Read preview bytes off the event loop, with a one-entry cache so repeated
/// requests for the same selection cost nothing.
fn spawn_previewer(
    _source: Arc<OwnedSource>,
    root: PathBuf,
    tx: Sender<PreviewUpdate>,
    commands: Receiver<Command>,
) {
    std::thread::spawn(move || {
        let mut cached: Option<(String, String)> = None;
        while let Ok(Command::Preview { path, generation }) = commands.recv() {
            let key = format!("{generation}:{path}");
            let text = match &cached {
                Some((cached_key, text)) if *cached_key == key => text.clone(),
                _ => {
                    let full = root.join(&path);
                    let text = read_preview(&full);
                    cached = Some((key, text.clone()));
                    text
                }
            };
            if tx.send(PreviewUpdate { path, text }).is_err() {
                break;
            }
        }
    });
}

fn event_loop(
    terminal: &mut Terminal<CrosstermBackend<File>>,
    app: &mut App,
    rank_rx: &Receiver<RankUpdate>,
    preview_rx: &Receiver<PreviewUpdate>,
) -> Result<Option<Vec<Vec<u8>>>, String> {
    let mut dirty = true;

    loop {
        // Drain whatever the workers produced without blocking.
        while let Ok(update) = rank_rx.try_recv() {
            // An answer for a query the user has already moved past is stale.
            if update.query != app.query {
                continue;
            }
            app.results = update.results;
            app.busy = update.took;
            app.selected = app.selected.min(app.results.len().saturating_sub(1));
            clamp_offset(app);
            request_preview(app);
            dirty = true;
        }
        while let Ok(update) = preview_rx.try_recv() {
            if update.path == app.preview_path {
                app.preview = update.text;
            }
            dirty = true;
        }
        if dirty {
            terminal
                .draw(|frame| {
                    let area = frame.area();
                    app.row_height = (area.height.saturating_sub(6) as usize).max(1);
                    draw(frame, app);
                })
                .map_err(|e| e.to_string())?;
            dirty = false;
        }

        if !event::poll(Duration::from_millis(30)).map_err(|e| e.to_string())? {
            continue;
        }
        match event::read().map_err(|e| e.to_string())? {
            Event::Key(key) if key.kind == KeyEventKind::Press => {
                let started = Instant::now();
                if handle_key(app, key) {
                    return Ok(Some(app.accepted()));
                }
                app.last_keystroke = started.elapsed();
                dirty = true;
            }
            Event::Mouse(mouse) => {
                let size = terminal.size().map_err(|e| e.to_string())?;
                if handle_mouse(app, &mouse, size) {
                    return Ok(Some(app.accepted()));
                }
                dirty = true;
            }
            _ => {}
        }
    }
}

fn handle_mouse(app: &mut App, mouse: &crossterm::event::MouseEvent, size: Size) -> bool {
    // Rows: 3 for the query block, 2 for the status bar, 2 for the list's own
    // border. The first list row therefore starts at 3.
    const LIST_TOP: u16 = 3;
    app.row_height = size.height.saturating_sub(5).max(1) as usize;

    match mouse.kind {
        MouseEventKind::ScrollDown => move_selection(app, 3),
        MouseEventKind::ScrollUp => move_selection(app, -3),
        MouseEventKind::Down(MouseButton::Left)
            if mouse.row >= LIST_TOP && mouse.column >= 1 && mouse.column + 1 < size.width =>
        {
            let row = (mouse.row - LIST_TOP) as usize + app.offset;
            if row < app.results.len() {
                app.selected = row;
                clamp_offset(app);
                request_preview(app);
            }
        }
        _ => {}
    }
    false
}

/// Best-effort clipboard read for Ctrl-V. Without a clipboard dependency we
/// simply do nothing rather than fail.
fn arboard_like_selection() -> Result<String, ()> {
    Err(())
}

fn handle_key(app: &mut App, key: KeyEvent) -> bool {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);

    match key.code {
        KeyCode::Esc => return true,
        KeyCode::Char('c') | KeyCode::Char('C') if ctrl => return true,
        KeyCode::Char('q') if ctrl => return true,
        KeyCode::Enter => return true,

        KeyCode::Char('?') => app.show_help = !app.show_help,
        KeyCode::Char('p') if ctrl => app.show_preview = !app.show_preview,
        KeyCode::Char('u') if ctrl => {
            if !app.input.is_empty() {
                app.input.clear();
                // Clearing locally is not enough: the list must be repopulated
                // for the empty query (and the ranker told about the change).
                reset_query(app);
            }
        }
        KeyCode::Char('a') if ctrl => {
            app.checked = app.results.iter().map(|hit| hit.index).collect();
        }
        KeyCode::Char('v') if ctrl => {
            // Paste the selection into the query line, like every other fuzzy
            // finder.
            let Ok(text) = arboard_like_selection() else {
                return false;
            };
            app.input.push_str(&text);
            reset_query(app);
        }
        KeyCode::Char('d') if ctrl => app.checked.clear(),
        KeyCode::Tab | KeyCode::Char(' ') => {
            app.toggle(app.selected);
            move_selection(app, 1);
            request_preview(app);
        }
        KeyCode::BackTab => move_selection(app, -1),

        // vim-style movement, plus the arrows
        KeyCode::Char('j') | KeyCode::Down => move_selection(app, 1),
        KeyCode::Char('k') | KeyCode::Up => move_selection(app, -1),
        KeyCode::Char('g') => jump_to(app, 0),
        KeyCode::Char('G') => jump_to(app, app.results.len().saturating_sub(1)),
        KeyCode::Char('D') => {
            let row = (app.selected + 10).min(app.results.len().saturating_sub(1));
            jump_to(app, row);
        }
        KeyCode::Char('U') => {
            jump_to(app, app.selected.saturating_sub(10));
        }
        KeyCode::PageDown => move_selection(app, 10),
        KeyCode::PageUp => move_selection(app, -10),
        KeyCode::Home => jump_to(app, 0),
        KeyCode::End => jump_to(app, app.results.len().saturating_sub(1)),

        KeyCode::Backspace => {
            if app.input.pop().is_some() {
                reset_query(app);
            }
        }
        KeyCode::Char(c) if !ctrl => {
            app.input.push(c);
            reset_query(app);
        }
        _ => {}
    }
    false
}

/// Jump to a row, keeping the viewport and preview in sync.
fn jump_to(app: &mut App, row: usize) {
    if app.results.is_empty() {
        return;
    }
    app.selected = row.min(app.results.len() - 1);
    clamp_offset(app);
    request_preview(app);
}

/// A new query invalidates the selection and the checked set, and asks the
/// ranker for fresh results.
fn reset_query(app: &mut App) {
    app.query = app.input.clone();
    app.selected = 0;
    app.offset = 0;
    app.checked.clear();
    app.results.clear();
    let _ = app.rank_tx.send(Command::Rank(app.query.clone()));
}

/// Scroll-aware movement. This is the piece the old view got wrong: the
/// offset only changes when the selection would leave the viewport.
fn move_selection(app: &mut App, delta: isize) {
    if app.results.is_empty() {
        return;
    }
    let last = app.results.len() - 1;
    let next = if delta.is_negative() {
        app.selected.saturating_sub(delta.unsigned_abs())
    } else {
        app.selected.saturating_add(delta as usize).min(last)
    };
    app.selected = next;
    let height = visible_rows(app);
    if app.selected < app.offset {
        app.offset = app.selected;
    } else if app.selected >= app.offset + height {
        app.offset = app.selected + 1 - height;
    }
    clamp_offset(app);
    request_preview(app);
}

/// Ask the previewer for the selected file, unless we already have it.
fn request_preview(app: &mut App) {
    if !app.show_preview {
        return;
    }
    let Some(path) = app.selected_path() else {
        app.preview.clear();
        app.preview_path.clear();
        return;
    };
    let path = String::from_utf8_lossy(path).into_owned();
    let generation = app.query.len() as u64;
    let key = format!("{generation}:{path}");
    if key == app.preview_key {
        return;
    }
    app.preview_key = key;
    app.preview_path = path.clone();
    app.preview.clear();
    let _ = app.preview_tx.send(Command::Preview { path, generation });
}

fn clamp_offset(app: &mut App) {
    let height = visible_rows(app);
    if app.results.len() <= height {
        app.offset = 0;
    } else if app.offset + height > app.results.len() {
        app.offset = app.results.len() - height;
    }
}

fn visible_rows(app: &App) -> usize {
    app.row_height.max(1)
}

fn read_preview(path: &Path) -> String {
    use std::io::Read;
    let Ok(mut file) = std::fs::File::open(path) else {
        return "<unreadable>".to_string();
    };
    let mut buf = vec![0u8; PREVIEW_BYTES];
    let Ok(n) = file.read(&mut buf) else {
        return "<unreadable>".to_string();
    };
    buf.truncate(n);
    if buf.iter().take(512).any(|&b| b == 0) {
        return "<binary>".to_string();
    }
    let text = String::from_utf8_lossy(&buf);
    text.lines()
        .take(MAX_PREVIEW_LINES)
        .collect::<Vec<_>>()
        .join("\n")
}

fn draw(frame: &mut ratatui::Frame, app: &App) {
    let area = frame.area();
    let outer = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3),
            Constraint::Min(1),
            Constraint::Length(1),
        ])
        .split(area);

    let title = if app.stale {
        " fpt — index may be stale, run `fpt --index` "
    } else {
        " fpt — Enter accept · Esc quit · Tab multi-select · ? help "
    };
    let query = Paragraph::new(Line::from(vec![
        Span::styled("> ", Style::default().fg(Color::Cyan)),
        Span::raw(app.input.clone()),
    ]))
    .block(Block::default().borders(Borders::ALL).title(title));
    frame.render_widget(query, outer[0]);

    let split = app.show_preview && area.width >= MIN_SPLIT_WIDTH;
    let body = if split {
        Layout::default()
            .direction(Direction::Horizontal)
            .constraints([
                Constraint::Min(20),
                Constraint::Length(PREVIEW_WIDTH.min(area.width / 2)),
            ])
            .split(outer[1])
    } else {
        Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Min(1)])
            .split(outer[1])
    };

    draw_results(frame, app, body[0]);

    if split {
        let preview = Paragraph::new(app.preview.as_str())
            .wrap(Wrap { trim: false })
            .block(
                Block::default()
                    .borders(Borders::ALL)
                    .title(format!(" preview · {}", app.preview_path)),
            );
        frame.render_widget(preview, body[1]);
    }

    let status = format!(
        " {} results · {} files · ranked in {} · {} checked{}",
        app.results.len(),
        app.source.len(),
        format_micros(app.busy),
        app.checked.len(),
        if app.checked.is_empty() {
            ""
        } else {
            " · Enter prints them"
        },
    );
    frame.render_widget(Paragraph::new(status), outer[2]);

    if app.show_help {
        draw_help(frame, area);
    }
}

fn draw_results(frame: &mut ratatui::Frame, app: &App, area: Rect) {
    let height = area.height.saturating_sub(2) as usize;
    let height = height.max(1);
    let offset = app.offset.min(app.results.len().saturating_sub(1));
    let items: Vec<ListItem> = app
        .results
        .iter()
        .enumerate()
        .skip(offset)
        .take(height)
        .map(|(row, hit)| {
            let bytes = app.source.get(hit.index as usize);
            let checked = app.checked.contains(&hit.index);
            let base = if row == app.selected {
                Style::default().bg(Color::Cyan).fg(Color::Black)
            } else if checked {
                Style::default().bg(Color::DarkGray).fg(Color::Green)
            } else {
                Style::default()
            };
            let marker = if checked { "[x] " } else { "    " };
            ListItem::new(Line::from(vec![
                Span::styled(marker, base),
                Span::styled(String::from_utf8_lossy(bytes).into_owned(), base),
            ]))
        })
        .collect();
    frame.render_widget(
        List::new(items).block(Block::default().borders(Borders::ALL).title(" files ")),
        area,
    );
}

fn draw_help(frame: &mut ratatui::Frame, area: Rect) {
    let text = [
        "Enter        accept the selection (or everything checked)",
        "Esc / Ctrl-C quit without printing",
        "Tab / Space  toggle the current row",
        "Ctrl-A/D     check all / clear the checked set",
        "↑ ↓ j k      move · PageUp/Down or Ctrl-U/D for pages",
        "g / G        jump to the first / last row",
        "Backspace    delete a character · Ctrl-U clears the query",
        "Ctrl-P       toggle the preview pane",
        "Mouse        click a row, scroll the list",
        "?            close this help",
    ]
    .join("\n");
    let width = area.width.saturating_sub(8).clamp(20, 60);
    let height = 13;
    let popup = Rect {
        x: area.x + (area.width.saturating_sub(width)) / 2,
        y: area.y + (area.height.saturating_sub(height)) / 2,
        width,
        height,
    };
    frame.render_widget(Clear, popup);
    frame.render_widget(
        Paragraph::new(text).block(Block::default().borders(Borders::ALL).title(" keys ")),
        popup,
    );
}

fn format_micros(duration: Duration) -> String {
    format!("{:.1?}", duration)
}

fn load_source(cwd: &Path, no_index: bool) -> Result<OwnedSource, String> {
    if !no_index
        && let Ok(index_path) = fpt_core::index::index_path_for(cwd)
        && let Ok(index) = Index::open(&index_path, cwd)
    {
        return Ok(OwnedSource::from_index(index));
    }
    Ok(OwnedSource::from_paths(
        fpt_core::walk::collect_files_relative(cwd),
    ))
}

// Keep the ranking entry point reachable for tests and future modes.
#[allow(dead_code)]
fn rank_now<S: fpt_core::paths::PathSource>(source: &S, query: &str) -> Vec<Ranked> {
    rank_top_k_with_boost(source, query, RESULT_LIMIT, fpt_core::matcher::no_boost)
}
