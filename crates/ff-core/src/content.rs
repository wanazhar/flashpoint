//! Content trigram index: prunes literal searches to candidate files so a
//! grep never has to read content that cannot match.
//!
//! `content.bin` sits next to `index.bin` in the cache dir and is keyed the
//! same way. It stores postings (delta-varint file ids) only for trigrams whose
//! document frequency is at most [`MAX_DF`]; frequently-occurring trigrams are
//! recorded in a 2 MiB bitmap instead. Files that are too large or look binary
//! are listed as *live* and always scanned. Pruning is exact: a file is a
//! candidate if the postings say so, if it is live, or if no pruning
//! information exists for the query.

use std::ffi::OsStr;
use std::fs::{self, File};
use std::io::{self, Write};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use aho_corasick::AhoCorasick;
use memmap2::{Mmap, MmapOptions};
use nucleo_matcher::pattern::{CaseMatching, Normalization, Pattern};
use nucleo_matcher::{Config, Matcher, Utf32Str};
use rayon::prelude::*;

use crate::index::{cache_dir_for, Index};
use crate::paths::PathSource;

const MAGIC: &[u8; 8] = b"FFCNT001";
const VERSION: u16 = 1;
const HEADER_LEN: usize = 128;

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

/// Files larger than this are always scanned live instead of indexed.
const MAX_FILE_SIZE: u64 = 8 * 1024 * 1024;
/// Trigrams appearing in more files than this are not stored in postings.
const MAX_DF: u32 = 65536;
/// How much of a file to sniff for NUL bytes before declaring it binary.
const BINARY_SNIFF: usize = 8192;

const KEY_SPACE: usize = 1 << 24;
const FREQUENT_BYTES: usize = KEY_SPACE / 8;

/// Outcome of a content-index build.
#[derive(Debug)]
pub struct BuildStats {
    pub indexed: usize,
    pub live: usize,
    pub keys: usize,
    pub postings_bytes: usize,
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
    live_off: usize,
    live_count: usize,
    built_at: i64,
    root: PathBuf,
}

impl ContentIndex {
    pub fn open(file: &Path, expected_root: &Path) -> io::Result<Self> {
        let data = File::open(file)?;
        let mmap = unsafe { MmapOptions::new().map(&data)? };

        if mmap.len() < HEADER_LEN {
            return Err(invalid("content index truncated"));
        }
        if &mmap[0..8] != MAGIC {
            return Err(invalid("not an ff content index"));
        }
        if get_u16(&mmap, 8) != VERSION {
            return Err(invalid("unsupported content index version"));
        }

        let key_count = get_u32(&mmap, OFF_KEY_COUNT) as usize;
        let postings_len = get_u64(&mmap, OFF_POSTINGS_LEN) as usize;
        let keys_off = get_u64(&mmap, OFF_KEYS_OFF) as usize;
        let offsets_off = get_u64(&mmap, OFF_OFFSETS_OFF) as usize;
        let postings_off = get_u64(&mmap, OFF_POSTINGS_OFF) as usize;
        let frequent_off = get_u64(&mmap, OFF_FREQUENT_OFF) as usize;
        let live_off = get_u64(&mmap, OFF_LIVE_OFF) as usize;
        let live_count = get_u32(&mmap, OFF_LIVE_COUNT) as usize;
        let built_at = get_i64(&mmap, OFF_BUILT_AT);
        let root_len = get_u32(&mmap, OFF_ROOT_LEN) as usize;

        let root_end = HEADER_LEN
            .checked_add(root_len)
            .ok_or_else(|| invalid("bad header"))?;
        let keys_len = key_count.checked_mul(4).ok_or_else(|| invalid("bad header"))?;
        let offsets_len = (key_count + 1)
            .checked_mul(4)
            .ok_or_else(|| invalid("bad header"))?;
        let live_len = live_count
            .checked_mul(4)
            .ok_or_else(|| invalid("bad header"))?;
        if root_end > mmap.len()
            || keys_off < root_end
            || keys_off.checked_add(keys_len).is_none_or(|end| end > mmap.len())
            || offsets_off.checked_add(offsets_len).is_none_or(|end| end > mmap.len())
            || postings_off.checked_add(postings_len).is_none_or(|end| end > mmap.len())
            || frequent_off + FREQUENT_BYTES > mmap.len()
            || live_off.checked_add(live_len).is_none_or(|end| end > mmap.len())
        {
            return Err(invalid("content index sections out of bounds"));
        }

        let root = PathBuf::from(std::ffi::OsString::from_vec(
            mmap[HEADER_LEN..root_end].to_vec(),
        ));
        let canonical = expected_root.canonicalize()?;
        if root != canonical {
            return Err(invalid("content index belongs to a different root"));
        }

        Ok(Self {
            mmap,
            key_count,
            keys_off,
            offsets_off,
            postings_off,
            postings_len,
            frequent_off,
            live_off,
            live_count,
            built_at,
            root,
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

    /// Candidate file ids for `pattern` (literal bytes), ascending. Exact in
    /// the sense that pruning never removes a file that could match.
    pub fn candidates(&self, pattern: &str, total_files: usize) -> Vec<u32> {
        let bytes = pattern.as_bytes();
        let all_ids = |total: usize| -> Vec<u32> { (0..total as u32).collect() };
        if bytes.len() < 3 {
            return all_ids(total_files);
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
            return all_ids(total_files);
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

    fn key_index(&self, key: u32) -> Option<usize> {
        let keys = self.keys_slice();
        keys.binary_search(&key).ok()
    }

    fn keys_slice(&self) -> &[u32] {
        let start = self.keys_off;
        let end = start + self.key_count * 4;
        bytemuck_u32(&self.mmap[start..end])
    }

    fn offsets_slice(&self) -> &[u32] {
        let start = self.offsets_off;
        let end = start + (self.key_count + 1) * 4;
        bytemuck_u32(&self.mmap[start..end])
    }

    fn decode_list(&self, index: usize) -> Vec<u32> {
        let offsets = self.offsets_slice();
        let start = offsets[index] as usize;
        let end = offsets[index + 1] as usize;
        if start > end || end > self.postings_len {
            return Vec::new();
        }
        let blob = &self.mmap[self.postings_off + start..self.postings_off + end];
        let mut ids = Vec::new();
        let mut at = 0;
        let mut acc = 0u32;
        while at < blob.len() {
            let delta = read_varint(blob, &mut at);
            acc = acc.wrapping_add(delta);
            ids.push(acc);
        }
        ids
    }

    fn is_frequent(&self, key: u32) -> bool {
        let at = self.frequent_off + (key as usize >> 3);
        self.mmap[at] & (1 << (key & 7)) != 0
    }

    fn live_ids(&self) -> Vec<u32> {
        let start = self.live_off;
        let end = start + self.live_count * 4;
        bytemuck_u32(&self.mmap[start..end]).to_vec()
    }
}

/// A literal content match.
#[derive(Debug)]
pub struct GrepHit {
    pub file: u32,
    pub line: u32,
    pub text: Vec<u8>,
}

/// Scan candidate files for `pattern` and return matches. Case sensitivity
/// follows smart-case: an all-lowercase pattern matches case-insensitively.
pub fn grep<S: PathSource>(
    paths: &S,
    root: &Path,
    candidates: &[u32],
    pattern: &str,
) -> Vec<GrepHit> {
    let insensitive = !pattern.chars().any(|c| c.is_ascii_uppercase());
    let matcher = match AhoCorasick::builder()
        .ascii_case_insensitive(insensitive)
        .build([pattern])
    {
        Ok(matcher) => matcher,
        Err(_) => return Vec::new(),
    };

    let mut hits: Vec<GrepHit> = candidates
        .par_iter()
        .flat_map_iter(|&id| scan_file(paths, root, id, &matcher))
        .collect();
    hits.sort_unstable_by_key(|hit| (hit.file, hit.line));
    hits
}

fn scan_file<S: PathSource>(
    paths: &S,
    root: &Path,
    id: u32,
    matcher: &AhoCorasick,
) -> Vec<GrepHit> {
    let mut full = PathBuf::from(root);
    full.push(OsStr::from_bytes(paths.get(id as usize)));
    let Ok(raw) = fs::read(&full) else {
        return Vec::new();
    };
    if raw.iter().take(BINARY_SNIFF).any(|&byte| byte == 0) {
        return Vec::new();
    }
    // ripgrep skips a leading UTF-8 BOM; match that behaviour.
    let data = raw.strip_prefix(&[0xEF, 0xBB, 0xBF][..]).unwrap_or(&raw);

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
        let mut file_hits = fuzzy_scan_file(paths, root, id, &nucleo, remaining, limit - hits.len());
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
    let mut full = PathBuf::from(root);
    full.push(OsStr::from_bytes(paths.get(id as usize)));
    let Ok(raw) = fs::read(&full) else {
        return Vec::new();
    };
    if raw.iter().take(BINARY_SNIFF).any(|&byte| byte == 0) {
        return Vec::new();
    }
    let data = raw.strip_prefix(&[0xEF, 0xBB, 0xBF][..]).unwrap_or(&raw);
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
pub fn build(paths: &Index, dest: &Path) -> io::Result<BuildStats> {
    let started = Instant::now();
    let root = paths.root().to_path_buf();
    let count = paths.len();

    let (pairs, live) = (0..count as u32)
        .into_par_iter()
        .fold(
            || (Vec::new(), Vec::new()),
            |(mut pairs, mut live), id| {
                match indexable_keys(&root, paths.get(id as usize)) {
                    Some(keys) => {
                        pairs.extend(keys.into_iter().map(|key| ((key as u64) << 32) | id as u64));
                    }
                    None => live.push(id),
                }
                (pairs, live)
            },
        )
        .reduce(
            || (Vec::new(), Vec::new()),
            |(mut pairs, mut live), (other_pairs, other_live)| {
                pairs.extend(other_pairs);
                live.extend(other_live);
                (pairs, live)
            },
        );

    let mut pairs = pairs;
    pairs.par_sort_unstable();

    let mut keys_out: Vec<u32> = Vec::new();
    let mut offsets_out: Vec<u32> = Vec::new();
    let mut postings: Vec<u8> = Vec::new();
    let mut frequent = vec![0u8; FREQUENT_BYTES];

    let mut at = 0usize;
    while at < pairs.len() {
        let key = (pairs[at] >> 32) as u32;
        let mut end = at;
        while end < pairs.len() && (pairs[end] >> 32) as u32 == key {
            end += 1;
        }
        if (end - at) as u32 <= MAX_DF {
            keys_out.push(key);
            offsets_out.push(postings.len() as u32);
            let mut previous = 0u32;
            for pair in &pairs[at..end] {
                let id = *pair as u32;
                put_varint(&mut postings, id.wrapping_sub(previous));
                previous = id;
            }
        } else {
            frequent[key as usize >> 3] |= 1 << (key & 7);
        }
        at = end;
    }
    offsets_out.push(postings.len() as u32);

    let key_count = keys_out.len();
    let root_bytes = root.as_os_str().as_bytes();
    let keys_off = (HEADER_LEN + root_bytes.len() + 3) & !3;
    let offsets_off = keys_off + key_count * 4;
    let postings_off = offsets_off + offsets_out.len() * 4;
    let frequent_off = postings_off + postings.len();
    let live_off = (frequent_off + FREQUENT_BYTES + 3) & !3;

    let mut header = [0u8; HEADER_LEN];
    header[..8].copy_from_slice(MAGIC);
    put_u16(&mut header, 8, VERSION);
    put_u32(&mut header, OFF_KEY_COUNT, key_count as u32);
    put_u64(&mut header, OFF_POSTINGS_LEN, postings.len() as u64);
    put_u64(&mut header, OFF_KEYS_OFF, keys_off as u64);
    put_u64(&mut header, OFF_OFFSETS_OFF, offsets_off as u64);
    put_u64(&mut header, OFF_POSTINGS_OFF, postings_off as u64);
    put_u64(&mut header, OFF_FREQUENT_OFF, frequent_off as u64);
    put_u64(&mut header, OFF_LIVE_OFF, live_off as u64);
    put_u32(&mut header, OFF_LIVE_COUNT, live.len() as u32);
    put_i64(&mut header, OFF_BUILT_AT, unix_now());
    put_u32(&mut header, OFF_ROOT_LEN, root_bytes.len() as u32);

    let mut live_sorted = live;
    live_sorted.sort_unstable();
    live_sorted.dedup();

    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = dest.with_extension("tmp");
    {
        let mut file = File::create(&tmp)?;
        file.write_all(&header)?;
        file.write_all(root_bytes)?;
        file.write_all(&vec![0u8; keys_off - HEADER_LEN - root_bytes.len()])?;
        file.write_all(u32_bytes(&keys_out))?;
        file.write_all(u32_bytes(&offsets_out))?;
        file.write_all(&postings)?;
        file.write_all(&frequent)?;
        file.write_all(&vec![0u8; live_off - frequent_off - FREQUENT_BYTES])?;
        file.write_all(u32_bytes(&live_sorted))?;
    }
    fs::rename(&tmp, dest)?;

    Ok(BuildStats {
        indexed: count - live_sorted.len(),
        live: live_sorted.len(),
        keys: key_count,
        postings_bytes: postings.len(),
        elapsed: started.elapsed(),
    })
}

/// Path of `content.bin` for `root`.
pub fn index_path_for(root: &Path) -> io::Result<PathBuf> {
    Ok(cache_dir_for(root)?.join("content.bin"))
}

fn indexable_keys(root: &Path, relative: &[u8]) -> Option<Vec<u32>> {
    let mut full = PathBuf::from(root);
    full.push(OsStr::from_bytes(relative));
    let metadata = fs::metadata(&full).ok()?;
    if metadata.len() > MAX_FILE_SIZE {
        return None;
    }
    let data = fs::read(&full).ok()?;
    if data.iter().take(BINARY_SNIFF).any(|&byte| byte == 0) {
        return None;
    }
    Some(trigram_keys(&data))
}

/// Distinct, ASCII-case-folded trigram keys of `data`.
pub fn trigram_keys(data: &[u8]) -> Vec<u32> {
    if data.len() < 3 {
        return Vec::new();
    }
    let mut keys: Vec<u32> = Vec::with_capacity(data.len() / 8 + 1);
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

fn bytemuck_u32(bytes: &[u8]) -> &[u32] {
    // SAFETY: sections are written from `u32` slices with the same alignment
    // guarantees as the mmap (page-aligned base, offsets computed from u32
    // section geometry), and all callers bound the slices first.
    unsafe {
        std::slice::from_raw_parts(bytes.as_ptr() as *const u32, bytes.len() / 4)
    }
}

fn u32_bytes(values: &[u32]) -> &[u8] {
    // SAFETY: `u32` has no padding bytes, so the whole slice is initialized.
    unsafe { std::slice::from_raw_parts(values.as_ptr() as *const u8, values.len() * 4) }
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

    #[test]
    fn trigram_keys_fold_and_dedup() {
        assert_eq!(trigram_keys(b"ab"), Vec::<u32>::new());
        let keys = trigram_keys(b"abcABC");
        // Rolling windows abc, bcA, cAB, ABC fold to three distinct keys.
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
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/tree");
        let cache = tempfile::tempdir().unwrap();
        let paths_file = cache.path().join("index.bin");
        let content_file = cache.path().join("content.bin");

        crate::index::build(&root, &paths_file).unwrap();
        let paths = Index::open(&paths_file, &root).unwrap();
        let stats = build(&paths, &content_file).unwrap();
        assert_eq!(stats.indexed + stats.live, paths.len());

        let content = ContentIndex::open(&content_file, &root).unwrap();
        let candidates = content.candidates("kept", paths.len());
        assert_eq!(candidates.len(), 1);
        assert!(paths.get(candidates[0] as usize).ends_with(b"a/b/kept.rs"));

        let hits = grep(&paths, paths.root(), &candidates, "kept");
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].line, 1);
        assert_eq!(hits[0].text, b"fn kept() {}");
    }

    #[test]
    fn missing_trigram_yields_no_indexed_candidates() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/tree");
        let cache = tempfile::tempdir().unwrap();
        let paths_file = cache.path().join("index.bin");
        let content_file = cache.path().join("content.bin");

        crate::index::build(&root, &paths_file).unwrap();
        let paths = Index::open(&paths_file, &root).unwrap();
        build(&paths, &content_file).unwrap();
        let content = ContentIndex::open(&content_file, &root).unwrap();

        // No trigram of "zzz" occurs in the fixture; there are no live files.
        let candidates = content.candidates("zzz", paths.len());
        assert!(candidates.is_empty(), "{candidates:?}");
    }
}
