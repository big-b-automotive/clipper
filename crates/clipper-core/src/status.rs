use serde::{Deserialize, Serialize};

/// Written by the recorder every 2 s. Stale after 6 s means it is not running.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Status {
    pub updated_unix: u64,
    /// Display name of the game being recorded.
    pub recording: Option<String>,
    pub paused: bool,
    /// Human-readable problem, such as a missing FFmpeg or microphone.
    pub problem: Option<String>,
    pub phrases_active: bool,
}
