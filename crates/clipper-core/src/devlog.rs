use crate::types::*;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// One JSONL line of a developer log.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Entry {
    Session { game_id: String, sensitivity: f32 },
    Frame(FeatureFrame),
    Phrase(PhraseHit),
    Mark { t: i64 },
    Hotkey { t: i64 },
    Clip(ClipRequest),
}

/// Buffered writer; write errors are logged once, never propagated.
pub struct DevLog {}

impl DevLog {
    pub fn create(_game_id: &str, _sensitivity: f32) -> std::io::Result<(Self, PathBuf)> {
        todo!()
    }
    pub fn write(&mut self, _entry: &Entry) {
        todo!()
    }
}
