//! Core engine for `fpt`: filesystem walking, indexing, path matching, and
//! content search.

pub mod content;
pub mod daemon;
pub mod frecency;
pub mod git;
pub mod index;
pub mod matcher;
pub mod paths;
pub mod search;
pub mod session;
pub mod sync;
pub mod walk;

/// Crate version, used for `fpt --version` and the index header.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
