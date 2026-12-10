//! The UI thread: hidden window, tray icon and menu, global hotkeys, toast and autostart.
//! It only forwards intent to the worker; it never touches recording state.

use crate::{
    shared::{
        Event, Hotkeys, IconState, Shared, WM_HOTKEYS_CHANGED, WM_SHOW_TOAST, WM_TRAY,
        WM_TRAY_UPDATE, WM_WORKER_DONE,
    },
    toast, winutil,
};
use anyhow::Context;
use clipper_core::config::Hotkey;
use std::{cell::RefCell, os::windows::process::CommandExt, process::Command, sync::Arc};
use windows::{
    Win32::{
        Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, WPARAM},
        System::{
            LibraryLoader::GetModuleHandleW,
            Registry::{
                HKEY, HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_SZ, RegCloseKey, RegDeleteValueW,
                RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
            },
        },
        UI::{
            Input::KeyboardAndMouse::{
                HOT_KEY_MODIFIERS, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, RegisterHotKey,
                UnregisterHotKey,
            },
            Shell::{
                NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW,
                Shell_NotifyIconW,
            },
            WindowsAndMessaging::{
                AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyIcon,
                DestroyMenu, DestroyWindow, DispatchMessageW, GetCursorPos, GetMessageW,
                GetSystemMetrics, HICON, IMAGE_ICON, LR_DEFAULTCOLOR, LoadImageW, MF_CHECKED,
                MF_SEPARATOR, MF_STRING, MSG, PostMessageW, PostQuitMessage, RegisterClassExW,
                RegisterWindowMessageW, SM_CXSMICON, SetForegroundWindow, TPM_BOTTOMALIGN,
                TPM_RETURNCMD, TPM_RIGHTBUTTON, TrackPopupMenu, TranslateMessage, WM_DESTROY,
                WM_HOTKEY, WM_LBUTTONDBLCLK, WM_NULL, WM_RBUTTONUP, WNDCLASSEXW, WS_EX_TOOLWINDOW,
                WS_POPUP,
            },
        },
    },
    core::{PCWSTR, w},
};

const TRAY_ID: u32 = 1;
const HK_SAVE: i32 = 1;
const HK_MARK: i32 = 2;
const CMD_OPEN: usize = 1;
const CMD_PAUSE: usize = 2;
const CMD_AUTOSTART: usize = 3;
const CMD_QUIT: usize = 4;
const RUN_KEY: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
const RUN_VALUE: PCWSTR = w!("Clipper");

struct Ui {
    shared: Arc<Shared>,
    hwnd: HWND,
    icons: [HICON; 3],
    taskbar_created: u32,
    tray_added: bool,
}

thread_local! {
    static UI: RefCell<Option<Ui>> = const { RefCell::new(None) };
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Resource ids given in `build.rs`.
fn icon_id(state: IconState) -> u16 {
    match state {
        IconState::Idle => 1,
        IconState::Recording => 2,
        IconState::Paused => 3,
    }
}

fn load_icon(inst: HINSTANCE, size: i32, state: IconState) -> HICON {
    // SAFETY: an integer resource id; the icon is ours and destroyed on exit.
    let icon = unsafe {
        LoadImageW(
            Some(inst),
            PCWSTR(icon_id(state) as usize as *const u16),
            IMAGE_ICON,
            size,
            size,
            LR_DEFAULTCOLOR,
        )
    };
    match icon {
        Ok(h) => HICON(h.0),
        Err(e) => {
            tracing::warn!("could not load the {state:?} icon: {e}");
            HICON::default()
        }
    }
}

fn tray_data(ui: &Ui, flags: windows::Win32::UI::Shell::NOTIFY_ICON_DATA_FLAGS) -> NOTIFYICONDATAW {
    let info = ui.shared.tray.lock().clone();
    let mut nid = NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: ui.hwnd,
        uID: TRAY_ID,
        uFlags: flags,
        uCallbackMessage: WM_TRAY,
        hIcon: ui.icons[info.icon as usize],
        ..Default::default()
    };
    for (d, s) in nid.szTip.iter_mut().zip(info.tip.encode_utf16().take(127)) {
        *d = s;
    }
    nid
}

fn tray_add(ui: &mut Ui) {
    let nid = tray_data(ui, NIF_ICON | NIF_MESSAGE | NIF_TIP);
    // SAFETY: `nid` is fully initialised.
    ui.tray_added = unsafe { Shell_NotifyIconW(NIM_ADD, &nid) }.as_bool();
    if !ui.tray_added {
        tracing::warn!("could not add tray icon");
    }
}

fn mods(h: &Hotkey) -> HOT_KEY_MODIFIERS {
    let mut m = MOD_NOREPEAT;
    if h.alt {
        m |= MOD_ALT;
    }
    if h.ctrl {
        m |= MOD_CONTROL;
    }
    if h.shift {
        m |= MOD_SHIFT;
    }
    m
}

/// (Re)registers hotkeys and records which ones failed, for the status file.
fn register_hotkeys(ui: &Ui) {
    let hk: Hotkeys = ui.shared.hotkeys.lock().clone();
    let mut problems = Vec::new();
    let active = ui
        .shared
        .hotkeys_active
        .load(std::sync::atomic::Ordering::SeqCst);
    // SAFETY: registers hotkeys against our own window on its own thread.
    unsafe {
        let _ = UnregisterHotKey(Some(ui.hwnd), HK_SAVE);
        let _ = UnregisterHotKey(Some(ui.hwnd), HK_MARK);
        if !active {
            // Not recording: leave the keys to whichever app wants them.
            *ui.shared.hotkey_problem.lock() = None;
            return;
        }
        if RegisterHotKey(
            Some(ui.hwnd),
            HK_SAVE,
            mods(&hk.save),
            u32::from(hk.save.vk),
        )
        .is_err()
        {
            problems.push("The save hotkey is in use by another app");
        }
        if let Some(m) = &hk.mark
            && RegisterHotKey(Some(ui.hwnd), HK_MARK, mods(m), u32::from(m.vk)).is_err()
        {
            problems.push("The mark hotkey is in use by another app");
        }
    }
    *ui.shared.hotkey_problem.lock() = (!problems.is_empty()).then(|| problems.join("; "));
}

fn autostart_enabled() -> bool {
    // SAFETY: opens and closes a registry key; no buffers are written.
    unsafe {
        let mut key = HKEY::default();
        if RegOpenKeyExW(HKEY_CURRENT_USER, RUN_KEY, None, KEY_READ, &mut key).is_err() {
            return false;
        }
        let r = RegQueryValueExW(key, RUN_VALUE, None, None, None, None);
        let _ = RegCloseKey(key);
        r.is_ok()
    }
}

fn set_autostart(on: bool) -> anyhow::Result<()> {
    // SAFETY: the value buffer outlives the call.
    unsafe {
        let mut key = HKEY::default();
        RegOpenKeyExW(HKEY_CURRENT_USER, RUN_KEY, None, KEY_WRITE, &mut key)
            .ok()
            .context("open Run key")?;
        let r = if on {
            let exe = std::env::current_exe().context("own path")?;
            let value = wide(&format!("\"{}\"", exe.display()));
            let bytes = std::slice::from_raw_parts(value.as_ptr().cast::<u8>(), value.len() * 2);
            RegSetValueExW(key, RUN_VALUE, None, REG_SZ, Some(bytes)).ok()
        } else {
            let r = RegDeleteValueW(key, RUN_VALUE);
            // Already absent is the state we wanted.
            if r.0 == 2 { Ok(()) } else { r.ok() }
        };
        let _ = RegCloseKey(key);
        r.context("update Run key")
    }
}

pub fn open_app() {
    let Some(exe) = winutil::own_dir().map(|d| d.join("clipper-app.exe")) else {
        return;
    };
    if !exe.exists() {
        tracing::warn!("clipper-app.exe not found next to the recorder");
        return;
    }
    // DETACHED_PROCESS: the app must outlive us and never share our console.
    if let Err(e) = Command::new(&exe).creation_flags(0x0000_0008).spawn() {
        tracing::warn!("could not open app: {e}");
    }
}

fn show_menu(shared: &Shared, hwnd: HWND) {
    let paused = shared.paused.load(std::sync::atomic::Ordering::SeqCst);
    // SAFETY: standard popup menu on our window; destroyed before returning.
    let cmd = unsafe {
        let Ok(menu) = CreatePopupMenu() else { return };
        let _ = AppendMenuW(menu, MF_STRING, CMD_OPEN, w!("Open Clipper"));
        let _ = AppendMenuW(
            menu,
            MF_STRING,
            CMD_PAUSE,
            if paused {
                w!("Resume recording")
            } else {
                w!("Pause recording")
            },
        );
        let flags = if autostart_enabled() {
            MF_STRING | MF_CHECKED
        } else {
            MF_STRING
        };
        let _ = AppendMenuW(menu, flags, CMD_AUTOSTART, w!("Start with Windows"));
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
        let _ = AppendMenuW(menu, MF_STRING, CMD_QUIT, w!("Quit"));
        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        // Required so the menu closes when the user clicks elsewhere.
        let _ = SetForegroundWindow(hwnd);
        let id = TrackPopupMenu(
            menu,
            TPM_RIGHTBUTTON | TPM_RETURNCMD | TPM_BOTTOMALIGN,
            pt.x,
            pt.y,
            None,
            hwnd,
            None,
        );
        let _ = PostMessageW(Some(hwnd), WM_NULL, WPARAM(0), LPARAM(0));
        let _ = DestroyMenu(menu);
        id.0 as usize
    };
    match cmd {
        CMD_OPEN => open_app(),
        CMD_PAUSE => {
            let _ = shared.tx.send(Event::TogglePause);
        }
        CMD_AUTOSTART => {
            if let Err(e) = set_autostart(!autostart_enabled()) {
                tracing::warn!("autostart toggle failed: {e:#}");
            }
        }
        CMD_QUIT => {
            let _ = shared.tx.send(Event::Quit);
        }
        _ => {}
    }
}

extern "system" fn wndproc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    // Menus run a nested message loop, so the thread-local must never stay borrowed across
    // them: clone what is needed out first.
    let ui_shared = UI.with(|u| u.borrow().as_ref().map(|u| u.shared.clone()));
    let Some(shared) = ui_shared else {
        // SAFETY: default handling before the UI exists.
        return unsafe { DefWindowProcW(h, msg, wp, lp) };
    };
    match msg {
        WM_HOTKEY => {
            let ev = if wp.0 as i32 == HK_MARK {
                Event::MarkHotkey
            } else {
                Event::SaveHotkey
            };
            let _ = shared.tx.send(ev);
            LRESULT(0)
        }
        WM_TRAY => {
            match lp.0 as u32 {
                WM_LBUTTONDBLCLK => open_app(),
                WM_RBUTTONUP => show_menu(&shared, h),
                _ => {}
            }
            LRESULT(0)
        }
        WM_TRAY_UPDATE => {
            UI.with(|u| {
                if let Some(ui) = u.borrow().as_ref() {
                    let nid = tray_data(ui, NIF_ICON | NIF_TIP);
                    // SAFETY: `nid` is fully initialised.
                    unsafe {
                        let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
                    }
                }
            });
            LRESULT(0)
        }
        WM_HOTKEYS_CHANGED => {
            UI.with(|u| {
                if let Some(ui) = u.borrow().as_ref() {
                    register_hotkeys(ui);
                }
            });
            LRESULT(0)
        }
        WM_SHOW_TOAST => {
            let req = shared.toast.lock().take();
            if let Some(req) = req
                && let Some((work, scale)) = winutil::work_area_and_scale(req.hwnd)
            {
                toast::show(req.kind, &req.game, work, scale);
            }
            LRESULT(0)
        }
        WM_WORKER_DONE => {
            // SAFETY: destroying our own window from its thread.
            unsafe {
                let _ = DestroyWindow(h);
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            UI.with(|u| {
                if let Some(ui) = u.borrow().as_ref() {
                    let nid = tray_data(ui, NIF_ICON);
                    // SAFETY: removing our own icon, then ending the loop.
                    unsafe {
                        let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
                    }
                }
            });
            // SAFETY: posts WM_QUIT to this thread.
            unsafe { PostQuitMessage(0) };
            LRESULT(0)
        }
        m => {
            // Explorer restarted: its tray is empty again.
            let created = UI.with(|u| u.borrow().as_ref().map(|u| u.taskbar_created));
            if created == Some(m) {
                UI.with(|u| {
                    if let Some(ui) = u.borrow_mut().as_mut() {
                        tray_add(ui);
                    }
                });
                return LRESULT(0);
            }
            // SAFETY: default handling.
            unsafe { DefWindowProcW(h, msg, wp, lp) }
        }
    }
}

/// Creates the window, tray and hotkeys, calls `start_worker`, then pumps messages until quit.
pub fn run(shared: Arc<Shared>, start_worker: impl FnOnce()) -> anyhow::Result<()> {
    // SAFETY: window class and window creation on the thread that pumps its messages.
    unsafe {
        let inst: HINSTANCE = GetModuleHandleW(None)?.into();
        let class = w!("ClipperRecorderWindow");
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(wndproc),
            hInstance: inst,
            lpszClassName: class,
            ..Default::default()
        };
        RegisterClassExW(&wc);
        // A real (never shown) top-level window, because message-only windows do not receive
        // the TaskbarCreated broadcast.
        let hwnd = CreateWindowExW(
            WS_EX_TOOLWINDOW,
            class,
            w!("Clipper"),
            WS_POPUP,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(inst),
            None,
        )
        .context("create window")?;
        shared.set_main(hwnd.0 as isize);

        let size = GetSystemMetrics(SM_CXSMICON).max(16);
        let icon = |s| load_icon(inst, size, s);
        let icons = [
            icon(IconState::Idle),
            icon(IconState::Recording),
            icon(IconState::Paused),
        ];
        let mut ui = Ui {
            shared: shared.clone(),
            hwnd,
            icons,
            taskbar_created: RegisterWindowMessageW(w!("TaskbarCreated")),
            tray_added: false,
        };
        tray_add(&mut ui);
        register_hotkeys(&ui);
        if let Err(e) = toast::create(shared.toast_capturable) {
            tracing::warn!("toast unavailable: {e:#}");
        }
        UI.with(|u| *u.borrow_mut() = Some(ui));

        start_worker();

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        UI.with(|u| {
            if let Some(ui) = u.borrow_mut().take() {
                for i in ui.icons {
                    let _ = DestroyIcon(i);
                }
            }
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_icon_is_embedded() {
        // SAFETY: handle of the running program.
        let inst = unsafe { GetModuleHandleW(None) }.unwrap();
        for state in [IconState::Idle, IconState::Recording, IconState::Paused] {
            assert!(!load_icon(inst.into(), 16, state).is_invalid());
        }
    }
}
