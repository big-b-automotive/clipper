//! Pure game-detection decision logic. Everything that touches Windows lives in `winutil`;
//! this module only judges the facts it is handed, so it can be unit tested.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl Rect {
    pub fn covers(&self, other: &Rect) -> bool {
        self.left <= other.left
            && self.top <= other.top
            && self.right >= other.right
            && self.bottom >= other.bottom
    }
}

/// What we could learn about the foreground window.
#[derive(Clone, Debug)]
pub struct Facts {
    pub pid: u32,
    /// Lowercase file name, e.g. `game.exe`.
    pub exe: String,
    /// Lowercase full path, empty when the process could not be queried.
    pub path: String,
    pub class: String,
    pub window: Rect,
    pub monitor: Rect,
    /// Lowercase loaded module names; `None` when enumeration failed (anti-cheat).
    pub modules: Option<Vec<String>>,
    /// Has a title bar (WS_CAPTION). Real fullscreen and borderless games do not.
    pub caption: bool,
    /// Maximized. With an auto-hidden taskbar a maximized app covers its whole monitor.
    pub zoomed: bool,
    /// `resources\app.asar` sits next to the exe: an Electron app.
    pub asar: bool,
}

pub struct Lists<'a> {
    pub games: &'a [String],
    pub ignored: &'a [String],
    pub own_pid: u32,
    /// Record any foreground program: the lists and heuristics no longer apply.
    pub record_all: bool,
}

const OWN: &[&str] = &["clipper-recorder.exe", "clipper.exe"];

const NEVER: &[&str] = &[
    // Shell and desktop.
    "explorer.exe",
    "searchhost.exe",
    "searchapp.exe",
    "shellexperiencehost.exe",
    "startmenuexperiencehost.exe",
    "applicationframehost.exe",
    "lockapp.exe",
    "textinputhost.exe",
    "taskmgr.exe",
    "systemsettings.exe",
    "dwm.exe",
    "logonui.exe",
    // Browsers.
    "chrome.exe",
    "msedge.exe",
    "firefox.exe",
    "brave.exe",
    "opera.exe",
    "opera_gx.exe",
    "vivaldi.exe",
    "iexplore.exe",
    "arc.exe",
    "zen.exe",
    // Media players.
    "vlc.exe",
    "mpv.exe",
    "mpc-hc64.exe",
    "mpc-hc.exe",
    "mpc-be64.exe",
    "potplayermini64.exe",
    "potplayer64.exe",
    "wmplayer.exe",
    "spotify.exe",
    "ffplay.exe",
    "video.ui.exe",
    "netflix.exe",
    // Editors and creative tools.
    "code.exe",
    "devenv.exe",
    "notepad.exe",
    "notepad++.exe",
    "sublime_text.exe",
    "idea64.exe",
    "pycharm64.exe",
    "rustrover64.exe",
    "clion64.exe",
    "webstorm64.exe",
    "cursor.exe",
    "winword.exe",
    "excel.exe",
    "powerpnt.exe",
    "premiere pro.exe",
    "afterfx.exe",
    "resolve.exe",
    "obs64.exe",
    "blender.exe",
    "photoshop.exe",
    // Meetings and chat.
    "zoom.exe",
    "teams.exe",
    "ms-teams.exe",
    "slack.exe",
    "webex.exe",
    "skype.exe",
    "discord.exe",
    "mstsc.exe",
    // Password managers: never worth recording, and the privacy cost is high.
    "1password.exe",
    "bitwarden.exe",
    "keepass.exe",
    "keepassxc.exe",
    "protonpass.exe",
    "dashlane.exe",
    "lastpass.exe",
    // Messengers.
    "signal.exe",
    "telegram.exe",
    "whatsapp.exe",
    "element.exe",
    "vesktop.exe",
    "claude.exe",
];

const NEVER_CLASSES: &[&str] = &[
    "progman",
    "workerw",
    "shell_traywnd",
    "shell_secondarytraywnd",
];

const GAME_DIRS: &[&str] = &[
    "\\steamapps\\common\\",
    "\\epic games\\",
    "\\riot games\\",
    "\\xboxgames\\",
    "\\battle.net\\",
    "\\gog galaxy\\games\\",
    "\\gog games\\",
    "\\ubisoft game launcher\\games\\",
    "\\ea games\\",
    "\\origin games\\",
    "\\rockstar games\\",
];

/// A folder merely called "games" proves little: it only counts for captionless windows.
const LOOSE_GAME_DIR: &str = "\\games\\";

/// Window classes of UI toolkits that host ordinary apps, not games.
const APP_CLASS_PREFIXES: &[&str] = &[
    "chrome_widgetwin_",
    "cef",
    "applicationframewindow",
    "hwndwrapper",
    "qt",
    "cascadia",
];

/// Modules that mean a browser engine or WPF is rendering, which is what makes d3d11.dll
/// show up in ordinary apps.
const APP_MODULES: &[&str] = &[
    "chrome_elf.dll",
    "libcef.dll",
    "webview2loader.dll",
    "embeddedbrowserwebview.dll",
];

const GFX_MODULES: &[&str] = &[
    "d3d9.dll",
    "d3d10.dll",
    "d3d10_1.dll",
    "d3d10core.dll",
    "d3d11.dll",
    "d3d12.dll",
    "d3d12core.dll",
    "vulkan-1.dll",
];

pub fn is_own(exe: &str, pid: u32, own_pid: u32) -> bool {
    pid == own_pid || OWN.contains(&exe)
}

/// A launcher-managed library folder: strong evidence on its own.
pub fn in_game_dir(path: &str) -> bool {
    GAME_DIRS.iter().any(|d| path.contains(d))
}

pub fn has_gfx_module(modules: &[String]) -> bool {
    modules.iter().any(|m| GFX_MODULES.contains(&m.as_str()))
}

pub fn covers_monitor(f: &Facts) -> bool {
    f.window.covers(&f.monitor)
}

/// Whether the install path alone vouches for this window.
fn path_qualifies(f: &Facts) -> bool {
    in_game_dir(&f.path) || (f.path.contains(LOOSE_GAME_DIR) && !f.caption && !f.zoomed)
}

fn looks_like_app(f: &Facts, modules: &[String]) -> bool {
    let class = f.class.to_lowercase();
    f.caption
        || f.zoomed
        || f.asar
        || f.path.contains("\\windows\\")
        || APP_CLASS_PREFIXES.iter().any(|p| class.starts_with(p))
        || modules
            .iter()
            .any(|m| APP_MODULES.contains(&m.as_str()) || m.starts_with("wpfgfx"))
}

fn excluded(l: &Lists, f: &Facts) -> bool {
    f.exe.is_empty()
        || is_own(&f.exe, f.pid, l.own_pid)
        || (!l.record_all && listed(l.ignored, &f.exe))
}

pub fn listed(list: &[String], exe: &str) -> bool {
    list.iter().any(|e| e.eq_ignore_ascii_case(exe))
}

/// Whether the module list could change the decision, so it is worth scanning for.
pub fn wants_modules(l: &Lists, f: &Facts) -> bool {
    !excluded(l, f)
        && !l.record_all
        && !listed(l.games, &f.exe)
        && !NEVER.contains(&f.exe.as_str())
        && !NEVER_CLASSES.contains(&f.class.to_lowercase().as_str())
        && covers_monitor(f)
        && !path_qualifies(f)
}

/// Whether this foreground window should be recorded.
pub fn is_game(l: &Lists, f: &Facts) -> bool {
    if excluded(l, f) {
        return false;
    }
    if l.record_all {
        // Only the desktop and taskbar are never worth a session.
        return !NEVER_CLASSES.contains(&f.class.to_lowercase().as_str());
    }
    // Explicit config beats every heuristic, including the never-list.
    if listed(l.games, &f.exe) {
        return true;
    }
    if NEVER.contains(&f.exe.as_str()) || NEVER_CLASSES.contains(&f.class.to_lowercase().as_str()) {
        return false;
    }
    if !covers_monitor(f) {
        return false;
    }
    if path_qualifies(f) {
        return true;
    }
    // Everything below is guesswork, and nearly every modern app loads d3d11, so a graphics
    // module only counts when nothing says "ordinary app". A failed scan proves nothing.
    match f.modules.as_deref() {
        Some(m) => has_gfx_module(m) && !looks_like_app(f, m),
        None => false,
    }
}

/// An active session must stop when its executable is added to the ignore list.
pub fn session_blocked(ignored: &[String], record_all: bool, exe: &str) -> bool {
    !record_all && listed(ignored, exe)
}

#[cfg(test)]
mod tests {
    use super::*;

    const MON: Rect = Rect {
        left: 0,
        top: 0,
        right: 1920,
        bottom: 1080,
    };

    fn facts(exe: &str, path: &str) -> Facts {
        Facts {
            pid: 10,
            exe: exe.into(),
            path: path.into(),
            class: "UnrealWindow".into(),
            window: MON,
            monitor: MON,
            modules: Some(vec!["kernel32.dll".into()]),
            caption: false,
            zoomed: false,
            asar: false,
        }
    }

    fn gfx(mut f: Facts) -> Facts {
        f.modules = Some(vec!["d3d11.dll".into()]);
        f
    }

    fn lists<'a>(games: &'a [String], ignored: &'a [String]) -> Lists<'a> {
        Lists {
            games,
            ignored,
            own_pid: 99,
            record_all: false,
        }
    }

    fn game(f: &Facts) -> bool {
        is_game(&lists(&[], &[]), f)
    }

    #[test]
    fn fullscreen_in_library_path_is_a_game_even_if_modules_fail() {
        let mut f = facts(
            "hades.exe",
            "c:\\program files (x86)\\steam\\steamapps\\common\\hades\\hades.exe",
        );
        f.modules = None;
        assert!(game(&f));
    }

    #[test]
    fn graphics_module_qualifies_a_captionless_fullscreen_app() {
        let f = facts("indie.exe", "d:\\stuff\\indie.exe");
        assert!(!game(&f));
        assert!(game(&gfx(f)));
    }

    #[test]
    fn failed_module_scan_outside_a_game_dir_is_not_a_game() {
        let mut f = facts("indie.exe", "d:\\stuff\\indie.exe");
        f.modules = None;
        assert!(!game(&f));
    }

    #[test]
    fn ordinary_apps_loading_d3d11_are_not_games() {
        let base = gfx(facts("app.exe", "c:\\program files\\app\\app.exe"));
        let mut with_caption = base.clone();
        with_caption.caption = true;
        let mut maximized = base.clone();
        maximized.zoomed = true;
        let mut electron = base.clone();
        electron.asar = true;
        let mut chrome_class = base.clone();
        chrome_class.class = "Chrome_WidgetWin_1".into();
        let mut uwp = base.clone();
        uwp.class = "ApplicationFrameWindow".into();
        let mut wpf = base.clone();
        wpf.class = "HwndWrapper[App;;1234]".into();
        let mut qt = base.clone();
        qt.class = "Qt5152QWindowIcon".into();
        let mut terminal = base.clone();
        terminal.class = "CASCADIA_HOSTING_WINDOW_CLASS".into();
        let mut in_windows = base.clone();
        in_windows.path = "c:\\windows\\system32\\thing.exe".into();
        for (name, f) in [
            ("caption", with_caption),
            ("maximized", maximized),
            ("electron", electron),
            ("chrome class", chrome_class),
            ("uwp", uwp),
            ("wpf class", wpf),
            ("qt", qt),
            ("terminal", terminal),
            ("windows dir", in_windows),
        ] {
            assert!(!game(&f), "{name}");
        }
        for m in [
            "chrome_elf.dll",
            "libcef.dll",
            "webview2loader.dll",
            "embeddedbrowserwebview.dll",
            "wpfgfx_cor3.dll",
        ] {
            let mut f = base.clone();
            f.modules = Some(vec!["d3d11.dll".into(), m.into()]);
            assert!(!game(&f), "{m}");
        }
        assert!(game(&base));
    }

    #[test]
    fn game_dir_beats_app_heuristics() {
        let mut f = gfx(facts("g.exe", "d:\\steamapps\\common\\g\\g.exe"));
        f.caption = true;
        f.class = "Chrome_WidgetWin_1".into();
        assert!(game(&f));
    }

    #[test]
    fn generic_games_folder_needs_a_captionless_window() {
        let mut f = facts("x.exe", "c:\\games\\x\\x.exe");
        f.modules = None;
        assert!(game(&f));
        f.caption = true;
        assert!(!game(&f));
        f.caption = false;
        f.zoomed = true;
        assert!(!game(&f));
        f.zoomed = false;
        f.window = Rect {
            left: 0,
            top: 0,
            right: 800,
            bottom: 600,
        };
        assert!(!game(&f));
    }

    #[test]
    fn windowed_is_not_a_game_unless_configured() {
        let mut f = facts("indie.exe", "c:\\steamapps\\common\\indie.exe");
        f.window = Rect {
            left: 100,
            top: 100,
            right: 900,
            bottom: 700,
        };
        assert!(!game(&f));
        let games = vec!["indie.exe".to_string()];
        assert!(is_game(&lists(&games, &[]), &f));
    }

    #[test]
    fn ignored_beats_games_and_everything() {
        let f = facts("indie.exe", "c:\\steamapps\\common\\indie.exe");
        let both = vec!["indie.exe".to_string()];
        assert!(!is_game(&lists(&both, &both), &f));
        assert!(!is_game(&lists(&[], &both), &f));
    }

    #[test]
    fn never_list_covers_browsers_players_shell_and_private_apps() {
        for exe in [
            "chrome.exe",
            "vlc.exe",
            "explorer.exe",
            "code.exe",
            "zoom.exe",
            "1password.exe",
            "bitwarden.exe",
            "keepassxc.exe",
            "signal.exe",
            "telegram.exe",
            "claude.exe",
            "vesktop.exe",
            "protonpass.exe",
        ] {
            let f = gfx(facts(exe, "c:\\steamapps\\common\\y\\y.exe"));
            assert!(!game(&f), "{exe}");
        }
        let mut f = facts("x.exe", "c:\\steamapps\\common\\x.exe");
        f.class = "WorkerW".into();
        assert!(!game(&f));
    }

    #[test]
    fn explicit_games_entry_beats_the_never_list() {
        let games = vec!["claude.exe".to_string(), "chrome.exe".to_string()];
        let mut f = facts("claude.exe", "c:\\apps\\claude.exe");
        f.caption = true;
        f.window = Rect {
            left: 0,
            top: 0,
            right: 10,
            bottom: 10,
        };
        assert!(is_game(&lists(&games, &[]), &f));
        f.exe = "chrome.exe".into();
        assert!(is_game(&lists(&games, &[]), &f));
    }

    #[test]
    fn config_games_cannot_force_our_own_processes() {
        let games = vec!["clipper.exe".to_string()];
        let f = facts("clipper.exe", "");
        assert!(!is_game(&lists(&games, &[]), &f));
        let mut g = facts("whatever.exe", "");
        g.pid = 99;
        assert!(!is_game(&lists(&["whatever.exe".to_string()], &[]), &g));
    }

    #[test]
    fn active_session_is_blocked_once_exe_is_ignored() {
        let ignored = vec!["game.exe".to_string()];
        assert!(session_blocked(&ignored, false, "GAME.exe"));
        assert!(!session_blocked(&ignored, false, "other.exe"));
        assert!(!session_blocked(&[], false, "game.exe"));
        assert!(!session_blocked(&ignored, true, "game.exe"));
    }

    #[test]
    fn record_all_ignores_lists_and_heuristics_but_not_ourselves_or_the_desktop() {
        let ignored = vec!["chrome.exe".to_string()];
        let mut l = lists(&[], &ignored);
        l.record_all = true;
        let mut f = facts("chrome.exe", "c:\\program files\\chrome.exe");
        f.caption = true;
        f.window = Rect {
            left: 0,
            top: 0,
            right: 10,
            bottom: 10,
        };
        assert!(is_game(&l, &f));
        assert!(!wants_modules(&l, &f));
        f.exe = "clipper.exe".into();
        assert!(!is_game(&l, &f));
        let mut desktop = facts("explorer.exe", "");
        desktop.class = "Progman".into();
        assert!(!is_game(&l, &desktop));
    }

    #[test]
    fn scan_is_skipped_when_the_path_already_decides() {
        let l = lists(&[], &[]);
        assert!(!wants_modules(
            &l,
            &facts("a.exe", "c:\\steamapps\\common\\a.exe")
        ));
        assert!(wants_modules(&l, &facts("a.exe", "c:\\stuff\\a.exe")));
    }
}
