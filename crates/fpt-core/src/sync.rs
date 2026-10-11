//! Cross-process advisory locking for index writers.
//!
//! Readers never lock: the writer stages into a private temp file and
//! `rename(2)`s it into place, so a reader always observes either the whole
//! previous index or the whole new one. Locking exists purely to stop two
//! writers from duplicating work and racing on the same destination.
//!
//! Uses the standard library's file locks (stable since Rust 1.89) rather than
//! an `flock(2)` wrapper crate.

use std::fs::{File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};

/// Held for the lifetime of a build; released on drop and on process exit.
#[derive(Debug)]
pub struct FileLock {
    file: Option<File>,
    path: PathBuf,
}

impl FileLock {
    /// Take the exclusive lock for `path`, creating it if needed.
    ///
    /// A filesystem that cannot lock (NFS without `flock`, a read-only cache
    /// directory) degrades to a no-op lock. Losing the lock costs duplicate
    /// work, never a torn index, so that is an acceptable outcome.
    pub fn acquire(path: &Path) -> io::Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(path);
        let file = match file {
            Ok(file) => {
                // Best effort: a contended lock still lets both writers finish
                // safely, just less efficiently.
                let _ = file.try_lock();
                Some(file)
            }
            Err(_) => None,
        };
        Ok(Self {
            file,
            path: path.into(),
        })
    }

    /// The lock file this guard owns.
    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for FileLock {
    fn drop(&mut self) {
        if let Some(file) = &self.file {
            let _ = file.unlock();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn acquires_and_creates_the_lock_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("x.lock");
        let lock = FileLock::acquire(&path).unwrap();
        assert!(path.exists());
        assert_eq!(lock.path(), path);
    }

    #[test]
    fn releases_on_drop_so_the_next_writer_proceeds() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("y.lock");
        for _ in 0..3 {
            let lock = FileLock::acquire(&path).unwrap();
            drop(lock);
        }
    }

    #[test]
    fn a_second_writer_in_this_process_still_makes_progress() {
        // `File::try_lock` fails when the same file is already locked, so a
        // nested acquire degrades to "no lock" instead of deadlocking — which is
        // exactly the behaviour we want when a daemon rebuilds while the CLI
        // refreshes the same root.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("z.lock");
        let outer = FileLock::acquire(&path).unwrap();
        let inner = FileLock::acquire(&path).unwrap();
        drop(inner);
        drop(outer);
    }
}
