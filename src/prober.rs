// Copyright (c) 2026 Alireza Mohammadi Sani (@vyrxroot). All rights reserved.
// NEXOROUTE Source-Available License v1.0 — see LICENSE. No redistribution.
//! Fast prober: priority queue of (provider, model) pairs tested in a
//! tight loop. Dead models are retested forever; the best live model is
//! always known via lock-free atomics. One thread, tiny stack.

use crate::providers;
use crate::state::AppState;
use crate::util::now_ms;
use std::sync::Arc;
use std::time::Duration;

pub struct ProbeTarget {
    pub provider_id: String,
    pub model: String,
    pub next_due_ms: u64,
    pub failures: u32,
}

pub fn run_prober(state: Arc<AppState>) {
    let interval_ms = state.cfg.probe_interval_ms.max(1);
    let timeout_ms = state.cfg.probe_timeout_ms.max(50);
    let mut targets: Vec<ProbeTarget> = Vec::new();
    let mut last_discovery_ms: u64 = 0;

    loop {
        let now = now_ms();
        // (re)discover models every 60s or when empty
        if targets.is_empty() || now - last_discovery_ms > 60_000 {
            targets = discover(&state);
            last_discovery_ms = now;
        }
        // pick the most overdue target
        let mut best_idx: Option<usize> = None;
        let mut best_overdue: i64 = i64::MIN;
        for (i, t) in targets.iter().enumerate() {
            let overdue = now as i64 - t.next_due_ms as i64;
            if overdue > best_overdue {
                best_overdue = overdue;
                best_idx = Some(i);
            }
        }
        match best_idx {
            Some(idx) => {
                let (pid, model) = (targets[idx].provider_id.clone(), targets[idx].model.clone());
                if let Some(p) = state.provider_by_id(&pid) {
                    let hi = state.model_index(&model);
                    let health = &state.model_health[hi];
                    match providers::probe_model(&p, &model, timeout_ms) {
                        Ok(lat) => {
                            health.record_ok(lat);
                            targets[idx].failures = 0;
                            targets[idx].next_due_ms = now_ms() + interval_ms.max(10);
                        }
                        Err(_) => {
                            health.record_err();
                            targets[idx].failures += 1;
                            // backoff: 100ms, 250ms, 500ms, 1s, 2s... capped 5s
                            let backoff = [100u64, 250, 500, 1000, 2000, 5000]
                                .get((targets[idx].failures as usize).min(5))
                                .copied()
                                .unwrap_or(5000);
                            targets[idx].next_due_ms = now_ms() + backoff;
                        }
                    }
                } else {
                    targets[idx].next_due_ms = now_ms() + 5000;
                }
                // tiny yield so we never spin a core at 100%
                if best_overdue < 0 {
                    std::thread::sleep(Duration::from_millis((-best_overdue).min(5) as u64));
                }
            }
            None => {
                std::thread::sleep(Duration::from_millis(50));
            }
        }
    }
}

fn discover(state: &AppState) -> Vec<ProbeTarget> {
    let mut out: Vec<ProbeTarget> = Vec::new();
    for p in &state.providers {
        if !p.enabled {
            continue;
        }
        let mut models = p.models.clone();
        // live discovery (best effort, short timeout)
        if p.kind != "demo" {
            if let Ok(found) = providers::discover_models(p, 2000) {
                for m in found {
                    if !models.contains(&m) {
                        models.push(m);
                    }
                }
            }
        }
        for m in models {
            state.model_index(&m);
            out.push(ProbeTarget {
                provider_id: p.id.clone(),
                model: m,
                next_due_ms: 0,
                failures: 0,
            });
        }
    }
    out
}

/// Probe everything right now (used by POST /api/probe). Returns count probed.
pub fn probe_all_now(state: &AppState) -> usize {
    let targets = discover(state);
    let timeout_ms = state.cfg.probe_timeout_ms.max(50);
    let mut n = 0;
    for t in &targets {
        if let Some(p) = state.provider_by_id(&t.provider_id) {
            let hi = state.model_index(&t.model);
            let health = &state.model_health[hi];
            match providers::probe_model(&p, &t.model, timeout_ms) {
                Ok(lat) => health.record_ok(lat),
                Err(_) => health.record_err(),
            }
            n += 1;
        }
    }
    n
}
