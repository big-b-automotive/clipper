//! Thin wrappers over the few raw Windows calls we need. All `unsafe` in the crate that is
//! not inside the `wasapi` or `sherpa-onnx` crates lives here.

use clipper_core::clock::now_us;
use std::sync::OnceLock;
use windows::Win32::Foundation::{CloseHandle, FILETIME, HANDLE};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
use windows::Win32::System::Threading::{
    GetCurrentProcess, GetCurrentThread, GetProcessTimes, SetThreadPriority,
    THREAD_PRIORITY_BELOW_NORMAL,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProcEntry {
    pub pid: u32,
    pub ppid: u32,
    /// Lowercase executable file name.
    pub exe: String,
}

/// All running processes. Empty if the snapshot fails.
pub fn process_table() -> Vec<ProcEntry> {
    let mut out = Vec::new();
    // SAFETY: plain ToolHelp enumeration; the snapshot handle is closed below and the entry
    // struct is initialised with its size as the API requires.
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return out;
        };
        let mut e = PROCESSENTRY32W {
            dwSize: size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut ok = Process32FirstW(snap, &mut e).is_ok();
        while ok {
            let len = e
                .szExeFile
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(e.szExeFile.len());
            out.push(ProcEntry {
                pid: e.th32ProcessID,
                ppid: e.th32ParentProcessID,
                exe: String::from_utf16_lossy(&e.szExeFile[..len]).to_lowercase(),
            });
            ok = Process32NextW(snap, &mut e).is_ok();
        }
        let _ = CloseHandle(snap);
    }
    out
}

struct QpcMap {
    /// Added to a QPC time in microseconds to get `clock::now_us()` time. `Instant` is QPC
    /// based on Windows, so the offset is constant; it is sampled once, tightly bracketed.
    offset_us: i64,
}

fn qpc_ticks() -> (i64, i64) {
    let (mut f, mut c) = (0i64, 0i64);
    // SAFETY: both calls only write to the provided integers.
    unsafe {
        let _ = QueryPerformanceFrequency(&mut f);
        let _ = QueryPerformanceCounter(&mut c);
    }
    (c, f.max(1))
}

fn qpc_map() -> &'static QpcMap {
    static MAP: OnceLock<QpcMap> = OnceLock::new();
    MAP.get_or_init(|| {
        // Take the tightest of a few samples to minimise the bracketing error.
        let mut best: Option<(i64, i64)> = None;
        for _ in 0..8 {
            let t0 = now_us();
            let (c, f) = qpc_ticks();
            let t1 = now_us();
            let width = t1 - t0;
            let qpc_us = (c as i128 * 1_000_000 / f as i128) as i64;
            let offset = (t0 + t1) / 2 - qpc_us;
            if best.is_none_or(|(w, _)| width < w) {
                best = Some((width, offset));
            }
        }
        QpcMap {
            offset_us: best.map_or(0, |b| b.1),
        }
    })
}

/// Converts a WASAPI QPC position (100 ns units) to `clock::now_us()` time.
pub fn qpc_100ns_to_clock_us(qpc_100ns: u64) -> i64 {
    (qpc_100ns / 10) as i64 + qpc_map().offset_us
}

pub fn lower_current_thread_priority() {
    // SAFETY: affects only the calling thread.
    unsafe {
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
    }
}

fn filetime_secs(ft: FILETIME) -> f64 {
    ((u64::from(ft.dwHighDateTime) << 32) | u64::from(ft.dwLowDateTime)) as f64 * 1e-7
}

/// CPU seconds (user + kernel) consumed by this process so far.
pub fn process_cpu_seconds() -> f64 {
    let z = FILETIME::default();
    let (mut c, mut e, mut k, mut u) = (z, z, z, z);
    // SAFETY: the pseudo handle of the current process is always valid; outputs are locals.
    unsafe {
        let h: HANDLE = GetCurrentProcess();
        if GetProcessTimes(h, &mut c, &mut e, &mut k, &mut u).is_err() {
            return 0.0;
        }
    }
    filetime_secs(k) + filetime_secs(u)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn process_table_contains_us() {
        let me = std::process::id();
        let t = process_table();
        let mine = t.iter().find(|p| p.pid == me).expect("own pid listed");
        assert!(mine.exe.ends_with(".exe"));
        assert!(mine.ppid != 0);
    }

    #[test]
    fn qpc_mapping_is_close_to_now() {
        let (c, f) = qpc_ticks();
        let ts = (c as i128 * 10_000_000 / f as i128) as u64;
        let mapped = qpc_100ns_to_clock_us(ts);
        let now = now_us();
        assert!((now - mapped).abs() < 5_000, "{} vs {}", now, mapped);
    }

    #[test]
    fn cpu_time_is_positive() {
        let mut x = 0u64;
        for i in 0..5_000_000u64 {
            x = x.wrapping_add(i * i);
        }
        assert!(x != 1);
        // The clock ticks every ~16 ms, so a fresh process still reads 0: burn some time first.
        let start = std::time::Instant::now();
        while process_cpu_seconds() <= 0.0 && start.elapsed().as_secs() < 10 {}
        assert!(process_cpu_seconds() > 0.0);
    }
}
