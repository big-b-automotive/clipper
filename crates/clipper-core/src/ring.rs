use std::{path::PathBuf, sync::Arc};

#[derive(Clone, Debug)]
pub struct Chunk {
    /// Start time.
    pub t: i64,
    /// Video keyframe. Always true for audio.
    pub key: bool,
    pub data: Arc<[u8]>,
}

/// Time-ordered buffer. The newest `RAM_US` stays in memory; anything older,
/// up to the retention, is in a temp file that is deleted on drop.
pub struct SpillRing {}

pub const RAM_US: i64 = 60 * crate::types::SECOND;
pub const MAX_RETENTION_US: i64 = 180 * crate::types::SECOND;

impl SpillRing {
    /// `spill_dir` is only touched if retention exceeds `RAM_US`.
    pub fn new(_spill_dir: PathBuf) -> Self {
        todo!()
    }
    /// Clamped to RAM_US..=MAX_RETENTION_US.
    pub fn set_retention(&mut self, _us: i64) {
        todo!()
    }
    pub fn push(&mut self, _chunk: Chunk) {
        todo!()
    }
    /// Chunks covering start..=end, beginning at the last keyframe at or before `start`
    /// (or the earliest keyframe available).
    pub fn snapshot(&self, _start: i64, _end: i64) -> std::io::Result<Vec<Chunk>> {
        todo!()
    }
    pub fn clear(&mut self) {
        todo!()
    }
}
