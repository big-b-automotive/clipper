//! Clip identity, listing and sidecar updates. The frontend only ever names a clip by
//! `(game_id, id)`; every lookup goes through a library scan so JS can never reach a path.

use anyhow::{Context, Result, bail};
use clipper_core::{
    library::{self, Clip, ClipMeta, Review},
    paths,
    status::{PendingClip, Status},
    types::Reason,
};
use serde::Serialize;
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
};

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
    pub auto_kept: bool,
    pub bytes: u64,
}

/// A clip the recorder has announced but not finished.
#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct PendingDto {
    #[serde(flatten)]
    pub clip: PendingClip,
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
    pub pending: Vec<PendingDto>,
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
            auto_kept: c.meta.auto_kept,
            bytes: c.bytes,
        }
    }
}

/// Clips pending deletion are hidden so the UI looks instant while undo is still possible.
///
/// `status` must be read before calling: the recorder writes a clip before taking it off the
/// pending list, so that order can show a clip twice (filtered here) but never lose it.
pub fn listing(
    root: &Path,
    meta_root: &Path,
    status: Option<Status>,
    hidden: &HashSet<ClipKey>,
    cap_gb: f32,
) -> Listing {
    let all = library::scan(root, meta_root);
    let pending = status
        .map(|s| s.pending)
        .unwrap_or_default()
        .into_iter()
        .filter(|p| find_in(&all, &p.game_id, &p.id).is_none())
        .map(|clip| PendingDto {
            has_thumb: pending_thumbnail(&clip.id).is_some_and(|p| p.is_file()),
            clip,
        })
        .collect();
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
        pending,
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

pub fn find(root: &Path, meta_root: &Path, game_id: &str, id: &str) -> Option<Clip> {
    find_in(&library::scan(root, meta_root), game_id, id)
}

/// The id may come from the page, so anything that is not a plain clip id is refused.
pub fn pending_thumbnail(id: &str) -> Option<PathBuf> {
    let ok = !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit() || b == b'-');
    ok.then(|| paths::pending_dir().join(format!("{id}.jpg")))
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

/// After a trim (or its undo) the sidecar must say how long the file is.
pub fn set_duration(clip: &Clip, duration_s: f32) -> Result<()> {
    update_sidecar(clip, |m| m.duration_s = duration_s)?;
    Ok(())
}

/// Does deleting this clip tell the learner "not interesting"? Yes when the user never
/// judged it: unreviewed, or kept only by the keep-everything setting. A clip the user
/// kept on purpose says nothing.
pub fn delete_is_negative(meta: &ClipMeta) -> bool {
    meta.review == Review::Unreviewed || meta.auto_kept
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
            auto_kept: false,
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
        assert!(find(d.path(), d.path(), "a", "1").is_some());
        assert!(find(d.path(), d.path(), "a", "..\\1").is_none());
        assert!(find(d.path(), d.path(), "b", "1").is_none());
        assert!(find(d.path(), d.path(), "a", "2").is_none());
    }

    #[test]
    fn listing_hides_pending_and_counts() {
        let d = tempfile::tempdir().unwrap();
        write_clip(d.path(), &meta("a", "1", 10, Review::Unreviewed), 100);
        write_clip(d.path(), &meta("b", "2", 20, Review::Kept), 100);
        let mut hidden = HashSet::new();
        hidden.insert(("a".to_string(), "1".to_string()));
        let l = listing(d.path(), d.path(), None, &hidden, 1.0);
        assert_eq!(l.clips.len(), 1);
        assert_eq!(l.games.len(), 1);
        assert_eq!(l.unreviewed, 0);
        assert!(l.used_bytes >= 200);
        assert_eq!(l.cap_bytes, 1 << 30);
    }

    #[test]
    fn pending_clips_show_until_the_real_one_exists() {
        let d = tempfile::tempdir().unwrap();
        write_clip(d.path(), &meta("a", "1", 10, Review::Unreviewed), 4);
        let p = |id: &str| PendingClip {
            id: id.into(),
            game_id: "a".into(),
            ..Default::default()
        };
        let status = Status {
            pending: vec![p("1"), p("2")],
            ..Default::default()
        };
        let l = listing(d.path(), d.path(), Some(status), &HashSet::new(), 1.0);
        let ids: Vec<_> = l.pending.iter().map(|p| p.clip.id.as_str()).collect();
        assert_eq!(ids, ["2"]);
        assert!(pending_thumbnail("../x").is_none() && pending_thumbnail("").is_none());
    }

    #[test]
    fn only_unjudged_clips_teach_on_delete() {
        use clipper_core::learning::Learned;
        let mut m = meta("a", "1", 1, Review::Unreviewed);
        assert!(delete_is_negative(&m));
        m.review = Review::Kept;
        assert!(!delete_is_negative(&m), "kept on purpose");
        m.auto_kept = true;
        assert!(delete_is_negative(&m), "kept by the setting");
        let mut l = Learned::default();
        l.feedback(&m, !delete_is_negative(&m));
        assert!(l.weights("a").mic < 1.0);
    }

    #[test]
    fn set_duration_rewrites_the_sidecar() {
        let d = tempfile::tempdir().unwrap();
        write_clip(d.path(), &meta("a", "1", 10, Review::Kept), 4);
        let clip = find(d.path(), d.path(), "a", "1").unwrap();
        set_duration(&clip, 3.5).unwrap();
        assert_eq!(
            find(d.path(), d.path(), "a", "1").unwrap().meta.duration_s,
            3.5
        );
    }

    #[test]
    fn keep_and_rename_update_sidecar() {
        let d = tempfile::tempdir().unwrap();
        write_clip(d.path(), &meta("a", "1", 10, Review::Unreviewed), 4);
        let clip = find(d.path(), d.path(), "a", "1").unwrap();
        let before = mark_kept(&clip).unwrap();
        assert_eq!(before.review, Review::Unreviewed);
        set_title(&clip, "  Ace on B \u{7} ").unwrap();
        let again = find(d.path(), d.path(), "a", "1").unwrap();
        assert_eq!(again.meta.review, Review::Kept);
        assert_eq!(again.meta.title.as_deref(), Some("Ace on B"));
        // Second keep reports it was already kept, so no double feedback.
        assert_eq!(mark_kept(&again).unwrap().review, Review::Kept);
        set_title(&again, "   ").unwrap();
        assert_eq!(find(d.path(), d.path(), "a", "1").unwrap().meta.title, None);
    }
}
