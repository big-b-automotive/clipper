# Development

- `cargo test --workspace`, `cargo clippy --workspace --all-targets` must pass without warnings.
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

## Risks
- WebView2 raises memory use while the app window is open; the recorder must never depend on it.
- Some anti-cheat may block process audio capture. Fall back to system audio as Game.
