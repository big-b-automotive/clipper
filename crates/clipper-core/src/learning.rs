use crate::{detector::Weights, library::ClipMeta};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Learned {
    pub games: BTreeMap<String, Weights>,
}

impl Learned {
    pub fn load() -> Self {
        crate::paths::read_json(&crate::paths::learned_file()).unwrap_or_default()
    }
    pub fn save(&self) -> anyhow::Result<()> {
        crate::paths::write_json(&crate::paths::learned_file(), self)
    }
    pub fn weights(&self, _game_id: &str) -> Weights {
        todo!()
    }
    /// The user kept or deleted an unreviewed clip. Ignores hotkey clips.
    pub fn feedback(&mut self, _clip: &ClipMeta, _kept: bool) {
        todo!()
    }
}
