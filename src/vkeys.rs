// Copyright (c) 2026 Alireza Mohammadi Sani (@vyrxroot). All rights reserved.
// NEXOROUTE Source-Available License v1.0 — see LICENSE. No redistribution.
//! Virtual keys: gateway-issued API keys with per-key daily/monthly
//! budgets, RPM/TPM caps, model/provider allowlists, team/user
//! attribution and metadata. Usage is tracked in memory (bounded by the
//! number of configured keys) and optionally persisted via SQLite.

use crate::config::VirtualKeyCfg;
use crate::util::{now_ms, now_secs};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

pub struct KeyUsage {
    pub day: AtomicU64,
    pub cost_today_micro: AtomicU64,
    pub cost_month_micro: AtomicU64,
    pub month: AtomicU64,
    pub req_today: AtomicU64,
    pub tok_today: AtomicU64,
    pub rpm_window_start: AtomicU64,
    pub rpm_count: AtomicU64,
    pub tpm_window_start: AtomicU64,
    pub tpm_count: AtomicU64,
    pub total_requests: AtomicU64,
    pub total_cost_micro: AtomicU64,
    pub total_errors: AtomicU64,
}

impl KeyUsage {
    pub fn new() -> Self {
        KeyUsage {
            day: AtomicU64::new(0),
            cost_today_micro: AtomicU64::new(0),
            cost_month_micro: AtomicU64::new(0),
            month: AtomicU64::new(0),
            req_today: AtomicU64::new(0),
            tok_today: AtomicU64::new(0),
            rpm_window_start: AtomicU64::new(0),
            rpm_count: AtomicU64::new(0),
            tpm_window_start: AtomicU64::new(0),
            tpm_count: AtomicU64::new(0),
            total_requests: AtomicU64::new(0),
            total_cost_micro: AtomicU64::new(0),
            total_errors: AtomicU64::new(0),
        }
    }

    fn roll(&self) {
        let today = now_secs() / 86400;
        if self.day.load(Ordering::Relaxed) != today {
            self.day.store(today, Ordering::Relaxed);
            self.cost_today_micro.store(0, Ordering::Relaxed);
            self.req_today.store(0, Ordering::Relaxed);
            self.tok_today.store(0, Ordering::Relaxed);
        }
        let month = now_secs() / (86400 * 30);
        if self.month.load(Ordering::Relaxed) != month {
            self.month.store(month, Ordering::Relaxed);
            self.cost_month_micro.store(0, Ordering::Relaxed);
        }
    }
}

pub struct VirtualKeyState {
    pub cfg: VirtualKeyCfg,
    pub usage: KeyUsage,
}

pub struct VirtualKeys {
    pub keys: Vec<VirtualKeyState>,
    pub by_key: HashMap<String, usize>,
    pub alerted: Mutex<HashMap<String, u64>>, // key -> last alert day
}

impl VirtualKeys {
    pub fn new(cfgs: Vec<VirtualKeyCfg>) -> Self {
        let mut by_key = HashMap::new();
        let mut keys = Vec::with_capacity(cfgs.len());
        for (i, c) in cfgs.into_iter().enumerate() {
            let expanded = crate::config::expand_secret(&c.key);
            by_key.insert(crate::crypto::hex(&crate::crypto::derive_key(&expanded)), i);
            keys.push(VirtualKeyState { cfg: c, usage: KeyUsage::new() });
        }
        VirtualKeys { keys, by_key, alerted: Mutex::new(HashMap::new()) }
    }

    pub fn find(&self, key: &str) -> Option<usize> {
        let h = crate::crypto::hex(&crate::crypto::derive_key(key));
        self.by_key.get(&h).copied()
    }

    pub fn is_empty(&self) -> bool {
        self.keys.is_empty()
    }

    /// Returns Err(message) if the key may not make this request.
    pub fn authorize(&self, idx: usize, model: &str, est_tokens: u64) -> Result<(), String> {
        let ks = &self.keys[idx];
        let c = &ks.cfg;
        if c.blocked {
            return Err(format!("virtual key '{}' is blocked", c.name));
        }
        if !c.allowed_models.is_empty() && !c.allowed_models.iter().any(|m| m == model) {
            return Err(format!("model '{}' not allowed for key '{}'", model, c.name));
        }
        ks.usage.roll();
        if let Some(b) = c.daily_budget_usd {
            if ks.usage.cost_today_micro.load(Ordering::Relaxed) as f64 / 1_000_000.0 >= b {
                return Err(format!("daily budget exceeded for key '{}'", c.name));
            }
        }
        if let Some(b) = c.monthly_budget_usd {
            if ks.usage.cost_month_micro.load(Ordering::Relaxed) as f64 / 1_000_000.0 >= b {
                return Err(format!("monthly budget exceeded for key '{}'", c.name));
            }
        }
        let now = now_secs();
        if let Some(rpm) = c.max_rpm {
            let start = ks.usage.rpm_window_start.load(Ordering::Relaxed);
            if now - start < 60 && ks.usage.rpm_count.load(Ordering::Relaxed) >= rpm {
                return Err(format!("rpm limit exceeded for key '{}'", c.name));
            }
        }
        if let Some(tpm) = c.max_tpm {
            let start = ks.usage.tpm_window_start.load(Ordering::Relaxed);
            if now - start < 60 && ks.usage.tpm_count.load(Ordering::Relaxed) + est_tokens >= tpm {
                return Err(format!("tpm limit exceeded for key '{}'", c.name));
            }
        }
        Ok(())
    }

    /// Check provider allowlist (empty = all allowed).
    pub fn provider_allowed(&self, idx: usize, provider_id: &str) -> bool {
        let allow = &self.keys[idx].cfg.allowed_providers;
        allow.is_empty() || allow.iter().any(|p| p == provider_id)
    }

    pub fn charge(&self, idx: usize, cost_micro: u64, tokens: u64, ok: bool) {
        let ks = &self.keys[idx];
        ks.usage.roll();
        ks.usage.cost_today_micro.fetch_add(cost_micro, Ordering::Relaxed);
        ks.usage.cost_month_micro.fetch_add(cost_micro, Ordering::Relaxed);
        ks.usage.req_today.fetch_add(1, Ordering::Relaxed);
        ks.usage.tok_today.fetch_add(tokens, Ordering::Relaxed);
        ks.usage.total_requests.fetch_add(1, Ordering::Relaxed);
        ks.usage.total_cost_micro.fetch_add(cost_micro, Ordering::Relaxed);
        if !ok {
            ks.usage.total_errors.fetch_add(1, Ordering::Relaxed);
        }
        let now = now_secs();
        let start = ks.usage.rpm_window_start.load(Ordering::Relaxed);
        if now - start >= 60 {
            if ks.usage.rpm_window_start.swap(now, Ordering::Relaxed) != now {
                ks.usage.rpm_count.store(1, Ordering::Relaxed);
            } else {
                ks.usage.rpm_count.fetch_add(1, Ordering::Relaxed);
            }
        } else {
            ks.usage.rpm_count.fetch_add(1, Ordering::Relaxed);
        }
        let tstart = ks.usage.tpm_window_start.load(Ordering::Relaxed);
        if now - tstart >= 60 {
            if ks.usage.tpm_window_start.swap(now, Ordering::Relaxed) != now {
                ks.usage.tpm_count.store(tokens, Ordering::Relaxed);
            } else {
                ks.usage.tpm_count.fetch_add(tokens, Ordering::Relaxed);
            }
        } else {
            ks.usage.tpm_count.fetch_add(tokens, Ordering::Relaxed);
        }
    }

    /// Fraction of daily budget used (for alerts/dashboard). None if no budget.
    pub fn budget_fraction(&self, idx: usize) -> Option<f64> {
        let ks = &self.keys[idx];
        ks.usage.roll();
        ks.cfg.daily_budget_usd.map(|b| {
            if b <= 0.0 { 0.0 } else { ks.usage.cost_today_micro.load(Ordering::Relaxed) as f64 / 1_000_000.0 / b }
        })
    }

    pub fn should_alert(&self, idx: usize, threshold: f64) -> bool {
        let frac = match self.budget_fraction(idx) {
            Some(f) => f,
            None => return false,
        };
        if frac < threshold {
            return false;
        }
        let today = now_secs() / 86400;
        let name = self.keys[idx].cfg.name.clone();
        let mut m = self.alerted.lock().unwrap();
        let last = m.entry(name).or_insert(0);
        if *last != today {
            *last = today;
            true
        } else {
            false
        }
    }

    pub fn snapshot(&self, idx: usize) -> serde_json::Value {
        let ks = &self.keys[idx];
        ks.usage.roll();
        serde_json::json!({
            "name": ks.cfg.name,
            "team": ks.cfg.team,
            "user": ks.cfg.user,
            "blocked": ks.cfg.blocked,
            "daily_budget_usd": ks.cfg.daily_budget_usd,
            "monthly_budget_usd": ks.cfg.monthly_budget_usd,
            "cost_today_micro": ks.usage.cost_today_micro.load(Ordering::Relaxed),
            "cost_month_micro": ks.usage.cost_month_micro.load(Ordering::Relaxed),
            "req_today": ks.usage.req_today.load(Ordering::Relaxed),
            "tok_today": ks.usage.tok_today.load(Ordering::Relaxed),
            "total_requests": ks.usage.total_requests.load(Ordering::Relaxed),
            "total_cost_micro": ks.usage.total_cost_micro.load(Ordering::Relaxed),
            "total_errors": ks.usage.total_errors.load(Ordering::Relaxed),
            "allowed_models": ks.cfg.allowed_models,
            "allowed_providers": ks.cfg.allowed_providers,
            "metadata": ks.cfg.metadata,
            "budget_fraction": self.budget_fraction(idx),
        })
    }

    pub fn now_ms_pub() -> u64 {
        now_ms()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::VirtualKeyCfg;

    fn mk() -> VirtualKeys {
        VirtualKeys::new(vec![VirtualKeyCfg {
            key: "vk-test".into(),
            name: "test".into(),
            team: "eng".into(),
            user: "alice".into(),
            daily_budget_usd: Some(0.001),
            monthly_budget_usd: None,
            max_rpm: Some(2),
            max_tpm: None,
            allowed_models: vec!["smart".into()],
            allowed_providers: vec![],
            blocked: false,
            metadata: Default::default(),
        }])
    }

    #[test]
    fn model_allowlist() {
        let vk = mk();
        let i = vk.find("vk-test").unwrap();
        assert!(vk.authorize(i, "smart", 10).is_ok());
        assert!(vk.authorize(i, "gpt-4o", 10).is_err());
    }

    #[test]
    fn budget_and_rpm() {
        let vk = mk();
        let i = vk.find("vk-test").unwrap();
        vk.charge(i, 600, 10, true);
        vk.charge(i, 600, 10, true);
        // 1200 micro = $0.0012 > $0.001 budget
        assert!(vk.authorize(i, "smart", 10).is_err());
    }
}
