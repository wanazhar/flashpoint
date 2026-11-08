//! Frecency tracking (frequency + recency) for boosting relevant files.
//!
//! Stores access history per root under `$XDG_CACHE_HOME/fpt/<hash>/frecency.bin`
//! (or `<root>/.ff/frecency.bin`). Files selected by the user or accessed by tools
//! receive a decaying score boost on subsequent searches.

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

const MAGIC: &[u8; 8] = b"FFFREC01";
const VERSION: u16 = 1;
const HEADER_LEN: usize = 16;
const RECORD_LEN: usize = 20; // u64 hash + u32 count + i64 last_time

fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// FNV-1a 64-bit hash of a path slice.
pub fn hash_path(path: &[u8]) -> u64 {
    let mut h = 0xcbf29ce484222325u64;
    for &b in path {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3u64);
    }
    h
}

/// In-memory frecency database for a project root.
#[derive(Debug, Default, Clone)]
pub struct FrecencyStore {
    records: HashMap<u64, (u32, i64)>, // hash -> (count, timestamp)
}

impl FrecencyStore {
    /// Load frecency database for `root`, or create an empty one if absent or corrupt.
    pub fn load_for(root: &Path) -> Self {
        let Ok(cache_dir) = crate::index::cache_dir_for(root) else {
            return Self::default();
        };
        let file_path = cache_dir.join("frecency.bin");
        Self::load_from_file(&file_path).unwrap_or_default()
    }

    pub fn load_from_file(file: &Path) -> io::Result<Self> {
        let mut data = Vec::new();
        File::open(file)?.read_to_end(&mut data)?;
        if data.len() < HEADER_LEN || &data[..8] != MAGIC {
            return Err(io::Error::other("invalid frecency file"));
        }
        let count = u32::from_le_bytes(data[10..14].try_into().unwrap()) as usize;
        let mut records = HashMap::with_capacity(count);
        let mut at = HEADER_LEN;
        while at + RECORD_LEN <= data.len() {
            let hash = u64::from_le_bytes(data[at..at + 8].try_into().unwrap());
            let access_count = u32::from_le_bytes(data[at + 8..at + 12].try_into().unwrap());
            let last_time = i64::from_le_bytes(data[at + 12..at + 20].try_into().unwrap());
            records.insert(hash, (access_count, last_time));
            at += RECORD_LEN;
        }
        Ok(Self { records })
    }

    /// Save to atomic temporary file and rename.
    pub fn save_for(&self, root: &Path) -> io::Result<()> {
        let cache_dir = crate::index::cache_dir_for(root)?;
        fs::create_dir_all(&cache_dir)?;
        let dest = cache_dir.join("frecency.bin");
        let tmp = dest.with_extension("tmp");
        {
            let mut file = File::create(&tmp)?;
            let mut header = [0u8; HEADER_LEN];
            header[..8].copy_from_slice(MAGIC);
            header[8..10].copy_from_slice(&VERSION.to_le_bytes());
            header[10..14].copy_from_slice(&(self.records.len() as u32).to_le_bytes());
            file.write_all(&header)?;

            let mut buf = Vec::with_capacity(self.records.len() * RECORD_LEN);
            for (&hash, &(count, ts)) in &self.records {
                buf.extend_from_slice(&hash.to_le_bytes());
                buf.extend_from_slice(&count.to_le_bytes());
                buf.extend_from_slice(&ts.to_le_bytes());
            }
            file.write_all(&buf)?;
        }
        fs::rename(&tmp, dest)?;
        Ok(())
    }

    /// True when no access has been recorded for this root.
    pub fn is_empty(&self) -> bool {
        self.records.is_empty()
    }

    /// Record an access to `path`, updating access count and timestamp.
    pub fn record_access(&mut self, path: &[u8]) {
        let hash = hash_path(path);
        let now = now_secs();
        let entry = self.records.entry(hash).or_insert((0, now));
        entry.0 = entry.0.saturating_add(1);
        entry.1 = now;
    }

    /// Calculate score boost for `path` based on access frequency and recency.
    /// Returns a bonus between 0 and 250.
    pub fn boost(&self, path: &[u8]) -> u32 {
        let hash = hash_path(path);
        let Some(&(count, last_time)) = self.records.get(&hash) else {
            return 0;
        };
        let now = now_secs();
        let age_secs = now.saturating_sub(last_time);

        // Standard decay weights:
        // < 4 hours: 100%
        // < 24 hours: 80%
        // < 3 days: 60%
        // < 7 days: 40%
        // older: 20%
        let weight = if age_secs < 4 * 3600 {
            100
        } else if age_secs < 24 * 3600 {
            80
        } else if age_secs < 3 * 86400 {
            60
        } else if age_secs < 7 * 86400 {
            40
        } else {
            20
        };

        let raw = (count as u64 * weight) / 5;
        raw.min(250) as u32
    }
}

/// Convenience function to record an access for `rel_path` in `root`.
pub fn record(root: &Path, rel_path: &[u8]) {
    let mut store = FrecencyStore::load_for(root);
    store.record_access(rel_path);
    let _ = store.save_for(root);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn record_and_boost_decay() {
        let mut store = FrecencyStore::default();
        let path = b"src/main.rs";
        assert_eq!(store.boost(path), 0);

        store.record_access(path);
        let boost1 = store.boost(path);
        assert!(boost1 > 0);

        store.record_access(path);
        let boost2 = store.boost(path);
        assert!(boost2 > boost1);
    }
}
