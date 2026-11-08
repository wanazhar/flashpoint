//! `fpt --serve`: keep the path index resident, answer queries over a Unix
//! socket, and rebuild when the recursive watcher reports changes.
//!
//! Three things this gets right that a naive server does not:
//!
//! * **Lock scope.** Ranking happens under a read lock; the socket write does
//!   not. A client that stops reading therefore cannot stall rebuilds.
//! * **Framing.** The wire format is length-prefixed, not newline-delimited.
//!   A newline-delimited protocol cannot carry a query containing a newline,
//!   and its `".\n"` sentinel is ambiguous with real content.
//! * **Shutdown.** `accept` blocks rather than polling, so a query never pays
//!   a poll interval, and a watcher thread wakes the loop by connecting to the
//!   socket once shutdown is requested.

use std::io::{Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, RwLock};
use std::thread;
use std::time::{Duration, Instant};

use fpt_core::index::Index;
use fpt_core::matcher::rank_top_k;
use fpt_core::paths::PathSource;

/// Maximum request and response size, so a hostile or buggy client cannot make
/// the daemon allocate without bound.
const MAX_REQUEST: usize = 1 << 20;
const MAX_RESPONSE: usize = 256 << 20;
/// Queries answered at once before the daemon starts shedding load.
const MAX_CONCURRENT_QUERIES: usize = 64;

pub struct Daemon {
    root: PathBuf,
    index: Arc<RwLock<Arc<Index>>>,
    stop: Arc<AtomicBool>,
    in_flight: Arc<AtomicU64>,
}

impl Daemon {
    pub fn new(root: PathBuf, index: Index) -> Self {
        Self {
            root,
            index: Arc::new(RwLock::new(Arc::new(index))),
            stop: Arc::new(AtomicBool::new(false)),
            in_flight: Arc::new(AtomicU64::new(0)),
        }
    }

    /// Serve until shutdown is requested, then remove the socket file.
    pub fn run(&self, socket: &Path) -> Result<(), String> {
        if let Some(parent) = socket.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        // A socket left behind by a killed daemon is stale by definition.
        let _ = std::fs::remove_file(socket);
        let listener = UnixListener::bind(socket).map_err(|e| e.to_string())?;
        let files = self
            .index
            .read()
            .map(|guard| guard.len())
            .unwrap_or_default();
        eprintln!(
            "fpt: serving {files} files on {} (Ctrl-C to stop)",
            socket.display()
        );

        // Freshness: watch the tree and rebuild when it settles. These must be
        // started here or the daemon would serve a static index forever.
        let dirty = Arc::new(AtomicBool::new(false));
        self.spawn_watcher(dirty.clone());
        self.spawn_rebuilder(dirty);

        // Blocking accepts keep query latency at zero; this thread exists only
        // to turn "stop requested" into "wake the accept loop".
        let stopper = Self::spawn_shutdown_waker(socket.to_path_buf(), Arc::clone(&self.stop));
        let accept = Self::spawn_accept_loop(listener, self);

        let _ = accept.join();
        stopper.store(true, Ordering::Relaxed);
        let _ = std::fs::remove_file(socket);
        Ok(())
    }

    fn spawn_shutdown_waker(socket: PathBuf, stop: Arc<AtomicBool>) -> Arc<AtomicBool> {
        let done = Arc::new(AtomicBool::new(false));
        let finished = Arc::clone(&done);
        thread::spawn(move || {
            while !stop.load(Ordering::Relaxed) && !finished.load(Ordering::Relaxed) {
                thread::sleep(Duration::from_millis(20));
            }
            // Connecting is enough to make the blocking `accept` return.
            let _ = UnixStream::connect(&socket);
        });
        done
    }

    fn spawn_accept_loop(listener: UnixListener, daemon: &Daemon) -> thread::JoinHandle<()> {
        let index = Arc::clone(&daemon.index);
        let stop = Arc::clone(&daemon.stop);
        let in_flight = Arc::clone(&daemon.in_flight);
        thread::spawn(move || {
            while !stop.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        if in_flight.load(Ordering::Relaxed) as usize >= MAX_CONCURRENT_QUERIES {
                            let mut stream = stream;
                            let _ = stream.write_all(b"ERR busy\n");
                            continue;
                        }
                        let index = Arc::clone(&index);
                        let stop = Arc::clone(&stop);
                        let in_flight = Arc::clone(&in_flight);
                        in_flight.fetch_add(1, Ordering::Relaxed);
                        thread::spawn(move || {
                            let _ = handle_client(stream, index, stop);
                            in_flight.fetch_sub(1, Ordering::Relaxed);
                        });
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(err) => {
                        eprintln!("fpt: accept error: {err}");
                        break;
                    }
                }
            }
            stop.store(true, Ordering::Relaxed);
        })
    }

    fn spawn_watcher(&self, dirty: Arc<AtomicBool>) {
        let root = self.root.clone();
        let stop = Arc::clone(&self.stop);
        thread::spawn(move || {
            use notify::{EventKind, RecursiveMode, Watcher, recommended_watcher};

            let (tx, rx) = std::sync::mpsc::channel();
            let mut watcher = match recommended_watcher(tx) {
                Ok(watcher) => watcher,
                Err(err) => {
                    eprintln!("fpt: watcher unavailable ({err}); serving a static index");
                    return;
                }
            };
            if let Err(err) = watcher.watch(&root, RecursiveMode::Recursive) {
                eprintln!("fpt: watch {} failed: {err}", root.display());
                return;
            }

            while !stop.load(Ordering::Relaxed) {
                match rx.recv_timeout(Duration::from_millis(200)) {
                    Ok(Ok(event)) => {
                        if matches!(
                            event.kind,
                            EventKind::Create(_)
                                | EventKind::Modify(_)
                                | EventKind::Remove(_)
                                | EventKind::Any
                        ) {
                            dirty.store(true, Ordering::Relaxed);
                        }
                    }
                    Ok(Err(err)) => {
                        // inotify overflow: the only safe response is a rescan.
                        eprintln!("fpt: watcher error, scheduling a full rebuild: {err}");
                        dirty.store(true, Ordering::Relaxed);
                    }
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                    Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                }
            }
        });
    }

    fn spawn_rebuilder(&self, dirty: Arc<AtomicBool>) {
        let root = self.root.clone();
        let index = Arc::clone(&self.index);
        let stop = Arc::clone(&self.stop);
        thread::spawn(move || {
            let mut last_rebuild = Instant::now() - Duration::from_secs(60);
            while !stop.load(Ordering::Relaxed) {
                thread::sleep(Duration::from_millis(250));
                if !dirty.swap(false, Ordering::Relaxed) {
                    continue;
                }
                // Debounce: wait for the tree to go quiet, then rebuild.
                thread::sleep(Duration::from_millis(500));
                while dirty.swap(false, Ordering::Relaxed) {
                    thread::sleep(Duration::from_millis(500));
                }
                if last_rebuild.elapsed() < Duration::from_secs(2) {
                    dirty.store(true, Ordering::Relaxed);
                    continue;
                }
                match rebuild_index(&root) {
                    Ok(new_index) => {
                        let files = new_index.len();
                        if let Ok(mut slot) = index.write() {
                            *slot = Arc::new(new_index);
                        }
                        last_rebuild = Instant::now();
                        eprintln!("fpt: index rebuilt ({files} files)");
                    }
                    Err(err) => eprintln!("fpt: rebuild failed: {err}"),
                }
            }
        });
    }
}

fn rebuild_index(root: &Path) -> Result<Index, String> {
    let dest = fpt_core::index::index_path_for(root).map_err(|e| e.to_string())?;
    fpt_core::index::build(root, &dest).map_err(|e| e.to_string())?;
    Index::open(&dest, root).map_err(|e| e.to_string())
}

/// Handle one client connection.
fn handle_client(
    mut stream: UnixStream,
    index: Arc<RwLock<Arc<Index>>>,
    stop: Arc<AtomicBool>,
) -> std::io::Result<()> {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(30)));

    let Some(request) = read_frame(&mut stream)? else {
        return Ok(());
    };
    let Some((verb, args)) = parse_request(&request) else {
        stream.write_all(b"ERR malformed request\n")?;
        return Ok(());
    };

    match verb {
        "PING" => {
            stream.write_all(b"PONG\n")?;
        }
        "SHUTDOWN" => {
            stream.write_all(b"OK\n")?;
            stop.store(true, Ordering::Relaxed);
        }
        "INFO" => {
            let guard = index
                .read()
                .map_err(|_| std::io::Error::other("index lock poisoned"))?;
            let body = format!(
                "root={}\nfiles={}\nbuilt_at={}\n",
                guard.root().display(),
                guard.len(),
                guard.built_at()
            );
            drop(guard);
            write_frame(&mut stream, body.as_bytes())?;
        }
        "QUERY" => {
            let (query, limit) = match args {
                Some(args) => split_query_limit(args),
                None => (String::new(), 0),
            };
            // Rank under the lock and keep the snapshot that was ranked. The
            // rebuilder may swap in a shorter index before the response is
            // serialised; reading through a second, freshly-locked guard would
            // then index past its end and panic.
            let (snapshot, ranked) = {
                let guard = index
                    .read()
                    .map_err(|_| std::io::Error::other("index lock poisoned"))?;
                let snapshot = Arc::clone(&guard);
                let ranked = if limit == 0 {
                    fpt_core::matcher::rank_parallel(snapshot.as_ref(), &query)
                } else {
                    rank_top_k(snapshot.as_ref(), &query, limit.min(100_000))
                };
                (snapshot, ranked)
            };
            let mut body = Vec::with_capacity(64 * 1024);
            for hit in &ranked {
                body.extend_from_slice(snapshot.get(hit.index as usize));
                body.push(b'\n');
                if body.len() > MAX_RESPONSE {
                    return Err(std::io::Error::other("response too large"));
                }
            }
            write_frame(&mut stream, &body)?;
        }
        other => {
            let message = format!("ERR unknown command '{other}'\n");
            stream.write_all(message.as_bytes())?;
        }
    }
    Ok(())
}

/// Read one length-prefixed frame. `None` means the peer closed cleanly.
fn read_frame(stream: &mut UnixStream) -> std::io::Result<Option<String>> {
    let mut header = [0u8; 8];
    let mut filled = 0;
    while filled < header.len() {
        match stream.read(&mut header[filled..])? {
            0 => return Ok(None),
            n => filled += n,
        }
    }
    if &header[..4] != b"FPT1" {
        return Ok(None);
    }
    let len = u32::from_le_bytes(header[4..8].try_into().unwrap()) as usize;
    if len > MAX_REQUEST {
        return Err(std::io::Error::other("request too large"));
    }
    let mut body = vec![0u8; len];
    let mut filled = 0;
    while filled < len {
        match stream.read(&mut body[filled..])? {
            0 => return Ok(None),
            n => filled += n,
        }
    }
    String::from_utf8(body)
        .map(Some)
        .map_err(|_| std::io::Error::other("request is not UTF-8"))
}

fn write_frame(stream: &mut UnixStream, body: &[u8]) -> std::io::Result<()> {
    let mut header = Vec::with_capacity(8);
    header.extend_from_slice(b"FPT1");
    header.extend_from_slice(&(body.len() as u32).to_le_bytes());
    stream.write_all(&header)?;
    stream.write_all(body)?;
    stream.flush()
}

/// Split `QUERY\n<query>\n<limit>` into a verb and its argument block.
fn parse_request(request: &str) -> Option<(&str, Option<&str>)> {
    let (verb, rest) = request.split_once('\n')?;
    let verb = verb.trim();
    if verb.is_empty() {
        return None;
    }
    Some((verb, rest.get(..)))
}

/// Pull the trailing `<limit>` off a QUERY argument block.
///
/// The limit is the last line; everything before it, newlines included, is the
/// query. That is what lets a query containing a newline round-trip.
fn split_query_limit(args: &str) -> (String, usize) {
    match args.rsplit_once('\n') {
        Some((query, limit)) => (query.to_string(), limit.trim().parse().unwrap_or(0)),
        None => (args.to_string(), 0),
    }
}

/// Build (if needed), wire up, and run a daemon for `root`.
pub fn serve(_opts: &crate::Options) -> Result<bool, String> {
    let cwd = std::env::current_dir().map_err(|e| e.to_string())?;
    let cwd = cwd.canonicalize().map_err(|e| e.to_string())?;
    let socket = fpt_core::daemon::socket_path(&cwd).map_err(|e| e.to_string())?;
    let index = ensure_index(&cwd)?;
    let daemon = Daemon::new(cwd, index);
    daemon.run(&socket)?;
    Ok(true)
}

pub fn ensure_index(root: &Path) -> Result<Index, String> {
    let dest = fpt_core::index::index_path_for(root).map_err(|e| e.to_string())?;
    if let Ok(index) = Index::open(&dest, root) {
        // A daemon started against an index built before this session would
        // otherwise serve stale results until the watcher sees a new change.
        if !fpt_core::daemon::index_is_stale(&index) {
            return Ok(index);
        }
    }
    eprintln!("fpt: building index for {} …", root.display());
    fpt_core::index::build(root, &dest).map_err(|e| e.to_string())?;
    Index::open(&dest, root).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_parsing_handles_newlines_in_queries() {
        let (verb, args) = parse_request("QUERY\nfirst\nsecond\n50").unwrap();
        assert_eq!(verb, "QUERY");
        let (query, limit) = split_query_limit(args.unwrap());
        assert_eq!(query, "first\nsecond");
        assert_eq!(limit, 50);
    }

    #[test]
    fn limit_defaults_to_zero_which_means_every_match() {
        assert_eq!(split_query_limit("needle"), ("needle".to_string(), 0));
        assert_eq!(split_query_limit("needle\n"), ("needle".to_string(), 0));
    }

    #[test]
    fn a_bogus_limit_is_treated_as_zero_rather_than_panicking() {
        assert_eq!(split_query_limit("q\nnot-a-number").1, 0);
    }

    #[test]
    fn malformed_requests_are_rejected() {
        assert!(parse_request("").is_none());
        assert!(parse_request("no-newline").is_none());
        assert!(parse_request("\nbody").is_none());
    }

    #[test]
    fn frame_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sock");
        let listener = UnixListener::bind(&path).unwrap();
        let mut client = UnixStream::connect(&path).unwrap();
        let (mut server, _) = listener.accept().unwrap();

        write_frame(&mut server, b"hello\nworld\n").unwrap();
        assert_eq!(read_frame(&mut client).unwrap().unwrap(), "hello\nworld\n");
    }

    #[test]
    fn reading_a_closed_socket_returns_none_not_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sock");
        let listener = UnixListener::bind(&path).unwrap();
        let mut client = UnixStream::connect(&path).unwrap();
        let (server, _) = listener.accept().unwrap();
        drop(server);
        assert!(read_frame(&mut client).unwrap().is_none());
    }

    #[test]
    fn oversized_frames_are_refused_without_allocating() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sock");
        let listener = UnixListener::bind(&path).unwrap();
        let mut client = UnixStream::connect(&path).unwrap();
        let (mut server, _) = listener.accept().unwrap();

        let mut header = Vec::new();
        header.extend_from_slice(b"FPT1");
        header.extend_from_slice(&u32::MAX.to_le_bytes());
        client.write_all(&header).unwrap();
        assert!(read_frame(&mut server).is_err());
    }
}
