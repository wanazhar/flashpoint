//! On-disk path index: a sorted, mmap-able arena of relative paths.

use std::fs::{self, File};
use std::io::{self, Write};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use memmap2::{Mmap, MmapOptions};

use crate::paths::{PathSource, Paths};

/// When set, indexes live in `<root>/.ff/` instead of the XDG cache.
static INDEX_LOCAL: AtomicBool = AtomicBool::new(false);

/// Prefer a project-local `.ff/` directory for index files.
pub fn set_index_local(enabled: bool) {
    INDEX_LOCAL.store(enabled, Ordering::Relaxed);
}

pub fn index_local() -> bool {
    INDEX_LOCAL.load(Ordering::Relaxed)
        || std::env::var_os("FF_INDEX_LOCAL").is_some_and(|v| v != "0")
}

const MAGIC: &[u8; 8] = b"FFIDX001";
const VERSION: u16 = 1;
const HEADER_LEN: usize = 128;

const OFF_ROOT_LEN: usize = 12;
const OFF_PATH_COUNT: usize = 16;
const OFF_ARENA_LEN: usize = 24;
const OFF_ARENA_OFF: usize = 32;
const OFF_SPANS_OFF: usize = 40;
const OFF_BUILT_AT: usize = 48;

/// Outcome of an index build.
#[derive(Debug)]
pub struct BuildStats {
    pub files: usize,
    pub arena_bytes: usize,
    pub elapsed: Duration,
}

/// A memory-mapped index over one root directory.
#[derive(Debug)]
pub struct Index {
    mmap: Mmap,
    path_count: usize,
    arena_off: usize,
    spans_off: usize,
    built_at: i64,
    root: PathBuf,
}

impl Index {
    /// Map and validate an index file, refusing anything corrupt or built for
    /// a different root.
    pub fn open(file: &Path, expected_root: &Path) -> io::Result<Self> {
        let data = File::open(file)?;
        let mmap = unsafe { MmapOptions::new().map(&data)? };

        if mmap.len() < HEADER_LEN {
            return Err(invalid("index truncated"));
        }
        if &mmap[0..8] != MAGIC {
            return Err(invalid("not an ff index"));
        }
        if get_u16(&mmap, 8) != VERSION {
            return Err(invalid("unsupported index version"));
        }

        let root_len = get_u32(&mmap, OFF_ROOT_LEN) as usize;
        let path_count = get_u64(&mmap, OFF_PATH_COUNT) as usize;
        let arena_len = get_u64(&mmap, OFF_ARENA_LEN) as usize;
        let arena_off = get_u64(&mmap, OFF_ARENA_OFF) as usize;
        let spans_off = get_u64(&mmap, OFF_SPANS_OFF) as usize;
        let built_at = get_i64(&mmap, OFF_BUILT_AT);

        let root_end = HEADER_LEN
            .checked_add(root_len)
            .ok_or_else(|| invalid("bad header"))?;
        let spans_len = path_count
            .checked_mul(8)
            .ok_or_else(|| invalid("bad header"))?;
        if root_end > mmap.len()
            || arena_off < root_end
            || arena_off.checked_add(arena_len).is_none_or(|end| end > mmap.len())
            || spans_off < arena_off
            || spans_off.checked_add(spans_len).is_none_or(|end| end > mmap.len())
        {
            return Err(invalid("index sections out of bounds"));
        }

        let root = PathBuf::from(std::ffi::OsString::from_vec(
            mmap[HEADER_LEN..root_end].to_vec(),
        ));
        let canonical = expected_root.canonicalize()?;
        if root != canonical {
            return Err(invalid("index belongs to a different root"));
        }

        if !spans_valid(&mmap, spans_off, path_count, arena_len) {
            return Err(invalid("index spans corrupt"));
        }

        let _ = arena_len; // validated above via spans_valid
        Ok(Self {
            mmap,
            path_count,
            arena_off,
            spans_off,
            built_at,
            root,
        })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn built_at(&self) -> i64 {
        self.built_at
    }
}

impl PathSource for Index {
    fn len(&self) -> usize {
        self.path_count
    }

    fn get(&self, index: usize) -> &[u8] {
        let at = self.spans_off + index * 8;
        let offset = get_u32(&self.mmap, at) as usize;
        let len = get_u32(&self.mmap, at + 4) as usize;
        &self.mmap[self.arena_off + offset..self.arena_off + offset + len]
    }

    fn index_tie_break(&self) -> bool {
        true
    }
}

/// Build (or rebuild) the index for `root`, written atomically to `dest`.
pub fn build(root: &Path, dest: &Path) -> io::Result<BuildStats> {
    let started = Instant::now();
    let root = root.canonicalize()?;
    let sorted = sort_paths(crate::walk::collect_files_relative(&root));

    let files = sorted.len();
    let arena_bytes = sorted.total_bytes();
    let root_bytes = root.as_os_str().as_bytes();
    let arena_off = align_up(HEADER_LEN + root_bytes.len(), 64);
    let spans_off = align_up(arena_off + arena_bytes, 8);

    let mut header = [0u8; HEADER_LEN];
    header[..8].copy_from_slice(MAGIC);
    put_u16(&mut header, 8, VERSION);
    put_u32(&mut header, OFF_ROOT_LEN, root_bytes.len() as u32);
    put_u64(&mut header, OFF_PATH_COUNT, files as u64);
    put_u64(&mut header, OFF_ARENA_LEN, arena_bytes as u64);
    put_u64(&mut header, OFF_ARENA_OFF, arena_off as u64);
    put_u64(&mut header, OFF_SPANS_OFF, spans_off as u64);
    put_i64(&mut header, OFF_BUILT_AT, unix_now());

    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = dest.with_extension("tmp");
    {
        let mut file = File::create(&tmp)?;
        file.write_all(&header)?;
        file.write_all(root_bytes)?;
        file.write_all(&vec![0u8; arena_off - HEADER_LEN - root_bytes.len()])?;
        file.write_all(sorted.arena())?;
        file.write_all(&vec![0u8; spans_off - arena_off - arena_bytes])?;
        let mut spans = Vec::with_capacity(files * 8);
        for index in 0..files {
            let (offset, len) = sorted.span(index);
            spans.extend_from_slice(&offset.to_le_bytes());
            spans.extend_from_slice(&len.to_le_bytes());
        }
        file.write_all(&spans)?;
    }
    fs::rename(&tmp, dest)?;

    Ok(BuildStats {
        files,
        arena_bytes,
        elapsed: started.elapsed(),
    })
}

/// Cache directory for `root`'s index, keyed by the canonical root path
/// (or `<root>/.ff` when `--index-local` / `FF_INDEX_LOCAL` is set).
pub fn cache_dir_for(root: &Path) -> io::Result<PathBuf> {
    let canonical = root.canonicalize()?;
    if index_local() {
        return Ok(canonical.join(".ff"));
    }
    let hash = fnv1a64(canonical.as_os_str().as_bytes());
    Ok(cache_base()?.join("ff").join(format!("{hash:016x}")))
}

/// Path of the index file for `root`.
pub fn index_path_for(root: &Path) -> io::Result<PathBuf> {
    Ok(cache_dir_for(root)?.join("index.bin"))
}

fn cache_base() -> io::Result<PathBuf> {
    if let Some(dir) = std::env::var_os("XDG_CACHE_HOME") {
        if !dir.is_empty() {
            return Ok(PathBuf::from(dir));
        }
    }
    match std::env::var_os("HOME") {
        Some(home) => Ok(PathBuf::from(home).join(".cache")),
        None => Err(io::Error::new(
            io::ErrorKind::NotFound,
            "neither XDG_CACHE_HOME nor HOME is set",
        )),
    }
}

fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for &byte in bytes {
        hash ^= byte as u64;
        hash = hash.wrapping_mul(0x100_0000_01b3);
    }
    hash
}

fn sort_paths(paths: Paths) -> Paths {
    let mut order: Vec<u32> = (0..paths.len() as u32).collect();
    order.sort_unstable_by(|&a, &b| paths.get(a as usize).cmp(paths.get(b as usize)));
    let mut sorted = Paths::with_capacity(paths.total_bytes(), paths.len());
    for index in order {
        sorted.push(paths.get(index as usize));
    }
    sorted
}

fn spans_valid(data: &[u8], spans_off: usize, count: usize, arena_len: usize) -> bool {
    for index in 0..count {
        let at = spans_off + index * 8;
        let offset = get_u32(data, at) as usize;
        let len = get_u32(data, at + 4) as usize;
        if offset + len > arena_len {
            return false;
        }
    }
    true
}

fn align_up(value: usize, alignment: usize) -> usize {
    (value + alignment - 1) & !(alignment - 1)
}

fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|now| now.as_secs() as i64)
        .unwrap_or(0)
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.to_string())
}

fn put_u16(buf: &mut [u8], offset: usize, value: u16) {
    buf[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
}

fn put_u32(buf: &mut [u8], offset: usize, value: u32) {
    buf[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

fn put_u64(buf: &mut [u8], offset: usize, value: u64) {
    buf[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
}

fn put_i64(buf: &mut [u8], offset: usize, value: i64) {
    buf[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
}

fn get_u16(buf: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes(buf[offset..offset + 2].try_into().unwrap())
}

fn get_u32(buf: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(buf[offset..offset + 4].try_into().unwrap())
}

fn get_u64(buf: &[u8], offset: usize) -> u64 {
    u64::from_le_bytes(buf[offset..offset + 8].try_into().unwrap())
}

fn get_i64(buf: &[u8], offset: usize) -> i64 {
    i64::from_le_bytes(buf[offset..offset + 8].try_into().unwrap())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture_root() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/tree")
    }

    #[test]
    fn round_trip_enumerates_walk_output() {
        let root = fixture_root();
        let cache = tempfile::tempdir().unwrap();
        let dest = cache.path().join("index.bin");
        let stats = build(&root, &dest).unwrap();
        assert_eq!(stats.files, 2);

        let index = Index::open(&dest, &root).unwrap();
        let mut from_index: Vec<Vec<u8>> = (0..index.len()).map(|i| index.get(i).to_vec()).collect();
        from_index.sort();

        let walked = crate::walk::collect_files_relative(&root);
        let mut from_walk: Vec<Vec<u8>> =
            (0..walked.len()).map(|i| walked.get(i).to_vec()).collect();
        from_walk.sort();

        assert_eq!(from_index, from_walk);
        assert_eq!(index.root(), root.canonicalize().unwrap().as_path());
    }

    #[test]
    fn rejects_corrupt_or_foreign_files() {
        let root = fixture_root();
        let cache = tempfile::tempdir().unwrap();
        let good = cache.path().join("index.bin");
        build(&root, &good).unwrap();

        let scratch = tempfile::tempdir().unwrap();
        let garbage = scratch.path().join("garbage.bin");
        std::fs::write(&garbage, b"not an index").unwrap();
        assert!(Index::open(&garbage, &root).is_err());

        let bytes = std::fs::read(&good).unwrap();
        let truncated = scratch.path().join("truncated.bin");
        std::fs::write(&truncated, &bytes[..bytes.len() / 2]).unwrap();
        assert!(Index::open(&truncated, &root).is_err());

        let foreign_root = tempfile::tempdir().unwrap();
        assert!(Index::open(&good, foreign_root.path()).is_err());
    }

    #[test]
    fn cache_paths_are_stable() {
        let first = index_path_for(Path::new("/tmp")).unwrap();
        let second = index_path_for(Path::new("/tmp")).unwrap();
        assert_eq!(first, second);
        assert!(first.ends_with("index.bin"));
    }
}
