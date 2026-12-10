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

pub fn clips_dir() -> PathBuf {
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
pub fn kws_dir() -> PathBuf {
    data_dir().join("models").join("kws")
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
