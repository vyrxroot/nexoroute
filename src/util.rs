//! Small shared helpers: time, hashing, token estimation, JSON accessors.

use serde_json::Value;
use std::time::{SystemTime, UNIX_EPOCH};

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

pub fn now_secs() -> u64 {
    now_ms() / 1000
}

/// FNV-1a 64-bit hash with a seed.
pub fn fnv1a(data: &[u8], seed: u64) -> u64 {
    let mut h = seed ^ 0xcbf2_9ce4_8422_2325;
    for &b in data {
        h ^= b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

/// Two independent hashes (used as cache keys).
pub fn hash_pair(s: &str) -> (u64, u64) {
    let b = s.as_bytes();
    (fnv1a(b, 0), fnv1a(b, 0x9e37_79b9_7f4a_7c15))
}

/// Rough token estimate: ~4 chars per token.
pub fn est_tokens(text: &str) -> usize {
    (text.len() / 4).max(1)
}

pub fn get_str(v: &Value, key: &str) -> Option<String> {
    v.get(key).and_then(|x| x.as_str()).map(|s| s.to_string())
}

pub fn get_f64(v: &Value, key: &str) -> Option<f64> {
    v.get(key).and_then(|x| x.as_f64())
}

pub fn get_u64(v: &Value, key: &str) -> Option<u64> {
    v.get(key).and_then(|x| x.as_u64())
}

pub fn get_bool(v: &Value, key: &str) -> bool {
    v.get(key).and_then(|x| x.as_bool()).unwrap_or(false)
}

/// Current RSS in KB (0 if unavailable).
///
/// Linux reads `/proc/self/status`; macOS asks `libproc` via `proc_pidinfo`;
/// Windows uses `GetProcessMemoryInfo` from `psapi`. Every other target
/// (BSD, musl without procfs, …) simply reports 0 instead of failing.
pub fn rss_kb() -> u64 {
    #[cfg(target_os = "linux")]
    {
        if let Ok(s) = std::fs::read_to_string("/proc/self/status") {
            for line in s.lines() {
                if let Some(rest) = line.strip_prefix("VmRSS:") {
                    let num: String = rest.chars().filter(|c| c.is_ascii_digit()).collect();
                    return num.parse().unwrap_or(0);
                }
            }
        }
        0
    }
    #[cfg(target_os = "macos")]
    {
        // struct proc_taskinfo: 8 u64 fields, rss is the 5th (index 4).
        #[repr(C)]
        struct ProcTaskInfo {
            pti_virtual_size: u64,
            pti_resident_size: u64,
            pti_total_user: u64,
            pti_total_system: u64,
            pti_threads_user: u64,
            pti_threads_system: u64,
            pti_policy: i32,
            pti_faults: i32,
            pti_pageins: i32,
            pti_cow_faults: i32,
            pti_messages_sent: i32,
            pti_messages_received: i32,
            pti_syscalls_mach: i32,
            pti_syscalls_unix: i32,
            pti_csw: i32,
            pti_threadnum: i32,
            pti_numrunning: i32,
            pti_priority: i32,
        }
        extern "C" {
            fn proc_pidinfo(pid: i32, flavor: i32, arg: u64, buffer: *mut u8, size: i32) -> i32;
        }
        const PROC_PIDTASKINFO: i32 = 4;
        let mut info = ProcTaskInfo {
            pti_virtual_size: 0,
            pti_resident_size: 0,
            pti_total_user: 0,
            pti_total_system: 0,
            pti_threads_user: 0,
            pti_threads_system: 0,
            pti_policy: 0,
            pti_faults: 0,
            pti_pageins: 0,
            pti_cow_faults: 0,
            pti_messages_sent: 0,
            pti_messages_received: 0,
            pti_syscalls_mach: 0,
            pti_syscalls_unix: 0,
            pti_csw: 0,
            pti_threadnum: 0,
            pti_numrunning: 0,
            pti_priority: 0,
        };
        let size = std::mem::size_of::<ProcTaskInfo>() as i32;
        let got = unsafe {
            proc_pidinfo(
                std::process::id() as i32,
                PROC_PIDTASKINFO,
                0,
                &mut info as *mut ProcTaskInfo as *mut u8,
                size,
            )
        };
        if got == size {
            info.pti_resident_size / 1024
        } else {
            0
        }
    }
    #[cfg(windows)]
    {
        #[repr(C)]
        struct ProcessMemoryCounters {
            cb: u32,
            page_fault_count: u32,
            peak_working_set_size: usize,
            working_set_size: usize,
            quota_peak_paged_pool_usage: usize,
            quota_paged_pool_usage: usize,
            quota_peak_non_paged_pool_usage: usize,
            quota_non_paged_pool_usage: usize,
            pagefile_usage: usize,
            peak_pagefile_usage: usize,
        }
        #[link(name = "kernel32")]
        extern "system" {
            fn GetCurrentProcess() -> *mut std::ffi::c_void;
        }
        #[link(name = "psapi")]
        extern "system" {
            fn GetProcessMemoryInfo(
                process: *mut std::ffi::c_void,
                counters: *mut ProcessMemoryCounters,
                cb: u32,
            ) -> i32;
        }
        let mut c = ProcessMemoryCounters {
            cb: std::mem::size_of::<ProcessMemoryCounters>() as u32,
            page_fault_count: 0,
            peak_working_set_size: 0,
            working_set_size: 0,
            quota_peak_paged_pool_usage: 0,
            quota_paged_pool_usage: 0,
            quota_peak_non_paged_pool_usage: 0,
            quota_non_paged_pool_usage: 0,
            pagefile_usage: 0,
            peak_pagefile_usage: 0,
        };
        let ok = unsafe { GetProcessMemoryInfo(GetCurrentProcess(), &mut c, c.cb) };
        if ok != 0 {
            (c.working_set_size / 1024) as u64
        } else {
            0
        }
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
    {
        0
    }
}

/// Format micro-USD as a dollar string.
pub fn fmt_usd(micro: u64) -> String {
    format!("${:.6}", micro as f64 / 1_000_000.0)
}

/// Return freed heap pages to the OS (glibc malloc_trim). Keeps RSS
/// pinned near the live working set instead of the historical peak.
/// No-op on non-glibc targets.
pub fn trim_heap() {
    #[cfg(target_env = "gnu")]
    unsafe {
        extern "C" { fn malloc_trim(pad: usize) -> i32; }
        let _ = malloc_trim(0);
    }
}
