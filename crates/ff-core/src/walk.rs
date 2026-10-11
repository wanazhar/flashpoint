//! Filesystem traversal with `rg`/`fd`-compatible ignore semantics.

use std::os::unix::ffi::OsStrExt;
use std::path::Path;

use ignore::WalkBuilder;

use crate::paths::Paths;

/// Configuration for filesystem walking.
#[derive(Debug, Clone, Default)]
pub struct WalkConfig {
    /// Include hidden files and directories
    pub hidden: bool,
    /// Don't respect .gitignore and ignore files
    pub no_ignore: bool,
    /// Maximum depth to traverse (None = unlimited)
    pub max_depth: Option<usize>,
    /// File type filter
    pub file_type: Option<FileType>,
    /// Extension filter (e.g., ".rs", ".toml")
    pub extensions: Vec<String>,
    /// Exclusion patterns (glob patterns)
    pub exclude: Vec<String>,
}

/// File type filter
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileType {
    /// Regular files
    File,
    /// Directories
    Directory,
    /// Symbolic links
    Symlink,
    /// Executable files
    Executable,
    /// Empty files or directories
    Empty,
}

impl WalkConfig {
    /// Create a new default walk configuration
    pub fn new() -> Self {
        Self::default()
    }

    /// Set hidden flag
    pub fn hidden(mut self, hidden: bool) -> Self {
        self.hidden = hidden;
        self
    }

    /// Set no-ignore flag
    pub fn no_ignore(mut self, no_ignore: bool) -> Self {
        self.no_ignore = no_ignore;
        self
    }

    /// Set max depth
    pub fn max_depth(mut self, depth: Option<usize>) -> Self {
        self.max_depth = depth;
        self
    }

    /// Set file type filter
    pub fn file_type(mut self, file_type: FileType) -> Self {
        self.file_type = Some(file_type);
        self
    }

    /// Add extension filter
    pub fn add_extension(mut self, ext: String) -> Self {
        self.extensions.push(ext);
        self
    }

    /// Add exclusion pattern
    pub fn add_exclude(mut self, pattern: String) -> Self {
        self.exclude.push(pattern);
        self
    }
}

/// Walk `root`, keeping the root prefix on each path — this is the output
/// format `--list` shares with `rg --files ROOT`.
pub fn collect_files(root: &Path) -> Paths {
    collect_with_config(root, true, &WalkConfig::default())
}

/// Walk `root`, storing paths relative to it — the format used for index
/// contents and query candidates.
pub fn collect_files_relative(root: &Path) -> Paths {
    collect_with_config(root, false, &WalkConfig::default())
}

/// Walk `root` with custom configuration.
pub fn collect_files_with_config(root: &Path, config: &WalkConfig) -> Paths {
    collect_with_config(root, false, config)
}

fn collect_with_config(root: &Path, keep_prefix: bool, config: &WalkConfig) -> Paths {
    let root_bytes = root.as_os_str().as_bytes();
    let mut builder = WalkBuilder::new(root);

    if config.hidden {
        builder.hidden(false);
    }
    if config.no_ignore {
        builder.ignore(false);
        builder.git_ignore(false);
    }
    builder.max_depth(config.max_depth);
    if !config.exclude.is_empty() {
        let excludes = config.exclude.clone();
        builder.filter_entry(move |entry| {
            let path = entry.path();
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            let parent = path.parent().and_then(|p| p.file_name()).and_then(|n| n.to_str()).unwrap_or("");
            let full = path.to_string_lossy();
            excludes.iter().all(|pattern| {
                !glob_match(pattern, name) && !glob_match(pattern, parent) && !glob_match(pattern, &full)
            })
        });
    }

    struct PathCollectorVisitor<'a> {
        config: &'a WalkConfig,
        root_bytes: &'a [u8],
        keep_prefix: bool,
        local: Paths,
        shared: &'a std::sync::Mutex<Vec<Paths>>,
    }

    impl ignore::ParallelVisitor for PathCollectorVisitor<'_> {
        fn visit(&mut self, entry: Result<ignore::DirEntry, ignore::Error>) -> ignore::WalkState {
            let Ok(entry) = entry else { return ignore::WalkState::Continue; };

            let ft = entry.file_type();
            if let Some(filter_type) = self.config.file_type {
                match filter_type {
                    FileType::File => {
                        if !ft.is_some_and(|k| k.is_file()) {
                            return ignore::WalkState::Continue;
                        }
                    }
                    FileType::Directory => {
                        if !ft.is_some_and(|k| k.is_dir()) {
                            return ignore::WalkState::Continue;
                        }
                    }
                    FileType::Symlink => {
                        if !ft.is_some_and(|k| k.is_symlink()) {
                            return ignore::WalkState::Continue;
                        }
                    }
                    FileType::Executable => {
                        if !ft.is_some_and(|k| k.is_file()) {
                            return ignore::WalkState::Continue;
                        }
                        use std::os::unix::fs::PermissionsExt;
                        let metadata = entry.metadata().ok();
                        let mode = metadata.map(|m| m.permissions().mode());
                        if !mode.is_some_and(|m| m & 0o111 != 0) {
                            return ignore::WalkState::Continue;
                        }
                    }
                    FileType::Empty => {
                        let metadata = entry.metadata().ok();
                        let size = metadata.map(|m| m.len());
                        if !size.is_some_and(|s| s == 0) {
                            return ignore::WalkState::Continue;
                        }
                    }
                }
            } else {
                if !ft.is_some_and(|kind| kind.is_file()) {
                    return ignore::WalkState::Continue;
                }
            }            if !self.config.extensions.is_empty() {
                let path = entry.path();
                let ext = path.extension().and_then(|e| e.to_str());
                // Hot loop: compare extensions case-insensitively on the fly
                // instead of allocating lowercased strings per entry.
                let matches = self.config.extensions.iter().any(|allowed| {
                    let allowed = allowed.trim_start_matches('.');
                    ext.is_some_and(|e| e.len() == allowed.len()
                        && e.bytes()
                            .zip(allowed.bytes())
                            .all(|(a, b)| a.to_ascii_lowercase() == b.to_ascii_lowercase()))
                });
                if !matches {
                    return ignore::WalkState::Continue;
                }
            }

            let full = entry.path().as_os_str().as_bytes();
            let bytes = if self.keep_prefix {
                full
            } else {
                strip_root(full, self.root_bytes)
            };
            self.local.push(bytes.strip_prefix(b"./").unwrap_or(bytes));
            ignore::WalkState::Continue
        }
    }

    impl Drop for PathCollectorVisitor<'_> {
        fn drop(&mut self) {
            if !self.local.is_empty() {
                let mut guard = self.shared.lock().unwrap();
                guard.push(std::mem::take(&mut self.local));
            }
        }
    }

    struct PathCollectorBuilder<'a> {
        config: &'a WalkConfig,
        root_bytes: &'a [u8],
        keep_prefix: bool,
        shared: &'a std::sync::Mutex<Vec<Paths>>,
    }

    impl<'a, 's> ignore::ParallelVisitorBuilder<'s> for PathCollectorBuilder<'a>
    where
        'a: 's,
    {
        fn build(&mut self) -> Box<dyn ignore::ParallelVisitor + 's> {
            Box::new(PathCollectorVisitor {
                config: self.config,
                root_bytes: self.root_bytes,
                keep_prefix: self.keep_prefix,
                local: Paths::with_capacity(64 * 1024, 2048),
                shared: self.shared,
            })
        }
    }

    let shared = std::sync::Mutex::new(Vec::new());
    let mut visitor_builder = PathCollectorBuilder {
        config,
        root_bytes,
        keep_prefix,
        shared: &shared,
    };
    builder.build_parallel().visit(&mut visitor_builder);
    let mut batches = shared.into_inner().unwrap_or_default();
    // Merging N in-memory arenas: do it top-down / pairwise so the biggest
    // arena is written once. Sorting batches by size descending means each
    // `extend` copies the source arena into the (already allocated) target —
    // total copy volume stays one pass instead of re-growing serially.
    batches.sort_unstable_by_key(|batch| std::cmp::Reverse(batch.total_bytes()));
    if batches.is_empty() {
        return Paths::new();
    }
    let total_bytes: usize = batches.iter().map(|p| p.total_bytes()).sum();
    let total_paths: usize = batches.iter().map(|p| p.len()).sum();
    let mut paths = Paths::with_capacity(total_bytes, total_paths);
    for batch in batches {
        paths.extend(batch);
    }
    paths
}


/// Simple glob matching (no full glob library to keep dependencies minimal)
fn glob_match(pattern: &str, text: &str) -> bool {
    // Simple cases first
    if pattern == "*" {
        return true;
    }
    if pattern == text {
        return true;
    }
    // Wildcard at end
    if let Some(prefix) = pattern.strip_suffix('*') {
        return text.starts_with(prefix);
    }
    // Wildcard at start
    if let Some(suffix) = pattern.strip_prefix('*') {
        return text.ends_with(suffix);
    }
    false
}

fn strip_root<'a>(full: &'a [u8], root: &[u8]) -> &'a [u8] {
    match full.strip_prefix(root) {
        Some(rest) => rest.strip_prefix(b"/").unwrap_or(rest),
        None => full,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture_root() -> std::path::PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/tree")
    }

    #[test]
    fn collects_files_and_respects_ignores() {
        let root = fixture_root();
        let paths = collect_files(&root);
        let prefix = format!("{}/", root.display()).into_bytes();
        let mut got: Vec<String> = (0..paths.len())
            .map(|index| {
                let relative = paths
                    .get(index)
                    .strip_prefix(&prefix[..])
                    .expect("walked path lives under the root");
                String::from_utf8(relative.to_vec()).unwrap()
            })
            .collect();
        got.sort();
        assert_eq!(got, vec!["a/b/kept.rs".to_string(), "top.rs".to_string()]);
    }

    #[test]
    fn relative_walk_strips_root() {
        let paths = collect_files_relative(&fixture_root());
        let mut got: Vec<String> = (0..paths.len())
            .map(|index| String::from_utf8(paths.get(index).to_vec()).unwrap())
            .collect();
        got.sort();
        assert_eq!(got, vec!["a/b/kept.rs".to_string(), "top.rs".to_string()]);
    }
}
