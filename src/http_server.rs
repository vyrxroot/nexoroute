// Copyright (c) 2026 Alireza Mohammadi Sani (@vyrxroot). All rights reserved.
// NEXOROUTE Source-Available License v1.0 — see LICENSE. No redistribution.
//! Minimal HTTP/1.1 server on std::net with a BOUNDED worker pool.
//!
//! Memory discipline: fixed worker count, fixed-size read buffers,
//! bounded request body, bounded accept queue. No per-connection thread
//! explosion, no unbounded buffering.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::time::Duration;

pub struct Request {
    pub method: String,
    pub path: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Request {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

pub struct Response {
    pub status: u16,
    pub content_type: String,
    pub body: Vec<u8>,
}

impl Response {
    pub fn text(status: u16, body: &str) -> Self {
        Response {
            status,
            content_type: "text/plain; charset=utf-8".to_string(),
            body: body.as_bytes().to_vec(),
        }
    }
    pub fn json(status: u16, body: &str) -> Self {
        Response {
            status,
            content_type: "application/json".to_string(),
            body: body.as_bytes().to_vec(),
        }
    }
    pub fn html(status: u16, body: &str) -> Self {
        Response {
            status,
            content_type: "text/html; charset=utf-8".to_string(),
            body: body.as_bytes().to_vec(),
        }
    }
}

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        201 => "Created",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        413 => "Payload Too Large",
        429 => "Too Many Requests",
        500 => "Internal Server Error",
        502 => "Bad Gateway",
        503 => "Service Unavailable",
        504 => "Gateway Timeout",
        _ => "OK",
    }
}

pub fn write_response(stream: &mut TcpStream, resp: &Response) {
    let head = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        resp.status,
        reason(resp.status),
        resp.content_type,
        resp.body.len()
    );
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(&resp.body);
    let _ = stream.flush();
}

/// Streaming writer: writes head once, then chunks as they arrive.
pub struct StreamWriter<'a> {
    stream: &'a mut TcpStream,
    wrote_head: bool,
}

impl<'a> StreamWriter<'a> {
    pub fn new(stream: &'a mut TcpStream) -> Self {
        StreamWriter { stream, wrote_head: false }
    }
    pub fn write_chunk(&mut self, data: &[u8]) {
        if !self.wrote_head {
            let head = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nConnection: close\r\n\r\n";
            let _ = self.stream.write_all(head.as_bytes());
            self.wrote_head = true;
        }
        let _ = self.stream.write_all(data);
        let _ = self.stream.flush();
    }
    pub fn finish(&mut self) {
        if !self.wrote_head {
            let head = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nConnection: close\r\n\r\n";
            let _ = self.stream.write_all(head.as_bytes());
            self.wrote_head = true;
        }
        let _ = self.stream.flush();
    }
}

const READ_BUF: usize = 2048;

fn read_request(stream: &mut TcpStream, max_body: usize) -> Option<Request> {
    stream.set_read_timeout(Some(Duration::from_secs(30))).ok()?;
    let mut buf: Vec<u8> = Vec::with_capacity(READ_BUF);
    let mut chunk = [0u8; READ_BUF];
    // read headers
    let header_end;
    loop {
        match stream.read(&mut chunk) {
            Ok(0) => return None,
            Ok(n) => {
                buf.extend_from_slice(&chunk[..n]);
                if let Some(pos) = find_subslice(&buf, b"\r\n\r\n") {
                    header_end = pos + 4;
                    break;
                }
                if buf.len() > 16 * 1024 {
                    return None; // header too large
                }
            }
            Err(_) => return None,
        }
    }
    let head_text = String::from_utf8_lossy(&buf[..header_end]).to_string();
    let mut lines = head_text.lines();
    let first = lines.next()?;
    let mut parts = first.split_whitespace();
    let method = parts.next()?.to_string();
    let path = parts.next()?.to_string();
    let mut headers: Vec<(String, String)> = Vec::new();
    let mut content_length: usize = 0;
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            let k = k.trim().to_string();
            let v = v.trim().to_string();
            if k.eq_ignore_ascii_case("content-length") {
                content_length = v.parse().unwrap_or(0);
            }
            headers.push((k, v));
        }
    }
    if content_length > max_body {
        return Some(Request {
            method,
            path,
            headers,
            body: Vec::new(),
        });
    }
    let mut body: Vec<u8> = buf[header_end..].to_vec();
    while body.len() < content_length {
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => body.extend_from_slice(&chunk[..n]),
            Err(_) => break,
        }
    }
    body.truncate(content_length);
    Some(Request { method, path, headers, body })
}

fn find_subslice(hay: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || hay.len() < needle.len() {
        return None;
    }
    hay.windows(needle.len()).position(|w| w == needle)
}

pub type Handler = Arc<dyn Fn(&Request, &mut TcpStream) + Send + Sync>;

pub fn serve(
    listener: TcpListener,
    workers: usize,
    max_body: usize,
    handler: Handler,
    shutdown: Arc<AtomicBool>,
) {
    let (tx, rx) = mpsc::sync_channel::<TcpStream>(workers * 4 + 16);
    let rx = Arc::new(std::sync::Mutex::new(rx));
    let mut handles = Vec::new();
    for _ in 0..workers.max(1) {
        let rx = rx.clone();
        let handler = handler.clone();
        let shutdown = shutdown.clone();
        let h = std::thread::Builder::new()
            .stack_size(64 * 1024)
            .spawn(move || loop {
                if shutdown.load(Ordering::Relaxed) {
                    break;
                }
                let stream_opt = {
                    let guard = rx.lock().unwrap();
                    guard.recv()
                };
                let mut stream = match stream_opt {
                    Ok(s) => s,
                    Err(_) => break,
                };
                if let Some(req) = read_request(&mut stream, max_body) {
                    handler(&req, &mut stream);
                }
                let _ = stream.flush();
            })
            .expect("spawn worker");
        handles.push(h);
    }
    listener.set_nonblocking(true).ok();
    while !shutdown.load(Ordering::Relaxed) {
        match listener.accept() {
            Ok((stream, _)) => {
                let _ = stream.set_nonblocking(false);
                let _ = stream.set_nodelay(true);
                if tx.send(stream).is_err() {
                    break;
                }
            }
            Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(2));
            }
            Err(_) => {
                std::thread::sleep(Duration::from_millis(2));
            }
        }
    }
    drop(tx);
    for h in handles {
        let _ = h.join();
    }
}


/// Chunked transfer-encoding writer for responses of unknown length
/// (streaming translation of spooled upstream bodies).
pub struct ChunkedWriter<'a> {
    stream: &'a mut TcpStream,
    wrote_head: bool,
    status: u16,
    content_type: String,
}

impl<'a> ChunkedWriter<'a> {
    pub fn new(stream: &'a mut TcpStream, status: u16, content_type: &str) -> Self {
        ChunkedWriter { stream, wrote_head: false, status, content_type: content_type.to_string() }
    }
    fn ensure_head(&mut self) {
        if !self.wrote_head {
            let head = format!(
                "HTTP/1.1 {} {}\r\nContent-Type: {}\r\nTransfer-Encoding: chunked\r\nCache-Control: no-cache\r\nConnection: close\r\n\r\n",
                self.status, reason(self.status), self.content_type
            );
            let _ = self.stream.write_all(head.as_bytes());
            self.wrote_head = true;
        }
    }
    pub fn write_chunk(&mut self, data: &[u8]) {
        if data.is_empty() { return; }
        self.ensure_head();
        let _ = self.stream.write_all(format!("{:x}\r\n", data.len()).as_bytes());
        let _ = self.stream.write_all(data);
        let _ = self.stream.write_all(b"\r\n");
        let _ = self.stream.flush();
    }
    pub fn finish(&mut self) {
        self.ensure_head();
        let _ = self.stream.write_all(b"0\r\n\r\n");
        let _ = self.stream.flush();
    }
}

/// Write a spooled file as the response body with Content-Length,
/// copying in bounded chunks (never loads the file into RAM).
pub fn write_file_response(stream: &mut TcpStream, status: u16, content_type: &str, path: &std::path::Path) {
    let len = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    let head = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        status, reason(status), content_type, len
    );
    let _ = stream.write_all(head.as_bytes());
    if let Ok(mut f) = std::fs::File::open(path) {
        let mut buf = [0u8; 8192];
        loop {
            match f.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => { if stream.write_all(&buf[..n]).is_err() { break; } }
                Err(_) => break,
            }
        }
    }
    let _ = stream.flush();
}
