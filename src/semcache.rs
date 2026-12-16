// Copyright (c) 2026 Alireza Mohammadi Sani (@vyrxroot). All rights reserved.
// NEXOROUTE Source-Available License v1.0 — see LICENSE. No redistribution.
//! Semantic cache: embedding-free similarity cache. Requests are
//! fingerprinted by their normalized token set; a cached response is
//! reused when the Jaccard similarity of token sets exceeds the
//! configured threshold. Bounded by entry count and total bytes.

use crate::util::fnv1a;
use std::collections::HashSet;

pub struct SemEntry {
    pub tokens: HashSet<u64>,
    pub body: String,
    pub model: String,
    pub inserted_ms: u64,
    pub hits: u64,
}

pub struct SemanticCache {
    entries: Vec<SemEntry>,
    max_entries: usize,
    max_bytes: usize,
    total_bytes: usize,
    threshold: f64,
}

impl SemanticCache {
    pub fn new(max_entries: usize, threshold: f64, max_bytes: usize) -> Self {
        SemanticCache {
            entries: Vec::new(),
            max_entries: max_entries.max(1),
            max_bytes: max_bytes.max(4096),
            total_bytes: 0,
            threshold: threshold.clamp(0.5, 1.0),
        }
    }

    /// Tokenize text into a set of hashed word tokens (lowercased,
    /// punctuation stripped). Stopwords are kept — similarity is about
    /// the whole prompt shape.
    pub fn fingerprint(text: &str) -> HashSet<u64> {
        let mut set = HashSet::new();
        let lower = text.to_lowercase();
        for word in lower.split(|c: char| !c.is_alphanumeric() && c != '_') {
            if word.len() >= 2 {
                set.insert(fnv1a(word.as_bytes(), 0));
            }
        }
        set
    }

    fn jaccard(a: &HashSet<u64>, b: &HashSet<u64>) -> f64 {
        if a.is_empty() && b.is_empty() {
            return 1.0;
        }
        if a.is_empty() || b.is_empty() {
            return 0.0;
        }
        let (small, big) = if a.len() <= b.len() { (a, b) } else { (b, a) };
        let inter = small.iter().filter(|t| big.contains(t)).count() as f64;
        let union = (a.len() + b.len()) as f64 - inter;
        if union <= 0.0 { 0.0 } else { inter / union }
    }

    /// Look up a similar cached response for (model, text).
    pub fn get(&mut self, model: &str, text: &str) -> Option<String> {
        let fp = Self::fingerprint(text);
        if fp.is_empty() {
            return None;
        }
        let mut best: Option<usize> = None;
        let mut best_sim = self.threshold;
        for (i, e) in self.entries.iter().enumerate() {
            if e.model != model {
                continue;
            }
            let sim = Self::jaccard(&fp, &e.tokens);
            if sim >= best_sim {
                best_sim = sim;
                best = Some(i);
            }
        }
        best.map(|i| {
            self.entries[i].hits += 1;
            self.entries[i].body.clone()
        })
    }

    pub fn put(&mut self, model: &str, text: &str, body: String) {
        let fp = Self::fingerprint(text);
        if fp.is_empty() || body.is_empty() {
            return;
        }
        let size = body.len() + fp.len() * 8 + 64;
        // evict oldest (least recently inserted) until within budget
        while (self.entries.len() >= self.max_entries || self.total_bytes + size > self.max_bytes)
            && !self.entries.is_empty()
        {
            let old = self.entries.remove(0);
            self.total_bytes = self.total_bytes.saturating_sub(old.body.len() + old.tokens.len() * 8 + 64);
        }
        if size > self.max_bytes {
            return;
        }
        self.total_bytes += size;
        self.entries.push(SemEntry {
            tokens: fp,
            body,
            model: model.to_string(),
            inserted_ms: crate::util::now_ms(),
            hits: 0,
        });
    }

    pub fn stats(&self) -> (usize, usize) {
        (self.entries.len(), self.total_bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn similar_hit() {
        let mut c = SemanticCache::new(16, 0.6, 1_000_000);
        c.put("smart", "how do I sort a list in python please", "sorted answer".into());
        let hit = c.get("smart", "how do I sort a list in python please tell me");
        assert_eq!(hit.as_deref(), Some("sorted answer"));
    }

    #[test]
    fn dissimilar_miss() {
        let mut c = SemanticCache::new(16, 0.6, 1_000_000);
        c.put("smart", "how do I sort a list in python please", "sorted answer".into());
        assert!(c.get("smart", "what is the capital of france today").is_none());
    }

    #[test]
    fn model_mismatch_miss() {
        let mut c = SemanticCache::new(16, 0.5, 1_000_000);
        c.put("smart", "hello there general kenobi", "hi".into());
        assert!(c.get("fast", "hello there general kenobi").is_none());
    }
}
