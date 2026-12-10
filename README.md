# Clipper

A Windows clipping app that stays out of sight, notices good moments, and saves them for you.

It follows **LIPS**: **L**ightweight, **I**ntuitive, **P**retty, **S**mart. Everything runs locally. There is no account, upload, or telemetry.

- `clipper-recorder.exe` is always on: capture, replay buffer, detection, tray icon.
- `clipper.exe` is the Tauri window: review, trim, copy (under Discord's 20 MB limit), settings. It starts the recorder if needed, and quits with it.

## Install
Windows 11, 64-bit. Download from the [latest release](https://github.com/big-b-automotive/clipper/releases/latest):

- `Clipper-X.Y.Z-setup.exe` installs for your user only (no admin rights) and updates itself.
- `Clipper-X.Y.Z.zip` is the portable version: unzip anywhere and run `clipper.exe`.

Both include FFmpeg and the voice model. `SHA256SUMS` lists checksums. The installer is not code-signed, so Windows SmartScreen may warn on first run.

Uninstalling keeps your clips (`Videos\Clipper`) and settings (`%APPDATA%\Clipper`).

## Build from source
Requires Windows 11, the toolchain in `app/rust-toolchain.toml`, and MSVC build tools. FFmpeg is not needed to build, only to run: put an `ffmpeg.exe` beside the binaries or on `PATH`.

    cd app
    cargo build --release
    target\release\clipper.exe

`clipper.exe` starts the recorder if it is not running. To run only the recorder, start `target\release\clipper-recorder.exe`. To make the installer yourself, see [Releasing](docs/DEVELOPMENT.md#releasing).

Default hotkeys: **Ctrl+Shift+F10** saves the last 30 seconds and the next 8. **Ctrl+Shift+F9** marks a good moment (developer mode only).

## Documentation
- [Product](docs/PRODUCT.md): goals, behavior, and limits
- [Architecture](docs/ARCHITECTURE.md): processes, crates, files, and module contracts
- [Detection](docs/DETECTION.md): how moments are found, and how to tune it
- [Development](docs/DEVELOPMENT.md): conventions, testing, and known risks
