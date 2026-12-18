use std::path::PathBuf;

fn home() -> Option<PathBuf> {
    std::env::var_os("CLIPPER_HOME").map(PathBuf::from)
}

fn env_dir(var: &str) -> PathBuf {
    std::env::var_os(var).map_or_else(std::env::temp_dir, PathBuf::from)
}

pub fn data_dir() -> PathBuf {
    home().map_or_else(|| env_dir("APPDATA").join("Clipper"), |h| h.join("data"))
}

/// The mutex the recorder holds while it runs. One per data folder, so a test run with
/// `CLIPPER_HOME` cannot collide with the real one.
pub fn recorder_mutex() -> String {
    let dir = data_dir().to_string_lossy().to_lowercase();
    let hash = dir.bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3)
    });
    format!("Local\\ClipperRecorder-{hash:016x}")
}

/// Set (auto-reset) by `clipper-recorder --quit`; the recorder waits on it. Derived from the
/// mutex name, so it is per data folder too.
pub fn recorder_quit_event() -> String {
    format!("{}-quit", recorder_mutex())
}

/// Created by the recorder once it has begun to quit, so a window that starts meanwhile can
/// tell that this recorder is not one to rely on.
pub fn recorder_quitting_event() -> String {
    format!("{}-quitting", recorder_mutex())
}

/// The folder chosen under Storage, else the default. Read from the config each time, so the
/// recorder follows a change without a restart.
pub fn clips_dir() -> PathBuf {
    let chosen = crate::config::Config::load().clips_dir;
    if !chosen.is_empty() {
        return PathBuf::from(chosen);
    }
    default_clips_dir()
}

pub fn default_clips_dir() -> PathBuf {
    home().map_or_else(
        || env_dir("USERPROFILE").join("Videos").join("Clipper"),
        |h| h.join("clips"),
    )
}

pub fn config_file() -> PathBuf {
    data_dir().join("config.json")
}
pub fn learned_file() -> PathBuf {
    data_dir().join("learned.json")
}
pub fn status_file() -> PathBuf {
    data_dir().join("status.json")
}
/// One metadata file per clip, `<game_id>/<id>.json`, so the clips folder holds only videos.
pub fn meta_dir() -> PathBuf {
    data_dir().join("clips")
}
/// Preview frames of clips still being saved.
pub fn pending_dir() -> PathBuf {
    data_dir().join("pending")
}
/// Cached program icons as PNG: `game/<game_id>.png` and `app/<lowercase exe>.png`.
pub fn icons_dir() -> PathBuf {
    data_dir().join("icons")
}
pub fn devlog_dir() -> PathBuf {
    data_dir().join("devlogs")
}
/// Where the user may put a keyword model.
pub fn kws_dir() -> PathBuf {
    data_dir().join("models").join("kws")
}

/// A model needs three ONNX parts and a token list directly in the folder. Names are
/// matched like `clipper-audio` does when it loads one.
pub fn holds_kws_model(dir: &std::path::Path) -> bool {
    let names: Vec<String> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.metadata().is_ok_and(|m| m.is_file() && m.len() > 0))
        .map(|e| e.file_name().to_string_lossy().to_lowercase())
        .collect();
    let part = |kind: &str| {
        names
            .iter()
            .any(|n| n.starts_with(kind) && n.ends_with(".onnx"))
    };
    names.iter().any(|n| n == "tokens.txt")
        && ["encoder", "decoder", "joiner"].into_iter().all(part)
}

/// The folder the voice model is loaded from: the user's own first, then the one shipped
/// beside the programs. With neither present it is the user's, which is where to put one.
/// The recorder and the window both ask this, so they always agree.
pub fn kws_model_dir() -> PathBuf {
    kws_model_dir_for(std::env::current_exe().ok().as_deref())
}

pub fn kws_model_dir_for(exe: Option<&std::path::Path>) -> PathBuf {
    let user = kws_dir();
    if holds_kws_model(&user) {
        return user;
    }
    let shipped = exe
        .and_then(|e| e.parent())
        .map(|d| d.join("models").join("kws"));
    match shipped {
        Some(d) if holds_kws_model(&d) => d,
        _ => user,
    }
}
pub fn spill_dir() -> PathBuf {
    std::env::temp_dir().join("Clipper")
}

/// Write via a temp file and rename, so readers never see a partial file.
pub fn write_json<T: serde::Serialize>(path: &std::path::Path, value: &T) -> anyhow::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_vec_pretty(value)?)?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

/// `None` if missing or malformed.
pub fn read_json<T: serde::de::DeserializeOwned>(path: &std::path::Path) -> Option<T> {
    serde_json::from_slice(&std::fs::read(path).ok()?).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn model(dir: &std::path::Path) {
        fs::create_dir_all(dir).unwrap();
        for f in [
            "tokens.txt",
            "encoder-x.onnx",
            "decoder-x.onnx",
            "joiner-x.onnx",
        ] {
            fs::write(dir.join(f), b"x").unwrap();
        }
    }

    #[test]
    fn model_needs_every_part_and_no_empty_files() {
        let d = tempfile::tempdir().unwrap();
        assert!(!holds_kws_model(d.path()));
        model(d.path());
        assert!(holds_kws_model(d.path()));
        fs::write(d.path().join("tokens.txt"), b"").unwrap();
        assert!(
            !holds_kws_model(d.path()),
            "an empty file is a failed download"
        );
        model(d.path());
        fs::remove_file(d.path().join("Joiner-x.onnx")).unwrap();
        assert!(!holds_kws_model(d.path()));
        assert!(!holds_kws_model(&d.path().join("missing")));
        // Nested does not count.
        let n = tempfile::tempdir().unwrap();
        model(&n.path().join("inner"));
        assert!(!holds_kws_model(n.path()));
    }

    /// One test owns `CLIPPER_HOME`: it is process-wide.
    #[test]
    fn the_users_model_wins_then_the_shipped_one() {
        let home = tempfile::tempdir().unwrap();
        let app = tempfile::tempdir().unwrap();
        // SAFETY: no other test in this crate reads or sets CLIPPER_HOME.
        unsafe { std::env::set_var("CLIPPER_HOME", home.path()) };
        let exe = app.path().join("clipper.exe");
        let user = kws_dir();
        let shipped = app.path().join("models").join("kws");
        // Neither: the user's folder, where one can be put.
        assert_eq!(kws_model_dir_for(Some(&exe)), user);
        assert_eq!(kws_model_dir_for(None), user);
        model(&shipped);
        assert_eq!(kws_model_dir_for(Some(&exe)), shipped);
        assert_eq!(kws_model_dir_for(None), user, "no exe, no shipped copy");
        model(&user);
        assert_eq!(kws_model_dir_for(Some(&exe)), user);
        // A broken user copy does not hide a good shipped one.
        fs::remove_file(user.join("tokens.txt")).unwrap();
        assert_eq!(kws_model_dir_for(Some(&exe)), shipped);
        // The event names follow the mutex, so they are per data folder too.
        assert!(recorder_quit_event().starts_with(&recorder_mutex()));
        assert_ne!(recorder_quit_event(), recorder_quitting_event());
        unsafe { std::env::remove_var("CLIPPER_HOME") };
    }
}
