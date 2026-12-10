//! Clip identity, listing and sidecar updates. The frontend only ever names a clip by
//! `(game_id, id)`; every lookup goes through a library scan so JS can never reach a path.

use anyhow::{Context, Result, bail};
use clipper_core::{
    library::{self, Clip, ClipMeta, Review},
    paths,
    types::Reason,
};
use serde::Serialize;
use std::{collections::HashSet, path::Path};

pub type ClipKey = (String, String);

#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct ClipDto {
    pub id: String,
    pub game_id: String,
    pub game_name: String,
    pub created_unix: u64,
    pub duration_s: f32,
    pub score: f32,
    pub reasons: Vec<Reason>,
    pub review: Review,
    pub title: Option<String>,
    pub bytes: u64,
    pub has_thumb: bool,
}

#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct GameDto {
    pub id: String,
    pub name: String,
}

#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct Listing {
    pub clips: Vec<ClipDto>,
    pub games: Vec<GameDto>,
    pub used_bytes: u64,
    pub cap_bytes: u64,
    pub unreviewed: usize,
}

impl From<&Clip> for ClipDto {
    fn from(c: &Clip) -> Self {
        Self {
            id: c.meta.id.clone(),
            game_id: c.meta.game_id.clone(),
            game_name: c.meta.game_name.clone(),
            created_unix: c.meta.created_unix,
            duration_s: c.meta.duration_s,
            score: c.meta.score,
            reasons: c.meta.reasons.clone(),
            review: c.meta.review,
            title: c.meta.title.clone(),
            bytes: c.bytes,
            has_thumb: c.thumbnail().is_file(),
        }
    }
}

/// Clips pending deletion are hidden so the UI looks instant while undo is still possible.
pub fn listing(root: &Path, hidden: &HashSet<ClipKey>, cap_gb: f32) -> Listing {
    let all = library::scan(root);
    let visible: Vec<&Clip> = all
        .iter()
        .filter(|c| !hidden.contains(&(c.meta.game_id.clone(), c.meta.id.clone())))
        .collect();
    let mut games: Vec<GameDto> = Vec::new();
    for c in &visible {
        if !games.iter().any(|g| g.id == c.meta.game_id) {
            games.push(GameDto {
                id: c.meta.game_id.clone(),
                name: c.meta.game_name.clone(),
            });
        }
    }
    games.sort_by_key(|g| g.name.to_lowercase());
    let cap_bytes = if cap_gb > 0.0 {
        (f64::from(cap_gb) * (1u64 << 30) as f64) as u64
    } else {
        0
    };
    Listing {
        used_bytes: all.iter().map(|c| c.bytes).sum(),
        unreviewed: visible
            .iter()
            .filter(|c| c.meta.review == Review::Unreviewed)
            .count(),
        clips: visible.iter().map(|c| ClipDto::from(*c)).collect(),
        games,
        cap_bytes,
    }
}

pub fn find_in(clips: &[Clip], game_id: &str, id: &str) -> Option<Clip> {
    clips
        .iter()
        .find(|c| c.meta.game_id == game_id && c.meta.id == id)
        .cloned()
}

pub fn find(root: &Path, game_id: &str, id: &str) -> Option<Clip> {
    find_in(&library::scan(root), game_id, id)
}

/// Re-read the sidecar so a concurrent recorder update is not overwritten with stale data.
fn update_sidecar(clip: &Clip, edit: impl FnOnce(&mut ClipMeta)) -> Result<ClipMeta> {
    let mut meta: ClipMeta =
        paths::read_json(&clip.sidecar()).context("clip metadata is missing or unreadable")?;
    edit(&mut meta);
    paths::write_json(&clip.sidecar(), &meta)?;
    Ok(meta)
}

/// Returns the metadata as it was before, so the caller can decide about learning.
pub fn mark_kept(clip: &Clip) -> Result<ClipMeta> {
    let before: ClipMeta =
        paths::read_json(&clip.sidecar()).context("clip metadata is missing or unreadable")?;
    if before.review != Review::Kept {
        update_sidecar(clip, |m| m.review = Review::Kept)?;
    }
    Ok(before)
}

pub fn clean_title(raw: &str) -> Option<String> {
    let cleaned: String = raw.chars().filter(|c| !c.is_control()).collect();
    let cleaned: String = cleaned.trim().chars().take(80).collect();
    (!cleaned.trim().is_empty()).then_some(cleaned)
}

pub fn set_title(clip: &Clip, raw: &str) -> Result<()> {
    let title = clean_title(raw);
    if raw.len() > 4096 {
        bail!("title is too long");
    }
    update_sidecar(clip, |m| m.title = title)?;
    Ok(())
}

#[cfg(test)]
pub mod test_util {
    use super::*;
    use std::fs;

    pub fn meta(game: &str, id: &str, created: u64, review: Review) -> ClipMeta {
        ClipMeta {
            id: id.into(),
            game_id: game.into(),
            game_name: game.to_uppercase(),
            created_unix: created,
            duration_s: 20.0,
            score: 0.5,
            reasons: vec![Reason::Mic],
            review,
            title: None,
        }
    }

    pub fn write_clip(root: &Path, m: &ClipMeta, size: usize) {
        let dir = root.join(&m.game_id);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(format!("{}.mp4", m.id)), vec![7u8; size]).unwrap();
        fs::write(
            dir.join(format!("{}.json", m.id)),
            serde_json::to_vec(m).unwrap(),
        )
        .unwrap();
    }
}

#[cfg(test)]
mod tests {
    use super::test_util::*;
    use super::*;

    #[test]
    fn find_only_matches_scanned_clips() {
        let d = tempfile::tempdir().unwrap();
        write_clip(d.path(), &meta("a", "1", 10, Review::Unreviewed), 4);
        assert!(find(d.path(), "a", "1").is_some());
        assert!(find(d.path(), "a", "..\\1").is_none());
        assert!(find(d.path(), "b", "1").is_none());
        assert!(find(d.path(), "a", "2").is_none());
    }

    #[test]
    fn listing_hides_pending_and_counts() {
        let d = tempfile::tempdir().unwrap();
        write_clip(d.path(), &meta("a", "1", 10, Review::Unreviewed), 100);
        write_clip(d.path(), &meta("b", "2", 20, Review::Kept), 100);
        let mut hidden = HashSet::new();
        hidden.insert(("a".to_string(), "1".to_string()));
        let l = listing(d.path(), &hidden, 1.0);
        assert_eq!(l.clips.len(), 1);
        assert_eq!(l.games.len(), 1);
        assert_eq!(l.unreviewed, 0);
        assert!(l.used_bytes >= 200);
        assert_eq!(l.cap_bytes, 1 << 30);
    }

    #[test]
    fn keep_and_rename_update_sidecar() {
        let d = tempfile::tempdir().unwrap();
        write_clip(d.path(), &meta("a", "1", 10, Review::Unreviewed), 4);
        let clip = find(d.path(), "a", "1").unwrap();
        let before = mark_kept(&clip).unwrap();
        assert_eq!(before.review, Review::Unreviewed);
        set_title(&clip, "  Ace on B \u{7} ").unwrap();
        let again = find(d.path(), "a", "1").unwrap();
        assert_eq!(again.meta.review, Review::Kept);
        assert_eq!(again.meta.title.as_deref(), Some("Ace on B"));
        // Second keep reports it was already kept, so no double feedback.
        assert_eq!(mark_kept(&again).unwrap().review, Review::Kept);
        set_title(&again, "   ").unwrap();
        assert_eq!(find(d.path(), "a", "1").unwrap().meta.title, None);
    }
}
