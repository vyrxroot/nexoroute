// Copyright (c) 2026 Alireza Mohammadi Sani (@vyrxroot). All rights reserved.
// NEXOROUTE Source-Available License v1.0 — see LICENSE. No redistribution.
//! Embedded dashboard. Plain, solid colors — no glassmorphism. The routing
//! mode switch (Auto / Pinned provider) is the first control on the page.

pub const DASHBOARD_HTML: &str = r##"<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>NEXOROUTE</title>
<style>
  body { font-family: system-ui, sans-serif; background:#0f1115; color:#e6e6e6; margin:0; padding:16px; }
  h1 { font-size:20px; margin:0 0 4px; }
  .sub { color:#8a93a5; font-size:13px; margin-bottom:16px; }
  .card { background:#171b22; border:1px solid #262c38; border-radius:8px; padding:14px; margin-bottom:14px; }
  .row { display:flex; gap:8px; align-items:center; flex-wrap:wrap; }
  button { background:#232936; color:#e6e6e6; border:1px solid #39435a; border-radius:6px; padding:8px 14px; cursor:pointer; font-size:14px; }
  button.active { background:#2563eb; border-color:#2563eb; color:#fff; }
  select { background:#232936; color:#e6e6e6; border:1px solid #39435a; border-radius:6px; padding:8px; font-size:14px; }
  table { border-collapse:collapse; width:100%; font-size:13px; }
  th, td { text-align:left; padding:6px 8px; border-bottom:1px solid #262c38; }
  th { color:#8a93a5; font-weight:600; }
  .bar { height:8px; background:#262c38; border-radius:4px; overflow:hidden; min-width:90px; }
  .bar > div { height:100%; background:#22c55e; }
  .bar > div.warn { background:#eab308; }
  .bar > div.full { background:#ef4444; }
  .ok { color:#22c55e; } .bad { color:#ef4444; } .dim { color:#8a93a5; }
  .stats { display:flex; gap:18px; flex-wrap:wrap; font-size:14px; }
  .stats b { font-size:18px; display:block; }
</style>
</head>
<body>
<h1>NEXOROUTE</h1>
<div class="sub">One Infrastructure. Every Model. Every Agent.</div>
<div class="card"><div class="row"><span class="dim">Admin key (if configured):</span><input id="admin-key" type="password" placeholder="admin_key" style="background:#232936;color:#e6e6e6;border:1px solid #39435a;border-radius:6px;padding:8px;font-size:14px" onchange="saveKey(this.value)"><span id="auth-note" class="dim"></span></div></div>

<div class="card">
  <div class="row">
    <button id="btn-auto" onclick="setMode('auto')">Auto</button>
    <button id="btn-pinned" onclick="setMode('pinned')">Pinned provider</button>
    <select id="pin-select" onchange="setPinned(this.value)"></select>
    <button onclick="probeNow()">Probe now</button>
    <span id="mode-note" class="dim"></span>
    <span class="dim">Strategy:</span>
    <select id="strategy-select" onchange="setStrategy(this.value)">
      <option value="quota">quota</option>
      <option value="latency">latency</option>
      <option value="cost">cost</option>
      <option value="least_busy">least_busy</option>
      <option value="round_robin">round_robin</option>
      <option value="random">random</option>
    </select>
  </div>
</div>

<div class="card"><div class="stats" id="stats"></div></div>

<div class="card">
  <h3 style="margin:0 0 8px">Providers &amp; quotas</h3>
  <table><thead><tr><th>Provider</th><th>Kind</th><th>Requests today</th><th>Tokens today</th><th>Keys</th><th>In-flight</th><th>Circuit</th><th>Latency</th></tr></thead>
  <tbody id="providers"></tbody></table>
</div>

<div class="card">
  <h3 style="margin:0 0 8px">Analytics</h3>
  <div id="analytics" class="dim">loading…</div>
</div>

<div class="card">
  <h3 style="margin:0 0 8px">Models (live probe)</h3>
  <table><thead><tr><th>Model</th><th>Provider</th><th>Status</th><th>Probe latency</th><th>OK / probes</th></tr></thead>
  <tbody id="models"></tbody></table>
</div>

<div class="card">
  <h3 style="margin:0 0 8px">Virtual keys</h3>
  <table><thead><tr><th>Name</th><th>Team / User</th><th>Cost today</th><th>Requests</th><th>Budget</th><th>Status</th></tr></thead>
  <tbody id="vkeys"></tbody></table>
</div>

<div class="card">
  <h3 style="margin:0 0 8px">Guardrails &amp; caches</h3>
  <div id="guardrail" class="dim">loading…</div>
</div>

<div class="card">
  <h3 style="margin:0 0 8px">Recent requests</h3>
  <table><thead><tr><th>Time</th><th>Provider</th><th>Model</th><th>Status</th><th>Latency</th><th>Tokens</th><th>Cost</th></tr></thead>
  <tbody id="log"></tbody></table>
</div>

<script>
let state = null;
function adminHeaders() { const k = localStorage.getItem('nx_admin') || ''; return k ? {'Authorization': 'Bearer ' + k} : {}; }
function saveKey(v) { if (v) localStorage.setItem('nx_admin', v); else localStorage.removeItem('nx_admin'); load(); }
async function load() {
  const r = await fetch('/api/stats', {headers: adminHeaders()});
  if (r.status === 401) { document.getElementById('auth-note').textContent = 'admin key required — enter it above'; document.getElementById('auth-note').className = 'bad'; return; }
  document.getElementById('auth-note').textContent = '';
  state = await r.json();
  render();
}
function render() {
  const s = state;
  document.getElementById('btn-auto').classList.toggle('active', s.routing_mode === 'auto');
  document.getElementById('btn-pinned').classList.toggle('active', s.routing_mode === 'pinned');
  document.getElementById('mode-note').textContent = s.routing_mode === 'pinned' ? ('pinned: ' + (s.pinned_provider || '')) : 'auto-switch by quota/latency/health';
  const sel = document.getElementById('pin-select');
  const cur = sel.value;
  sel.innerHTML = s.providers.map(p => '<option value="' + p.id + '"' + (p.id === s.pinned_provider ? ' selected' : '') + '>' + p.id + '</option>').join('');
  if (cur && !sel.value) sel.value = cur;
  document.getElementById('stats').innerHTML =
    '<div><b>' + s.total_requests + '</b>requests</div>' +
    '<div><b>' + s.total_errors + '</b>errors</div>' +
    '<div><b>$' + (s.total_cost_micro/1000000).toFixed(6) + '</b>cost</div>' +
    '<div><b>' + s.cache_hits + '</b>cache hits</div>' +
    '<div><b>' + (s.rss_kb/1024).toFixed(1) + ' MB</b>RAM</div>' +
    '<div><b>' + s.uptime_secs + 's</b>uptime</div>';
  document.getElementById('providers').innerHTML = s.providers.map(p => {
    const rq = p.quota_daily_requests ? Math.round(100*p.req_today/p.quota_daily_requests) : 0;
    const cls = rq >= 100 ? 'full' : (rq >= 80 ? 'warn' : '');
    return '<tr><td>' + p.id + '</td><td>' + p.kind + '</td>' +
      '<td>' + p.req_today + (p.quota_daily_requests ? ' / ' + p.quota_daily_requests : '') + ' <div class="bar"><div class="' + cls + '" style="width:' + Math.min(rq,100) + '%"></div></div></td>' +
      '<td>' + p.tok_today + (p.quota_daily_tokens ? ' / ' + p.quota_daily_tokens : '') + '</td>' +
      '<td>' + (p.keys_total ? (p.keys_available + '/' + p.keys_total) : '-') + '</td>' +
      '<td>' + p.inflight + '</td>' +
      '<td>' + (p.in_cooldown ? '<span class="bad">OPEN</span>' : '<span class="ok">closed</span>') + '</td>' +
      '<td>' + (p.ewma_latency_ms || '-') + ' ms</td></tr>';
  }).join('');
  document.getElementById('models').innerHTML = s.models.map(m =>
    '<tr><td>' + m.model + '</td><td>' + m.provider + '</td>' +
    '<td>' + (m.alive ? '<span class="ok">● alive</span>' : (m.probes > 0 ? '<span class="bad">✕ dead</span>' : '<span class="dim">… probing</span>')) + '</td>' +
    '<td>' + (m.latency_ms >= 18446744073709551615 ? '-' : m.latency_ms + ' ms') + '</td>' +
    '<td>' + m.ok_probes + ' / ' + m.probes + '</td></tr>'
  ).join('');
  const a = s.analytics || {};
  document.getElementById('strategy-select').value = a.strategy || 'quota';
  document.getElementById('analytics').innerHTML =
    'strategy <b>' + (a.strategy || '-') + '</b> · avg latency <b>' + (a.avg_latency_ms || 0) + ' ms</b> · max <b>' + (a.max_latency_ms || 0) + ' ms</b> · tokens in/out <b>' + (a.tokens_in || 0) + '/' + (a.tokens_out || 0) + '</b> · RTK <b>' + (a.rtk_enabled ? 'on' : 'off') + '</b><br>' +
    (a.by_provider || []).map(x => x.provider + ': ' + x.requests + ' req, ' + x.errors + ' err, $' + (x.cost_micro/1000000).toFixed(6)).join(' · ');
  document.getElementById('vkeys').innerHTML = (s.virtual_keys || []).map(k => {
    const frac = k.budget_fraction;
    const pct = frac == null ? 0 : Math.min(100, Math.round(100*frac));
    const cls = pct >= 100 ? 'full' : (pct >= 80 ? 'warn' : '');
    return '<tr><td>' + k.name + '</td><td>' + (k.team||'') + ' / ' + (k.user||'') + '</td>' +
      '<td>$' + (k.cost_today_micro/1000000).toFixed(6) + '</td><td>' + k.req_today + '</td>' +
      '<td>' + (k.daily_budget_usd ? ('$' + k.daily_budget_usd + ' <div class="bar"><div class="' + cls + '" style="width:' + pct + '%"></div></div>') : '<span class="dim">unlimited</span>') + '</td>' +
      '<td>' + (k.blocked ? '<span class="bad">blocked</span>' : '<span class="ok">active</span>') + '</td></tr>';
  }).join('') || '<tr><td colspan="6" class="dim">no virtual keys configured</td></tr>';
  document.getElementById('guardrail').innerHTML =
    'guardrail hits <b>' + (s.guardrail_hits||0) + '</b> · blocks <b>' + (s.guardrail_blocks||0) + '</b> · semantic cache hits <b>' + (s.sem_hits||0) + '</b> (' + (s.sem_entries||0) + ' entries) · storage <b>' + (s.storage_enabled ? 'SQLite on' : 'memory only') + '</b>';
  document.getElementById('log').innerHTML = s.recent.map(l =>
    '<tr><td>' + new Date(l.ts_ms).toLocaleTimeString() + '</td><td>' + l.provider + '</td><td>' + l.model + '</td>' +
    '<td>' + l.status + (l.cached ? ' (cache)' : '') + '</td><td>' + l.latency_ms + ' ms</td>' +
    '<td>' + l.tokens_in + '→' + l.tokens_out + '</td><td>$' + (l.cost_micro/1000000).toFixed(6) + '</td></tr>'
  ).join('');
}
async function setMode(mode) {
  await fetch('/api/routing', {method:'POST', headers:Object.assign({'Content-Type':'application/json'}, adminHeaders()), body: JSON.stringify({mode})});
  load();
}
async function setPinned(pid) {
  await fetch('/api/routing', {method:'POST', headers:Object.assign({'Content-Type':'application/json'}, adminHeaders()), body: JSON.stringify({mode:'pinned', provider: pid})});
  load();
}
async function setStrategy(v) {
  await fetch('/api/routing', {method:'POST', headers:Object.assign({'Content-Type':'application/json'}, adminHeaders()), body: JSON.stringify({strategy: v})});
  load();
}
async function probeNow() {
  await fetch('/api/probe', {method:'POST', headers: adminHeaders()});
  load();
}
load();
setInterval(load, 3000);
</script>
<div class="sub" style="text-align:center;margin-top:8px">NEXOROUTE 1.0.0 &middot; Copyright (c) 2026 Alireza Mohammadi Sani (@vyrxroot). All rights reserved.<br>Source-available under the NEXOROUTE License v1.0 — no redistribution. See LICENSE.</div>
</body>
</html>"##;
