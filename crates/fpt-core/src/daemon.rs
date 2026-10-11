//! Daemon helpers: socket path, freshness probes, and the client-facing
//! protocol shared with `fpt --serve`.

use std::fs;
use std::io::{self, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::{Duration, UNIX_EPOCH};

use crate::index;

/// Unix-socket path for the daemon that serves `root`.
pub fn socket_path(root: &Path) -> io::Result<PathBuf> {
    Ok(index::cache_dir_for(root)?.join("daemon.sock"))
}

/// True when a daemon appears to be listening for `root`.
pub fn is_alive(root: &Path) -> bool {
    let Ok(sock) = socket_path(root) else {
        return false;
    };
    match UnixStream::connect(&sock) {
        Ok(mut stream) => {
            let _ = stream.set_read_timeout(Some(Duration::from_millis(50)));
            let _ = stream.set_write_timeout(Some(Duration::from_millis(50)));
            if stream.write_all(b"PING\n").is_err() {
                return false;
            }
            let _ = stream.shutdown(std::net::Shutdown::Write);
            let mut buf = [0u8; 8];
            matches!(stream.read(&mut buf), Ok(n) if n >= 4 && &buf[..4] == b"PONG")
        }
        Err(_) => false,
    }
}

/// Ask a live daemon to rank `query`, returning paths.
/// `limit == 0` means return every match. `None` means the daemon was
/// unreachable — caller should fall back locally.
pub fn query(root: &Path, query: &str, limit: usize) -> Option<crate::paths::Paths> {
    let sock = socket_path(root).ok()?;
    let mut stream = UnixStream::connect(&sock).ok()?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(30)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
    write!(stream, "QUERY\n{query}\n{limit}\n").ok()?;
    let _ = stream.shutdown(std::net::Shutdown::Write);
    let mut buf = Vec::new();
    stream.read_to_end(&mut buf).ok()?;
    if buf.is_empty() || buf.starts_with(b"ERR") {
        return None;
    }
    if buf.ends_with(b"\n.\n") {
        buf.truncate(buf.len() - 3);
    } else if buf.ends_with(b".\n") {
        buf.truncate(buf.len() - 2);
    } else if buf.ends_with(b".") {
        buf.truncate(buf.len() - 1);
    }
    Some(crate::paths::Paths::from_lines(buf))
}

/// Heuristic staleness: true when any immediate child of `root` has an mtime
/// newer than the index `built_at` watermark.
pub fn index_looks_stale(root: &Path, built_at: i64) -> bool {
    let Ok(entries) = fs::read_dir(root) else {
        return false;
    };
    let built = match UNIX_EPOCH.checked_add(Duration::from_secs(built_at.max(0) as u64)) {
        Some(t) => t,
        None => return false,
    };
    for entry in entries.flatten() {
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        let Ok(mtime) = meta.modified() else {
            continue;
        };
        if mtime > built {
            return true;
        }
    }
    false
}
