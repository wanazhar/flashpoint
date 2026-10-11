//! Path ranking built on `nucleo-matcher` (the Smith-Waterman matcher from Helix).

use std::cmp::Reverse;
use std::collections::BinaryHeap;
use std::time::Instant;

use nucleo_matcher::pattern::{CaseMatching, Normalization, Pattern};
use nucleo_matcher::{Config, Matcher, Utf32Str};
use rayon::prelude::*;

use crate::paths::PathSource;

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
        return (0..source.len() as u32)
            .map(|index| Ranked { index, score: 0 })
            .collect();
    }
    // Explicitly type the no-op path for callers that pass closures.
    let pattern = Pattern::parse(query, CaseMatching::Smart, Normalization::Smart);
    let mut out = Vec::new();
    scan(source, &pattern, query, 0, source.len(), &mut out, &boost);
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

    let pattern = Pattern::parse(query, CaseMatching::Smart, Normalization::Smart);
    let chunk = len
        .div_ceil(rayon::current_num_threads().max(1) * CHUNKS_PER_WORKER)
        .max(1024);
    let ranges: Vec<(usize, usize)> = (0..len)
        .step_by(chunk)
        .map(|start| (start, (start + chunk).min(len)))
        .collect();

    let started = Instant::now();
    let mut out: Vec<Ranked> = ranges
        .into_par_iter()
        .map(|(start, end)| {
            let mut partial = Vec::new();
            scan(source, &pattern, query, start, end, &mut partial, &boost);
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
    if std::env::var_os("FF_TIMING").is_some() {
        eprintln!("ff rank: {label}: {:.1?}", started.elapsed());
    }
}

fn scan<S: PathSource, F>(
    source: &S,
    pattern: &Pattern,
    query: &str,
    start: usize,
    end: usize,
    out: &mut Vec<Ranked>,
    boost: &F,
) where
    F: Sync + Fn(usize) -> u32,
{
    let prefilter = Prefilter::new(query);
    let mut matcher = Matcher::new(Config::DEFAULT);
    let mut char_buf = Vec::new();
    for index in start..end {
        let bytes = source.get(index);
        if !prefilter.may_match(bytes) {
            continue;
        }
        if let Some(mut score) = score_one(bytes, pattern, &mut matcher, &mut char_buf) {
            let extra = boost(index);
            if extra != 0 {
                score = score.saturating_add(extra);
            }
            out.push(Ranked {
                index: index as u32,
                score,
            });
        }
    }
}

/// Word-level necessary check for subsequence fuzzy matching.
struct WordPrefilter {
    distinct_bytes: Vec<u8>,
    query_bytes: Vec<u8>,
    insensitive: bool,
    is_ascii: bool,
}

impl WordPrefilter {
    fn new(raw: &str) -> Option<Self> {
        let mut word = raw;
        // Inverted terms (!foo) cannot be used as positive filters
        if word.starts_with('!') {
            return None;
        }
        if word.starts_with('^') || word.starts_with('\'') {
            word = &word[1..];
        }
        if word.ends_with('$') {
            word = &word[..word.len() - 1];
        }
        if word.is_empty() {
            return None;
        }

        let is_ascii = word.is_ascii();
        let insensitive = word.bytes().all(|b| !b.is_ascii_uppercase());
        let mut distinct: Vec<u8> = word.bytes().filter(|b| b.is_ascii()).collect();
        if insensitive {
            for b in &mut distinct {
                *b = b.to_ascii_lowercase();
            }
        }
        let query_bytes: Vec<u8> = if insensitive {
            word.bytes().map(|b| b.to_ascii_lowercase()).collect()
        } else {
            word.bytes().collect()
        };
        distinct.sort_unstable();
        distinct.dedup();
        Some(Self {
            distinct_bytes: distinct,
            query_bytes,
            insensitive,
            is_ascii,
        })
    }

    #[inline]
    fn may_match(&self, path: &[u8]) -> bool {
        if self.distinct_bytes.is_empty() {
            return true;
        }
        if self.insensitive {
            for &needle in &self.distinct_bytes {
                let upper = needle.to_ascii_uppercase();
                if memchr::memchr2(needle, upper, path).is_none() {
                    return false;
                }
            }
            if self.is_ascii && self.query_bytes.len() > 1 {
                let mut q_idx = 0;
                let q_len = self.query_bytes.len();
                let q_slice = &self.query_bytes;
                for &b in path {
                    if b.to_ascii_lowercase() == q_slice[q_idx] {
                        q_idx += 1;
                        if q_idx == q_len {
                            return true;
                        }
                    }
                }
                return false;
            }
            true
        } else {
            for &needle in &self.distinct_bytes {
                if memchr::memchr(needle, path).is_none() {
                    return false;
                }
            }
            if self.is_ascii && self.query_bytes.len() > 1 {
                let mut q_idx = 0;
                let q_len = self.query_bytes.len();
                let q_slice = &self.query_bytes;
                for &b in path {
                    let q = q_slice[q_idx];
                    let matched = if q.is_ascii_uppercase() {
                        b == q
                    } else {
                        b.to_ascii_lowercase() == q
                    };
                    if matched {
                        q_idx += 1;
                        if q_idx == q_len {
                            return true;
                        }
                    }
                }
                return false;
            }
            true
        }
    }
}

/// Cheap necessary check for subsequence fuzzy matching: every distinct ASCII
/// query byte must appear in the path (case-folded under smart-case), and
/// each query word must be a subsequence of the path.
struct Prefilter {
    words: Vec<WordPrefilter>,
}

impl Prefilter {
    fn new(query: &str) -> Self {
        let words = query
            .split_whitespace()
            .filter_map(WordPrefilter::new)
            .collect();
        Self { words }
    }

    #[inline]
    fn may_match(&self, path: &[u8]) -> bool {
        self.words.iter().all(|w| w.may_match(path))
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
        let n = source.len().min(k);
        return (0..n as u32)
            .map(|index| Ranked { index, score: 0 })
            .collect();
    }
    if source.len() < PARALLEL_MIN {
        let mut out = rank_with_boost(source, query, boost);
        out.truncate(k);
        return out;
    }

    let pattern = Pattern::parse(query, CaseMatching::Smart, Normalization::Smart);
    let chunk = source
        .len()
        .div_ceil(rayon::current_num_threads().max(1) * CHUNKS_PER_WORKER)
        .max(1024);
    let ranges: Vec<(usize, usize)> = (0..source.len())
        .step_by(chunk)
        .map(|start| (start, (start + chunk).min(source.len())))
        .collect();

    let heap: BinaryHeap<Reverse<HeapEntry>> = ranges
        .into_par_iter()
        .map(|(start, end)| {
            let prefilter = Prefilter::new(query);
            let mut matcher = Matcher::new(Config::DEFAULT);
            let mut char_buf = Vec::new();
            let mut local: BinaryHeap<Reverse<HeapEntry>> = BinaryHeap::new();
            for index in start..end {
                let bytes = source.get(index);
                if !prefilter.may_match(bytes) {
                    continue;
                }
                if let Some(mut score) = score_one(bytes, &pattern, &mut matcher, &mut char_buf) {
                    let extra = boost(index);
                    if extra != 0 {
                        score = score.saturating_add(extra);
                    }
                    push_topk(
                        &mut local,
                        k,
                        HeapEntry {
                            score,
                            index: index as u32,
                        },
                    );
                }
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
        return ids
            .iter()
            .map(|&index| Ranked { index, score: 0 })
            .collect();
    }

    let pattern = Pattern::parse(query, CaseMatching::Smart, Normalization::Smart);
    let prefilter = Prefilter::new(query);
    let parallel = ids.len() >= PARALLEL_MIN;
    let mut out: Vec<Ranked> = if parallel {
        let chunk = ids
            .len()
            .div_ceil(rayon::current_num_threads().max(1) * CHUNKS_PER_WORKER)
            .max(1024);
        ids.par_chunks(chunk)
            .flat_map_iter(|chunk| {
                let mut matcher = Matcher::new(Config::DEFAULT);
                let mut char_buf = Vec::new();
                let mut local = Vec::new();
                for &index in chunk {
                    let bytes = source.get(index as usize);
                    if !prefilter.may_match(bytes) {
                        continue;
                    }
                    if let Some(mut score) = score_one(bytes, &pattern, &mut matcher, &mut char_buf) {
                        let extra = boost(index as usize);
                        if extra != 0 {
                            score = score.saturating_add(extra);
                        }
                        local.push(Ranked { index, score });
                    }
                }
                local
            })
            .collect()
    } else {
        let mut matcher = Matcher::new(Config::DEFAULT);
        let mut char_buf = Vec::new();
        let mut local = Vec::new();
        for &index in ids {
            let bytes = source.get(index as usize);
            if !prefilter.may_match(bytes) {
                continue;
            }
            if let Some(mut score) = score_one(bytes, &pattern, &mut matcher, &mut char_buf) {
                let extra = boost(index as usize);
                if extra != 0 {
                    score = score.saturating_add(extra);
                }
                local.push(Ranked { index, score });
            }
        }
        local
    };

    sort(&mut out, source, parallel);
    out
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
                source.get(a.index as usize).cmp(source.get(b.index as usize))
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
        assert!(hits.iter().any(|hit| hit == b"target/debug/main"), "{hits:?}");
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
}
