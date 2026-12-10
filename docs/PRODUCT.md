# Product

## LIPS
| Principle | Meaning here |
|---|---|
| **Lightweight** | While recording: < 2% total CPU, < 250 MB RAM (including the replay buffer), < 3% FPS loss. Near zero when no game is focused. |
| **Intuitive** | Works with no setup. One sensitivity slider, never per-game sliders. |
| **Pretty** | A polished app and a toast worth seeing. |
| **Smart** | Finds moments in any game and adapts to what you keep and delete. |

Breaking the Lightweight budget is a bug.

## Behavior
- **Records only while a game is focused.** Focusing any other app pauses capture and all audio, including the mic, so nothing private enters the buffer.
- **Auto-clips** run 15-45 seconds, or longer when a heads-up phrase extends the start. Nearby moments merge.
- **Save hotkey** (Ctrl+Shift+F10) saves the last 30 seconds.
- **On a clip:** a small toast and a subtle sound. Neither may appear in a recording. We never inject into games (anti-cheat risk), so the toast may not show over exclusive fullscreen.
- **Review:** when a game closes after producing clips, the app opens to them.
- **In the app:** play, keep, delete, trim, mute tracks, copy a file under Discord's 10 MB limit.
- **Storage:** 10 GB cap. Unreviewed clips expire after 7 days. Over the cap, the lowest-scored unreviewed clips go first. **Kept clips are never deleted automatically.** User deletes go to the Recycle Bin.

## Audio tracks in a clip
1. **Mix** (game + chat + mic). First, because many players only play one track.
2. **Game**
3. **Chat**
4. **Mic**
5. **Other** (music, browsers; never in the mix, never used for detection)

## Not doing
Injected overlays, uploading, accounts, montage editing, HDR, VR, per-game detection packs.

## Later
AMD and Intel verification, installer and bundled FFmpeg, transcribing saved clips for search.
