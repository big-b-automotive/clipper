use crate::types::*;

/// Multipliers learned for one game, each within 0.5-1.5.
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Weights {
    pub mic: f32,
    pub chat: f32,
    pub game_audio: f32,
    pub visual: f32,
    pub phrase: f32,
}

impl Default for Weights {
    fn default() -> Self {
        Self {
            mic: 1.0,
            chat: 1.0,
            game_audio: 1.0,
            visual: 1.0,
            phrase: 1.0,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    /// Keep this many microseconds buffered (arming raises it, expiry restores 60 s).
    SetRetention(i64),
    /// A moment was confirmed; show the toast now. The matching `Save` follows.
    Detected { score: f32 },
    /// Cut this clip now. `end` is never in the future.
    Save(ClipRequest),
}

/// See docs/DETECTION.md. Pure: time comes only from its inputs.
pub struct Detector {}

impl Detector {
    pub fn new(_sensitivity: f32, _weights: Weights) -> Self {
        todo!()
    }
    /// Apply changed settings without losing state.
    pub fn configure(&mut self, _sensitivity: f32, _weights: Weights) {
        todo!()
    }
    pub fn push_frame(&mut self, _frame: &FeatureFrame) -> Vec<Action> {
        todo!()
    }
    pub fn push_phrase(&mut self, _hit: &PhraseHit) -> Vec<Action> {
        todo!()
    }
    /// The save hotkey: clips the last 30 s immediately.
    pub fn push_hotkey(&mut self, _t: i64) -> Vec<Action> {
        todo!()
    }
    /// Session is ending or pausing: resolve anything pending.
    pub fn flush(&mut self, _t: i64) -> Vec<Action> {
        todo!()
    }
}
