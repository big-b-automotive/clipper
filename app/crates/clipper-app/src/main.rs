#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod apps;
mod chrome;
mod cli;
mod clipboard;
mod clips;
mod commands;
mod export;
mod launch;
mod pending;
mod protocol;
mod recorder;
mod settings;
mod trim;
#[cfg(test)]
mod ui_contract;
mod update;

use commands::AppState;
use std::{
    sync::{Arc, Mutex, atomic::AtomicU64},
    time::{Duration, Instant},
};
use tauri::{Emitter, Manager, RunEvent, WindowEvent};

/// A fresh directory scan per video range request would be wasteful; one second of staleness is harmless.
struct ScanCache {
    at: Mutex<Option<(Instant, Vec<clipper_core::library::Clip>)>>,
}

impl ScanCache {
    fn find(&self, game: &str, id: &str) -> Option<clipper_core::library::Clip> {
        let root = clipper_core::paths::clips_dir();
        let mut g = self.at.lock().unwrap_or_else(|e| e.into_inner());
        let stale = g
            .as_ref()
            .is_none_or(|(t, _)| t.elapsed() > Duration::from_secs(1));
        if stale {
            *g = Some((
                Instant::now(),
                clipper_core::library::scan(&root, &clipper_core::paths::meta_dir()),
            ));
        }
        let hit = g.as_ref().and_then(|(_, c)| clips::find_in(c, game, id));
        if hit.is_none() {
            // A just-recorded clip may not be in the cached scan yet.
            let fresh = clipper_core::library::scan(&root, &clipper_core::paths::meta_dir());
            let hit = clips::find_in(&fresh, game, id);
            *g = Some((Instant::now(), fresh));
            return hit;
        }
        hit
    }
}

fn focus_main(app: &tauri::AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.unminimize();
        let _ = w.show();
        let _ = w.set_focus();
    }
}

fn main() {
    // The window belongs to the recorder: it starts one if none runs, and closes when the
    // recorder quits.
    let env = launch::Env {
        running: &recorder::is_running,
        quitting: &recorder::is_quitting,
        spawn: &launch::spawn_recorder,
        sleep: &std::thread::sleep,
    };
    if let Err(why) = launch::ensure_recorder(&env, launch::START_WAIT, launch::QUIT_WAIT) {
        recorder::show_error(&why);
        return;
    }
    let args: Vec<String> = std::env::args().collect();
    let state = Arc::new(AppState {
        pending: Mutex::new(pending::PendingDeletes::default()),
        trims: Mutex::new(trim::Trims::default()),
        io: Mutex::new(()),
        jobs: Mutex::new(Default::default()),
        next_job: AtomicU64::new(1),
        initial_review: cli::review_game(&args),
    });
    let cache = Arc::new(ScanCache {
        at: Mutex::new(None),
    });

    let bg_state = state.clone();
    let built = tauri::Builder::default()
        // Must be first: a second launch forwards its arguments here and exits.
        .plugin(tauri_plugin_single_instance::init(|app, argv, _cwd| {
            focus_main(app);
            let _ = app.emit("review-request", cli::review_game(&argv));
        }))
        .manage(state.clone())
        .register_asynchronous_uri_scheme_protocol("clip", move |_ctx, request, responder| {
            let cache = cache.clone();
            // File reads must not block the webview thread.
            std::thread::spawn(move || {
                let path = request.uri().path();
                // Icons never touch the clip scan.
                if let Some(icon) = protocol::parse_icon(path) {
                    responder.respond(protocol::serve_icon(&icon));
                    return;
                }
                let resp = match protocol::parse_path(path)
                    .map(|(g, id, kind)| (cache.find(&g, &id), id, kind))
                {
                    Some((Some(clip), _, kind)) => {
                        let range = request.headers().get("range").and_then(|v| v.to_str().ok());
                        protocol::serve(&clip, kind, range)
                    }
                    Some((None, id, protocol::Kind::Thumb)) => protocol::serve_pending(&id),
                    _ => tauri::http::Response::builder()
                        .status(404)
                        .body(Vec::new())
                        .unwrap_or_default(),
                };
                responder.respond(resp);
            });
        })
        .setup(move |app| {
            if let Some(w) = app.get_webview_window("main")
                && let Ok(h) = w.hwnd()
            {
                chrome::tint_title_bar(h.0 as isize);
                chrome::set_icons(h.0 as isize);
            }
            // Also done by the recorder, but only now and then.
            // Before tidy: an original left by a cut-short trim must be back in place, or its
            // clip would look deleted.
            trim::recover(&clipper_core::paths::clips_dir());
            commands::rename_learned(&clipper_core::library::tidy(
                &clipper_core::paths::clips_dir(),
                &clipper_core::paths::meta_dir(),
            ));
            export::cleanup_old(
                &export::exports_root(),
                Duration::from_secs(86_400),
                std::time::SystemTime::now(),
            );
            let checker = app.handle().clone();
            std::thread::spawn(move || {
                // Not while the window is still coming up.
                std::thread::sleep(Duration::from_secs(5));
                loop {
                    let on = clipper_core::config::Config::load().check_updates;
                    if update::check_if_due(&update::Base::from_env(), on) {
                        let _ = checker.emit("update-changed", ());
                    }
                    // Due only about once a day; this just notices when a long-open window gets there.
                    std::thread::sleep(Duration::from_secs(3600));
                }
            });
            let handle = app.handle().clone();
            let s = bg_state.clone();
            std::thread::spawn(move || {
                loop {
                    std::thread::sleep(Duration::from_millis(500));
                    if !recorder::is_running() {
                        // Same as closing the window; `RunEvent::Exit` commits what is pending.
                        commands::cancel_all_exports(&s);
                        handle.exit(0);
                        return;
                    }
                    commands::commit_due(&s);
                }
            });
            Ok(())
        })
        .on_window_event(|window, event| {
            if let WindowEvent::CloseRequested { .. } = event {
                // Closing the window ends the process; deletes still in their grace period commit now.
                let st = window.app_handle().state::<Arc<AppState>>();
                commands::cancel_all_exports(&st);
                commands::commit_all(&st);
                window.app_handle().exit(0);
            }
        })
        .invoke_handler(tauri::generate_handler![
            commands::list_clips,
            commands::app_status,
            commands::get_config,
            commands::set_config,
            commands::keep_clip,
            commands::delete_clip,
            commands::undo_delete,
            commands::rename_clip,
            commands::open_folder,
            commands::reset_learning,
            commands::open_apps,
            commands::set_game,
            commands::browse_game,
            commands::initial_review,
            commands::export_clip,
            commands::cancel_export,
            commands::trim_clip,
            commands::undo_trim,
            commands::get_autostart,
            commands::set_autostart,
            commands::update_info,
            commands::check_update,
            commands::open_release,
            commands::install_update,
        ])
        .build(tauri::generate_context!());

    match built {
        Ok(app) => app.run(move |_app, event| {
            if let RunEvent::Exit = event {
                commands::commit_all(&state);
            }
        }),
        Err(e) => {
            tracing::error!("could not start the window: {e}");
            std::process::exit(1);
        }
    }
}
