// Copyright (c) 2026 Alireza Mohammadi Sani (@vyrxroot). All rights reserved.
// NEXOROUTE Source-Available License v1.0 — see LICENSE. No redistribution.
// NEXOROUTE — One Infrastructure. Every Model. Every Agent.
// Universal AI gateway: quota-aware auto-switching, pinned mode,
// tireless failover (10-minute retry budget), fast probing, MCP,
// agents, combos, RTK compression. Single binary, std-only HTTP.

mod config;
mod crypto;
mod dashboard;
mod guardrail;
mod handlers;
mod http_server;
mod mcp;
mod metrics;
mod prober;
mod providers;
mod router;
mod rtk;
mod semcache;
mod state;
mod storage;
mod tls_client;
mod translate;
mod util;
mod vkeys;

use std::net::TcpListener;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let mut cfg_path = std::env::var("NEXOROUTE_CONFIG").unwrap_or_else(|_| "nexoroute.json".to_string());
    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--config" => {
                if i + 1 < args.len() {
                    cfg_path = args[i + 1].clone();
                    i += 1;
                }
            }
            "--help" | "-h" => {
                println!("NEXOROUTE 3.0.0 — One Infrastructure. Every Model. Every Agent.");
                println!("Source-available under the NEXOROUTE License v1.0 (see LICENSE). No redistribution.");
                println!("Usage: nexoroute [--config nexoroute.json]");
                println!("Dashboard: http://127.0.0.1:20128/");
                return;
            }
            _ => {}
        }
        i += 1;
    }

    let mut cfg = config::Config::load(&cfg_path);
    if let Ok(p) = std::env::var("PORT") { if let Ok(v) = p.parse::<u16>() { cfg.port = v; } }
    if let Ok(h) = std::env::var("HOST") { if !h.trim().is_empty() { cfg.host = h; } }
    let port = cfg.port;
    let host = cfg.host.clone();
    let workers = cfg.workers.max(1);
    let max_body = cfg.max_body_bytes;
    let state = Arc::new(state::AppState::new(cfg));

    // prober thread (tiny stack)
    {
        let st = state.clone();
        let _ = std::thread::Builder::new()
            .name("nexoroute-prober".into())
            .stack_size(64 * 1024)
            .spawn(move || {
                st.probe_running.store(true, Ordering::Relaxed);
                prober::run_prober(st);
            });
    }

    let addr = format!("{}:{}", host, port);
    let listener = match TcpListener::bind(&addr) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("[nexoroute] bind {} failed: {}", addr, e);
            std::process::exit(1);
        }
    };
    println!("[nexoroute] NEXOROUTE 3.0.0 — One Infrastructure. Every Model. Every Agent.");
    println!("[nexoroute] listening on http://{}", addr);
    println!("[nexoroute] dashboard: http://{}/", addr);
    println!("[nexoroute] providers={} agents={} combos={}", state.providers.len(), state.cfg.agents.len(), state.cfg.combos.len());
    println!("[nexoroute] rss={} KB", util::rss_kb());

    let shutdown = Arc::new(AtomicBool::new(false));
    let handler_state = state.clone();
    let handler: http_server::Handler = Arc::new(move |req: &http_server::Request, stream: &mut std::net::TcpStream| {
        handlers::handle(handler_state.clone(), req, stream);
    });
    http_server::serve(listener, workers, max_body, handler, shutdown);
}
