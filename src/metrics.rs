// Copyright (c) 2026 Alireza Mohammadi Sani (@vyrxroot). All rights reserved.
// NEXOROUTE Source-Available License v1.0 — see LICENSE. No redistribution.
//! Prometheus text exposition at GET /metrics. Counters are derived
//! from the live state atomics — no extra storage.

use crate::state::AppState;
use std::sync::atomic::Ordering;

pub fn render(state: &AppState) -> String {
    let mut s = String::with_capacity(4096);
    let req = state.total_requests.load(Ordering::Relaxed);
    let err = state.total_errors.load(Ordering::Relaxed);
    let cost = state.total_cost_micro.load(Ordering::Relaxed);
    let hits = state.cache_hits.load(Ordering::Relaxed);
    let misses = state.cache_misses.load(Ordering::Relaxed);
    let uptime = (crate::util::now_ms() - state.started_ms) / 1000;

    s.push_str("# HELP nexoroute_requests_total Total gateway requests\n");
    s.push_str("# TYPE nexoroute_requests_total counter\n");
    s.push_str(&format!("nexoroute_requests_total {}\n", req));
    s.push_str("# HELP nexoroute_errors_total Total gateway errors\n");
    s.push_str("# TYPE nexoroute_errors_total counter\n");
    s.push_str(&format!("nexoroute_errors_total {}\n", err));
    s.push_str("# HELP nexoroute_cost_micro_total Total cost in micro-USD\n");
    s.push_str("# TYPE nexoroute_cost_micro_total counter\n");
    s.push_str(&format!("nexoroute_cost_micro_total {}\n", cost));
    s.push_str("# HELP nexoroute_cache_hits_total Cache hits\n");
    s.push_str("# TYPE nexoroute_cache_hits_total counter\n");
    s.push_str(&format!("nexoroute_cache_hits_total {}\n", hits));
    s.push_str("# HELP nexoroute_cache_misses_total Cache misses\n");
    s.push_str("# TYPE nexoroute_cache_misses_total counter\n");
    s.push_str(&format!("nexoroute_cache_misses_total {}\n", misses));
    s.push_str("# HELP nexoroute_uptime_seconds Gateway uptime\n");
    s.push_str("# TYPE nexoroute_uptime_seconds gauge\n");
    s.push_str(&format!("nexoroute_uptime_seconds {}\n", uptime));
    s.push_str("# HELP nexoroute_rss_bytes Resident memory\n");
    s.push_str("# TYPE nexoroute_rss_bytes gauge\n");
    s.push_str(&format!("nexoroute_rss_bytes {}\n", crate::util::rss_kb() * 1024));
    s.push_str("# HELP nexoroute_inflight In-flight requests\n");
    s.push_str("# TYPE nexoroute_inflight gauge\n");
    s.push_str(&format!("nexoroute_inflight {}\n", state.global_inflight.load(Ordering::Relaxed)));

    s.push_str("# HELP nexoroute_provider_requests_total Requests per provider\n");
    s.push_str("# TYPE nexoroute_provider_requests_total counter\n");
    for p in &state.providers {
        s.push_str(&format!(
            "nexoroute_provider_requests_total{{provider=\"{}\"}} {}\n",
            p.id,
            p.req_total.load(Ordering::Relaxed)
        ));
    }
    s.push_str("# HELP nexoroute_provider_errors_total Errors per provider\n");
    s.push_str("# TYPE nexoroute_provider_errors_total counter\n");
    for p in &state.providers {
        s.push_str(&format!(
            "nexoroute_provider_errors_total{{provider=\"{}\"}} {}\n",
            p.id,
            p.err_total.load(Ordering::Relaxed)
        ));
    }
    s.push_str("# HELP nexoroute_provider_latency_ms EWMA latency per provider\n");
    s.push_str("# TYPE nexoroute_provider_latency_ms gauge\n");
    for p in &state.providers {
        s.push_str(&format!(
            "nexoroute_provider_latency_ms{{provider=\"{}\"}} {}\n",
            p.id,
            p.ewma_latency_ms.load(Ordering::Relaxed)
        ));
    }
    s.push_str("# HELP nexoroute_provider_inflight In-flight per provider\n");
    s.push_str("# TYPE nexoroute_provider_inflight gauge\n");
    for p in &state.providers {
        s.push_str(&format!(
            "nexoroute_provider_inflight{{provider=\"{}\"}} {}\n",
            p.id,
            p.inflight.load(Ordering::Relaxed)
        ));
    }
    s.push_str("# HELP nexoroute_model_alive Probe health per model (1=alive)\n");
    s.push_str("# TYPE nexoroute_model_alive gauge\n");
    {
        let names = state.model_names.lock().unwrap();
        for (i, name) in names.iter().enumerate() {
            if i >= state.model_health.len() {
                break;
            }
            let alive = if state.model_health[i].alive.load(Ordering::Relaxed) { 1 } else { 0 };
            s.push_str(&format!("nexoroute_model_alive{{model=\"{}\"}} {}\n", name, alive));
        }
    }
    s.push_str("# HELP nexoroute_vkey_cost_micro_total Cost per virtual key\n");
    s.push_str("# TYPE nexoroute_vkey_cost_micro_total counter\n");
    for (i, ks) in state.vkeys.keys.iter().enumerate() {
        let _ = i;
        s.push_str(&format!(
            "nexoroute_vkey_cost_micro_total{{key=\"{}\"}} {}\n",
            ks.cfg.name,
            ks.usage.total_cost_micro.load(Ordering::Relaxed)
        ));
    }
    s
}
