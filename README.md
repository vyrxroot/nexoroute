<div align="center">

# ⚡ NEXOROUTE

### One Infrastructure. Every Model. Every Agent.

**Universal AI gateway in Rust** — quota-aware auto-switching across providers, models and keys,
tireless failover, live model probing, virtual keys, guardrails, semantic cache, MCP + A2A —
in a **single binary that stays under 5 MB RSS even when a model returns tens of megabytes**.

[![CI](https://github.com/vyrxroot/nexoroute/actions/workflows/ci.yml/badge.svg)](https://github.com/vyrxroot/nexoroute/actions/workflows/ci.yml)
![Rust](https://img.shields.io/badge/Rust-1.75%2B-dea584?logo=rust)
![License](https://img.shields.io/badge/License-Source--Available-red)
![Binary](https://img.shields.io/badge/binary-~3.6MB-blue)
![RSS](https://img.shields.io/badge/RSS-%3C5MB-green)
![Version](https://img.shields.io/badge/version-1.0.0-blue)

</div>

> **License:** NEXOROUTE is **source-available, not open source** — © 2026 Alireza Mohammadi Sani (@vyrxroot), all rights reserved.
> You may run it anywhere you like (personal devices, VPS, hosting, home server). You may **not** redistribute, re-upload, sell or rebrand it.
> Unauthorized copies are taken down via DMCA. Full terms: [LICENSE](LICENSE) · [NOTICE](NOTICE)

---

## 🚀 Run it anywhere

One static binary, zero runtime dependencies. Pick your platform:

| Where | How | Command |
|---|---|---|
| **Any VPS / dedicated server** | systemd service | `sudo bash deploy/install-linux.sh` |
| **Any Docker host** (VPS, NAS, shared hosting with Docker) | Docker Compose | `docker compose up -d` |
| **Shared hosting / cPanel-style** | Run the Linux binary under your panel's app runner / supervisor, config next to it | `./nexoroute --config nexoroute.json` |
| **Personal PC — Windows** | PowerShell helper | `powershell -ExecutionPolicy Bypass -File deploy\run-windows.ps1` |
| **Personal PC — macOS** | Shell helper | `bash deploy/run-macos.sh` |
| **Personal PC — Linux** | Direct binary | `./nexoroute` |
| **Home server / Raspberry Pi / NAS** | Docker or native binary (ARM builds in Releases) | `docker compose up -d` |
| **Behind a domain (HTTPS)** | Caddy (auto-TLS) or nginx in front | see [deploy/](deploy/) |

Dashboard: **http://localhost:20128** (or your `host:port` from config / `PORT` env).

### Quick start (from source, any OS)

```bash
git clone https://github.com/vyrxroot/nexoroute.git
cd nexoroute
cp nexoroute.example.json nexoroute.json   # edit: add your provider keys / quotas
cargo build --release --locked
./target/release/nexoroute                  # reads ./nexoroute.json
```

Environment overrides (handy on hosting panels): `NEXOROUTE_CONFIG`, `PORT`, `HOST`.
Provider keys via `env:VAR` in config — see [.env.example](.env.example). **Never commit real keys** (`nexoroute.json` is git-ignored).

### Prebuilt binaries

Every `v*` tag publishes binaries for Linux x86_64/ARM64, Windows x86_64 and macOS ARM64/x86_64
(see [Releases](https://github.com/vyrxroot/nexoroute/releases)) — download, drop your
`nexoroute.json` next to it, run. No Rust toolchain needed.

---

## 🧠 Routing — it never gives up

- **Auto mode:** every request is scored by remaining quota (daily requests/tokens, RPM),
  probe latency, error rate and price. Quota exhausted, `429`, or circuit-breaker open →
  the next candidate is tried **mid-request**, automatically.
- **Pinned mode:** all traffic through one provider (still quota-aware across its keys/models).
  Switch in the dashboard or `POST /api/routing` with `{"mode":"pinned","provider":"openai"}`.
- **10-minute retry budget:** if every provider is down, the request keeps cycling through all
  candidates for up to `retry_budget_secs` (default 600s) instead of failing fast.
- **Strategies:** `quota` (default), `latency`, `cost`, `least_busy`, `round_robin`, `random`.
- **Per-request prefs** (OpenRouter-style): `provider.order`, price/latency/throughput sort, price caps, data policy.
- **Conditional routing + canary:** rules on headers/body, percentage rollouts.
- **Virtual models:** `smart`, `fast`, `cheap`, `free`, `coding`, `best` + combos + agents with cascade and separate budgets.

## 🔍 Relentless prober

Model discovery (`GET /models`) + per-model ping (`max_tokens:1`) on a fast interval
(default 10 ms, configurable). Dead after 2 errors, auto-revives on success — your agent
always lands on a live model. Manual trigger: `POST /api/probe`.

## 🛡️ Keys, budgets & guardrails

- **Virtual Keys:** per-key daily/monthly budget, RPM/TPM caps, model allowlist, team/user, metadata.
- **Key pools:** multiple keys per provider with per-key cooldown/backoff; OAuth multi-account rotation with auto-refresh.
- **Guardrails:** PII redaction (email/phone/card), prompt-injection detection, custom patterns — `block` or `redact` mode.
- **Encrypted secrets at rest** (ChaCha20+HMAC) when `secret_key` is set.
- **Audit log** (ring-buffer, searchable via `/api/log`) + budget alert webhook.

## 💾 Memory discipline (< 5 MB RSS, always)

There is **no fixed size cap** on upstream responses — the gateway adapts by itself:

- Bodies ≤ 64 KB stay in RAM; larger bodies **spill to a temp file** and stream from disk.
- OpenAI-shaped responses are forwarded verbatim (fast path) with a streaming usage scan.
- Format translation (OpenAI ↔ Anthropic / Responses / Gemini) streams chunk-by-chunk —
  a single huge content string never sits in RAM.
- Usage is scanned from a sliding 16 KB window; error previews capped at 4 KB.

Measured (fake chunked upstream returning a 20 MB body, 2 workers, release build):

| State | RSS |
|---|---|
| Idle | ~1.74 MB (1784 KB) |
| Peak during 20 MB response stream | ~2.02 MB (2068 KB) |
| After the response | ~1.87 MB (1912 KB) |

Reproduce: point a provider at any mock that returns a large chunked body, send one
non-streaming chat request, and watch `VmRSS` in `/proc/<pid>/status` (also in `/metrics`).

Plus: bounded worker pool (64 KB stacks), hard caps on request body/cache/log/sessions,
`malloc_trim` after each chat, SQLite persistence **off by default** (`storage_path: ""`).

## 🔌 API surface

| Endpoint | Description |
|---|---|
| `POST /v1/chat/completions` | OpenAI chat (SSE streaming) |
| `POST /v1/messages` | Anthropic Messages |
| `POST /v1/responses` | OpenAI Responses |
| `POST /v1beta/models/{m}:generateContent` | Gemini native |
| `POST /v1/embeddings` | Embeddings (with local fallback) |
| `POST /v1/images/generations`, `/v1/audio/*`, `/v1/rerank`, `/v1/moderations` | Media/tool passthrough |
| `POST /mcp` | MCP server (chat, models, agents, stats…) + proxy to external MCP servers |
| `POST /a2a`, `GET /.well-known/agent-card.json` | A2A agent protocol |
| `GET /api/stats`, `/api/log`, `/api/agents`, `/api/vkeys` | Observability |
| `POST /api/routing`, `/api/probe`, `/api/guardrail/check` | Control plane |
| `GET /metrics` | Prometheus |
| `GET /` | Dashboard (Auto/Pinned switch, quotas, probe status) |

Multimodal content (base64/URL images, audio, tool calls) is translated between
OpenAI / Anthropic / Gemini wire formats.

## 🏗️ Architecture

Single Rust binary, std-only HTTP server + rustls for HTTPS upstreams, optional bundled SQLite.
20 modules in `src/`: `config`, `state`, `router`, `providers`, `handlers`, `translate`,
`prober`, `vkeys`, `guardrail`, `semcache`, `rtk`, `mcp`, `metrics`, `storage`, `crypto`,
`tls_client`, `http_server`, `dashboard`, `util`.

```bash
cargo build --release --locked   # ~3.6 MB binary
cargo test --release --locked    # unit tests
```

## 🌐 Deploying on hosting — notes

- **VPS/dedicated:** `deploy/install-linux.sh` (systemd, hardened unit in `deploy/nexoroute.service`).
- **Docker hosting:** `docker compose up -d` — mount your real `nexoroute.json` over the example.
- **Shared hosting without Docker:** upload the Linux binary + `nexoroute.json`, run it via your
  panel's process manager (Supervisor/cron `@reboot`/app runner), bind `127.0.0.1`, and front it
  with the panel's reverse proxy or [deploy/Caddyfile.example](deploy/Caddyfile.example) / [deploy/nginx.conf.example](deploy/nginx.conf.example).
- **Public exposure:** always set `api_keys`/Virtual Keys and TLS. Never expose an open gateway.

## 🔐 Admin & error codes

- `/api/*` endpoints require `admin_key` when it is configured in `nexoroute.json`
  (`Authorization: Bearer <admin_key>`). The dashboard has an admin-key field for this.
  Without `admin_key` set, `/api/*` is open — **always set it before exposing the gateway**.
- Chat endpoints accept Virtual Keys (`Authorization: Bearer <key>`) or legacy `api_keys`.

| Status | Meaning |
|---|---|
| `401` | Missing/invalid Virtual Key, legacy API key, or admin key |
| `413` | Request body larger than `max_body_bytes` |
| `429` | Virtual Key budget/RPM/TPM limit, or all providers rate-limited |
| `502` | Upstream error (after failover across candidates) |
| `504` | Retry budget (`retry_budget_secs`) exhausted with no live provider |

## 📄 License

**NEXOROUTE Source-Available License v1.0** — © 2026 Alireza Mohammadi Sani (@vyrxroot). All rights reserved.

Run it anywhere for your own/personal/internal use. Redistribution, re-uploading, selling,
hosting-for-third-parties and rebranding are prohibited without written permission;
unauthorized copies will be removed via DMCA takedown. Commercial licenses:
contact the owner on GitHub (@vyrxroot). See [LICENSE](LICENSE) and [NOTICE](NOTICE).

---

<div align="center"><b>NEXOROUTE</b> — One Infrastructure. Every Model. Every Agent.</div>


## Memory model & streaming

- Non-streaming upstream bodies: RAM up to 64KB, then spooled to a temp file (`BodySink`). Chunked upstream responses are dechunked incrementally into the sink — the whole body is never held in RAM.
- Streaming chat (`stream:true`): upstream chunks are decoded (chunked transfer-encoding) and forwarded as they arrive; only a bounded 8KB tail is kept for usage estimation. Backpressure is natural: the worker reads upstream only as fast as it writes to the client.
- To measure RSS yourself: run the gateway, send a large non-streaming request against a provider/mock that returns tens of MB, and watch `VmRSS` in `/proc/<pid>/status` (also printed at startup and exposed in `/metrics`).

## Security notes

- Virtual keys are looked up by SHA-256-derived hash — the in-memory map key is a hash, never the plaintext key. Secret encryption (`enc:v1:`) uses ChaCha20 + HMAC-SHA256 with a random 96-bit nonce per secret and constant-time MAC comparison.
- Upstream TLS uses rustls with the webpki root store; certificate verification is always on (no `verify=false` path).
- `nexoroute.json`, `.env`, `*.db`, `*.pem`, `*.key` are git-ignored.

## Experimental features

- MCP (`/mcp`), semantic cache, and RTK token compression are **experimental**: they work on the basic paths but are not yet covered by the same test depth as chat streaming/failover. Treat their APIs as subject to change.

## Failover & circuit breaker

- Per-provider timeout from config (`timeout_secs`). After 5 consecutive errors a provider enters a 60s cooldown; HTTP 429 also trips a 60s cooldown. Quota checks (daily requests/tokens, RPM) run before each attempt; RPM accounting includes in-flight requests to avoid overshoot under concurrency.
- Probing: background prober with per-model backoff (100ms..5s), configurable via `probe_interval_ms` / `probe_timeout_ms`.

## Environment variables

| Variable | Meaning |
|---|---|
| `PORT` | Listen port override |
| `HOST` | Bind address override (default `127.0.0.1`) |
| `NEXOROUTE_CONFIG` | Config file path override |

## Releases

- **v1.0.0** — first public release. Every `v*` tag builds binaries for Linux x86_64/ARM64,
  Windows x86_64 and macOS ARM64/x86_64 and publishes them to GitHub Releases.
  Versioning: `MAJOR.MINOR.PATCH` — bump PATCH for fixes, MINOR for features, MAJOR for breaking changes.

