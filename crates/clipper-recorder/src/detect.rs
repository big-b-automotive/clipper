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
}

pub struct Lists<'a> {
    pub games: &'a [String],
    pub ignored: &'a [String],
    pub own_pid: u32,
}

const OWN: &[&str] = &["clipper-recorder.exe", "clipper-app.exe"];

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
];

const NEVER_CLASSES: &[&str] = &["progman", "workerw", "shell_traywnd", "shell_secondarytraywnd"];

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
    "\\games\\",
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

pub fn in_game_dir(path: &str) -> bool {
    GAME_DIRS.iter().any(|d| path.contains(d))
}

pub fn has_gfx_module(modules: &[String]) -> bool {
    modules.iter().any(|m| GFX_MODULES.contains(&m.as_str()))
}

pub fn covers_monitor(f: &Facts) -> bool {
    f.window.covers(&f.monitor)
}

/// Whether the module list could change the decision, so it is worth scanning for.
pub fn wants_modules(l: &Lists, f: &Facts) -> bool {
    !f.exe.is_empty()
        && !is_own(&f.exe, f.pid, l.own_pid)
        && !l.ignored.iter().any(|e| e.eq_ignore_ascii_case(&f.exe))
        && !l.games.iter().any(|e| e.eq_ignore_ascii_case(&f.exe))
        && !NEVER.contains(&f.exe.as_str())
        && !NEVER_CLASSES.contains(&f.class.to_lowercase().as_str())
        && covers_monitor(f)
        && !in_game_dir(&f.path)
}

/// Whether this foreground window should be recorded.
pub fn is_game(l: &Lists, f: &Facts) -> bool {
    if f.exe.is_empty() || is_own(&f.exe, f.pid, l.own_pid) {
        return false;
    }
    if l.ignored.iter().any(|e| e.eq_ignore_ascii_case(&f.exe)) {
        return false;
    }
    if l.games.iter().any(|e| e.eq_ignore_ascii_case(&f.exe)) {
        return true;
    }
    if NEVER.contains(&f.exe.as_str()) || NEVER_CLASSES.contains(&f.class.to_lowercase().as_str()) {
        return false;
    }
    if !covers_monitor(f) {
        return false;
    }
    // A failed module scan says nothing about the game, so the path alone can qualify it.
    let gfx = f.modules.as_deref().is_some_and(has_gfx_module);
    gfx || in_game_dir(&f.path)
}

/// Lowercase, filename-safe id from an executable stem.
pub fn game_id(stem: &str) -> String {
    let id: String = stem
        .trim()
        .to_lowercase()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .take(64)
        .collect();
    if id.chars().all(|c| c == '_') {
        "game".into()
    } else {
        id
    }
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
        }
    }

    fn lists<'a>(games: &'a [String], ignored: &'a [String]) -> Lists<'a> {
        Lists {
            games,
            ignored,
            own_pid: 99,
        }
    }

    #[test]
    fn fullscreen_in_library_path_is_a_game_even_if_modules_fail() {
        let mut f = facts("hades.exe", "c:\\program files (x86)\\steam\\steamapps\\common\\hades\\hades.exe");
        f.modules = None;
        assert!(is_game(&lists(&[], &[]), &f));
    }

    #[test]
    fn graphics_module_qualifies_without_known_path() {
        let mut f = facts("indie.exe", "d:\\stuff\\indie.exe");
        assert!(!is_game(&lists(&[], &[]), &f));
        f.modules = Some(vec!["d3d11.dll".into()]);
        assert!(is_game(&lists(&[], &[]), &f));
    }

    #[test]
    fn windowed_is_not_a_game_unless_configured() {
        let mut f = facts("indie.exe", "c:\\games\\indie.exe");
        f.window = Rect {
            left: 100,
            top: 100,
            right: 900,
            bottom: 700,
        };
        assert!(!is_game(&lists(&[], &[]), &f));
        let games = vec!["indie.exe".to_string()];
        assert!(is_game(&lists(&games, &[]), &f));
    }

    #[test]
    fn ignored_beats_games_and_everything() {
        let f = facts("indie.exe", "c:\\games\\indie.exe");
        let both = vec!["indie.exe".to_string()];
        assert!(!is_game(&lists(&both, &both), &f));
    }

    #[test]
    fn browsers_players_and_shell_are_never_games() {
        for exe in ["chrome.exe", "vlc.exe", "explorer.exe", "code.exe", "zoom.exe"] {
            let mut f = facts(exe, "c:\\games\\x\\y.exe");
            f.modules = Some(vec!["d3d11.dll".into()]);
            assert!(!is_game(&lists(&[], &[]), &f), "{exe}");
        }
        let mut f = facts("x.exe", "c:\\games\\x.exe");
        f.class = "WorkerW".into();
        assert!(!is_game(&lists(&[], &[]), &f));
    }

    #[test]
    fn config_games_cannot_force_our_own_processes() {
        let games = vec!["clipper-app.exe".to_string()];
        let f = facts("clipper-app.exe", "");
        assert!(!is_game(&lists(&games, &[]), &f));
        let mut g = facts("whatever.exe", "");
        g.pid = 99;
        assert!(!is_game(&lists(&["whatever.exe".to_string()], &[]), &g));
    }

    #[test]
    fn ids_are_sanitized() {
        assert_eq!(game_id("Hades II"), "hades_ii");
        assert_eq!(game_id("..."), "game");
        assert_eq!(game_id("a/b\\c"), "a_b_c");
        assert_eq!(game_id("VALORANT-Win64-Shipping"), "valorant-win64-shipping");
    }
}
