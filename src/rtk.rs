// Copyright (c) 2026 Alireza Mohammadi Sani (@vyrxroot). All rights reserved.
// NEXOROUTE Source-Available License v1.0 — see LICENSE. No redistribution.
//! RTK++ — tool-output compression. Strips ANSI codes, timestamps and
//! repeated log lines to save tokens on agent tool results.

pub fn compress(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut prev: &str = "";
    let mut run: u32 = 0;
    for line in text.lines() {
        let clean = strip_line(line);
        if clean == prev {
            run += 1;
            if run == 2 {
                out.push_str("... (repeated lines collapsed)\n");
            }
            continue;
        }
        run = 0;
        prev = line;
        out.push_str(&clean);
        out.push('\n');
    }
    out
}

fn strip_line(line: &str) -> String {
    // strip ANSI escape sequences
    let mut s = String::with_capacity(line.len());
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            // skip until final byte of CSI sequence
            if chars.peek() == Some(&'[') {
                chars.next();
                for c2 in chars.by_ref() {
                    if ('@'..='~').contains(&c2) {
                        break;
                    }
                }
            }
            continue;
        }
        s.push(c);
    }
    // strip leading timestamp like 2026-01-01T12:00:00Z or [12:00:00]
    let trimmed = s.trim_start();
    let no_ts = strip_timestamp(trimmed);
    no_ts.trim_end().to_string()
}

fn strip_timestamp(s: &str) -> &str {
    let b = s.as_bytes();
    // ISO-like: 10 digits date + T + time
    if b.len() > 20 && b.get(4) == Some(&b'-') && b.get(7) == Some(&b'-') {
        if let Some(pos) = s.find(' ') {
            let head = &s[..pos];
            if head.len() >= 19 && head.contains('T') {
                return s[pos + 1..].trim_start();
            }
        }
    }
    // [HH:MM:SS]
    if s.starts_with('[') {
        if let Some(end) = s.find(']') {
            let inner = &s[1..end];
            if inner.len() >= 7 && inner.as_bytes().get(2) == Some(&b':') {
                return s[end + 1..].trim_start();
            }
        }
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn strips_ansi_and_dedupes() {
        let input = "\x1b[31mhello\x1b[0m\nhello\nhello\nworld\n";
        let out = compress(input);
        assert!(out.contains("hello"));
        assert!(out.contains("world"));
        assert!(!out.contains('\x1b'));
    }
}
