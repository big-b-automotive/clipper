<p align="center">
  <img src="app/crates/clipper-app/ui/img/logo.svg" alt="Clipper logo" width="120">
</p>

<h1 align="center">Clipper</h1>

<p align="center">
  A Windows clipping app that stays out of sight, notices good moments, and saves them for you.
</p>

## What it does
- **Always recording, never in the way.** Clipper keeps a short rolling replay buffer and lives in your system tray.
- **Finds the good moments.** It detects highlights automatically, so you don't have to remember to hit save.
- **Save on demand.** Press **Ctrl+Shift+F10** to keep the last 30 seconds and the next 8.
- **Watch and trim.** Open the window to watch, trim, and tweak your clips.
- **Share anywhere.** Copy a clip sized to fit under Discord's 20 MB limit.
- **Private by design.** Everything runs on your PC. No account, no uploads, no telemetry.

## Install
Windows 11, 64-bit. Download from the [latest release](https://github.com/big-b-automotive/clipper/releases/latest):

- `Clipper-X.Y.Z-setup.exe` installs for your user only (no admin rights) and updates itself.
- `Clipper-X.Y.Z.zip` is the portable version: unzip anywhere and run `clipper.exe`.

Everything Clipper needs is included, so there's nothing else to set up. The installer is not code-signed, so Windows SmartScreen may warn on first run.

## Your files
Clips are saved to `Videos\Clipper` (change it under Settings → Storage) and settings to `%APPDATA%\Clipper`. Uninstalling keeps both.

## License
Clipper is free software under the [GNU General Public License, version 3 or later](LICENSE). The parts that are not ours keep their own licenses; the installer lists them in `licenses\LICENSES.txt`.

## Learn more
- [Product](docs/PRODUCT.md): goals, behavior, and limits
- [Detection](docs/DETECTION.md): how moments are found, and how to tune it
- [Architecture](docs/ARCHITECTURE.md): processes, crates, files, and module contracts
- [Development](docs/DEVELOPMENT.md): building from source, conventions, testing, and releasing
