use crate::{detector::Triggers, types::PhraseRole};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// 0 = only the best, 1 = catch everything.
    pub sensitivity: f32,
    /// Master switch for clips nobody pressed a key for; the `clip_*` switches sit under it.
    pub auto_clip: bool,
    /// Clip on the user's own reactions.
    pub clip_mic: bool,
    /// Clip on friends' reactions in voice chat.
    pub clip_chat: bool,
    /// Clip on sudden game sound.
    pub clip_game: bool,
    /// Act on spoken phrases.
    pub clip_phrases: bool,
    pub record_mic: bool,
    /// Endpoint id of the microphone to use. Empty = whatever Windows has as the default.
    pub mic_device: String,
    pub record_chat: bool,
    pub toast: bool,
    pub sound: bool,
    /// 0 = no limit. Past it, the oldest clips nobody watched go to the Recycle Bin first.
    pub library_cap_gb: f32,
    /// Where clips are saved. Empty = Videos\Clipper. Clips already saved stay where they were.
    pub clips_dir: String,
    pub developer_mode: bool,
    /// The window asks GitHub about once a day whether a newer version exists.
    pub check_updates: bool,
    /// When recording is on.
    pub record_when: RecordWhen,
    /// What is captured for each `record_when`, remembered separately so switching back
    /// restores the choice made for that mode.
    pub capture_focused: CaptureWhat,
    pub capture_running: CaptureWhat,
    pub capture_always: CaptureWhat,
    /// Which screen "desktop" capture records, by `clipper_win::screens::Screen::id`.
    /// Empty: the screen the game is on, else the main one.
    pub capture_screen: String,
    pub save_hotkey: Hotkey,
    pub mark_hotkey: Hotkey,
    pub phrases: Vec<Phrase>,
    /// Lowercase executable names always treated as voice chat.
    pub chat_apps: Vec<String>,
    /// Lowercase executable names always treated as games.
    pub games: Vec<String>,
    /// Lowercase executable names never recorded.
    pub ignored: Vec<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecordWhen {
    /// Only while a game is the program in front.
    GameFocused,
    /// From the moment a game is seen until it exits, even when another window is in front.
    #[default]
    GameRunning,
    /// Whatever happens, no game needed.
    Always,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CaptureWhat {
    #[default]
    Window,
    Desktop,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hotkey {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    /// Windows virtual-key code.
    pub vk: u16,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Phrase {
    pub text: String,
    pub role: PhraseRole,
}

impl Default for Config {
    fn default() -> Self {
        let phrase = |text: &str, role| Phrase {
            text: text.into(),
            role,
        };
        Self {
            sensitivity: 0.5,
            auto_clip: true,
            clip_mic: true,
            clip_chat: true,
            clip_game: true,
            clip_phrases: true,
            record_mic: true,
            record_chat: true,
            toast: true,
            sound: true,
            library_cap_gb: 0.0,
            mic_device: String::new(),
            clips_dir: String::new(),
            developer_mode: false,
            check_updates: true,
            record_when: RecordWhen::GameRunning,
            capture_focused: CaptureWhat::Window,
            capture_running: CaptureWhat::Window,
            capture_always: CaptureWhat::Desktop,
            capture_screen: String::new(),
            // Alt+F9/F10 and Alt+Shift+F10 belong to NVIDIA's recorder.
            save_hotkey: Hotkey {
                ctrl: true,
                alt: false,
                shift: true,
                vk: 0x79,
            },
            mark_hotkey: Hotkey {
                ctrl: true,
                alt: false,
                shift: true,
                vk: 0x78,
            },
            phrases: vec![
                phrase("clutch", PhraseRole::HeadsUp),
                phrase("clip that", PhraseRole::ClipIt),
            ],
            chat_apps: [
                "discord.exe",
                "discordptb.exe",
                "discordcanary.exe",
                "ts3client_win64.exe",
                "teamspeak.exe",
                "mumble.exe",
            ]
            .map(String::from)
            .to_vec(),
            games: vec![],
            ignored: vec![],
        }
    }
}

impl Config {
    /// What to capture under the current `record_when`.
    pub fn capture(&self) -> CaptureWhat {
        match self.record_when {
            RecordWhen::GameFocused => self.capture_focused,
            RecordWhen::GameRunning => self.capture_running,
            RecordWhen::Always => self.capture_always,
        }
    }
    /// What the detector may clip on, with the master switch applied.
    pub fn triggers(&self) -> Triggers {
        let on = self.auto_clip;
        Triggers {
            mic: on && self.clip_mic,
            chat: on && self.clip_chat,
            game: on && self.clip_game,
            phrases: on && self.clip_phrases,
        }
    }

    /// Defaults if missing or malformed.
    pub fn load() -> Self {
        crate::paths::read_json(&crate::paths::config_file())
            .and_then(Self::from_json)
            .unwrap_or_default()
    }

    fn from_json(json: serde_json::Value) -> Option<Self> {
        let before_triggers = json.get("clip_phrases").is_none();
        // `expire_days` marks a config from when clips waited for approval. Its 10 GB limit was
        // the default rather than a choice, and there is no longer a default limit.
        let before_viewing = json.get("expire_days").is_some();
        let mut c: Self = serde_json::from_value(json).ok()?;
        if before_viewing && c.library_cap_gb == 10.0 {
            c.library_cap_gb = 0.0;
        }
        // Switching automatic clips off used to leave a spoken "clip that" working. Keep it
        // that way: the same choice is now "only phrases".
        if before_triggers && !c.auto_clip {
            c.auto_clip = true;
            (c.clip_mic, c.clip_chat, c.clip_game) = (false, false, false);
        }
        Some(c)
    }
    pub fn save(&self) -> anyhow::Result<()> {
        crate::paths::write_json(&crate::paths::config_file(), self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_old_default_size_limit_is_dropped_but_a_chosen_one_stays() {
        let cap = |j| Config::from_json(j).unwrap().library_cap_gb;
        assert_eq!(cap(json!({"expire_days": 7, "library_cap_gb": 10.0})), 0.0);
        assert_eq!(cap(json!({"expire_days": 7, "library_cap_gb": 25.0})), 25.0);
        // Chosen after approval went away.
        assert_eq!(cap(json!({"library_cap_gb": 10.0})), 10.0);
        assert_eq!(cap(json!({})), 0.0);
    }

    #[test]
    fn old_configs_with_automatic_clips_off_keep_phrases_working() {
        let c = Config::from_json(json!({"auto_clip": false})).unwrap();
        let t = c.triggers();
        assert!(t.phrases && !t.mic && !t.chat && !t.game);
        // Once the switches exist, off means off.
        let c = Config::from_json(json!({"auto_clip": false, "clip_phrases": true})).unwrap();
        assert!(!c.triggers().phrases);
        let c = Config::from_json(json!({"auto_clip": true})).unwrap();
        assert_eq!(c.triggers(), Config::default().triggers());
    }
}
