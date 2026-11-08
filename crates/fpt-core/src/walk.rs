//! Filesystem traversal with `rg`/`fd`-compatible ignore semantics.
//!
//! Exclusions are real globs, not the substring test this module used to carry:
//! `-E '*.log'`, `-E '*target*'` and `-E '**/node_modules/**'` all behave the way
//! users of `fd`/`rg` expect, and a bare `-E target` prunes every `target`
//! directory at any depth.

use std::os::unix::ffi::OsStrExt;
use std::path::Path;

use globset::{Candidate, Glob, GlobMatcher};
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
    /// Extension filters (e.g. ".rs", ".toml")
    pub extensions: Vec<String>,
    /// Exclusion glob patterns, matched against the basename, every path
    /// component, and the full relative path.
    pub exclude: Vec<String>,
    /// Inclusion glob patterns; when non-empty, a path must match one of them.
    pub include: Vec<String>,
    /// Follow symlinks (off by default, like `fd` without `-L`).
    pub follow_links: bool,
    /// Restrict traversal to this directory subtree (relative to the root).
    pub root_subdir: Option<String>,
    /// Walk directories as well as files. Off by default: `fpt` searches files.
    pub include_dirs: bool,
    /// Capture timestamps and sizes for indexed candidates.
    pub want_metadata: bool,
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

    /// Add inclusion pattern
    pub fn add_include(mut self, pattern: String) -> Self {
        self.include.push(pattern);
        self
    }

    /// Report the first unparseable include/exclude glob.
    pub fn validate(&self) -> Result<(), String> {
        Filters::compile(self).map(|_| ())
    }

    /// True when this configuration is the plain default, i.e. an index built
    /// under it can serve a query made under a different configuration.
    pub fn is_default(&self) -> bool {
        !self.hidden
            && !self.no_ignore
            && self.max_depth.is_none()
            && self.file_type.is_none()
            && self.extensions.is_empty()
            && self.exclude.is_empty()
            && self.include.is_empty()
            && !self.follow_links
            && self.root_subdir.is_none()
            && !self.include_dirs
    }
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

/// Compiled include/exclude matchers.
///
/// Follows `fd`'s model: a pattern matches when it matches the candidate's full
/// relative path *or* just its basename. That single rule makes `*.log` match
/// `sub/c.log`, `sub/*.rs` match `sub/c.rs`, `**/node_modules/**` match at any
/// depth, and the bare name `target` prune every `target` directory — which is
/// what users actually type.
pub struct Filters {
    exclude: Vec<GlobMatcher>,
    include: Vec<GlobMatcher>,
}

impl Filters {
    /// Compile a config's globs, reporting patterns that cannot be compiled.
    pub fn compile(config: &WalkConfig) -> Result<Self, String> {
        let mut exclude = Vec::with_capacity(config.exclude.len());
        for pattern in &config.exclude {
            exclude.push(compile_glob(pattern)?);
        }
        let mut include = Vec::with_capacity(config.include.len());
        for pattern in &config.include {
            include.push(compile_glob(pattern)?);
        }
        Ok(Self { exclude, include })
    }

    pub fn is_empty(&self) -> bool {
        self.exclude.is_empty() && self.include.is_empty()
    }

    /// True when `relative` (raw bytes, `/`-separated) should be pruned.
    pub fn rejects(&self, relative: &[u8]) -> bool {
        if self.exclude.is_empty() {
            return false;
        }
        let whole = Candidate::from_bytes(relative);
        let basename = basename(relative);
        let leaf = Candidate::from_bytes(basename);
        self.exclude
            .iter()
            .any(|matcher| matcher.is_match_candidate(&whole) || matcher.is_match_candidate(&leaf))
    }

    /// True when `relative` fails every include glob.
    pub fn excluded_by_include(&self, relative: &[u8]) -> bool {
        if self.include.is_empty() {
            return false;
        }
        let whole = Candidate::from_bytes(relative);
        let leaf = Candidate::from_bytes(basename(relative));
        !self
            .include
            .iter()
            .any(|matcher| matcher.is_match_candidate(&whole) || matcher.is_match_candidate(&leaf))
    }
}

fn basename(relative: &[u8]) -> &[u8] {
    match relative.iter().rposition(|&byte| byte == b'/') {
        Some(at) => &relative[at + 1..],
        None => relative,
    }
}

fn compile_glob(pattern: &str) -> Result<GlobMatcher, String> {
    Glob::new(pattern)
        .map(|glob| glob.compile_matcher())
        .map_err(|err| format!("invalid glob '{pattern}': {err}"))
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

/// [`collect_files_with_config`] keeping the root prefix on every path, the
/// listing format `rg --files ROOT` produces.
pub fn collect_files_with_config_prefixed(root: &Path, config: &WalkConfig) -> Paths {
    collect_with_config(root, true, config)
}

fn collect_with_config(root: &Path, keep_prefix: bool, config: &WalkConfig) -> Paths {
    let root_bytes = root.as_os_str().as_bytes();
    let mut builder = WalkBuilder::new(root);

    // `hidden(true)` in the `ignore` crate means "skip hidden entries", so the
    // flag is inverted on the way in.
    if config.hidden {
        builder.hidden(false);
    }
    if config.no_ignore {
        builder.ignore(false);
        builder.git_ignore(false);
        builder.git_exclude(false);
    }
    if config.follow_links {
        builder.follow_links(true);
    }
    builder.max_depth(config.max_depth);
    if let Some(sub) = &config.root_subdir {
        let start = root.join(sub);
        if start.is_dir() {
            return collect_with_config(&start, keep_prefix, config);
        }
    }

    // Extension filters are a cheap per-entry test we can do ourselves.
    let extensions: Vec<Vec<u8>> = config
        .extensions
        .iter()
        .map(|ext| {
            ext.trim_start_matches('.')
                .to_ascii_lowercase()
                .into_bytes()
        })
        .collect();
    let filters = Filters::compile(config).unwrap_or_else(|_| Filters {
        exclude: Vec::new(),
        include: Vec::new(),
    });

    struct PathCollectorVisitor<'a> {
        config: &'a WalkConfig,
        extensions: &'a [Vec<u8>],
        root_bytes: &'a [u8],
        keep_prefix: bool,
        filters: &'a Filters,
        local: Paths,
        shared: &'a std::sync::Mutex<Vec<Paths>>,
    }

    impl PathCollectorVisitor<'_> {
        /// Relative path for matching, without allocating where possible.
        fn relative<'b>(&self, full: &'b [u8]) -> &'b [u8] {
            if self.keep_prefix {
                full
            } else {
                strip_root(full, self.root_bytes)
            }
        }
    }

    impl ignore::ParallelVisitor for PathCollectorVisitor<'_> {
        fn visit(&mut self, entry: Result<ignore::DirEntry, ignore::Error>) -> ignore::WalkState {
            let Ok(entry) = entry else {
                return ignore::WalkState::Continue;
            };

            let ft = entry.file_type();
            let is_dir = ft.is_some_and(|k| k.is_dir());

            let full = entry.path().as_os_str().as_bytes();
            let relative = self.relative(full);

            // Filters run *before* the "is this a directory we want to record"
            // decision. Returning early for directories first would mean an
            // exclude glob never sees a directory and so can never prune its
            // subtree — which is exactly what `-E target` needs to do.
            if !self.filters.is_empty() {
                if self.filters.rejects(relative) {
                    return if is_dir {
                        ignore::WalkState::Skip
                    } else {
                        ignore::WalkState::Continue
                    };
                }
                if !is_dir && self.filters.excluded_by_include(relative) {
                    return ignore::WalkState::Continue;
                }
            }

            if !self.extensions.is_empty() && !is_dir {
                let matches = Path::new(std::ffi::OsStr::from_bytes(relative))
                    .extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|ext| {
                        let lowered = ext.to_ascii_lowercase().into_bytes();
                        self.extensions.contains(&lowered)
                    });
                if !matches {
                    return ignore::WalkState::Continue;
                }
            }

            let wanted = match self.config.file_type {
                Some(FileType::File) => ft.is_some_and(|k| k.is_file()),
                Some(FileType::Directory) => is_dir,
                Some(FileType::Symlink) => ft.is_some_and(|k| k.is_symlink()),
                Some(FileType::Executable) => {
                    ft.is_some_and(|k| k.is_file()) && {
                        use std::os::unix::fs::PermissionsExt;
                        entry
                            .metadata()
                            .ok()
                            .is_some_and(|m| m.permissions().mode() & 0o111 != 0)
                    }
                }
                Some(FileType::Empty) => {
                    let size = entry.metadata().ok().map(|m| m.len());
                    let empty_dir = is_dir
                        && entry
                            .path()
                            .read_dir()
                            .map(|mut d| d.next().is_none())
                            .unwrap_or(false);
                    size.is_some_and(|s| s == 0) || empty_dir
                }
                // No `-t`: files only, unless directories were explicitly asked
                // for. Directories are still traversed either way.
                None => ft.is_some_and(|k| k.is_file()) || (is_dir && self.config.include_dirs),
            };
            if !wanted {
                return ignore::WalkState::Continue;
            }

            self.local.push(relative);
            ignore::WalkState::Continue
        }
    }

    impl Drop for PathCollectorVisitor<'_> {
        fn drop(&mut self) {
            if !self.local.is_empty() {
                let mut guard = self.shared.lock().unwrap_or_else(|err| err.into_inner());
                guard.push(std::mem::take(&mut self.local));
            }
        }
    }

    struct PathCollectorBuilder<'a> {
        config: &'a WalkConfig,
        extensions: &'a [Vec<u8>],
        root_bytes: &'a [u8],
        keep_prefix: bool,
        filters: &'a Filters,
        shared: &'a std::sync::Mutex<Vec<Paths>>,
    }

    impl<'a, 's> ignore::ParallelVisitorBuilder<'s> for PathCollectorBuilder<'a>
    where
        'a: 's,
    {
        fn build(&mut self) -> Box<dyn ignore::ParallelVisitor + 's> {
            Box::new(PathCollectorVisitor {
                config: self.config,
                extensions: self.extensions,
                root_bytes: self.root_bytes,
                keep_prefix: self.keep_prefix,
                filters: self.filters,
                local: Paths::with_capacity(64 * 1024, 2048),
                shared: self.shared,
            })
        }
    }

    let shared = std::sync::Mutex::new(Vec::new());
    let mut visitor_builder = PathCollectorBuilder {
        config,
        extensions: &extensions,
        root_bytes,
        keep_prefix,
        filters: &filters,
        shared: &shared,
    };
    builder.build_parallel().visit(&mut visitor_builder);
    let mut batches = shared.into_inner().unwrap_or_default();
    // Merging N in-memory arenas: sort by size descending so the biggest arena
    // is written once. Each `extend` copies the source into the already
    // allocated target, keeping total copy volume at one pass.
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

fn strip_root<'a>(full: &'a [u8], root: &[u8]) -> &'a [u8] {
    match full.strip_prefix(root) {
        Some(rest) => rest.strip_prefix(b"/").unwrap_or(rest),
        None => full,
    }
}

/// Sorted list of the directories directly under `root`, for the TUI's
/// "browse a directory" mode.
pub fn child_dirs(root: &Path) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(root) else {
        return Vec::new();
    };
    let mut out: Vec<String> = entries
        .flatten()
        .filter(|entry| entry.path().is_dir())
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    out.sort();
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let write = |rel: &str| {
            let path = dir.path().join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, b"x").unwrap();
        };
        write("a.rs");
        write("b.log");
        write("sub/c.rs");
        write("sub/c.log");
        write("target/deep/d.rs");
        write("target/deep/d.log");
        write("node_modules/pkg/e.js");
        write("sub/target/f.rs");
        dir
    }

    fn listed(dir: &tempfile::TempDir, config: WalkConfig) -> Vec<String> {
        let paths = collect_files_with_config(dir.path(), &config);
        let mut out: Vec<String> = (0..paths.len())
            .map(|i| String::from_utf8(paths.get(i).to_vec()).unwrap())
            .collect();
        out.sort();
        out
    }

    #[test]
    fn default_walk_lists_every_file() {
        let dir = scratch();
        let got = listed(&dir, WalkConfig::new());
        assert_eq!(got.len(), 8, "{got:?}");
    }

    #[test]
    fn exclude_accepts_real_globs() {
        let dir = scratch();

        let by_suffix = listed(&dir, WalkConfig::new().add_exclude("*.log".to_string()));
        assert!(
            !by_suffix.iter().any(|p| p.ends_with(".log")),
            "{by_suffix:?}"
        );
        assert_eq!(by_suffix.len(), 5, "{by_suffix:?}");

        let by_component = listed(&dir, WalkConfig::new().add_exclude("target".to_string()));
        assert!(
            !by_component.iter().any(|p| p.contains("target")),
            "bare name must prune target dirs at any depth: {by_component:?}"
        );

        // The forms that used to silently match nothing.
        let wrapped = listed(&dir, WalkConfig::new().add_exclude("*target*".to_string()));
        assert!(
            !wrapped.iter().any(|p| p.contains("target")),
            "*target* must work: {wrapped:?}"
        );

        let globstar = listed(
            &dir,
            WalkConfig::new().add_exclude("**/node_modules/**".to_string()),
        );
        assert!(
            !globstar.iter().any(|p| p.contains("node_modules")),
            "**/node_modules/** must work: {globstar:?}"
        );
    }

    #[test]
    fn exclude_composes_and_is_case_sensitive_like_fd() {
        let dir = scratch();
        let both = listed(
            &dir,
            WalkConfig::new()
                .add_exclude("target".to_string())
                .add_exclude("*.log".to_string()),
        );
        assert_eq!(both.len(), 3, "{both:?}");
        // Uppercase must not match a lowercase glob.
        let upper = listed(&dir, WalkConfig::new().add_exclude("TARGET".to_string()));
        assert_eq!(upper.len(), 8);
    }

    #[test]
    fn invalid_glob_is_reported_not_ignored() {
        let filters = Filters::compile(&WalkConfig::new().add_exclude("a[".to_string()));
        assert!(filters.is_err(), "unbalanced bracket must be an error");
    }

    #[test]
    fn extension_filter_is_case_insensitive() {
        let dir = scratch();
        let rust = listed(&dir, WalkConfig::new().add_extension("RS".to_string()));
        assert_eq!(rust.len(), 4, "{rust:?}");
        assert!(rust.iter().all(|p| p.ends_with(".rs")));
    }

    #[test]
    fn max_depth_limits_traversal() {
        let dir = scratch();
        let shallow = listed(&dir, WalkConfig::new().max_depth(Some(1)));
        assert!(shallow.iter().all(|p| !p.contains('/')), "{shallow:?}");
    }

    #[test]
    fn hidden_and_no_ignore_are_honoured() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("visible.rs"), b"x").unwrap();
        std::fs::write(dir.path().join(".hidden.rs"), b"x").unwrap();

        let plain = collect_files_with_config(dir.path(), &WalkConfig::new());
        assert_eq!(plain.len(), 1);

        let with_hidden = collect_files_with_config(dir.path(), &WalkConfig::new().hidden(true));
        assert_eq!(with_hidden.len(), 2);
    }

    #[test]
    fn type_directory_returns_directories() {
        let dir = scratch();
        let dirs = listed(&dir, WalkConfig::new().file_type(FileType::Directory));
        assert!(dirs.iter().any(|p| p == "sub"));
        assert!(!dirs.iter().any(|p| p.ends_with(".rs")));
    }

    #[test]
    fn default_config_is_detected() {
        assert!(WalkConfig::new().is_default());
        assert!(!WalkConfig::new().hidden(true).is_default());
        assert!(!WalkConfig::new().add_exclude("x".into()).is_default());
        assert!(!WalkConfig::new().max_depth(Some(2)).is_default());
    }

    #[test]
    fn child_dirs_lists_sorted_subdirectories() {
        let dir = scratch();
        let dirs = child_dirs(dir.path());
        assert_eq!(dirs, vec!["node_modules", "sub", "target"]);
    }

    #[test]
    fn respects_gitignore() {
        let dir = scratch();
        std::fs::write(dir.path().join(".gitignore"), b"*.log\n").unwrap();
        let got = listed(&dir, WalkConfig::new());
        assert!(!got.iter().any(|p| p.ends_with(".log")), "{got:?}");

        let ignored_off = listed(&dir, WalkConfig::new().no_ignore(true));
        assert!(
            ignored_off.iter().any(|p| p.ends_with(".log")),
            "{ignored_off:?}"
        );
    }
}
