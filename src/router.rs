// Copyright (c) 2026 Alireza Mohammadi Sani (@vyrxroot). All rights reserved.
// NEXOROUTE Source-Available License v1.0 — see LICENSE. No redistribution.
//! Quota-aware routing: candidate resolution for virtual models, scoring by
//! quota headroom, probe latency, error rate and price. Pinned mode
//! restricts traffic to a single provider.

use crate::state::{AppState, ProviderState};
use crate::util::est_tokens;
use std::sync::Arc;

pub struct Candidate {
    pub provider: Arc<ProviderState>,
    pub model: String,
    pub score: f64,
}

pub const VIRTUAL: &[&str] = &["smart", "fast", "cheap", "free", "coding", "best", "agent", "agent-fast", "agent-cheap"];

pub fn is_virtual(model: &str) -> bool {
    VIRTUAL.contains(&model)
}

/// Per-request routing preferences (OpenRouter-style): explicit provider
/// order, sort key, price cap and data policy.
#[derive(Debug, Clone, Default)]
pub struct RoutePrefs {
    pub order: Vec<String>,
    pub sort: String, // "price" | "latency" | "throughput" | ""
    pub max_price: Option<f64>,
    pub require_data_allow: bool,
}

/// Parse per-request prefs from the request body (`provider` object,
/// OpenRouter-compatible) and headers.
pub fn prefs_from(body: &serde_json::Value, headers: &[(String, String)]) -> RoutePrefs {
    let mut prefs = RoutePrefs::default();
    if let Some(p) = body.get("provider") {
        if let Some(order) = p.get("order").and_then(|o| o.as_array()) {
            prefs.order = order.iter().filter_map(|x| x.as_str().map(|s| s.to_string())).collect();
        }
        if let Some(s) = p.get("sort").and_then(|s| s.as_str()) {
            prefs.sort = s.to_string();
        }
        if let Some(mp) = p.get("max_price").and_then(|m| m.as_f64()) {
            prefs.max_price = Some(mp);
        }
        if let Some(dp) = p.get("data_policy").and_then(|d| d.as_str()) {
            if dp == "deny" || dp == "require_allow" {
                prefs.require_data_allow = true;
            }
        }
    }
    for (k, v) in headers {
        if k.eq_ignore_ascii_case("x-provider-order") {
            prefs.order = v.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
        } else if k.eq_ignore_ascii_case("x-data-policy") && v.trim() == "deny" {
            prefs.require_data_allow = true;
        }
    }
    prefs
}

/// Evaluate conditional routing rules. Returns the model to route to if a
/// rule matches (and the canary dice roll passes), else None.
pub fn conditional_model(
    state: &AppState,
    headers: &[(String, String)],
    body_text: &str,
    est_tok: u64,
    hash_seed: u64,
) -> Option<String> {
    for rule in &state.cfg.routing_rules {
        if !rule.header.is_empty() {
            let hv = headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(&rule.header)).map(|(_, v)| v.as_str());
            match hv {
                Some(v) => {
                    if !rule.header_value.is_empty() && v != rule.header_value {
                        continue;
                    }
                }
                None => continue,
            }
        }
        if !rule.body_contains.is_empty() && !body_text.contains(&rule.body_contains) {
            continue;
        }
        if let Some(mn) = rule.min_tokens {
            if est_tok < mn { continue; }
        }
        if let Some(mx) = rule.max_tokens {
            if est_tok > mx { continue; }
        }
        if let Some(pct) = rule.canary_percent {
            if pct == 0 { continue; }
            if pct < 100 && (hash_seed % 100) >= pct {
                continue; // canary miss: fall through to normal routing
            }
        }
        if !rule.model.is_empty() {
            return Some(rule.model.clone());
        }
    }
    None
}

/// Resolve a requested model name to (provider, model) candidates, best first.
pub fn resolve(state: &AppState, requested: &str, est_tok: u64, agent_id: Option<&str>) -> Vec<Candidate> {
    resolve_prefs(state, requested, est_tok, agent_id, None)
}

pub fn resolve_prefs(
    state: &AppState,
    requested: &str,
    est_tok: u64,
    agent_id: Option<&str>,
    prefs: Option<&RoutePrefs>,
) -> Vec<Candidate> {
    let mode = state.routing_mode.lock().unwrap().clone();
    let pinned = state.pinned_provider.lock().unwrap().clone();

    // explicit "provider/model"
    if let Some((pid, mid)) = requested.split_once('/') {
        if !is_virtual(pid) {
            if let Some(p) = state.provider_by_id(pid) {
                if mode == "pinned" {
                    if let Some(pin) = &pinned {
                        if pin != pid {
                            return Vec::new();
                        }
                    }
                }
                return vec![Candidate { provider: p, model: mid.to_string(), score: 0.0 }];
            }
        }
    }

    // combo: combo:<id> or combo id directly
    let combo_id = requested.strip_prefix("combo:").unwrap_or(requested);
    if let Some(combo) = state.cfg.combo(combo_id) {
        let mut out = Vec::new();
        for m in &combo.models {
            out.extend(resolve(state, m, est_tok, agent_id));
        }
        return dedupe(out);
    }

    // agent cascade (only when no explicit model was requested, or the
    // request literally names the agent — avoids infinite recursion)
    if let Some(aid) = agent_id {
        let wants_agent_default = requested.is_empty()
            || requested == "agent"
            || requested == aid
            || requested.strip_prefix("agent:") == Some(aid);
        if wants_agent_default {
            if let Some(agent) = state.cfg.agent(aid) {
                let mut seq: Vec<String> = Vec::new();
                if let Some(m) = &agent.model {
                    seq.push(m.clone());
                }
                for c in &agent.cascade {
                    if !seq.contains(c) {
                        seq.push(c.clone());
                    }
                }
                if !seq.is_empty() {
                    let mut out = Vec::new();
                    for m in &seq {
                        out.extend(resolve(state, m, est_tok, None));
                    }
                    return dedupe(out);
                }
            }
        }
    }

    let mut cands: Vec<Candidate> = Vec::new();
    for p in &state.providers {
        if !p.enabled {
            continue;
        }
        if mode == "pinned" {
            if let Some(pin) = &pinned {
                if pin != &p.id {
                    continue;
                }
            }
        }
        if let Some(aid) = agent_id {
            if let Some(agent) = state.cfg.agent(aid) {
                if !agent.allowed_providers.is_empty() && !agent.allowed_providers.contains(&p.id) {
                    continue;
                }
                if agent.blocked_providers.contains(&p.id) {
                    continue;
                }
            }
        }
        for m in &p.models {
            if is_virtual(requested) {
                if !virtual_matches(requested, p, m) {
                    continue;
                }
            } else if m != requested {
                continue;
            }
            let score = score_candidate(state, p, m, est_tok, requested);
            cands.push(Candidate { provider: p.clone(), model: m.clone(), score });
        }
    }
    if cands.is_empty() && is_virtual(requested) {
        // No model matched the virtual filter (e.g. "coding" with no
        // code-ish model configured). Fall back to every enabled model so
        // the request still gets served instead of spinning.
        for p in &state.providers {
            if !p.enabled {
                continue;
            }
            if mode == "pinned" {
                if let Some(pin) = &pinned {
                    if pin != &p.id {
                        continue;
                    }
                }
            }
            if let Some(aid) = agent_id {
                if let Some(agent) = state.cfg.agent(aid) {
                    if !agent.allowed_providers.is_empty() && !agent.allowed_providers.contains(&p.id) {
                        continue;
                    }
                    if agent.blocked_providers.contains(&p.id) {
                        continue;
                    }
                }
            }
            for m in &p.models {
                let score = score_candidate(state, p, m, est_tok, requested);
                cands.push(Candidate { provider: p.clone(), model: m.clone(), score });
            }
        }
    }
    cands.sort_by(|a, b| b.score.partial_cmp(&a.score).unwrap_or(std::cmp::Ordering::Equal));

    // Dead-set rescue: if none of the matched candidates is known alive
    // (all probed-dead or never probed), append every other enabled model
    // so the retry loop has live fallbacks instead of spinning on corpses.
    let any_alive = cands.iter().any(|c| {
        state.health_of(&c.model).map(|h| h.is_alive()).unwrap_or(false)
    });
    if !any_alive && is_virtual(requested) {
        let mut extra: Vec<Candidate> = Vec::new();
        for p in &state.providers {
            if !p.enabled {
                continue;
            }
            if mode == "pinned" {
                if let Some(pin) = &pinned {
                    if pin != &p.id {
                        continue;
                    }
                }
            }
            if let Some(aid) = agent_id {
                if let Some(agent) = state.cfg.agent(aid) {
                    if !agent.allowed_providers.is_empty() && !agent.allowed_providers.contains(&p.id) {
                        continue;
                    }
                    if agent.blocked_providers.contains(&p.id) {
                        continue;
                    }
                }
            }
            for m in &p.models {
                if cands.iter().any(|c| c.provider.id == p.id && &c.model == m) {
                    continue;
                }
                let score = score_candidate(state, p, m, est_tok, requested);
                extra.push(Candidate { provider: p.clone(), model: m.clone(), score });
            }
        }
        extra.sort_by(|a, b| b.score.partial_cmp(&a.score).unwrap_or(std::cmp::Ordering::Equal));
        cands.extend(extra);
    }

    apply_strategy(state, &mut cands);
    if let Some(prefs) = prefs {
        apply_prefs(state, &mut cands, prefs);
    }
    cands
}

/// Apply per-request provider preferences: explicit order first, then
/// sort key, price cap and data policy filtering.
fn apply_prefs(state: &AppState, cands: &mut Vec<Candidate>, prefs: &RoutePrefs) {
    use std::sync::atomic::Ordering;
    if prefs.require_data_allow {
        cands.retain(|c| c.provider.data_policy != "deny");
    }
    if let Some(mp) = prefs.max_price {
        cands.retain(|c| c.provider.price_in + c.provider.price_out <= mp);
    }
    if !prefs.order.is_empty() {
        let rank = |pid: &str| prefs.order.iter().position(|x| x == pid).unwrap_or(usize::MAX);
        cands.sort_by_key(|c| rank(&c.provider.id));
    }
    match prefs.sort.as_str() {
        "price" => {
            cands.sort_by(|a, b| {
                let pa = a.provider.price_in + a.provider.price_out;
                let pb = b.provider.price_in + b.provider.price_out;
                pa.partial_cmp(&pb).unwrap_or(std::cmp::Ordering::Equal)
            });
        }
        "latency" => {
            cands.sort_by_key(|c| {
                let ewma = c.provider.ewma_latency_ms.load(Ordering::Relaxed);
                let probe = state.health_of(&c.model).map(|h| h.latency()).unwrap_or(u64::MAX);
                ewma.min(probe)
            });
        }
        "throughput" => {
            cands.sort_by(|a, b| b.score.partial_cmp(&a.score).unwrap_or(std::cmp::Ordering::Equal));
        }
        _ => {}
    }
}

fn dedupe(cands: Vec<Candidate>) -> Vec<Candidate> {
    let mut out: Vec<Candidate> = Vec::new();
    for c in cands {
        if !out.iter().any(|x| x.provider.id == c.provider.id && x.model == c.model) {
            out.push(c);
        }
    }
    out
}

fn virtual_matches(vname: &str, p: &ProviderState, model: &str) -> bool {
    let price = p.price_in + p.price_out;
    match vname {
        "free" => price <= 0.0,
        "cheap" | "agent-cheap" => price <= 1.0,
        "fast" | "agent-fast" => true, // scored by latency
        "coding" => {
            let m = model.to_lowercase();
            m.contains("code") || m.contains("coder") || m.contains("claude")
                || m.contains("gpt-4") || m.contains("gpt-5") || m.contains("deepseek")
                || m.contains("codestral") || m.contains("starcoder") || m.contains("codex")
                || m.contains("devstral") || m.contains("qwen") || m.contains("llama")
        }
        "smart" | "best" | "agent" => true,
        _ => true,
    }
}

fn score_candidate(state: &AppState, p: &ProviderState, model: &str, est_tok: u64, requested: &str) -> f64 {
    let mut score = 100.0f64;
    // quota headroom
    if let Some(q) = p.quota_daily_requests {
        let used = p.req_today.load(std::sync::atomic::Ordering::Relaxed) as f64;
        let frac = if q > 0 { used / q as f64 } else { 1.0 };
        score -= frac * 40.0;
        if used >= q as f64 { score -= 1000.0; }
    }
    if let Some(q) = p.quota_daily_tokens {
        let used = p.tok_today.load(std::sync::atomic::Ordering::Relaxed) as f64;
        let frac = if q > 0 { used / q as f64 } else { 1.0 };
        score -= frac * 30.0;
        if used + est_tok as f64 > q as f64 { score -= 1000.0; }
    }
    // probe health: alive models strongly preferred
    if let Some(h) = state.health_of(model) {
        if h.is_alive() {
            let lat = h.latency().min(10_000) as f64;
            score += 50.0 - (lat / 100.0).min(40.0);
            if requested == "fast" || requested == "agent-fast" {
                score += 100.0 - (lat / 50.0).min(90.0);
            }
        } else if h.probes.load(std::sync::atomic::Ordering::Relaxed) > 0 {
            score -= 80.0; // probed and dead
        }
    }
    // error rate / cooldown
    if p.in_cooldown() {
        score -= 500.0;
    }
    let errs = p.consec_err.load(std::sync::atomic::Ordering::Relaxed) as f64;
    score -= errs * 5.0;
    // price preference for cheap virtuals
    if requested == "cheap" || requested == "agent-cheap" || requested == "free" {
        score -= (p.price_in + p.price_out) * 10.0;
    }
    // EWMA latency tie-break
    let ewma = p.ewma_latency_ms.load(std::sync::atomic::Ordering::Relaxed) as f64;
    if ewma > 0.0 {
        score -= (ewma / 1000.0).min(20.0);
    }
    // operator weight (higher = preferred)
    score += (p.weight - 1.0) * 25.0;
    // key pool health: no usable key -> heavily penalized
    if !p.secrets.is_empty() && p.keys_available() == 0 {
        score -= 400.0;
    }
    // concurrency saturation
    if p.max_concurrent > 0 {
        let inf = p.inflight.load(std::sync::atomic::Ordering::Relaxed) as f64;
        let frac = inf / p.max_concurrent as f64;
        score -= frac * 60.0;
        if inf >= p.max_concurrent as f64 { score -= 1000.0; }
    }
    score
}

pub fn estimate_prompt_tokens(body: &serde_json::Value) -> u64 {
    let mut total = 0usize;
    if let Some(arr) = body.get("messages").and_then(|m| m.as_array()) {
        for m in arr {
            if let Some(c) = m.get("content").and_then(|c| c.as_str()) {
                total += est_tokens(c);
            }
        }
    }
    if let Some(s) = body.get("system").and_then(|s| s.as_str()) {
        total += est_tokens(s);
    }
    if let Some(s) = body.get("prompt").and_then(|s| s.as_str()) {
        total += est_tokens(s);
    }
    total.max(1) as u64
}

/// Re-order candidates according to the configured routing strategy.
/// "quota" keeps the scored order; others re-rank by a single signal.
fn apply_strategy(state: &AppState, cands: &mut Vec<Candidate>) {
    use std::sync::atomic::Ordering;
    match state.cfg.routing_strategy.as_str() {
        "latency" => {
            cands.sort_by_key(|c| {
                let ewma = c.provider.ewma_latency_ms.load(Ordering::Relaxed);
                let probe = state.health_of(&c.model).map(|h| h.latency()).unwrap_or(u64::MAX);
                ewma.min(probe)
            });
        }
        "cost" => {
            cands.sort_by(|a, b| {
                let pa = a.provider.price_in + a.provider.price_out;
                let pb = b.provider.price_in + b.provider.price_out;
                pa.partial_cmp(&pb).unwrap_or(std::cmp::Ordering::Equal)
            });
        }
        "least_busy" => {
            cands.sort_by_key(|c| c.provider.inflight.load(Ordering::Relaxed));
        }
        "round_robin" => {
            let n = state.rr_counter.fetch_add(1, Ordering::Relaxed) as usize;
            if !cands.is_empty() {
                let k = n % cands.len();
                cands.rotate_left(k);
            }
        }
        "random" => {
            // xorshift from rr_counter + time: cheap, no rand crate
            let mut seed = state.rr_counter.fetch_add(1, Ordering::Relaxed)
                ^ (crate::util::now_ms() as u64).wrapping_mul(0x9e3779b97f4a7c15);
            for i in (1..cands.len()).rev() {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                let j = (seed % (i as u64 + 1)) as usize;
                cands.swap(i, j);
            }
        }
        _ => {} // "quota": scored order stands
    }
}
