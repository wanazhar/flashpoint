//! `fpt --serve`: keep the path index resident, answer queries over a Unix
//! socket, and rebuild when the recursive watcher reports changes.

use std::io::{Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock};
use std::thread;
use std::time::{Duration, Instant};

use fpt_core::index::Index;
use fpt_core::matcher::{rank_parallel, rank_top_k};
use fpt_core::paths::PathSource;

pub struct Daemon {
    root: PathBuf,
    index: Arc<RwLock<Arc<Index>>>,
    stop: Arc<AtomicBool>,
}

impl Daemon {
    pub fn new(root: PathBuf, index: Index) -> Self {
        Self {
            root,
            index: Arc::new(RwLock::new(Arc::new(index))),
            stop: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn run(&self, socket: &Path) -> Result<(), String> {
        if let Some(parent) = socket.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let _ = std::fs::remove_file(socket);
        let listener = UnixListener::bind(socket).map_err(|e| e.to_string())?;
        listener.set_nonblocking(true).map_err(|e| e.to_string())?;
        eprintln!(
            "fpt: daemon listening on {} ({} files)",
            socket.display(),
            self.index.read().map_err(|e| e.to_string())?.len()
        );

        let dirty = Arc::new(AtomicBool::new(false));
        self.spawn_watcher(dirty.clone());
        self.spawn_rebuilder(dirty.clone());

        while !self.stop.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((stream, _)) => {
                    let index = Arc::clone(&self.index);
                    let stop = Arc::clone(&self.stop);
                    thread::spawn(move || {
                        let _ = handle_client(stream, index, stop);
                    });
                }
                Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(50));
                }
                Err(err) => {
                    eprintln!("fpt: daemon accept error: {err}");
                    break;
                }
            }
        }

        let _ = std::fs::remove_file(socket);
        Ok(())
    }

    fn spawn_watcher(&self, dirty: Arc<AtomicBool>) {
        let root = self.root.clone();
        let stop = Arc::clone(&self.stop);
        thread::spawn(move || {
            use notify::{EventKind, RecursiveMode, Watcher, recommended_watcher};

            let (tx, rx) = std::sync::mpsc::channel();
            let mut watcher = match recommended_watcher(tx) {
                Ok(w) => w,
                Err(err) => {
                    eprintln!("fpt: watcher unavailable ({err}); daemon will serve a static index");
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
                        // Overflow / errors → force rebuild.
                        eprintln!("fpt: watcher error (scheduling rebuild): {err}");
                        dirty.store(true, Ordering::Relaxed);
                    }
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                    Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                }
            }
            // Keep watcher alive until stop.
            drop(watcher);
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
                // Debounce: wait for quiet, then rebuild at most every 2s.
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
                        let n = new_index.len();
                        if let Ok(mut slot) = index.write() {
                            *slot = Arc::new(new_index);
                        }
                        last_rebuild = Instant::now();
                        eprintln!("fpt: index rebuilt ({n} files)");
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

fn handle_client(
    mut stream: UnixStream,
    index: Arc<RwLock<Arc<Index>>>,
    stop: Arc<AtomicBool>,
) -> std::io::Result<()> {
    let mut buf = String::new();
    stream.read_to_string(&mut buf)?;
    let mut lines = buf.split('\n');
    let cmd = lines.next().unwrap_or("");
    match cmd {
        "PING" => {
            stream.write_all(b"PONG\n")?;
        }
        "QUERY" => {
            let query = lines.next().unwrap_or("");
            // limit 0 = return every match (non-interactive CLI); otherwise top-K.
            let limit: usize = lines.next().unwrap_or("0").parse().unwrap_or(0);
            let guard = index
                .read()
                .map_err(|_| std::io::Error::other("index lock poisoned"))?;
            let ranked = if limit == 0 {
                rank_parallel(guard.as_ref(), query)
            } else {
                rank_top_k(guard.as_ref(), query, limit.min(100_000))
            };
            let mut writer = std::io::BufWriter::with_capacity(512 * 1024, stream);
            for hit in &ranked {
                writer.write_all(guard.get(hit.index as usize))?;
                writer.write_all(b"\n")?;
            }
            writer.write_all(b".\n")?;
            writer.flush()?;
        }
        "INFO" => {
            let guard = index
                .read()
                .map_err(|_| std::io::Error::other("index lock poisoned"))?;
            writeln!(
                stream,
                "root={}\nfiles={}\nbuilt_at={}\n.",
                guard.root().display(),
                guard.len(),
                guard.built_at()
            )?;
        }
        "SHUTDOWN" => {
            stream.write_all(b"OK\n")?;
            stop.store(true, Ordering::Relaxed);
        }
        _ => {
            stream.write_all(b"ERR unknown\n")?;
        }
    }
    Ok(())
}

pub fn ensure_index(root: &Path) -> Result<Index, String> {
    let dest = fpt_core::index::index_path_for(root).map_err(|e| e.to_string())?;
    if let Ok(index) = Index::open(&dest, root) {
        return Ok(index);
    }
    eprintln!("fpt: building index for {} …", root.display());
    fpt_core::index::build(root, &dest).map_err(|e| e.to_string())?;
    Index::open(&dest, root).map_err(|e| e.to_string())
}
