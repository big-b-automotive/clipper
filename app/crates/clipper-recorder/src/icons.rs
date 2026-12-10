//! Caches a detected game's icon for the library: `icons/game/<game_id>.png` and
//! `icons/app/<exe>.png`. Best effort, off the worker thread, refreshed weekly.

use clipper_core::icons;
use std::path::PathBuf;

pub fn cache(game_id: String, exe: String, path: PathBuf) {
    let targets: Vec<PathBuf> = [icons::game_icon(&game_id), icons::app_icon(&exe)]
        .into_iter()
        .flatten()
        .filter(|t| !icons::fresh(t))
        .collect();
    if targets.is_empty() {
        return;
    }
    // Extraction touches the shell and can be slow on a cold disk; never hold up detection.
    let _ = std::thread::Builder::new()
        .name("clipper-icons".into())
        .spawn(move || {
            let Some(png) = clipper_win::icon::png_from_exe(&path) else {
                tracing::info!("no icon for {}", path.display());
                return;
            };
            for t in targets {
                if let Err(e) = icons::write(&t, &png) {
                    tracing::warn!("could not cache {}: {e}", t.display());
                }
            }
        });
}
