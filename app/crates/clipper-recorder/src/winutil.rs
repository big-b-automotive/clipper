//! Thin, safe wrappers over the Win32 calls the recorder needs outside of the UI. All of the
//! `unsafe` for process and window inspection lives here.

use crate::detect::{Facts, Rect};
use std::{ffi::c_void, path::PathBuf};
use windows::{
    Win32::{
        Foundation::{CloseHandle, HANDLE, HWND, RECT, WAIT_OBJECT_0},
        Graphics::Gdi::{
            GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow,
        },
        Storage::FileSystem::{
            GetDiskFreeSpaceExW, GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW,
        },
        System::{
            Diagnostics::ToolHelp::{
                CreateToolhelp32Snapshot, MODULEENTRY32W, Module32FirstW, Module32NextW,
                TH32CS_SNAPMODULE, TH32CS_SNAPMODULE32,
            },
            Threading::{
                OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
                PROCESS_SYNCHRONIZE, QueryFullProcessImageNameW, WaitForSingleObject,
            },
        },
        UI::WindowsAndMessaging::{
            EnumWindows, GWL_STYLE, GetClassNameW, GetForegroundWindow, GetWindowLongPtrW,
            GetWindowRect, GetWindowTextW, GetWindowThreadProcessId, IsIconic, IsWindow,
            IsWindowVisible, IsZoomed, WS_CAPTION,
        },
    },
    core::PCWSTR,
};

pub fn hwnd(h: isize) -> HWND {
    HWND(h as *mut c_void)
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Free bytes on the drive holding `path`, which need not exist yet. `None` if unknown.
pub fn free_bytes(path: &std::path::Path) -> Option<u64> {
    let dir = path.ancestors().find(|p| p.is_dir())?;
    let w = wide(&dir.to_string_lossy());
    let mut free = 0u64;
    // SAFETY: `w` is null-terminated and `free` outlives the call.
    unsafe { GetDiskFreeSpaceExW(PCWSTR(w.as_ptr()), Some(&mut free), None, None) }.ok()?;
    Some(free)
}

pub fn foreground() -> Option<isize> {
    // SAFETY: no arguments; returns a null handle when there is no foreground window.
    let h = unsafe { GetForegroundWindow() };
    (!h.0.is_null()).then_some(h.0 as isize)
}

/// The display showing `h` (the primary one if the window is gone).
pub fn monitor_of(h: isize) -> isize {
    // SAFETY: an invalid hwnd falls back to the primary monitor.
    unsafe {
        MonitorFromWindow(
            hwnd(h),
            windows::Win32::Graphics::Gdi::MONITOR_DEFAULTTOPRIMARY,
        )
        .0 as isize
    }
}

pub fn window_pid(h: isize) -> u32 {
    let mut pid = 0u32;
    // SAFETY: `pid` outlives the call; an invalid handle just leaves it at 0.
    unsafe { GetWindowThreadProcessId(hwnd(h), Some(&mut pid)) };
    pid
}

/// The window's title, empty if it has none.
pub fn window_title(h: isize) -> String {
    let mut buf = [0u16; 256];
    // SAFETY: `buf` outlives the call; an invalid handle returns 0.
    let n = unsafe { GetWindowTextW(hwnd(h), &mut buf) };
    String::from_utf16_lossy(&buf[..usize::try_from(n).unwrap_or(0)])
}

pub fn window_exists(h: isize) -> bool {
    // SAFETY: IsWindow accepts any handle value.
    unsafe { IsWindow(Some(hwnd(h))) }.as_bool()
}

/// Exists, is shown and is not minimized: a window frames can be expected from.
pub fn window_usable(h: isize) -> bool {
    // SAFETY: these accept any handle value.
    unsafe {
        IsWindow(Some(hwnd(h))).as_bool()
            && IsWindowVisible(hwnd(h)).as_bool()
            && !IsIconic(hwnd(h)).as_bool()
    }
}

/// Every visible, unminimized top-level window.
pub fn usable_windows() -> Vec<isize> {
    unsafe extern "system" fn each(
        h: HWND,
        lparam: windows::Win32::Foundation::LPARAM,
    ) -> windows::core::BOOL {
        // SAFETY: lparam is the Vec passed below, alive for the whole enumeration.
        let out = unsafe { &mut *(lparam.0 as *mut Vec<isize>) };
        if window_usable(h.0 as isize) {
            out.push(h.0 as isize);
        }
        true.into()
    }
    let mut out: Vec<isize> = Vec::new();
    // SAFETY: the callback only touches `out`, which outlives the call.
    let _ = unsafe {
        EnumWindows(
            Some(each),
            windows::Win32::Foundation::LPARAM(&mut out as *mut Vec<isize> as isize),
        )
    };
    out
}

/// The largest visible top-level window of `pid`, which is the game's window in practice.
pub fn main_window(pid: u32) -> Option<isize> {
    struct Search {
        pid: u32,
        best: Option<(i64, isize)>,
    }
    unsafe extern "system" fn each(
        h: HWND,
        lparam: windows::Win32::Foundation::LPARAM,
    ) -> windows::core::BOOL {
        // SAFETY: lparam is the `Search` passed below, alive for the whole enumeration.
        let s = unsafe { &mut *(lparam.0 as *mut Search) };
        if window_pid(h.0 as isize) == s.pid && window_usable(h.0 as isize) {
            let mut r = RECT::default();
            // SAFETY: valid out-param.
            if unsafe { GetWindowRect(h, &mut r) }.is_ok() {
                let area = (r.right - r.left) as i64 * (r.bottom - r.top) as i64;
                if s.best.is_none_or(|(a, _)| area > a) {
                    s.best = Some((area, h.0 as isize));
                }
            }
        }
        true.into()
    }
    let mut s = Search { pid, best: None };
    // SAFETY: the callback only touches `s`, which outlives the call.
    let _ = unsafe {
        EnumWindows(
            Some(each),
            windows::Win32::Foundation::LPARAM(&mut s as *mut Search as isize),
        )
    };
    s.best.map(|(_, h)| h)
}

/// Owned process handle with only the rights we need to ask "has it exited".
pub struct Process(HANDLE);

// SAFETY: a process handle is just a kernel object reference, usable from any thread.
unsafe impl Send for Process {}

impl Process {
    pub fn open(pid: u32) -> Option<Self> {
        // SAFETY: plain OpenProcess; the handle is closed in Drop.
        unsafe {
            OpenProcess(
                PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION,
                false,
                pid,
            )
        }
        .ok()
        .map(Self)
    }

    pub fn exited(&self) -> bool {
        // SAFETY: the handle is valid for our lifetime; timeout 0 never blocks.
        unsafe { WaitForSingleObject(self.0, 0) == WAIT_OBJECT_0 }
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        // SAFETY: we own the handle.
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

pub fn image_path(pid: u32) -> Option<PathBuf> {
    // PROCESS_QUERY_LIMITED_INFORMATION is enough and also works on protected game processes.
    // SAFETY: the handle is closed below; the buffer length is passed in `len`.
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = vec![0u16; 1024];
        let mut len = buf.len() as u32;
        let r = QueryFullProcessImageNameW(
            h,
            PROCESS_NAME_WIN32,
            windows::core::PWSTR(buf.as_mut_ptr()),
            &mut len,
        );
        let _ = CloseHandle(h);
        r.ok()?;
        Some(PathBuf::from(String::from_utf16_lossy(
            &buf[..len as usize],
        )))
    }
}

fn class_name(h: isize) -> String {
    let mut buf = [0u16; 256];
    // SAFETY: the buffer is valid for its length.
    let n = unsafe { GetClassNameW(hwnd(h), &mut buf) };
    String::from_utf16_lossy(&buf[..n.max(0) as usize])
}

fn rect(r: RECT) -> Rect {
    Rect {
        left: r.left,
        top: r.top,
        right: r.right,
        bottom: r.bottom,
    }
}

/// Window bounds, the full bounds of its monitor and the monitor work area.
pub fn geometry(h: isize) -> Option<(Rect, Rect, Rect)> {
    let mut wr = RECT::default();
    // SAFETY: out-params are valid locals.
    unsafe {
        GetWindowRect(hwnd(h), &mut wr).ok()?;
        let mon = MonitorFromWindow(hwnd(h), MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !GetMonitorInfoW(mon, &mut mi).as_bool() {
            return None;
        }
        Some((rect(wr), rect(mi.rcMonitor), rect(mi.rcWork)))
    }
}

/// Lowercase module names, `None` when the snapshot is denied (anti-cheat, protected process).
pub fn module_names(pid: u32) -> Option<Vec<String>> {
    // Toolhelp avoids needing PROCESS_VM_READ, which games with anti-cheat refuse.
    // SAFETY: the snapshot handle is closed before returning; the entry is a valid local.
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPMODULE | TH32CS_SNAPMODULE32, pid).ok()?;
        let mut e = MODULEENTRY32W {
            dwSize: size_of::<MODULEENTRY32W>() as u32,
            ..Default::default()
        };
        let mut out = Vec::new();
        let mut ok = Module32FirstW(snap, &mut e).is_ok();
        while ok {
            let n = e
                .szModule
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(e.szModule.len());
            out.push(String::from_utf16_lossy(&e.szModule[..n]).to_lowercase());
            ok = Module32NextW(snap, &mut e).is_ok();
        }
        let _ = CloseHandle(snap);
        (!out.is_empty()).then_some(out)
    }
}

/// `ProductName`, else `FileDescription`, from the executable's version resource.
pub fn display_name(path: &std::path::Path) -> Option<String> {
    let w = wide(&path.to_string_lossy());
    // SAFETY: `data` is sized by GetFileVersionInfoSizeW and outlives every VerQueryValueW
    // result, which points into it.
    unsafe {
        let size = GetFileVersionInfoSizeW(PCWSTR(w.as_ptr()), None);
        if size == 0 {
            return None;
        }
        let mut data = vec![0u8; size as usize];
        GetFileVersionInfoW(PCWSTR(w.as_ptr()), None, size, data.as_mut_ptr().cast()).ok()?;

        let query = |sub: &str| -> Option<String> {
            let q = wide(sub);
            let mut p: *mut c_void = std::ptr::null_mut();
            let mut len = 0u32;
            if !VerQueryValueW(data.as_ptr().cast(), PCWSTR(q.as_ptr()), &mut p, &mut len).as_bool()
                || p.is_null()
                || len == 0
            {
                return None;
            }
            Some((p, len as usize))
                .map(|(p, len)| std::slice::from_raw_parts(p.cast::<u16>(), len))
                .map(String::from_utf16_lossy)
                .map(|s| s.trim_matches('\0').trim().to_string())
        };

        let mut langs: Vec<String> = Vec::new();
        let tq = wide("\\VarFileInfo\\Translation");
        let mut p: *mut c_void = std::ptr::null_mut();
        let mut len = 0u32;
        if VerQueryValueW(data.as_ptr().cast(), PCWSTR(tq.as_ptr()), &mut p, &mut len).as_bool()
            && !p.is_null()
        {
            let pairs = std::slice::from_raw_parts(p.cast::<u16>(), len as usize / 2);
            for c in pairs.as_chunks::<2>().0 {
                langs.push(format!("{:04x}{:04x}", c[0], c[1]));
            }
        }
        langs.push("040904b0".into());
        langs.push("040904e4".into());
        for key in ["ProductName", "FileDescription"] {
            for l in &langs {
                if let Some(v) = query(&format!("\\StringFileInfo\\{l}\\{key}"))
                    && !v.is_empty()
                {
                    return Some(v);
                }
            }
        }
        None
    }
}

/// Gather what the detection logic needs about a window, or `None` if it has no usable process.
pub fn facts(h: isize, want_modules: bool) -> Option<Facts> {
    let pid = window_pid(h);
    if pid == 0 {
        return None;
    }
    let (window, monitor, _) = geometry(h)?;
    // SAFETY: plain queries on a window handle; stale handles just return 0/false.
    let (style, zoomed) = unsafe {
        (
            GetWindowLongPtrW(hwnd(h), GWL_STYLE) as u32,
            IsZoomed(hwnd(h)).as_bool(),
        )
    };
    let path = image_path(pid);
    let exe = path
        .as_ref()
        .and_then(|p| p.file_name())
        .map(|n| n.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    let path_s = path
        .as_ref()
        .map(|p| p.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    Some(Facts {
        pid,
        exe,
        path: path_s,
        class: class_name(h),
        window,
        monitor,
        modules: if want_modules {
            module_names(pid)
        } else {
            None
        },
        caption: style & WS_CAPTION.0 == WS_CAPTION.0,
        zoomed,
        asar: path
            .as_ref()
            .and_then(|p| p.parent())
            .is_some_and(|d| d.join("resources").join("app.asar").exists()),
    })
}

/// Directory of our own executable.
pub fn own_dir() -> Option<PathBuf> {
    std::env::current_exe().ok()?.parent().map(PathBuf::from)
}

/// Work area of the monitor showing `h` (primary monitor if the window is gone) and its DPI scale.
pub fn work_area_and_scale(h: isize) -> Option<(Rect, f32)> {
    use windows::Win32::{
        Graphics::Gdi::MONITOR_DEFAULTTOPRIMARY,
        UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI},
    };
    // SAFETY: out-params are valid locals; an invalid hwnd falls back to the primary monitor.
    unsafe {
        let mon = MonitorFromWindow(hwnd(h), MONITOR_DEFAULTTOPRIMARY);
        let mut mi = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !GetMonitorInfoW(mon, &mut mi).as_bool() {
            return None;
        }
        let (mut dx, mut dy) = (96u32, 96u32);
        let _ = GetDpiForMonitor(mon, MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
        Some((rect(mi.rcWork), dx.max(96) as f32 / 96.0))
    }
}
