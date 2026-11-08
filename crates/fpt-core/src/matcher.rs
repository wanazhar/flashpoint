//! Path ranking built on `nucleo-matcher` (the Smith-Waterman matcher from
//! Helix), wrapped in a two-stage rejection funnel.
//!
//! Stage 1 is a *necessary condition* only: every distinct byte of every query
//! word must occur somewhere in the candidate. Two things make it cheap:
//!
//! * Index-backed sources carry a 128-bit byte-presence mask per path
//!   ([`byte_mask`]), so most candidates are rejected with two `and`s and a
//!   branch — no path bytes touched at all.
//! * Whatever survives the mask is re-checked with `memchr`, which is SIMD and
//!   only touches the (few) surviving paths.
//!
//! Stage 2 is `nucleo-matcher` proper, batched across the rayon pool.
//!
//! The prefilter is deliberately *not* a subsequence test. An earlier version
//! walked every path byte-by-byte to check that the query was a subsequence,
//! which duplicates work `nucleo` already does far faster — measured at a 3x
//! slowdown on a 1M-path tree. The `prefilter_never_rejects_a_real_match` test
//! pins the prefilter to the weaker-but-sound contract so that stays true.

use std::cmp::Reverse;
use std::collections::BinaryHeap;
use std::ops::Range;
use std::time::Instant;

use nucleo_matcher::pattern::{CaseMatching, Normalization, Pattern};
use nucleo_matcher::{Config, Matcher, Utf32Str};
use rayon::prelude::*;

use crate::paths::{MASK_WORDS, PathSource};

/// A ranked candidate: an index into the source plus its relevance score.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ranked {
    pub index: u32,
    pub score: u32,
}

/// Below this candidate count, thread setup costs more than it saves.
const PARALLEL_MIN: usize = 16_384;
/// Ranges per worker; keeps chunks small when the work is uneven.
const CHUNKS_PER_WORKER: usize = 8;
/// Sorting only goes parallel past this length.
const PARALLEL_SORT_MIN: usize = 65_536;

/// Rank on the calling thread.
pub fn rank<S: PathSource>(source: &S, query: &str) -> Vec<Ranked> {
    rank_with_boost(source, query, no_boost)
}

/// The identity (no-op) boost used when frecency is not in play.
#[inline]
pub fn no_boost(_index: usize) -> u32 {
    0
}

/// Rank with a per-candidate frecency boost added to the matcher score.
/// `boost(index)` returns the extra points for path at `index` (0 when none).
pub fn rank_with_boost<S: PathSource, F>(source: &S, query: &str, boost: F) -> Vec<Ranked>
where
    F: Sync + Fn(usize) -> u32,
{
    if query.is_empty() {
        // An empty query matches everything. Frecency (when attached) decides
        // the order; with no boosts at all, keep the source's own order so
        // walk-backed output stays exactly as it was.
        let mut out: Vec<Ranked> = (0..source.len())
            .map(|index| Ranked {
                index: index as u32,
                score: boost(index),
            })
            .collect();
        if out.iter().any(|hit| hit.score != 0) {
            sort(&mut out, source, false);
        }
        return out;
    }
    let query = Query::parse(query);
    let mut out = Vec::new();
    scan(source, &query, 0..source.len(), &mut out, &boost);
    sort(&mut out, source, false);
    out
}

/// Rank in parallel on the rayon pool when the candidate count justifies it.
pub fn rank_parallel<S: PathSource>(source: &S, query: &str) -> Vec<Ranked> {
    rank_parallel_with_boost(source, query, no_boost)
}

/// [`rank_parallel`] with a frecency-style per-index boost added to scores.
pub fn rank_parallel_with_boost<S: PathSource, F>(source: &S, query: &str, boost: F) -> Vec<Ranked>
where
    F: Sync + Fn(usize) -> u32,
{
    let len = source.len();
    if query.is_empty() || len < PARALLEL_MIN {
        return rank_with_boost(source, query, boost);
    }

    let query = Query::parse(query);
    let ranges = ranges_for(len);

    let started = Instant::now();
    let mut out: Vec<Ranked> = ranges
        .into_par_iter()
        .map(|(start, end)| {
            let mut partial = Vec::new();
            scan(source, &query, start..end, &mut partial, &boost);
            partial
        })
        .collect::<Vec<_>>()
        .into_iter()
        .flatten()
        .collect();
    trace("scan", started);

    let started = Instant::now();
    sort(&mut out, source, true);
    trace(&format!("sort ({} hits)", out.len()), started);
    out
}

fn trace(label: &str, started: Instant) {
    if tracing_enabled() {
        eprintln!("fpt rank: {label}: {:.1?}", started.elapsed());
    }
}

fn tracing_enabled() -> bool {
    use std::sync::OnceLock;
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("FPT_TIMING").is_some())
}

fn ranges_for(len: usize) -> Vec<(usize, usize)> {
    let chunk = len
        .div_ceil(rayon::current_num_threads().max(1) * CHUNKS_PER_WORKER)
        .max(1024);
    (0..len)
        .step_by(chunk)
        .map(|start| (start, (start + chunk).min(len)))
        .collect()
}

fn scan<S: PathSource, F>(
    source: &S,
    query: &Query,
    range: Range<usize>,
    out: &mut Vec<Ranked>,
    boost: &F,
) where
    F: Sync + Fn(usize) -> u32,
{
    let mut scratch = Scratch::new();
    match source.masks() {
        Some(masks) => scan_masked(source, query, masks, range, out, boost, &mut scratch),
        None => scan_unmasked(source, query, range, out, boost, &mut scratch),
    }
}

/// Per-thread matcher state. Grouping these two allocations keeps the scan
/// functions under clippy's argument limit without a suppression.
struct Scratch {
    matcher: Matcher,
    char_buf: Vec<char>,
}

impl Scratch {
    fn new() -> Self {
        Self {
            matcher: Matcher::new(Config::DEFAULT),
            char_buf: Vec::new(),
        }
    }
}

fn scan_masked<S: PathSource, F>(
    source: &S,
    query: &Query,
    masks: &[u64],
    range: Range<usize>,
    out: &mut Vec<Ranked>,
    boost: &F,
    scratch: &mut Scratch,
) where
    F: Sync + Fn(usize) -> u32,
{
    let (need_lo, need_hi) = query.mask();
    for index in range {
        let at = index * MASK_WORDS;
        let lo = masks[at];
        let hi = masks[at + 1];
        if lo & need_lo != need_lo || hi & need_hi != need_hi {
            continue;
        }
        let bytes = source.get(index);
        if !query.may_match(bytes) {
            continue;
        }
        push_score(bytes, index, query, out, boost, scratch);
    }
}

fn scan_unmasked<S: PathSource, F>(
    source: &S,
    query: &Query,
    range: Range<usize>,
    out: &mut Vec<Ranked>,
    boost: &F,
    scratch: &mut Scratch,
) where
    F: Sync + Fn(usize) -> u32,
{
    for index in range {
        let bytes = source.get(index);
        if !query.may_match(bytes) {
            continue;
        }
        push_score(bytes, index, query, out, boost, scratch);
    }
}

fn push_score<F>(
    bytes: &[u8],
    index: usize,
    query: &Query,
    out: &mut Vec<Ranked>,
    boost: &F,
    scratch: &mut Scratch,
) where
    F: Sync + Fn(usize) -> u32,
{
    let Some(score) = score_one(
        bytes,
        &query.pattern,
        &mut scratch.matcher,
        &mut scratch.char_buf,
    ) else {
        return;
    };
    let extra = boost(index);
    out.push(Ranked {
        index: index as u32,
        score: if extra == 0 {
            score
        } else {
            score.saturating_add(extra)
        },
    });
}

/// One query word reduced to the literal bytes it must contain.
///
/// Returns `None` whenever the word uses syntax whose literal core we cannot
/// recover with certainty (inverted terms, or any byte outside the plain
/// path-text set). Erring toward "no filter" costs a little speed and can never
/// drop a real match.
#[derive(Debug)]
struct WordPrefilter {
    /// Sorted, deduplicated, case-folded when insensitive.
    distinct: Vec<u8>,
    insensitive: bool,
}

impl WordPrefilter {
    fn new(raw: &str) -> Option<Self> {
        let mut word = raw;
        // Inverted terms (!foo) narrow the result set; they cannot be used as
        // a positive filter.
        if word.starts_with('!') {
            return None;
        }
        if let Some(rest) = word.strip_prefix(['^', '\'']) {
            word = rest;
        }
        if let Some(rest) = word.strip_suffix('$') {
            word = rest;
        }
        // Only plain path text. Anything else could be matcher syntax whose
        // literal core differs from the surface form.
        if word.is_empty() || !word.bytes().all(is_plain_byte) {
            return None;
        }

        let insensitive = !word.bytes().any(|b| b.is_ascii_uppercase());
        let mut distinct: Vec<u8> = if insensitive {
            word.bytes().map(|b| b.to_ascii_lowercase()).collect()
        } else {
            word.bytes().collect()
        };
        distinct.sort_unstable();
        distinct.dedup();
        Some(Self {
            distinct,
            insensitive,
        })
    }

    #[inline]
    fn may_match(&self, path: &[u8]) -> bool {
        if self.insensitive {
            self.distinct.iter().all(|&needle| {
                let upper = needle.to_ascii_uppercase();
                memchr::memchr2(needle, upper, path).is_some()
            })
        } else {
            self.distinct
                .iter()
                .all(|&needle| memchr::memchr(needle, path).is_some())
        }
    }

    #[inline]
    fn fold_into(&self, mask: &mut (u64, u64)) {
        for &needle in &self.distinct {
            let bit = mask_bit(needle);
            if bit == NO_BIT {
                continue;
            }
            if bit < 64 {
                mask.0 |= 1u64 << bit;
            } else {
                mask.1 |= 1u64 << (bit - 64);
            }
        }
    }
}

/// Bytes we treat as ordinary path text: letters, digits, and the punctuation
/// that actually shows up in filenames.
#[inline]
fn is_plain_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-' | b'/' | b'@' | b'+' | b'~')
}

/// A parsed query: the `nucleo` pattern plus its sound prefilter.
#[derive(Debug)]
struct Query {
    pattern: Pattern,
    words: Vec<WordPrefilter>,
}

impl Query {
    fn parse(query: &str) -> Self {
        let pattern = Pattern::parse(query, CaseMatching::Smart, Normalization::Smart);
        // Words we cannot model (pure negation, matcher syntax) are simply
        // omitted: their absence disables that part of the prefilter, while
        // `may_match` still returns true when no filters are left. Returning
        // no results for them would be wrong — a query like `!test` matches
        // every path without "test" in it.
        let words: Vec<WordPrefilter> = query
            .split_whitespace()
            .filter_map(WordPrefilter::new)
            .collect();
        Self { pattern, words }
    }

    #[inline]
    fn may_match(&self, path: &[u8]) -> bool {
        self.words.iter().all(|word| word.may_match(path))
    }

    /// The union of every word's byte requirement, folded into the same 128-bit
    /// layout [`byte_mask`] uses.
    fn mask(&self) -> (u64, u64) {
        let mut mask = (0u64, 0u64);
        for word in &self.words {
            word.fold_into(&mut mask);
        }
        mask
    }
}

/// 128-bit case-folded byte-presence fingerprint of `path`.
///
/// ASCII letters fold to lowercase; every other ASCII byte maps to its own bit;
/// non-ASCII bytes are not represented (they are rare in paths, and the
/// `memchr` stage still sees the real bytes).
pub fn byte_mask(path: &[u8]) -> (u64, u64) {
    let mut lo = 0u64;
    let mut hi = 0u64;
    for &byte in path {
        let bit = mask_bit(byte);
        if bit == NO_BIT {
            continue;
        }
        if bit < 64 {
            lo |= 1u64 << bit;
        } else {
            hi |= 1u64 << (bit - 64);
        }
    }
    (lo, hi)
}

/// [`mask_bit`] result for a byte that has no representation (any non-ASCII).
const NO_BIT: u8 = u8::MAX;

/// Bit position for a byte in [`byte_mask`]; non-ASCII is ignored.
#[inline]
fn mask_bit(byte: u8) -> u8 {
    match byte {
        b'0'..=b'9' => byte - b'0',
        b'a'..=b'z' => byte - b'a' + 10,
        b'A'..=b'Z' => byte - b'A' + 10,
        b'!'..=b'/' => byte - b'!' + 36,
        b':'..=b'@' => byte - b':' + 51,
        b'['..=b'`' => byte - b'[' + 58,
        b'{'..=b'~' => byte - b'{' + 64,
        0x7f => 68,
        _ => NO_BIT,
    }
}

/// Rank and keep only the best `k` hits. Same ordering as [`rank_parallel`],
/// but uses a bounded heap so interactive queries never materialize hundreds of
/// thousands of near-tied matches.
pub fn rank_top_k<S: PathSource>(source: &S, query: &str, k: usize) -> Vec<Ranked> {
    rank_top_k_with_boost(source, query, k, no_boost)
}

/// [`rank_top_k`] with a per-index frecency boost added to scores.
pub fn rank_top_k_with_boost<S: PathSource, F>(
    source: &S,
    query: &str,
    k: usize,
    boost: F,
) -> Vec<Ranked>
where
    F: Sync + Fn(usize) -> u32,
{
    if k == 0 {
        return Vec::new();
    }
    if query.is_empty() {
        // Evaluate the boost everywhere before trimming, otherwise the first
        // k paths win by index order and frecency can never reorder them.
        let mut out: Vec<Ranked> = (0..source.len())
            .map(|index| Ranked {
                index: index as u32,
                score: boost(index),
            })
            .collect();
        if out.iter().any(|hit| hit.score != 0) {
            sort(&mut out, source, true);
        }
        out.truncate(k);
        return out;
    }
    if source.len() < PARALLEL_MIN {
        let mut out = rank_with_boost(source, query, boost);
        out.truncate(k);
        return out;
    }

    let query = Query::parse(query);
    let ranges = ranges_for(source.len());
    let masks = source.masks();

    let heap: BinaryHeap<Reverse<HeapEntry>> = ranges
        .into_par_iter()
        .map(|(start, end)| {
            let mut scratch = Scratch::new();
            let mut local: BinaryHeap<Reverse<HeapEntry>> = BinaryHeap::new();
            let mut hits: Vec<Ranked> = Vec::new();
            if let Some(masks) = masks {
                scan_masked(
                    source,
                    &query,
                    masks,
                    start..end,
                    &mut hits,
                    &boost,
                    &mut scratch,
                );
            } else {
                scan_unmasked(source, &query, start..end, &mut hits, &boost, &mut scratch);
            }
            for Ranked { index, score } in hits {
                push_topk(&mut local, k, HeapEntry { score, index });
            }
            local
        })
        .reduce(BinaryHeap::new, |mut a, b| {
            for Reverse(entry) in b {
                push_topk(&mut a, k, entry);
            }
            a
        });

    let mut out: Vec<Ranked> = heap
        .into_iter()
        .map(|Reverse(entry)| Ranked {
            index: entry.index,
            score: entry.score,
        })
        .collect();
    sort(&mut out, source, true);
    out
}

#[derive(Clone, Copy, Eq, PartialEq)]
struct HeapEntry {
    score: u32,
    index: u32,
}

impl Ord for HeapEntry {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        // Min-heap via Reverse: worse score first; on ties prefer higher index
        // so the "worst of the best" is the one we'd drop first under index order.
        self.score
            .cmp(&other.score)
            .then_with(|| other.index.cmp(&self.index))
    }
}

impl PartialOrd for HeapEntry {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

fn push_topk(heap: &mut BinaryHeap<Reverse<HeapEntry>>, k: usize, entry: HeapEntry) {
    if heap.len() < k {
        heap.push(Reverse(entry));
        return;
    }
    if let Some(Reverse(worst)) = heap.peek() {
        // HeapEntry::Ord ranks better scores (then lower index) as Greater.
        if entry > *worst {
            heap.pop();
            heap.push(Reverse(entry));
        }
    }
}

/// Rank an explicit candidate list, e.g. the previous result set while the user
/// keeps typing. Fuzzy subsequence matching is monotone under query extension,
/// so refining a result set gives the same answers as a full scan.
pub fn rank_ids<S: PathSource>(source: &S, query: &str, ids: &[u32]) -> Vec<Ranked> {
    rank_ids_with_boost(source, query, ids, no_boost)
}

/// [`rank_ids`] with a per-index frecency boost added to scores.
pub fn rank_ids_with_boost<S: PathSource, F>(
    source: &S,
    query: &str,
    ids: &[u32],
    boost: F,
) -> Vec<Ranked>
where
    F: Sync + Fn(usize) -> u32,
{
    if query.is_empty() {
        let mut out: Vec<Ranked> = ids
            .iter()
            .map(|&index| Ranked {
                index,
                score: boost(index as usize),
            })
            .collect();
        if out.iter().any(|hit| hit.score != 0) {
            sort(&mut out, source, false);
        }
        return out;
    }

    let query = Query::parse(query);
    let parallel = ids.len() >= PARALLEL_MIN;
    let mut out: Vec<Ranked> = if parallel {
        let chunk = ids
            .len()
            .div_ceil(rayon::current_num_threads().max(1) * CHUNKS_PER_WORKER)
            .max(1024);
        ids.par_chunks(chunk)
            .flat_map_iter(|chunk| {
                let mut scratch = Scratch::new();
                let mut local = Vec::new();
                for &index in chunk {
                    let bytes = source.get(index as usize);
                    if !query.may_match(bytes) {
                        continue;
                    }
                    push_score(
                        bytes,
                        index as usize,
                        &query,
                        &mut local,
                        &boost,
                        &mut scratch,
                    );
                }
                local
            })
            .collect()
    } else {
        let mut scratch = Scratch::new();
        let mut local = Vec::new();
        for &index in ids {
            let bytes = source.get(index as usize);
            if !query.may_match(bytes) {
                continue;
            }
            push_score(
                bytes,
                index as usize,
                &query,
                &mut local,
                &boost,
                &mut scratch,
            );
        }
        local
    };

    sort(&mut out, source, parallel);
    out
}

/// Count matches without materialising them; used for the TUI's status line.
pub fn count_matches<S: PathSource>(source: &S, query: &str) -> usize {
    if query.is_empty() {
        return source.len();
    }
    let query = Query::parse(query);
    let mut matcher = Matcher::new(Config::DEFAULT);
    let mut char_buf = Vec::new();
    let count = std::sync::atomic::AtomicUsize::new(0);
    match source.masks() {
        Some(masks) => {
            let (need_lo, need_hi) = query.mask();
            for index in 0..source.len() {
                let at = index * MASK_WORDS;
                if masks[at] & need_lo != need_lo || masks[at + 1] & need_hi != need_hi {
                    continue;
                }
                let bytes = source.get(index);
                if !query.may_match(bytes) {
                    continue;
                }
                if score_one(bytes, &query.pattern, &mut matcher, &mut char_buf).is_some() {
                    count.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                }
            }
        }
        None => {
            for index in 0..source.len() {
                let bytes = source.get(index);
                if query.may_match(bytes)
                    && score_one(bytes, &query.pattern, &mut matcher, &mut char_buf).is_some()
                {
                    count.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                }
            }
        }
    }
    count.load(std::sync::atomic::Ordering::Relaxed)
}

fn score_one(
    bytes: &[u8],
    pattern: &Pattern,
    matcher: &mut Matcher,
    char_buf: &mut Vec<char>,
) -> Option<u32> {
    let text;
    let haystack = if bytes.is_ascii() {
        Utf32Str::Ascii(bytes)
    } else {
        text = String::from_utf8_lossy(bytes);
        Utf32Str::new(&text, char_buf)
    };
    pattern.score(haystack, matcher)
}

/// Order by score, then deterministically: the source decides whether index
/// order is already the desired tie-break (sorted index, or fzf-style input
/// order) or whether path bytes must be compared. The latter keeps output
/// identical between walk-backed and index-backed queries.
fn sort<S: PathSource>(out: &mut [Ranked], source: &S, parallel: bool) {
    let by_index = source.index_tie_break();
    let by_score = |a: &Ranked, b: &Ranked| {
        b.score.cmp(&a.score).then_with(|| {
            if by_index {
                a.index.cmp(&b.index)
            } else {
                source
                    .get(a.index as usize)
                    .cmp(source.get(b.index as usize))
            }
        })
    };
    if parallel && out.len() >= PARALLEL_SORT_MIN {
        out.par_sort_unstable_by(by_score);
    } else {
        out.sort_unstable_by(by_score);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paths::Paths;

    fn arena(items: &[&str]) -> Paths {
        let mut paths = Paths::new();
        for item in items {
            paths.push(item.as_bytes());
        }
        paths
    }

    #[test]
    fn query_matches_subsequences_only() {
        let paths = arena(&["src/main.rs", "docs/manual.txt", "target/debug/main"]);
        let ranked = rank(&paths, "main");
        let hits: Vec<Vec<u8>> = ranked
            .iter()
            .map(|hit| paths.get(hit.index as usize).to_vec())
            .collect();
        assert!(hits.iter().any(|hit| hit == b"src/main.rs"), "{hits:?}");
        assert!(
            hits.iter().any(|hit| hit == b"target/debug/main"),
            "{hits:?}"
        );
        assert!(
            !hits.iter().any(|hit| hit == b"docs/manual.txt"),
            "'manual' has no 'main' subsequence: {hits:?}"
        );
    }

    #[test]
    fn empty_query_matches_everything_in_order() {
        let paths = arena(&["a", "b", "c"]);
        let ranked = rank(&paths, "");
        assert_eq!(ranked.len(), 3);
        assert_eq!(
            ranked.iter().map(|hit| hit.index).collect::<Vec<_>>(),
            vec![0, 1, 2]
        );
    }

    #[test]
    fn negation_only_queries_scan_everything() {
        let paths = arena(&["src/main.rs", "src/test_main.rs", "docs/readme.md"]);
        let hits: Vec<Vec<u8>> = rank(&paths, "!main")
            .iter()
            .map(|hit| paths.get(hit.index as usize).to_vec())
            .collect();
        assert_eq!(hits, vec![b"docs/readme.md".to_vec()]);
    }

    #[test]
    fn empty_query_honours_the_boost() {
        let paths = arena(&["a.rs", "b.rs", "c.rs"]);
        let boosted = rank_top_k_with_boost(&paths, "", 2, |index| if index == 2 { 10 } else { 0 });
        assert_eq!(boosted[0].index, 2);
        assert_eq!(boosted.len(), 2);

        // Without a boost the input order is preserved, not re-sorted.
        let plain = rank_top_k(&paths, "", 2);
        assert_eq!(
            plain.iter().map(|hit| hit.index).collect::<Vec<_>>(),
            vec![0, 1]
        );
    }

    #[test]
    fn no_match_yields_empty() {
        let paths = arena(&["src/main.rs"]);
        assert!(rank(&paths, "zzz").is_empty());
    }

    #[test]
    fn scores_are_sorted_descending() {
        let paths = arena(&["a/b/c.rs", "ab/c.rs", "x/a/b/c.rs"]);
        let ranked = rank(&paths, "abc");
        assert_eq!(ranked.len(), 3);
        assert!(ranked.windows(2).all(|pair| pair[0].score >= pair[1].score));
    }

    #[test]
    fn parallel_agrees_with_sequential() {
        let mut paths = Paths::with_capacity(20_000 * 24, 20_000);
        for index in 0..20_000 {
            paths.push(format!("src/module_{index}/file_{index}.rs").as_bytes());
        }
        let sequential = rank(&paths, "mod1");
        let parallel = rank_parallel(&paths, "mod1");
        assert_eq!(sequential.len(), parallel.len());
        assert_eq!(
            sequential.iter().map(|hit| hit.index).collect::<Vec<_>>(),
            parallel.iter().map(|hit| hit.index).collect::<Vec<_>>()
        );
    }

    #[test]
    fn top_k_keeps_best_scores() {
        let mut paths = Paths::with_capacity(20_000 * 24, 20_000);
        for index in 0..20_000 {
            paths.push(format!("src/module_{index}/file_{index}.rs").as_bytes());
        }
        let full = rank_parallel(&paths, "mod1");
        let top = rank_top_k(&paths, "mod1", 50);
        assert_eq!(top.len(), 50.min(full.len()));
        if full.len() > 50 {
            let floor = top.iter().map(|hit| hit.score).min().unwrap();
            assert!(full[50].score <= floor);
        }
        assert!(top.windows(2).all(|pair| pair[0].score >= pair[1].score));
    }

    #[test]
    fn count_matches_agrees_with_rank() {
        let mut paths = Paths::new();
        for index in 0..2_000 {
            paths.push(format!("src/mod{index}/file.rs").as_bytes());
        }
        for query in ["file", "mod1", "src/mod", "nope", ""] {
            assert_eq!(
                count_matches(&paths, query),
                rank(&paths, query).len(),
                "count disagrees for {query:?}"
            );
        }
    }

    #[test]
    fn mask_rejects_only_candidates_that_cannot_match() {
        let paths = arena(&["src/main.rs", "docs/readme.md", "Makefile", "a/b/c.txt"]);
        for query in ["main", "src", "make", "rs md", "txt", "zz"] {
            let query = Query::parse(query);
            let (need_lo, need_hi) = query.mask();
            for index in 0..paths.len() {
                let bytes = paths.get(index);
                let mask_ok = byte_mask(bytes).0 & need_lo == need_lo
                    && byte_mask(bytes).1 & need_hi == need_hi;
                let matches = score_one(
                    bytes,
                    &query.pattern,
                    &mut Matcher::new(Config::DEFAULT),
                    &mut Vec::new(),
                )
                .is_some();
                assert!(
                    !matches || mask_ok,
                    "mask rejected a real match: {query:?} {bytes:?}"
                );
            }
        }
    }

    /// The prefilter is only allowed to reject what `nucleo` would also reject.
    /// This fuzzes query/path pairs drawn from a real-ish alphabet, including
    /// the matcher syntax characters that make words unfilterable.
    #[test]
    fn prefilter_never_rejects_a_real_match() {
        let alphabet: &[u8] = b"abABc_./-@+~ 019!$'^:";
        let mut paths = Paths::new();
        // Deterministic xorshift so a failure is reproducible.
        let mut state = 0x2545_f491_4f6c_dd1du64;
        let mut next = move || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        for _ in 0..3_000 {
            let len = (next() % 12) as usize + 1;
            let bytes: Vec<u8> = (0..len)
                .map(|_| alphabet[(next() % alphabet.len() as u64) as usize])
                .collect();
            paths.push(&bytes);
        }

        for trial in 0..400 {
            let len = (next() % 5) as usize + 1;
            let qbytes: Vec<u8> = (0..len)
                .map(|_| alphabet[(next() % alphabet.len() as u64) as usize])
                .collect();
            let query = String::from_utf8_lossy(&qbytes).to_string();
            let query = query.trim();
            if query.is_empty() {
                continue;
            }
            let parsed = Query::parse(query);
            let (need_lo, need_hi) = parsed.mask();
            let mut matcher = Matcher::new(Config::DEFAULT);
            for index in 0..paths.len() {
                let bytes = paths.get(index);
                let mask_ok = {
                    let (lo, hi) = byte_mask(bytes);
                    lo & need_lo == need_lo && hi & need_hi == need_hi
                };
                let byte_ok = parsed.may_match(bytes);
                let matches =
                    score_one(bytes, &parsed.pattern, &mut matcher, &mut Vec::new()).is_some();
                assert!(
                    !matches || (mask_ok && byte_ok),
                    "trial {trial}: prefilter rejected {bytes:?} for query {query:?}"
                );
            }
        }
    }

    #[test]
    fn inverted_and_exotic_terms_disable_filtering() {
        assert!(WordPrefilter::new("!main").is_none());
        assert!(WordPrefilter::new("").is_none());
        assert!(WordPrefilter::new("^main").is_some());
        assert!(WordPrefilter::new("main$").is_some());
        // `:` and other non-path bytes are matcher syntax we do not model.
        assert!(WordPrefilter::new("type:file").is_none());
        assert!(WordPrefilter::new("foo=bar").is_none());
    }

    #[test]
    fn case_sensitivity_follows_smart_case() {
        let paths = arena(&["Main.rs", "src/main.rs", "MAIN.rs"]);
        let insensitive = rank(&paths, "main");
        assert_eq!(insensitive.len(), 3);
        let sensitive = rank(&paths, "Main");
        let hits: Vec<Vec<u8>> = sensitive
            .iter()
            .map(|hit| paths.get(hit.index as usize).to_vec())
            .collect();
        assert!(hits.contains(&b"Main.rs".to_vec()), "{hits:?}");
        assert!(!hits.contains(&b"src/main.rs".to_vec()), "{hits:?}");
    }

    #[test]
    fn masks_are_case_folded_and_bit_disjoint() {
        assert_eq!(byte_mask(b"abc"), byte_mask(b"ABC"));
        let (lo, hi) = byte_mask(b"src/main.rs");
        for byte in b"src/main.rs" {
            let bit = mask_bit(*byte);
            assert!(bit < 64, "sample byte {byte} should live in the low word");
            assert_ne!(lo & (1u64 << bit), 0, "byte {byte} missing");
        }
        assert_eq!(hi, 0);
        assert_eq!(byte_mask("日本語".as_bytes()), (0, 0));
    }
}
