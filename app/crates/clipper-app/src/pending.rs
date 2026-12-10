//! Deferred deletes: the clip is hidden at once, the files go to the Recycle Bin only
//! after a grace period (or on exit), so "Undo" never has to restore anything.

use crate::clips::ClipKey;
use clipper_core::library::Clip;
use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

pub const GRACE: Duration = Duration::from_secs(5);

#[derive(Clone, Debug)]
pub struct Pending {
    pub clip: Clip,
    deadline: Instant,
    committing: bool,
}

#[derive(Default)]
pub struct PendingDeletes {
    map: HashMap<ClipKey, Pending>,
}

fn key(c: &Clip) -> ClipKey {
    (c.meta.game_id.clone(), c.meta.id.clone())
}

impl PendingDeletes {
    pub fn add(&mut self, clip: Clip, now: Instant) {
        self.map.insert(
            key(&clip),
            Pending {
                clip,
                deadline: now + GRACE,
                committing: false,
            },
        );
    }

    /// False once the commit has started: the files may already be gone.
    pub fn undo(&mut self, k: &ClipKey) -> bool {
        match self.map.get(k) {
            Some(p) if !p.committing => {
                self.map.remove(k);
                true
            }
            _ => false,
        }
    }

    pub fn hidden(&self) -> std::collections::HashSet<ClipKey> {
        self.map.keys().cloned().collect()
    }

    /// Entries stay hidden until `finish`, so a slow Recycle Bin move cannot make a clip flicker back.
    pub fn take_due(&mut self, now: Instant) -> Vec<Clip> {
        self.take(|p| p.deadline <= now)
    }

    pub fn take_all(&mut self) -> Vec<Clip> {
        self.take(|_| true)
    }

    fn take(&mut self, due: impl Fn(&Pending) -> bool) -> Vec<Clip> {
        let mut out = Vec::new();
        for p in self.map.values_mut() {
            if !p.committing && due(p) {
                p.committing = true;
                out.push(p.clip.clone());
            }
        }
        out
    }

    pub fn finish(&mut self, k: &ClipKey) {
        self.map.remove(k);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clips::test_util::meta;
    use clipper_core::library::Review;
    use std::path::PathBuf;

    fn clip(id: &str) -> Clip {
        Clip {
            meta: meta("g", id, 1, Review::Unreviewed),
            dir: PathBuf::new(),
            meta_dir: PathBuf::new(),
            bytes: 1,
        }
    }

    #[test]
    fn due_after_grace_and_hidden_until_finished() {
        let t0 = Instant::now();
        let mut p = PendingDeletes::default();
        p.add(clip("a"), t0);
        assert!(p.take_due(t0 + Duration::from_secs(1)).is_empty());
        let due = p.take_due(t0 + GRACE);
        assert_eq!(due.len(), 1);
        assert_eq!(p.hidden().len(), 1);
        assert!(p.take_due(t0 + GRACE * 2).is_empty());
        p.finish(&("g".into(), "a".into()));
        assert!(p.hidden().is_empty());
    }

    #[test]
    fn undo_works_only_before_commit() {
        let t0 = Instant::now();
        let mut p = PendingDeletes::default();
        p.add(clip("a"), t0);
        p.add(clip("b"), t0);
        assert!(p.undo(&("g".into(), "a".into())));
        assert_eq!(p.take_all().len(), 1);
        assert!(!p.undo(&("g".into(), "b".into())));
        assert!(!p.undo(&("g".into(), "zz".into())));
    }
}
