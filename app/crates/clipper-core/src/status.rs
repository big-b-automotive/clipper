use serde::{Deserialize, Serialize};

/// Written by the recorder every 2 s. Stale after 6 s means it is not running.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Status {
    pub updated_unix: u64,
    /// Display name of the game being recorded.
    pub recording: Option<String>,
    /// `game_id` of `recording`.
    pub recording_id: Option<String>,
    pub paused: bool,
    /// Human-readable problem, such as a missing FFmpeg or microphone.
    pub problem: Option<String>,
    pub phrases_active: bool,
    /// The microphone is switched on but cannot be used (unplugged, or the chosen one is gone).
    /// Recording carries on without it, so this is not a `problem`.
    pub mic_missing: bool,
    /// A detected game that is still running but not focused, so not recorded right now.
    pub background: Option<String>,
    /// `game_id` of `background`.
    pub background_id: Option<String>,
    /// Clips that were triggered but are not files yet.
    pub pending: Vec<PendingClip>,
}

/// Shares its `id` with the clip it turns into.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct PendingClip {
    pub id: String,
    pub game_id: String,
    pub game_name: String,
    pub created_unix: u64,
    /// False while the tail is still being recorded.
    pub saving: bool,
}
