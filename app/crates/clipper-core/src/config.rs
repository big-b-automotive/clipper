use crate::types::PhraseRole;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// 0 = only the best, 1 = catch everything.
    pub sensitivity: f32,
    pub auto_clip: bool,
    pub record_mic: bool,
    pub record_chat: bool,
    pub toast: bool,
    pub sound: bool,
    pub library_cap_gb: f32,
    pub expire_days: u32,
    pub developer_mode: bool,
    /// Save new clips as kept, without a review. Gives the learner no signal.
    pub auto_keep: bool,
    /// The window asks GitHub about once a day whether a newer version exists.
    pub check_updates: bool,
    /// When recording is on.
    pub record_when: RecordWhen,
    /// What is captured for each `record_when`, remembered separately so switching back
    /// restores the choice made for that mode.
    pub capture_focused: CaptureWhat,
    pub capture_running: CaptureWhat,
    pub capture_always: CaptureWhat,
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
            record_mic: true,
            record_chat: true,
            toast: true,
            sound: true,
            library_cap_gb: 10.0,
            expire_days: 7,
            developer_mode: false,
            auto_keep: false,
            check_updates: true,
            record_when: RecordWhen::GameRunning,
            capture_focused: CaptureWhat::Window,
            capture_running: CaptureWhat::Window,
            capture_always: CaptureWhat::Desktop,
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
    /// Defaults if missing or malformed.
    pub fn load() -> Self {
        crate::paths::read_json(&crate::paths::config_file()).unwrap_or_default()
    }
    pub fn save(&self) -> anyhow::Result<()> {
        crate::paths::write_json(&crate::paths::config_file(), self)
    }
}
