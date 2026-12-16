// Copyright (c) 2026 Alireza Mohammadi Sani (@vyrxroot). All rights reserved.
// NEXOROUTE Source-Available License v1.0 — see LICENSE. No redistribution.
//! Runtime state: provider health/quota, cache, sessions, logs, stats.
//!
//! Memory discipline: everything is bounded. The cache has a byte budget
//! with LRU eviction, logs are ring buffers, sessions expire, and the
//! per-model probe table is a fixed-size array of atomics (no locks on
//! the hot path).

use crate::config::Config;
use crate::util::{fnv1a, now_ms, now_secs};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

// ---------------------------------------------------------------------------
// Per-model probe/health record (lock-free, fixed size)
// ---------------------------------------------------------------------------

pub const MAX_MODELS: usize = 256;

#[derive(Debug)]
pub struct ModelHealth {
    pub alive: AtomicBool,
    pub latency_ms: AtomicU64,
    pub last_ok_ms: AtomicU64,
    pub last_err_ms: AtomicU64,
    pub consec_err: AtomicU64,
    pub probes: AtomicU64,
    pub ok_probes: AtomicU64,
}

impl ModelHealth {
    pub fn new() -> Self {
        ModelHealth {
            alive: AtomicBool::new(false),
            latency_ms: AtomicU64::new(u64::MAX),
            last_ok_ms: AtomicU64::new(0),
            last_err_ms: AtomicU64::new(0),
            consec_err: AtomicU64::new(0),
            probes: AtomicU64::new(0),
            ok_probes: AtomicU64::new(0),
        }
    }
    pub fn record_ok(&self, latency_ms: u64) {
        self.alive.store(true, Ordering::Relaxed);
        self.latency_ms.store(latency_ms.max(1), Ordering::Relaxed);
        self.last_ok_ms.store(now_ms(), Ordering::Relaxed);
        self.consec_err.store(0, Ordering::Relaxed);
        self.probes.fetch_add(1, Ordering::Relaxed);
        self.ok_probes.fetch_add(1, Ordering::Relaxed);
    }
    pub fn record_err(&self) {
        let n = self.consec_err.fetch_add(1, Ordering::Relaxed) + 1;
        self.last_err_ms.store(now_ms(), Ordering::Relaxed);
        self.probes.fetch_add(1, Ordering::Relaxed);
        if n >= 2 {
            self.alive.store(false, Ordering::Relaxed);
        }
    }
    pub fn is_alive(&self) -> bool {
        self.alive.load(Ordering::Relaxed)
    }
    pub fn latency(&self) -> u64 {
        self.latency_ms.load(Ordering::Relaxed)
    }
}

// ---------------------------------------------------------------------------
// Provider runtime state
// ---------------------------------------------------------------------------

#[derive(Debug)]
pub struct ProviderState {
    pub id: String,
    pub kind: String,
    pub base_url: String,
    pub models: Vec<String>,
    pub secrets: Vec<String>,
    pub quota_daily_requests: Option<u64>,
    pub quota_daily_tokens: Option<u64>,
    pub quota_rpm: Option<u64>,
    pub price_in: f64,
    pub price_out: f64,
    pub enabled: bool,
    pub timeout_secs: u64,
    // runtime counters
    pub req_today: AtomicU64,
    pub tok_today: AtomicU64,
    pub req_total: AtomicU64,
    pub err_total: AtomicU64,
    pub consec_err: AtomicU64,
    pub cooldown_until_ms: AtomicU64,
    pub ewma_latency_ms: AtomicU64,
    pub key_idx: AtomicU64,
    pub weight: f64,
    pub max_concurrent: u64,
    pub inflight: AtomicU64,
    // per-key health: cooldown_until_ms per secret (parallel to secrets)
    pub key_cooldown: Vec<AtomicU64>,
    pub key_err: Vec<AtomicU64>,
    pub day_stamp: AtomicU64,
    // per-minute window for RPM quota
    pub rpm_window_start: AtomicU64,
    pub rpm_count: AtomicU64,
    // oauth (legacy single-account fields, kept for compat)
    pub oauth_token: Mutex<String>,
    pub oauth_expires_ms: AtomicU64,
    // oauth multi-account rotation
    pub oauth_accounts: Vec<OAuthAccountState>,
    pub oauth_idx: AtomicU64,
    pub data_policy: String,
}

impl ProviderState {
    pub fn from_cfg(p: &crate::config::ProviderCfg) -> Self {
        ProviderState {
            id: p.id.clone(),
            kind: p.kind.clone(),
            base_url: p.base_url.trim_end_matches('/').to_string(),
            models: p.models.clone(),
            secrets: p.secrets(),
            quota_daily_requests: p.quota_daily_requests,
            quota_daily_tokens: p.quota_daily_tokens,
            quota_rpm: p.quota_rpm,
            price_in: p.price_per_1k_input,
            price_out: p.price_per_1k_output,
            enabled: p.enabled,
            timeout_secs: if p.timeout_secs == 0 { 30 } else { p.timeout_secs },
            req_today: AtomicU64::new(0),
            tok_today: AtomicU64::new(0),
            req_total: AtomicU64::new(0),
            err_total: AtomicU64::new(0),
            consec_err: AtomicU64::new(0),
            cooldown_until_ms: AtomicU64::new(0),
            ewma_latency_ms: AtomicU64::new(0),
            key_idx: AtomicU64::new(0),
            weight: if p.weight > 0.0 { p.weight } else { 1.0 },
            max_concurrent: p.max_concurrent,
            inflight: AtomicU64::new(0),
            key_cooldown: p.secrets().iter().map(|_| AtomicU64::new(0)).collect(),
            key_err: p.secrets().iter().map(|_| AtomicU64::new(0)).collect(),
            day_stamp: AtomicU64::new(now_secs() / 86400),
            rpm_window_start: AtomicU64::new(now_secs()),
            rpm_count: AtomicU64::new(0),
            oauth_token: Mutex::new(String::new()),
            oauth_expires_ms: AtomicU64::new(0),
            oauth_accounts: p.oauth_accounts.iter().map(|a| OAuthAccountState::from_cfg(a)).collect(),
            oauth_idx: AtomicU64::new(0),
            data_policy: if p.data_policy.is_empty() { "allow".to_string() } else { p.data_policy.clone() },
        }
    }

    fn roll_day(&self) {
        let today = now_secs() / 86400;
        if self.day_stamp.load(Ordering::Relaxed) != today {
            if self.day_stamp.swap(today, Ordering::Relaxed) != today {
                self.req_today.store(0, Ordering::Relaxed);
                self.tok_today.store(0, Ordering::Relaxed);
            }
        }
    }

    pub fn in_cooldown(&self) -> bool {
        self.cooldown_until_ms.load(Ordering::Relaxed) > now_ms()
    }

    pub fn trip_cooldown(&self, secs: u64) {
        self.cooldown_until_ms
            .store(now_ms() + secs * 1000, Ordering::Relaxed);
    }

    /// Quota check (does not consume). Returns true if usable right now.
    pub fn quota_ok(&self, est_tokens: u64) -> bool {
        self.roll_day();
        if let Some(q) = self.quota_daily_requests {
            if self.req_today.load(Ordering::Relaxed) >= q {
                return false;
            }
        }
        if let Some(q) = self.quota_daily_tokens {
            if self.tok_today.load(Ordering::Relaxed) + est_tokens > q {
                return false;
            }
        }
        if let Some(rpm) = self.quota_rpm {
            let now = now_secs();
            let start = self.rpm_window_start.load(Ordering::Relaxed);
            if now - start >= 60 {
                return true; // window will reset on consume
            }
            if self.rpm_count.load(Ordering::Relaxed) + self.inflight.load(Ordering::Relaxed) >= rpm {
                return false;
            }
        }
        true
    }

    /// Consume quota for one request.
    pub fn consume(&self, tokens: u64) {
        self.roll_day();
        self.req_today.fetch_add(1, Ordering::Relaxed);
        self.tok_today.fetch_add(tokens, Ordering::Relaxed);
        self.req_total.fetch_add(1, Ordering::Relaxed);
        let now = now_secs();
        let start = self.rpm_window_start.load(Ordering::Relaxed);
        if now - start >= 60 {
            if self.rpm_window_start.swap(now, Ordering::Relaxed) != now {
                self.rpm_count.store(0, Ordering::Relaxed);
                self.rpm_count.fetch_add(1, Ordering::Relaxed);
                return;
            }
        }
        self.rpm_count.fetch_add(1, Ordering::Relaxed);
    }

    pub fn record_ok(&self, latency_ms: u64) {
        self.consec_err.store(0, Ordering::Relaxed);
        let cur = self.ewma_latency_ms.load(Ordering::Relaxed);
        let next = if cur == 0 {
            latency_ms
        } else {
            (cur * 7 + latency_ms) / 8
        };
        self.ewma_latency_ms.store(next, Ordering::Relaxed);
    }

    pub fn record_err(&self) {
        self.err_total.fetch_add(1, Ordering::Relaxed);
        let n = self.consec_err.fetch_add(1, Ordering::Relaxed) + 1;
        if n >= 5 {
            self.trip_cooldown(60);
        }
    }

    /// Next API key (round-robin). Empty string for keyless providers.
    /// Pick the healthiest available key (round-robin over non-cooling keys,
    /// preferring lowest error count). Returns (index, key).
    pub fn next_key_idx(&self) -> (usize, String) {
        if self.secrets.is_empty() {
            return (usize::MAX, String::new());
        }
        let n = self.secrets.len();
        let now = now_ms();
        let start = self.key_idx.fetch_add(1, Ordering::Relaxed) as usize;
        let mut best: Option<usize> = None;
        let mut best_err = u64::MAX;
        for off in 0..n {
            let i = (start + off) % n;
            if self.key_cooldown[i].load(Ordering::Relaxed) > now {
                continue;
            }
            let e = self.key_err[i].load(Ordering::Relaxed);
            if e < best_err {
                best_err = e;
                best = Some(i);
            }
        }
        match best {
            Some(i) => (i, self.secrets[i].clone()),
            None => {
                // all cooling: use the one expiring soonest
                let mut bi = 0usize;
                let mut bt = u64::MAX;
                for i in 0..n {
                    let c = self.key_cooldown[i].load(Ordering::Relaxed);
                    if c < bt { bt = c; bi = i; }
                }
                (bi, self.secrets[bi].clone())
            }
        }
    }

    pub fn next_key(&self) -> String {
        self.next_key_idx().1
    }

    /// Next OAuth account token (round-robin over available accounts).
    /// Refreshes expired tokens when a refresh_url is configured.
    pub fn next_oauth_token(&self) -> Option<String> {
        if self.oauth_accounts.is_empty() {
            return None;
        }
        let n = self.oauth_accounts.len();
        let start = self.oauth_idx.fetch_add(1, Ordering::Relaxed) as usize;
        for off in 0..n {
            let acc = &self.oauth_accounts[(start + off) % n];
            if !acc.available() {
                continue;
            }
            if acc.needs_refresh() && !acc.refresh_url.is_empty() {
                let refresh_token = acc.token();
                if let Ok((tok, exp)) = crate::providers::oauth_refresh(
                    &acc.refresh_url,
                    &acc.client_id,
                    &acc.client_secret,
                    &refresh_token,
                    5000,
                ) {
                    acc.set_token(tok, exp);
                }
            }
            let tok = acc.token();
            if !tok.is_empty() {
                return Some(tok);
            }
        }
        None
    }

    pub fn oauth_available(&self) -> usize {
        self.oauth_accounts.iter().filter(|a| a.available()).count()
    }

    /// Mark a key outcome: 429/401/403 -> cooldown; success -> reset errors.
    pub fn key_outcome(&self, idx: usize, ok: bool, status: u16) {
        if idx == usize::MAX || idx >= self.key_err.len() {
            return;
        }
        if ok {
            self.key_err[idx].store(0, Ordering::Relaxed);
            self.key_cooldown[idx].store(0, Ordering::Relaxed);
        } else {
            let e = self.key_err[idx].fetch_add(1, Ordering::Relaxed) + 1;
            if status == 429 {
                let cd = (30u64).saturating_mul(1u64 << e.min(4));
                self.key_cooldown[idx].store(now_ms() + cd * 1000, Ordering::Relaxed);
            } else if status == 401 || status == 403 {
                self.key_cooldown[idx].store(now_ms() + 300_000, Ordering::Relaxed);
            }
        }
    }

    pub fn keys_available(&self) -> usize {
        if self.secrets.is_empty() {
            return 0;
        }
        let now = now_ms();
        self.key_cooldown.iter().filter(|c| c.load(Ordering::Relaxed) <= now).count()
    }

    pub fn try_acquire(&self) -> bool {
        if self.max_concurrent == 0 {
            self.inflight.fetch_add(1, Ordering::Relaxed);
            return true;
        }
        let cur = self.inflight.load(Ordering::Relaxed);
        if cur >= self.max_concurrent {
            return false;
        }
        self.inflight.fetch_add(1, Ordering::Relaxed);
        true
    }

    pub fn release(&self) {
        self.inflight.fetch_sub(1, Ordering::Relaxed);
    }

    pub fn cost_micro(&self, in_tok: u64, out_tok: u64) -> u64 {
        let c = (in_tok as f64 * self.price_in + out_tok as f64 * self.price_out) / 1000.0;
        (c * 1_000_000.0) as u64
    }
}

// ---------------------------------------------------------------------------
// Response cache (byte-budgeted LRU)
// ---------------------------------------------------------------------------

struct CacheEntry {
    body: String,
    expires_ms: u64,
    last_used: u64,
}

pub struct Cache {
    map: HashMap<(u64, u64), CacheEntry>,
    bytes: usize,
    max_bytes: usize,
    tick: u64,
}

impl Cache {
    pub fn new(max_bytes: usize) -> Self {
        Cache {
            map: HashMap::new(),
            bytes: 0,
            max_bytes: max_bytes.max(4096),
            tick: 0,
        }
    }

    pub fn get(&mut self, key: (u64, u64)) -> Option<String> {
        let now = now_ms();
        self.tick += 1;
        let tick = self.tick;
        match self.map.get_mut(&key) {
            Some(e) => {
                if e.expires_ms < now {
                    let sz = e.body.len();
                    self.map.remove(&key);
                    self.bytes = self.bytes.saturating_sub(sz);
                    None
                } else {
                    e.last_used = tick;
                    Some(e.body.clone())
                }
            }
            None => None,
        }
    }

    pub fn put(&mut self, key: (u64, u64), body: String, ttl_secs: u64) {
        let sz = body.len();
        if sz > self.max_bytes {
            return; // never cache oversized entries
        }
        if let Some(old) = self.map.remove(&key) {
            self.bytes = self.bytes.saturating_sub(old.body.len());
        }
        while self.bytes + sz > self.max_bytes {
            // evict least-recently-used
            let mut victim: Option<(u64, u64)> = None;
            let mut oldest = u64::MAX;
            for (k, e) in self.map.iter() {
                if e.last_used < oldest {
                    oldest = e.last_used;
                    victim = Some(*k);
                }
            }
            match victim {
                Some(k) => {
                    if let Some(e) = self.map.remove(&k) {
                        self.bytes = self.bytes.saturating_sub(e.body.len());
                    }
                }
                None => break,
            }
        }
        self.tick += 1;
        let tick = self.tick;
        self.map.insert(
            key,
            CacheEntry {
                body,
                expires_ms: now_ms() + ttl_secs * 1000,
                last_used: tick,
            },
        );
        self.bytes += sz;
    }

    pub fn stats(&self) -> (usize, usize) {
        (self.map.len(), self.bytes)
    }
}

// ---------------------------------------------------------------------------
// Request log (ring buffer)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct LogEntry {
    pub ts_ms: u64,
    pub method: String,
    pub path: String,
    pub provider: String,
    pub model: String,
    pub status: u16,
    pub latency_ms: u64,
    pub tokens_in: u64,
    pub tokens_out: u64,
    pub cost_micro: u64,
    pub agent: String,
    pub cached: bool,
    pub attempts: u32,
    pub vkey: String,
}

pub struct RingLog {
    buf: Vec<Option<LogEntry>>,
    head: usize,
    len: usize,
}

impl RingLog {
    pub fn new(cap: usize) -> Self {
        let cap = cap.max(16);
        let mut buf = Vec::with_capacity(cap);
        for _ in 0..cap {
            buf.push(None);
        }
        RingLog { buf, head: 0, len: 0 }
    }
    pub fn push(&mut self, e: LogEntry) {
        let cap = self.buf.len();
        self.buf[self.head] = Some(e);
        self.head = (self.head + 1) % cap;
        if self.len < cap {
            self.len += 1;
        }
    }
    pub fn recent(&self, n: usize) -> Vec<LogEntry> {
        let mut out = Vec::with_capacity(n.min(self.len));
        let cap = self.buf.len();
        for i in 0..n.min(self.len) {
            let idx = (self.head + cap - 1 - i) % cap;
            if let Some(e) = &self.buf[idx] {
                out.push(e.clone());
            }
        }
        out
    }
}

// ---------------------------------------------------------------------------
// App state
// ---------------------------------------------------------------------------

pub struct AppState {
    pub cfg: Config,
    pub providers: Vec<Arc<ProviderState>>,
    pub cache: Mutex<Cache>,
    pub log: Mutex<RingLog>,
    pub sessions: Mutex<HashMap<String, (String, u64)>>, // session -> (provider,model), expiry ms
    pub agent_usage: Mutex<HashMap<String, (u64, u64, u64)>>, // agent -> (day, cost_micro, reqs)
    pub agent_rpm: Mutex<HashMap<String, (u64, u64)>>, // agent -> (window_start, count)
    pub model_health: Vec<ModelHealth>,
    pub model_names: Mutex<Vec<String>>,
    pub routing_mode: Mutex<String>,
    pub pinned_provider: Mutex<Option<String>>,
    pub started_ms: u64,
    pub total_requests: AtomicU64,
    pub total_errors: AtomicU64,
    pub total_cost_micro: AtomicU64,
    pub cache_hits: AtomicU64,
    pub cache_misses: AtomicU64,
    pub probe_running: AtomicBool,
    pub global_inflight: AtomicU64,
    pub rr_counter: AtomicU64,
    // additions
    pub vkeys: crate::vkeys::VirtualKeys,
    pub semcache: Mutex<crate::semcache::SemanticCache>,
    pub storage: Option<Arc<crate::storage::Storage>>,
    pub secret_key: Option<[u8; 32]>,
    pub guardrail_hits: AtomicU64,
    pub guardrail_blocks: AtomicU64,
    pub sem_hits: AtomicU64,
}

impl AppState {
    pub fn new(cfg: Config) -> Self {
        let providers: Vec<Arc<ProviderState>> = cfg
            .providers
            .iter()
            .map(|p| Arc::new(ProviderState::from_cfg(p)))
            .collect();
        let mut model_health = Vec::with_capacity(MAX_MODELS);
        for _ in 0..MAX_MODELS {
            model_health.push(ModelHealth::new());
        }
        let cache_max = cfg.cache_max_bytes;
        let log_max = cfg.request_log_max;
        let mode = cfg.routing_mode.clone();
        let pinned = cfg.pinned_provider.clone();
        let vkeys = crate::vkeys::VirtualKeys::new(cfg.virtual_keys.clone());
        let sem = crate::semcache::SemanticCache::new(
            cfg.semantic_cache.max_entries,
            cfg.semantic_cache.threshold,
            cache_max.max(64 * 1024),
        );
        let storage = if cfg.storage_path.is_empty() {
            None
        } else {
            match crate::storage::Storage::open(&cfg.storage_path) {
                Ok(s) => Some(Arc::new(s)),
                Err(e) => {
                    eprintln!("[nexoroute] storage disabled: {}", e);
                    None
                }
            }
        };
        let secret_key = cfg.secret_key.as_ref().map(|s| crate::crypto::derive_key(s));
        AppState {
            cfg,
            providers,
            cache: Mutex::new(Cache::new(cache_max)),
            log: Mutex::new(RingLog::new(log_max)),
            sessions: Mutex::new(HashMap::new()),
            agent_usage: Mutex::new(HashMap::new()),
            agent_rpm: Mutex::new(HashMap::new()),
            model_health,
            model_names: Mutex::new(Vec::new()),
            routing_mode: Mutex::new(mode),
            pinned_provider: Mutex::new(pinned),
            started_ms: now_ms(),
            total_requests: AtomicU64::new(0),
            total_errors: AtomicU64::new(0),
            total_cost_micro: AtomicU64::new(0),
            cache_hits: AtomicU64::new(0),
            cache_misses: AtomicU64::new(0),
            probe_running: AtomicBool::new(false),
            global_inflight: AtomicU64::new(0),
            rr_counter: AtomicU64::new(0),
            vkeys,
            semcache: Mutex::new(sem),
            storage,
            secret_key,
            guardrail_hits: AtomicU64::new(0),
            guardrail_blocks: AtomicU64::new(0),
            sem_hits: AtomicU64::new(0),
        }
    }

    pub fn provider_by_id(&self, id: &str) -> Option<Arc<ProviderState>> {
        self.providers.iter().find(|p| p.id == id).cloned()
    }

    /// Index of a model in the health table (creates the name slot if new).
    pub fn model_index(&self, name: &str) -> usize {
        {
            let names = self.model_names.lock().unwrap();
            if let Some(i) = names.iter().position(|n| n == name) {
                return i;
            }
        }
        let mut names = self.model_names.lock().unwrap();
        if let Some(i) = names.iter().position(|n| n == name) {
            return i;
        }
        if names.len() >= MAX_MODELS {
            return 0;
        }
        names.push(name.to_string());
        names.len() - 1
    }

    pub fn health_of(&self, model: &str) -> Option<&ModelHealth> {
        let names = self.model_names.lock().unwrap();
        names.iter().position(|n| n == model).map(|i| &self.model_health[i])
    }

    pub fn session_pick(&self, session: &str) -> Option<String> {
        let m = self.sessions.lock().unwrap();
        match m.get(session) {
            Some((v, exp)) if *exp > now_ms() => Some(v.clone()),
            _ => None,
        }
    }

    pub fn session_store(&self, session: &str, provider: &str, model: &str) {
        let mut m = self.sessions.lock().unwrap();
        if m.len() > 256 {
            // drop expired first, then clear (bounded memory)
            let now = now_ms();
            m.retain(|_, (_, exp)| *exp > now);
            if m.len() > 256 { m.clear(); }
        }
        m.insert(
            session.to_string(),
            (format!("{}\n{}", provider, model), now_ms() + 30 * 60 * 1000),
        );
    }

    pub fn session_get(&self, session: &str) -> Option<(String, String)> {
        let v = self.session_pick(session)?;
        let mut parts = v.splitn(2, '\n');
        let p = parts.next()?.to_string();
        let m = parts.next()?.to_string();
        Some((p, m))
    }

    /// Agent budget check. Returns Err(message) if over budget/rpm.
    pub fn agent_check(&self, agent_id: &str) -> Result<(), String> {
        let agent = match self.cfg.agent(agent_id) {
            Some(a) => a.clone(),
            None => return Ok(()),
        };
        let today = now_secs() / 86400;
        if let Some(budget) = agent.daily_budget_usd {
            let usage = self.agent_usage.lock().unwrap();
            let spent = match usage.get(agent_id) {
                Some((day, cost, _)) if *day == today => *cost,
                _ => 0,
            };
            if spent as f64 / 1_000_000.0 >= budget {
                return Err(format!("agent {} daily budget exhausted", agent_id));
            }
        }
        if let Some(rpm) = agent.max_requests_per_minute {
            let now = now_secs();
            let mut m = self.agent_rpm.lock().unwrap();
            let e = m.entry(agent_id.to_string()).or_insert((now, 0));
            if now - e.0 >= 60 {
                e.0 = now;
                e.1 = 0;
            }
            if e.1 >= rpm {
                return Err(format!("agent {} rate limit exceeded", agent_id));
            }
            e.1 += 1;
        }
        Ok(())
    }

    pub fn agent_charge(&self, agent_id: &str, cost_micro: u64) {
        let today = now_secs() / 86400;
        let mut m = self.agent_usage.lock().unwrap();
        let e = m.entry(agent_id.to_string()).or_insert((today, 0, 0));
        if e.0 != today {
            e.0 = today;
            e.1 = 0;
            e.2 = 0;
        }
        e.1 += cost_micro;
        e.2 += 1;
    }

    pub fn push_log(&self, e: LogEntry) {
        if let Some(st) = &self.storage {
            st.insert_log(&crate::storage::LogRow {
                ts_ms: e.ts_ms as i64,
                method: e.method.clone(),
                path: e.path.clone(),
                provider: e.provider.clone(),
                model: e.model.clone(),
                status: e.status as i64,
                latency_ms: e.latency_ms as i64,
                tokens_in: e.tokens_in as i64,
                tokens_out: e.tokens_out as i64,
                cost_micro: e.cost_micro as i64,
                agent: e.agent.clone(),
                cached: if e.cached { 1 } else { 0 },
                attempts: e.attempts as i64,
                vkey: e.vkey.clone(),
            });
        }
        if let Ok(mut l) = self.log.lock() {
            l.push(e);
        }
    }

    pub fn sleep_ms(ms: u64) {
        std::thread::sleep(Duration::from_millis(ms));
    }
}

pub fn cache_key(parts: &[&str]) -> (u64, u64) {
    let mut joined = String::with_capacity(256);
    for p in parts {
        joined.push_str(p);
        joined.push('\n');
    }
    let h1 = fnv1a(joined.as_bytes(), 0);
    let h2 = fnv1a(joined.as_bytes(), 0x9e37_79b9_7f4a_7c15);
    (h1, h2)
}

// ---------------------------------------------------------------------------
// OAuth multi-account state
// ---------------------------------------------------------------------------

#[derive(Debug)]
pub struct OAuthAccountState {
    pub id: String,
    pub token_file: String,
    pub refresh_url: String,
    pub client_id: String,
    pub client_secret: String,
    pub access_token: Mutex<String>,
    pub expires_ms: AtomicU64,
    pub cooldown_until_ms: AtomicU64,
    pub err_count: AtomicU64,
}

impl OAuthAccountState {
    pub fn from_cfg(a: &crate::config::OAuthAccountCfg) -> Self {
        let mut tok = crate::config::expand_secret(&a.access_token);
        if tok.is_empty() && !a.token_file.is_empty() {
            if let Ok(content) = std::fs::read_to_string(&a.token_file) {
                // token file may be plain text or JSON with access_token
                if let Ok(v) = serde_json::from_str::<serde_json::Value>(&content) {
                    tok = v.get("access_token").and_then(|x| x.as_str()).unwrap_or("").to_string();
                    if tok.is_empty() {
                        tok = v.get("token").and_then(|x| x.as_str()).unwrap_or("").to_string();
                    }
                } else {
                    tok = content.trim().to_string();
                }
            }
        }
        OAuthAccountState {
            id: if a.id.is_empty() { "oauth".to_string() } else { a.id.clone() },
            token_file: a.token_file.clone(),
            refresh_url: a.refresh_url.clone(),
            client_id: a.client_id.clone(),
            client_secret: crate::config::expand_secret(&a.client_secret),
            access_token: Mutex::new(tok),
            expires_ms: AtomicU64::new(0),
            cooldown_until_ms: AtomicU64::new(0),
            err_count: AtomicU64::new(0),
        }
    }

    pub fn available(&self) -> bool {
        self.cooldown_until_ms.load(Ordering::Relaxed) <= now_ms()
    }

    pub fn token(&self) -> String {
        self.access_token.lock().unwrap().clone()
    }

    pub fn set_token(&self, tok: String, expires_in_secs: u64) {
        *self.access_token.lock().unwrap() = tok;
        self.expires_ms.store(now_ms() + expires_in_secs * 1000, Ordering::Relaxed);
        self.err_count.store(0, Ordering::Relaxed);
        self.cooldown_until_ms.store(0, Ordering::Relaxed);
    }

    pub fn needs_refresh(&self) -> bool {
        let exp = self.expires_ms.load(Ordering::Relaxed);
        exp > 0 && exp < now_ms() + 60_000
    }

    pub fn record_err(&self, status: u16) {
        let e = self.err_count.fetch_add(1, Ordering::Relaxed) + 1;
        if status == 401 || status == 403 {
            self.cooldown_until_ms.store(now_ms() + 300_000, Ordering::Relaxed);
        } else if status == 429 {
            let cd = 30u64.saturating_mul(1u64 << e.min(4));
            self.cooldown_until_ms.store(now_ms() + cd * 1000, Ordering::Relaxed);
        }
    }

    pub fn record_ok(&self) {
        self.err_count.store(0, Ordering::Relaxed);
    }
}
