//! Incremental search sessions: query extension refines the previous result
//! set, and backspace restores prior results in O(1).

use crate::matcher::{
    Ranked, rank_ids_with_boost, rank_parallel, rank_parallel_with_boost, rank_top_k,
    rank_top_k_with_boost,
};
use crate::paths::PathSource;

pub struct Session<'a, S: PathSource>
where
    S: PathSource,
{
    source: &'a S,
    /// When set, ranking keeps only this many hits (interactive TUI). Refinement
    /// from a truncated set falls back to a full scan so correctness is kept.
    limit: Option<usize>,
    history: Vec<(String, Vec<Ranked>, bool)>,
    /// Optional frecency-style boost applied to scores while ranking.
    boost: Option<Box<dyn Fn(usize) -> u32 + Send + Sync>>,
}

impl<'a, S: PathSource> Session<'a, S> {
    pub fn new(source: &'a S) -> Self {
        Self {
            source,
            limit: None,
            history: Vec::new(),
            boost: None,
        }
    }

    /// Interactive session that only retains the top `limit` matches.
    pub fn with_limit(source: &'a S, limit: usize) -> Self {
        Self {
            source,
            limit: Some(limit),
            history: Vec::new(),
            boost: None,
        }
    }

    /// Attach a frecency-style boost; called once before queries run.
    pub fn set_boost<F: Fn(usize) -> u32 + Send + Sync + 'static>(&mut self, boost: F) {
        self.boost = Some(Box::new(boost));
    }

    pub fn query(&self) -> &str {
        self.history
            .last()
            .map(|(query, _, _)| query.as_str())
            .unwrap_or("")
    }

    pub fn results(&self) -> &[Ranked] {
        self.history
            .last()
            .map(|(_, results, _)| results.as_slice())
            .unwrap_or(&[])
    }

    fn truncated(&self) -> bool {
        self.history
            .last()
            .map(|(_, _, truncated)| *truncated)
            .unwrap_or(false)
    }

    /// Set the query, reusing previous work where possible, and return the new
    /// ranked results.
    pub fn set_query(&mut self, query: &str) -> &[Ranked] {
        let current = self.query().to_string();
        if query == current && !self.history.is_empty() {
            return self.results();
        }

        if query.is_empty() {
            // The boost is normally moved out below; the empty-query path is
            // the one users see first (the TUI opens on it), so frecency must
            // apply here too.
            let ranked = match (self.boost.as_deref(), self.limit) {
                (Some(boost), Some(k)) => rank_top_k_with_boost(self.source, "", k, boost),
                (Some(boost), None) => rank_parallel_with_boost(self.source, "", boost),
                (None, Some(k)) => rank_top_k(self.source, "", k),
                (None, None) => rank_parallel(self.source, ""),
            };
            let truncated = self.limit.is_some_and(|k| ranked.len() >= k);
            self.history.clear();
            self.history.push((String::new(), ranked, truncated));
            return self.results();
        }

        // Take the boost out of `self` first so ranking can mutate freely,
        // then call the ranking path with the owned closure.
        let owned_boost = self.boost.take();
        match owned_boost.as_deref() {
            Some(boost) => {
                self.set_query_boosted(query, boost);
            }
            None => {
                let noop: fn(usize) -> u32 = |_| 0;
                self.set_query_boosted(query, &noop);
            }
        }
        self.boost = owned_boost;
        self.results()
    }

    fn set_query_boosted(
        &mut self,
        query: &str,
        boost: &(dyn Fn(usize) -> u32 + Send + Sync),
    ) -> &[Ranked] {
        let current = self.query().to_string();
        if query == current && !self.history.is_empty() {
            return self.results();
        }

        let can_refine = !self.history.is_empty()
            && !self.truncated()
            && query.len() > current.len()
            && query.starts_with(&current);

        if can_refine {
            let ids: Vec<u32> = self.results().iter().map(|hit| hit.index).collect();
            let mut ranked = rank_ids_with_boost(self.source, query, &ids, boost);
            let truncated = if let Some(k) = self.limit {
                if ranked.len() > k {
                    ranked.truncate(k);
                    true
                } else {
                    false
                }
            } else {
                false
            };
            self.history.push((query.to_string(), ranked, truncated));
            return self.results();
        }

        if let Some(position) = self
            .history
            .iter()
            .rposition(|(known, _, _)| known == query)
        {
            self.history.truncate(position + 1);
            return self.results();
        }

        // Unrelated edit (or refine from a truncated set): full scan.
        self.history.clear();
        let ranked = match self.limit {
            Some(k) => rank_top_k_with_boost(self.source, query, k, boost),
            None => rank_parallel_with_boost(self.source, query, boost),
        };
        let truncated = self.limit.is_some_and(|k| ranked.len() >= k);
        self.history.push((query.to_string(), ranked, truncated));
        self.results()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::matcher::rank;
    use crate::paths::Paths;

    fn arena(items: &[&str]) -> Paths {
        let mut paths = Paths::new();
        for item in items {
            paths.push(item.as_bytes());
        }
        paths
    }

    #[test]
    fn refinement_matches_full_scan() {
        let paths = arena(&[
            "src/main.rs",
            "src/index.rs",
            "docs/manual.txt",
            "target/debug/main",
        ]);
        let mut session = Session::new(&paths);
        for query in ["i", "in", "ind", "inde", "index"] {
            let via_session: Vec<u32> = session
                .set_query(query)
                .iter()
                .map(|hit| hit.index)
                .collect();
            let via_full: Vec<u32> = rank(&paths, query).iter().map(|hit| hit.index).collect();
            assert_eq!(via_session, via_full, "query {query:?}");
        }
    }

    #[test]
    fn backspace_restores_previous_results() {
        let paths = arena(&["src/main.rs", "src/index.rs", "docs/manual.txt"]);
        let mut session = Session::new(&paths);
        let expected: Vec<u32> = session
            .set_query("in")
            .iter()
            .map(|hit| hit.index)
            .collect();
        session.set_query("ind");
        let restored: Vec<u32> = session
            .set_query("in")
            .iter()
            .map(|hit| hit.index)
            .collect();
        assert_eq!(restored, expected);
    }

    #[test]
    fn empty_query_lists_everything() {
        let paths = arena(&["a", "b", "c"]);
        let mut session = Session::new(&paths);
        let empty_results = session.set_query("");
        assert_eq!(empty_results.len(), 3, "empty first");
        let b = session.set_query("b");
        assert_eq!(b.len(), 1, "b");
        let empty2 = session.set_query("");
        assert_eq!(empty2.len(), 3, "empty second");
    }

    #[test]
    fn empty_query_applies_the_boost() {
        let paths = arena(&["a.rs", "b.rs", "c.rs"]);
        let mut session = Session::with_limit(&paths, 2);
        session.set_boost(|index| if index == 2 { 50 } else { 0 });
        let hits = session.set_query("");
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].index, 2, "the boosted path should come first");
    }

    #[test]
    fn limited_session_caps_results() {
        let paths = arena(&["a", "ab", "abc", "abcd", "b"]);
        let mut session = Session::with_limit(&paths, 2);
        let hits = session.set_query("a");
        assert_eq!(hits.len(), 2);
    }
}
