// Copyright (c) 2026 Alireza Mohammadi Sani (@vyrxroot). All rights reserved.
// NEXOROUTE Source-Available License v1.0 — see LICENSE. No redistribution.
//! HTTP handlers: OpenAI/Anthropic/Gemini/Responses-compatible chat with
//! a 10-minute retry budget and tireless failover, virtual keys,
//! guardrails, conditional routing, semantic cache, media passthrough,
//! MCP, A2A, metrics, admin APIs and the dashboard.

use crate::dashboard::DASHBOARD_HTML;
use crate::guardrail::{self, Verdict};
use crate::http_server::{Request, Response, StreamWriter};
use crate::mcp;
use crate::metrics;
use crate::prober;
use crate::providers;
use crate::router;
use crate::rtk;
use crate::state::{AppState, LogEntry};
use crate::translate;
use crate::util::{est_tokens, get_bool, get_str, now_ms, rss_kb};
use serde_json::{json, Value};
use std::io::Write;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};

pub const VERSION: &str = "3.0.0";

/// Auth context resolved per request.
struct AuthCtx {
    vkey_idx: Option<usize>,
    vkey_name: String,
}

pub fn handle(state: Arc<AppState>, req: &Request, stream: &mut std::net::TcpStream) {
    let path = req.path.split('?').next().unwrap_or("/").to_string();
    let method = req.method.as_str();

    // ---- auth: virtual keys first, then legacy api_keys ----
    let presented = req
        .header("Authorization")
        .and_then(|h| h.strip_prefix("Bearer "))
        .or_else(|| req.header("x-api-key"))
        .unwrap_or("")
        .to_string();
    let mut auth = AuthCtx { vkey_idx: None, vkey_name: String::new() };
    if path.starts_with("/v1") || path.starts_with("/mcp") || path.starts_with("/a2a") {
        if let Some(idx) = state.vkeys.find(&presented) {
            auth.vkey_idx = Some(idx);
            auth.vkey_name = state.vkeys.keys[idx].cfg.name.clone();
        } else if !state.cfg.api_keys.is_empty() {
            if !state.cfg.api_keys.iter().any(|k| k == presented.as_str()) {
                let _ = crate::http_server::write_response(stream, &Response::json(401, r#"{"error":{"message":"invalid api key"}}"#));
                return;
            }
        } else if !state.vkeys.is_empty() {
            // virtual keys configured but none presented/matched
            let _ = crate::http_server::write_response(stream, &Response::json(401, r#"{"error":{"message":"invalid virtual key"}}"#));
            return;
        }
    }
    // admin endpoints require admin_key when configured
    let is_admin_path = path.starts_with("/api/");
    if is_admin_path {
        if let Some(ak) = &state.cfg.admin_key {
            if !ak.is_empty() && presented != *ak {
                let _ = crate::http_server::write_response(stream, &Response::json(401, r#"{"error":{"message":"admin key required"}}"#));
                return;
            }
        }
    }

    match (method, path.as_str()) {
        ("GET", "/") => {
            let _ = crate::http_server::write_response(stream, &Response::html(200, DASHBOARD_HTML));
        }
        ("GET", "/health") => {
            let _ = crate::http_server::write_response(stream, &Response::json(200, &json!({"status":"ok","version":VERSION}).to_string()));
        }
        ("GET", "/metrics") => {
            let body = metrics::render(&state);
            let _ = crate::http_server::write_response(stream, &Response::text(200, &body));
        }
        ("GET", "/v1/models") => {
            let _ = crate::http_server::write_response(stream, &Response::json(200, &models_json(&state)));
        }
        ("POST", "/v1/chat/completions") => {
            handle_chat(state, req, stream, ChatKind::OpenAi, &auth);
        }
        ("POST", "/v1/messages") => {
            handle_chat(state, req, stream, ChatKind::Anthropic, &auth);
        }
        ("POST", "/v1/responses") => {
            handle_responses(state, req, stream, &auth);
        }
        ("POST", "/v1/embeddings") => {
            handle_embeddings(state, req, stream, &auth);
        }
        ("POST", "/v1/images/generations") => {
            handle_passthrough(state, req, stream, "/v1/images/generations", &auth);
        }
        ("POST", "/v1/audio/speech") => {
            handle_passthrough(state, req, stream, "/v1/audio/speech", &auth);
        }
        ("POST", "/v1/audio/transcriptions") => {
            handle_passthrough(state, req, stream, "/v1/audio/transcriptions", &auth);
        }
        ("POST", "/v1/rerank") => {
            handle_passthrough(state, req, stream, "/v1/rerank", &auth);
        }
        ("POST", "/v1/moderations") => {
            handle_passthrough(state, req, stream, "/v1/moderations", &auth);
        }
        ("POST", "/v1/compress") => {
            let v: Value = serde_json::from_slice(&req.body).unwrap_or(Value::Null);
            let text = get_str(&v, "text").unwrap_or_default();
            let out = rtk::compress(&text);
            let _ = crate::http_server::write_response(stream, &Response::json(200, &json!({"compressed": out, "saved_chars": text.len().saturating_sub(out.len())}).to_string()));
        }
        ("POST", "/mcp") => {
            let v: Value = serde_json::from_slice(&req.body).unwrap_or(Value::Null);
            let out = mcp::handle_mcp(&state, &v);
            let _ = crate::http_server::write_response(stream, &Response::json(200, &out.to_string()));
        }
        ("GET", "/.well-known/agent-card.json") => {
            handle_agent_card(&state, stream);
        }
        ("POST", "/a2a") => {
            handle_a2a(state, req, stream, &auth);
        }
        ("GET", "/api/stats") => {
            let _ = crate::http_server::write_response(stream, &Response::json(200, &stats_json(&state)));
        }
        ("GET", "/api/agents") => {
            let agents: Vec<Value> = state.cfg.agents.iter().map(|a| json!({
                "id": a.id, "model": a.model, "cascade": a.cascade,
                "daily_budget_usd": a.daily_budget_usd,
            })).collect();
            let _ = crate::http_server::write_response(stream, &Response::json(200, &json!({"agents": agents}).to_string()));
        }
        ("GET", "/api/vkeys") => {
            let keys: Vec<Value> = (0..state.vkeys.keys.len()).map(|i| state.vkeys.snapshot(i)).collect();
            let _ = crate::http_server::write_response(stream, &Response::json(200, &json!({"virtual_keys": keys}).to_string()));
        }
        ("POST", "/api/routing") => {
            let v: Value = serde_json::from_slice(&req.body).unwrap_or(Value::Null);
            let mode = get_str(&v, "mode").unwrap_or_else(|| "auto".into());
            let provider = get_str(&v, "provider");
            {
                let mut m = state.routing_mode.lock().unwrap();
                *m = if mode == "pinned" { "pinned".into() } else { "auto".into() };
            }
            if let Some(p) = provider {
                let mut pin = state.pinned_provider.lock().unwrap();
                *pin = Some(p);
            }
            let _ = crate::http_server::write_response(stream, &Response::json(200, &json!({"ok":true,"mode":mode}).to_string()));
        }
        ("POST", "/api/probe") => {
            let n = prober::probe_all_now(&state);
            let _ = crate::http_server::write_response(stream, &Response::json(200, &json!({"ok":true,"probed":n}).to_string()));
        }
        ("GET", "/api/log") => {
            let filter = query_param(&req.path, "q").unwrap_or_default();
            let limit: usize = query_param(&req.path, "limit").and_then(|s| s.parse().ok()).unwrap_or(100);
            if let Some(st) = &state.storage {
                let rows = st.recent(limit.min(1000), &filter);
                let _ = crate::http_server::write_response(stream, &Response::json(200, &json!({"log": rows, "source": "sqlite"}).to_string()));
            } else {
                let entries = state.log.lock().unwrap().recent(limit.min(1000));
                let arr: Vec<Value> = entries.iter().filter(|e| {
                    filter.is_empty()
                        || e.provider.contains(&filter)
                        || e.model.contains(&filter)
                        || e.path.contains(&filter)
                        || e.agent.contains(&filter)
                }).map(log_json).collect();
                let _ = crate::http_server::write_response(stream, &Response::json(200, &json!({"log": arr, "source": "memory"}).to_string()));
            }
        }
        ("GET", "/api/guardrail") => {
            let _ = crate::http_server::write_response(stream, &Response::json(200, &json!({
                "enabled": state.cfg.guardrails.enabled,
                "mode": state.cfg.guardrails.mode,
                "redact_pii": state.cfg.guardrails.redact_pii,
                "block_injection": state.cfg.guardrails.block_injection,
                "hits": state.guardrail_hits.load(Ordering::Relaxed),
                "blocks": state.guardrail_blocks.load(Ordering::Relaxed),
            }).to_string()));
        }
        ("POST", "/api/guardrail/check") => {
            let v: Value = serde_json::from_slice(&req.body).unwrap_or(Value::Null);
            let text = get_str(&v, "text").unwrap_or_default();
            let verdict = match guardrail::check(&state.cfg.guardrails, &text) {
                Verdict::Allow => json!({"verdict":"allow"}),
                Verdict::Block(r) => json!({"verdict":"block","reason":r}),
                Verdict::Redact(r) => json!({"verdict":"redact","text":r}),
            };
            let _ = crate::http_server::write_response(stream, &Response::json(200, &verdict.to_string()));
        }
        _ => {
            // Gemini native passthrough: /v1beta/models/{model}:generateContent
            if method == "POST" && path.starts_with("/v1beta/models/") && path.contains(":generateContent") {
                handle_gemini_native(state, req, stream, &auth);
            } else {
                let _ = crate::http_server::write_response(stream, &Response::json(404, r#"{"error":{"message":"not found"}}"#));
            }
        }
    }
}

fn query_param(path: &str, key: &str) -> Option<String> {
    let q = path.split('?').nth(1)?;
    for pair in q.split('&') {
        let mut it = pair.splitn(2, '=');
        if it.next() == Some(key) {
            return it.next().map(|s| s.to_string());
        }
    }
    None
}

fn log_json(e: &LogEntry) -> Value {
    json!({
        "ts_ms": e.ts_ms, "method": e.method, "path": e.path,
        "provider": e.provider, "model": e.model, "status": e.status,
        "latency_ms": e.latency_ms, "tokens_in": e.tokens_in,
        "tokens_out": e.tokens_out, "cost_micro": e.cost_micro,
        "agent": e.agent, "cached": e.cached, "attempts": e.attempts,
        "vkey": e.vkey,
    })
}

fn models_json(state: &AppState) -> String {
    let mut data = Vec::new();
    for p in &state.providers {
        for m in &p.models {
            data.push(json!({"id": m, "object": "model", "owned_by": p.id}));
        }
    }
    for v in router::VIRTUAL {
        data.push(json!({"id": v, "object": "model", "owned_by": "nexoroute"}));
    }
    json!({"object":"list","data":data}).to_string()
}

fn stats_json(state: &AppState) -> String {
    let providers: Vec<Value> = state.providers.iter().map(|p| {
        json!({
            "id": p.id, "kind": p.kind, "enabled": p.enabled,
            "req_today": p.req_today.load(Ordering::Relaxed),
            "tok_today": p.tok_today.load(Ordering::Relaxed),
            "req_total": p.req_total.load(Ordering::Relaxed),
            "err_total": p.err_total.load(Ordering::Relaxed),
            "quota_daily_requests": p.quota_daily_requests,
            "quota_daily_tokens": p.quota_daily_tokens,
            "quota_rpm": p.quota_rpm,
            "in_cooldown": p.in_cooldown(),
            "keys_total": p.secrets.len(),
            "keys_available": p.keys_available(),
            "oauth_accounts": p.oauth_accounts.len(),
            "oauth_available": p.oauth_available(),
            "inflight": p.inflight.load(Ordering::Relaxed),
            "weight": p.weight,
            "max_concurrent": p.max_concurrent,
            "ewma_latency_ms": p.ewma_latency_ms.load(Ordering::Relaxed),
            "data_policy": p.data_policy,
            "models": p.models,
        })
    }).collect();

    let mut models = Vec::new();
    {
        let names = state.model_names.lock().unwrap();
        for (i, name) in names.iter().enumerate() {
            let h = &state.model_health[i];
            let owner = state.providers.iter()
                .find(|p| p.models.iter().any(|m| m == name))
                .map(|p| p.id.clone()).unwrap_or_default();
            models.push(json!({
                "model": name, "provider": owner,
                "alive": h.is_alive(),
                "latency_ms": h.latency(),
                "probes": h.probes.load(Ordering::Relaxed),
                "ok_probes": h.ok_probes.load(Ordering::Relaxed),
                "last_ok_ms": h.last_ok_ms.load(Ordering::Relaxed),
            }));
        }
    }

    let log_snapshot = state.log.lock().unwrap().recent(100);
    let mut by_provider: std::collections::HashMap<String, (u64, u64, u64)> = std::collections::HashMap::new();
    let mut by_model: std::collections::HashMap<String, (u64, u64)> = std::collections::HashMap::new();
    let mut lat_sum: u64 = 0;
    let mut lat_n: u64 = 0;
    let mut lat_max: u64 = 0;
    let mut tok_in: u64 = 0;
    let mut tok_out: u64 = 0;
    for e in &log_snapshot {
        let pe = by_provider.entry(e.provider.clone()).or_insert((0, 0, 0));
        pe.0 += 1;
        if e.status >= 400 { pe.1 += 1; }
        pe.2 += e.cost_micro;
        let me = by_model.entry(e.model.clone()).or_insert((0, 0));
        me.0 += 1;
        me.1 += e.cost_micro;
        lat_sum += e.latency_ms;
        lat_n += 1;
        if e.latency_ms > lat_max { lat_max = e.latency_ms; }
        tok_in += e.tokens_in;
        tok_out += e.tokens_out;
    }
    let analytics = json!({
        "strategy": state.cfg.routing_strategy,
        "rtk_enabled": state.cfg.rtk_enabled,
        "avg_latency_ms": if lat_n > 0 { lat_sum / lat_n } else { 0 },
        "max_latency_ms": lat_max,
        "tokens_in": tok_in,
        "tokens_out": tok_out,
        "by_provider": by_provider.iter().map(|(k, v)| json!({"provider": k, "requests": v.0, "errors": v.1, "cost_micro": v.2})).collect::<Vec<_>>(),
        "by_model": by_model.iter().map(|(k, v)| json!({"model": k, "requests": v.0, "cost_micro": v.1})).collect::<Vec<_>>(),
    });

    let recent = state.log.lock().unwrap().recent(50);
    let recent_json: Vec<Value> = recent.iter().map(log_json).collect();
    let (cache_entries, cache_bytes) = state.cache.lock().unwrap().stats();
    let (sem_entries, sem_bytes) = state.semcache.lock().unwrap().stats();
    let vkeys: Vec<Value> = (0..state.vkeys.keys.len()).map(|i| state.vkeys.snapshot(i)).collect();

    json!({
        "version": VERSION,
        "uptime_secs": (now_ms() - state.started_ms) / 1000,
        "rss_kb": rss_kb(),
        "total_requests": state.total_requests.load(Ordering::Relaxed),
        "total_errors": state.total_errors.load(Ordering::Relaxed),
        "total_cost_micro": state.total_cost_micro.load(Ordering::Relaxed),
        "cache_hits": state.cache_hits.load(Ordering::Relaxed),
        "cache_misses": state.cache_misses.load(Ordering::Relaxed),
        "cache_entries": cache_entries,
        "cache_bytes": cache_bytes,
        "sem_hits": state.sem_hits.load(Ordering::Relaxed),
        "sem_entries": sem_entries,
        "sem_bytes": sem_bytes,
        "guardrail_hits": state.guardrail_hits.load(Ordering::Relaxed),
        "guardrail_blocks": state.guardrail_blocks.load(Ordering::Relaxed),
        "storage_enabled": state.storage.is_some(),
        "routing_mode": state.routing_mode.lock().unwrap().clone(),
        "pinned_provider": state.pinned_provider.lock().unwrap().clone(),
        "providers": providers,
        "models": models,
        "analytics": analytics,
        "virtual_keys": vkeys,
        "recent": recent_json,
    }).to_string()
}

#[derive(Clone, Copy, PartialEq)]
enum ChatKind {
    OpenAi,
    Anthropic,
    Responses,
}

struct ChatOutcome {
    status: u16,
    body: String,
    already_sent: bool,
    provider_id: String,
    model: String,
    tokens_in: u64,
    tokens_out: u64,
    cost_micro: u64,
    attempts: u32,
    latency_ms: u64,
}

/// Extract concatenated user-visible text from a chat body (for guardrail
/// and semantic cache).
fn request_text(body: &Value) -> String {
    let mut out = String::new();
    if let Some(arr) = body.get("messages").and_then(|m| m.as_array()) {
        for m in arr {
            out.push_str(&translate::content_text(m.get("content")));
            out.push('\n');
        }
    }
    if let Some(inp) = body.get("input") {
        match inp {
            Value::String(s) => out.push_str(s),
            Value::Array(a) => {
                for item in a {
                    out.push_str(&translate::content_text(item.get("content")));
                    out.push('\n');
                }
            }
            _ => {}
        }
    }
    out
}

fn handle_chat(state: Arc<AppState>, req: &Request, stream: &mut std::net::TcpStream, kind: ChatKind, auth: &AuthCtx) {
    let start = Instant::now();
    let raw_body: Value = match serde_json::from_slice(&req.body) {
        Ok(v) => v,
        Err(_) => {
            let _ = crate::http_server::write_response(stream, &Response::json(400, r#"{"error":{"message":"invalid json"}}"#));
            return;
        }
    };
    // per-request prefs read from the raw body before it is moved
    let prefs = router::prefs_from(&raw_body, &req.headers);
    // normalize to OpenAI chat shape
    let body_val: Value = if kind == ChatKind::Responses {
        translate::responses_to_openai(&raw_body)
    } else if kind == ChatKind::Anthropic {
        translate::anthropic_to_openai(&raw_body)
    } else {
        raw_body
    };
    let requested_model = get_str(&body_val, "model").unwrap_or_else(|| "smart".into());
    let stream_flag = get_bool(&body_val, "stream");
    let agent_id = req.header("X-Agent")
        .map(|s| s.to_string())
        .or_else(|| get_str(&body_val, "agent"))
        .or_else(|| requested_model.strip_prefix("agent:").map(|s| s.to_string()));
    let session_id = req.header("X-Session-Id").map(|s| s.to_string());
    let est_tok = router::estimate_prompt_tokens(&body_val);
    let text = request_text(&body_val);

    // ---- guardrail ----
    if state.cfg.guardrails.enabled {
        match guardrail::check(&state.cfg.guardrails, &text) {
            Verdict::Block(reason) => {
                state.guardrail_blocks.fetch_add(1, Ordering::Relaxed);
                state.guardrail_hits.fetch_add(1, Ordering::Relaxed);
                let _ = crate::http_server::write_response(stream, &Response::json(400, &json!({"error":{"message":format!("guardrail: {}", reason)}}).to_string()));
                return;
            }
            Verdict::Redact(_) => {
                state.guardrail_hits.fetch_add(1, Ordering::Relaxed);
            }
            Verdict::Allow => {}
        }
    }

    // ---- virtual key authorization ----
    if let Some(idx) = auth.vkey_idx {
        if let Err(e) = state.vkeys.authorize(idx, &requested_model, est_tok) {
            let _ = crate::http_server::write_response(stream, &Response::json(429, &json!({"error":{"message":e}}).to_string()));
            return;
        }
    }

    if let Some(aid) = &agent_id {
        if let Err(e) = state.agent_check(aid) {
            let _ = crate::http_server::write_response(stream, &Response::json(429, &json!({"error":{"message":e}}).to_string()));
            return;
        }
    }

    // global concurrency gate (0 = unlimited)
    if state.cfg.max_concurrent_total > 0 {
        let cur = state.global_inflight.load(Ordering::Relaxed);
        if cur >= state.cfg.max_concurrent_total {
            let _ = crate::http_server::write_response(stream, &Response::json(429, r#"{"error":{"message":"gateway concurrency limit reached"}}"#));
            return;
        }
        state.global_inflight.fetch_add(1, Ordering::Relaxed);
    }

    // ---- conditional routing (rules + canary) ----
    let hash_seed = crate::util::fnv1a(req.body.as_slice(), 0);
    let effective_model = router::conditional_model(&state, &req.headers, &text, est_tok, hash_seed)
        .unwrap_or_else(|| requested_model.clone());

    // ---- exact cache (non-streaming only) ----
    let cache_ttl = agent_id.as_ref()
        .and_then(|a| state.cfg.agent(a))
        .and_then(|a| a.cache_ttl_secs)
        .unwrap_or(state.cfg.cache_ttl_secs);
    let cache_key = if stream_flag {
        None
    } else {
        Some(crate::state::cache_key(&[
            &effective_model,
            agent_id.as_deref().unwrap_or(""),
            &String::from_utf8_lossy(&req.body),
        ]))
    };
    if let Some(key) = cache_key {
        if let Some(hit) = state.cache.lock().unwrap().get(key) {
            state.cache_hits.fetch_add(1, Ordering::Relaxed);
            state.total_requests.fetch_add(1, Ordering::Relaxed);
            if let Some(idx) = auth.vkey_idx {
                state.vkeys.charge(idx, 0, est_tok, true);
            }
            state.push_log(LogEntry {
                ts_ms: now_ms(), method: "POST".into(), path: req.path.clone(),
                provider: "cache".into(), model: effective_model.clone(), status: 200,
                latency_ms: start.elapsed().as_millis() as u64, tokens_in: 0, tokens_out: 0,
                cost_micro: 0, agent: agent_id.clone().unwrap_or_default(), cached: true, attempts: 0,
                vkey: auth.vkey_name.clone(),
            });
            let _ = crate::http_server::write_response(stream, &Response::json(200, &hit));
            if state.cfg.max_concurrent_total > 0 {
                state.global_inflight.fetch_sub(1, Ordering::Relaxed);
            }
            return;
        }
        state.cache_misses.fetch_add(1, Ordering::Relaxed);
    }

    // ---- semantic cache ----
    if state.cfg.semantic_cache.enabled && !stream_flag {
        let hit = state.semcache.lock().unwrap().get(&effective_model, &text);
        if let Some(body) = hit {
            state.sem_hits.fetch_add(1, Ordering::Relaxed);
            state.total_requests.fetch_add(1, Ordering::Relaxed);
            if let Some(idx) = auth.vkey_idx {
                state.vkeys.charge(idx, 0, est_tok, true);
            }
            state.push_log(LogEntry {
                ts_ms: now_ms(), method: "POST".into(), path: req.path.clone(),
                provider: "semcache".into(), model: effective_model.clone(), status: 200,
                latency_ms: start.elapsed().as_millis() as u64, tokens_in: 0, tokens_out: 0,
                cost_micro: 0, agent: agent_id.clone().unwrap_or_default(), cached: true, attempts: 0,
                vkey: auth.vkey_name.clone(),
            });
            let _ = crate::http_server::write_response(stream, &Response::json(200, &body));
            if state.cfg.max_concurrent_total > 0 {
                state.global_inflight.fetch_sub(1, Ordering::Relaxed);
            }
            return;
        }
    }


    // session stickiness: try previous provider/model first
    let mut candidates = router::resolve_prefs(&state, &effective_model, est_tok, agent_id.as_deref(), Some(&prefs));
    if let Some(sess) = &session_id {
        if let Some((pid, mid)) = state.session_get(sess) {
            if let Some(p) = state.provider_by_id(&pid) {
                let pos = candidates.iter().position(|c| c.provider.id == pid && c.model == mid);
                if let Some(i) = pos {
                    let c = candidates.remove(i);
                    candidates.insert(0, c);
                } else {
                    candidates.insert(0, router::Candidate { provider: p, model: mid, score: 0.0 });
                }
            }
        }
    }
    // virtual-key provider allowlist
    if let Some(idx) = auth.vkey_idx {
        candidates.retain(|c| state.vkeys.provider_allowed(idx, &c.provider.id));
    }

    if candidates.is_empty() {
        state.total_errors.fetch_add(1, Ordering::Relaxed);
        let _ = crate::http_server::write_response(stream, &Response::json(503, r#"{"error":{"message":"no provider available for model"}}"#));
        if state.cfg.max_concurrent_total > 0 {
            state.global_inflight.fetch_sub(1, Ordering::Relaxed);
        }
        return;
    }

    let retry_budget = Duration::from_secs(state.cfg.retry_budget_secs.max(1));
    let deadline = Instant::now() + retry_budget;
    let mut attempts: u32 = 0;
    let mut last_err = String::new();
    let mut outcome: Option<ChatOutcome> = None;

    'outer: loop {
        for cand in &candidates {
            if Instant::now() >= deadline {
                break 'outer;
            }
            let p = &cand.provider;
            if !p.enabled || p.in_cooldown() || !p.quota_ok(est_tok) {
                continue;
            }
            if !p.try_acquire() {
                continue;
            }
            attempts += 1;
            let mut wire = body_val.clone();
            wire["model"] = json!(cand.model);
            let wire_body = match p.kind.as_str() {
                "anthropic" => translate::openai_to_anthropic(&wire).to_string(),
                "gemini" => translate::openai_to_gemini(&wire).to_string(),
                _ => wire.to_string(),
            };
            let timeout_ms = (p.timeout_secs * 1000).max(1000);
            let t0 = Instant::now();
            if stream_flag {
                let mut writer = StreamWriter::new(stream);
                let mut collected = String::new();
                let mut total_bytes: u64 = 0;
                let res = providers::chat_stream(p, &wire_body, timeout_ms, &mut |chunk: &[u8]| {
                    // rolling bounded tail (last 8KB) for usage estimation; total counted separately
                    total_bytes = total_bytes.saturating_add(chunk.len() as u64);
                    collected.push_str(&String::from_utf8_lossy(chunk));
                    if collected.len() > 8192 {
                        let mut cut = collected.len() - 8192;
                        while cut < collected.len() && !collected.is_char_boundary(cut) { cut += 1; }
                        collected.drain(..cut);
                    }
                    writer.write_chunk(chunk);
                });
                match res {
                    Ok(lat) => {
                        writer.finish();
                        p.release();
                        p.record_ok(lat);
                        p.consume(est_tok);
                        let (ti, to) = { let (a, b) = usage_scan(&collected); if a > 0 || b > 0 { (a, b) } else { (est_tok, (total_bytes / 4).max(1)) } };
                        let cost = p.cost_micro(ti, to);
                        outcome = Some(ChatOutcome {
                            status: 200, body: String::new(), already_sent: true,
                            provider_id: p.id.clone(), model: cand.model.clone(),
                            tokens_in: ti, tokens_out: to, cost_micro: cost,
                            attempts, latency_ms: t0.elapsed().as_millis() as u64,
                        });
                        break 'outer;
                    }
                    Err(e) => {
                        p.release();
                        last_err = e.message();
                        p.record_err();
                        if e.status() == 429 {
                            p.trip_cooldown(60);
                        }
                        continue;
                    }
                }
            } else {
                match providers::chat(p, &wire_body, timeout_ms) {
                    Ok(res) => {
                        p.release();
                        p.record_ok(res.latency_ms);
                        p.consume(est_tok);
                        let fast = kind == ChatKind::OpenAi && !state.cfg.rtk_enabled;
                        if fast {
                            // Fast path: upstream already OpenAI-shaped. Forward
                            // verbatim -- from RAM if small, streamed from the
                            // spool file if large. Usage scanned without loading.
                            let (ti, to) = res.body.scan_usage();
                            let (ti, to) = if ti == 0 && to == 0 { (est_tok, (res.body.len() / 4).max(1)) } else { (ti, to) };
                            let cost = p.cost_micro(ti, to);
                            write_upstream_body(stream, 200, "application/json", &res.body);
                            outcome = Some(ChatOutcome {
                                status: 200, body: String::new(), already_sent: true,
                                provider_id: p.id.clone(), model: cand.model.clone(),
                                tokens_in: ti, tokens_out: to, cost_micro: cost,
                                attempts, latency_ms: t0.elapsed().as_millis() as u64,
                            });
                        } else if let Some(mem) = res.body.as_mem_str() {
                            let rv: Value = serde_json::from_str(mem).unwrap_or(Value::Null);
                            let (ti, to) = translate::usage_of(&rv);
                            let (ti, to) = if ti == 0 && to == 0 { (est_tok, est_tok / 2) } else { (ti, to) };
                            let mut out_body = match kind {
                                ChatKind::Anthropic => translate::to_anthropic_response(&rv, &cand.model).to_string(),
                                ChatKind::Responses => translate::openai_to_responses(&rv, &cand.model).to_string(),
                                ChatKind::OpenAi => translate::to_openai_response(&rv, &cand.model).to_string(),
                            };
                            let cost = p.cost_micro(ti, to);
                            if state.cfg.rtk_enabled {
                                out_body = rtk::compress(&out_body);
                            }
                            outcome = Some(ChatOutcome {
                                status: 200, body: out_body, already_sent: false,
                                provider_id: p.id.clone(), model: cand.model.clone(),
                                tokens_in: ti, tokens_out: to, cost_micro: cost,
                                attempts, latency_ms: t0.elapsed().as_millis() as u64,
                            });
                        } else {
                            // Large body + format translation: stream-translate
                            // from the spool file, chunk by chunk. RAM stays flat.
                            let target = match kind {
                                ChatKind::Anthropic => "anthropic",
                                ChatKind::Responses => "responses",
                                ChatKind::OpenAi => "openai",
                            };
                            let (ti, to) = stream_translate_spooled(&res.body, target, &cand.model, stream);
                            let (ti, to) = if ti == 0 && to == 0 { (est_tok, (res.body.len() / 4).max(1)) } else { (ti, to) };
                            let cost = p.cost_micro(ti, to);
                            outcome = Some(ChatOutcome {
                                status: 200, body: String::new(), already_sent: true,
                                provider_id: p.id.clone(), model: cand.model.clone(),
                                tokens_in: ti, tokens_out: to, cost_micro: cost,
                                attempts, latency_ms: t0.elapsed().as_millis() as u64,
                            });
                        }
                        break 'outer;
                    }
                    Err(e) => {
                        p.release();
                        last_err = e.message();
                        p.record_err();
                        if e.status() == 429 {
                            p.trip_cooldown(60);
                        }
                        continue;
                    }
                }
            }
        }
        if Instant::now() >= deadline {
            break;
        }
        let remain = deadline - Instant::now();
        std::thread::sleep(Duration::from_millis(200).min(remain));
    }

    if state.cfg.max_concurrent_total > 0 {
        state.global_inflight.fetch_sub(1, Ordering::Relaxed);
    }
    match outcome {
        Some(o) => {
            state.total_requests.fetch_add(1, Ordering::Relaxed);
            state.total_cost_micro.fetch_add(o.cost_micro, Ordering::Relaxed);
            if let Some(aid) = &agent_id {
                state.agent_charge(aid, o.cost_micro);
            }
            if let Some(idx) = auth.vkey_idx {
                state.vkeys.charge(idx, o.cost_micro, o.tokens_in + o.tokens_out, true);
                maybe_alert_vkey(&state, idx);
            }
            if let Some(sess) = &session_id {
                state.session_store(sess, &o.provider_id, &o.model);
            }
            if let Some(key) = cache_key {
                if !o.body.is_empty() && o.body.len() <= 65536 {
                    state.cache.lock().unwrap().put(key, o.body.clone(), cache_ttl);
                }
            }
            if state.cfg.semantic_cache.enabled && !o.body.is_empty() && o.body.len() <= 65536 {
                state.semcache.lock().unwrap().put(&effective_model, &text, o.body.clone());
            }
            state.push_log(LogEntry {
                ts_ms: now_ms(), method: "POST".into(), path: req.path.clone(),
                provider: o.provider_id.clone(), model: o.model.clone(), status: o.status,
                latency_ms: o.latency_ms, tokens_in: o.tokens_in, tokens_out: o.tokens_out,
                cost_micro: o.cost_micro, agent: agent_id.clone().unwrap_or_default(),
                cached: false, attempts: o.attempts, vkey: auth.vkey_name.clone(),
            });
            if !stream_flag {
                let resp = Response { status: o.status, content_type: "application/json".to_string(), body: o.body.into_bytes() };
                let _ = crate::http_server::write_response(stream, &resp);
            }
            let _ = stream.flush();
        }
        None => {
            state.total_errors.fetch_add(1, Ordering::Relaxed);
            if let Some(idx) = auth.vkey_idx {
                state.vkeys.charge(idx, 0, est_tok, false);
            }
            state.push_log(LogEntry {
                ts_ms: now_ms(), method: "POST".into(), path: req.path.clone(),
                provider: String::new(), model: effective_model.clone(), status: 504,
                latency_ms: start.elapsed().as_millis() as u64, tokens_in: 0, tokens_out: 0,
                cost_micro: 0, agent: agent_id.clone().unwrap_or_default(), cached: false, attempts,
                vkey: auth.vkey_name.clone(),
            });
            if !stream_flag {
                let msg = format!("all providers failed after {} attempts over {:?}: {}", attempts, retry_budget, last_err);
                let _ = crate::http_server::write_response(stream, &Response::json(504, &json!({"error":{"message":msg}}).to_string()));
            }
        }
    }
    crate::util::trim_heap();
}

fn maybe_alert_vkey(state: &AppState, idx: usize) {
    if state.cfg.alert_webhook.is_empty() {
        return;
    }
    if state.vkeys.should_alert(idx, state.cfg.alert_threshold) {
        let snap = state.vkeys.snapshot(idx);
        let payload = json!({
            "event": "budget_alert",
            "key": snap["name"],
            "team": snap["team"],
            "budget_fraction": snap["budget_fraction"],
            "cost_today_micro": snap["cost_today_micro"],
            "ts_ms": now_ms(),
        }).to_string();
        let url = state.cfg.alert_webhook.clone();
        std::thread::spawn(move || providers::fire_webhook(&url, &payload));
    }
}

fn handle_responses(state: Arc<AppState>, req: &Request, stream: &mut std::net::TcpStream, auth: &AuthCtx) {
    handle_chat(state, req, stream, ChatKind::Responses, auth);
}

/// Non-streaming chat used by MCP `chat` tool. Returns assistant text.
pub fn chat_once(state: &AppState, model: &str, messages: &Value, agent_id: Option<&str>, vkey_idx: Option<usize>) -> Result<String, String> {
    let body = json!({"model": model, "messages": messages});
    let est_tok = router::estimate_prompt_tokens(&body);
    if let Some(idx) = vkey_idx {
        state.vkeys.authorize(idx, model, est_tok)?;
    }
    let candidates = router::resolve(state, model, est_tok, agent_id);
    if candidates.is_empty() {
        return Err("no provider available".into());
    }
    let deadline = Instant::now() + Duration::from_secs(state.cfg.retry_budget_secs.max(1));
    let mut last_err = String::new();
    loop {
        for cand in &candidates {
            if Instant::now() >= deadline {
                return Err(format!("all providers failed: {}", last_err));
            }
            let p = &cand.provider;
            if !p.enabled || p.in_cooldown() || !p.quota_ok(est_tok) || !p.try_acquire() {
                continue;
            }
            let mut wire = body.clone();
            wire["model"] = json!(cand.model);
            let wire_body = match p.kind.as_str() {
                "anthropic" => translate::openai_to_anthropic(&wire).to_string(),
                "gemini" => translate::openai_to_gemini(&wire).to_string(),
                _ => wire.to_string(),
            };
            let timeout_ms = (p.timeout_secs * 1000).max(1000);
            match providers::chat(p, &wire_body, timeout_ms) {
                Ok(res) => {
                    p.release();
                    p.record_ok(res.latency_ms);
                    p.consume(est_tok);
                    let (ti, to) = res.body.scan_usage();
                    let text = if res.body.is_spooled() {
                        // Huge body: extract text by streaming the spool file
                        // (bounded RAM) instead of parsing the whole JSON.
                        extract_text_to_string(&res.body)
                    } else {
                        let rv: Value = serde_json::from_str(&res.body.to_string_lossy()).unwrap_or(Value::Null);
                        let openai = translate::to_openai_response(&rv, &cand.model);
                        openai.get("choices").and_then(|c| c.as_array()).and_then(|a| a.first())
                            .and_then(|c| c.get("message")).and_then(|m| m.get("content")).and_then(|c| c.as_str())
                            .unwrap_or("").to_string()
                    };
                    let cost = p.cost_micro(ti, to);
                    state.total_requests.fetch_add(1, Ordering::Relaxed);
                    state.total_cost_micro.fetch_add(cost, Ordering::Relaxed);
                    if let Some(idx) = vkey_idx {
                        state.vkeys.charge(idx, cost, ti + to, true);
                    }
                    return Ok(text);
                }
                Err(e) => {
                    p.release();
                    last_err = e.message();
                    p.record_err();
                    if e.status() == 429 {
                        p.trip_cooldown(60);
                    }
                }
            }
        }
        if Instant::now() >= deadline {
            return Err(format!("all providers failed: {}", last_err));
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

fn handle_embeddings(state: Arc<AppState>, req: &Request, stream: &mut std::net::TcpStream, auth: &AuthCtx) {
    let v: Value = serde_json::from_slice(&req.body).unwrap_or(Value::Null);
    let model = get_str(&v, "model").unwrap_or_else(|| "text-embedding-3-small".into());
    let input = match v.get("input") {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(a)) => a.first().and_then(|x| x.as_str()).unwrap_or("").to_string(),
        _ => String::new(),
    };
    // try a real provider first (any enabled non-demo provider with the model)
    let est_tok = est_tokens(&input) as u64;
    if let Some(idx) = auth.vkey_idx {
        if let Err(e) = state.vkeys.authorize(idx, &model, est_tok) {
            let _ = crate::http_server::write_response(stream, &Response::json(429, &json!({"error":{"message":e}}).to_string()));
            return;
        }
    }
    let candidates = router::resolve(&state, &model, est_tok, None);
    for cand in &candidates {
        let p = &cand.provider;
        if p.kind == "demo" || !p.enabled || p.in_cooldown() {
            continue;
        }
        if !p.try_acquire() {
            continue;
        }
        let mut wire = v.clone();
        wire["model"] = json!(cand.model);
        match providers::passthrough(p, "POST", "/v1/embeddings", Some(&wire.to_string()), (p.timeout_secs * 1000).max(1000)) {
            Ok(res) => {
                p.release();
                p.record_ok(res.latency_ms);
                p.consume(est_tok);
                let (ti, _) = res.body.scan_usage();
                let cost = p.cost_micro(ti.max(est_tok), 0);
                state.total_requests.fetch_add(1, Ordering::Relaxed);
                state.total_cost_micro.fetch_add(cost, Ordering::Relaxed);
                if let Some(idx) = auth.vkey_idx {
                    state.vkeys.charge(idx, cost, ti.max(est_tok), true);
                }
                state.push_log(LogEntry {
                    ts_ms: now_ms(), method: "POST".into(), path: req.path.clone(),
                    provider: p.id.clone(), model: cand.model.clone(), status: 200,
                    latency_ms: res.latency_ms, tokens_in: ti.max(est_tok), tokens_out: 0,
                    cost_micro: cost, agent: String::new(), cached: false, attempts: 1,
                    vkey: auth.vkey_name.clone(),
                });
                write_upstream_body(stream, 200, "application/json", &res.body);
                return;
            }
            Err(_) => {
                p.release();
                p.record_err();
            }
        }
    }
    // local deterministic fallback (demo-grade)
    let mut emb = Vec::with_capacity(64);
    let mut h = crate::util::fnv1a(input.as_bytes(), 0);
    for _ in 0..64 {
        h = h.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        emb.push(((h >> 33) as f64 / u32::MAX as f64) * 2.0 - 1.0);
    }
    let out = json!({
        "object": "list",
        "data": [{"object":"embedding","index":0,"embedding": emb}],
        "model": model,
        "usage": {"prompt_tokens": est_tokens(&input), "total_tokens": est_tokens(&input)}
    });
    state.total_requests.fetch_add(1, Ordering::Relaxed);
    let _ = crate::http_server::write_response(stream, &Response::json(200, &out.to_string()));
}

/// Media/tool passthrough: forward to the first healthy provider that
/// supports the path (any non-demo provider), with failover.
fn handle_passthrough(state: Arc<AppState>, req: &Request, stream: &mut std::net::TcpStream, path: &str, auth: &AuthCtx) {
    let v: Value = serde_json::from_slice(&req.body).unwrap_or(Value::Null);
    let model = get_str(&v, "model").unwrap_or_else(|| "smart".into());
    let est_tok = router::estimate_prompt_tokens(&v);
    if let Some(idx) = auth.vkey_idx {
        if let Err(e) = state.vkeys.authorize(idx, &model, est_tok) {
            let _ = crate::http_server::write_response(stream, &Response::json(429, &json!({"error":{"message":e}}).to_string()));
            return;
        }
    }
    let candidates = router::resolve(&state, &model, est_tok, None);
    let mut last_err = String::new();
    for cand in &candidates {
        let p = &cand.provider;
        if p.kind == "demo" || !p.enabled || p.in_cooldown() || !p.try_acquire() {
            continue;
        }
        let mut wire = v.clone();
        wire["model"] = json!(cand.model);
        match providers::passthrough(p, "POST", path, Some(&wire.to_string()), (p.timeout_secs * 1000).max(1000)) {
            Ok(res) => {
                p.release();
                p.record_ok(res.latency_ms);
                p.consume(est_tok);
                state.total_requests.fetch_add(1, Ordering::Relaxed);
                state.push_log(LogEntry {
                    ts_ms: now_ms(), method: "POST".into(), path: req.path.clone(),
                    provider: p.id.clone(), model: cand.model.clone(), status: 200,
                    latency_ms: res.latency_ms, tokens_in: est_tok, tokens_out: 0,
                    cost_micro: 0, agent: String::new(), cached: false, attempts: 1,
                    vkey: auth.vkey_name.clone(),
                });
                write_upstream_body(stream, 200, "application/json", &res.body);
                return;
            }
            Err(e) => {
                p.release();
                last_err = e.message();
                p.record_err();
            }
        }
    }
    let _ = crate::http_server::write_response(stream, &Response::json(502, &json!({"error":{"message":format!("no provider for {}: {}", path, last_err)}}).to_string()));
}

/// Gemini native endpoint: POST /v1beta/models/{model}:generateContent
fn handle_gemini_native(state: Arc<AppState>, req: &Request, stream: &mut std::net::TcpStream, auth: &AuthCtx) {
    // extract model from path
    let model = req.path
        .strip_prefix("/v1beta/models/")
        .and_then(|s| s.split(':').next())
        .unwrap_or("gemini-1.5-flash")
        .to_string();
    let v: Value = serde_json::from_slice(&req.body).unwrap_or(Value::Null);
    let est_tok = router::estimate_prompt_tokens(&v);
    if let Some(idx) = auth.vkey_idx {
        if let Err(e) = state.vkeys.authorize(idx, &model, est_tok) {
            let _ = crate::http_server::write_response(stream, &Response::json(429, &json!({"error":{"message":e}}).to_string()));
            return;
        }
    }
    let candidates = router::resolve(&state, &model, est_tok, None);
    let mut last_err = String::new();
    for cand in &candidates {
        let p = &cand.provider;
        if !p.enabled || p.in_cooldown() || !p.try_acquire() {
            continue;
        }
        let path = format!("/v1beta/models/{}:generateContent", cand.model);
        let body = if p.kind == "gemini" {
            v.to_string()
        } else {
            // translate gemini -> openai -> provider format
            let openai = gemini_to_openai(&v, &cand.model);
            match p.kind.as_str() {
                "anthropic" => translate::openai_to_anthropic(&openai).to_string(),
                _ => openai.to_string(),
            }
        };
        let upath = if p.kind == "gemini" { path } else if p.kind == "anthropic" { "/v1/messages".into() } else { "/v1/chat/completions".into() };
        match providers::passthrough(p, "POST", &upath, Some(&body), (p.timeout_secs * 1000).max(1000)) {
            Ok(res) => {
                p.release();
                p.record_ok(res.latency_ms);
                p.consume(est_tok);
                let (ti, to) = res.body.scan_usage();
                let cost = p.cost_micro(ti.max(est_tok), to);
                state.total_requests.fetch_add(1, Ordering::Relaxed);
                state.total_cost_micro.fetch_add(cost, Ordering::Relaxed);
                if let Some(idx) = auth.vkey_idx {
                    state.vkeys.charge(idx, cost, ti.max(est_tok) + to, true);
                }
                let mut gemini_sent = false;
                let out = if p.kind == "gemini" {
                    match &res.body {
                        providers::UpstreamBody::Mem(s) => s.clone(),
                        providers::UpstreamBody::Spool(_) => { gemini_sent = true; let _ = stream_translate_spooled(&res.body, "gemini", &cand.model, stream); String::new() }
                    }
                } else if res.body.is_spooled() {
                    // Large non-Gemini body: stream-translate from the spool
                    // file instead of loading it into RAM.
                    gemini_sent = true;
                    let _ = stream_translate_spooled(&res.body, "gemini", &cand.model, stream);
                    String::new()
                } else {
                    let rv: Value = serde_json::from_str(&res.body.to_string_lossy()).unwrap_or(Value::Null);
                    translate::to_gemini_response(&rv, &cand.model).to_string()
                };
                state.push_log(LogEntry {
                    ts_ms: now_ms(), method: "POST".into(), path: req.path.clone(),
                    provider: p.id.clone(), model: cand.model.clone(), status: 200,
                    latency_ms: res.latency_ms, tokens_in: ti.max(est_tok), tokens_out: to,
                    cost_micro: cost, agent: String::new(), cached: false, attempts: 1,
                    vkey: auth.vkey_name.clone(),
                });
                if !gemini_sent { let _ = crate::http_server::write_response(stream, &Response::json(200, &out)); }
                return;
            }
            Err(e) => {
                p.release();
                last_err = e.message();
                p.record_err();
            }
        }
    }
    let _ = crate::http_server::write_response(stream, &Response::json(502, &json!({"error":{"message":format!("no provider for gemini model: {}", last_err)}}).to_string()));
}

fn gemini_to_openai(body: &Value, model: &str) -> Value {
    let mut msgs = Vec::new();
    if let Some(sys) = body.get("systemInstruction") {
        let t = translate::content_text(sys.get("parts"));
        if !t.is_empty() {
            msgs.push(json!({"role":"system","content":t}));
        }
    }
    if let Some(contents) = body.get("contents").and_then(|c| c.as_array()) {
        for c in contents {
            let role = if c.get("role").and_then(|r| r.as_str()) == Some("model") { "assistant" } else { "user" };
            msgs.push(json!({"role": role, "content": translate::content_text(c.get("parts"))}));
        }
    }
    let mut out = json!({"model": model, "messages": msgs});
    if let Some(gc) = body.get("generationConfig") {
        if let Some(t) = gc.get("temperature") { out["temperature"] = t.clone(); }
        if let Some(t) = gc.get("maxOutputTokens") { out["max_tokens"] = t.clone(); }
    }
    out
}

// ---------------------------------------------------------------------------
// A2A (agent-to-agent) — minimal JSON-RPC surface
// ---------------------------------------------------------------------------

fn handle_agent_card(state: &AppState, stream: &mut std::net::TcpStream) {
    let name = if state.cfg.a2a.name.is_empty() { "nexoroute".to_string() } else { state.cfg.a2a.name.clone() };
    let card = json!({
        "name": name,
        "description": "NEXOROUTE — universal AI gateway agent",
        "url": "/a2a",
        "version": VERSION,
        "capabilities": {"streaming": true, "pushNotifications": false},
        "skills": [
            {"id":"chat","name":"chat","description":"Chat completion with quota-aware failover across providers"},
            {"id":"models","name":"models","description":"List models and probe health"},
            {"id":"stats","name":"stats","description":"Gateway statistics"}
        ]
    });
    let _ = crate::http_server::write_response(stream, &Response::json(200, &card.to_string()));
}

fn handle_a2a(state: Arc<AppState>, req: &Request, stream: &mut std::net::TcpStream, auth: &AuthCtx) {
    if !state.cfg.a2a.enabled {
        let _ = crate::http_server::write_response(stream, &Response::json(404, r#"{"error":{"message":"a2a disabled"}}"#));
        return;
    }
    let v: Value = serde_json::from_slice(&req.body).unwrap_or(Value::Null);
    let method = v.get("method").and_then(|m| m.as_str()).unwrap_or("");
    let id = v.get("id").cloned().unwrap_or(Value::Null);
    let params = v.get("params").cloned().unwrap_or(Value::Null);
    let result: Value = match method {
        "message/send" => {
            // params: {message: {parts: [{text}]}, model?}
            let mut text = String::new();
            if let Some(parts) = params.get("message").and_then(|m| m.get("parts")).and_then(|p| p.as_array()) {
                for p in parts {
                    if let Some(t) = p.get("text").and_then(|t| t.as_str()) {
                        text.push_str(t);
                    }
                }
            }
            let model = params.get("model").and_then(|m| m.as_str()).unwrap_or("smart");
            let messages = json!([{"role":"user","content":text}]);
            match chat_once(&state, model, &messages, None, auth.vkey_idx) {
                Ok(reply) => json!({
                    "kind": "message",
                    "role": "agent",
                    "parts": [{"kind":"text","text":reply}],
                    "messageId": format!("msg-{}", now_ms())
                }),
                Err(e) => json!({"kind":"message","role":"agent","parts":[{"kind":"text","text":format!("error: {}", e)}]}),
            }
        }
        "tasks/get" => json!({"id": params.get("id").cloned().unwrap_or(Value::Null), "status": {"state": "completed"}}),
        _ => {
            let _ = crate::http_server::write_response(stream, &Response::json(200, &json!({"jsonrpc":"2.0","id":id,"error":{"code":-32601,"message":format!("method not found: {}", method)}}).to_string()));
            return;
        }
    };
    let _ = crate::http_server::write_response(stream, &Response::json(200, &json!({"jsonrpc":"2.0","id":id,"result":result}).to_string()));
}

/// Cheap usage scan without parsing JSON: finds "prompt_tokens":N etc.
fn usage_scan(body: &str) -> (u64, u64) {
    fn num_after(s: &str, key: &str) -> u64 {
        if let Some(i) = s.find(key) {
            let rest = &s[i + key.len()..];
            let digits: String = rest.chars().skip_while(|c| !c.is_ascii_digit()).take_while(|c| c.is_ascii_digit()).collect();
            digits.parse().unwrap_or(0)
        } else { 0 }
    }
    (num_after(body, "\"prompt_tokens\""), num_after(body, "\"completion_tokens\""))
}

fn usage_guess(collected: &str, est_in: u64) -> (u64, u64) {
    let out = est_tokens(collected) as u64;
    (est_in, out.max(1))
}


/// Write an upstream body to the client: from RAM if small, streamed
/// from the spool file if large. No total-size cap.
fn write_upstream_body(stream: &mut std::net::TcpStream, status: u16, content_type: &str, body: &providers::UpstreamBody) {
    match body {
        providers::UpstreamBody::Mem(s) => {
            let _ = crate::http_server::write_response(stream, &Response {
                status,
                content_type: content_type.to_string(),
                body: s.as_bytes().to_vec(),
            });
        }
        providers::UpstreamBody::Spool(p) => {
            crate::http_server::write_file_response(stream, status, content_type, p);
        }
    }
}

/// Stream-translate a spooled (large) upstream JSON body into the
/// target client format without ever loading it into RAM. Extracts
/// assistant text ("content"/"text" string values) incrementally and
/// re-wraps it chunk by chunk with chunked transfer encoding.
fn stream_translate_spooled(body: &providers::UpstreamBody, target: &str, model: &str, stream: &mut std::net::TcpStream) -> (u64, u64) {
    let (ti, to) = body.scan_usage();
    let path = match body {
        providers::UpstreamBody::Spool(p) => p.clone(),
        providers::UpstreamBody::Mem(_) => return (ti, to),
    };
    let mut w = crate::http_server::ChunkedWriter::new(stream, 200, "application/json");
    let model_json = serde_json::to_string(model).unwrap_or_else(|_| "\"\"".to_string());
    let now = crate::util::now_secs();
    let head = match target {
        "anthropic" => format!("{{\"id\":\"msg_nexoroute\",\"type\":\"message\",\"role\":\"assistant\",\"model\":{},\"content\":[{{\"type\":\"text\",\"text\":\"", model_json),
        "responses" => format!("{{\"id\":\"resp_nexoroute\",\"object\":\"response\",\"created_at\":{},\"status\":\"completed\",\"model\":{},\"output\":[{{\"type\":\"message\",\"id\":\"msg_nexoroute\",\"status\":\"completed\",\"role\":\"assistant\",\"content\":[{{\"type\":\"output_text\",\"text\":\"", now, model_json),
        "gemini" => "{\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"".to_string(),
        _ => format!("{{\"id\":\"chatcmpl-nexoroute\",\"object\":\"chat.completion\",\"created\":{},\"model\":{},\"choices\":[{{\"index\":0,\"message\":{{\"role\":\"assistant\",\"content\":\"", now, model_json),
    };
    w.write_chunk(head.as_bytes());
    extract_text_stream(&path, &mut w);
    let tail = match target {
        "anthropic" => format!("\"}}],\"stop_reason\":\"end_turn\",\"usage\":{{\"input_tokens\":{},\"output_tokens\":{}}}}}", ti, to),
        "responses" => format!("\",\"annotations\":[]}}],\"usage\":{{\"input_tokens\":{},\"output_tokens\":{},\"total_tokens\":{}}}}}", ti, to, ti + to),
        "gemini" => format!("\"}}],\"role\":\"model\"}}],\"usageMetadata\":{{\"promptTokenCount\":{},\"candidatesTokenCount\":{},\"totalTokenCount\":{}}},\"modelVersion\":{}}}", ti, to, ti + to, model_json),
        _ => format!("\"}},\"finish_reason\":\"stop\"}}],\"usage\":{{\"prompt_tokens\":{},\"completion_tokens\":{},\"total_tokens\":{}}}}}", ti, to, ti + to),
    };
    w.write_chunk(tail.as_bytes());
    w.finish();
    (ti, to)
}

/// Extract the text of a spooled body into a String by streaming the
/// file through the same incremental scanner used for translation.
/// Used by chat_once (MCP path), which must return the text; the file
/// is never loaded whole. The returned String is the answer itself, so
/// its size is inherent to the caller's contract, not a copy of the
/// raw upstream JSON.
fn extract_text_to_string(body: &providers::UpstreamBody) -> String {
    let path = match body {
        providers::UpstreamBody::Spool(p) => p.clone(),
        providers::UpstreamBody::Mem(s) => return s.clone(),
    };
    // Scan the file directly with a minimal local implementation
    // mirroring extract_text_stream's key detection.
    let mut f = match std::fs::File::open(&path) { Ok(f) => f, Err(_) => return String::new() };
    use std::io::Read as _;
    let mut out: Vec<u8> = Vec::new();
    let mut capture: Vec<u8> = Vec::with_capacity(128);
    let mut capture_overflow = false;
    let mut in_str = false;
    let mut str_is_emit = false;
    let mut escape = false;
    let mut uni_left: u8 = 0;
    let mut uni_val: u32 = 0;
    let mut pending_high: Option<u32> = None;
    let mut last_string: Option<String> = None;
    let mut after_colon: Option<String> = None;
    macro_rules! emit_char {
        ($c:expr) => {{
            let c: char = $c;
            if str_is_emit {
                let mut tmp = [0u8; 4];
                out.extend_from_slice(c.encode_utf8(&mut tmp).as_bytes());
            } else if !capture_overflow {
                let mut tmp = [0u8; 4];
                capture.extend_from_slice(c.encode_utf8(&mut tmp).as_bytes());
                if capture.len() > 128 { capture_overflow = true; capture.clear(); }
            }
        }};
    }
    macro_rules! emit_byte {
        ($b:expr) => {{
            let b: u8 = $b;
            if str_is_emit {
                out.push(b);
            } else if !capture_overflow {
                capture.push(b);
                if capture.len() > 128 { capture_overflow = true; capture.clear(); }
            }
        }};
    }
    let mut buf = [0u8; 8192];
    'outer: loop {
        let n = match f.read(&mut buf) { Ok(0) => break, Ok(n) => n, Err(_) => break };
        for &b in &buf[..n] {
            if uni_left > 0 {
                let d = (b as char).to_digit(16);
                match d {
                    Some(v) => {
                        uni_val = (uni_val << 4) | v;
                        uni_left -= 1;
                        if uni_left == 0 {
                            if (0xD800..0xDC00).contains(&uni_val) {
                                pending_high = Some(uni_val);
                            } else if (0xDC00..0xE000).contains(&uni_val) {
                                if let Some(hi) = pending_high.take() {
                                    let cp = 0x10000 + (((hi - 0xD800) << 10) | (uni_val - 0xDC00));
                                    if let Some(c) = char::from_u32(cp) { emit_char!(c); }
                                }
                            } else {
                                pending_high = None;
                                if let Some(c) = char::from_u32(uni_val) { emit_char!(c); }
                            }
                        }
                    }
                    None => { uni_left = 0; pending_high = None; }
                }
                continue 'outer;
            }
            if in_str {
                if escape {
                    escape = false;
                    match b {
                        b'"' => emit_char!('"'),
                        b'\\' => emit_char!('\\'),
                        b'/' => emit_char!('/'),
                        b'b' => emit_char!('\u{0008}'),
                        b'f' => emit_char!('\u{000C}'),
                        b'n' => emit_char!('\n'),
                        b'r' => emit_char!('\r'),
                        b't' => emit_char!('\t'),
                        b'u' => { uni_left = 4; uni_val = 0; }
                        _ => emit_char!(b as char),
                    }
                    continue 'outer;
                }
                match b {
                    b'\\' => { escape = true; }
                    b'"' => {
                        in_str = false;
                        if str_is_emit {
                            str_is_emit = false;
                        } else if !capture_overflow {
                            last_string = Some(String::from_utf8_lossy(&capture).into_owned());
                        }
                        capture.clear();
                        capture_overflow = false;
                    }
                    _ => { emit_byte!(b); }
                }
                continue 'outer;
            }
            match b {
                b'"' => {
                    in_str = true;
                    escape = false;
                    uni_left = 0;
                    pending_high = None;
                    capture.clear();
                    capture_overflow = false;
                    str_is_emit = matches!(after_colon.as_deref(), Some("content") | Some("text"));
                }
                b':' => {
                    if let Some(s) = last_string.take() { after_colon = Some(s); }
                }
                b' ' | b'\t' | b'\n' | b'\r' => {}
                _ => { after_colon = None; last_string = None; }
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Incremental JSON scan: finds string values of "content"/"text" keys
/// and streams them (JSON-escaped) into the chunked writer. Handles
/// escapes including \uXXXX surrogate pairs, chunk by chunk, so a
/// single 40MB content string never sits in RAM.
fn extract_text_stream(path: &std::path::Path, w: &mut crate::http_server::ChunkedWriter) {
    use std::io::Read as _;
    let mut f = match std::fs::File::open(path) { Ok(f) => f, Err(_) => return };
    let mut out: Vec<u8> = Vec::with_capacity(8192);
    let mut capture: Vec<u8> = Vec::with_capacity(128);
    let mut capture_overflow = false;
    let mut in_str = false;
    let mut str_is_emit = false;
    let mut escape = false;
    let mut uni_left: u8 = 0;
    let mut uni_val: u32 = 0;
    let mut pending_high: Option<u32> = None;
    let mut last_string: Option<String> = None;
    let mut after_colon: Option<String> = None;
    macro_rules! emit_char {
        ($c:expr) => {{
            let c: char = $c;
            if str_is_emit {
                match c {
                    '"' => out.extend_from_slice(&[b'\\', b'"']),
                    '\\' => out.extend_from_slice(&[b'\\', b'\\']),
                    '\n' => out.extend_from_slice(&[b'\\', b'n']),
                    '\r' => out.extend_from_slice(&[b'\\', b'r']),
                    '\t' => out.extend_from_slice(&[b'\\', b't']),
                    c if (c as u32) < 0x20 => { out.extend_from_slice(format!("\\u{:04x}", c as u32).as_bytes()); }
                    c => { let mut tmp = [0u8; 4]; out.extend_from_slice(c.encode_utf8(&mut tmp).as_bytes()); }
                }
                if out.len() >= 4096 { w.write_chunk(&out); out.clear(); }
            } else if !capture_overflow {
                let mut tmp = [0u8; 4];
                capture.extend_from_slice(c.encode_utf8(&mut tmp).as_bytes());
                if capture.len() > 128 { capture_overflow = true; capture.clear(); }
            }
        }};
    }
    macro_rules! emit_byte {
        ($b:expr) => {{
            let b: u8 = $b;
            if str_is_emit {
                match b {
                    b'"' => out.extend_from_slice(&[b'\\', b'"']),
                    b'\\' => out.extend_from_slice(&[b'\\', b'\\']),
                    0x00..=0x1f => { out.extend_from_slice(format!("\\u{:04x}", b).as_bytes()); }
                    _ => out.push(b),
                }
                if out.len() >= 4096 { w.write_chunk(&out); out.clear(); }
            } else if !capture_overflow {
                capture.push(b);
                if capture.len() > 128 { capture_overflow = true; capture.clear(); }
            }
        }};
    }
    let mut buf = [0u8; 8192];
    loop {
        let n = match f.read(&mut buf) { Ok(0) => break, Ok(n) => n, Err(_) => break };
        for &b in &buf[..n] {
            if uni_left > 0 {
                let d = (b as char).to_digit(16).unwrap_or(0);
                uni_val = uni_val * 16 + d;
                uni_left -= 1;
                if uni_left == 0 {
                    if (0xD800..0xDC00).contains(&uni_val) {
                        pending_high = Some(uni_val);
                    } else if (0xDC00..0xE000).contains(&uni_val) {
                        if let Some(hi) = pending_high.take() {
                            let cp = 0x10000 + (((hi - 0xD800) << 10) | (uni_val - 0xDC00));
                            if let Some(c) = char::from_u32(cp) { emit_char!(c); }
                        }
                    } else {
                        pending_high = None;
                        if let Some(c) = char::from_u32(uni_val) { emit_char!(c); }
                    }
                }
                continue;
            }
            if escape {
                escape = false;
                match b {
                    b'"' => emit_char!('"'),
                    b'\\' => emit_char!('\\'),
                    b'/' => emit_char!('/'),
                    b'b' => emit_char!('\u{0008}'),
                    b'f' => emit_char!('\u{000c}'),
                    b'n' => emit_char!('\n'),
                    b'r' => emit_char!('\r'),
                    b't' => emit_char!('\t'),
                    b'u' => { uni_left = 4; uni_val = 0; }
                    _ => emit_char!(b as char),
                }
                continue;
            }
            if in_str {
                if b == b'\\' {
                    escape = true;
                } else if b == b'"' {
                    in_str = false;
                    if str_is_emit {
                        str_is_emit = false;
                        after_colon = None;
                        last_string = None;
                        if !out.is_empty() { w.write_chunk(&out); out.clear(); }
                    } else {
                        last_string = if capture_overflow { None } else { Some(String::from_utf8_lossy(&capture).into_owned()) };
                        capture.clear();
                        capture_overflow = false;
                    }
                } else {
                    emit_byte!(b);
                }
                continue;
            }
            match b {
                b'"' => {
                    in_str = true;
                    escape = false;
                    uni_left = 0;
                    pending_high = None;
                    capture.clear();
                    capture_overflow = false;
                    str_is_emit = matches!(after_colon.as_deref(), Some("content") | Some("text"));
                }
                b':' => {
                    if let Some(s) = last_string.take() { after_colon = Some(s); }
                }
                b' ' | b'\t' | b'\n' | b'\r' => {}
                _ => { after_colon = None; last_string = None; }
            }
        }
    }
    if !out.is_empty() { w.write_chunk(&out); }
}
