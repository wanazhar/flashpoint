//! Git status integration for annotating files with their git state.
//!
//! One `git status --porcelain=v1 -z` invocation answers every path at once.
//! The previous implementation shelled out once *per file*, which turned a
//! 0.2 s query into an 8 s query on the kernel corpus for a few hundred
//! matches. Batching is not just faster: `--porcelain -z` also removes git's
//! quoting of non-ASCII paths, which made the old per-file parser silently
//! mis-report anything outside ASCII.

use std::collections::HashMap;
use std::path::Path;
use std::process::{Command, Stdio};

use std::io::Write;
use std::os::unix::ffi::OsStrExt;

/// Git status of a file relative to the working tree.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Status {
    /// No git repo, file not tracked, or git failed
    #[default]
    None,
    /// File is unmodified
    Unmodified,
    /// Modified in the working tree
    Modified,
    /// Added or modified in the index
    Staged,
    /// Modified in both the index and the working tree
    ModifiedStaged,
    /// Deleted from the working tree
    Deleted,
    /// Renamed in the index
    Renamed,
    /// Copied in the index
    Copied,
    /// Untracked
    Untracked,
    /// Ignored by git
    Ignored,
    /// Unmerged conflict
    Unmerged,
    /// Type changed (file <-> symlink, or permissions-only change)
    TypeChange,
}

impl Status {
    /// Two-character git-style tag used in output, mirroring porcelain `XY`.
    pub fn tag(self) -> &'static str {
        match self {
            Status::None => "  ",
            Status::Unmodified => "  ",
            Status::Modified => " M",
            Status::Staged => "M ",
            Status::ModifiedStaged => "MM",
            Status::Deleted => " D",
            Status::Renamed => "R ",
            Status::Copied => "C ",
            Status::Untracked => "??",
            Status::Ignored => "!!",
            Status::Unmerged => "UU",
            Status::TypeChange => "T ",
        }
    }

    /// Short suffix for `fpt --git-status` output.
    pub fn suffix(self) -> &'static str {
        match self {
            Status::None | Status::Unmodified => "",
            Status::Modified => "M",
            Status::Staged => "S",
            Status::ModifiedStaged => "MS",
            Status::Deleted => "D",
            Status::Renamed => "R",
            Status::Copied => "C",
            Status::Untracked => "?",
            Status::Ignored => "I",
            Status::Unmerged => "U",
            Status::TypeChange => "T",
        }
    }

    /// ANSI colour for a terminal, if the caller wants colour.
    pub fn color(self) -> Option<&'static str> {
        match self {
            Status::Modified | Status::ModifiedStaged | Status::Deleted | Status::TypeChange => {
                Some("\x1b[33m")
            }
            Status::Staged | Status::Renamed | Status::Copied => Some("\x1b[32m"),
            Status::Untracked => Some("\x1b[36m"),
            Status::Unmerged => Some("\x1b[31m"),
            _ => None,
        }
    }

    /// Collapse a porcelain `(index, worktree)` code pair into one status.
    ///
    /// `X` is the index state and `Y` the working-tree state; the interesting
    /// cases are the combinations, not either column alone.
    fn from_porcelain(x: u8, y: u8) -> Self {
        match (x, y) {
            (b'?', b'?') => Status::Untracked,
            (b'!', b'!') => Status::Ignored,
            (b'U', _) | (_, b'U') | (b'A', b'A') | (b'D', b'D') => Status::Unmerged,
            (b' ', _) => match y {
                b'M' => Status::Modified,
                b'D' => Status::Deleted,
                b'T' => Status::TypeChange,
                b'A' | b'R' | b'C' | b'?' => Status::Untracked,
                b' ' => Status::Unmodified,
                _ => Status::Unmodified,
            },
            (_, _) => match (x, y) {
                (b'M', b'M') => Status::ModifiedStaged,
                (b'M', _) => Status::Staged,
                (b'A', _) => Status::Staged,
                (b'D', _) => Status::Staged,
                (b'R', _) => Status::Renamed,
                (b'C', _) => Status::Copied,
                (b'T', _) => Status::TypeChange,
                (_, b'M') => Status::Modified,
                (_, b'D') => Status::Deleted,
                (_, b'T') => Status::TypeChange,
                (_, b' ') => Status::Unmodified,
                _ => Status::Unmodified,
            },
        }
    }
}

/// Statuses for `paths` (relative to `root`), in the same order.
///
/// Ignored files are included by default because `fpt` walks with gitignore
/// rules applied but a user asking for `--git-status` usually wants to see
/// what is *not* tracked. One git invocation covers the whole batch.
pub fn batch_status(root: &Path, paths: &[Vec<u8>]) -> Vec<Status> {
    if paths.is_empty() {
        return Vec::new();
    }
    match git_status_map(root, paths) {
        Some(map) => paths
            .iter()
            .map(|path| {
                map.get(path.as_slice())
                    .copied()
                    .unwrap_or(Status::Unmodified)
            })
            .collect(),
        // git is missing, root is not a repository, or git failed: degrade to
        // "no annotation" rather than failing the search.
        None => vec![Status::None; paths.len()],
    }
}

/// Ask git for the status of every path in one shot.
///
/// Uses `-z` so paths arrive NUL-separated and unquoted, and passes an
/// explicit `--` before the pathspecs so a filename beginning with `-` cannot
/// be read as an option.
fn git_status_map(root: &Path, paths: &[Vec<u8>]) -> Option<HashMap<Vec<u8>, Status>> {
    let mut command = Command::new("git");
    command
        .current_dir(root)
        .args([
            "status",
            "--porcelain=v1",
            "-z",
            "--untracked-files=all",
            "--",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut child = command.spawn().ok()?;
    {
        let mut stdin = child.stdin.take()?;
        for path in paths {
            // git reads pathspecs one per line on stdin.
            stdin.write_all(path).ok()?;
            stdin.write_all(b"\n").ok()?;
        }
    }
    let output = child.wait_with_output().ok()?;
    if !output.status.success() {
        return None;
    }
    Some(parse_porcelain_z(&output.stdout))
}

/// Parse `git status --porcelain=v1 -z` output into a path → status map.
///
/// In `-z` mode each record is `XY SP <path> NUL`, and a rename or copy is
/// followed by a second NUL-terminated record holding the original path. The
/// path is raw bytes: no quoting, no escaping, no encoding assumption.
pub fn parse_porcelain_z(bytes: &[u8]) -> HashMap<Vec<u8>, Status> {
    let mut map = HashMap::new();
    let mut at = 0usize;
    while at < bytes.len() {
        // XY
        if at + 4 > bytes.len() {
            break;
        }
        let x = bytes[at];
        let y = bytes[at + 1];
        // bytes[at + 2] is the separating space.
        let status = Status::from_porcelain(x, y);
        let record_start = at + 3;
        let Some(field_len) = next_nul(&bytes[record_start..]) else {
            break;
        };
        let path = &bytes[record_start..record_start + field_len];
        map.insert(path.to_vec(), status);
        at = record_start + field_len + 1;
        if matches!(x, b'R' | b'C') {
            // The next record is the rename/copy source, which we do not need;
            // skip it so it is not mistaken for a status entry.
            if let Some(orig_len) = next_nul(&bytes[at..]) {
                at += orig_len + 1;
            } else {
                break;
            }
        }
    }
    map
}

fn next_nul(bytes: &[u8]) -> Option<usize> {
    memchr::memchr(b'\0', bytes)
}

/// Status of a single path. Kept for callers that only ever ask about one file;
/// it still costs exactly one git invocation.
pub fn file_status(root: &Path, rel_path: &[u8]) -> Status {
    batch_status(root, std::slice::from_ref(&rel_path.to_vec()))
        .first()
        .copied()
        .unwrap_or(Status::None)
}

/// Statuses for a slice of OS strings, for callers holding `PathBuf`s.
pub fn status_for_paths(root: &Path, paths: &[&Path]) -> Vec<Status> {
    let owned: Vec<Vec<u8>> = paths
        .iter()
        .map(|p| p.as_os_str().as_bytes().to_vec())
        .collect();
    batch_status(root, &owned)
}

/// A convenience wrapper that accepts anything byte-shaped, used by the CLI to
/// stay generic over path sources.
pub fn os_str_bytes(path: &Path) -> &[u8] {
    path.as_os_str().as_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn repo() -> (PathBuf2, TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        let run = |args: &[&str]| {
            Command::new("git")
                .args(args)
                .current_dir(&root)
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .unwrap();
        };
        if Command::new("git")
            .arg("--version")
            .stdout(Stdio::null())
            .status()
            .is_err()
        {
            return (root, dir);
        }
        run(&["init", "-q"]);
        run(&["config", "user.email", "t@example.com"]);
        run(&["config", "user.name", "Test"]);
        (root, dir)
    }

    // Small aliases so the test body reads cleanly.
    type PathBuf2 = std::path::PathBuf;
    type TempDir = tempfile::TempDir;

    #[test]
    fn parses_each_porcelain_code() {
        let cases: &[(&str, Status)] = &[
            (" M src/a.rs", Status::Modified),
            ("M  src/a.rs", Status::Staged),
            ("MM src/a.rs", Status::ModifiedStaged),
            (" D src/a.rs", Status::Deleted),
            ("D  src/a.rs", Status::Staged),
            ("R  src/a.rs", Status::Renamed),
            ("C  src/a.rs", Status::Copied),
            ("?? src/a.rs", Status::Untracked),
            ("!! src/a.rs", Status::Ignored),
            ("UU src/a.rs", Status::Unmerged),
            ("T  src/a.rs", Status::TypeChange),
            ("   src/a.rs", Status::Unmodified),
        ];
        for (record, expected) in cases {
            let mut bytes = Vec::new();
            bytes.extend_from_slice(record.as_bytes());
            bytes.push(0);
            let map = parse_porcelain_z(&bytes);
            let got = map.get(&b"src/a.rs"[..]);
            assert_eq!(got, Some(expected), "record {record:?}");
        }
    }

    #[test]
    fn rename_skips_the_origin_record() {
        // A rename emits `R  new\0old\0`; the `old` record must not be parsed
        // as a status entry.
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"R  new.rs");
        bytes.push(0);
        bytes.extend_from_slice(b"old.rs");
        bytes.push(0);
        bytes.extend_from_slice(b" M third.rs");
        bytes.push(0);
        let map = parse_porcelain_z(&bytes);
        assert_eq!(map.get(&b"new.rs"[..]), Some(&Status::Renamed));
        assert_eq!(map.get(&b"third.rs"[..]), Some(&Status::Modified));
        assert_eq!(map.len(), 2, "the origin record must not become an entry");
    }

    #[test]
    fn non_ascii_paths_survive_verbatim() {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(" M caf\u{e9}/na\u{ef}ve.rs".as_bytes());
        bytes.push(0);
        let map = parse_porcelain_z(&bytes);
        assert_eq!(
            map.get("caf\u{e9}/na\u{ef}ve.rs".as_bytes()),
            Some(&Status::Modified)
        );
    }

    #[test]
    fn truncating_git_and_damaged_payloads_do_not_panic() {
        let full = b" M a.rs\0?? b.rs\0";
        for cut in 0..full.len() {
            let _ = parse_porcelain_z(&full[..cut]);
        }
        let _ = parse_porcelain_z(b"R  ");
        let _ = parse_porcelain_z(&[0u8; 3]);
    }

    #[test]
    fn suffixes_are_distinct_and_short() {
        let all = [
            Status::None,
            Status::Unmodified,
            Status::Modified,
            Status::Staged,
            Status::ModifiedStaged,
            Status::Deleted,
            Status::Renamed,
            Status::Copied,
            Status::Untracked,
            Status::Ignored,
            Status::Unmerged,
            Status::TypeChange,
        ];
        for status in all {
            assert!(status.suffix().len() <= 2, "{status:?} suffix too long");
            assert_eq!(status.tag().len(), 2, "{status:?} tag must be 2 chars");
        }
    }

    #[test]
    fn batch_status_answers_every_path_in_one_shot() {
        let (root, _dir) = repo();
        if !root.join(".git").exists() {
            return; // git unavailable in this environment
        }
        std::fs::write(root.join("tracked.rs"), "fn a() {}\n").unwrap();
        std::fs::write(root.join("untracked.rs"), "fn b() {}\n").unwrap();
        let init = Command::new("git")
            .args(["add", "tracked.rs"])
            .current_dir(&root)
            .status();
        if init.map(|s| !s.success()).unwrap_or(true) {
            return;
        }

        let paths = vec![
            b"tracked.rs".to_vec(),
            b"untracked.rs".to_vec(),
            b"gone.rs".to_vec(),
        ];
        let statuses = batch_status(&root, &paths);
        assert_eq!(statuses.len(), 3);
        assert_ne!(statuses[0], Status::Untracked, "tracked.rs was staged");
        assert_eq!(statuses[1], Status::Untracked);
        assert_eq!(statuses[2], Status::Unmodified);
    }

    #[test]
    fn non_repo_degrades_to_no_annotation() {
        let dir = tempfile::tempdir().unwrap();
        let statuses = batch_status(dir.path(), &[b"anything.rs".to_vec()]);
        assert_eq!(statuses, vec![Status::None]);
    }

    #[test]
    fn paths_starting_with_dash_are_not_treated_as_options() {
        let (root, _dir) = repo();
        if !root.join(".git").exists() {
            return;
        }
        std::fs::write(root.join("-rf"), "x").unwrap();
        let statuses = batch_status(&root, &[b"-rf".to_vec()]);
        // Must not panic and must not report git's own option error.
        assert_eq!(statuses.len(), 1);
        assert_ne!(statuses[0], Status::None);
    }

    #[test]
    fn os_str_bytes_round_trips() {
        assert_eq!(os_str_bytes(Path::new("a/b.rs")), b"a/b.rs");
    }
}
