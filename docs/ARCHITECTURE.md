# Architecture

## Repository
    app/                 Rust workspace (Cargo.toml, rust-toolchain.toml, crates/)
      ffmpeg/            build.sh + versions.sh: the minimal static ffmpeg.exe we ship
      installer/         clipper.iss (Inno Setup), license texts, cargo-about config, model checksums
      models/            local voice model for development (not in git)
    docs/                these documents
    design/              logo source and icon script
    website/             planned: the public site, deployed on its own
    .github/workflows/   ci.yml (app/** only), ffmpeg.yml (cached FFmpeg build), release.yml (tags vX.Y.Z)

The app and the website share nothing and are checked and released separately. Nothing outside `app/` triggers a Rust build.

## Install layout
One folder, per user (`%LOCALAPPDATA%\Programs\Clipper` when installed; anywhere for the zip):

    clipper.exe  clipper-recorder.exe  ffmpeg.exe  unins000.exe (installer only)
    models\kws\    keyword model
    licenses\      FFmpeg/x264 GPL texts and source link, sherpa-onnx, model, Rust crates

`unins000.exe` beside `clipper.exe` means installed; without it the app is the portable zip. The installer's shortcuts start `clipper.exe`, which starts the recorder if needed. Autostart is the `Clipper` value under `HKCU\...\Run`, pointing at `clipper-recorder.exe` only. `clipper-recorder.exe --quit` asks a running recorder to quit and waits up to 30 s; setup uses it before replacing files.

## Processes
**clipper-recorder** (always on) captures, detects, saves, and owns the tray icon, hotkeys and toast. It links no UI framework.
**clipper-app** (on demand) is the Tauri window. Its program is `clipper.exe`. It is single-instance, starts the recorder if none is running, and quits when closed or when the recorder exits (it watches the recorder's mutex).

They share only files. Writers use temp file + rename. Readers poll modification times (1 s) and tolerate missing or malformed files.

## Crates
| Crate | Owns | Windows APIs |
|---|---|---|
| `clipper-core` | Types, config, library, ring buffer, detector, learning, dev log | No |
| `clipper-win` | Program icon to PNG | Yes |
| `clipper-video` | Window capture, H.264 encoding, video features | Yes |
| `clipper-audio` | Per-process capture, categories, audio features, keyword spotting | Yes |
| `clipper-recorder` | Session lifecycle, saving, tray, hotkeys, toast, sound | Yes |
| `clipper-app` | UI, playback, trim, copy (Tauri 2) | Yes |

## Files
Root is `CLIPPER_HOME` if set (both trees under it), otherwise as below.

| Path | Writer | Content |
|---|---|---|
| `%APPDATA%\Clipper\config.json` | app | `Config` |
| `%APPDATA%\Clipper\learned.json` | app | per-game weights |
| `%APPDATA%\Clipper\status.json` | recorder | `Status`, every 2 s |
| `%APPDATA%\Clipper\devlogs\*.jsonl` | recorder | developer logs |
| `%APPDATA%\Clipper\models\kws\` | user | keyword model, used instead of the bundled `models\kws` |
| `%APPDATA%\Clipper\update.json` | app | last update check |
| `%USERPROFILE%\Videos\Clipper\<game_id>\<id>.mp4` (or the `clips_dir` folder from settings) | recorder | clip; the app replaces it when trimming |
| `%APPDATA%\Clipper\clips\<game_id>\<id>.json` | recorder creates, app updates | `ClipMeta` |
| `%APPDATA%\Clipper\pending\<id>.jpg` | recorder | preview of a clip still being saved |
| `%APPDATA%\Clipper\icons\game\<game_id>.png`, `icons\app\<exe>.png` | recorder, app | cached program icons, refreshed after 7 days |

`game_id` is the game's name made safe as a folder name (`library::folder_name`, case and spaces kept) and always equals `folder_name(game_name)`. The recorder picks the name from the window title (for shared hosts such as `hl2.exe`), the Steam or Epic manifest, the exe's product name, or the file name. `library::tidy` moves clips whose folder no longer matches; callers then move learned weights with `Learned::rename`. Tidy takes a lock file in the metadata folder, so the recorder and the app never run it at once.

The app serves icons at `http://clip.localhost/.icons/game/<game_id>.png` and `.icons/app/<exe>.png` (plain file names only, else 404).

Trimming re-encodes into `<id>.mp4.part`, then renames the original to `<id>.mp4.orig` and the part to `<id>.mp4`. The original stays for 10 s for undo, then goes to the Recycle Bin. At startup the app restores an `.orig` whose mp4 is missing, before tidy, and tidy counts an `.orig` as the video.

The metadata is written after the mp4, so its presence means the clip is complete. The thumbnail is the mp4's cover image. `library::tidy` drops metadata whose video is gone and moves files left by older versions. Clips still being recorded or saved are listed in `status.json` under the id the finished clip will have.

## Clock
All timestamps are `i64` microseconds from `clipper_core::clock::now_us()`, shared by every module in the recorder.

## Full disk
Below 500 MB free on the clips or temp drive the recorder stops capturing, says so in the status, tray and toast, and resumes by itself once half as much again is free.

## Data flow
    game window -> D3D11 capture -> 60 fps CFR -> NV12 -> MF H.264 -> SpillRing(video)
                                 \-> 4 fps small frame -> VideoFeat -\
    processes -> categories -> PCM -> SpillRing x4                   +-> Detector -> Saver -> ffmpeg -> mp4
                           \-> AudioFeat, phrases -------------------/

- Video: Annex B, 1920x1080 max (aspect kept, never upscaled), 60 fps CFR, 15 Mbps, 1 s keyframes, no B-frames, SPS/PPS before every keyframe. Pacing repeats the last frame, so raw H.264 needs no timestamps.
- Audio: 48 kHz s16le. Game and Other stereo, Chat and Mic mono. 100 ms chunks, continuous: gaps are filled with silence so sample count equals time. Restarting audio capture (a settings change, another game in front) keeps what is buffered, except the track of a mic or voice chat that was switched off.
- `SpillRing` holds 60 s in RAM. `set_retention` up to 180 s moves the excess to a temp file.
- Saving snapshots the rings from the keyframe at or before the start, writes temp files, and runs FFmpeg with video copied and audio encoded as AAC. Runs at below-normal priority on its own thread.

## FFmpeg
We ship our own `ffmpeg.exe`: static, GPL, only the codecs, filters and formats our argument lists use (list in `app/ffmpeg/build.sh`, one comment per entry says who needs it). It has no ffprobe. A new FFmpeg option in the code means a new entry there, or the feature fails at run time. The build is cached as a GitHub prerelease, see [Development](DEVELOPMENT.md#releasing).

## Logo
`design/logo.afdesign` is the source and `app/crates/clipper-app/ui/img/logo.svg` its export, which the app shows directly. After changing it, run `design/make-icons.mjs` to rebuild the `.ico` files of both programs and the tray.
