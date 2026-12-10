use serde::{Deserialize, Serialize};

pub const SECOND: i64 = 1_000_000;
pub const SAMPLE_RATE: u32 = 48_000;
pub const VIDEO_FPS: u32 = 60;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Track {
    Game,
    Chat,
    Mic,
    Other,
}

impl Track {
    pub const ALL: [Track; 4] = [Track::Game, Track::Chat, Track::Mic, Track::Other];

    pub fn channels(self) -> u16 {
        match self {
            Track::Game | Track::Other => 2,
            Track::Chat | Track::Mic => 1,
        }
    }
}

/// Audio measurements over one 250 ms window.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct AudioFeat {
    /// RMS level in dBFS, floored at -100.
    pub rms_db: f32,
    /// Positive spectral change, normalized to 0-1.
    pub flux: f32,
    /// Likelihood that this is a human voice, 0-1.
    pub voice: f32,
}

/// Video measurements for the latest sampled frame. All 0-1.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct VideoFeat {
    pub luma: f32,
    /// Mean absolute luma difference from the previous sample.
    pub motion: f32,
    /// Sudden brightness rise.
    pub flash: f32,
    /// Histogram distance from the previous sample.
    pub cut: f32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct FeatureFrame {
    pub t: i64,
    pub focused: bool,
    pub game: AudioFeat,
    pub chat: AudioFeat,
    pub mic: AudioFeat,
    pub video: VideoFeat,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PhraseRole {
    HeadsUp,
    ClipIt,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PhraseHit {
    pub t: i64,
    pub track: Track,
    pub role: PhraseRole,
    pub phrase: String,
}

/// Why a clip exists. Shown to the user and used for learning.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    Hotkey,
    Phrase,
    Mic,
    Chat,
    GameAudio,
    Visual,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ClipRequest {
    pub start: i64,
    pub end: i64,
    /// 0-1. Manual clips are 1.
    pub score: f32,
    /// Sorted, unique, strongest evidence first is not guaranteed.
    pub reasons: Vec<Reason>,
}
