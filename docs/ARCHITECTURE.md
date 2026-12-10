# Architecture

## Processes
**clipper-recorder** (always on) captures, detects, saves, and owns the tray icon, hotkeys and toast. It links no UI framework.
**clipper-app** (on demand) is the Tauri window. It is single-instance and quits when closed. `clipper-app --review <game-id>` opens on that game's unreviewed clips.

They share only files. Writers use temp file + rename. Readers poll modification times (1 s) and tolerate missing or malformed files.

## Crates
| Crate | Owns | Windows APIs |
|---|---|---|
| `clipper-core` | Types, config, library, ring buffer, detector, learning, dev log | No |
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
| `%APPDATA%\Clipper\models\kws\` | user | keyword model |
| `%USERPROFILE%\Videos\Clipper\<game>\<id>.mp4` | recorder | clip |
| `%APPDATA%\Clipper\clips\<game_id>\<id>.json` | recorder creates, app updates | `ClipMeta` |
| `%APPDATA%\Clipper\pending\<id>.jpg` | recorder | preview of a clip still being saved |

The metadata is written after the mp4, so its presence means the clip is complete. The thumbnail is the mp4's cover image. `library::tidy` drops metadata whose video is gone and moves files left by older versions. Clips still being recorded or saved are listed in `status.json` under the id the finished clip will have.

## Clock
All timestamps are `i64` microseconds from `clipper_core::clock::now_us()`, shared by every module in the recorder.

## Data flow
    game window -> D3D11 capture -> 60 fps CFR -> NV12 -> MF H.264 -> SpillRing(video)
                                 \-> 4 fps small frame -> VideoFeat -\
    processes -> categories -> PCM -> SpillRing x4                   +-> Detector -> Saver -> ffmpeg -> mp4
                           \-> AudioFeat, phrases -------------------/

- Video: Annex B, 1920x1080 max (aspect kept, never upscaled), 60 fps CFR, 15 Mbps, 1 s keyframes, no B-frames, SPS/PPS before every keyframe. Pacing repeats the last frame, so raw H.264 needs no timestamps.
- Audio: 48 kHz s16le. Game and Other stereo, Chat and Mic mono. 100 ms chunks, continuous: gaps are filled with silence so sample count equals time.
- `SpillRing` holds 60 s in RAM. `set_retention` up to 180 s moves the excess to a temp file.
- Saving snapshots the rings from the keyframe at or before the start, writes temp files, and runs FFmpeg with video copied and audio encoded as AAC. Runs at below-normal priority on its own thread.

## Contracts
The public signatures in each crate's `lib.rs` are the contract between modules. Change them only together with every caller.
