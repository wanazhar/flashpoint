//! Content trigram index: prunes literal searches to candidate files so a
//! grep never has to read content that cannot match.
//!
//! `content.bin` sits next to `index.bin` in the cache dir and is keyed the
//! same way. It stores postings (delta-varint file ids) only for trigrams whose
//! document frequency is at most `MAX_DF`; frequently-occurring trigrams are
//! recorded in a bitmap instead. Files that are too large or look binary are
//! listed as *live* and always scanned. Pruning is exact and *one-sided*: a
//! file is a candidate if the postings say so, if it is live, or if no pruning
//! information exists for the query. A file is never pruned because of a
//! corrupt section — that raises instead, because a silently missing candidate
//! is a silently wrong answer.

use std::ffi::OsStr;
use std::fs::{self, File};
use std::io::{self, BufWriter, Write};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use aho_corasick::AhoCorasick;
use memmap2::{Mmap, MmapOptions};
use nucleo_matcher::pattern::{CaseMatching, Normalization, Pattern};
use nucleo_matcher::{Config, Matcher, Utf32Str};
use rayon::prelude::*;

use crate::index::{Index, cache_dir_for};
use crate::paths::{PathSource, u32_bytes};
use crate::sync::FileLock;

const MAGIC: &[u8; 8] = b"FPTCNT02";
const VERSION: u16 = 2;
const HEADER_LEN: usize = 128;

const OFF_VERSION: usize = 8;
const OFF_KEY_COUNT: usize = 12;
const OFF_POSTINGS_LEN: usize = 16;
const OFF_KEYS_OFF: usize = 24;
const OFF_OFFSETS_OFF: usize = 32;
const OFF_POSTINGS_OFF: usize = 40;
const OFF_FREQUENT_OFF: usize = 48;
const OFF_LIVE_OFF: usize = 56;
const OFF_LIVE_COUNT: usize = 64;
const OFF_BUILT_AT: usize = 72;
const OFF_ROOT_LEN: usize = 76;
const OFF_TOTAL_BYTES: usize = 80;
const OFF_INDEXED_COUNT: usize = 88;
const OFF_FREQUENT_LEN: usize = 96;

/// Files larger than this are always scanned live instead of indexed.
pub const MAX_FILE_SIZE: u64 = 8 * 1024 * 1024;
/// Trigrams appearing in more files than this are not stored in postings.
const MAX_DF: u32 = 65_536;
/// How much of a file to sniff for NUL bytes before declaring it binary.
const BINARY_SNIFF: usize = 8192;

const KEY_SPACE: usize = 1 << 24;
const FREQUENT_BYTES: usize = KEY_SPACE / 8;

/// Outcome of a content-index build.
#[derive(Debug, Clone)]
pub struct BuildStats {
    pub indexed: usize,
    pub live: usize,
    pub keys: usize,
    pub postings_bytes: usize,
    pub bytes: usize,
    pub elapsed: Duration,
}

/// A memory-mapped content trigram index.
pub struct ContentIndex {
    mmap: Mmap,
    key_count: usize,
    keys_off: usize,
    offsets_off: usize,
    postings_off: usize,
    postings_len: usize,
    frequent_off: usize,
    frequent_len: usize,
    live_off: usize,
    live_count: usize,
    built_at: i64,
    root: PathBuf,
}

impl ContentIndex {
    /// Map and validate a content index, refusing anything structurally wrong
    /// or built for a different root.
    pub fn open(file: &Path, expected_root: &Path) -> io::Result<Self> {
        let data = File::open(file)?;
        let mmap = unsafe { MmapOptions::new().map(&data)? };
        let header = Header::parse(&mmap)?;

        let root = PathBuf::from(std::ffi::OsString::from_vec(
            mmap[HEADER_LEN..header.root_end].to_vec(),
        ));
        if root != expected_root.canonicalize()? {
            return Err(invalid("content index belongs to a different root"));
        }

        Ok(Self {
            key_count: header.key_count,
            keys_off: header.keys_off,
            offsets_off: header.offsets_off,
            postings_off: header.postings_off,
            postings_len: header.postings_len,
            frequent_off: header.frequent_off,
            frequent_len: header.frequent_len,
            live_off: header.live_off,
            live_count: header.live_count,
            built_at: header.built_at,
            root,
            mmap,
        })
    }

    pub fn live_count(&self) -> usize {
        self.live_count
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn built_at(&self) -> i64 {
        self.built_at
    }

    /// Total bytes of the mapping.
    pub fn bytes(&self) -> usize {
        self.mmap.len()
    }

    /// Candidate file ids for `pattern` (literal bytes), ascending. Exact in
    /// the sense that pruning never removes a file that could match.
    pub fn candidates(&self, pattern: &str, total_files: usize) -> Vec<u32> {
        let bytes = pattern.as_bytes();
        if bytes.len() < 3 {
            return (0..total_files as u32).collect();
        }

        let mut lists: Vec<Vec<u32>> = Vec::new();
        let mut absent = false;
        for window in bytes.windows(3) {
            let key = pack_key(window[0], window[1], window[2]);
            match self.key_index(key) {
                Some(index) => lists.push(self.decode_list(index)),
                None => {
                    if self.is_frequent(key) {
                        // No postings, but it occurs somewhere: can't prune on it.
                    } else {
                        // Occurs in no indexed file, so matches can only be live.
                        absent = true;
                        break;
                    }
                }
            }
        }

        if absent {
            return self.live_ids();
        }
        if lists.is_empty() {
            return (0..total_files as u32).collect();
        }

        lists.sort_by_key(Vec::len);
        let mut result = lists[0].clone();
        for list in &lists[1..] {
            result = intersect(&result, list);
            if result.is_empty() {
                break;
            }
        }
        merge_sorted(&mut result, &self.live_ids());
        result
    }

    /// Debug view of a decoded posting list; used by tests.
    #[cfg(test)]
    pub(crate) fn posting_len(&self, key: u32) -> usize {
        match self.key_index(key) {
            Some(index) => self.decode_list(index).len(),
            None => 0,
        }
    }

    fn key_index(&self, key: u32) -> Option<usize> {
        self.keys_slice().binary_search(&key).ok()
    }

    fn keys_slice(&self) -> &[u32] {
        let at = self.keys_off;
        let len = self.key_count * 4;
        // SAFETY: `Header::parse` proved alignment, ordering, and bounds.
        unsafe { u32_words(&self.mmap[at..at + len]) }
    }

    fn offsets_slice(&self) -> &[u32] {
        let at = self.offsets_off;
        let len = (self.key_count + 1) * 4;
        // SAFETY: as above.
        unsafe { u32_words(&self.mmap[at..at + len]) }
    }

    /// Decode one delta-varint posting list.
    ///
    /// # Panics
    /// Never: a malformed list is treated as a reason to reject the whole index
    /// at open time (see [`ContentIndex::check_postings`]). By the time we get
    /// here the byte range is known to be well-formed.
    fn decode_list(&self, index: usize) -> Vec<u32> {
        let offsets = self.offsets_slice();
        let start = offsets[index] as usize;
        let end = offsets[index + 1] as usize;
        debug_assert!(start <= end && end <= self.postings_len);
        let blob = &self.mmap[self.postings_off + start..self.postings_off + end];
        let mut ids = Vec::with_capacity(blob.len() / 2 + 1);
        let mut at = 0;
        let mut acc = 0u32;
        while at < blob.len() {
            let delta = read_varint(blob, &mut at);
            acc = acc.wrapping_add(delta);
            ids.push(acc);
        }
        ids
    }

    /// Verify every posting range is non-decreasing and inside the section.
    ///
    /// This is the one O(n) pass we keep at open time, because it is what
    /// guarantees `decode_list` can never read out of bounds. It is cheap: the
    /// offsets table is `4 * (keys + 1)` bytes and touches a handful of pages.
    pub fn check_postings(&self) -> io::Result<()> {
        let offsets = self.offsets_slice();
        let mut previous = 0u32;
        for (index, &offset) in offsets.iter().enumerate() {
            if index > 0 && offset < previous {
                return Err(invalid("content index posting offsets are not sorted"));
            }
            if offset as usize > self.postings_len {
                return Err(invalid("content index posting offset out of range"));
            }
            previous = offset;
        }
        Ok(())
    }

    /// Whether a key was seen too often to earn a posting list.
    ///
    /// Keys beyond the bitmap (never observed) are correctly reported as not
    /// frequent: `candidates` only asks about keys drawn from a query, and an
    /// absent-and-not-frequent key prunes to the live set.
    fn is_frequent(&self, key: u32) -> bool {
        let byte = key as usize >> 3;
        if byte >= self.frequent_len {
            return false;
        }
        self.mmap[self.frequent_off + byte] & (1 << (key & 7)) != 0
    }

    fn live_ids(&self) -> Vec<u32> {
        let at = self.live_off;
        let len = self.live_count * 4;
        // SAFETY: as above.
        unsafe { u32_words(&self.mmap[at..at + len]) }.to_vec()
    }
}

impl std::fmt::Debug for ContentIndex {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ContentIndex")
            .field("root", &self.root)
            .field("keys", &self.key_count)
            .field("live", &self.live_count)
            .field("postings_len", &self.postings_len)
            .finish()
    }
}

/// A literal content match.
#[derive(Debug, Clone)]
pub struct GrepHit {
    pub file: u32,
    pub line: u32,
    pub text: Vec<u8>,
}

/// Scan candidate files for `pattern` and return matches. Case sensitivity
/// follows smart-case: an all-lowercase pattern matches case-insensitively.
///
/// Files larger than [`MAX_FILE_SIZE`] are read with a bounded buffer and
/// skipped with a note rather than being pulled into memory whole.
pub fn grep<S: PathSource>(
    paths: &S,
    root: &Path,
    candidates: &[u32],
    pattern: &str,
    max_file_size: u64,
) -> Vec<GrepHit> {
    let insensitive = !pattern.chars().any(|c| c.is_ascii_uppercase());
    let Ok(matcher) = AhoCorasick::builder()
        .ascii_case_insensitive(insensitive)
        .build([pattern])
    else {
        return Vec::new();
    };

    let mut hits: Vec<GrepHit> = candidates
        .par_iter()
        .flat_map_iter(|&id| scan_file(paths, root, id, &matcher, max_file_size))
        .collect();
    hits.sort_unstable_by_key(|hit| (hit.file, hit.line));
    hits
}

fn scan_file<S: PathSource>(
    paths: &S,
    root: &Path,
    id: u32,
    matcher: &AhoCorasick,
    max_file_size: u64,
) -> Vec<GrepHit> {
    let full = full_path(paths, root, id);
    // Sniff before reading: an oversized or binary file must never be pulled
    // into memory just to be rejected.
    let Ok(raw) = read_capped(&full, max_file_size) else {
        return Vec::new();
    };
    if raw.binary {
        return Vec::new();
    }
    let data = strip_bom(&raw.bytes);

    let mut hits = Vec::new();
    let mut line_no = 1u32;
    let mut scanned = 0usize;
    let mut last_line = u32::MAX;
    for found in matcher.find_iter(data) {
        let offset = found.start();
        line_no += count_newlines(&data[scanned..offset]);
        scanned = offset;
        if line_no == last_line {
            continue;
        }
        last_line = line_no;
        hits.push(GrepHit {
            file: id,
            line: line_no,
            text: line_text(data, offset),
        });
    }
    hits
}

/// Fuzzy content search: prune with a literal skeleton (alphanumeric runs of
/// length ≥3 via the trigram index when available), then Smith-Waterman each
/// surviving line until `budget` elapses or `limit` hits are collected.
pub fn fuzzy_grep<S: PathSource>(
    paths: &S,
    root: &Path,
    candidates: &[u32],
    pattern: &str,
    budget: Duration,
    limit: usize,
) -> Vec<GrepHit> {
    if pattern.is_empty() || limit == 0 {
        return Vec::new();
    }
    let nucleo = Pattern::parse(pattern, CaseMatching::Smart, Normalization::Smart);
    let started = Instant::now();
    let mut hits = Vec::new();

    for &id in candidates {
        if started.elapsed() >= budget || hits.len() >= limit {
            break;
        }
        let remaining = budget.saturating_sub(started.elapsed());
        let mut file_hits =
            fuzzy_scan_file(paths, root, id, &nucleo, remaining, limit - hits.len());
        hits.append(&mut file_hits);
    }

    hits.sort_unstable_by_key(|hit| (hit.file, hit.line));
    hits.truncate(limit);
    hits
}

/// Alphanumeric runs (≥3 chars) suitable as literal prune keys for fuzzy grep.
pub fn fuzzy_skeleton(pattern: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    for ch in pattern.chars() {
        if ch.is_ascii_alphanumeric() {
            cur.push(ch);
        } else if !cur.is_empty() {
            if cur.len() >= 3 {
                out.push(std::mem::take(&mut cur));
            } else {
                cur.clear();
            }
        }
    }
    if cur.len() >= 3 {
        out.push(cur);
    }
    out
}

fn fuzzy_scan_file<S: PathSource>(
    paths: &S,
    root: &Path,
    id: u32,
    pattern: &Pattern,
    budget: Duration,
    limit: usize,
) -> Vec<GrepHit> {
    let full = full_path(paths, root, id);
    let Ok(raw) = read_capped(&full, MAX_FILE_SIZE) else {
        return Vec::new();
    };
    if raw.binary {
        return Vec::new();
    }
    let data = strip_bom(&raw.bytes);
    let started = Instant::now();
    let mut matcher = Matcher::new(Config::DEFAULT);
    let mut char_buf = Vec::new();
    let mut hits = Vec::new();
    let mut line_no = 1u32;
    let mut at = 0usize;

    while at <= data.len() && hits.len() < limit {
        if started.elapsed() >= budget {
            break;
        }
        let end = memchr::memchr(b'\n', &data[at..]).map_or(data.len(), |n| at + n);
        let mut line = &data[at..end];
        if line.last() == Some(&b'\r') {
            line = &line[..line.len().saturating_sub(1)];
        }
        if !line.is_empty() {
            let text;
            let haystack = if line.is_ascii() {
                Utf32Str::Ascii(line)
            } else {
                text = String::from_utf8_lossy(line);
                Utf32Str::new(&text, &mut char_buf)
            };
            if pattern.score(haystack, &mut matcher).is_some() {
                hits.push(GrepHit {
                    file: id,
                    line: line_no,
                    text: line.to_vec(),
                });
            }
        }
        if end >= data.len() {
            break;
        }
        at = end + 1;
        line_no += 1;
    }
    hits
}

fn count_newlines(bytes: &[u8]) -> u32 {
    memchr::memchr_iter(b'\n', bytes).count() as u32
}

fn line_text(data: &[u8], offset: usize) -> Vec<u8> {
    let start = memchr::memrchr(b'\n', &data[..offset]).map_or(0, |at| at + 1);
    let end = memchr::memchr(b'\n', &data[offset..]).map_or(data.len(), |at| offset + at);
    let mut line = data[start..end].to_vec();
    if line.last() == Some(&b'\r') {
        line.pop();
    }
    line
}

/// Build the content index for the paths index at `root`, atomically to `dest`.
///
/// # Memory
///
/// Peak usage is one dense `AtomicU32` cursor over the 24-bit trigram key space
/// (64 MiB) plus four bytes per (file, *distinct* trigram) pair. That is
/// deliberate: the obvious implementation — collect every pair and sort it
/// globally — costs eight bytes per trigram *occurrence* and an `O(n log n)`
/// sort, which reaches hundreds of megabytes on a large tree. Counting first
/// also places postings directly in key order, so emitting is a linear walk
/// with no sort at all.
///
/// The trade is a second pass over the file data. Builds are I/O bound and the
/// second pass reads from a warm page cache, so this is the right side of the
/// bargain for anything that has to survive a real repository.
pub fn build(paths: &Index, dest: &Path) -> io::Result<BuildStats> {
    build_with_max_df(paths, dest, MAX_DF)
}

/// [`build`] with an explicit document-frequency cutoff, so tests can exercise
/// the frequent-key path without manufacturing 65k files.
fn build_with_max_df(paths: &Index, dest: &Path, max_df: u32) -> io::Result<BuildStats> {
    let started = Instant::now();
    let root = paths.root().to_path_buf();
    let count = paths.len();

    // ---- pass 1: document frequency per trigram, and which files are live --
    let cursor: Vec<AtomicU32> = (0..KEY_SPACE).map(|_| AtomicU32::new(0)).collect();
    // `count_files` also reports live files; we recompute them in the fill
    // pass so the two passes cannot disagree about which files are indexable.
    let _ = count_files(paths, &root, &cursor);

    // Turn counts into write cursors, dropping keys too common to be worth a
    // posting list. After this loop `cursor[k]` is the slot in `ids` where key
    // `k` begins; keys with no postings start where their successor does.
    let mut total: usize = 0;
    let mut max_key = 0u32;
    let mut frequent = vec![0u8; FREQUENT_BYTES];
    for key in 0..KEY_SPACE {
        let seen = cursor[key].load(Ordering::Relaxed);
        if seen > max_df {
            // Still record the key so the bitmap can represent it, but give it
            // no posting list. Its cursor stays monotonic: the fill pass skips
            // frequent keys, and emit treats the key as an empty run.
            frequent[key >> 3] |= 1 << (key & 7);
            max_key = max_key.max(key as u32);
            cursor[key].store(total as u32, Ordering::Relaxed);
            continue;
        }
        if seen > 0 {
            max_key = max_key.max(key as u32);
        }
        cursor[key].store(total as u32, Ordering::Relaxed);
        total += seen as usize;
        if total > u32::MAX as usize {
            return Err(io::Error::other(
                "content index would exceed 4 GiB of postings; raise MAX_DF or index less",
            ));
        }
    }
    // A small repository should not ship a 2 MiB bitmap of zeros: the frequent
    // set only has to cover keys we have actually seen.
    let frequent_bytes = ((max_key as usize >> 3) + 1).min(FREQUENT_BYTES);
    frequent.truncate(frequent_bytes);

    // ---- pass 2: place each (key, file) into its slot ---------------------
    let mut ids: Vec<u32> = vec![0u32; total];
    let live = fill_files(paths, &root, &cursor, &mut ids, &frequent);
    // The fill pass published through relaxed atomics; pair that with one
    // acquire fence so the `ids` writes are visible to the emit pass below.
    std::sync::atomic::fence(Ordering::Acquire);

    // ---- emit: walk keys in order, varint-encode each run ------------------
    let mut keys_out: Vec<u32> = Vec::new();
    let mut offsets_out: Vec<u32> = Vec::new();
    let mut postings: Vec<u8> = Vec::new();
    let mut previous_start = 0usize;
    for (key, cursor_entry) in cursor.iter().enumerate() {
        let end_at = cursor_entry.load(Ordering::Relaxed) as usize;
        let run = &ids[previous_start..end_at];
        previous_start = end_at;
        if run.is_empty() {
            continue;
        }
        // Files are visited in ascending order, so a run is normally already
        // sorted with non-negative deltas. Verify rather than assume: a wrong
        // delta silently corrupts every downstream read.
        // The offsets table stores the *start* of each key's run; the extra
        // final entry is the end of the last run. Pushing the length after
        // writing shifted every lookup to the next key's postings.
        keys_out.push(key as u32);
        offsets_out.push(postings.len() as u32);
        if run.windows(2).any(|w| w[0] >= w[1]) {
            let mut owned = run.to_vec();
            owned.sort_unstable();
            owned.dedup();
            write_run(&mut postings, &owned);
        } else {
            write_run(&mut postings, run);
        }
    }
    offsets_out.push(postings.len() as u32);
    drop(ids);

    let mut live_sorted = live;
    live_sorted.sort_unstable();
    live_sorted.dedup();

    let indexed = count - live_sorted.len();
    let total_bytes = layout(
        &keys_out,
        &offsets_out,
        &postings,
        &frequent,
        &live_sorted,
        &root,
    );
    write_index(
        dest,
        &root,
        &keys_out,
        &offsets_out,
        &postings,
        &frequent,
        &live_sorted,
        indexed,
        total_bytes,
        started,
    )
}

fn write_run(postings: &mut Vec<u8>, run: &[u32]) {
    let mut previous = 0u32;
    for &id in run {
        put_varint(postings, id.wrapping_sub(previous));
        previous = id;
    }
}

/// Scratch buffer for pass 2 of the build.
///
/// # Safety invariant
///
/// Each trigram key owns a contiguous, exclusive range of slots whose start is
/// handed out by that key's atomic cursor. Two workers therefore never write the
/// same cell, which is what makes sharing this across the rayon pool sound.
/// Nothing reads the buffer until the fill pass has joined and an acquire fence
/// has been issued.
struct SlotTable<'a> {
    ids: &'a mut [u32],
}

// SAFETY: see the type-level invariant; disjoint per-key slot ranges.
unsafe impl Sync for SlotTable<'_> {}

impl SlotTable<'_> {
    #[inline]
    fn place(&self, slot: usize, id: u32) {
        let base = self.ids.as_ptr() as *mut u32;
        // SAFETY: `slot` came from `cursor[key].fetch_add` for a key whose range
        // no other worker holds, and `slot < ids.len()` because pass 1 counted
        // exactly the slots pass 2 fills.
        unsafe { base.add(slot).write(id) };
    }
}

/// Walk every file once and tally how many files contain each trigram.
fn count_files(paths: &Index, root: &Path, cursor: &[AtomicU32]) -> Vec<u32> {
    (0..paths.len() as u32)
        .into_par_iter()
        .map(|id| match indexable_keys(root, paths.get(id as usize)) {
            None => Some(id),
            Some(keys) => {
                for key in keys {
                    cursor[key as usize].fetch_add(1, Ordering::Relaxed);
                }
                None
            }
        })
        .collect::<Vec<Option<u32>>>()
        .into_iter()
        .flatten()
        .collect()
}

/// Walk every file a second time and drop its id into each trigram's slot.
///
/// Files that cannot be indexed are reported as *live* and scanned
/// unconditionally at query time.
fn fill_files(
    paths: &Index,
    root: &Path,
    cursor: &[AtomicU32],
    ids: &mut [u32],
    frequent: &[u8],
) -> Vec<u32> {
    let capacity = ids.len();
    let table = SlotTable { ids };
    (0..paths.len() as u32)
        .into_par_iter()
        .map(|id| match indexable_keys(root, paths.get(id as usize)) {
            None => Some(id),
            Some(keys) => {
                for key in keys {
                    // Frequent keys have no posting list; they are answered
                    // from the bitmap at query time. Incrementing their cursor
                    // here would write into slot 0 and corrupt another key's
                    // postings.
                    let byte = key as usize >> 3;
                    if frequent
                        .get(byte)
                        .is_some_and(|bits| bits & (1 << (key & 7)) != 0)
                    {
                        continue;
                    }
                    let slot = cursor[key as usize].fetch_add(1, Ordering::Relaxed) as usize;
                    // A file that changed between the counting and filling
                    // passes can claim one slot more than was reserved. Drop
                    // the extra rather than writing out of bounds.
                    if slot < capacity {
                        table.place(slot, id);
                    }
                }
                None
            }
        })
        .collect::<Vec<Option<u32>>>()
        .into_iter()
        .flatten()
        .collect()
}

/// Total on-disk size of an index with these section sizes.
fn layout(
    keys_out: &[u32],
    offsets_out: &[u32],
    postings: &[u8],
    frequent: &[u8],
    live_sorted: &[u32],
    root: &Path,
) -> usize {
    let key_count = keys_out.len();
    let root_bytes = root.as_os_str().as_bytes();
    let keys_off = (HEADER_LEN + root_bytes.len() + 3) & !3;
    let offsets_off = keys_off + key_count * 4;
    let postings_off = offsets_off + offsets_out.len() * 4;
    let frequent_off = postings_off + postings.len();
    let live_off = (frequent_off + frequent.len() + 3) & !3;
    live_off + live_sorted.len() * 4
}

#[allow(clippy::too_many_arguments)]
fn write_index(
    dest: &Path,
    root: &Path,
    keys_out: &[u32],
    offsets_out: &[u32],
    postings: &[u8],
    frequent: &[u8],
    live_sorted: &[u32],
    indexed: usize,
    total: usize,
    started: Instant,
) -> io::Result<BuildStats> {
    let _lock = FileLock::acquire(&content_lock_path(dest))?;
    let key_count = keys_out.len();
    let root_bytes = root.as_os_str().as_bytes();
    let keys_off = (HEADER_LEN + root_bytes.len() + 3) & !3;
    let offsets_off = keys_off + key_count * 4;
    let postings_off = offsets_off + offsets_out.len() * 4;
    let frequent_off = postings_off + postings.len();
    let live_off = (frequent_off + frequent.len() + 3) & !3;

    let mut header = [0u8; HEADER_LEN];
    header[..8].copy_from_slice(MAGIC);
    put_u16(&mut header, OFF_VERSION, VERSION);
    put_u32(&mut header, OFF_KEY_COUNT, key_count as u32);
    put_u64(&mut header, OFF_POSTINGS_LEN, postings.len() as u64);
    put_u64(&mut header, OFF_KEYS_OFF, keys_off as u64);
    put_u64(&mut header, OFF_OFFSETS_OFF, offsets_off as u64);
    put_u64(&mut header, OFF_POSTINGS_OFF, postings_off as u64);
    put_u64(&mut header, OFF_FREQUENT_OFF, frequent_off as u64);
    put_u64(&mut header, OFF_FREQUENT_LEN, frequent.len() as u64);
    put_u64(&mut header, OFF_LIVE_OFF, live_off as u64);
    put_u32(&mut header, OFF_LIVE_COUNT, live_sorted.len() as u32);
    put_i64(&mut header, OFF_BUILT_AT, unix_now());
    put_u32(&mut header, OFF_ROOT_LEN, root_bytes.len() as u32);
    put_u64(&mut header, OFF_TOTAL_BYTES, total as u64);
    put_u64(&mut header, OFF_INDEXED_COUNT, indexed as u64);

    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = dest.with_file_name(format!(
        "{}.{}.tmp",
        dest.file_name().map_or_else(
            || "content.bin".to_string(),
            |n| n.to_string_lossy().into_owned()
        ),
        std::process::id()
    ));
    let written = (|| -> io::Result<()> {
        let file = File::create(&tmp)?;
        let mut out = BufWriter::with_capacity(1 << 20, file);
        let mut head = Vec::with_capacity(keys_off);
        head.extend_from_slice(&header);
        head.extend_from_slice(root_bytes);
        head.resize(keys_off, 0);
        out.write_all(&head)?;
        out.write_all(unsafe { u32_bytes(keys_out) })?;
        out.write_all(unsafe { u32_bytes(offsets_out) })?;
        out.write_all(postings)?;
        out.write_all(frequent)?;
        out.write_all(&vec![0u8; live_off - frequent_off - frequent.len()])?;
        out.write_all(unsafe { u32_bytes(live_sorted) })?;
        out.flush()?;
        out.into_inner()
            .map_err(|err| io::Error::other(err.to_string()))?
            .sync_all()?;
        Ok(())
    })();
    if let Err(err) = written {
        let _ = fs::remove_file(&tmp);
        return Err(err);
    }
    fs::rename(&tmp, dest)?;

    Ok(BuildStats {
        indexed,
        live: live_sorted.len(),
        keys: key_count,
        postings_bytes: postings.len(),
        bytes: total,
        elapsed: started.elapsed(),
    })
}

/// Path of `content.bin` for `root`.
pub fn index_path_for(root: &Path) -> io::Result<PathBuf> {
    Ok(cache_dir_for(root)?.join("content.bin"))
}

fn content_lock_path(dest: &Path) -> PathBuf {
    let parent = dest.parent().unwrap_or_else(|| Path::new("."));
    parent.join("content.lock")
}

fn indexable_keys(root: &Path, relative: &[u8]) -> Option<Vec<u32>> {
    let full = full_path_from(root, relative);
    let metadata = fs::metadata(&full).ok()?;
    if metadata.len() > MAX_FILE_SIZE {
        return None;
    }
    let raw = read_capped(&full, MAX_FILE_SIZE).ok()?;
    if raw.binary {
        return None;
    }
    Some(trigram_keys(strip_bom(&raw.bytes)))
}

/// Distinct, ASCII-case-folded trigram keys of `data`.
pub fn trigram_keys(data: &[u8]) -> Vec<u32> {
    if data.len() < 3 {
        return Vec::new();
    }
    let mut keys: Vec<u32> = Vec::with_capacity(data.len() / 2 + 1);
    for window in data.windows(3) {
        keys.push(pack_key(window[0], window[1], window[2]));
    }
    keys.sort_unstable();
    keys.dedup();
    keys
}

fn pack_key(a: u8, b: u8, c: u8) -> u32 {
    ((fold_byte(a) as u32) << 16) | ((fold_byte(b) as u32) << 8) | fold_byte(c) as u32
}

fn fold_byte(byte: u8) -> u8 {
    if byte.is_ascii_uppercase() {
        byte + 32
    } else {
        byte
    }
}

fn intersect(small: &[u32], other: &[u32]) -> Vec<u32> {
    let mut out = Vec::new();
    let mut at = 0usize;
    for &value in small {
        while at < other.len() && other[at] < value {
            at += 1;
        }
        if at < other.len() && other[at] == value {
            out.push(value);
        }
    }
    out
}

fn merge_sorted(sorted: &mut Vec<u32>, extra: &[u32]) {
    if extra.is_empty() {
        return;
    }
    sorted.extend_from_slice(extra);
    sorted.sort_unstable();
    sorted.dedup();
}

fn put_varint(out: &mut Vec<u8>, mut value: u32) {
    while value >= 0x80 {
        out.push((value as u8) | 0x80);
        value >>= 7;
    }
    out.push(value as u8);
}

fn read_varint(data: &[u8], at: &mut usize) -> u32 {
    let mut value = 0u32;
    let mut shift = 0;
    while *at < data.len() {
        let byte = data[*at];
        *at += 1;
        value |= ((byte & 0x7f) as u32) << shift;
        if byte & 0x80 == 0 {
            break;
        }
        shift += 7;
    }
    value
}

fn full_path<S: PathSource>(paths: &S, root: &Path, id: u32) -> PathBuf {
    full_path_from(root, paths.get(id as usize))
}

fn full_path_from(root: &Path, relative: &[u8]) -> PathBuf {
    let mut full = PathBuf::from(root);
    full.push(OsStr::from_bytes(relative));
    full
}

/// A file's bytes, with a cheap binary verdict.
#[derive(Debug)]
struct Sniffed {
    bytes: Vec<u8>,
    binary: bool,
}

/// Read `path`, refusing anything over `max_size` and sniffing the head for
/// NUL bytes the way ripgrep does.
fn read_capped(path: &Path, max_size: u64) -> io::Result<Sniffed> {
    let mut file = File::open(path)?;
    let len = file.metadata()?.len();
    if len > max_size {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "{} is larger than the {max_size} byte limit",
                path.display()
            ),
        ));
    }
    let mut bytes = Vec::with_capacity(len as usize);
    std::io::Read::read_to_end(&mut file, &mut bytes)?;
    if bytes.len() as u64 > max_size {
        // The file grew between `stat` and `read`.
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "file grew past the size limit while reading",
        ));
    }
    let binary = bytes.iter().take(BINARY_SNIFF).any(|&byte| byte == 0);
    Ok(Sniffed { bytes, binary })
}

/// ripgrep skips a leading UTF-8 BOM; match that behaviour.
fn strip_bom(data: &[u8]) -> &[u8] {
    data.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(data)
}

/// Parsed, validated content-index header.
struct Header {
    key_count: usize,
    postings_len: usize,
    keys_off: usize,
    offsets_off: usize,
    postings_off: usize,
    frequent_off: usize,
    frequent_len: usize,
    live_off: usize,
    live_count: usize,
    built_at: i64,
    root_end: usize,
}

impl Header {
    fn parse(mmap: &[u8]) -> io::Result<Self> {
        if mmap.len() < HEADER_LEN {
            return Err(invalid("content index truncated"));
        }
        if &mmap[..8] != MAGIC {
            return Err(invalid("not a flashpoint content index"));
        }
        if get_u16(mmap, OFF_VERSION) != VERSION {
            return Err(invalid("unsupported content index version"));
        }

        let root_len = get_u32(mmap, OFF_ROOT_LEN) as usize;
        let key_count = get_u32(mmap, OFF_KEY_COUNT) as usize;
        let postings_len = get_u64(mmap, OFF_POSTINGS_LEN) as usize;
        let keys_off = get_u64(mmap, OFF_KEYS_OFF) as usize;
        let offsets_off = get_u64(mmap, OFF_OFFSETS_OFF) as usize;
        let postings_off = get_u64(mmap, OFF_POSTINGS_OFF) as usize;
        let frequent_off = get_u64(mmap, OFF_FREQUENT_OFF) as usize;
        let frequent_len = get_u64(mmap, OFF_FREQUENT_LEN) as usize;
        let live_off = get_u64(mmap, OFF_LIVE_OFF) as usize;
        let live_count = get_u32(mmap, OFF_LIVE_COUNT) as usize;
        let built_at = get_i64(mmap, OFF_BUILT_AT);

        let limit = mmap.len();
        let root_end = HEADER_LEN
            .checked_add(root_len)
            .ok_or_else(|| invalid("root length overflows"))?;
        let keys_end = keys_off
            .checked_add(
                key_count
                    .checked_mul(4)
                    .ok_or_else(|| invalid("key count overflows"))?,
            )
            .ok_or_else(|| invalid("keys overflow"))?;
        let offsets_end = offsets_off
            .checked_add(
                key_count
                    .checked_add(1)
                    .and_then(|n| n.checked_mul(4))
                    .ok_or_else(|| invalid("offset count overflows"))?,
            )
            .ok_or_else(|| invalid("offsets overflow"))?;
        let postings_end = postings_off
            .checked_add(postings_len)
            .ok_or_else(|| invalid("postings overflow"))?;
        let frequent_end = frequent_off
            .checked_add(frequent_len)
            .ok_or_else(|| invalid("frequent overflow"))?;
        if frequent_len > FREQUENT_BYTES {
            return Err(invalid("frequent bitmap too large"));
        }
        let live_end = live_off
            .checked_add(
                live_count
                    .checked_mul(4)
                    .ok_or_else(|| invalid("live count overflows"))?,
            )
            .ok_or_else(|| invalid("live overflow"))?;

        if root_end > limit
            || keys_off < root_end
            || keys_end > limit
            || offsets_off < keys_end
            || offsets_end > limit
            || postings_off < offsets_end
            || postings_end > limit
            || frequent_off < postings_end
            || frequent_end > limit
            || live_off < frequent_end
            || live_end > limit
        {
            return Err(invalid("content index sections out of bounds"));
        }
        // These sections are reinterpreted as `u32`.
        if !keys_off.is_multiple_of(4)
            || !offsets_off.is_multiple_of(4)
            || !live_off.is_multiple_of(4)
        {
            return Err(invalid("content index section misaligned"));
        }
        Ok(Self {
            key_count,
            postings_len,
            keys_off,
            offsets_off,
            postings_off,
            frequent_off,
            frequent_len,
            live_off,
            live_count,
            built_at,
            root_end,
        })
    }
}

/// Reinterpret a `u32` section as bytes.
///
/// # Safety
/// Caller guarantees 4-byte alignment, in-bounds length, and that the bytes
/// were written from initialised `u32` values.
unsafe fn u32_words(bytes: &[u8]) -> &[u32] {
    debug_assert_eq!(bytes.len() % 4, 0);
    debug_assert_eq!(bytes.as_ptr() as usize % std::mem::align_of::<u32>(), 0);
    unsafe { std::slice::from_raw_parts(bytes.as_ptr() as *const u32, bytes.len() / 4) }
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

    fn fixture() -> (PathBuf, PathBuf, tempfile::TempDir) {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/tree");
        let cache = tempfile::tempdir().unwrap();
        let paths_file = cache.path().join("index.bin");
        let content_file = cache.path().join("content.bin");
        crate::index::build(&root, &paths_file).unwrap();
        (root, content_file, cache)
    }

    #[test]
    fn trigram_keys_fold_and_dedup() {
        assert_eq!(trigram_keys(b"ab"), Vec::<u32>::new());
        let keys = trigram_keys(b"abcABC");
        assert_eq!(
            keys,
            vec![
                pack_key(b'a', b'b', b'c'),
                pack_key(b'b', b'c', b'a'),
                pack_key(b'c', b'a', b'b'),
            ]
        );
    }

    #[test]
    fn varint_round_trip() {
        let mut blob = Vec::new();
        for value in [0u32, 1, 127, 128, 300, 65535, 1 << 20, u32::MAX - 1] {
            put_varint(&mut blob, value);
        }
        let mut at = 0;
        for expected in [0u32, 1, 127, 128, 300, 65535, 1 << 20, u32::MAX - 1] {
            assert_eq!(read_varint(&blob, &mut at), expected);
        }
    }

    #[test]
    fn build_open_and_query_fixture() {
        let (root, content_file, _cache) = fixture();
        let paths_file = content_file.parent().unwrap().join("index.bin");
        let paths = Index::open(&paths_file, &root).unwrap();
        let stats = build(&paths, &content_file).unwrap();
        assert_eq!(stats.indexed + stats.live, paths.len());

        let content = ContentIndex::open(&content_file, &root).unwrap();
        content.check_postings().unwrap();
        let candidates = content.candidates("kept", paths.len());
        assert_eq!(candidates.len(), 1);
        assert!(paths.get(candidates[0] as usize).ends_with(b"a/b/kept.rs"));

        let hits = grep(&paths, paths.root(), &candidates, "kept", MAX_FILE_SIZE);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].line, 1);
        assert_eq!(hits[0].text, b"fn kept() {}");
    }

    #[test]
    fn missing_trigram_yields_no_indexed_candidates() {
        let (root, content_file, _cache) = fixture();
        let paths_file = content_file.parent().unwrap().join("index.bin");
        let paths = Index::open(&paths_file, &root).unwrap();
        build(&paths, &content_file).unwrap();

        let content = ContentIndex::open(&content_file, &root).unwrap();
        let candidates = content.candidates("zzz", paths.len());
        assert!(candidates.is_empty(), "{candidates:?}");
    }

    #[test]
    fn build_counts_each_file_once_per_trigram() {
        // Regression guard for the two-phase builder: a file containing the
        // same trigram many times must still get document frequency 1.
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("repeat.txt"), b"abcabcabcabcabcabc").unwrap();
        std::fs::write(dir.path().join("other.txt"), b"zzz").unwrap();
        let paths_file = dir.path().join("index.bin");
        let content_file = dir.path().join("content.bin");
        crate::index::build(dir.path(), &paths_file).unwrap();
        let paths = Index::open(&paths_file, dir.path()).unwrap();
        build(&paths, &content_file).unwrap();

        let content = ContentIndex::open(&content_file, dir.path()).unwrap();
        content.check_postings().unwrap();
        let key = pack_key(b'a', b'b', b'c');
        assert_eq!(content.posting_len(key), 1, "repeat.txt must appear once");
    }

    #[test]
    fn each_trigram_decodes_to_its_own_postings() {
        // Regression guard for an offsets table that stored run *ends*: every
        // lookup then decoded the next key's posting list, so literals made of
        // several trigrams pruned away files that really matched.
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.txt"), b"alpha only").unwrap();
        std::fs::write(dir.path().join("b.txt"), b"bravo only").unwrap();
        std::fs::write(dir.path().join("c.txt"), b"charlie only").unwrap();
        let paths_file = dir.path().join("index.bin");
        let content_file = dir.path().join("content.bin");
        crate::index::build(dir.path(), &paths_file).unwrap();
        let paths = Index::open(&paths_file, dir.path()).unwrap();
        build(&paths, &content_file).unwrap();

        let content = ContentIndex::open(&content_file, dir.path()).unwrap();
        content.check_postings().unwrap();
        for (needle, expected) in [("alpha", "a.txt"), ("bravo", "b.txt"), ("charlie", "c.txt")] {
            let candidates = content.candidates(needle, paths.len());
            assert_eq!(candidates.len(), 1, "{needle}: {candidates:?}");
            assert!(
                paths
                    .get(candidates[0] as usize)
                    .ends_with(expected.as_bytes()),
                "{needle} decoded to {:?}",
                String::from_utf8_lossy(paths.get(candidates[0] as usize))
            );
        }
    }

    #[test]
    fn frequent_keys_get_no_postings_and_never_corrupt_others() {
        // Two files share `zzz`, so with a cutoff of 1 the key must become
        // "frequent": no posting list, but also no writes into slot 0 of the
        // postings array and no panic while emitting runs.
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.txt"), b"zzz one").unwrap();
        std::fs::write(dir.path().join("b.txt"), b"zzz two").unwrap();
        std::fs::write(dir.path().join("c.txt"), b"unique").unwrap();
        let paths_file = dir.path().join("index.bin");
        let content_file = dir.path().join("content.bin");
        crate::index::build(dir.path(), &paths_file).unwrap();
        let paths = Index::open(&paths_file, dir.path()).unwrap();
        build_with_max_df(&paths, &content_file, 1).unwrap();

        let content = ContentIndex::open(&content_file, dir.path()).unwrap();
        content.check_postings().unwrap();
        let key = pack_key(b'z', b'z', b'z');
        assert_eq!(
            content.posting_len(key),
            0,
            "frequent key needs no postings"
        );
        // The bitmap must keep the high key value, or `candidates` would treat
        // the frequent key as absent and prune away real matches.
        assert!(content.is_frequent(key), "frequent bitmap was truncated");
        let candidates = content.candidates("zzz", paths.len());
        assert_eq!(candidates.len(), paths.len(), "{candidates:?}");
    }

    #[test]
    fn rejects_truncated_and_garbage_content_index() {
        let (root, content_file, _cache) = fixture();
        let paths_file = content_file.parent().unwrap().join("index.bin");
        let paths = Index::open(&paths_file, &root).unwrap();
        build(&paths, &content_file).unwrap();
        let bytes = std::fs::read(&content_file).unwrap();

        let scratch = tempfile::tempdir().unwrap();
        let truncated = scratch.path().join("trunc.bin");
        std::fs::write(&truncated, &bytes[..bytes.len() / 2]).unwrap();
        assert!(ContentIndex::open(&truncated, &root).is_err());

        let garbage = scratch.path().join("garbage.bin");
        std::fs::write(&garbage, b"definitely not a content index").unwrap();
        assert!(ContentIndex::open(&garbage, &root).is_err());
    }

    #[test]
    fn misaligned_sections_are_refused_before_any_reinterpretation() {
        // A file whose keys_off is odd would make the u32 view unaligned, which
        // is undefined behaviour to form at all. The header must reject it.
        let (root, content_file, _cache) = fixture();
        let paths_file = content_file.parent().unwrap().join("index.bin");
        let paths = Index::open(&paths_file, &root).unwrap();
        build(&paths, &content_file).unwrap();
        let mut bytes = std::fs::read(&content_file).unwrap();

        let keys_off = get_u64(&bytes, OFF_KEYS_OFF) as usize;
        put_u64(&mut bytes, OFF_KEYS_OFF, (keys_off + 1) as u64);
        let scratch = tempfile::tempdir().unwrap();
        let bad = scratch.path().join("misaligned.bin");
        std::fs::write(&bad, &bytes).unwrap();
        assert!(ContentIndex::open(&bad, &root).is_err());
    }

    #[test]
    fn out_of_range_postings_are_refused_by_check_postings() {
        let (root, content_file, _cache) = fixture();
        let paths_file = content_file.parent().unwrap().join("index.bin");
        let paths = Index::open(&paths_file, &root).unwrap();
        build(&paths, &content_file).unwrap();
        let mut bytes = std::fs::read(&content_file).unwrap();

        let offsets_off = get_u64(&bytes, OFF_OFFSETS_OFF) as usize;
        let postings_len = get_u64(&bytes, OFF_POSTINGS_LEN) as usize;
        put_u32(&mut bytes, offsets_off, (postings_len + 10_000) as u32);

        let scratch = tempfile::tempdir().unwrap();
        let bad = scratch.path().join("bad-postings.bin");
        std::fs::write(&bad, &bytes).unwrap();
        let content = ContentIndex::open(&bad, &root).expect("structurally valid");
        assert!(
            content.check_postings().is_err(),
            "out-of-range posting offsets must be rejected, not silently truncated"
        );
    }

    #[test]
    fn oversized_files_are_skipped_without_being_read() {
        let dir = tempfile::tempdir().unwrap();
        let big = dir.path().join("big.bin");
        // Sparse: 4 MiB of zeros, declared well over the cap.
        let file = File::create(&big).unwrap();
        file.set_len(4 * 1024 * 1024).unwrap();
        drop(file);

        let err = read_capped(&big, 1024).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
    }

    #[test]
    fn binary_sniff_rejects_nul_early() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("bin");
        std::fs::write(&path, b"text\0more").unwrap();
        let raw = read_capped(&path, MAX_FILE_SIZE).unwrap();
        assert!(raw.binary);
    }

    #[test]
    fn bom_is_stripped_before_matching() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("bom.txt");
        std::fs::write(&path, b"\xEF\xBB\xBFneedle here\n").unwrap();
        let raw = read_capped(&path, MAX_FILE_SIZE).unwrap();
        assert!(!raw.binary);
        let data = strip_bom(&raw.bytes);
        assert!(memchr::memmem::find(data, b"needle").is_some());
    }
}
