//! clipper-recorder: the always-on background process. See docs/ARCHITECTURE.md.
//!
//! Threads: the main thread owns the window, tray, hotkeys and toast (`ui`); one worker owns
//! the session state machine (`worker`); one saver thread muxes clips (`saver`).

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod detect;
mod icons;
mod log;
mod names;
mod quit;
mod saver;
mod shared;
mod sound;
mod toast;
mod ui;
mod winutil;
mod worker;

use clipper_core::{config::Config, paths};
use shared::Shared;
use std::{
    ffi::c_void,
    path::PathBuf,
    sync::{Arc, mpsc},
    time::Duration,
};
use windows::{
    Win32::{
        Foundation::{ERROR_ALREADY_EXISTS, GetLastError},
        System::Threading::CreateMutexW,
        UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext},
    },
    core::PCWSTR,
};

#[derive(Default)]
struct Args {
    opts: worker::Opts,
    render_toast: Option<PathBuf>,
    render_warning: bool,
    toast_capturable: bool,
    /// Started by the window or the installer: stay silent even if a recorder already runs.
    background: bool,
    quit: bool,
}

fn parse_hwnd(s: &str) -> Option<isize> {
    match s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        Some(h) => isize::from_str_radix(h, 16).ok(),
        None => s.parse().ok(),
    }
}

/// `--quit` is the only flag for users (and the installer); the rest are for tests and for
/// the window starting us.
fn parse_args(args: impl Iterator<Item = String>) -> Args {
    let mut a = Args::default();
    let mut it = args;
    while let Some(arg) = it.next() {
        let secs = |v: Option<String>| {
            v.and_then(|v| v.parse::<f64>().ok())
                .filter(|s| s.is_finite() && *s >= 0.0)
                .map(Duration::from_secs_f64)
        };
        match arg.as_str() {
            "--record-hwnd" => a.opts.record_hwnd = it.next().as_deref().and_then(parse_hwnd),
            "--test-save-after" => a.opts.test_save_after = secs(it.next()),
            "--exit-after" => a.opts.exit_after = secs(it.next()),
            "--render-toast" => a.render_toast = it.next().map(PathBuf::from),
            "--render-warning" => a.render_warning = true,
            "--min-free" => {
                a.opts.min_free = it.next().and_then(|v| v.parse().ok());
            }
            "--toast-capturable" => a.toast_capturable = true,
            "--background" => a.background = true,
            "--quit" => a.quit = true,
            _ => {}
        }
    }
    a
}

/// One instance per data folder. The window also watches this mutex to tell whether we run.
fn single_instance() -> bool {
    let name: Vec<u16> = paths::recorder_mutex()
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    // SAFETY: the mutex handle is intentionally leaked; it lives as long as the process.
    unsafe {
        match CreateMutexW(None, false, PCWSTR(name.as_ptr())) {
            Ok(h) => {
                let exists = GetLastError() == ERROR_ALREADY_EXISTS;
                let _: *mut c_void = h.0;
                !exists
            }
            Err(_) => true,
        }
    }
}

fn main() {
    let args = parse_args(std::env::args().skip(1));
    // First, before anything visible or any instance check: it must work while a recorder runs
    // and must never start one.
    if args.quit {
        std::process::exit(quit::quit_running());
    }
    // SAFETY: set once at startup before any window exists.
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
    if let Some(p) = &args.render_toast {
        let kind = if args.render_warning {
            shared::ToastKind::LowDisk(312 << 20)
        } else {
            shared::ToastKind::Saved
        };
        if let Err(e) = toast::write_preview_bmp(p, 2.0, kind) {
            eprintln!("render failed: {e:#}");
        }
        return;
    }
    if !single_instance() {
        // Double-clicking the exe of a running recorder is how people look for the window.
        // The window itself and the installer say `--background` and stay silent.
        if !args.background {
            ui::open_app();
        }
        return;
    }
    // Before the log and everything else, so `--quit` finds it at once.
    let quit_event = quit::create_event();
    log::init();
    tracing::info!("clipper-recorder starting");
    std::panic::set_hook(Box::new(|info| tracing::error!("panic: {info}")));

    let (tx, rx) = mpsc::channel();
    let hotkeys = worker::hotkeys_for(&Config::load());
    if let Some(e) = quit_event {
        quit::watch(e, tx.clone());
    }
    let shared = Arc::new(Shared::new(tx, hotkeys, args.toast_capturable));
    let opts = args.opts;
    let s2 = shared.clone();
    let mut rx = Some(rx);
    let result = ui::run(shared, move || {
        if let Some(rx) = rx.take() {
            let spawned = std::thread::Builder::new()
                .name("clipper-worker".into())
                .spawn(move || worker::run(s2, rx, opts));
            if let Err(e) = spawned {
                tracing::error!("cannot start worker: {e}");
            }
        }
    });
    if let Err(e) = result {
        tracing::error!("ui failed: {e:#}");
    }
    tracing::info!("clipper-recorder exiting");
}
