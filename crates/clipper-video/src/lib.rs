//! Window capture, H.264 encoding and video features. See docs/ARCHITECTURE.md.

use clipper_core::{ring::Chunk, types::VideoFeat};
use std::path::PathBuf;

#[derive(Clone, Debug)]
pub struct VideoConfig {
    /// HWND of the game window.
    pub hwnd: isize,
    pub bitrate: u32,
    pub spill_dir: PathBuf,
}

/// Running capture. Dropping it stops all threads.
pub struct VideoRecorder {}

impl VideoRecorder {
    pub fn start(_config: VideoConfig) -> anyhow::Result<Self> {
        todo!()
    }
    pub fn features(&self) -> VideoFeat {
        todo!()
    }
    pub fn set_retention(&self, _us: i64) {
        todo!()
    }
    /// Annex B chunks, one per frame, starting on a keyframe. The first chunk's `t` is the clip start.
    pub fn snapshot(&self, _start: i64, _end: i64) -> anyhow::Result<Vec<Chunk>> {
        todo!()
    }
    /// Output size has changed, the window closed, or the device was lost: the caller must restart capture.
    pub fn failed(&self) -> Option<String> {
        todo!()
    }
}
