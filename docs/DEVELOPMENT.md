# Development

## Building from source
Requires Windows 11, the toolchain in `app/rust-toolchain.toml`, and MSVC build tools. FFmpeg is not needed to build, only to run: put an `ffmpeg.exe` beside the binaries or on `PATH`.

    cd app
    cargo build --release
    target\release\clipper.exe

- `clipper-recorder.exe` is the always-on process: capture, replay buffer, detection, tray icon.
- `clipper.exe` is the Tauri window. It starts the recorder if needed, and quits with it. To run only the recorder, start `target\release\clipper-recorder.exe`.
- Default hotkeys: **Ctrl+Shift+F10** saves the last 30 seconds and the next 8. **Ctrl+Shift+F9** marks a good moment (developer mode only).

To make the installer yourself, see [Releasing](#releasing).

## Conventions
- From `app/`: `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings` and `cargo test --workspace` must pass. CI runs the same on pull requests.
- **Set `CLIPPER_HOME`** to a temp folder when testing. It relocates all config and clips.
- No `unwrap`/`panic` on recording paths. A failed track or device degrades the clip; it never kills the recorder.
- `unsafe` stays inside Windows API wrappers.
- Comments explain why, not what.
- Recording threads never block on disk or on the app.

## Decisions
| Decision | Why |
|---|---|
| H.264, not AV1 | Windows LTSC has no AV1/HEVC decoder, so clips would not play in built-in players. |
| Media Foundation encoder | Uses NVENC, AMF or QuickSync through one API. |
| FFmpeg subprocess for mux and export | Avoids linking FFmpeg. |
| Tauri, not GPUI | GPUI 0.3 has no video surface on Windows, and review and trimming depend on smooth playback. |
| Files instead of IPC | The app is usually not running. Nothing to keep in sync. |
| Categories, not a track per process | Bounded memory and a predictable track order. |

## Testing the UI
`cargo test` covers the Rust side, including `ui_contract` in `clipper-app`: every setting has a control on the settings page, the page writes no setting the backend lacks, and the Content-Security-Policy allows what the scripts load. After changing `Config`, run the tests once with `UPDATE_UI_FIXTURE=1` to refresh `app/tests/ui/default-config.json`.

`node tests/ui/run.mjs` (from `app/`) boots the real `index.html` in a Chromium-based browser under the app's real policy, with the backend stubbed in `tests/ui/stub.js`. It opens Settings, changes a setting, opens a clip and checks that its tracks load, and fails on any policy violation or script error. CI runs it in the `test` job. Extend `tests/ui/drive.js` when you add a screen or a feature that talks to `clip://`. `--serve` serves the page without launching a browser, so you can open it in any browser and read `#__result`.

A feature is not done until the test that would have caught it failing exists: if a change touches the page, the policy or the config, add a step or an assertion with it.

## Releasing
Releases are built by GitHub Actions; nothing is built or uploaded by hand.

1. Commit, then tag and push: `git tag vX.Y.Z && git push origin main vX.Y.Z`.
2. `release.yml` takes the version from the tag, builds with it (`CLIPPER_VERSION`), runs the tests against the minimal FFmpeg, and publishes `Clipper-X.Y.Z-setup.exe` and `Clipper-X.Y.Z.zip` with generated notes. A version with a suffix (`1.0.0-rc1`) is marked as a prerelease.

"Run workflow" on `release.yml` does everything except publish; the files are attached to the run. The installer's silent update mode is `/SILENT /SUPPRESSMSGBOXES /NORESTART /UPDATE=1`.

**FFmpeg is not rebuilt per release.** `ffmpeg.yml` names its build `ffmpeg-<FFmpeg version>-<8 hex of a hash of app/ffmpeg>` and publishes it as a prerelease, with the source tarballs the GPL requires. If that release exists, the step does nothing; changing anything in `app/ffmpeg/` (a new component, a new pin) gives a new name and a rebuild. Releases then download `ffmpeg.exe` from it and check its checksum. Prereleases never count as "latest", so `releases/latest` is always the app.

To build locally on Ubuntu: `app/ffmpeg/build.sh` (needs `nasm` and `gcc-mingw-w64-x86-64`; output in `app/ffmpeg/dist`).

The voice model is downloaded from the sherpa-onnx `kws-models` release during the build and checked against `app/installer/kws-sha256.txt`. The installer is `app/installer/clipper.iss` (Inno Setup 6.3+).

## Risks
- WebView2 raises memory use while the app window is open; the recorder must never depend on it.
- Some anti-cheat may block process audio capture. Fall back to system audio as Game.
- The release link warns about `LIBCMT` (LNK4098) because sherpa-onnx's static library uses a different C runtime. Harmless so far.

## Not yet verified
Real games (especially with anti-cheat or exclusive fullscreen), microphone capture, phrase spotting with real voices (synthesized speech works), automatic triggers in live play, the on-screen toast and tray menu, and pause/resume on focus changes.
