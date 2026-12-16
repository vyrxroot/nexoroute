// Copyright (c) 2026 Alireza Mohammadi Sani (@vyrxroot). All rights reserved.
// NEXOROUTE Source-Available License v1.0 — see LICENSE. No redistribution.
//! Native HTTPS client transport using rustls (TLS 1.2/1.3) with the
//! webpki root store. Falls back to plain HTTP for http:// base URLs.
//! This lets NEXOROUTE talk directly to real provider APIs
//! (api.openai.com, api.anthropic.com, generativelanguage.googleapis.com…)
//! with no local TLS proxy in front.

use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::OnceLock;
use std::time::Duration;

pub struct TlsConfig {
    pub client: std::sync::Arc<rustls::ClientConfig>,
}

static TLS_CFG: OnceLock<TlsConfig> = OnceLock::new();

pub fn tls_config() -> &'static TlsConfig {
    TLS_CFG.get_or_init(|| {
        let mut roots = rustls::RootCertStore::empty();
        roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        let cfg = rustls::ClientConfig::builder()
            .with_root_certificates(roots)
            .with_no_client_auth();
        TlsConfig { client: std::sync::Arc::new(cfg) }
    })
}

/// A connected stream: either plain TCP or TLS-wrapped TCP.
pub enum Conn {
    Plain(TcpStream),
    Tls(Box<rustls::StreamOwned<rustls::ClientConnection, TcpStream>>),
}

impl Read for Conn {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        match self {
            Conn::Plain(s) => s.read(buf),
            Conn::Tls(s) => s.read(buf),
        }
    }
}

impl Write for Conn {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        match self {
            Conn::Plain(s) => s.write(buf),
            Conn::Tls(s) => s.write(buf),
        }
    }
    fn flush(&mut self) -> std::io::Result<()> {
        match self {
            Conn::Plain(s) => s.flush(),
            Conn::Tls(s) => s.flush(),
        }
    }
}

/// Connect to host:port, wrapping in TLS when `tls` is true.
/// Returns Err(String) on any failure.
pub fn connect(host: &str, port: u16, tls: bool, timeout_ms: u64) -> Result<Conn, String> {
    let timeout = Duration::from_millis(timeout_ms.max(50));
    let addr = format!("{}:{}", host, port);
    let tcp = TcpStream::connect(&addr).map_err(|e| format!("connect {}: {}", addr, e))?;
    tcp.set_read_timeout(Some(timeout)).ok();
    tcp.set_write_timeout(Some(timeout)).ok();
    tcp.set_nodelay(true).ok();
    if !tls {
        return Ok(Conn::Plain(tcp));
    }
    let server_name = rustls::pki_types::ServerName::try_from(host.to_string())
        .map_err(|e| format!("bad server name {}: {}", host, e))?;
    let conn = rustls::ClientConnection::new(tls_config().client.clone(), server_name)
        .map_err(|e| format!("tls client: {}", e))?;
    let stream = rustls::StreamOwned::new(conn, tcp);
    Ok(Conn::Tls(Box::new(stream)))
}
