//! Which processes to capture, and as which track. The planning is pure and tested; the
//! session enumeration is a thin layer over WASAPI.

use crate::win::ProcEntry;
use std::collections::{HashMap, HashSet};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Category {
    Game,
    Chat,
    Other,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SessionInfo {
    pub pid: u32,
    pub active: bool,
}

/// One include-tree process-loopback capture.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Target {
    pub root: u32,
    pub category: Category,
}

pub struct PlanInput<'a> {
    pub game_pid: u32,
    pub self_pid: u32,
    pub chat_apps: &'a [String],
    pub record_chat: bool,
}

struct Tree<'a> {
    by_pid: HashMap<u32, &'a ProcEntry>,
}

impl<'a> Tree<'a> {
    fn new(procs: &'a [ProcEntry]) -> Self {
        Self {
            by_pid: procs.iter().map(|p| (p.pid, p)).collect(),
        }
    }

    /// `pid` equals `ancestor` or descends from it. Bounded so a pid-reuse cycle cannot hang.
    fn in_tree(&self, pid: u32, ancestor: u32) -> bool {
        let mut cur = pid;
        for _ in 0..64 {
            if cur == ancestor {
                return true;
            }
            match self.by_pid.get(&cur) {
                Some(p) if p.ppid != 0 && p.ppid != cur => cur = p.ppid,
                _ => return false,
            }
        }
        false
    }

    /// Topmost ancestor with the same executable name: capturing it covers helper children
    /// (browser audio services, Discord's renderer) in one stream.
    fn root_of(&self, pid: u32) -> u32 {
        let Some(me) = self.by_pid.get(&pid) else {
            return pid;
        };
        let mut cur = pid;
        for _ in 0..64 {
            let Some(p) = self.by_pid.get(&cur) else {
                break;
            };
            match self.by_pid.get(&p.ppid) {
                Some(parent) if parent.pid != cur && parent.exe == me.exe => cur = parent.pid,
                _ => break,
            }
        }
        cur
    }
}

pub fn plan(procs: &[ProcEntry], sessions: &[SessionInfo], input: &PlanInput) -> Vec<Target> {
    let tree = Tree::new(procs);
    let mut targets: Vec<Target> = Vec::new();
    if input.game_pid != 0 {
        targets.push(Target {
            root: input.game_pid,
            category: Category::Game,
        });
    }
    let mut seen = HashSet::new();
    for s in sessions {
        if s.pid == 0 || s.pid == input.self_pid || !seen.insert(s.pid) {
            continue;
        }
        let Some(proc_) = tree.by_pid.get(&s.pid) else {
            continue;
        };
        if input.game_pid != 0 && tree.in_tree(s.pid, input.game_pid) {
            continue; // already part of the Game capture
        }
        if tree.in_tree(s.pid, input.self_pid) {
            continue; // our own helpers (ffmpeg, ...)
        }
        let is_chat = input
            .chat_apps
            .iter()
            .any(|c| c.eq_ignore_ascii_case(&proc_.exe));
        let category = if is_chat {
            if !input.record_chat {
                // Never capture it at all: it must not leak into Other either.
                continue;
            }
            Category::Chat
        } else if s.active {
            Category::Other
        } else {
            continue;
        };
        let root = tree.root_of(s.pid);
        // A tree that contains the game (a launcher) or us would double-capture them.
        if (input.game_pid != 0 && tree.in_tree(input.game_pid, root))
            || tree.in_tree(input.self_pid, root)
        {
            continue;
        }
        targets.push(Target { root, category });
    }
    // Chat beats Other when both land on one root; drop trees nested inside other targets.
    targets.sort_by_key(|t| match t.category {
        Category::Game => 0,
        Category::Chat => 1,
        Category::Other => 2,
    });
    let mut kept: Vec<Target> = Vec::new();
    for t in targets {
        if kept.iter().any(|k| tree.in_tree(t.root, k.root)) {
            continue;
        }
        kept.retain(|k| !tree.in_tree(k.root, t.root));
        kept.push(t);
    }
    kept
}

/// Audio sessions on every active render endpoint. COM must be initialised on the thread
/// that creates and uses it.
///
/// Activating a session manager costs milliseconds per endpoint, so the managers are kept
/// and only the (cheap) session lists are re-read on each scan; the endpoint list itself is
/// refreshed every `DEVICE_REFRESH`.
pub struct SessionScanner {
    managers: Vec<wasapi::AudioSessionManager>,
    refreshed: Option<std::time::Instant>,
}

const DEVICE_REFRESH: std::time::Duration = std::time::Duration::from_secs(10);

impl Default for SessionScanner {
    fn default() -> Self {
        Self::new()
    }
}

impl SessionScanner {
    pub fn new() -> Self {
        Self {
            managers: Vec::new(),
            refreshed: None,
        }
    }

    fn refresh_devices(&mut self) {
        use wasapi::Direction;
        self.managers.clear();
        self.refreshed = Some(std::time::Instant::now());
        let Ok(enumerator) = wasapi::DeviceEnumerator::new() else {
            return;
        };
        let Ok(devices) = enumerator.get_device_collection(Direction::Render) else {
            return;
        };
        for dev in (&devices).into_iter().flatten() {
            if let Ok(mgr) = dev.get_iaudiosessionmanager() {
                self.managers.push(mgr);
            }
        }
    }

    pub fn scan(&mut self) -> Vec<SessionInfo> {
        use wasapi::SessionState;
        if self.refreshed.is_none_or(|t| t.elapsed() >= DEVICE_REFRESH) {
            self.refresh_devices();
        }
        let mut out = Vec::new();
        for mgr in &self.managers {
            let Ok(sessions) = mgr.get_audiosessionenumerator() else {
                // The endpoint probably went away; pick up the new list next time.
                self.refreshed = None;
                continue;
            };
            for s in (&sessions).into_iter().flatten() {
                let Ok(pid) = s.get_process_id() else {
                    continue;
                };
                let state = s.get_state().unwrap_or(SessionState::Inactive);
                if state == SessionState::Expired {
                    continue;
                }
                out.push(SessionInfo {
                    pid,
                    active: state == SessionState::Active,
                });
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(pid: u32, ppid: u32, exe: &str) -> ProcEntry {
        ProcEntry {
            pid,
            ppid,
            exe: exe.into(),
        }
    }
    fn s(pid: u32, active: bool) -> SessionInfo {
        SessionInfo { pid, active }
    }
    fn chat() -> Vec<String> {
        vec!["discord.exe".into()]
    }
    fn input(chat: &[String], record_chat: bool) -> PlanInput<'_> {
        PlanInput {
            game_pid: 100,
            self_pid: 1,
            chat_apps: chat,
            record_chat,
        }
    }

    fn table() -> Vec<ProcEntry> {
        vec![
            p(1, 4, "clipper.exe"),
            p(4, 0, "explorer.exe"),
            p(100, 4, "game.exe"),
            p(101, 100, "gamehelper.exe"),
            p(200, 4, "discord.exe"),
            p(201, 200, "discord.exe"),
            p(202, 201, "discord.exe"),
            p(300, 4, "chrome.exe"),
            p(301, 300, "chrome.exe"),
            p(302, 301, "chrome.exe"),
            p(400, 4, "spotify.exe"),
        ]
    }

    #[test]
    fn game_tree_chat_root_other_root() {
        let t = plan(
            &table(),
            &[
                s(101, true),
                s(202, true),
                s(302, true),
                s(400, true),
                s(0, true),
                s(1, true),
            ],
            &input(&chat(), true),
        );
        assert!(t.contains(&Target {
            root: 100,
            category: Category::Game
        }));
        assert!(t.contains(&Target {
            root: 200,
            category: Category::Chat
        }));
        assert!(t.contains(&Target {
            root: 300,
            category: Category::Other
        }));
        assert!(t.contains(&Target {
            root: 400,
            category: Category::Other
        }));
        assert_eq!(t.len(), 4, "{t:?}");
    }

    #[test]
    fn parent_and_child_sessions_capture_once() {
        let t = plan(
            &table(),
            &[s(300, true), s(301, true), s(302, true)],
            &input(&chat(), true),
        );
        assert_eq!(
            t.iter().filter(|t| t.category == Category::Other).count(),
            1
        );
    }

    #[test]
    fn chat_off_means_chat_is_not_captured_anywhere() {
        let t = plan(
            &table(),
            &[s(202, true), s(200, true)],
            &input(&chat(), false),
        );
        assert_eq!(
            t,
            vec![Target {
                root: 100,
                category: Category::Game
            }]
        );
    }

    #[test]
    fn inactive_other_is_ignored_but_inactive_chat_is_kept() {
        let t = plan(
            &table(),
            &[s(400, false), s(200, false)],
            &input(&chat(), true),
        );
        assert!(!t.iter().any(|t| t.root == 400));
        assert!(t.contains(&Target {
            root: 200,
            category: Category::Chat
        }));
    }

    #[test]
    fn launcher_that_is_the_games_ancestor_is_skipped() {
        let mut procs = table();
        procs.push(p(500, 4, "steam.exe"));
        procs[2].ppid = 500; // game launched by steam
        let t = plan(&procs, &[s(500, true), s(4, true)], &input(&chat(), true));
        assert_eq!(
            t,
            vec![Target {
                root: 100,
                category: Category::Game
            }]
        );
    }

    #[test]
    fn own_process_and_children_are_skipped() {
        let mut procs = table();
        procs.push(p(2, 1, "ffmpeg.exe"));
        let t = plan(&procs, &[s(1, true), s(2, true)], &input(&chat(), true));
        assert_eq!(t.len(), 1);
    }

    #[test]
    fn game_with_unknown_pid_still_planned_and_cycles_do_not_hang() {
        let procs = vec![p(10, 11, "a.exe"), p(11, 10, "a.exe")];
        let t = plan(
            &procs,
            &[s(10, true)],
            &PlanInput {
                game_pid: 999,
                self_pid: 1,
                chat_apps: &[],
                record_chat: true,
            },
        );
        assert!(t.contains(&Target {
            root: 999,
            category: Category::Game
        }));
    }

    #[test]
    fn chat_name_match_ignores_case() {
        let procs = vec![p(1, 0, "me.exe"), p(7, 0, "Discord.EXE")];
        let t = plan(
            &procs,
            &[s(7, true)],
            &PlanInput {
                game_pid: 0,
                self_pid: 1,
                chat_apps: &chat(),
                record_chat: true,
            },
        );
        assert_eq!(
            t,
            vec![Target {
                root: 7,
                category: Category::Chat
            }]
        );
    }
}
