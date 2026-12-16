# Security Policy

## Reporting a vulnerability
Please report security issues **privately** — do not open a public issue.

- GitHub: use **Security → Report a vulnerability** (private advisory) on
  this repository, or
- Open a minimal public issue saying only "security report sent privately"
  with no details, and the maintainer will contact you.

Please include: affected version, endpoint/component, reproduction steps,
and impact. We aim to acknowledge within 72 hours.

## Supported versions
Only the latest release on the default branch is supported with security
fixes. Older tags are provided as-is.

## Hardening checklist for operators
- Bind to `127.0.0.1` and put the gateway behind a reverse proxy
  (Caddy / nginx / Traefik) with TLS when exposing it beyond localhost.
- Set `api_keys` (or Virtual Keys) — never run a public instance open.
- Keep provider keys in environment variables (`env:VAR`), never commit
  `nexoroute.json` with real keys (it is git-ignored).
- Enable guardrails (`guardrails.enabled: true`) for untrusted traffic.
- Rotate Virtual Keys and provider keys regularly; review `/api/log`.
