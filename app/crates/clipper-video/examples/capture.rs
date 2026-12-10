//! Usage: capture <title-substring | 0xHWND> <seconds> <out.h264> [watch-seconds]
//!
//! Records a window, writes the Annex B stream, and prints process CPU time. With
//! `watch-seconds`, keeps the recorder alive afterwards and reports when `failed()` fires,
//! then times the drop.

use clipper_core::clock::now_us;
use clipper_video::{VideoConfig, VideoRecorder};
use std::time::{Duration, Instant};
use windows::{
    Win32::{
        Foundation::{FILETIME, HWND, LPARAM},
        System::Threading::{GetCurrentProcess, GetProcessTimes},
        UI::WindowsAndMessaging::{EnumWindows, GetWindowTextW, IsWindowVisible},
    },
    core::BOOL,
};

fn find_window(needle: &str) -> Option<isize> {
    struct Ctx(String, Option<isize>);
    unsafe extern "system" fn cb(h: HWND, l: LPARAM) -> BOOL {
        // SAFETY: l points at the Ctx owned by find_window for the duration of EnumWindows.
        let ctx = unsafe { &mut *(l.0 as *mut Ctx) };
        let mut buf = [0u16; 256];
        // SAFETY: buf is valid for 256 u16.
        let n = unsafe { GetWindowTextW(h, &mut buf) } as usize;
        let title = String::from_utf16_lossy(&buf[..n]);
        if unsafe { IsWindowVisible(h) }.as_bool() && title.contains(&ctx.0) {
            ctx.1 = Some(h.0 as isize);
            return BOOL(0);
        }
        BOOL(1)
    }
    let mut ctx = Ctx(needle.to_string(), None);
    // SAFETY: callback only dereferences the pointer passed here.
    unsafe {
        let _ = EnumWindows(Some(cb), LPARAM(&mut ctx as *mut Ctx as isize));
    }
    ctx.1
}

fn ft(f: FILETIME) -> f64 {
    (((f.dwHighDateTime as u64) << 32) | f.dwLowDateTime as u64) as f64 / 1e7
}

fn cpu_seconds() -> f64 {
    let (mut c, mut e, mut k, mut u) = Default::default();
    // SAFETY: out-pointers are valid.
    unsafe {
        let _ = GetProcessTimes(GetCurrentProcess(), &mut c, &mut e, &mut k, &mut u);
    }
    ft(k) + ft(u)
}

fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    anyhow::ensure!(
        args.len() >= 4,
        "usage: capture <title|0xHWND> <seconds> <out.h264> [watch-seconds]"
    );
    let hwnd = if let Some(h) = args[1].strip_prefix("0x") {
        isize::from_str_radix(h, 16)?
    } else {
        find_window(&args[1])
            .ok_or_else(|| anyhow::anyhow!("no visible window titled like {:?}", args[1]))?
    };
    let secs: f64 = args[2].parse()?;
    let watch: f64 = args.get(4).map(|s| s.parse()).transpose()?.unwrap_or(0.0);
    let spill = std::env::temp_dir().join("clipper-capture-example");
    std::fs::create_dir_all(&spill)?;

    let cpu0 = cpu_seconds();
    let wall0 = Instant::now();
    let t_start = Instant::now();
    let rec = VideoRecorder::start(VideoConfig {
        target: clipper_video::Target::Window(hwnd),
        bitrate: 15_000_000,
        spill_dir: spill,
    })?;
    println!("started in {:?}", t_start.elapsed());
    let t0 = now_us();
    let mut next = Instant::now();
    while wall0.elapsed().as_secs_f64() < secs {
        if let Some(f) = rec.failed() {
            println!("failed() early: {f}");
            break;
        }
        next += Duration::from_secs(1);
        std::thread::sleep(next.saturating_duration_since(Instant::now()));
        let f = rec.features();
        println!(
            "t={:.1}s luma={:.3} motion={:.4} flash={:.3} cut={:.3}",
            wall0.elapsed().as_secs_f64(),
            f.luma,
            f.motion,
            f.flash,
            f.cut
        );
    }
    let wall = wall0.elapsed().as_secs_f64();
    let cpu = cpu_seconds() - cpu0;
    let chunks = rec.snapshot(t0, now_us())?;
    let mut bytes = Vec::new();
    for c in &chunks {
        bytes.extend_from_slice(&c.data);
    }
    std::fs::write(&args[3], &bytes)?;
    let keys = chunks.iter().filter(|c| c.key).count();
    let mut max_err = 0i64;
    for (i, c) in chunks.iter().enumerate() {
        let want = chunks[0].t + (i as i64 * 1_000_000 / 60);
        max_err = max_err.max((c.t - want).abs());
    }
    println!(
        "wall {wall:.2}s, cpu {cpu:.3}s ({:.2}% of one core, {:.2}% of 6 cores)",
        100.0 * cpu / wall,
        100.0 * cpu / wall / 6.0
    );
    println!(
        "chunks {} keys {} bytes {} first_t {} last_t {} max timeline error {max_err}us",
        chunks.len(),
        keys,
        bytes.len(),
        chunks.first().map_or(0, |c| c.t),
        chunks.last().map_or(0, |c| c.t)
    );

    if watch > 0.0 {
        let w = Instant::now();
        while w.elapsed().as_secs_f64() < watch {
            if let Some(f) = rec.failed() {
                println!(
                    "failed() after {:.2}s of watching: {f}",
                    w.elapsed().as_secs_f64()
                );
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        if rec.failed().is_none() {
            println!("failed() still None after {watch}s");
        }
    }
    let d = Instant::now();
    drop(rec);
    println!("drop took {:?}", d.elapsed());
    Ok(())
}
