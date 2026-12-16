// Copyright (c) 2026 Alireza Mohammadi Sani (@vyrxroot). All rights reserved.
// NEXOROUTE Source-Available License v1.0 — see LICENSE. No redistribution.
//! MCP (Model Context Protocol) server over HTTP POST /mcp, plus a
//! gateway mode that proxies tool calls to external MCP servers
//! configured in `mcp_servers`.
//!
//! Server tools: chat, list_models, list_agents, router_stats,
//! probe_now, list_vkeys, vkey_usage, guardrail_check, cache_stats.
//! External tools are namespaced as `<server_id>__<tool>` and listed
//! alongside local tools; calls are forwarded to the owning server.

use crate::state::AppState;
use serde_json::{json, Value};

const PROTOCOL_VERSION: &str = "2024-11-05";

fn local_tools() -> Vec<Value> {
    vec![
        json!({"name":"chat","description":"Send a chat completion through NEXOROUTE routing (quota-aware failover)","inputSchema":{"type":"object","properties":{"model":{"type":"string"},"messages":{"type":"array"}},"required":["messages"]}}),
        json!({"name":"list_models","description":"List all models across providers with probe health","inputSchema":{"type":"object","properties":{}}}),
        json!({"name":"list_agents","description":"List configured agent profiles","inputSchema":{"type":"object","properties":{}}}),
        json!({"name":"router_stats","description":"Gateway statistics: requests, errors, cost, cache","inputSchema":{"type":"object","properties":{}}}),
        json!({"name":"probe_now","description":"Probe every provider/model right now","inputSchema":{"type":"object","properties":{}}}),
        json!({"name":"list_vkeys","description":"List virtual keys with usage and budgets","inputSchema":{"type":"object","properties":{}}}),
        json!({"name":"vkey_usage","description":"Usage snapshot for one virtual key by name","inputSchema":{"type":"object","properties":{"name":{"type":"string"}},"required":["name"]}}),
        json!({"name":"guardrail_check","description":"Run guardrail check on text (PII/injection/custom patterns)","inputSchema":{"type":"object","properties":{"text":{"type":"string"}},"required":["text"]}}),
        json!({"name":"cache_stats","description":"Exact + semantic cache statistics","inputSchema":{"type":"object","properties":{}}}),
    ]
}

fn text_result(text: String, is_error: bool) -> Value {
    json!({"content":[{"type":"text","text":text}],"isError":is_error})
}

pub fn handle_mcp(state: &AppState, body: &Value) -> Value {
    let method = body.get("method").and_then(|m| m.as_str()).unwrap_or("");
    let id = body.get("id").cloned().unwrap_or(Value::Null);
    let params = body.get("params").cloned().unwrap_or(Value::Null);

    let result: Value = match method {
        "initialize" => json!({
            "protocolVersion": PROTOCOL_VERSION,
            "capabilities": {"tools": {"listChanged": false}},
            "serverInfo": {"name": "nexoroute", "version": "1.0.0"},
            "instructions": "NEXOROUTE gateway: chat with quota-aware failover across providers, plus admin tools."
        }),
        "notifications/initialized" => json!({}),
        "ping" => json!({}),
        "tools/list" => {
            let mut tools = local_tools();
            // external MCP servers (gateway mode)
            for srv in &state.cfg.mcp_servers {
                if let Ok(ext) = crate::providers::passthrough_str(
                    &srv.base_url,
                    "POST",
                    "/mcp",
                    Some(&json!({"jsonrpc":"2.0","id":1,"method":"tools/list","params":{}}).to_string()),
                    srv.api_key.as_deref().unwrap_or(""),
                    5000,
                ) {
                    if let Some(arr) = ext.get("result").and_then(|r| r.get("tools")).and_then(|t| t.as_array()) {
                        for t in arr {
                            let name = t.get("name").and_then(|n| n.as_str()).unwrap_or("");
                            if !name.is_empty() {
                                let mut nt = t.clone();
                                nt["name"] = json!(format!("{}__{}", srv.id, name));
                                tools.push(nt);
                            }
                        }
                    }
                }
            }
            json!({"tools": tools})
        }
        "tools/call" => {
            let name = params.get("name").and_then(|n| n.as_str()).unwrap_or("");
            let args = params.get("arguments").cloned().unwrap_or(json!({}));
            call_tool(state, name, &args)
        }
        _ => {
            return json!({"jsonrpc":"2.0","id":id,"error":{"code":-32601,"message":format!("method not found: {}", method)}});
        }
    };
    json!({"jsonrpc":"2.0","id":id,"result":result})
}

fn call_tool(state: &AppState, name: &str, args: &Value) -> Value {
    // external server tool? namespaced as <server>__<tool>
    if let Some((srv_id, tool)) = name.split_once("__") {
        if let Some(srv) = state.cfg.mcp_servers.iter().find(|s| s.id == srv_id) {
            let payload = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":tool,"arguments":args}}).to_string();
            return match crate::providers::passthrough_str(
                &srv.base_url,
                "POST",
                "/mcp",
                Some(&payload),
                srv.api_key.as_deref().unwrap_or(""),
                30000,
            ) {
                Ok(v) => v.get("result").cloned().unwrap_or(json!({"content":[{"type":"text","text":"(empty)"}]})),
                Err(e) => text_result(format!("mcp server {} error: {}", srv_id, e), true),
            };
        }
    }
    match name {
        "chat" => {
            let model = args.get("model").and_then(|m| m.as_str()).unwrap_or("smart");
            let messages = args.get("messages").cloned().unwrap_or(json!([]));
            // route through the same engine as HTTP chat (non-streaming)
            match crate::handlers::chat_once(state, model, &messages, None, None) {
                Ok(text) => text_result(text, false),
                Err(e) => text_result(format!("chat error: {}", e), true),
            }
        }
        "list_models" => {
            let mut lines = Vec::new();
            for p in &state.providers {
                for m in &p.models {
                    let alive = state.health_of(m).map(|h| h.is_alive()).unwrap_or(false);
                    lines.push(format!("{}/{} {}", p.id, m, if alive { "[alive]" } else { "[unknown/dead]" }));
                }
            }
            text_result(lines.join("\n"), false)
        }
        "list_agents" => {
            let mut lines = Vec::new();
            for a in &state.cfg.agents {
                lines.push(format!("{} model={:?} cascade={:?}", a.id, a.model, a.cascade));
            }
            text_result(lines.join("\n"), false)
        }
        "router_stats" => text_result(stats_text(state), false),
        "probe_now" => {
            let n = crate::prober::probe_all_now(state);
            text_result(format!("probed {} model(s)", n), false)
        }
        "list_vkeys" => {
            let mut lines = Vec::new();
            for i in 0..state.vkeys.keys.len() {
                let s = state.vkeys.snapshot(i);
                lines.push(format!(
                    "{} team={} user={} cost_today_micro={} req_today={} budget_fraction={:?}",
                    s["name"].as_str().unwrap_or(""),
                    s["team"].as_str().unwrap_or(""),
                    s["user"].as_str().unwrap_or(""),
                    s["cost_today_micro"],
                    s["req_today"],
                    s["budget_fraction"]
                ));
            }
            text_result(lines.join("\n"), false)
        }
        "vkey_usage" => {
            let want = args.get("name").and_then(|n| n.as_str()).unwrap_or("");
            let mut found = None;
            for i in 0..state.vkeys.keys.len() {
                if state.vkeys.keys[i].cfg.name == want {
                    found = Some(state.vkeys.snapshot(i));
                    break;
                }
            }
            match found {
                Some(s) => text_result(s.to_string(), false),
                None => text_result(format!("virtual key not found: {}", want), true),
            }
        }
        "guardrail_check" => {
            let text = args.get("text").and_then(|t| t.as_str()).unwrap_or("");
            match crate::guardrail::check(&state.cfg.guardrails, text) {
                crate::guardrail::Verdict::Allow => text_result("allow".into(), false),
                crate::guardrail::Verdict::Block(r) => text_result(format!("block: {}", r), false),
                crate::guardrail::Verdict::Redact(r) => text_result(format!("redact: {}", r), false),
            }
        }
        "cache_stats" => {
            let (entries, bytes) = state.cache.lock().unwrap().stats();
            let (sentries, sbytes) = state.semcache.lock().unwrap().stats();
            text_result(
                format!(
                    "exact entries={} bytes={} hits={} misses={} | semantic entries={} bytes={} hits={}",
                    entries,
                    bytes,
                    state.cache_hits.load(std::sync::atomic::Ordering::Relaxed),
                    state.cache_misses.load(std::sync::atomic::Ordering::Relaxed),
                    sentries,
                    sbytes,
                    state.sem_hits.load(std::sync::atomic::Ordering::Relaxed)
                ),
                false,
            )
        }
        _ => text_result(format!("unknown tool: {}", name), true),
    }
}

fn stats_text(state: &AppState) -> String {
    format!(
        "requests={} errors={} cost_micro={} providers={} guardrail_blocks={} sem_hits={}",
        state.total_requests.load(std::sync::atomic::Ordering::Relaxed),
        state.total_errors.load(std::sync::atomic::Ordering::Relaxed),
        state.total_cost_micro.load(std::sync::atomic::Ordering::Relaxed),
        state.providers.len(),
        state.guardrail_blocks.load(std::sync::atomic::Ordering::Relaxed),
        state.sem_hits.load(std::sync::atomic::Ordering::Relaxed)
    )
}
