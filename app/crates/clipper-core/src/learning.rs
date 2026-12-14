use crate::{detector::Weights, library::ClipMeta, types::Reason};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

const MIN: f32 = 0.5;
const MAX: f32 = 1.5;
/// Small enough that one bad evening moves a weight by only a fraction of its range.
const STEP: f32 = 0.05;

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
    pub fn weights(&self, game_id: &str) -> Weights {
        // A hand-edited or corrupt file must not push the detector outside its bounds.
        self.games
            .get(game_id)
            .copied()
            .map_or_else(Weights::default, clamped)
    }
    /// The user watched a clip for the first time, which counts for what caught it.
    pub fn viewed(&mut self, clip: &ClipMeta) {
        self.nudge(clip, STEP);
    }
    /// The user deleted a clip, which counts against what caught it. Watching it first had
    /// counted for it, so that is taken back too.
    pub fn deleted(&mut self, clip: &ClipMeta) {
        self.nudge(clip, if clip.viewed { -2.0 * STEP } else { -STEP });
    }
    /// Ignores hotkey clips: the user asked for those, so they say nothing about the detector.
    fn nudge(&mut self, clip: &ClipMeta, delta: f32) {
        if clip.reasons.contains(&Reason::Hotkey) {
            return;
        }
        let w = self.games.entry(clip.game_id.clone()).or_default();
        for reason in &clip.reasons {
            let slot = match reason {
                Reason::Mic => &mut w.mic,
                Reason::Chat => &mut w.chat,
                Reason::GameAudio => &mut w.game_audio,
                Reason::Visual => &mut w.visual,
                Reason::Phrase => &mut w.phrase,
                Reason::Hotkey => continue,
            };
            *slot = (*slot + delta).clamp(MIN, MAX);
        }
    }
    /// A game's folder (and so its id) changed: carry its weights over, unless the new id
    /// already has some of its own.
    pub fn rename(&mut self, old: &str, new: &str) {
        if old == new || self.games.contains_key(new) {
            return;
        }
        if let Some(w) = self.games.remove(old) {
            self.games.insert(new.to_string(), w);
        }
    }
    /// Forget everything learned.
    pub fn reset(&mut self) {
        self.games.clear();
    }
}

fn clamped(w: Weights) -> Weights {
    let c = |x: f32| {
        if x.is_finite() {
            x.clamp(MIN, MAX)
        } else {
            1.0
        }
    };
    Weights {
        mic: c(w.mic),
        chat: c(w.chat),
        game_audio: c(w.game_audio),
        visual: c(w.visual),
        phrase: c(w.phrase),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clip(reasons: &[Reason]) -> ClipMeta {
        ClipMeta {
            id: "a".into(),
            game_id: "g".into(),
            game_name: "G".into(),
            created_unix: 0,
            duration_s: 20.0,
            score: 0.5,
            reasons: reasons.to_vec(),
            viewed: false,
            title: None,
        }
    }

    #[test]
    fn unknown_game_is_neutral() {
        assert_eq!(Learned::default().weights("x"), Weights::default());
    }

    #[test]
    fn viewing_and_deleting_nudge_only_the_reasons() {
        let mut l = Learned::default();
        l.viewed(&clip(&[Reason::Mic, Reason::Visual]));
        let w = l.weights("g");
        assert!(w.mic > 1.0 && w.visual > 1.0);
        assert_eq!(w.chat, 1.0);
        l.deleted(&clip(&[Reason::Mic]));
        l.deleted(&clip(&[Reason::Mic]));
        assert!(l.weights("g").mic < 1.0);
        assert_eq!(l.weights("other"), Weights::default());
    }

    #[test]
    fn deleting_a_watched_clip_still_counts_against_it() {
        let mut l = Learned::default();
        let mut m = clip(&[Reason::Mic]);
        l.viewed(&m);
        m.viewed = true;
        l.deleted(&m);
        assert!(l.weights("g").mic < 1.0);
    }

    #[test]
    fn weights_stay_bounded() {
        let mut l = Learned::default();
        for _ in 0..100 {
            l.viewed(&clip(&[Reason::Chat]));
            l.deleted(&clip(&[Reason::GameAudio]));
        }
        let w = l.weights("g");
        assert_eq!(w.chat, 1.5);
        assert_eq!(w.game_audio, 0.5);
    }

    #[test]
    fn hotkey_clips_are_not_feedback() {
        let mut l = Learned::default();
        l.deleted(&clip(&[Reason::Hotkey, Reason::Mic]));
        assert!(l.games.is_empty());
    }

    #[test]
    fn rename_moves_weights_but_never_overwrites() {
        let mut l = Learned::default();
        l.viewed(&clip(&[Reason::Mic]));
        l.rename("g", "New Name");
        assert!(l.weights("New Name").mic > 1.0);
        assert_eq!(l.weights("g"), Weights::default());
        // The new id already learned something: keep it.
        l.viewed(&clip(&[Reason::Chat]));
        l.rename("g", "New Name");
        let w = l.weights("New Name");
        assert!(w.mic > 1.0 && w.chat == 1.0);
        l.rename("missing", "x");
        assert!(!l.games.contains_key("x"));
    }

    #[test]
    fn corrupt_weights_are_clamped_and_reset_clears() {
        let mut l = Learned::default();
        l.games.insert(
            "g".into(),
            Weights {
                mic: 99.0,
                chat: f32::NAN,
                ..Weights::default()
            },
        );
        let w = l.weights("g");
        assert_eq!((w.mic, w.chat), (1.5, 1.0));
        l.reset();
        assert!(l.games.is_empty());
    }
}
