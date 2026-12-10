//! Per-process audio capture, features and keyword spotting. See docs/ARCHITECTURE.md.

use clipper_core::{
    config::Phrase,
    types::{AudioFeat, PhraseHit, Track},
};
use std::path::PathBuf;

#[derive(Clone, Debug)]
pub struct AudioConfig {
    pub game_pid: u32,
    pub record_mic: bool,
    pub record_chat: bool,
    /// Lowercase executable names.
    pub chat_apps: Vec<String>,
    pub phrases: Vec<Phrase>,
    pub kws_dir: PathBuf,
    pub spill_dir: PathBuf,
}

/// Running capture of all tracks. Dropping it stops all threads.
/// A track that cannot be captured is silent, and reported by `problem`.
pub struct AudioRecorder {}

impl AudioRecorder {
    pub fn start(_config: AudioConfig) -> anyhow::Result<Self> {
        todo!()
    }
    /// Features over the last 250 ms.
    pub fn features(&self, _track: Track) -> AudioFeat {
        todo!()
    }
    /// Phrase hits since the last call.
    pub fn take_phrases(&self) -> Vec<PhraseHit> {
        todo!()
    }
    pub fn set_retention(&self, _us: i64) {
        todo!()
    }
    /// s16le PCM at 48 kHz with `track.channels()`, exactly covering start..end, padded with silence.
    pub fn snapshot(&self, _track: Track, _start: i64, _end: i64) -> anyhow::Result<Vec<u8>> {
        todo!()
    }
    pub fn problem(&self) -> Option<String> {
        todo!()
    }
    pub fn phrases_active(&self) -> bool {
        todo!()
    }
}
