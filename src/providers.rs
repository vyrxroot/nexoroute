// Copyright (c) 2026 Alireza Mohammadi Sani (@vyrxroot). All rights reserved.
// NEXOROUTE Source-Available License v1.0 — see LICENSE. No redistribution.
//! Upstream provider calls. Native HTTPS via rustls when base_url uses
//! https:// (real provider APIs), plain HTTP otherwise. Demo providers
//! answer locally so the gateway works with zero configuration.

use crate::state::ProviderState;
use crate::tls_client;
use std::io::{BufRead, BufReader, Read, Write};
use std::time::{Duration, Instant};

pub struct UpstreamResult {
    pub status: u16,
    pub body: UpstreamBody,
    pub latency_ms: u64,
}

/// Upstream response body, adaptive: small bodies stay in RAM, large
/// bodies spool to a temp file so RAM stays bounded no matter how much
/// the model outputs (10M+ tokens included). Spool files are deleted
/// on drop. There is NO total-size cap anywhere on this path.
pub enum UpstreamBody {
    Mem(String),
    Spool(std::path::PathBuf),
}

/// Bodies up to this size stay in RAM; beyond it they spill to disk.
pub const MEM_BODY_LIMIT: usize = 64 * 1024;

static SPOOL_COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn num_after_key(data: &[u8], key: &[u8]) -> u64 {
    if data.len() < key.len() { return 0; }
    for i in 0..=data.len() - key.len() {
        if &data[i..i + key.len()] == key {
            let mut j = i + key.len();
            let mut val: u64 = 0;
            let mut seen = false;
            while j < data.len() && j < i + key.len() + 64 {
                let c = data[j];
                if c.is_ascii_digit() { val = val * 10 + (c - b'0') as u64; seen = true; }
                else if seen { break; }
                j += 1;
            }
            if seen { return val; }
        }
    }
    0
}

fn scan_usage_bytes(data: &[u8]) -> (u64, u64) {
    let mut ti = num_after_key(data, b"\"prompt_tokens\"");
    if ti == 0 { ti = num_after_key(data, b"\"input_tokens\""); }
    if ti == 0 { ti = num_after_key(data, b"\"promptTokenCount\""); }
    let mut to = num_after_key(data, b"\"completion_tokens\"");
    if to == 0 { to = num_after_key(data, b"\"output_tokens\""); }
    if to == 0 { to = num_after_key(data, b"\"candidatesTokenCount\""); }
    (ti, to)
}

impl UpstreamBody {
    pub fn is_spooled(&self) -> bool { matches!(self, UpstreamBody::Spool(_)) }
    pub fn is_mem(&self) -> bool { matches!(self, UpstreamBody::Mem(_)) }
    pub fn as_mem_str(&self) -> Option<&str> {
        match self { UpstreamBody::Mem(s) => Some(s), _ => None }
    }
    pub fn len(&self) -> u64 {
        match self {
            UpstreamBody::Mem(s) => s.len() as u64,
            UpstreamBody::Spool(p) => std::fs::metadata(p).map(|m| m.len()).unwrap_or(0),
        }
    }
    pub fn is_empty(&self) -> bool { self.len() == 0 }
    /// Load whole body as text. Only for control-plane calls (model
    /// discovery, probes, OAuth) whose bodies are small by nature, and
    /// for the MCP chat tool which returns text by design.
    pub fn to_string_lossy(&self) -> String {
        match self {
            UpstreamBody::Mem(s) => s.clone(),
            UpstreamBody::Spool(p) => match std::fs::read(p) {
                Ok(b) => String::from_utf8_lossy(&b).into_owned(),
                Err(_) => String::new(),
            },
        }
    }
    /// First `max` bytes as lossy text. For error messages: never loads
    /// a huge spooled body just to quote a prefix of it.
    pub fn preview_lossy(&self, max: usize) -> String {
        match self {
            UpstreamBody::Mem(s) => {
                if s.len() <= max { s.clone() }
                else { String::from_utf8_lossy(&s.as_bytes()[..max]).into_owned() }
            }
            UpstreamBody::Spool(p) => {
                use std::io::Read as _;
                let mut f = match std::fs::File::open(p) { Ok(f) => f, Err(_) => return String::new() };
                let mut buf = vec![0u8; max];
                let mut n = 0usize;
                while n < max {
                    match f.read(&mut buf[n..]) {
                        Ok(0) => break,
                        Ok(k) => n += k,
                        Err(_) => break,
                    }
                }
                buf.truncate(n);
                String::from_utf8_lossy(&buf).into_owned()
            }
        }
    }
    /// Parse JSON only when the body is at most `max` bytes; larger
    /// bodies return Null instead of being loaded into RAM. Control-plane
    /// callers (discovery, OAuth) pass a generous cap; data-plane callers
    /// must use scan_usage / streaming instead.
    pub fn parse_json_capped(&self, max: u64) -> serde_json::Value {
        if self.len() > max { return serde_json::Value::Null; }
        match self {
            UpstreamBody::Mem(s) => serde_json::from_str(s).unwrap_or(serde_json::Value::Null),
            UpstreamBody::Spool(_) => serde_json::from_str(&self.to_string_lossy()).unwrap_or(serde_json::Value::Null),
        }
    }
    /// Streaming usage scan; never loads a spooled body into RAM.
    pub fn scan_usage(&self) -> (u64, u64) {
        match self {
            UpstreamBody::Mem(s) => scan_usage_bytes(s.as_bytes()),
            UpstreamBody::Spool(p) => {
                let mut f = match std::fs::File::open(p) { Ok(f) => f, Err(_) => return (0, 0) };
                let mut window: Vec<u8> = Vec::with_capacity(16384);
                let mut result = (0u64, 0u64);
                let mut buf = [0u8; 8192];
                loop {
                    match f.read(&mut buf) {
                        Ok(0) => break,
                        Ok(n) => {
                            window.extend_from_slice(&buf[..n]);
                            if window.len() > 16384 { let cut = window.len() - 8192; window.drain(..cut); }
                            let (i, o) = scan_usage_bytes(&window);
                            if i > 0 { result.0 = i; }
                            if o > 0 { result.1 = o; }
                        }
                        Err(_) => break,
                    }
                }
                let (i, o) = scan_usage_bytes(&window);
                if i > 0 { result.0 = i; }
                if o > 0 { result.1 = o; }
                result
            }
        }
    }
}

impl UpstreamBody {
    /// Stream the body to `w` in 8KB pieces. Never loads it all into RAM.
    pub fn write_to<W: Write>(&self, w: &mut W) -> std::io::Result<u64> {
        match self {
            UpstreamBody::Mem(s) => { w.write_all(s.as_bytes())?; Ok(s.len() as u64) }
            UpstreamBody::Spool(path) => {
                let mut f = std::fs::File::open(path)?;
                let mut buf = [0u8; 8192];
                let mut total: u64 = 0;
                loop { let n = f.read(&mut buf)?; if n == 0 { break; } w.write_all(&buf[..n])?; total += n as u64; }
                Ok(total)
            }
        }
    }
}

impl Drop for UpstreamBody {
    fn drop(&mut self) {
        if let UpstreamBody::Spool(p) = self { let _ = std::fs::remove_file(p); }
    }
}

/// Adaptive body sink: buffers in RAM up to MEM_BODY_LIMIT, then spills
/// to a temp file. Total size is unbounded; RAM use is not.
struct BodySink {
    mem: Vec<u8>,
    file: Option<std::fs::File>,
    path: Option<std::path::PathBuf>,
    len: u64,
}

impl BodySink {
    fn new() -> Self { BodySink { mem: Vec::with_capacity(8192), file: None, path: None, len: 0 } }
    fn push(&mut self, data: &[u8]) -> Result<(), CallError> {
        self.len += data.len() as u64;
        if let Some(f) = &mut self.file {
            return f.write_all(data).map_err(|e| CallError::Io(e.to_string()));
        }
        if self.mem.len() + data.len() <= MEM_BODY_LIMIT {
            self.mem.extend_from_slice(data);
            return Ok(());
        }
        let n = SPOOL_COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
        let path = std::env::temp_dir().join(format!("nexoroute-spool-{}-{}-{}.tmp", std::process::id(), n, ms));
        let mut f = std::fs::File::create(&path).map_err(|e| CallError::Io(e.to_string()))?;
        f.write_all(&self.mem).map_err(|e| CallError::Io(e.to_string()))?;
        f.write_all(data).map_err(|e| CallError::Io(e.to_string()))?;
        self.mem.clear();
        self.mem.shrink_to_fit();
        self.file = Some(f);
        self.path = Some(path);
        Ok(())
    }
    fn finish(mut self) -> UpstreamBody {
        if let Some(p) = self.path.take() {
            UpstreamBody::Spool(p)
        } else {
            UpstreamBody::Mem(String::from_utf8_lossy(&self.mem).into_owned())
        }
    }
}

fn dechunk_body(raw: &UpstreamBody) -> Result<UpstreamBody, CallError> {
    let reader: Box<dyn Read> = match raw {
        UpstreamBody::Mem(s) => Box::new(std::io::Cursor::new(s.clone().into_bytes())),
        UpstreamBody::Spool(p) => Box::new(std::fs::File::open(p).map_err(|e| CallError::Io(e.to_string()))?),
    };
    let mut br = BufReader::with_capacity(8192, reader);
    let mut sink = BodySink::new();
    loop {
        let mut line: Vec<u8> = Vec::new();
        let n = br.read_until(b'\n', &mut line).map_err(|e| CallError::Io(e.to_string()))?;
        if n == 0 { break; }
        let s = String::from_utf8_lossy(&line).trim().to_string();
        if s.is_empty() { continue; }
        let hex = s.split(';').next().unwrap_or("").trim();
        let size = usize::from_str_radix(hex, 16).unwrap_or(0);
        if size == 0 {
            loop {
                let mut t: Vec<u8> = Vec::new();
                let m = br.read_until(b'\n', &mut t).map_err(|e| CallError::Io(e.to_string()))?;
                if m == 0 || t == b"\r\n" || t == b"\n" { break; }
            }
            break;
        }
        let mut left = size;
        let mut buf = [0u8; 8192];
        while left > 0 {
            let take = left.min(buf.len());
            br.read_exact(&mut buf[..take]).map_err(|e| CallError::Io(e.to_string()))?;
            sink.push(&buf[..take])?;
            left -= take;
        }
        let mut crlf: Vec<u8> = Vec::new();
        let _ = br.read_until(b'\n', &mut crlf);
    }
    Ok(sink.finish())
}


#[derive(Debug)]
pub enum CallError {
    Connect(String),
    Timeout,
    Io(String),
    Http(u16, String),
}

impl CallError {
    pub fn message(&self) -> String {
        match self {
            CallError::Connect(m) => format!("connect: {}", m),
            CallError::Timeout => "timeout".to_string(),
            CallError::Io(m) => format!("io: {}", m),
            CallError::Http(s, b) => format!("http {}: {}", s, truncate(b, 200)),
        }
    }
    pub fn status(&self) -> u16 {
        match self {
            CallError::Http(s, _) => *s,
            CallError::Timeout => 408,
            _ => 502,
        }
    }
}

fn truncate(s: &str, n: usize) -> String {
    if s.len() <= n {
        s.to_string()
    } else {
        s[..n].to_string()
    }
}

/// Parse base_url into (host, port, base_path, is_tls).
fn parse_base(base: &str) -> Option<(String, u16, String, bool)> {
    let (rest, tls, default_port) = if let Some(r) = base.strip_prefix("https://") {
        (r, true, 443u16)
    } else if let Some(r) = base.strip_prefix("http://") {
        (r, false, 80u16)
    } else {
        (base, false, 80u16)
    };
    let (hostport, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, ""),
    };
    let (host, port) = match hostport.rsplit_once(':') {
        Some((h, p)) => (h.to_string(), p.parse::<u16>().unwrap_or(default_port)),
        None => (hostport.to_string(), default_port),
    };
    Some((host, port, path.to_string(), tls))
}

fn http_request(
    base_url: &str,
    method: &str,
    path: &str,
    headers: &[(String, String)],
    body: Option<&str>,
    timeout_ms: u64,
) -> Result<UpstreamResult, CallError> {
    let (host, port, base_path, tls) =
        parse_base(base_url).ok_or_else(|| CallError::Connect("bad base_url".into()))?;
    let start = Instant::now();
    let mut stream = tls_client::connect(&host, port, tls, timeout_ms)
        .map_err(|e| {
            if e.contains("timed out") || e.contains("Timeout") {
                CallError::Timeout
            } else {
                CallError::Connect(e)
            }
        })?;
    let full_path = format!("{}{}", base_path.trim_end_matches('/'), path);
    let mut req = format!("{} {} HTTP/1.1\r\nHost: {}\r\n", method, full_path, host);
    for (k, v) in headers {
        req.push_str(&format!("{}: {}\r\n", k, v));
    }
    if let Some(b) = body {
        req.push_str(&format!("Content-Length: {}\r\n", b.len()));
    }
    req.push_str("Connection: close\r\n\r\n");
    if let Some(b) = body {
        req.push_str(b);
    }
    stream.write_all(req.as_bytes()).map_err(|e| CallError::Io(e.to_string()))?;
    // Read headers first (bounded), then stream the body through the
    // adaptive sink: RAM up to MEM_BODY_LIMIT, disk beyond it. No cap
    // on total size -- a 10M-token output streams through fine.
    let mut raw_head: Vec<u8> = Vec::with_capacity(1024);
    let mut chunk = [0u8; 8192];
    let mut header_end: Option<usize> = None;
    while header_end.is_none() {
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                raw_head.extend_from_slice(&chunk[..n]);
                if let Some(pos) = find_bytes(&raw_head, b"\r\n\r\n") {
                    header_end = Some(pos + 4);
                    break;
                }
                if raw_head.len() > 64 * 1024 {
                    return Err(CallError::Io("upstream headers too large".into()));
                }
            }
            Err(e) => {
                if e.kind() == std::io::ErrorKind::WouldBlock || e.kind() == std::io::ErrorKind::TimedOut {
                    return Err(CallError::Timeout);
                }
                break;
            }
        }
    }
    let header_end = match header_end {
        Some(v) => v,
        None => return Err(CallError::Io("incomplete upstream response".into())),
    };
    let head = String::from_utf8_lossy(&raw_head[..header_end]).into_owned();
    let status: u16 = head
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|s| s.parse().ok())
        .unwrap_or(502);
    let head_lower = head.to_lowercase();
    let chunked = head_lower.contains("transfer-encoding: chunked") || head_lower.contains("transfer-encoding:chunked");
    let mut remaining: Option<u64> = None;
    for line in head.lines().skip(1) {
        if let Some((k, v)) = line.split_once(':') {
            if k.trim().eq_ignore_ascii_case("content-length") {
                remaining = v.trim().parse().ok();
            }
        }
    }
    let mut sink = BodySink::new();
    if raw_head.len() > header_end {
        let data = &raw_head[header_end..];
        if let Some(rem) = remaining {
            let take = (rem as usize).min(data.len());
            sink.push(&data[..take])?;
            remaining = Some(rem - take as u64);
        } else {
            sink.push(data)?;
        }
    }
    loop {
        if let Some(0) = remaining { break; }
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                let mut data = &chunk[..n];
                if let Some(rem) = remaining {
                    let take = (rem as usize).min(data.len());
                    data = &data[..take];
                    remaining = Some(rem - take as u64);
                }
                sink.push(data)?;
            }
            Err(e) => {
                if e.kind() == std::io::ErrorKind::WouldBlock || e.kind() == std::io::ErrorKind::TimedOut {
                    return Err(CallError::Timeout);
                }
                break;
            }
        }
    }
    let latency = start.elapsed().as_millis() as u64;
    let raw_body = sink.finish();
    let body = if chunked { dechunk_streaming(&raw_body)? } else { raw_body };
    if (200..300).contains(&status) {
        Ok(UpstreamResult { status, body, latency_ms: latency })
    } else {
        Err(CallError::Http(status, body.preview_lossy(4096)))
    }
}

fn dechunk_streaming(raw: &UpstreamBody) -> Result<UpstreamBody, CallError> {
    let reader: Box<dyn Read + '_> = match raw {
        UpstreamBody::Mem(s) => Box::new(std::io::Cursor::new(s.as_bytes())),
        UpstreamBody::Spool(path) => Box::new(std::fs::File::open(path).map_err(|e| CallError::Io(e.to_string()))?),
    };
    let mut br = BufReader::with_capacity(8192, reader);
    let mut sink = BodySink::new();
    let mut line: Vec<u8> = Vec::with_capacity(64);
    loop {
        line.clear();
        let n = br.read_until(b'\n', &mut line).map_err(|e| CallError::Io(e.to_string()))?;
        if n == 0 { break; }
        let text = String::from_utf8_lossy(&line);
        let size_str = text.trim().split(';').next().unwrap_or("0");
        let size = usize::from_str_radix(size_str, 16).unwrap_or(0);
        if size == 0 {
            loop {
                let mut t: Vec<u8> = Vec::new();
                let m = br.read_until(b'\n', &mut t).map_err(|e| CallError::Io(e.to_string()))?;
                if m == 0 || t == b"\r\n" || t == b"\n" { break; }
            }
            break;
        }
        let mut left = size;
        let mut buf = [0u8; 8192];
        while left > 0 {
            let take = left.min(buf.len());
            br.read_exact(&mut buf[..take]).map_err(|e| CallError::Io(e.to_string()))?;
            sink.push(&buf[..take])?;
            left -= take;
        }
        let mut crlf: Vec<u8> = Vec::new();
        let _ = br.read_until(b'\n', &mut crlf);
    }
    Ok(sink.finish())
}

/// Incremental HTTP chunked decoder for the streaming path. Decoded bytes
/// are appended to `out` (bounded by the caller's read chunk); the size
/// line buffer is capped at 64 bytes. Never buffers the whole body.
struct ChunkDecoder {
    chunked: bool,
    in_data: bool,
    after_data: bool,
    done: bool,
    line: Vec<u8>,
    left: u64,
}
impl ChunkDecoder {
    fn new(chunked: bool) -> Self { ChunkDecoder { chunked, in_data: false, after_data: false, done: false, line: Vec::with_capacity(64), left: 0 } }
    fn feed(&mut self, data: &[u8], out: &mut Vec<u8>) {
        if !self.chunked { out.extend_from_slice(data); return; }
        let mut i = 0usize;
        while i < data.len() {
            if self.done { return; }
            if self.after_data {
                if data[i] == b'\n' { self.after_data = false; self.line.clear(); }
                i += 1;
                continue;
            }
            if self.in_data {
                let avail = (data.len() - i) as u64;
                let take = avail.min(self.left) as usize;
                out.extend_from_slice(&data[i..i + take]);
                i += take;
                self.left -= take as u64;
                if self.left == 0 { self.in_data = false; self.after_data = true; }
                continue;
            }
            let b = data[i];
            i += 1;
            if b == b'\n' {
                let text = String::from_utf8_lossy(&self.line);
                let size_str = text.trim().split(';').next().unwrap_or("0");
                let size = usize::from_str_radix(size_str, 16).unwrap_or(0);
                self.line.clear();
                if size == 0 { self.done = true; return; }
                self.left = size as u64;
                self.in_data = true;
            } else if self.line.len() < 64 {
                self.line.push(b);
            }
        }
    }
}

fn dechunk(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    loop {
        let nl = match rest.find("\r\n") {
            Some(i) => i,
            None => break,
        };
        let size_str = rest[..nl].trim();
        let size = usize::from_str_radix(size_str, 16).unwrap_or(0);
        if size == 0 {
            break;
        }
        let start = nl + 2;
        let end = (start + size).min(rest.len());
        out.push_str(&rest[start..end]);
        if end + 2 <= rest.len() {
            rest = &rest[end + 2..];
        } else {
            break;
        }
    }
    out
}

fn auth_headers(p: &ProviderState, key: &str) -> Vec<(String, String)> {
    let mut h = Vec::new();
    match p.kind.as_str() {
        "anthropic" => {
            if !key.is_empty() {
                h.push(("x-api-key".into(), key.to_string()));
            }
            h.push(("anthropic-version".into(), "2023-06-01".into()));
        }
        "gemini" => {
            if !key.is_empty() {
                h.push(("x-goog-api-key".into(), key.to_string()));
            }
        }
        _ => {
            if !key.is_empty() {
                h.push(("Authorization".into(), format!("Bearer {}", key)));
            }
        }
    }
    h
}

/// Resolve the effective credential for a call: OAuth account token if
/// the provider has OAuth accounts (rotating), else the next API key.
fn effective_key(p: &ProviderState) -> (usize, String) {
    if !p.oauth_accounts.is_empty() {
        if let Some(tok) = p.next_oauth_token() {
            return (usize::MAX, tok);
        }
    }
    p.next_key_idx()
}

/// GET /models discovery. Returns model ids.
pub fn discover_models(p: &ProviderState, timeout_ms: u64) -> Result<Vec<String>, CallError> {
    if p.kind == "demo" {
        return Ok(p.models.clone());
    }
    let (_, key) = effective_key(p);
    let mut headers = auth_headers(p, &key);
    headers.push(("Accept".into(), "application/json".into()));
    let path = match p.kind.as_str() {
        "anthropic" => "/v1/models",
        "gemini" => "/v1beta/models",
        _ => "/v1/models",
    };
    let res = http_request(&p.base_url, "GET", path, &headers, None, timeout_ms)?;
    let v: serde_json::Value = res.body.parse_json_capped(4 * 1024 * 1024);
    let mut out = Vec::new();
    if let Some(arr) = v.get("data").and_then(|d| d.as_array()) {
        for m in arr {
            if let Some(id) = m.get("id").and_then(|x| x.as_str()) {
                out.push(id.to_string());
            }
        }
    }
    if let Some(arr) = v.get("models").and_then(|d| d.as_array()) {
        for m in arr {
            if let Some(id) = m.get("name").and_then(|x| x.as_str()) {
                out.push(id.trim_start_matches("models/").to_string());
            }
        }
    }
    Ok(out)
}

/// One tiny probe ping against a single model. Ok(latency_ms) if alive.
pub fn probe_model(p: &ProviderState, model: &str, timeout_ms: u64) -> Result<u64, CallError> {
    if p.kind == "demo" {
        return Ok(1);
    }
    let (_, key) = effective_key(p);
    let mut headers = auth_headers(p, &key);
    headers.push(("Content-Type".into(), "application/json".into()));
    let (path, body) = match p.kind.as_str() {
        "anthropic" => (
            "/v1/messages".to_string(),
            serde_json::json!({
                "model": model,
                "max_tokens": 1,
                "messages": [{"role":"user","content":"ping"}]
            })
            .to_string(),
        ),
        "gemini" => (
            format!("/v1beta/models/{}:generateContent", model),
            serde_json::json!({
                "contents": [{"parts":[{"text":"ping"}]}],
                "generationConfig": {"maxOutputTokens": 1}
            })
            .to_string(),
        ),
        _ => (
            "/v1/chat/completions".to_string(),
            serde_json::json!({
                "model": model,
                "max_tokens": 1,
                "messages": [{"role":"user","content":"ping"}]
            })
            .to_string(),
        ),
    };
    let res = http_request(&p.base_url, "POST", &path, &headers, Some(&body), timeout_ms)?;
    Ok(res.latency_ms)
}

/// Non-streaming chat completion. `body` is already in the provider's wire format.
pub fn chat(p: &ProviderState, body: &str, timeout_ms: u64) -> Result<UpstreamResult, CallError> {
    if p.kind == "demo" {
        return Ok(demo_chat(p, body));
    }
    let (kidx, key) = effective_key(p);
    let mut headers = auth_headers(p, &key);
    headers.push(("Content-Type".into(), "application/json".into()));
    let path = match p.kind.as_str() {
        "anthropic" => "/v1/messages",
        "gemini" => "/v1beta/models",
        _ => "/v1/chat/completions",
    };
    let res = http_request(&p.base_url, "POST", path, &headers, Some(body), timeout_ms);
    match &res {
        Ok(r) => p.key_outcome(kidx, r.status < 400, r.status),
        Err(CallError::Http(s, _)) => p.key_outcome(kidx, false, *s),
        Err(_) => p.key_outcome(kidx, false, 0),
    }
    res
}

/// Streaming chat: calls on_chunk for each raw chunk as it arrives.
pub fn chat_stream<F: FnMut(&[u8])>(
    p: &ProviderState,
    body: &str,
    timeout_ms: u64,
    on_chunk: &mut F,
) -> Result<u64, CallError> {
    if p.kind == "demo" {
        let r = demo_chat(p, body);
        match &r.body {
            UpstreamBody::Mem(s) => { for c in s.as_bytes().chunks(8192) { on_chunk(c); } }
            UpstreamBody::Spool(path) => {
                if let Ok(mut f) = std::fs::File::open(path) {
                    let mut b = [0u8; 8192];
                    loop { match f.read(&mut b) { Ok(0) => break, Ok(n) => on_chunk(&b[..n]), Err(_) => break } }
                }
            }
        }
        return Ok(r.latency_ms);
    }
    let (kidx, key) = effective_key(p);
    let mut headers = auth_headers(p, &key);
    headers.push(("Content-Type".into(), "application/json".into()));
    headers.push(("Accept".into(), "text/event-stream".into()));
    let path = match p.kind.as_str() {
        "anthropic" => "/v1/messages",
        _ => "/v1/chat/completions",
    };
    let (host, port, base_path, tls) =
        parse_base(&p.base_url).ok_or_else(|| CallError::Connect("bad base_url".into()))?;
    let start = Instant::now();
    let mut stream = tls_client::connect(&host, port, tls, timeout_ms)
        .map_err(|e| CallError::Connect(e))?;
    let full_path = format!("{}{}", base_path.trim_end_matches('/'), path);
    let mut req = format!("POST {} HTTP/1.1\r\nHost: {}\r\n", full_path, host);
    for (k, v) in headers {
        req.push_str(&format!("{}: {}\r\n", k, v));
    }
    req.push_str(&format!("Content-Length: {}\r\nConnection: close\r\n\r\n{}", body.len(), body));
    stream.write_all(req.as_bytes()).map_err(|e| CallError::Io(e.to_string()))?;
    let mut buf: Vec<u8> = Vec::with_capacity(1024);
    let mut chunk = [0u8; 8192];
    let mut header_done = false;
    let mut status: u16 = 200;
    let mut decoder = ChunkDecoder::new(false);
    let mut out: Vec<u8> = Vec::with_capacity(8192);
    loop {
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                if !header_done {
                    buf.extend_from_slice(&chunk[..n]);
                    if buf.len() > 64 * 1024 {
                        return Err(CallError::Io("upstream headers too large".into()));
                    }
                    if let Some(pos) = find_bytes(&buf, b"\r\n\r\n") {
                        let head = String::from_utf8_lossy(&buf[..pos]).to_string();
                        status = head.lines().next().and_then(|l| l.split_whitespace().nth(1)).and_then(|s| s.parse().ok()).unwrap_or(502);
                        let chunked = head.to_lowercase().contains("chunked");
                        decoder = ChunkDecoder::new(chunked);
                        let rest = buf[pos + 4..].to_vec();
                        header_done = true;
                        if !rest.is_empty() {
                            decoder.feed(&rest, &mut out);
                            if !out.is_empty() { on_chunk(&out); out.clear(); }
                        }
                        buf.clear();
                    }
                } else {
                    decoder.feed(&chunk[..n], &mut out);
                    if !out.is_empty() { on_chunk(&out); out.clear(); }
                }
            }
            Err(e) => {
                if e.kind() == std::io::ErrorKind::WouldBlock || e.kind() == std::io::ErrorKind::TimedOut {
                    return Err(CallError::Timeout);
                }
                break;
            }
        }
    }
    p.key_outcome(kidx, status < 400, status);
    if status >= 400 {
        return Err(CallError::Http(status, "stream error".into()));
    }
    Ok(start.elapsed().as_millis() as u64)
}

fn find_bytes(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

fn demo_chat(p: &ProviderState, body: &str) -> UpstreamResult {
    let v: serde_json::Value = serde_json::from_str(body).unwrap_or(serde_json::Value::Null);
    let model = v.get("model").and_then(|m| m.as_str()).unwrap_or("demo").to_string();
    let last_user = v
        .get("messages")
        .and_then(|m| m.as_array())
        .and_then(|a| a.last())
        .and_then(|m| m.get("content"))
        .and_then(|c| c.as_str())
        .unwrap_or("")
        .to_string();
    let reply = format!("[{}:{}] echo: {}", p.id, model, truncate(&last_user, 200));
    let resp = match p.kind.as_str() {
        "anthropic" => serde_json::json!({
            "id": "msg_demo", "type": "message", "role": "assistant",
            "model": model,
            "content": [{"type":"text","text": reply}],
            "usage": {"input_tokens": 10, "output_tokens": 10}
        }),
        "gemini" => serde_json::json!({
            "candidates": [{"content": {"parts": [{"text": reply}], "role": "model"}}],
            "usageMetadata": {"promptTokenCount": 10, "candidatesTokenCount": 10}
        }),
        _ => serde_json::json!({
            "id": "chatcmpl-demo", "object": "chat.completion",
            "model": model,
            "choices": [{"index":0,"message":{"role":"assistant","content": reply},"finish_reason":"stop"}],
            "usage": {"prompt_tokens": 10, "completion_tokens": 10, "total_tokens": 20}
        }),
    };
    UpstreamResult {
        status: 200,
        body: UpstreamBody::Mem(resp.to_string()),
        latency_ms: 1,
    }
}

/// Generic passthrough call (embeddings, images, audio, rerank, ...).
/// `path` is the full provider path (e.g. /v1/embeddings).
pub fn passthrough(
    p: &ProviderState,
    method: &str,
    path: &str,
    body: Option<&str>,
    timeout_ms: u64,
) -> Result<UpstreamResult, CallError> {
    if p.kind == "demo" {
        return Ok(UpstreamResult {
            status: 200,
            body: UpstreamBody::Mem(serde_json::json!({"object":"list","data":[]}).to_string()),
            latency_ms: 1,
        });
    }
    let (kidx, key) = effective_key(p);
    let mut headers = auth_headers(p, &key);
    if body.is_some() {
        headers.push(("Content-Type".into(), "application/json".into()));
    }
    let res = http_request(&p.base_url, method, path, &headers, body, timeout_ms);
    match &res {
        Ok(r) => p.key_outcome(kidx, r.status < 400, r.status),
        Err(CallError::Http(s, _)) => p.key_outcome(kidx, false, *s),
        Err(_) => p.key_outcome(kidx, false, 0),
    }
    res
}

/// Refresh an OAuth access token using a refresh token. Returns the new
/// access token (and expiry in seconds) on success.
pub fn oauth_refresh(
    refresh_url: &str,
    client_id: &str,
    client_secret: &str,
    refresh_token: &str,
    timeout_ms: u64,
) -> Result<(String, u64), CallError> {
    let body = format!(
        "grant_type=refresh_token&refresh_token={}&client_id={}&client_secret={}",
        urlencode(refresh_token),
        urlencode(client_id),
        urlencode(client_secret)
    );
    let (host, port, base_path, tls) =
        parse_base(refresh_url).ok_or_else(|| CallError::Connect("bad refresh_url".into()))?;
    let mut stream = tls_client::connect(&host, port, tls, timeout_ms)
        .map_err(|e| CallError::Connect(e))?;
    let full_path = if base_path.is_empty() { "/".to_string() } else { base_path };
    let req = format!(
        "POST {} HTTP/1.1\r\nHost: {}\r\nContent-Type: application/x-www-form-urlencoded\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        full_path, host, body.len(), body
    );
    stream.write_all(req.as_bytes()).map_err(|e| CallError::Io(e.to_string()))?;
    let mut raw = Vec::new();
    let mut chunk = [0u8; 2048];
    loop {
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => raw.extend_from_slice(&chunk[..n]),
            Err(_) => break,
        }
    }
    let text = String::from_utf8_lossy(&raw).to_string();
    let body_text = match text.find("\r\n\r\n") {
        Some(i) => &text[i + 4..],
        None => return Err(CallError::Io("empty oauth response".into())),
    };
    let v: serde_json::Value = serde_json::from_str(body_text).unwrap_or(serde_json::Value::Null);
    let token = v.get("access_token").and_then(|t| t.as_str()).unwrap_or("").to_string();
    if token.is_empty() {
        return Err(CallError::Http(401, truncate(body_text, 200)));
    }
    let expires = v.get("expires_in").and_then(|e| e.as_u64()).unwrap_or(3600);
    Ok((token, expires))
}

fn urlencode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            _ => out.push_str(&format!("%{:02X}", b)),
        }
    }
    out
}

/// Fire-and-forget webhook POST (alerts). Best-effort, short timeout.
pub fn fire_webhook(url: &str, payload: &str) {
    let (host, port, base_path, tls) = match parse_base(url) {
        Some(x) => x,
        None => return,
    };
    if let Ok(mut stream) = tls_client::connect(&host, port, tls, 3000) {
        let path = if base_path.is_empty() { "/".to_string() } else { base_path };
        let req = format!(
            "POST {} HTTP/1.1\r\nHost: {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            path, host, payload.len(), payload
        );
        let _ = stream.write_all(req.as_bytes());
        let _ = stream.flush();
    }
}

pub fn _unused(_d: Duration) {}

/// Raw passthrough to an arbitrary base_url (used for external MCP
/// servers). Returns the parsed JSON body on 2xx.
pub fn passthrough_str(
    base_url: &str,
    method: &str,
    path: &str,
    body: Option<&str>,
    api_key: &str,
    timeout_ms: u64,
) -> Result<serde_json::Value, String> {
    let mut headers = Vec::new();
    if !api_key.is_empty() {
        headers.push(("Authorization".into(), format!("Bearer {}", api_key)));
    }
    if body.is_some() {
        headers.push(("Content-Type".into(), "application/json".into()));
    }
    match http_request(base_url, method, path, &headers, body, timeout_ms) {
        Ok(res) => Ok(res.body.parse_json_capped(4 * 1024 * 1024)),
        Err(e) => Err(e.message()),
    }
}

#[cfg(test)]
mod hardening_tests {
    use super::*;
    #[test]
    fn dechunk_streaming_decodes() {
        let raw = UpstreamBody::Mem("5\r\nhello\r\n6\r\n world\r\n0\r\n\r\n".to_string());
        let out = dechunk_streaming(&raw).unwrap();
        assert!(out.to_string_lossy().contains("hello world"));
    }
    #[test]
    fn chunk_decoder_byte_by_byte() {
        let mut d = ChunkDecoder::new(true);
        let wire = b"5\r\nhello\r\n6\r\n world\r\n0\r\n\r\n";
        let mut out: Vec<u8> = Vec::new();
        for b in wire { d.feed(&[*b], &mut out); }
        assert_eq!(String::from_utf8_lossy(&out), "hello world");
    }
    #[test]
    fn chunk_decoder_passthrough() {
        let mut d = ChunkDecoder::new(false);
        let mut out: Vec<u8> = Vec::new();
        d.feed(b"abc", &mut out);
        assert_eq!(out, b"abc");
    }
    #[test]
    fn body_sink_spills_to_disk() {
        let mut sink = BodySink::new();
        let big = vec![b'x'; 300 * 1024];
        sink.push(&big).unwrap();
        let body = sink.finish();
        assert_eq!(body.len(), 300 * 1024);
        let mut written: Vec<u8> = Vec::new();
        let n = body.write_to(&mut written).unwrap();
        assert_eq!(n, 300 * 1024);
        assert_eq!(written.len(), 300 * 1024);
    }
}

