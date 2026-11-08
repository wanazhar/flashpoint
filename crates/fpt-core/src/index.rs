//! On-disk path index: a sorted, memory-mapped arena of relative paths.
//!
//! Layout (`index.bin`, little-endian, written atomically):
//!
//! ```text
//! header  (128 B: magic, version, flags, root path, counts, section offsets)
//! root    (raw bytes, NUL-free)
//! arena   (path bytes, concatenated)
//! spans   (path_count x (u32 offset, u32 len)) — offsets are into `arena`
//! masks   (path_count x (u64 lo, u64 hi))    — byte-presence bloom per path
//! ```
//!
//! The masks let the matcher reject a candidate with two register compares
//! instead of one `memchr` per query byte, which is what keeps keystroke
//! latency flat on million-path trees. Everything is read straight out of the
//! mapping: opening is a header parse plus a handful of bounds checks.

use std::fs::{self, File};
use std::io::{self, Write};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use memmap2::{Mmap, MmapOptions};

use crate::paths::{PathSource, Paths, u64_words};
use crate::sync::FileLock;

/// When set, indexes live in `<root>/.ff/` instead of the XDG cache.
static INDEX_LOCAL: AtomicBool = AtomicBool::new(false);

/// Prefer a project-local `.ff/` directory for index files.
pub fn set_index_local(enabled: bool) {
    INDEX_LOCAL.store(enabled, Ordering::Relaxed);
}

pub fn index_local() -> bool {
    INDEX_LOCAL.load(Ordering::Relaxed)
        || std::env::var_os("FPT_INDEX_LOCAL").is_some_and(|v| v != "0")
}

const MAGIC: &[u8; 8] = b"FPTIDX02";
const VERSION: u16 = 2;
const HEADER_LEN: usize = 128;
/// Two u64 masks per path.
pub const MASK_WORDS: usize = 2;

const OFF_VERSION: usize = 8;
const OFF_FLAGS: usize = 10;
const OFF_ROOT_LEN: usize = 12;
const OFF_PATH_COUNT: usize = 16;
const OFF_ARENA_LEN: usize = 24;
const OFF_ARENA_OFF: usize = 32;
const OFF_SPANS_OFF: usize = 40;
const OFF_MASKS_OFF: usize = 48;
const OFF_BUILT_AT: usize = 56;
const OFF_ROOT_MTIME: usize = 64;

/// Walker flags recorded at build time, so index-backed queries can tell when
/// the index was produced with settings the current invocation does not match.
pub mod walk_flags {
    pub const HIDDEN: u64 = 1 << 0;
    pub const NO_IGNORE: u64 = 1 << 1;
    pub const MAX_DEPTH: u64 = 1 << 2;
    pub const FILE_TYPE: u64 = 1 << 3;
    pub const EXTENSIONS: u64 = 1 << 4;
    pub const EXCLUDE: u64 = 1 << 5;
}

/// Outcome of an index build.
#[derive(Debug, Clone)]
pub struct BuildStats {
    pub files: usize,
    pub arena_bytes: usize,
    pub bytes: usize,
    pub elapsed: Duration,
}

/// A memory-mapped index over one root directory.
#[derive(Debug)]
pub struct Index {
    mmap: Mmap,
    path_count: usize,
    arena_off: usize,
    spans_off: usize,
    masks_off: usize,
    built_at: i64,
    root_mtime: i64,
    flags: u16,
    root: PathBuf,
}

impl Index {
    /// Map and validate an index file, refusing anything corrupt, truncated, or
    /// built for a different root.
    ///
    /// Validation is structural: every section is bounds- and alignment-checked
    /// here, while each span is bounds-checked when read. Walking the whole span
    /// table up front would add a linear pass to every query on a million-path
    /// index; the checked read in [`Index::get`] costs nothing measurable and
    /// turns a corrupt entry into an empty path instead of a panic.
    pub fn open(file: &Path, expected_root: &Path) -> io::Result<Self> {
        let data = File::open(file)?;
        let mmap = unsafe { MmapOptions::new().map(&data)? };
        validate(&mmap)?;

        let path_count = get_u64(&mmap, OFF_PATH_COUNT) as usize;
        let root_len = get_u32(&mmap, OFF_ROOT_LEN) as usize;
        let root_end = HEADER_LEN + root_len;
        let root = PathBuf::from(std::ffi::OsString::from_vec(
            mmap[HEADER_LEN..root_end].to_vec(),
        ));
        if root != expected_root.canonicalize()? {
            return Err(invalid("index belongs to a different root"));
        }

        Ok(Self {
            path_count,
            arena_off: get_u64(&mmap, OFF_ARENA_OFF) as usize,
            spans_off: get_u64(&mmap, OFF_SPANS_OFF) as usize,
            masks_off: get_u64(&mmap, OFF_MASKS_OFF) as usize,
            built_at: get_i64(&mmap, OFF_BUILT_AT),
            root_mtime: get_i64(&mmap, OFF_ROOT_MTIME),
            flags: get_u16(&mmap, OFF_FLAGS),
            root,
            mmap,
        })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Unix seconds when this index was written.
    pub fn built_at(&self) -> i64 {
        self.built_at
    }

    /// Modification time of `root` when this index was written.
    pub fn root_mtime(&self) -> i64 {
        self.root_mtime
    }

    /// Size of the mapping in bytes.
    pub fn bytes(&self) -> usize {
        self.mmap.len()
    }

    /// Walker settings recorded when this index was built. A query made with
    /// different settings must not be answered from this index.
    pub fn walk_flags(&self) -> u16 {
        self.flags
    }
}

impl PathSource for Index {
    fn len(&self) -> usize {
        self.path_count
    }

    fn get(&self, index: usize) -> &[u8] {
        if index >= self.path_count {
            return &[];
        }
        let at = self.spans_off + index * 8;
        let offset = get_u32(&self.mmap, at) as usize;
        let len = get_u32(&self.mmap, at + 4) as usize;
        let start = self.arena_off.saturating_add(offset);
        let end = start.saturating_add(len);
        // A corrupt span (or one past the count) degrades to an empty path
        // rather than slicing outside the mapping.
        self.mmap.get(start..end).unwrap_or(&[])
    }

    fn masks(&self) -> Option<&[u64]> {
        let at = self.masks_off;
        let len = self.path_count * MASK_WORDS * 8;
        // SAFETY: `validate` proved `masks_off` is 8-byte aligned and that the
        // range is inside the mapping; the section is written from u64 values.
        Some(unsafe { u64_words(&self.mmap[at..at + len]) })
    }

    fn index_tie_break(&self) -> bool {
        true
    }
}

/// Reject anything that is not a structurally valid v2 index.
///
/// Returns the first problem found; every offset is checked with checked
/// arithmetic so a hostile or truncated file cannot steer us out of bounds.
fn validate(mmap: &[u8]) -> io::Result<()> {
    if mmap.len() < HEADER_LEN {
        return Err(invalid("index truncated"));
    }
    if &mmap[..8] != MAGIC {
        return Err(invalid("not a flashpoint index"));
    }
    if get_u16(mmap, OFF_VERSION) != VERSION {
        return Err(invalid("unsupported index version"));
    }

    let root_len = get_u32(mmap, OFF_ROOT_LEN) as usize;
    let count = get_u64(mmap, OFF_PATH_COUNT) as usize;
    let arena_len = get_u64(mmap, OFF_ARENA_LEN) as usize;
    let arena_off = get_u64(mmap, OFF_ARENA_OFF) as usize;
    let spans_off = get_u64(mmap, OFF_SPANS_OFF) as usize;
    let masks_off = get_u64(mmap, OFF_MASKS_OFF) as usize;

    let limit = mmap.len();
    let root_end = HEADER_LEN
        .checked_add(root_len)
        .ok_or_else(|| invalid("root length overflows"))?;
    let arena_end = arena_off
        .checked_add(arena_len)
        .ok_or_else(|| invalid("arena overflows"))?;
    let spans_end = spans_off
        .checked_add(
            count
                .checked_mul(8)
                .ok_or_else(|| invalid("span count overflows"))?,
        )
        .ok_or_else(|| invalid("spans overflow"))?;
    let masks_end = masks_off
        .checked_add(
            count
                .checked_mul(MASK_WORDS * 8)
                .ok_or_else(|| invalid("mask count overflows"))?,
        )
        .ok_or_else(|| invalid("masks overflow"))?;

    if root_end > limit
        || arena_off < root_end
        || arena_end > limit
        || spans_off < arena_end
        || spans_end > limit
        || masks_off < spans_end
        || masks_end > limit
    {
        if std::env::var_os("FPT_DEBUG_INDEX").is_some() {
            eprintln!(
                "root_end={root_end} arena={arena_off}..{arena_end} spans={spans_off}..{spans_end} masks={masks_off}..{masks_end} limit={limit} count={count} arena_len={arena_len} root_len={root_len}"
            );
        }
        return Err(invalid("index sections out of bounds"));
    }
    // The mask table is reinterpreted as `u64`; require 8-byte alignment.
    if !masks_off.is_multiple_of(8) {
        return Err(invalid("mask table misaligned"));
    }
    if count > 0 && spans_off < HEADER_LEN {
        return Err(invalid("span table overlaps header"));
    }
    Ok(())
}

/// Build (or rebuild) the index for `root`, written atomically to `dest`.
///
/// Serialised against other writers through `<cache>/index.lock`, and staged
/// through a uniquely named temp file, so a CLI refresh racing a daemon rebuild
/// can never publish a torn index.
pub fn build(root: &Path, dest: &Path) -> io::Result<BuildStats> {
    let started = Instant::now();
    let root = root.canonicalize()?;
    let _lock = FileLock::acquire(&lock_path_for(dest))?;
    let sorted = sort_paths(crate::walk::collect_files_relative(&root));

    let files = sorted.len();
    let arena_bytes = sorted.total_bytes();
    let root_bytes = root.as_os_str().as_bytes();
    let arena_off = align_up(HEADER_LEN + root_bytes.len(), 64);
    // Spans and masks are separate, densely packed sections: the matcher's hot
    // pass walks the mask array alone, and 16 bytes per candidate with no
    // interleaved dead weight beats one record per cache line.
    let spans_off = align_up(arena_off + arena_bytes, 8);
    let masks_off = align_up(spans_off + files * 8, 8);
    let total = masks_off + files * MASK_WORDS * 8;

    let mut header = [0u8; HEADER_LEN];
    header[..8].copy_from_slice(MAGIC);
    put_u16(&mut header, OFF_VERSION, VERSION);
    put_u16(&mut header, OFF_FLAGS, 0);
    put_u32(&mut header, OFF_ROOT_LEN, root_bytes.len() as u32);
    put_u64(&mut header, OFF_PATH_COUNT, files as u64);
    put_u64(&mut header, OFF_ARENA_LEN, arena_bytes as u64);
    put_u64(&mut header, OFF_ARENA_OFF, arena_off as u64);
    put_u64(&mut header, OFF_SPANS_OFF, spans_off as u64);
    put_u64(&mut header, OFF_MASKS_OFF, masks_off as u64);
    put_i64(&mut header, OFF_BUILT_AT, unix_now());
    put_i64(&mut header, OFF_ROOT_MTIME, mtime_secs(&root));

    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = unique_temp(dest);
    let written = (|| -> io::Result<()> {
        let mut file = File::create(&tmp)?;
        {
            // One write syscall for the header + root + padding prefix.
            let mut head = Vec::with_capacity(arena_off);
            head.extend_from_slice(&header);
            head.extend_from_slice(root_bytes);
            head.resize(arena_off, 0);
            file.write_all(&head)?;
        }
        file.write_all(sorted.arena())?;
        // spans + masks are contiguous: build one buffer and write once.
        let span_padding = spans_off - arena_off - arena_bytes;
        let mut spans = vec![0u8; span_padding + files * 8];
        for (index, slot) in spans[span_padding..].chunks_exact_mut(8).enumerate() {
            let (offset, len) = sorted.span(index);
            slot[..4].copy_from_slice(&offset.to_le_bytes());
            slot[4..].copy_from_slice(&len.to_le_bytes());
        }
        file.write_all(&spans)?;

        let mut masks = vec![0u8; total - masks_off];
        for (index, slot) in masks.chunks_exact_mut(MASK_WORDS * 8).enumerate() {
            let mask = crate::matcher::byte_mask(sorted.get(index));
            slot[..8].copy_from_slice(&mask.0.to_le_bytes());
            slot[8..].copy_from_slice(&mask.1.to_le_bytes());
        }
        file.write_all(&masks)?;
        file.sync_all()?;
        Ok(())
    })();
    if let Err(err) = written {
        let _ = fs::remove_file(&tmp);
        return Err(err);
    }
    debug_assert_eq!(total, std::fs::metadata(&tmp)?.len() as usize);
    fs::rename(&tmp, dest)?;
    Ok(BuildStats {
        files,
        arena_bytes,
        bytes: total,
        elapsed: started.elapsed(),
    })
}

/// Cache directory for `root`'s index, keyed by the canonical root path
/// (or `<root>/.ff` when `--index-local` / `FPT_INDEX_LOCAL` is set).
pub fn cache_dir_for(root: &Path) -> io::Result<PathBuf> {
    let canonical = root.canonicalize()?;
    if index_local() {
        return Ok(canonical.join(".ff"));
    }
    let hash = fnv1a64(canonical.as_os_str().as_bytes());
    Ok(cache_base()?.join("fpt").join(format!("{hash:016x}")))
}

/// Path of the index file for `root`.
pub fn index_path_for(root: &Path) -> io::Result<PathBuf> {
    Ok(cache_dir_for(root)?.join("index.bin"))
}

fn lock_path_for(dest: &Path) -> PathBuf {
    let parent = dest.parent().unwrap_or_else(|| Path::new("."));
    parent.join("index.lock")
}

/// A temp path unique to this process and call, so concurrent writers never
/// share a staging file.
fn unique_temp(dest: &Path) -> PathBuf {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let name = dest
        .file_name()
        .map_or("index".to_string(), |n| n.to_string_lossy().into_owned());
    dest.with_file_name(format!("{name}.{}.{stamp}.tmp", std::process::id()))
}

fn cache_base() -> io::Result<PathBuf> {
    if let Some(dir) = std::env::var_os("XDG_CACHE_HOME")
        && !dir.is_empty()
    {
        return Ok(PathBuf::from(dir));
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

fn align_up(value: usize, alignment: usize) -> usize {
    value.div_ceil(alignment) * alignment
}

fn mtime_secs(path: &Path) -> i64 {
    fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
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

/// Remove every index artefact belonging to `root`. Returns whether anything
/// was actually deleted.
pub fn remove_for(root: &Path) -> io::Result<bool> {
    let dir = cache_dir_for(root)?;
    let mut removed = false;
    for name in ["index.bin", "content.bin"] {
        let path = dir.join(name);
        if path.try_exists()? {
            fs::remove_file(&path)?;
            removed = true;
        }
    }
    Ok(removed)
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
        let mut from_index: Vec<Vec<u8>> =
            (0..index.len()).map(|i| index.get(i).to_vec()).collect();
        from_index.sort();

        let walked = crate::walk::collect_files_relative(&root);
        let mut from_walk: Vec<Vec<u8>> =
            (0..walked.len()).map(|i| walked.get(i).to_vec()).collect();
        from_walk.sort();

        assert_eq!(from_index, from_walk);
        assert_eq!(index.root(), root.canonicalize().unwrap().as_path());
    }

    #[test]
    fn arena_is_sorted_and_masks_describe_every_path() {
        let root = fixture_root();
        let cache = tempfile::tempdir().unwrap();
        let dest = cache.path().join("index.bin");
        build(&root, &dest).unwrap();
        let index = Index::open(&dest, &root).unwrap();

        let masks = index.masks().unwrap();
        assert_eq!(masks.len(), index.len() * MASK_WORDS);
        for i in 0..index.len() {
            assert!(
                i == 0 || index.get(i - 1) < index.get(i),
                "arena must be sorted"
            );
            assert_eq!(
                crate::matcher::byte_mask(index.get(i)),
                (masks[i * 2], masks[i * 2 + 1]),
                "mask {i} must match its path"
            );
        }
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

        // A span that runs past the arena must not panic; it reads as an empty
        // path, which is harmless in every consumer.
        let spans_off = get_u64(&bytes, OFF_SPANS_OFF) as usize;
        let mut bad_span = bytes.clone();
        bad_span[spans_off + 4..spans_off + 8].copy_from_slice(&u32::MAX.to_le_bytes());
        let span_path = scratch.path().join("bad-span.bin");
        std::fs::write(&span_path, &bad_span).unwrap();
        let index = Index::open(&span_path, &root).unwrap();
        assert!(index.get(0).is_empty());
        assert!(!index.get(1).is_empty(), "other spans still read normally");
    }

    /// Flipping any single header byte must either be rejected outright or
    /// yield an index whose every path still slices cleanly — never a panic and
    /// never a read outside the mapping.
    #[test]
    fn header_corruption_never_panics_or_escapes_the_mapping() {
        let root = fixture_root();
        let cache = tempfile::tempdir().unwrap();
        let good = cache.path().join("index.bin");
        build(&root, &good).unwrap();
        let bytes = std::fs::read(&good).unwrap();

        let mut accepted = 0usize;
        for at in 0..HEADER_LEN {
            for bit in 0..8 {
                let mut corrupt = bytes.clone();
                corrupt[at] ^= 1 << bit;
                let path = cache.path().join("fuzz.bin");
                std::fs::write(&path, &corrupt).unwrap();
                let Ok(index) = Index::open(&path, &root) else {
                    continue;
                };
                accepted += 1;
                assert_eq!(
                    index.masks().map(<[u64]>::len),
                    Some(index.len() * MASK_WORDS),
                    "mask table length disagrees with path count at byte {at}"
                );
                for i in 0..index.len() {
                    // Panics here would mean a span pointed outside the arena.
                    let _ = index.get(i);
                }
            }
        }
        // Sanity: the loop must actually have exercised the accept path, or it
        // is not testing anything.
        assert!(
            accepted > 0,
            "every corruption was rejected; the fixture is too coarse"
        );
    }

    #[test]
    fn cache_paths_are_stable() {
        let first = index_path_for(Path::new("/tmp")).unwrap();
        let second = index_path_for(Path::new("/tmp")).unwrap();
        assert_eq!(first, second);
        assert!(first.ends_with("index.bin"));
        assert!(first.to_string_lossy().contains("/fpt/"));
    }
}
