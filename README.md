# Clipper

A Windows clipping app that stays out of sight, notices good moments, and saves them for you.

It follows **LIPS**: **L**ightweight, **I**ntuitive, **P**retty, **S**mart. Everything runs locally. There is no account, upload, or telemetry.

- `clipper-recorder.exe` is always on: capture, replay buffer, detection, tray icon.
- `clipper.exe` is the Tauri window: review, trim, copy (under Discord's 20 MB limit), settings. It opens only while the recorder runs, and quits with it.

## Run from source
Requires Windows 11, the toolchain in `rust-toolchain.toml`, MSVC build tools, and `ffmpeg`/`ffprobe` on `PATH`.

    cd app
    cargo build --release
    target\release\clipper-recorder.exe

Default hotkeys: **Ctrl+Shift+F10** saves the last 30 seconds and the next 8. **Ctrl+Shift+F9** marks a good moment (developer mode only).

## Documentation
- [Product](docs/PRODUCT.md): goals, behavior, and limits
- [Architecture](docs/ARCHITECTURE.md): processes, crates, files, and module contracts
- [Detection](docs/DETECTION.md): how moments are found, and how to tune it
- [Development](docs/DEVELOPMENT.md): conventions, testing, and known risks
