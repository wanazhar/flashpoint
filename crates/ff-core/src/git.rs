//! Git status integration for annotating files with their git state.

use std::path::Path;
use std::process::Command;

/// Git status of a file relative to the working tree.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    /// No git repo or file not tracked
    None,
    /// File is unmodified
    Unmodified,
    /// File is modified
    Modified,
    /// File is staged (added to index)
    Staged,
    /// File is both modified and staged
    ModifiedStaged,
    /// File is untracked
    Untracked,
    /// File is ignored by git
    Ignored,
    /// File has unmerged conflicts
    Unmerged,
}

impl Status {
    /// Returns a single-character suffix for display
    pub fn suffix(self) -> &'static str {
        match self {
            Status::None => "",
            Status::Unmodified => "",
            Status::Modified => "M",
            Status::Staged => "S",
            Status::ModifiedStaged => "MS",
            Status::Untracked => "?",
            Status::Ignored => "I",
            Status::Unmerged => "U",
        }
    }

    /// Returns an ANSI color code (if applicable)
    pub fn color(self) -> Option<&'static str> {
        match self {
            Status::Modified | Status::ModifiedStaged => Some("\x1b[33m"), // yellow
            Status::Staged => Some("\x1b[32m"), // green
            Status::Untracked => Some("\x1b[36m"), // cyan
            Status::Unmerged => Some("\x1b[31m"), // red
            _ => None,
        }
    }
}

/// Queries git status for a single file path using `git status --porcelain`.
/// Returns `Status::None` if not in a git repo or on error.
pub fn file_status(root: &Path, rel_path: &[u8]) -> Status {
    let path_str = match std::str::from_utf8(rel_path) {
        Ok(s) => s,
        Err(_) => return Status::None,
    };

    let full_path = root.join(path_str);

    let output = Command::new("git")
        .args(["status", "--porcelain", "--ignored", &full_path.display().to_string()])
        .current_dir(root)
        .output();

    let Ok(output) = output else {
        return Status::None;
    };

    if !output.status.success() {
        return Status::None;
    }

    let stdout = String::from_utf8_lossy(&output.stdout);
    let line = stdout.lines().next();

    match line {
        Some(line) if line.len() >= 2 => {
            let x = line.chars().next().unwrap();
            let y = line.chars().nth(1).unwrap();

            match (x, y) {
                (' ', 'M') => Status::Modified,
                ('M', ' ') => Status::Staged,
                ('M', 'M') => Status::ModifiedStaged,
                (' ', 'D') => Status::Modified,
                ('D', ' ') => Status::Staged,
                (' ', 'A') => Status::Untracked,
                ('?', '?') => Status::Untracked,
                ('!', '!') => Status::Ignored,
                ('U', _) | (_, 'U') => Status::Unmerged,
                _ => Status::Unmodified,
            }
        }
        _ => Status::Unmodified,
    }
}

/// Batch query for multiple files. For large batches, this should be
/// optimized to query the index once, but for now we do per-file lookups.
pub fn batch_status(root: &Path, paths: &[Vec<u8>]) -> Vec<Status> {
    paths.iter()
        .map(|p| file_status(root, p))
        .collect()
}
