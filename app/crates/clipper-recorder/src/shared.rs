//! State and messages shared between the UI thread (window, tray, hotkeys, toast) and the
//! worker thread (session state machine).

use crate::saver::SaveResult;
use clipper_core::config::Hotkey;
use parking_lot::Mutex;
use std::sync::{
    atomic::{AtomicBool, AtomicIsize, Ordering},
    mpsc::Sender,
};
use windows::Win32::{
    Foundation::{HWND, LPARAM, WPARAM},
    UI::WindowsAndMessaging::{PostMessageW, WM_APP},
};

/// Worker to UI.
pub const WM_TRAY: u32 = WM_APP + 1;
pub const WM_TRAY_UPDATE: u32 = WM_APP + 2;
pub const WM_HOTKEYS_CHANGED: u32 = WM_APP + 3;
pub const WM_SHOW_TOAST: u32 = WM_APP + 4;
pub const WM_WORKER_DONE: u32 = WM_APP + 5;

/// Anything the worker reacts to besides its own timers.
pub enum Event {
    SaveHotkey,
    MarkHotkey,
    TogglePause,
    Quit,
    /// Game id, clip id.
    SaveDone(String, String, SaveResult),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IconState {
    Idle,
    Recording,
    Paused,
}

#[derive(Clone, Debug)]
pub struct TrayInfo {
    pub tip: String,
    pub icon: IconState,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Hotkeys {
    pub save: Hotkey,
    /// Only in developer mode.
    pub mark: Option<Hotkey>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToastKind {
    Saved,
    /// Bytes left.
    LowDisk(u64),
}

#[derive(Clone, Debug)]
pub struct ToastReq {
    pub kind: ToastKind,
    pub game: String,
    /// The game's window, used to find its monitor. 0 means primary.
    pub hwnd: isize,
}

pub struct Shared {
    main_hwnd: AtomicIsize,
    pub tray: Mutex<TrayInfo>,
    pub hotkeys: Mutex<Hotkeys>,
    pub hotkey_problem: Mutex<Option<String>>,
    pub toast: Mutex<Option<ToastReq>>,
    pub toast_capturable: bool,
    pub paused: AtomicBool,
    /// Hotkeys are registered only while a session is recording.
    pub hotkeys_active: AtomicBool,
    pub tx: Sender<Event>,
}

impl Shared {
    pub fn new(tx: Sender<Event>, hotkeys: Hotkeys, toast_capturable: bool) -> Self {
        Self {
            main_hwnd: AtomicIsize::new(0),
            tray: Mutex::new(TrayInfo {
                tip: "Clipper".into(),
                icon: IconState::Idle,
            }),
            hotkeys: Mutex::new(hotkeys),
            hotkey_problem: Mutex::new(None),
            toast: Mutex::new(None),
            toast_capturable,
            paused: AtomicBool::new(false),
            hotkeys_active: AtomicBool::new(false),
            tx,
        }
    }

    pub fn set_main(&self, h: isize) {
        self.main_hwnd.store(h, Ordering::SeqCst);
    }

    /// Wake the UI thread. Posting never blocks, so the worker cannot deadlock on the UI.
    pub fn post(&self, msg: u32) {
        let h = self.main_hwnd.load(Ordering::SeqCst);
        if h != 0 {
            // SAFETY: PostMessageW is safe to call with any handle; a stale one just fails.
            unsafe {
                let _ = PostMessageW(
                    Some(HWND(h as *mut std::ffi::c_void)),
                    msg,
                    WPARAM(0),
                    LPARAM(0),
                );
            }
        }
    }
}
