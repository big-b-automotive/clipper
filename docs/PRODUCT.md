# Product

## LIPS
| Principle | Meaning here |
|---|---|
| **Lightweight** | While recording: < 2% total CPU, < 250 MB RAM (including the replay buffer), < 3% FPS loss. Near zero when no game is focused. |
| **Intuitive** | Works with no setup. |
| **Pretty** | A polished app and a toast worth seeing. |
| **Smart** | Finds moments in any game and adapts to what you watch and delete. |

Breaking the Lightweight budget is a bug.

## Behavior
- **Records only while a game is focused.** Focusing any other app pauses capture and all audio, including the mic, so nothing private enters the buffer. The game stays detected and shows as "in the background".
- **Desktop capture** records the screen the game is on (else the main one), or the screen chosen in settings from a picture of each. If the chosen screen is unplugged the picture is black; another screen is never substituted.
- **Auto-clips** run 15-45 seconds, or longer when a heads-up phrase extends the start. Nearby moments merge.
- **Save hotkey** (Ctrl+Shift+F10) saves the last 30 seconds plus the next 8, so the moment is not cut off. Saying "clip that" does the same. If the game closes or loses focus first, the clip is saved with what there is.
- **On a clip:** a small toast and a subtle sound. Neither may appear in a recording. We never inject into games (anti-cheat risk), so the toast may not show over exclusive fullscreen.
- **No approval step:** a saved clip is simply in the library. Unwatched ones are marked New. The app never opens by itself after a game.
- **Trim** cuts the clip's own file for good (re-encoded, all tracks and the cover kept). Undo works for 10 seconds; then the original goes to the Recycle Bin.
- **Folders and icons:** each game has its own folder named after the game, with its icon shown in the library.
- **In the app:** play, delete, trim, mute tracks, copy a file under Discord's 20 MB limit (we aim below 19.5 MB).
- **Storage:** no size limit by default, and clips never expire. With a limit set, the oldest unwatched clips go first, then the oldest watched ones; unwatched clips from the last day go only if nothing else is left. Everything removed, by the user or the limit, goes to the Recycle Bin.

## Audio tracks in a clip
1. **Mix** (game + chat + mic). First, because many players only play one track.
2. **Game**
3. **Chat**
4. **Mic**
5. **Other** (music, browsers; never in the mix, never used for detection)

## Privacy
Everything stays on the PC: no account, upload or telemetry. The only network use is the optional check for a new version, which asks GitHub for the latest release and sends nothing about you or your clips.

## Not doing
Injected overlays, uploading, accounts, montage editing, HDR, VR, per-game detection packs.

## Later
AMD and Intel verification, code-signing the installer, transcribing saved clips for search.
