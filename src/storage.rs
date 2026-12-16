// Copyright (c) 2026 Alireza Mohammadi Sani (@vyrxroot). All rights reserved.
// NEXOROUTE Source-Available License v1.0 — see LICENSE. No redistribution.
//! Optional persistent storage backed by SQLite (bundled). When
//! `storage_path` is empty the gateway is purely in-memory. When set,
//! request log entries, per-provider daily counters and virtual-key
//! usage are persisted so stats survive restarts.

use rusqlite::{params, Connection};
use std::sync::Mutex;

pub struct Storage {
    conn: Mutex<Connection>,
}

pub struct LogRow {
    pub ts_ms: i64,
    pub method: String,
    pub path: String,
    pub provider: String,
    pub model: String,
    pub status: i64,
    pub latency_ms: i64,
    pub tokens_in: i64,
    pub tokens_out: i64,
    pub cost_micro: i64,
    pub agent: String,
    pub cached: i64,
    pub attempts: i64,
    pub vkey: String,
}

impl Storage {
    pub fn open(path: &str) -> Result<Storage, String> {
        let conn = Connection::open(path).map_err(|e| format!("sqlite open: {}", e))?;
        conn.execute_batch(
            "PRAGMA journal_mode=WAL;
             PRAGMA synchronous=NORMAL;
             PRAGMA cache_size=-64;
             PRAGMA mmap_size=0;
             PRAGMA temp_store=MEMORY;
             CREATE TABLE IF NOT EXISTS request_log (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                ts_ms INTEGER, method TEXT, path TEXT, provider TEXT,
                model TEXT, status INTEGER, latency_ms INTEGER,
                tokens_in INTEGER, tokens_out INTEGER, cost_micro INTEGER,
                agent TEXT, cached INTEGER, attempts INTEGER, vkey TEXT
             );
             CREATE INDEX IF NOT EXISTS idx_log_ts ON request_log(ts_ms);
             CREATE TABLE IF NOT EXISTS provider_daily (
                provider TEXT, day INTEGER, reqs INTEGER, toks INTEGER,
                errs INTEGER, cost_micro INTEGER,
                PRIMARY KEY(provider, day)
             );
             CREATE TABLE IF NOT EXISTS vkey_daily (
                vkey TEXT, day INTEGER, reqs INTEGER, toks INTEGER,
                cost_micro INTEGER, errs INTEGER,
                PRIMARY KEY(vkey, day)
             );",
        )
        .map_err(|e| format!("sqlite init: {}", e))?;
        Ok(Storage { conn: Mutex::new(conn) })
    }

    pub fn insert_log(&self, r: &LogRow) {
        if let Ok(conn) = self.conn.lock() {
            let _ = conn.execute(
                "INSERT INTO request_log (ts_ms,method,path,provider,model,status,latency_ms,tokens_in,tokens_out,cost_micro,agent,cached,attempts,vkey) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14)",
                params![r.ts_ms, r.method, r.path, r.provider, r.model, r.status, r.latency_ms, r.tokens_in, r.tokens_out, r.cost_micro, r.agent, r.cached, r.attempts, r.vkey],
            );
            let day = r.ts_ms / 86_400_000;
            let _ = conn.execute(
                "INSERT INTO provider_daily (provider,day,reqs,toks,errs,cost_micro) VALUES (?1,?2,1,?3,?4,?5)
                 ON CONFLICT(provider,day) DO UPDATE SET reqs=reqs+1, toks=toks+excluded.toks, errs=errs+excluded.errs, cost_micro=cost_micro+excluded.cost_micro",
                params![r.provider, day, r.tokens_in + r.tokens_out, if r.status >= 400 { 1 } else { 0 }, r.cost_micro],
            );
            if !r.vkey.is_empty() {
                let _ = conn.execute(
                    "INSERT INTO vkey_daily (vkey,day,reqs,toks,cost_micro,errs) VALUES (?1,?2,1,?3,?4,?5)
                     ON CONFLICT(vkey,day) DO UPDATE SET reqs=reqs+1, toks=toks+excluded.toks, cost_micro=cost_micro+excluded.cost_micro, errs=errs+excluded.errs",
                    params![r.vkey, day, r.tokens_in + r.tokens_out, r.cost_micro, if r.status >= 400 { 1 } else { 0 }],
                );
            }
        }
    }

    /// Recent log rows (newest first), optionally filtered by substring.
    pub fn recent(&self, limit: usize, filter: &str) -> Vec<serde_json::Value> {
        let mut out = Vec::new();
        if let Ok(conn) = self.conn.lock() {
            let mut stmt = match conn.prepare(
                "SELECT ts_ms,method,path,provider,model,status,latency_ms,tokens_in,tokens_out,cost_micro,agent,cached,attempts,vkey FROM request_log ORDER BY id DESC LIMIT ?1",
            ) {
                Ok(s) => s,
                Err(_) => return out,
            };
            let rows = stmt.query_map(params![limit as i64], |row| {
                Ok(serde_json::json!({
                    "ts_ms": row.get::<_, i64>(0)?,
                    "method": row.get::<_, String>(1)?,
                    "path": row.get::<_, String>(2)?,
                    "provider": row.get::<_, String>(3)?,
                    "model": row.get::<_, String>(4)?,
                    "status": row.get::<_, i64>(5)?,
                    "latency_ms": row.get::<_, i64>(6)?,
                    "tokens_in": row.get::<_, i64>(7)?,
                    "tokens_out": row.get::<_, i64>(8)?,
                    "cost_micro": row.get::<_, i64>(9)?,
                    "agent": row.get::<_, String>(10)?,
                    "cached": row.get::<_, i64>(11)? != 0,
                    "attempts": row.get::<_, i64>(12)?,
                    "vkey": row.get::<_, String>(13)?,
                }))
            });
            if let Ok(rows) = rows {
                for r in rows.flatten() {
                    if filter.is_empty()
                        || r["provider"].as_str().unwrap_or("").contains(filter)
                        || r["model"].as_str().unwrap_or("").contains(filter)
                        || r["path"].as_str().unwrap_or("").contains(filter)
                        || r["agent"].as_str().unwrap_or("").contains(filter)
                    {
                        out.push(r);
                    }
                }
            }
        }
        out
    }

    pub fn provider_totals(&self) -> Vec<serde_json::Value> {
        let mut out = Vec::new();
        if let Ok(conn) = self.conn.lock() {
            if let Ok(mut stmt) = conn.prepare(
                "SELECT provider, SUM(reqs), SUM(toks), SUM(errs), SUM(cost_micro) FROM provider_daily GROUP BY provider",
            ) {
                if let Ok(rows) = stmt.query_map([], |row| {
                    Ok(serde_json::json!({
                        "provider": row.get::<_, String>(0)?,
                        "reqs": row.get::<_, i64>(1)?,
                        "toks": row.get::<_, i64>(2)?,
                        "errs": row.get::<_, i64>(3)?,
                        "cost_micro": row.get::<_, i64>(4)?,
                    }))
                }) {
                    for r in rows.flatten() {
                        out.push(r);
                    }
                }
            }
        }
        out
    }
}
