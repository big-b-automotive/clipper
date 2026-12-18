//! Tauri commands: thin wrappers that validate input and delegate to the testable modules.

use crate::{
    apps, clipboard,
    clips::{self, ClipKey, Listing},
    export,
    pending::PendingDeletes,
    recorder::{self, StatusDto},
    settings, trim, update,
};
use base64::{Engine, engine::general_purpose::STANDARD};
use clipper_core::{
    config::Config,
    learning::Learned,
    library::{Clip, ClipMeta},
    paths,
};
use clipper_win::screens;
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
    pub trims: Mutex<trim::Trims>,
    /// Serializes sidecar/learning writes so viewing, delete-commit and reset never interleave.
    pub io: Mutex<()>,
    pub jobs: Mutex<HashMap<u64, Arc<export::Job>>>,
    pub next_job: AtomicU64,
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

fn learn(apply: impl FnOnce(&mut Learned)) {
    let mut l = Learned::load();
    apply(&mut l);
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
}

#[tauri::command]
pub fn get_config() -> ConfigDto {
    // The recorder asks the same function, so this is the folder it really loads from.
    let dir = paths::kws_model_dir();
    ConfigDto {
        config: Config::load(),
        kws_installed: paths::holds_kws_model(&dir),
        kws_dir: dir.display().to_string(),
    }
}

#[tauri::command]
pub fn set_config(state: St, config: Config) -> Res<Config> {
    let _g = lock(&state.io);
    let old = Config::load();
    let clean = settings::sanitize(config, &old);
    if clean.clips_dir != old.clips_dir && !clean.clips_dir.is_empty() {
        std::fs::create_dir_all(&clean.clips_dir)
            .map_err(|e| format!("Clipper can't use that folder: {e}"))?;
    }
    clean.save().map_err(err)?;
    Ok(clean)
}

#[derive(Serialize)]
pub struct ScreenDto {
    id: String,
    number: u32,
    width: u32,
    height: u32,
    primary: bool,
    /// A `data:` PNG of what it shows now.
    preview: Option<String>,
}

/// The screens "desktop" capture can record. The pictures are only ever shown, never saved.
#[tauri::command(async)]
pub fn list_screens() -> Vec<ScreenDto> {
    screens::list()
        .into_iter()
        .map(|s| ScreenDto {
            preview: screens::preview_png(&s, 480)
                .map(|png| format!("data:image/png;base64,{}", STANDARD.encode(png)))
                .map_err(|e| tracing::warn!("screen preview: {e:#}"))
                .ok(),
            id: s.id,
            number: s.number,
            width: s.width,
            height: s.height,
            primary: s.primary,
        })
        .collect()
}

#[derive(Serialize)]
pub struct MicDto {
    id: String,
    name: String,
    default: bool,
}

/// The microphones that can be chosen. Async: it talks to the audio service.
#[tauri::command(async)]
pub fn list_mics() -> Vec<MicDto> {
    clipper_win::mics::list()
        .into_iter()
        .map(|m| MicDto {
            id: m.id,
            name: m.name,
            default: m.default,
        })
        .collect()
}

#[tauri::command]
pub fn view_clip(state: St, game_id: String, id: String) -> Res<()> {
    let clip = find(&game_id, &id)?;
    let _g = lock(&state.io);
    if clips::mark_viewed(&clip).map_err(err)? {
        learn(|l| l.viewed(&clip.meta));
    }
    Ok(())
}

#[tauri::command]
pub fn delete_clip(state: St, game_id: String, id: String) -> Res<()> {
    let clip = find(&game_id, &id)?;
    if lock(&state.trims).is_busy(&(game_id, id)) {
        return Err("This clip is being trimmed. Try again in a moment.".into());
    }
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

/// Async: the first call also extracts each app's icon, which must not stall the window.
#[tauri::command]
pub async fn open_apps() -> Vec<apps::OpenApp> {
    tauri::async_runtime::spawn_blocking(|| apps::open_apps(&Config::load().games))
        .await
        .unwrap_or_default()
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

/// Async so the dialog blocks a worker thread, not the window.
#[tauri::command]
pub async fn browse_folder(window: WebviewWindow) -> Res<Option<String>> {
    let hwnd = window.hwnd().map_err(err)?.0 as isize;
    tauri::async_runtime::spawn_blocking(move || apps::browse_folder(hwnd))
        .await
        .map_err(err)
}

/// Move one clip's files to the Recycle Bin and apply learning. Runs off the UI thread.
pub fn commit_delete(state: &AppState, clip: &Clip) {
    let key: ClipKey = (clip.meta.game_id.clone(), clip.meta.id.clone());
    // A trim's original goes with the clip.
    lock(&state.trims).forget(&key);
    {
        let _g = lock(&state.io);
        // It may have been watched since it was listed; judge by what is on disk now.
        let meta = ClipMeta::read(&clip.sidecar()).unwrap_or_else(|| clip.meta.clone());
        let files: Vec<PathBuf> = [clip.video(), clip.legacy_thumbnail(), trim::orig_path(clip)]
            .into_iter()
            .filter(|p| p.exists())
            .collect();
        match trash::delete_all(&files) {
            Ok(()) => {
                let _ = std::fs::remove_file(clip.sidecar());
                learn(|l| l.deleted(&meta));
            }
            Err(e) => tracing::warn!("could not move clip to the Recycle Bin: {e}"),
        }
    }
    lock(&state.pending).finish(&key);
}

/// Sends a trim's original to the Recycle Bin once it can no longer be undone. If that fails
/// the file stays, and the next start finds it.
fn commit_trim(state: &AppState, e: &trim::Entry) {
    trim::dispose(&e.orig());
    lock(&state.trims).done(&(e.clip.meta.game_id.clone(), e.clip.meta.id.clone()));
}

/// Carries learned weights over to games whose id changed when their folder was renamed.
pub fn rename_learned(moved: &[(String, String)]) {
    if moved.is_empty() {
        return;
    }
    let mut l = Learned::load();
    for (old, new) in moved {
        l.rename(old, new);
    }
    if let Err(e) = l.save() {
        tracing::warn!("could not move learned weights: {e:#}");
    }
}

pub fn commit_due(state: &AppState) {
    let due = lock(&state.pending).take_due(Instant::now());
    for c in due {
        commit_delete(state, &c);
    }
    let trims = lock(&state.trims).take_due(Instant::now());
    for e in trims {
        commit_trim(state, &e);
    }
}

pub fn commit_all(state: &AppState) {
    let all = lock(&state.pending).take_all();
    for c in all {
        commit_delete(state, &c);
    }
    let trims = lock(&state.trims).take_all();
    for e in trims {
        commit_trim(state, &e);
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

/// Cuts the clip's own file to `[start, end]`. Resolves to the new length in seconds.
#[tauri::command]
pub async fn trim_clip(
    state: St<'_>,
    game_id: String,
    id: String,
    start: f64,
    end: f64,
) -> Res<f64> {
    let state = Arc::clone(&*state);
    tauri::async_runtime::spawn_blocking(move || run_trim(&state, &game_id, &id, start, end))
        .await
        .map_err(err)?
}

fn run_trim(state: &AppState, game_id: &str, id: &str, start: f64, end: f64) -> Res<f64> {
    let clip = find(game_id, id)?;
    let key: ClipKey = (game_id.to_string(), id.to_string());
    if lock(&state.pending).hidden().contains(&key) {
        return Err("That clip is being deleted.".into());
    }
    let range = trim::check_range(start, end, f64::from(clip.meta.duration_s))?;
    let earlier = lock(&state.trims).begin(&key)?;
    let result = (|| {
        // Only one original can wait beside a clip: the earlier trim is final now.
        if let Some(e) = earlier
            && !trim::dispose(&e.orig())
        {
            lock(&state.trims).arm(key.clone(), e);
            return Err("Could not clear the previous original. Try again in a moment.".into());
        }
        trim_now(state, &clip, range)
    })();
    lock(&state.trims).end(&key);
    result
}

fn trim_now(state: &AppState, clip: &Clip, range: export::Trim) -> Res<f64> {
    let job_id = state.next_job.fetch_add(1, Ordering::SeqCst);
    let job = Arc::new(export::Job::default());
    lock(&state.jobs).insert(job_id, job.clone());
    let encoded = trim::encode(&job, &trim::ffmpeg(), clip, range);
    lock(&state.jobs).remove(&job_id);
    let part = trim::part_path(clip);
    let seconds = match encoded {
        Ok(s) => s,
        Err(e) => {
            let _ = std::fs::remove_file(&part);
            return Err(match e {
                export::RunError::Cancelled => "The trim was cancelled.".to_string(),
                export::RunError::Failed(m) => format!("Could not trim this clip. {m}"),
            });
        }
    };
    let _g = lock(&state.io);
    let (video, orig) = (clip.video(), trim::orig_path(clip));
    trim::swap_in(&video, &part, &orig).map_err(err)?;
    if let Err(e) = clips::set_duration(clip, seconds as f32) {
        // The sidecar must match the file: put the original back.
        let _ = trim::restore(&video, &orig);
        return Err(err(e));
    }
    lock(&state.trims).arm(
        (clip.meta.game_id.clone(), clip.meta.id.clone()),
        trim::Entry::new(clip.clone(), Instant::now()),
    );
    Ok(seconds)
}

/// Brings back the original of a clip trimmed in the last 10 seconds.
#[tauri::command]
pub fn undo_trim(state: St, game_id: String, id: String) -> bool {
    let key: ClipKey = (game_id, id);
    let Some(entry) = lock(&state.trims).take_undo(&key, Instant::now()) else {
        return false;
    };
    let _g = lock(&state.io);
    match trim::restore(&entry.clip.video(), &entry.orig()) {
        Ok(()) => {
            if let Err(e) = clips::set_duration(&entry.clip, entry.old_duration()) {
                tracing::warn!("could not restore the duration: {e:#}");
            }
            true
        }
        Err(e) => {
            tracing::warn!("could not undo the trim: {e}");
            lock(&state.trims).arm(key, entry);
            false
        }
    }
}

// ---- start with Windows, version and updates

#[tauri::command]
pub fn get_autostart() -> bool {
    clipper_win::autostart::enabled()
}

/// Returns what the registry says afterwards, which is what the switch shows.
#[tauri::command]
pub fn set_autostart(on: bool) -> Res<bool> {
    if on && !clipper_win::autostart::sibling_recorder().is_some_and(|p| p.is_file()) {
        return Err("clipper-recorder.exe is missing from the Clipper folder.".into());
    }
    clipper_win::autostart::set(on).map_err(err)?;
    Ok(clipper_win::autostart::enabled())
}

#[tauri::command]
pub fn update_info() -> update::UpdateInfo {
    update::info(Config::load().check_updates)
}

/// "Check now": asks GitHub regardless of the daily limit and says why if it cannot.
#[tauri::command]
pub async fn check_update() -> Res<update::UpdateInfo> {
    tauri::async_runtime::spawn_blocking(|| update::check(&update::Base::from_env(), true))
        .await
        .map_err(err)?
}

#[tauri::command]
pub fn open_release(version: String) -> Res<()> {
    update::open_release_page(&update::Base::from_env(), &version)
}

#[derive(Serialize, Clone)]
struct UpdateEvent {
    state: &'static str,
    done: u64,
    total: u64,
}

/// Downloads and starts the installer; the installer then closes this window.
#[tauri::command]
pub async fn install_update(app: AppHandle, state: St<'_>, version: String) -> Res<()> {
    let version = update::Version::parse(&version).ok_or("That is not a version number.")?;
    if !update::is_installed() {
        return Err("This copy was not installed with the setup program. Download the new version from the release page.".into());
    }
    let state = Arc::clone(&*state);
    let claim = update::Claim::take().ok_or("An update is already in progress.")?;
    let busy_state = state.clone();
    let result = tauri::async_runtime::spawn_blocking(move || {
        let base = update::Base::from_env();
        let busy = || update::busy_reason(&busy_state);
        let progress = |p: update::Progress| {
            let _ = app.emit(
                "update-progress",
                UpdateEvent {
                    state: p.state,
                    done: p.done,
                    total: p.total,
                },
            );
        };
        update::install(
            version,
            &update::Install {
                base: &base,
                dir: &update::download_dir(),
                busy: &busy,
                progress: &progress,
                launch: &update::launch_setup,
            },
        )
    })
    .await
    .map_err(err)?;
    if result.is_ok() {
        claim.keep();
    }
    result
}
