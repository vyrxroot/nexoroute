// Copyright (c) 2026 Alireza Mohammadi Sani (@vyrxroot). All rights reserved.
// NEXOROUTE Source-Available License v1.0 — see LICENSE. No redistribution.
//! Small shared helpers: time, hashing, token estimation, JSON accessors.

use serde_json::Value;
use std::time::{SystemTime, UNIX_EPOCH};

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

pub fn now_secs() -> u64 {
    now_ms() / 1000
}

/// FNV-1a 64-bit hash with a seed.
pub fn fnv1a(data: &[u8], seed: u64) -> u64 {
    let mut h = seed ^ 0xcbf2_9ce4_8422_2325;
    for &b in data {
        h ^= b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

/// Two independent hashes (used as cache keys).
pub fn hash_pair(s: &str) -> (u64, u64) {
    let b = s.as_bytes();
    (fnv1a(b, 0), fnv1a(b, 0x9e37_79b9_7f4a_7c15))
}

/// Rough token estimate: ~4 chars per token.
pub fn est_tokens(text: &str) -> usize {
    (text.len() / 4).max(1)
}

pub fn get_str(v: &Value, key: &str) -> Option<String> {
    v.get(key).and_then(|x| x.as_str()).map(|s| s.to_string())
}

pub fn get_f64(v: &Value, key: &str) -> Option<f64> {
    v.get(key).and_then(|x| x.as_f64())
}

pub fn get_u64(v: &Value, key: &str) -> Option<u64> {
    v.get(key).and_then(|x| x.as_u64())
}

pub fn get_bool(v: &Value, key: &str) -> bool {
    v.get(key).and_then(|x| x.as_bool()).unwrap_or(false)
}

/// Current RSS in KB from /proc/self/status (0 if unavailable).
pub fn rss_kb() -> u64 {
    if let Ok(s) = std::fs::read_to_string("/proc/self/status") {
        for line in s.lines() {
            if let Some(rest) = line.strip_prefix("VmRSS:") {
                let num: String = rest.chars().filter(|c| c.is_ascii_digit()).collect();
                return num.parse().unwrap_or(0);
            }
        }
    }
    0
}

/// Format micro-USD as a dollar string.
pub fn fmt_usd(micro: u64) -> String {
    format!("${:.6}", micro as f64 / 1_000_000.0)
}

/// Return freed heap pages to the OS (glibc malloc_trim). Keeps RSS
/// pinned near the live working set instead of the historical peak.
/// No-op on non-glibc targets.
pub fn trim_heap() {
    #[cfg(target_env = "gnu")]
    unsafe {
        extern "C" { fn malloc_trim(pad: usize) -> i32; }
        let _ = malloc_trim(0);
    }
}
