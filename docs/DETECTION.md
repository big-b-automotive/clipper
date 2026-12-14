# Detection

Audio proposes, video vetoes, hindsight decides. All thresholds live in one `Tuning` struct, so they can be adjusted using developer-mode logs.

## Input
A `FeatureFrame` every 250 ms: loudness, spectral flux and voice likelihood for game, chat and mic; luma, motion, flash and cut for video. Plus phrase hits and hotkeys.

## Scoring
1. **Baseline.** Each signal is compared with its own rolling median and spread (MAD) over 2 minutes, so a loud game is not permanently "notable". No automatic triggers in the first 20 seconds.
2. **Signals**, each 0-1: mic excitement, chat excitement, game audio spike, visual change. Mic weighs most. Mic and chat only count when they sound like voice. The Other track is ignored.
3. **Trigger** on one very strong *audio* signal, or two moderate signals within 4 seconds. Visual change never triggers alone, and is weighted low (many games' best moments look ordinary), so it only counts as a moderate signal at high sensitivity.
4. **Veto** loading screens, menus and fades (frozen or near-black video), and unfocused time. Visual vetoes do not block strong mic reactions: laughing at a loading screen is still a moment.
5. **Hindsight.** Wait 10 seconds after the last trigger, merging further ones, then trim from 8 seconds before the first to 5 after the last, clamped to 15-45 seconds. Cooldown prevents duplicate clips.

Sensitivity (0-1) scales the thresholds.

## Triggers
One master switch (`auto_clip`) covers everything that clips without a key press. Under it, `clip_mic`, `clip_chat`, `clip_game` and `clip_phrases` choose what may. A switched-off signal cannot start or extend a clip, except when a phrase asks for it: after a heads-up, or to back up a friend's "clip that", every signal counts. The hotkey always works.

## Phrases
A keyword spotter (sherpa-onnx, offline) listens to mic and chat.

| Role | Example | Effect |
|---|---|---|
| **Heads-up** | "clutch" | Never clips alone. For 90 seconds, one moderate audio signal suffices, and the clip starts at the phrase. The buffer spills to disk to reach back that far. If no moment follows, nothing is saved. |
| **Clip-it** | "clip that" | From mic: same as the save hotkey. From chat: one moderate signal. |

Use short phrases, not whole sentences. Single words are fine for heads-ups, which never clip alone, but risky for clip-it phrases. Releases include the model. From source, unpack `sherpa-onnx-kws-zipformer-gigaspeech-3.3M-2024-01-01` (17.6 MB, from the sherpa-onnx `kws-models` GitHub release) so its files sit directly in `%APPDATA%\Clipper\models\kws`. Without it, everything else works.

## Learning
Watching or deleting a clip nudges per-game weights for the signals behind that clip, bounded to 0.5x-1.5x so one bad evening cannot wreck it. A clip counts once, after two seconds of playing it (half of a shorter one); deleting a watched clip takes that back and counts against it. Removal by the size limit is not feedback. Manual clips are not feedback. One button resets.

## Developer mode
Opt-in. Logs feature frames, phrase hits, triggers and "good moment" marks as JSONL (a few MB per hour, no audio or video). Replay with:

    cargo run -p clipper-core --example replay -- <session.jsonl> [sensitivity]

It reports moments caught, moments missed, and extra clips per hour. Mark moments even if they were already clipped, or misses cannot be counted.

## Known limits
Quiet plays without a reaction are missed; that is what the hotkey is for. Speakers bleed game audio into the mic; use headphones. Browser-based voice chat counts as Other.
