# Clipper

Windows 11 game-clip recorder: an always-on recorder process, a Tauri review window, FFmpeg for muxing and export. Docs worth reading before a big change: `docs/ARCHITECTURE.md`, `docs/DEVELOPMENT.md`, `docs/DETECTION.md`.

## Layout
- `app/` is the Rust workspace. `clipper-recorder` is the tray process (capture, detection, saving), `clipper-app` is the Tauri window (`ui/` is plain JS modules, no build step), `clipper-core` holds config, library, detector and track extraction, `clipper-video` and `clipper-audio` do capture.
- Recorder and window talk through files in the data folder (`config.json`, `status.json`, clips), not IPC.
- `app/tests/ui/` is the browser walk-through of the real UI. `docs/` and `.github/workflows/` are the rest of the repo.

## Before you say a change is done
Run these from `app/`. They are cheap enough to run every time (the Rust ones take about 25 s for the whole workspace, a few seconds for one crate):
- `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`. CI's fmt job fails on a formatting diff, so check it even for a tiny change.
- **If you touched `ui/`, `tauri.conf.json` or `Config`** (`clipper-core/src/config.rs`): also run `node tests/ui/run.mjs`. This machine has no full Edge, so the headless run cannot work here: run `node tests/ui/run.mjs --serve`, open the printed URL in the built-in browser, wait about 15 s and read `document.getElementById('__result').textContent`. Every step must be `ok`, with empty `csp` and `errors`.
- If you could not run something, say so. Do not report a UI change as working because the code looks right.
- Add a step to `tests/ui/drive.js` or a check to `clipper-app/src/ui_contract.rs` with any new screen, setting, or request the UI makes.

## Things that have broken before
- **A setting needs a control on the settings page.** A control for a setting `Config` lacks is silently dropped on save. After changing `Config`, run the tests once with `UPDATE_UI_FIXTURE=1` to refresh `app/tests/ui/default-config.json`.
- **The Content-Security-Policy in `tauri.conf.json` is strict.** `fetch` needs `connect-src`, video needs `media-src`, images `img-src`. A new origin or request type needs the matching directive. A blocked request only logs a console warning in the app.
- **Scripted edits can silently not apply.** `ui/` files contain non-ASCII text, so read and write them as UTF-8, and grep for the change afterwards. A failed edit script once left a feature missing from a release.
- **The version comes from the git tag.** `[workspace.package]` `version` is a placeholder (`0.0.0`); never bump it. Non-release builds report the short commit hash. Releasing is `git tag vX.Y.Z && git push origin main vX.Y.Z`.
- **A debug build shares the installed app's data folder.** Set `CLIPPER_HOME` to a temp folder when testing so config and clips stay separate.

## Conventions
- No `unwrap`/`panic` on recording paths; a failed track or device degrades the clip and never kills the recorder. `unsafe` stays in Windows API wrappers. Recording threads never block on disk or on the app. Comments explain why.
- The recorder's modes: `record_when` (`game_running` is the default, `game_focused`, `always`) and one `capture_*` choice per mode (game window or desktop). Details are in `clipper-recorder/src/worker.rs`.
- Clips are one MP4 with a mix plus Game, Chat, Mic and Other audio tracks. The editor plays tracks separately from a cache of extracted copies (`clipper-core/src/tracks.rs`), so anything that changes a clip file must leave that cache safe to rebuild.
- Stop only the processes you started. `clipper-recorder.exe --quit` asks a recorder to exit.
