//! The icon cache: PNG files under `paths::icons_dir()`, written by the recorder and the app
//! and served by the app. Platform independent; extracting icons lives in `clipper-icon`.

use std::{
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

/// An icon older than this is extracted again, so an updated game gets its new icon.
pub const MAX_AGE: Duration = Duration::from_secs(7 * 86_400);

/// A plain file name, as the icon routes accept: no separators, drive colons or control
/// characters, and not `.` or `..`.
pub fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name != "."
        && name != ".."
        && !name.contains(['/', '\\', ':'])
        && !name.chars().any(char::is_control)
        // `CON.png` opens the console device, not a file.
        && !crate::library::is_reserved(name.split('.').next().unwrap_or(""))
}

/// `icons/game/<game_id>.png`
pub fn game_icon(game_id: &str) -> Option<PathBuf> {
    valid_name(game_id).then(|| {
        crate::paths::icons_dir()
            .join("game")
            .join(format!("{game_id}.png"))
    })
}

/// `icons/app/<lowercase exe>.png`
pub fn app_icon(exe: &str) -> Option<PathBuf> {
    let exe = exe.to_lowercase();
    valid_name(&exe).then(|| {
        crate::paths::icons_dir()
            .join("app")
            .join(format!("{exe}.png"))
    })
}

/// Exists and is younger than `MAX_AGE`.
pub fn fresh(path: &Path) -> bool {
    std::fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| SystemTime::now().duration_since(t).ok())
        .is_none_or(|age| age < MAX_AGE)
        && path.is_file()
}

/// Temp file plus rename, so a reader never sees half a PNG.
pub fn write(path: &Path, png: &[u8]) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension(format!("png.{}.tmp", std::process::id()));
    std::fs::write(&tmp, png)?;
    std::fs::rename(&tmp, path).inspect_err(|_| {
        let _ = std::fs::remove_file(&tmp);
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_plain_file_names() {
        for ok in ["halo.exe", "Yakuza Kiwami 2", "Pok\u{e9}mon", "a.b"] {
            assert!(valid_name(ok), "{ok:?}");
        }
        for bad in [
            "", ".", "..", "a/b", "a\\b", "..\\x", "c:x", "CON", "nul.x", "com1", "a\nb",
            "a\u{0}b", "a\u{7f}b",
        ] {
            assert!(!valid_name(bad), "{bad:?}");
        }
        assert!(app_icon("..\\evil.exe").is_none() && game_icon("../x").is_none());
        assert!(
            app_icon("Halo.EXE").unwrap().ends_with("app/halo.exe.png")
                || app_icon("Halo.EXE").unwrap().ends_with("app\\halo.exe.png")
        );
    }

    #[test]
    fn writes_atomically_and_ages() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("game").join("x.png");
        assert!(!fresh(&p));
        write(&p, b"png").unwrap();
        assert_eq!(std::fs::read(&p).unwrap(), b"png");
        assert!(fresh(&p));
        assert_eq!(std::fs::read_dir(p.parent().unwrap()).unwrap().count(), 1);
        let old = SystemTime::now() - 2 * MAX_AGE;
        std::fs::File::options()
            .write(true)
            .open(&p)
            .unwrap()
            .set_modified(old)
            .unwrap();
        assert!(!fresh(&p));
    }
}
