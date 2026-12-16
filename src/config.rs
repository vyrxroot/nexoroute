// Copyright (c) 2026 Alireza Mohammadi Sani (@vyrxroot). All rights reserved.
// NEXOROUTE Source-Available License v1.0 — see LICENSE. No redistribution.
//! Configuration: server limits, providers (with quotas), agents, combos.
//!
//! Secrets may be given literally or as `env:VAR_NAME` to read from the
//! environment at load time.

use serde::Deserialize;

fn d_port() -> u16 {
    20128
}
fn d_host() -> String {
    "127.0.0.1".to_string()
}
fn d_workers() -> usize {
    2
}
fn d_max_body() -> usize {
    8_388_608
}
fn d_cache_bytes() -> usize {
    131_072
}
fn d_cache_ttl() -> u64 {
    300
}
fn d_log_max() -> usize {
    50
}
fn d_retry() -> u64 {
    600
}
fn d_probe_ms() -> u64 {
    10
}
fn d_probe_timeout() -> u64 {
    1500
}
fn d_probe_inflight() -> usize {
    4
}
fn d_strategy() -> String {
    "quota".to_string()
}
fn d_mode() -> String {
    "auto".to_string()
}
fn d_kind() -> String {
    "openai".to_string()
}
fn d_timeout() -> u64 {
    30
}
fn d_enabled() -> bool {
    true
}
fn d_alert_threshold() -> f64 {
    0.9
}
fn d_guardrail_mode() -> String {
    "block".to_string()
}
fn d_semantic_threshold() -> f64 {
    0.92
}
fn d_semantic_max() -> usize {
    64
}

#[derive(Debug, Clone, Deserialize)]
pub struct OAuthCfg {
    #[serde(default)]
    pub token_file: String,
    #[serde(default)]
    pub refresh_url: String,
    #[serde(default)]
    pub client_id: String,
    #[serde(default)]
    pub client_secret: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ProviderCfg {
    pub id: String,
    #[serde(default = "d_kind")]
    pub kind: String,
    #[serde(default)]
    pub base_url: String,
    #[serde(default)]
    pub api_key: Option<String>,
    #[serde(default)]
    pub api_keys: Vec<String>,
    #[serde(default)]
    pub models: Vec<String>,
    #[serde(default)]
    pub quota_daily_requests: Option<u64>,
    #[serde(default)]
    pub quota_daily_tokens: Option<u64>,
    #[serde(default)]
    pub quota_rpm: Option<u64>,
    #[serde(default)]
    pub price_per_1k_input: f64,
    #[serde(default)]
    pub price_per_1k_output: f64,
    #[serde(default = "d_enabled")]
    pub enabled: bool,
    #[serde(default = "d_timeout")]
    pub timeout_secs: u64,
    #[serde(default)]
    pub oauth: Option<OAuthCfg>,
    /// Routing strategy weight for this provider (higher = preferred).
    #[serde(default)]
    pub weight: f64,
    /// Per-provider max concurrent in-flight requests (0 = unlimited).
    #[serde(default)]
    pub max_concurrent: u64,
    /// OAuth accounts (multi-account rotation, e.g. several Claude/Codex
    /// subscriptions). Each account has its own token file + refresh.
    #[serde(default)]
    pub oauth_accounts: Vec<OAuthAccountCfg>,
    /// Data policy: "allow" (default) or "deny" — deny excludes this
    /// provider from requests that carry a data-policy restriction.
    #[serde(default)]
    pub data_policy: String,
}

impl ProviderCfg {
    /// All secrets for this provider (api_key + api_keys), env-expanded.
    pub fn secrets(&self) -> Vec<String> {
        let mut out = Vec::new();
        if let Some(k) = &self.api_key {
            if !k.is_empty() {
                out.push(expand_secret(k));
            }
        }
        for k in &self.api_keys {
            if !k.is_empty() {
                out.push(expand_secret(k));
            }
        }
        out
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct AgentCfg {
    pub id: String,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub cascade: Vec<String>,
    #[serde(default)]
    pub system_prompt: Option<String>,
    #[serde(default)]
    pub temperature: Option<f64>,
    #[serde(default)]
    pub daily_budget_usd: Option<f64>,
    #[serde(default)]
    pub max_requests_per_minute: Option<u64>,
    #[serde(default)]
    pub allowed_providers: Vec<String>,
    #[serde(default)]
    pub blocked_providers: Vec<String>,
    #[serde(default)]
    pub cache_ttl_secs: Option<u64>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ComboCfg {
    pub id: String,
    #[serde(default)]
    pub models: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Config {
    #[serde(default = "d_port")]
    pub port: u16,
    #[serde(default = "d_host")]
    pub host: String,
    #[serde(default = "d_workers")]
    pub workers: usize,
    #[serde(default = "d_max_body")]
    pub max_body_bytes: usize,
    #[serde(default = "d_cache_bytes")]
    pub cache_max_bytes: usize,
    #[serde(default = "d_cache_ttl")]
    pub cache_ttl_secs: u64,
    #[serde(default = "d_log_max")]
    pub request_log_max: usize,
    /// How long a single client request keeps retrying/failing over
    /// before giving up. Default 600s (10 minutes).
    #[serde(default = "d_retry")]
    pub retry_budget_secs: u64,
    /// Prober tick interval in milliseconds.
    #[serde(default = "d_probe_ms")]
    pub probe_interval_ms: u64,
    #[serde(default = "d_probe_timeout")]
    pub probe_timeout_ms: u64,
    #[serde(default = "d_probe_inflight")]
    pub probe_max_inflight: usize,
    #[serde(default = "d_mode")]
    pub routing_mode: String,
    #[serde(default)]
    pub pinned_provider: Option<String>,
    #[serde(default)]
    pub providers: Vec<ProviderCfg>,
    #[serde(default)]
    pub agents: Vec<AgentCfg>,
    #[serde(default)]
    pub combos: Vec<ComboCfg>,
    #[serde(default)]
    pub api_keys: Vec<String>,
    #[serde(default)]
    pub admin_key: Option<String>,
    /// Routing strategy: "quota" (default), "latency", "cost", "round_robin",
    /// "least_busy", "random".
    #[serde(default = "d_strategy")]
    pub routing_strategy: String,
    /// Enable RTK tool-output compression on chat responses.
    #[serde(default)]
    pub rtk_enabled: bool,
    /// Max concurrent in-flight requests across the gateway (0 = unlimited).
    #[serde(default)]
    pub max_concurrent_total: u64,
    // ---- v3: virtual keys, guardrails, conditional routing, persistence ----
    /// Virtual keys with per-key budgets, RPM/TPM caps and model allowlists.
    #[serde(default)]
    pub virtual_keys: Vec<VirtualKeyCfg>,
    /// Guardrail rules applied to request text before routing.
    #[serde(default)]
    pub guardrails: GuardrailCfg,
    /// Conditional routing rules (header/body/length based) + canary splits.
    #[serde(default)]
    pub routing_rules: Vec<RoutingRuleCfg>,
    /// Semantic cache settings (embedding-free: token-set similarity).
    #[serde(default)]
    pub semantic_cache: SemanticCacheCfg,
    /// Persistent storage (SQLite). Empty path = disabled (pure in-memory).
    #[serde(default)]
    pub storage_path: String,
    /// Master passphrase for encrypted secrets at rest (env:VAR supported).
    #[serde(default)]
    pub secret_key: Option<String>,
    /// External MCP servers to proxy to (gateway mode).
    #[serde(default)]
    pub mcp_servers: Vec<McpServerCfg>,
    /// A2A (agent-to-agent) endpoint settings.
    #[serde(default)]
    pub a2a: A2aCfg,
    /// Webhook fired on budget/quota alerts (POST JSON). Empty = disabled.
    #[serde(default)]
    pub alert_webhook: String,
    /// Alert threshold: fire when a provider/agent crosses this fraction
    /// of its daily budget (0.0-1.0).
    #[serde(default = "d_alert_threshold")]
    pub alert_threshold: f64,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            port: d_port(),
            host: d_host(),
            workers: d_workers(),
            max_body_bytes: d_max_body(),
            cache_max_bytes: d_cache_bytes(),
            cache_ttl_secs: d_cache_ttl(),
            request_log_max: d_log_max(),
            retry_budget_secs: d_retry(),
            probe_interval_ms: d_probe_ms(),
            probe_timeout_ms: d_probe_timeout(),
            probe_max_inflight: d_probe_inflight(),
            routing_mode: d_mode(),
            pinned_provider: None,
            providers: Vec::new(),
            agents: Vec::new(),
            combos: Vec::new(),
            api_keys: Vec::new(),
            admin_key: None,
            routing_strategy: d_strategy(),
            rtk_enabled: false,
            max_concurrent_total: 0,
            virtual_keys: Vec::new(),
            guardrails: GuardrailCfg::default(),
            routing_rules: Vec::new(),
            semantic_cache: SemanticCacheCfg::default(),
            storage_path: String::new(),
            secret_key: None,
            mcp_servers: Vec::new(),
            a2a: A2aCfg::default(),
            alert_webhook: String::new(),
            alert_threshold: d_alert_threshold(),
        }
    }
}

pub fn expand_secret(s: &str) -> String {
    if let Some(var) = s.strip_prefix("env:") {
        std::env::var(var).unwrap_or_default()
    } else {
        s.to_string()
    }
}

/// One OAuth subscription account attached to a provider.
#[derive(Debug, Clone, Deserialize)]
pub struct OAuthAccountCfg {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub token_file: String,
    #[serde(default)]
    pub refresh_url: String,
    #[serde(default)]
    pub client_id: String,
    #[serde(default)]
    pub client_secret: String,
    /// Static access token (alternative to token_file).
    #[serde(default)]
    pub access_token: String,
}

/// A virtual API key issued by the gateway: budget, rate caps, model
/// allowlist, team/user attribution and metadata.
#[derive(Debug, Clone, Deserialize)]
pub struct VirtualKeyCfg {
    pub key: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub team: String,
    #[serde(default)]
    pub user: String,
    /// Daily budget in USD (None = unlimited).
    #[serde(default)]
    pub daily_budget_usd: Option<f64>,
    /// Monthly budget in USD (None = unlimited).
    #[serde(default)]
    pub monthly_budget_usd: Option<f64>,
    #[serde(default)]
    pub max_rpm: Option<u64>,
    #[serde(default)]
    pub max_tpm: Option<u64>,
    /// Model allowlist (empty = all models allowed).
    #[serde(default)]
    pub allowed_models: Vec<String>,
    /// Provider allowlist (empty = all providers allowed).
    #[serde(default)]
    pub allowed_providers: Vec<String>,
    #[serde(default)]
    pub blocked: bool,
    /// Free-form metadata (cost-center, project, ...).
    #[serde(default)]
    pub metadata: std::collections::HashMap<String, String>,
}

/// Guardrail configuration: PII redaction, prompt-injection patterns and
/// custom block/allow patterns, applied to the request text.
#[derive(Debug, Clone, Deserialize)]
pub struct GuardrailCfg {
    #[serde(default)]
    pub enabled: bool,
    /// "block" (reject matching requests) or "redact" (strip matches).
    #[serde(default = "d_guardrail_mode")]
    pub mode: String,
    #[serde(default)]
    pub redact_pii: bool,
    #[serde(default)]
    pub block_injection: bool,
    /// Custom substrings (case-insensitive) that trigger the guardrail.
    #[serde(default)]
    pub block_patterns: Vec<String>,
    /// Custom substrings that are always allowed through (checked first).
    #[serde(default)]
    pub allow_patterns: Vec<String>,
}

impl Default for GuardrailCfg {
    fn default() -> Self {
        GuardrailCfg {
            enabled: false,
            mode: d_guardrail_mode(),
            redact_pii: false,
            block_injection: false,
            block_patterns: Vec::new(),
            allow_patterns: Vec::new(),
        }
    }
}

/// One conditional routing rule. Conditions are ANDed; the first matching
/// rule wins. `canary_percent` splits traffic deterministically by hash.
#[derive(Debug, Clone, Deserialize)]
pub struct RoutingRuleCfg {
    #[serde(default)]
    pub id: String,
    /// Header name that must be present (and equal `header_value` if set).
    #[serde(default)]
    pub header: String,
    #[serde(default)]
    pub header_value: String,
    /// Substring that must appear in the request body text.
    #[serde(default)]
    pub body_contains: String,
    /// Minimum estimated input tokens.
    #[serde(default)]
    pub min_tokens: Option<u64>,
    /// Maximum estimated input tokens.
    #[serde(default)]
    pub max_tokens: Option<u64>,
    /// Model to route to when the rule matches (virtual or concrete).
    #[serde(default)]
    pub model: String,
    /// Canary: only this percent of matching traffic goes to `model`,
    /// the rest falls through to normal routing. 0/None = always.
    #[serde(default)]
    pub canary_percent: Option<u64>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct SemanticCacheCfg {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "d_semantic_threshold")]
    pub threshold: f64,
    #[serde(default = "d_semantic_max")]
    pub max_entries: usize,
}

impl Default for SemanticCacheCfg {
    fn default() -> Self {
        SemanticCacheCfg { enabled: false, threshold: d_semantic_threshold(), max_entries: d_semantic_max() }
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct McpServerCfg {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub base_url: String,
    #[serde(default)]
    pub api_key: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct A2aCfg {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub name: String,
}

impl Default for A2aCfg {
    fn default() -> Self {
        A2aCfg { enabled: false, name: "nexoroute".to_string() }
    }
}

impl Config {
    pub fn load(path: &str) -> Config {
        match std::fs::read_to_string(path) {
            Ok(text) => match serde_json::from_str::<Config>(&text) {
                Ok(mut cfg) => {
                    cfg.api_keys = cfg.api_keys.iter().map(|k| expand_secret(k)).filter(|k| !k.is_empty()).collect();
                    if let Some(a) = &cfg.admin_key {
                        cfg.admin_key = Some(expand_secret(a));
                    }
                    cfg
                }
                Err(e) => {
                    eprintln!("[nexoroute] config parse error in {}: {}; using defaults", path, e);
                    Config::default()
                }
            },
            Err(_) => Config::default(),
        }
    }

    pub fn provider(&self, id: &str) -> Option<&ProviderCfg> {
        self.providers.iter().find(|p| p.id == id)
    }

    pub fn agent(&self, id: &str) -> Option<&AgentCfg> {
        self.agents.iter().find(|a| a.id == id)
    }

    pub fn combo(&self, id: &str) -> Option<&ComboCfg> {
        self.combos.iter().find(|c| c.id == id)
    }
}
