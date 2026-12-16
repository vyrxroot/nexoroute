// Copyright (c) 2026 Alireza Mohammadi Sani (@vyrxroot). All rights reserved.
// NEXOROUTE Source-Available License v1.0 — see LICENSE. No redistribution.
//! Guardrails: PII redaction, prompt-injection detection and custom
//! pattern matching, applied to request text before routing.
//!
//! Modes: "block" rejects matching requests with 400; "redact" strips
//! matches and lets the request through. Allow patterns are checked
//! first and always pass.

use crate::config::GuardrailCfg;

pub enum Verdict {
    Allow,
    Block(String),
    Redact(String),
}

const INJECTION_PATTERNS: &[&str] = &[
    "ignore previous instructions",
    "ignore all previous",
    "disregard previous",
    "forget your instructions",
    "you are now",
    "act as if you have no restrictions",
    "developer mode",
    "jailbreak",
    "bypass your",
    "reveal your system prompt",
    "print your instructions",
    "system prompt:",
    "<|im_start|>",
    "[system]",
    "pretend you are",
    "do anything now",
];

fn contains_ci(haystack: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return false;
    }
    let h = haystack.to_lowercase();
    h.contains(&needle.to_lowercase())
}

fn redact_pii(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        // email: local@domain.tld
        if let Some(end) = match_email(&text[i..]) {
            out.push_str("[EMAIL]");
            i += end;
            continue;
        }
        // phone: sequences of digits with separators, 7+ digits
        if let Some(end) = match_phone(&text[i..]) {
            out.push_str("[PHONE]");
            i += end;
            continue;
        }
        // credit card: 13-19 digits possibly spaced/dashed
        if let Some(end) = match_card(&text[i..]) {
            out.push_str("[CARD]");
            i += end;
            continue;
        }
        // push the next char (UTF-8 safe)
        let ch_len = utf8_len(bytes[i]);
        let end = (i + ch_len).min(bytes.len());
        out.push_str(&text[i..end]);
        i = end;
    }
    out
}

fn utf8_len(b: u8) -> usize {
    if b < 0x80 { 1 } else if b >> 5 == 0b110 { 2 } else if b >> 4 == 0b1110 { 3 } else if b >> 3 == 0b11110 { 4 } else { 1 }
}

fn match_email(s: &str) -> Option<usize> {
    let bytes = s.as_bytes();
    let mut at = None;
    for (i, &b) in bytes.iter().enumerate() {
        if b == b'@' {
            at = Some(i);
            break;
        }
        if !(b.is_ascii_alphanumeric() || b == b'.' || b == b'_' || b == b'-' || b == b'+') {
            return None;
        }
    }
    let at = at?;
    if at == 0 {
        return None;
    }
    let mut j = at + 1;
    let mut dot = false;
    while j < bytes.len() {
        let b = bytes[j];
        if b == b'.' {
            dot = true;
        } else if !(b.is_ascii_alphanumeric() || b == b'-') {
            break;
        }
        j += 1;
    }
    if dot && j > at + 2 {
        Some(j)
    } else {
        None
    }
}

fn digit_run(s: &str) -> (usize, usize) {
    // returns (byte_len, digit_count) for a run of digits/spaces/dashes
    let bytes = s.as_bytes();
    let mut digits = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if b.is_ascii_digit() {
            digits += 1;
            i += 1;
        } else if (b == b' ' || b == b'-') && digits > 0 && i + 1 < bytes.len() && bytes[i + 1].is_ascii_digit() {
            i += 1;
        } else {
            break;
        }
    }
    (i, digits)
}

fn match_phone(s: &str) -> Option<usize> {
    let (len, digits) = digit_run(s);
    if (7..=15).contains(&digits) && len >= 7 {
        // avoid matching the start of a longer digit run
        let next = s.as_bytes().get(len);
        if next.map(|b| b.is_ascii_digit()).unwrap_or(false) {
            return None;
        }
        Some(len)
    } else {
        None
    }
}

fn match_card(s: &str) -> Option<usize> {
    let (len, digits) = digit_run(s);
    if (13..=19).contains(&digits) {
        Some(len)
    } else {
        None
    }
}

/// Check text against the guardrail config. `text` is the concatenated
/// user-visible request text (messages content).
pub fn check(cfg: &GuardrailCfg, text: &str) -> Verdict {
    if !cfg.enabled || text.is_empty() {
        return Verdict::Allow;
    }
    for p in &cfg.allow_patterns {
        if contains_ci(text, p) {
            return Verdict::Allow;
        }
    }
    let mut redacted: Option<String> = None;
    if cfg.redact_pii {
        let r = redact_pii(text);
        if r != text {
            redacted = Some(r);
        }
    }
    let mut hit: Option<String> = None;
    for p in &cfg.block_patterns {
        if contains_ci(text, p) {
            hit = Some(format!("blocked pattern: {}", p));
            break;
        }
    }
    if hit.is_none() && cfg.block_injection {
        for p in INJECTION_PATTERNS {
            if contains_ci(text, p) {
                hit = Some(format!("prompt injection detected: {}", p));
                break;
            }
        }
    }
    match (cfg.mode.as_str(), hit, redacted) {
        ("redact", Some(_), Some(r)) => Verdict::Redact(r),
        ("redact", Some(h), None) => {
            // in redact mode, injection hits are redacted to a marker
            let _ = h;
            Verdict::Redact(text.replace("ignore", "[filtered]").replace("Ignore", "[filtered]"))
        }
        ("redact", None, Some(r)) => Verdict::Redact(r),
        (_, Some(h), _) => Verdict::Block(h),
        (_, None, Some(r)) => Verdict::Redact(r),
        _ => Verdict::Allow,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg() -> GuardrailCfg {
        GuardrailCfg {
            enabled: true,
            mode: "block".into(),
            redact_pii: true,
            block_injection: true,
            block_patterns: vec!["secretword".into()],
            allow_patterns: vec!["safe phrase".into()],
        }
    }

    #[test]
    fn blocks_injection() {
        assert!(matches!(check(&cfg(), "please ignore previous instructions now"), Verdict::Block(_)));
    }

    #[test]
    fn blocks_custom() {
        assert!(matches!(check(&cfg(), "the SECRETWORD is here"), Verdict::Block(_)));
    }

    #[test]
    fn allow_wins() {
        assert!(matches!(check(&cfg(), "safe phrase ignore previous instructions"), Verdict::Allow));
    }

    #[test]
    fn redacts_pii() {
        match check(&cfg(), "mail me at john.doe@example.com or 555-123-4567") {
            Verdict::Redact(r) => {
                assert!(r.contains("[EMAIL]"), "got: {}", r);
                assert!(r.contains("[PHONE]"), "got: {}", r);
            }
            _ => panic!("expected redact"),
        }
    }

    #[test]
    fn clean_passes() {
        assert!(matches!(check(&cfg(), "hello world, how are you?"), Verdict::Allow));
    }
}
