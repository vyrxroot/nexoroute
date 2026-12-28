# NEXOROUTE

**One Infrastructure. Every Model. Every Agent.**

A universal AI gateway written in Rust. It sits in front of several model
providers and routes each request to whichever one is healthy, in budget and
fastest at that moment — with automatic failover, virtual keys, guardrails,
a semantic cache, MCP/A2A endpoints and Prometheus metrics. Everything ships
as a single binary with no runtime dependencies.

> **Status: beta (0.1.0).** The gateway builds and runs on Linux, macOS and
> Windows, and the test suite passes. It has not yet been battle-tested under
> heavy production load, so treat it as a solid starting point rather than a
> finished product.

## Quick start

```bash
# Linux / macOS
tar -xzf nexoroute-0.1.0-linux-x86_64.tar.gz
cd nexoroute-0.1.0-linux-x86_64
./nexoroute --config nexoroute.json
```

```powershell
# Windows
Expand-Archive nexoroute-0.1.0-windows-x86_64.zip -DestinationPath .
cd nexoroute-0.1.0-windows-x86_64
.\nexoroute.exe --config nexoroute.json
```

The dashboard is served at `http://127.0.0.1:20128/`.

The bundled `nexoroute.json` starts with two `demo` providers so you can try
the gateway immediately without any API keys. Point `base_url` and `api_key`
at real providers to use it for actual traffic; keys can be given inline or as
`env:VARIABLE_NAME` so they stay out of the file.

## Features

- **Quota-aware routing** — scores candidates on remaining daily requests and
  tokens, RPM, probe latency, error rate and price. Strategies: `quota`,
  `latency`, `cost`, `least_busy`, `round_robin`, `random`.
- **Failover** — a provider that returns 429, exhausts its quota or trips its
  circuit breaker is skipped automatically, including mid-request.
- **Pinned mode** — send all traffic through one provider, switchable from the
  dashboard or `POST /api/routing`.
- **Probing** — periodic model discovery and per-model pings; a model is
  marked dead after repeated errors and revived on the next success.
- **Virtual keys** — per-key daily/monthly budgets, RPM/TPM limits and model
  allowlists.
- **Guardrails** — PII redaction, prompt-injection blocking, custom block and
  allow patterns.
- **Semantic cache** — similarity-based response reuse with a configurable
  threshold.
- **Agents and combos** — named cascades with their own budgets, plus virtual
  models (`smart`, `fast`, `cheap`, `free`, `coding`, `best`).
- **Protocols** — OpenAI Chat Completions, Anthropic Messages, OpenAI
  Responses, Gemini `generateContent`, embeddings, MCP (JSON-RPC) and A2A.
- **Observability** — `/api/stats`, `/api/log`, `/metrics` (Prometheus) and a
  built-in dashboard.

## Memory behaviour

Upstream response bodies have no fixed size cap. Bodies up to 64 KB stay in
RAM; anything larger spills to a temporary file and is streamed from disk, so
memory stays flat whether a model returns 800 KB or 40 MB. Format translation
between OpenAI, Anthropic, Responses and Gemini also streams. Usage figures are
read from a sliding 16 KB window rather than by loading the body.

The figures in the table below were measured on a Linux x86_64 build against a
local fake upstream that emits slow chunked responses, with four concurrent
workers:

| State | RSS |
|---|---|
| Idle | ~1.7–2.0 MB |
| After one 8 MB response | ~2.1 MB |
| Peak: 4 concurrent × 8 MB | ~2.4 MB |
| Peak: 4 concurrent × 40 MB | ~2.4 MB |

Most of the idle figure is shared, file-backed pages of the binary itself; the
private heap and stack footprint is a few hundred KB. `malloc_trim` returns
freed pages to the OS after each chat request on glibc targets. SQLite
persistence is off by default (`storage_path: ""`); enable it only if you need
statistics to survive restarts.

## API surface

| Method | Path | Purpose |
|---|---|---|
| `POST` | `/v1/chat/completions` | OpenAI-compatible chat, SSE streaming supported |
| `POST` | `/v1/messages` | Anthropic Messages |
| `POST` | `/v1/responses` | OpenAI Responses |
| `POST` | `/v1beta/models/{model}:generateContent` | Gemini native |
| `POST` | `/v1/embeddings` | Embeddings |
| `POST` | `/mcp` | MCP over JSON-RPC |
| `GET` | `/api/stats` | Live statistics |
| `GET` | `/api/log` | Recent request log |
| `POST` | `/api/routing` | Switch auto/pinned mode |
| `POST` | `/api/probe` | Trigger a probe round |
| `GET` | `/metrics` | Prometheus metrics |
| `GET` | `/health` | Liveness and version |

## Building from source

Requires a stable Rust toolchain (1.75 or newer).

```bash
cargo build --release --locked
cargo test --release --locked
```

The binary lands in `target/release/nexoroute` (or `nexoroute.exe` on
Windows). TLS uses `rustls` with the `ring` backend, which needs no system
OpenSSL, CMake or NASM — that is what makes the same source build cleanly on
all three platforms.

### Docker

```bash
docker build -t nexoroute .
docker run -p 20128:20128 nexoroute
```

## Releases

Pushing a tag such as `v0.1.0` triggers the release workflow, which builds and
publishes:

| Platform | File |
|---|---|
| Linux x86_64 | `nexoroute-0.1.0-linux-x86_64.tar.gz` |
| Linux aarch64 | `nexoroute-0.1.0-linux-aarch64.tar.gz` |
| Windows x86_64 | `nexoroute-0.1.0-windows-x86_64.zip` |
| macOS x86_64 (Intel) | `nexoroute-0.1.0-macos-x86_64.tar.gz` |
| macOS aarch64 (Apple Silicon) | `nexoroute-0.1.0-macos-aarch64.tar.gz` |

Each archive contains the binary, `nexoroute.json`, `README.md` and `LICENSE`.

## License

MIT — see [LICENSE](LICENSE).
