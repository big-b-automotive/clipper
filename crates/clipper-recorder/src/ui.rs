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
use std::{
    cell::RefCell, ffi::c_void, os::windows::process::CommandExt, process::Command, sync::Arc,
};
use windows::{
    Win32::{
        Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, WPARAM},
        Graphics::Gdi::{
            BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateBitmap, CreateDIBSection, DIB_RGB_COLORS,
            DeleteObject, GetDC, ReleaseDC,
        },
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
                AppendMenuW, CreateIconIndirect, CreatePopupMenu, CreateWindowExW, DefWindowProcW,
                DestroyIcon, DestroyMenu, DestroyWindow, DispatchMessageW, GetCursorPos,
                GetMessageW, GetSystemMetrics, HICON, ICONINFO, MF_CHECKED, MF_SEPARATOR,
                MF_STRING, MSG, PostMessageW, PostQuitMessage, RegisterClassExW,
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

/// RGBA colour per tray state: recording is red, paused amber, idle grey.
fn state_color(s: IconState) -> [f32; 3] {
    match s {
        IconState::Recording => [1.0, 0.30, 0.43],
        IconState::Paused => [0.90, 0.66, 0.24],
        IconState::Idle => [0.56, 0.56, 0.64],
    }
}

/// BGRA pixels, antialiased by 4x4 supersampling: a dark rounded square with a ring and dot.
pub fn icon_pixels(size: u32, state: IconState) -> Vec<u8> {
    let c = state_color(state);
    let n = 4;
    let mut out = Vec::with_capacity((size * size * 4) as usize);
    for py in 0..size {
        for px in 0..size {
            let (mut r, mut g, mut b, mut a) = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
            for sy in 0..n {
                for sx in 0..n {
                    let x = (px as f32 + (sx as f32 + 0.5) / n as f32) / size as f32 - 0.5;
                    let y = (py as f32 + (sy as f32 + 0.5) / n as f32) / size as f32 - 0.5;
                    // Rounded square, half-size 0.5, corner radius 0.2.
                    let qx = x.abs() - 0.3;
                    let qy = y.abs() - 0.3;
                    let box_d = qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - 0.2;
                    if box_d > 0.0 {
                        continue;
                    }
                    let rad = x.hypot(y);
                    let ring = (rad - 0.31).abs() < 0.055;
                    let dot = rad < 0.15;
                    let (pr, pg, pb) = if ring || dot {
                        (c[0], c[1], c[2])
                    } else {
                        (0.10, 0.10, 0.14)
                    };
                    r += pr;
                    g += pg;
                    b += pb;
                    a += 1.0;
                }
            }
            let total = (n * n) as f32;
            // Premultiplied is what CreateIconIndirect expects for 32-bit colour bitmaps.
            out.extend_from_slice(&[
                (b / total * 255.0) as u8,
                (g / total * 255.0) as u8,
                (r / total * 255.0) as u8,
                (a / total * 255.0) as u8,
            ]);
        }
    }
    out
}

fn make_icon(size: u32, state: IconState) -> Option<HICON> {
    let px = icon_pixels(size, state);
    let bi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: size as i32,
            biHeight: -(size as i32),
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    // SAFETY: the DIB is sized for `px`; bitmaps are deleted after the icon copies them.
    unsafe {
        let dc = GetDC(None);
        let mut bits: *mut c_void = std::ptr::null_mut();
        let color = CreateDIBSection(Some(dc), &bi, DIB_RGB_COLORS, &mut bits, None, 0).ok();
        ReleaseDC(None, dc);
        let color = color?;
        if bits.is_null() {
            let _ = DeleteObject(color.into());
            return None;
        }
        std::ptr::copy_nonoverlapping(px.as_ptr(), bits.cast::<u8>(), px.len());
        let mask = CreateBitmap(size as i32, size as i32, 1, 1, None);
        let info = ICONINFO {
            fIcon: true.into(),
            xHotspot: 0,
            yHotspot: 0,
            hbmMask: mask,
            hbmColor: color,
        };
        let icon = CreateIconIndirect(&info).ok();
        let _ = DeleteObject(color.into());
        let _ = DeleteObject(mask.into());
        icon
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

        let size = GetSystemMetrics(SM_CXSMICON).max(16) as u32;
        let icon = |s| make_icon(size, s).unwrap_or_default();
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
    fn icon_has_transparent_corners_and_coloured_centre() {
        let px = icon_pixels(32, IconState::Recording);
        assert_eq!(px.len(), 32 * 32 * 4);
        assert_eq!(px[3], 0, "corner is transparent");
        let c = (16 * 32 + 16) * 4;
        // Centre dot is the recording red: red channel dominates.
        assert!(px[c + 2] > 200 && px[c] < 160);
        assert_eq!(px[c + 3], 255);
    }

    #[test]
    fn states_differ() {
        assert_ne!(
            icon_pixels(16, IconState::Idle),
            icon_pixels(16, IconState::Paused)
        );
    }
}
