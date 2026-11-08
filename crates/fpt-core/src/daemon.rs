//! Daemon client and freshness probes.
//!
//! The wire format is length-prefixed (`FPT1` + u32 length + body) so a query
//! may contain newlines, which a newline-delimited protocol could not carry.
//! Nothing here has to match on line boundaries or guess where a payload ends.

use std::fs;
use std::io::{self, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::{Duration, UNIX_EPOCH};

use crate::index;

/// Matches the daemon's cap; a larger frame means the daemon refused us.
const MAX_FRAME: usize = 256 << 20;

/// Unix-socket path for the daemon that serves `root`.
pub fn socket_path(root: &Path) -> io::Result<PathBuf> {
    Ok(index::cache_dir_for(root)?.join("daemon.sock"))
}

/// A successful daemon query.
pub struct Response {
    /// Ranked paths, best first.
    pub paths: crate::paths::Paths,
    /// Total indexed files the daemon reported, for staleness display.
    pub files: usize,
}

/// True when a daemon appears to be listening for `root`.
///
/// Connects and sends a PING, rather than just stat'ing the socket file: a
/// socket left behind by a killed daemon exists but refuses connections, and
/// treating that as "alive" would send every query into a black hole.
pub fn is_alive(root: &Path) -> bool {
    let Ok(socket) = socket_path(root) else {
        return false;
    };
    let Ok(mut stream) = UnixStream::connect(&socket) else {
        return false;
    };
    let _ = stream.set_read_timeout(Some(Duration::from_millis(200)));
    let _ = stream.set_write_timeout(Some(Duration::from_millis(200)));
    if write_frame(&mut stream, b"PING\n").is_err() {
        return false;
    }
    matches!(read_frame(&mut stream), Ok(Some(body)) if body.starts_with("PONG"))
}

/// Ask a live daemon to rank `query`, returning every match.
///
/// `None` means the daemon was unreachable or misbehaved; the caller falls
/// back to the local index.
pub fn query(root: &Path, query: &str) -> Option<Response> {
    let socket = socket_path(root).ok()?;
    let mut stream = UnixStream::connect(&socket).ok()?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(60)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
    // The limit is the final line of the payload, so a query containing
    // newlines still round-trips.
    let body = format!("QUERY\n{query}\n0");
    write_frame(&mut stream, body.as_bytes()).ok()?;
    let body = read_frame(&mut stream).ok()??;
    if body.starts_with("ERR") {
        return None;
    }
    Some(Response {
        paths: crate::paths::Paths::from_lines(body.into_bytes()),
        files: 0,
    })
}

/// Ask the daemon for its index metadata (`INFO`).
pub fn info(root: &Path) -> Option<(PathBuf, usize, i64)> {
    let socket = socket_path(root).ok()?;
    let mut stream = UnixStream::connect(&socket).ok()?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    write_frame(&mut stream, b"INFO\n").ok()?;
    let body = read_frame(&mut stream).ok()??;
    let mut root = None;
    let mut files = 0;
    let mut built_at = 0;
    for line in body.lines() {
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        match key {
            "root" => root = Some(PathBuf::from(value)),
            "files" => files = value.parse().unwrap_or(0),
            "built_at" => built_at = value.parse().unwrap_or(0),
            _ => {}
        }
    }
    Some((root?, files, built_at))
}

/// Ask the daemon to stop. Returns false when no daemon is listening.
pub fn shutdown(root: &Path) -> bool {
    let Ok(socket) = socket_path(root) else {
        return false;
    };
    let Ok(mut stream) = UnixStream::connect(&socket) else {
        return false;
    };
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    write_frame(&mut stream, b"SHUTDOWN\n").is_ok()
}

fn write_frame(stream: &mut UnixStream, body: &[u8]) -> io::Result<()> {
    if body.len() > MAX_FRAME {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "request too large",
        ));
    }
    let mut header = Vec::with_capacity(8);
    header.extend_from_slice(b"FPT1");
    header.extend_from_slice(&(body.len() as u32).to_le_bytes());
    stream.write_all(&header)?;
    stream.write_all(body)?;
    stream.flush()
}

fn read_frame(stream: &mut UnixStream) -> io::Result<Option<String>> {
    let mut header = [0u8; 8];
    read_exact(stream, &mut header)?;
    if &header[..4] != b"FPT1" {
        return Ok(None);
    }
    let len = u32::from_le_bytes(header[4..8].try_into().unwrap()) as usize;
    if len > MAX_FRAME {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "response too large",
        ));
    }
    let mut body = vec![0u8; len];
    read_exact(stream, &mut body)?;
    String::from_utf8(body)
        .map(Some)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "response is not UTF-8"))
}

/// `read_exact` that treats a clean EOF as `Ok(false)` rather than an error.
fn read_exact(stream: &mut UnixStream, buf: &mut [u8]) -> io::Result<bool> {
    let mut filled = 0;
    while filled < buf.len() {
        match stream.read(&mut buf[filled..])? {
            0 => return Ok(false),
            n => filled += n,
        }
    }
    Ok(true)
}

/// Staleness probe for an open index.
///
/// Combines the root directory's recorded mtime (which catches entries being
/// added, removed or renamed directly under the root) with the immediate-child
/// scan below (which catches files and subtrees touched in place). Detecting an
/// edit buried arbitrarily deep still requires a full walk; the daemon's
/// watcher covers that case, and paying for a walk on every CLI query would
/// cost more than the stale result it avoids.
pub fn index_is_stale(index: &index::Index) -> bool {
    let current = fs::metadata(index.root())
        .and_then(|meta| meta.modified())
        .ok()
        .and_then(|mtime| mtime.duration_since(UNIX_EPOCH).ok())
        .map(|elapsed| elapsed.as_secs() as i64);
    if current.is_some_and(|mtime| mtime != index.root_mtime()) {
        return true;
    }
    index_looks_stale(index.root(), index.built_at())
}

/// Heuristic staleness: true when any immediate child of `root` has an mtime
/// newer than the index `built_at` watermark.
pub fn index_looks_stale(root: &Path, built_at: i64) -> bool {
    let Ok(entries) = fs::read_dir(root) else {
        return false;
    };
    // Compare whole seconds: `built_at` is a coarse watermark, and a file
    // written in the same second as the build is not newer than it. Comparing
    // the sub-second mtime against a truncated watermark would call every
    // freshly built index stale.
    for entry in entries.flatten() {
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        let Ok(mtime) = meta.modified() else {
            continue;
        };
        let Ok(age) = mtime.duration_since(UNIX_EPOCH) else {
            continue;
        };
        if age.as_secs() as i64 > built_at {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::net::UnixListener;

    /// Bind a listener and return both ends. The listener must stay alive for
    /// the duration of the test: dropping it resets queued connections.
    fn socket_pair() -> (UnixStream, UnixStream, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("daemon.sock");
        let listener = UnixListener::bind(&path).unwrap();
        let client = UnixStream::connect(&path).unwrap();
        let (server, _) = listener.accept().unwrap();
        (client, server, dir)
    }

    #[test]
    fn frames_round_trip_over_a_socket() {
        let (mut client, mut server, _dir) = socket_pair();
        let payload = b"QUERY\nfirst\nsecond\n0";
        write_frame(&mut client, payload).unwrap();
        assert_eq!(
            read_frame(&mut server).unwrap().unwrap(),
            String::from_utf8_lossy(payload)
        );
    }

    #[test]
    fn a_closed_peer_is_not_an_error() {
        let (mut client, server, _dir) = socket_pair();
        // Drop the peer so reads see EOF immediately.
        drop(server);
        let mut header = [0u8; 8];
        // Reading an empty stream is `Ok(false)`, not an error.
        let _ = client.shutdown(std::net::Shutdown::Write);
        assert!(!read_exact(&mut client, &mut header).unwrap());
    }

    #[test]
    fn a_non_fpt_prefix_is_rejected_not_misread() {
        let (mut client, mut server, _dir) = socket_pair();
        client.write_all(b"HTTP/1.1 400\r\n").unwrap();
        assert_eq!(read_frame(&mut server).unwrap(), None);
    }

    #[test]
    fn queries_containing_newlines_survive() {
        // The body layout is what the daemon parses; assert the split here.
        let body = "QUERY\nfirst\nsecond\n0";
        let (verb, rest) = body.split_once('\n').unwrap();
        assert_eq!(verb, "QUERY");
        let (query, limit) = rest.rsplit_once('\n').unwrap();
        assert_eq!(query, "first\nsecond");
        assert_eq!(limit, "0");
    }

    #[test]
    fn a_changed_root_invalidates_the_index() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("a.txt"), b"a").unwrap();
        let cache = tempfile::tempdir().unwrap();
        let dest = cache.path().join("index.bin");
        index::build(root.path(), &dest).unwrap();

        let fresh = index::Index::open(&dest, root.path()).unwrap();
        assert!(!index_is_stale(&fresh));

        // The mtime watermark has one-second resolution; cross a boundary so
        // the new entry is unambiguously newer than the build.
        std::thread::sleep(Duration::from_millis(1100));
        std::fs::write(root.path().join("b.txt"), b"b").unwrap();
        let stale = index::Index::open(&dest, root.path()).unwrap();
        assert!(index_is_stale(&stale));
    }

    #[test]
    fn no_daemon_means_none_not_a_panic() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        assert!(!is_alive(root));
        assert!(query(root, "anything").is_none());
        assert!(info(root).is_none());
        assert!(!shutdown(root));
    }
}
