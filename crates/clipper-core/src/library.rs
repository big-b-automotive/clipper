use crate::{config::Config, types::Reason};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Review {
    #[default]
    Unreviewed,
    Kept,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ClipMeta {
    /// Sortable and filename-safe, e.g. `20261210-213005-123`.
    pub id: String,
    /// Stable filename-safe id: the sanitized executable stem, lowercase.
    pub game_id: String,
    pub game_name: String,
    pub created_unix: u64,
    pub duration_s: f32,
    pub score: f32,
    pub reasons: Vec<Reason>,
    #[serde(default)]
    pub review: Review,
    #[serde(default)]
    pub title: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Clip {
    pub meta: ClipMeta,
    pub dir: PathBuf,
    pub bytes: u64,
}

impl Clip {
    pub fn video(&self) -> PathBuf {
        self.dir.join(format!("{}.mp4", self.meta.id))
    }
    pub fn thumbnail(&self) -> PathBuf {
        self.dir.join(format!("{}.jpg", self.meta.id))
    }
    pub fn sidecar(&self) -> PathBuf {
        self.dir.join(format!("{}.json", self.meta.id))
    }
}

/// All complete clips under `root`, newest first. Skips anything malformed.
pub fn scan(_root: &Path) -> Vec<Clip> {
    todo!()
}

/// Unreviewed clips to remove under the expiry and size rules. Pure; never returns kept clips.
pub fn plan_cleanup(_clips: &[Clip], _config: &Config, _now_unix: u64) -> Vec<Clip> {
    todo!()
}

/// Permanently remove a clip's files. Cleanup only; user deletes go to the Recycle Bin.
pub fn remove(_clip: &Clip) -> std::io::Result<()> {
    todo!()
}
