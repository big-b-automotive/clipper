//! Tauri commands: thin wrappers that validate input and delegate to the testable modules.

use crate::{
    apps, clipboard,
    clips::{self, ClipKey, Listing},
    export,
    pending::PendingDeletes,
    recorder::{self, StatusDto},
    settings,
};
use clipper_core::{
    config::Config,
    learning::Learned,
    library::{Clip, ClipMeta, Review},
    paths,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicU64, Ordering},
    },
    time::Instant,
};
use tauri::{AppHandle, Emitter, State, WebviewWindow};

pub struct AppState {
    pub pending: Mutex<PendingDeletes>,
    /// Serializes sidecar/learning writes so keep, delete-commit and reset never interleave.
    pub io: Mutex<()>,
    pub jobs: Mutex<HashMap<u64, Arc<export::Job>>>,
    pub next_job: AtomicU64,
    pub initial_review: Option<String>,
}

pub type St<'a> = State<'a, Arc<AppState>>;
type Res<T> = Result<T, String>;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    // A poisoned lock only means another thread panicked; the data is still consistent enough to use.
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn err(e: impl std::fmt::Display) -> String {
    format!("{e:#}")
}

fn find(game_id: &str, id: &str) -> Res<Clip> {
    clips::find(&paths::clips_dir(), &paths::meta_dir(), game_id, id)
        .ok_or_else(|| "That clip no longer exists.".to_string())
}

fn learn(meta: &ClipMeta, kept: bool) {
    let mut l = Learned::load();
    l.feedback(meta, kept);
    if let Err(e) = l.save() {
        tracing::warn!("could not save learning: {e:#}");
    }
}

#[tauri::command]
pub fn list_clips(state: St) -> Listing {
    let hidden = lock(&state.pending).hidden();
    let status = recorder::live();
    clips::listing(
        &paths::clips_dir(),
        &paths::meta_dir(),
        status,
        &hidden,
        Config::load().library_cap_gb,
    )
}

#[tauri::command]
pub fn app_status() -> StatusDto {
    recorder::current()
}

#[derive(Serialize)]
pub struct ConfigDto {
    config: Config,
    kws_installed: bool,
    kws_dir: String,
    recorder_found: bool,
}

#[tauri::command]
pub fn get_config() -> ConfigDto {
    let dir = paths::kws_dir();
    ConfigDto {
        config: Config::load(),
        kws_installed: settings::kws_installed(&dir),
        kws_dir: dir.display().to_string(),
        recorder_found: recorder::recorder_exe().is_some(),
    }
}

#[tauri::command]
pub fn set_config(state: St, config: Config) -> Res<Config> {
    let _g = lock(&state.io);
    let clean = settings::sanitize(config, &Config::load());
    clean.save().map_err(err)?;
    Ok(clean)
}

#[tauri::command]
pub fn keep_clip(state: St, game_id: String, id: String) -> Res<()> {
    let clip = find(&game_id, &id)?;
    let _g = lock(&state.io);
    let before = clips::mark_kept(&clip).map_err(err)?;
    if before.review == Review::Unreviewed {
        learn(&before, true);
    }
    Ok(())
}

#[tauri::command]
pub fn delete_clip(state: St, game_id: String, id: String) -> Res<()> {
    let clip = find(&game_id, &id)?;
    lock(&state.pending).add(clip, Instant::now());
    Ok(())
}

#[tauri::command]
pub fn undo_delete(state: St, game_id: String, id: String) -> bool {
    lock(&state.pending).undo(&(game_id, id))
}

#[tauri::command]
pub fn rename_clip(state: St, game_id: String, id: String, title: String) -> Res<()> {
    let clip = find(&game_id, &id)?;
    let _g = lock(&state.io);
    clips::set_title(&clip, &title).map_err(err)
}

#[tauri::command]
pub fn open_folder(game_id: String, id: String) -> Res<()> {
    let clip = find(&game_id, &id)?;
    use std::os::windows::process::CommandExt;
    // Explorer wants `/select,"path"` verbatim; normal arg quoting would wrap the whole thing
    // in quotes when the path has spaces, and Explorer then opens the wrong folder.
    std::process::Command::new("explorer.exe")
        .raw_arg(format!("/select,\"{}\"", clip.video().display()))
        .spawn()
        .map(|_| ())
        .map_err(err)
}

#[tauri::command]
pub fn reset_learning(state: St) -> Res<()> {
    let _g = lock(&state.io);
    let mut l = Learned::load();
    l.reset();
    l.save().map_err(err)
}

#[tauri::command]
pub fn open_apps() -> Vec<apps::OpenApp> {
    apps::open_apps(&Config::load().games)
}

#[tauri::command]
pub fn set_game(state: St, exe: String, on: bool) -> Res<()> {
    if !apps::valid_exe(&exe) {
        return Err("That isn't a program Clipper can watch for.".into());
    }
    let _g = lock(&state.io);
    let old = Config::load();
    let mut new = old.clone();
    apps::set_game(&mut new, &exe, on);
    settings::sanitize(new, &old).save().map_err(err)
}

/// Async so the dialog blocks a worker thread, not the window.
#[tauri::command]
pub async fn browse_game(window: WebviewWindow) -> Res<Option<String>> {
    let hwnd = window.hwnd().map_err(err)?.0 as isize;
    tauri::async_runtime::spawn_blocking(move || apps::browse(hwnd))
        .await
        .map_err(err)
}

#[tauri::command]
pub fn start_recorder() -> Res<()> {
    recorder::launch().map_err(err)
}

#[tauri::command]
pub fn initial_review(state: St) -> Option<String> {
    state.initial_review.clone()
}

/// Move one clip's files to the Recycle Bin and apply learning. Runs off the UI thread.
pub fn commit_delete(state: &AppState, clip: &Clip) {
    let key: ClipKey = (clip.meta.game_id.clone(), clip.meta.id.clone());
    {
        let _g = lock(&state.io);
        // The user may have kept it in the meantime; judge by what is on disk now.
        let was_unreviewed = paths::read_json::<ClipMeta>(&clip.sidecar())
            .map_or(clip.meta.review == Review::Unreviewed, |m| {
                m.review == Review::Unreviewed
            });
        let files: Vec<PathBuf> = [clip.video(), clip.legacy_thumbnail()]
            .into_iter()
            .filter(|p| p.exists())
            .collect();
        match trash::delete_all(&files) {
            Ok(()) => {
                let _ = std::fs::remove_file(clip.sidecar());
                if was_unreviewed {
                    learn(&clip.meta, false);
                }
            }
            Err(e) => tracing::warn!("could not move clip to the Recycle Bin: {e}"),
        }
    }
    lock(&state.pending).finish(&key);
}

pub fn commit_due(state: &AppState) {
    let due = lock(&state.pending).take_due(Instant::now());
    for c in due {
        commit_delete(state, &c);
    }
}

pub fn commit_all(state: &AppState) {
    let all = lock(&state.pending).take_all();
    for c in all {
        commit_delete(state, &c);
    }
    // An in-flight commit from the background thread holds `io`; wait for it.
    drop(lock(&state.io));
}

pub fn cancel_all_exports(state: &AppState) {
    for j in lock(&state.jobs).values() {
        j.cancel();
    }
}

#[derive(Deserialize)]
pub struct ExportArgs {
    game_id: String,
    id: String,
    start: f64,
    end: f64,
    #[serde(default)]
    muted: export::Muted,
    mode: export::Mode,
}

#[derive(Serialize, Clone)]
struct ExportEvent {
    job: u64,
    state: &'static str,
    pct: f64,
    note: Option<String>,
    message: Option<String>,
    bytes: Option<u64>,
}

#[tauri::command]
pub fn export_clip(app: AppHandle, window: WebviewWindow, state: St, args: ExportArgs) -> Res<u64> {
    let clip = find(&args.game_id, &args.id)?;
    let full = f64::from(clip.meta.duration_s);
    let trim = export::Trim::new(args.start, args.end, full).map_err(err)?;
    let hwnd = window.hwnd().map_err(err)?.0 as isize;
    let job_id = state.next_job.fetch_add(1, Ordering::SeqCst);
    let job = Arc::new(export::Job::default());
    lock(&state.jobs).insert(job_id, job.clone());
    let state = Arc::clone(&*state);

    std::thread::spawn(move || {
        let emit =
            |state: &'static str, pct: f64, note: Option<&str>, message: Option<String>, bytes| {
                let _ = app.emit(
                    "export-progress",
                    ExportEvent {
                        job: job_id,
                        state,
                        pct,
                        note: note.map(String::from),
                        message,
                        bytes,
                    },
                );
            };
        let title = clip
            .meta
            .title
            .clone()
            .unwrap_or_else(|| clip.meta.game_name.clone());
        let stem = format!("{} {}", export::safe_filename(&title), clip.meta.id);
        let out_dir = export::exports_root().join(format!("{}-{job_id}", clip.meta.id));
        let video = clip.video();
        let req = export::Request {
            input: &video,
            out_dir: &out_dir,
            file_stem: &stem,
            trim,
            muted: args.muted,
            mode: args.mode,
        };
        let last = std::cell::Cell::new(-1.0_f64);
        let result = export::run(&job, &export::ffmpeg_path(), &req, &|p, note| {
            if (p - last.get()).abs() >= 0.01 || note.is_some() {
                last.set(p);
                emit("running", p, note, None, None);
            }
        });
        match result {
            Ok(done) => match clipboard::set_file(hwnd, &done.path.display().to_string()) {
                Ok(()) => emit("done", 1.0, None, None, Some(done.bytes)),
                Err(e) => emit(
                    "error",
                    1.0,
                    None,
                    Some(format!("Could not copy to the clipboard: {e:#}")),
                    None,
                ),
            },
            Err(export::RunError::Cancelled) => {
                let _ = std::fs::remove_dir_all(&out_dir);
                emit("cancelled", 0.0, None, None, None);
            }
            Err(export::RunError::Failed(m)) => emit("error", 0.0, None, Some(m), None),
        }
        lock(&state.jobs).remove(&job_id);
    });
    Ok(job_id)
}

#[tauri::command]
pub fn cancel_export(state: St, job: u64) {
    if let Some(j) = lock(&state.jobs).get(&job) {
        j.cancel();
    }
}
