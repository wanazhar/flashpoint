//! Contiguous storage for batches of paths.

/// Read-only view over a batch of paths.
///
/// Implementors must be safe to share across threads; the matcher relies on
/// this to scan candidates in parallel.
pub trait PathSource: Sync {
    fn len(&self) -> usize;
    fn get(&self, index: usize) -> &[u8];
    fn is_empty(&self) -> bool {
        self.len() == 0
    }
    /// True when tie-breaking equal scores on candidate index produces the
    /// desired output order: the source is already path-sorted (index), or
    /// input order is the tie-break rule (stdin lists, like fzf). When false,
    /// the matcher compares path bytes instead.
    fn index_tie_break(&self) -> bool {
        false
    }
    /// Optional compact byte-presence masks, `MASK_WORDS` words per candidate,
    /// laid out back to back. The matcher uses them to reject a candidate with
    /// two register compares instead of a `memchr` per query byte.
    ///
    /// Implementations must return a slice of exactly
    /// `len() * MASK_WORDS * size_of::<u64>()` bytes.
    fn masks(&self) -> Option<&[u64]> {
        None
    }
}

/// Words of mask per candidate in [`PathSource::masks`].
pub const MASK_WORDS: usize = 2;

/// Reinterpret a byte range as `u64` words.
///
/// # Safety
/// The caller must have validated that `bytes` is 8-byte aligned, lies inside
/// the mapping it came from, and was written from `u64` values in native
/// little-endian order. Every index/content section that calls this goes
/// through `validate()` first, which checks alignment and bounds.
pub(crate) unsafe fn u64_words(bytes: &[u8]) -> &[u64] {
    debug_assert_eq!(
        bytes.len() % 8,
        0,
        "u64 section must be a whole number of words"
    );
    debug_assert_eq!(
        bytes.as_ptr() as usize % std::mem::align_of::<u64>(),
        0,
        "u64 section must be 8-byte aligned"
    );
    // SAFETY: caller guarantees alignment, bounds, and initialisation.
    unsafe { std::slice::from_raw_parts(bytes.as_ptr() as *const u64, bytes.len() / 8) }
}

/// Reinterpret `u32` words as bytes.
///
/// # Safety
/// The caller must ensure every word is initialised and written to the same
/// buffer before the resulting slice is read.
pub(crate) unsafe fn u32_bytes(values: &[u32]) -> &[u8] {
    // SAFETY: caller guarantees every word is initialised.
    unsafe { std::slice::from_raw_parts(values.as_ptr() as *const u8, values.len() * 4) }
}

/// A batch of paths stored as one concatenated byte buffer plus span
/// records. Zero per-path allocations in the byte buffer, so a 1M-path list
/// costs one buffer plus a small per-path span table — the input format the
/// walker, matcher, and index all share.
#[derive(Debug, Default)]
pub struct Paths {
    buf: Vec<u8>,
    /// `(offset, len)` spans for incrementally built arenas (push/extend).
    spans: Vec<(u32, u32)>,
    /// Byte-end of each line when built via `from_lines`; the offset is
    /// implied by the previous entry's end, so one u32 per line is stored —
    /// half the span memory of the packed-tuple layout on big stdin lists.
    ends: Vec<u32>,
    index_ties: bool,
}

impl Paths {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_capacity(bytes: usize, paths: usize) -> Self {
        Self {
            buf: Vec::with_capacity(bytes),
            spans: Vec::with_capacity(paths),
            ends: Vec::new(),
            index_ties: false,
        }
    }

    /// Build from a newline-separated buffer, taking ownership of it: spans
    /// point into the original buffer, so no bytes are copied. Trailing `\r`
    /// and empty lines are dropped. Equal scores keep input order, matching
    /// fzf's `--filter` behaviour.
    ///
    /// The result does not support `push`/`extend` — those require the finer
    /// `(offset, len)` layout — but it packs one u32 per line instead of two,
    /// which cuts the matcher's hot-path span memory roughly in half on
    /// million-line stdin lists.
    //
    pub fn from_lines(data: Vec<u8>) -> Self {
        if data.is_empty() {
            return Self::default();
        }
        let len = data.len();
        if len >= 128 * 1024 {
            use rayon::prelude::*;
            let num_threads = rayon::current_num_threads().max(1);
            if num_threads > 1 {
                let chunk_size = len / num_threads;
                let mut boundaries = Vec::with_capacity(num_threads + 1);
                boundaries.push(0);
                for i in 1..num_threads {
                    let approx = i * chunk_size;
                    let boundary = memchr::memchr(b'\n', &data[approx..])
                        .map(|pos| approx + pos + 1)
                        .unwrap_or(len);
                    if boundary < len && !boundaries.contains(&boundary) {
                        boundaries.push(boundary);
                    }
                }
                boundaries.push(len);
                boundaries.sort_unstable();
                boundaries.dedup();

                let spans_chunks: Vec<Vec<(u32, u32)>> = boundaries
                    .windows(2)
                    .collect::<Vec<_>>()
                    .into_par_iter()
                    .map(|w| {
                        let chunk_start = w[0];
                        let chunk_end = w[1];
                        let slice = &data[chunk_start..chunk_end];
                        let mut local = Vec::with_capacity(slice.len() / 32);
                        let mut start = chunk_start;
                        for newline in memchr::memchr_iter(b'\n', slice) {
                            let abs_newline = chunk_start + newline;
                            push_line_spans(&mut local, &data, start, abs_newline);
                            start = abs_newline + 1;
                        }
                        push_line_spans(&mut local, &data, start, chunk_end);
                        local
                    })
                    .collect();

                let total_spans: usize = spans_chunks.iter().map(|c| c.len()).sum();
                let mut spans = Vec::with_capacity(total_spans);
                for chunk in spans_chunks {
                    spans.extend(chunk);
                }
                return Self::from_spans(data, spans);
            }
        }

        let mut spans = Vec::with_capacity(len / 32);
        let mut start = 0;
        for newline in memchr::memchr_iter(b'\n', &data) {
            push_line_spans(&mut spans, &data, start, newline);
            start = newline + 1;
        }
        push_line_spans(&mut spans, &data, start, len);
        Self::from_spans(data, spans)
    }

    /// Assemble a `Paths` over `data` from explicit `(offset, len)` spans.
    /// When the spans already tile the buffer end-to-end (no skipped bytes —
    /// the common case: no blank/CRLF-only lines), the arena is kept in place
    /// and only the packed-end table is built; otherwise spans are compacted
    /// into a fresh arena so the packed layout stays contiguous.
    fn from_spans(data: Vec<u8>, spans: Vec<(u32, u32)>) -> Self {
        // Detect perfect tiling: offset == previous end, len == span bytes.
        let tiles = {
            let mut cursor = 0u32;
            let mut ok = true;
            for &(offset, len) in &spans {
                if offset != cursor {
                    ok = false;
                    break;
                }
                cursor = cursor.wrapping_add(len);
            }
            ok && cursor as usize == data.len()
        };
        if tiles {
            // In-place: buf IS the original data, ends derive from spans.
            let mut ends = Vec::with_capacity(spans.len());
            let mut cursor = 0u32;
            for &(_, len) in &spans {
                cursor += len;
                ends.push(cursor);
            }
            return Self {
                buf: data,
                spans: Vec::new(),
                ends,
                index_ties: true,
            };
        }
        let mut buf = Vec::with_capacity(data.len());
        let mut ends = Vec::with_capacity(spans.len());
        for (offset, len) in &spans {
            let offset = *offset as usize;
            let len = *len as usize;
            buf.extend_from_slice(&data[offset..offset + len]);
            ends.push(buf.len() as u32);
        }
        Self {
            buf,
            spans: Vec::new(),
            ends,
            index_ties: true,
        }
    }

    /// Append a path, returning its index.
    pub fn push(&mut self, path: &[u8]) -> u32 {
        let start = self.buf.len() as u32;
        self.buf.extend_from_slice(path);
        self.spans.push((start, path.len() as u32));
        (self.spans.len() - 1) as u32
    }

    /// Extend this Paths collection with another.
    ///
    /// # Panics
    /// Panics in debug builds if `other` was built by [`Paths::from_lines`],
    /// whose packed-end layout has no spans to copy. Internal callers always
    /// pass push-built arenas.
    pub fn extend(&mut self, other: Paths) {
        debug_assert!(
            other.spans.is_empty() || other.ends.is_empty(),
            "extend() requires a push-built arena"
        );
        let base_offset = self.buf.len() as u32;
        self.buf.extend_from_slice(&other.buf);
        self.spans.reserve(other.spans.len());
        for (off, len) in other.spans {
            self.spans.push((base_offset + off, len));
        }
    }

    pub fn get(&self, index: usize) -> &[u8] {
        let (start, end) = self.range(index);
        &self.buf[start..end]
    }

    /// Byte range of path `index` in the arena.
    #[inline]
    fn range(&self, index: usize) -> (usize, usize) {
        if !self.ends.is_empty() {
            let start = if index == 0 {
                0
            } else {
                self.ends[index - 1] as usize
            };
            return (start, self.ends[index] as usize);
        }
        let (start, len) = self.spans[index];
        (start as usize, start as usize + len as usize)
    }

    pub fn len(&self) -> usize {
        if self.ends.is_empty() {
            self.spans.len()
        } else {
            self.ends.len()
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn total_bytes(&self) -> usize {
        self.buf.len()
    }

    /// Raw concatenated path bytes.
    pub fn arena(&self) -> &[u8] {
        &self.buf
    }

    /// Raw `(offset, len)` span of a path.
    pub fn span(&self, index: usize) -> (u32, u32) {
        let (start, end) = self.range(index);
        (start as u32, (end - start) as u32)
    }
}

impl PathSource for Paths {
    fn len(&self) -> usize {
        Paths::len(self)
    }

    fn get(&self, index: usize) -> &[u8] {
        Paths::get(self, index)
    }

    fn index_tie_break(&self) -> bool {
        self.index_ties
    }
}

/// A candidate source that is either an in-memory arena or a mapped index.
pub enum Source<'a> {
    Index(&'a crate::index::Index),
    Paths(&'a Paths),
}

impl PathSource for Source<'_> {
    fn len(&self) -> usize {
        match self {
            Source::Index(index) => index.len(),
            Source::Paths(paths) => paths.len(),
        }
    }

    fn get(&self, index: usize) -> &[u8] {
        match self {
            Source::Index(source) => source.get(index),
            Source::Paths(paths) => paths.get(index),
        }
    }

    fn index_tie_break(&self) -> bool {
        match self {
            Source::Index(source) => source.index_tie_break(),
            Source::Paths(paths) => paths.index_tie_break(),
        }
    }

    fn masks(&self) -> Option<&[u64]> {
        match self {
            Source::Index(source) => source.masks(),
            Source::Paths(_) => None,
        }
    }
}

fn push_line_spans(spans: &mut Vec<(u32, u32)>, data: &[u8], start: usize, mut end: usize) {
    if end > start && data[end - 1] == b'\r' {
        end -= 1;
    }
    if end > start {
        spans.push((start as u32, (end - start) as u32));
    }
}

/// Owned path source for the TUI/daemon: keeps an mmap'd index mapped, or
/// holds an in-memory arena. Never copies the index arena into RAM.
pub enum OwnedSource {
    Index(crate::index::Index),
    Paths(Paths),
}

impl OwnedSource {
    pub fn from_index(index: crate::index::Index) -> Self {
        Self::Index(index)
    }

    pub fn from_paths(paths: Paths) -> Self {
        Self::Paths(paths)
    }
}

impl PathSource for OwnedSource {
    fn len(&self) -> usize {
        match self {
            Self::Index(index) => index.len(),
            Self::Paths(paths) => paths.len(),
        }
    }

    fn get(&self, index: usize) -> &[u8] {
        match self {
            Self::Index(source) => source.get(index),
            Self::Paths(paths) => paths.get(index),
        }
    }

    fn index_tie_break(&self) -> bool {
        match self {
            Self::Index(source) => source.index_tie_break(),
            Self::Paths(paths) => paths.index_tie_break(),
        }
    }

    fn masks(&self) -> Option<&[u64]> {
        match self {
            Self::Index(source) => source.masks(),
            Self::Paths(_) => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn push_get_roundtrip() {
        let mut paths = Paths::new();
        assert_eq!(paths.push(b"src/main.rs"), 0);
        assert_eq!(paths.push(b"docs/readme.md"), 1);
        assert_eq!(paths.push(b""), 2);
        assert_eq!(paths.len(), 3);
        assert_eq!(paths.get(0), b"src/main.rs");
        assert_eq!(paths.get(1), b"docs/readme.md");
        assert_eq!(paths.get(2), b"");
        assert_eq!(paths.total_bytes(), 25);
    }

    #[test]
    fn from_lines_splits_and_trims() {
        let data = b"a/b.rs\r\n\nc.rs\nd\n".to_vec();
        let paths = Paths::from_lines(data);
        assert_eq!(paths.len(), 3);
        assert_eq!(paths.get(0), b"a/b.rs");
        assert_eq!(paths.get(1), b"c.rs");
        assert_eq!(paths.get(2), b"d");
    }
}
