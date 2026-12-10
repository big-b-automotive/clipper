//! Open apps the user can add as games, and the file picker for ones that are not running.

use clipper_core::config::Config;
use serde::Serialize;
use std::{collections::HashSet, ffi::c_void, path::Path};
use windows::{
    Win32::{
        Foundation::{CloseHandle, HWND, LPARAM},
        Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute},
        System::Threading::{
            OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
            QueryFullProcessImageNameW,
        },
        UI::{
            Controls::Dialogs::{
                GetOpenFileNameW, OFN_FILEMUSTEXIST, OFN_HIDEREADONLY, OFN_NOCHANGEDIR,
                OPENFILENAMEW,
            },
            WindowsAndMessaging::{
                EnumWindows, GW_OWNER, GWL_EXSTYLE, GetWindow, GetWindowLongW, GetWindowTextW,
                GetWindowThreadProcessId, IsWindowVisible, WS_EX_TOOLWINDOW,
            },
        },
    },
    core::{BOOL, PCWSTR, PWSTR},
};

/// Shell surfaces, and hosts shared by many apps, where the name would match far too much.
const HIDDEN: &[&str] = &[
    "clipper-app.exe",
    "clipper-recorder.exe",
    "explorer.exe",
    "applicationframehost.exe",
    "textinputhost.exe",
    "searchhost.exe",
    "startmenuexperiencehost.exe",
    "shellexperiencehost.exe",
    "lockapp.exe",
];

#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct OpenApp {
    pub title: String,
    pub exe: String,
    pub added: bool,
}

/// One entry per program, in window order (most recently used first).
pub fn pick(windows: Vec<(String, String)>, games: &[String]) -> Vec<OpenApp> {
    let mut seen = HashSet::new();
    windows
        .into_iter()
        .filter_map(|(title, exe)| {
            let exe = exe.to_lowercase();
            let title = title.trim().to_string();
            (!title.is_empty()
                && !HIDDEN.contains(&exe.as_str())
                && valid_exe(&exe)
                && seen.insert(exe.clone()))
            .then(|| OpenApp {
                added: games.contains(&exe),
                title,
                exe,
            })
        })
        .collect()
}

/// A bare program name: this ends up in the config and is compared with process names.
pub fn valid_exe(s: &str) -> bool {
    s.len() > 4
        && s.len() <= 80
        && s.to_lowercase().ends_with(".exe")
        && !s.contains(['/', '\\', ':'])
        && !s.chars().any(char::is_control)
}

pub fn set_game(cfg: &mut Config, exe: &str, on: bool) {
    let exe = exe.trim().to_lowercase();
    cfg.games.retain(|e| *e != exe);
    if on {
        // "Never record" wins over "Always record", so leaving it there would make adding do nothing.
        cfg.ignored.retain(|e| *e != exe);
        cfg.games.push(exe);
    }
}

pub fn open_apps(games: &[String]) -> Vec<OpenApp> {
    let mut found: Vec<(String, String)> = Vec::new();
    // SAFETY: the callback only runs during this call, while `found` is alive and unaliased.
    unsafe {
        let _ = EnumWindows(Some(visit), LPARAM(&raw mut found as isize));
    }
    pick(found, games)
}

unsafe extern "system" fn visit(hwnd: HWND, lparam: LPARAM) -> BOOL {
    // SAFETY: `lparam` is the Vec passed by `open_apps`; buffers are valid for their lengths.
    unsafe {
        let found = &mut *(lparam.0 as *mut Vec<(String, String)>);
        if let Some(w) = describe(hwnd) {
            found.push(w);
        }
    }
    true.into()
}

unsafe fn describe(hwnd: HWND) -> Option<(String, String)> {
    // SAFETY: plain queries on a window handle; stale handles only make them fail.
    unsafe {
        if !IsWindowVisible(hwnd).as_bool()
            || GetWindow(hwnd, GW_OWNER).is_ok_and(|o| !o.is_invalid())
            || GetWindowLongW(hwnd, GWL_EXSTYLE) as u32 & WS_EX_TOOLWINDOW.0 != 0
        {
            return None;
        }
        // Suspended store apps stay "visible" but cloaked.
        let mut cloaked = 0u32;
        let _ = DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            (&raw mut cloaked).cast::<c_void>(),
            size_of::<u32>() as u32,
        );
        if cloaked != 0 {
            return None;
        }
        let mut buf = [0u16; 256];
        let n = GetWindowTextW(hwnd, &mut buf).max(0) as usize;
        let title = String::from_utf16_lossy(&buf[..n]);
        let mut pid = 0;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        Some((title, exe_name(pid)?))
    }
}

fn exe_name(pid: u32) -> Option<String> {
    let mut buf = [0u16; 1024];
    let mut len = buf.len() as u32;
    // SAFETY: the handle is closed here; `len` is the buffer's length.
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let r =
            QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len);
        let _ = CloseHandle(h);
        r.ok()?;
    }
    let path = String::from_utf16_lossy(&buf[..len as usize]);
    Some(Path::new(&path).file_name()?.to_str()?.to_string())
}

/// Blocks until the user picks a program (its file name) or cancels.
pub fn browse(owner: isize) -> Option<String> {
    let wide = |s: &str| s.encode_utf16().collect::<Vec<u16>>();
    let filter = wide("Programs (*.exe)\0*.exe\0\0");
    let title = wide("Choose a game\0");
    let mut file = [0u16; 1024];
    let mut ofn = OPENFILENAMEW {
        lStructSize: size_of::<OPENFILENAMEW>() as u32,
        hwndOwner: HWND(owner as *mut c_void),
        lpstrFilter: PCWSTR(filter.as_ptr()),
        lpstrTitle: PCWSTR(title.as_ptr()),
        lpstrFile: PWSTR(file.as_mut_ptr()),
        nMaxFile: file.len() as u32,
        Flags: OFN_FILEMUSTEXIST | OFN_HIDEREADONLY | OFN_NOCHANGEDIR,
        ..Default::default()
    };
    // SAFETY: every pointer in `ofn` outlives the call.
    if !unsafe { GetOpenFileNameW(&mut ofn) }.as_bool() {
        return None;
    }
    let end = file.iter().position(|&c| c == 0).unwrap_or(file.len());
    let path = String::from_utf16_lossy(&file[..end]);
    Some(Path::new(&path).file_name()?.to_str()?.to_lowercase())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_each_program_once_without_shell_windows() {
        let w = |t: &str, e: &str| (t.to_string(), e.to_string());
        let got = pick(
            vec![
                w("Halo", "Halo.exe"),
                w("Halo launcher", "halo.exe"),
                w("Files", "explorer.exe"),
                w("  ", "blank.exe"),
                w("Doom", "doom.exe"),
            ],
            &["doom.exe".into()],
        );
        let exes: Vec<_> = got.iter().map(|a| (a.exe.as_str(), a.added)).collect();
        assert_eq!(exes, [("halo.exe", false), ("doom.exe", true)]);
    }

    #[test]
    fn adding_lifts_the_ignore_and_never_duplicates() {
        let mut c = Config {
            ignored: vec!["a.exe".into()],
            ..Config::default()
        };
        set_game(&mut c, "A.exe", true);
        set_game(&mut c, "a.exe", true);
        assert_eq!(c.games, ["a.exe"]);
        assert!(c.ignored.is_empty());
        set_game(&mut c, "a.exe", false);
        assert!(c.games.is_empty());
    }

    #[test]
    fn only_bare_program_names() {
        assert!(valid_exe("My Game.exe"));
        for bad in ["", ".exe", "game", "c:\\x.exe", "../x.exe", "a\n.exe"] {
            assert!(!valid_exe(bad), "{bad:?}");
        }
    }
}
