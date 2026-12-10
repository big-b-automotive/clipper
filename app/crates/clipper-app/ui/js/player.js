import { api } from './api.js';
import { store, refreshClips } from './store.js';
import { toast } from './toast.js';
import {
  h, icon, clear, append, clamp, timecode, clipTitle, videoUrl, keyOf,
} from './util.js';
import { createTrackAudio } from './trackaudio.js';
import { openMenu } from './menu.js';
import { startExport, cancelExport, exporting, drawProgress } from './exporter.js';

const MIN_TRIM = 0.5;
const FPS = 60; // Clips are 60 fps CFR (docs/ARCHITECTURE.md), so one frame is a fixed step.
const UNDO_MS = 5000;
const TRIM_UNDO_MS = 9500; // The backend allows 10 s; stop a little early so a late click never lies.

export function createPlayer({ exit, showHelp }) {
  const video = h('video', { class: 'video', preload: 'auto', playsinline: true, 'aria-label': 'Clip preview' });
  const note = h('div', { class: 'stage-note', hidden: true }, icon('speaker', 14),
    'Preview plays the full mix. Muting applies when you copy.');
  const exportBox = h('div', { class: 'export-box', hidden: true, role: 'status' });
  const flash = h('div', { class: 'flash', 'aria-hidden': 'true' });
  const stage = h('div', { class: 'stage' }, video, flash, note, exportBox);

  // Header
  const titleBtn = h('button', { class: 'title-btn', type: 'button', title: 'Rename', onclick: () => editTitle() });
  const titleWrap = h('div', { class: 'title-wrap' }, titleBtn);
  const pos = h('span', { class: 'pos' });
  const prevBtn = h('button', { class: 'icon-btn', type: 'button', 'aria-label': 'Previous clip (J)', title: 'Previous clip (J)', onclick: () => step(-1) }, icon('prev'));
  const nextBtn = h('button', { class: 'icon-btn', type: 'button', 'aria-label': 'Next clip (K)', title: 'Next clip (K)', onclick: () => step(1) }, icon('next'));
  const header = h('header', { class: 'p-head' },
    h('button', { class: 'btn ghost back', type: 'button', onclick: () => exit(), title: 'Back to library (Esc)' }, icon('back', 16), 'Library'),
    h('div', { class: 'p-title' }, titleWrap),
    h('div', { class: 'p-nav' }, pos, prevBtn, nextBtn,
      h('button', { class: 'icon-btn', type: 'button', 'aria-label': 'Show in folder', title: 'Show in folder', onclick: () => cur() && api.openFolder(cur()).catch((e) => toast(String(e), { kind: 'error' })) }, icon('folder')),
      h('button', { class: 'icon-btn', type: 'button', 'aria-label': 'Keyboard shortcuts (?)', title: 'Keyboard shortcuts (?)', onclick: () => showHelp() }, h('span', { class: 'q', text: '?' }))));

  // Timeline
  const fill = h('div', { class: 'tl-fill' });
  const dimL = h('div', { class: 'tl-dim l' });
  const dimR = h('div', { class: 'tl-dim r' });
  const region = h('div', { class: 'tl-region' });
  const playhead = h('div', { class: 'tl-head' });
  const mkHandle = (which) => h('div', {
    class: `tl-handle ${which}`, role: 'slider', tabindex: '0',
    'aria-label': which === 'start' ? 'Trim start' : 'Trim end',
  });
  const hStart = mkHandle('start');
  const hEnd = mkHandle('end');
  const track = h('div', { class: 'tl-track' }, fill, dimL, dimR, region, playhead, hStart, hEnd);
  const tl = h('div', { class: 'timeline' }, track);

  // Controls
  const playBtn = h('button', { class: 'play-btn', type: 'button', 'aria-label': 'Play (Space)', title: 'Play (Space)', onclick: () => toggle() }, icon('play', 20));
  const timeEl = h('div', { class: 'time' });
  const trimEl = h('div', { class: 'trim-info' });
  const trimBtn = h('button', { class: 'btn small', type: 'button', title: 'Cut the saved clip to this selection', onclick: () => doTrim() }, 'Trim');
  const resetTrim = h('button', { class: 'btn small ghost', type: 'button', onclick: () => { if (!trimBusy()) { trim.start = 0; trim.end = dur(); draw(); } } }, 'Reset');
  // Kept in the layout while hidden so the controls do not jump when a trim appears.
  const trimTools = h('div', { class: 'trim-tools off', inert: true, 'aria-hidden': 'true' }, trimEl, trimBtn, resetTrim);
  const volBtn = h('button', { class: 'icon-btn', type: 'button', 'aria-label': 'Mute preview (M)', title: 'Mute preview (M)', onclick: () => toggleVolume() }, icon('speaker'));
  // The preview plays the tracks separately when it can, so the track toggles are heard live.
  let previewMuted = false;
  const applyMute = () => { video.muted = previewMuted || audio.active || audio.pending; };
  const audio = createTrackAudio(video, applyMute);
  const muted = { game: false, chat: false, mic: false };
  const trackBtns = {};
  const mkTrack = (k, label, ic, key) => {
    const b = h('button', {
      class: 'track-toggle', type: 'button', 'aria-pressed': 'false',
      title: `${label} track in the copy (${key})`,
      onclick: () => { muted[k] = !muted[k]; drawTracks(); },
    }, icon(ic, 15), h('span', { text: label }), h('span', { class: 'sr-only', 'data-state': '' }));
    trackBtns[k] = b;
    return b;
  };
  const tracks = h('div', { class: 'tracks', role: 'group', 'aria-label': 'Tracks included in the copy' },
    mkTrack('game', 'Game', 'game', '1'), mkTrack('chat', 'Chat', 'chat', '2'), mkTrack('mic', 'Mic', 'mic', '3'));

  const controls = h('div', { class: 'controls' },
    h('div', { class: 'ctl-left' },
      playBtn,
      h('button', { class: 'icon-btn', type: 'button', 'aria-label': 'Back one frame (,)', title: 'Back one frame (,)', onclick: () => frame(-1) }, icon('stepBack')),
      h('button', { class: 'icon-btn', type: 'button', 'aria-label': 'Forward one frame (.)', title: 'Forward one frame (.)', onclick: () => frame(1) }, icon('stepFwd')),
      timeEl, volBtn),
    h('div', { class: 'ctl-mid' }, tracks),
    h('div', { class: 'ctl-right' },
      trimTools));

  // Actions
  const delBtn = h('button', { class: 'btn danger', type: 'button', title: 'Delete (Del)', onclick: () => doDelete() }, icon('trash', 16), 'Delete');
  const discordBtn = h('button', { class: 'btn', type: 'button', title: 'Copy for Discord, under 20 MB (Ctrl+C)', onclick: () => doCopy('discord') }, icon('copy', 16), 'Copy for Discord');
  const origBtn = h('button', { class: 'btn', type: 'button', title: 'Copy original quality (Ctrl+Shift+C)', onclick: () => doCopy('original') }, icon('copy', 16), 'Copy original');
  const keepBtn = h('button', { class: 'btn primary', type: 'button', title: 'Keep (Enter)', onclick: () => doKeep() }, icon('check', 16), 'Keep');
  const actions = h('div', { class: 'actions' }, delBtn, h('div', { class: 'spacer' }), discordBtn, origBtn, keepBtn);

  const dock = h('div', { class: 'dock' }, tl, controls, actions);
  const el = h('section', { class: 'player', 'aria-label': 'Review' }, header, stage, dock);

  // State
  let queue = []; // keys, snapshot at entry
  let curKey = null;
  const trim = { start: 0, end: 0 };
  let metaReady = false;
  let raf = 0;
  let hiddenAt = null; // playback position saved while the video is unloaded
  let lastDelete = null;
  let trimming = null; // { key } while trim_clip runs for that clip

  const trimBusy = () => trimming != null && trimming.key === curKey;

  const cur = () => store.clips.find((c) => keyOf(c) === curKey) || null;
  const dur = () => (Number.isFinite(video.duration) && video.duration > 0 ? video.duration : (cur()?.duration_s || 0));
  const busy = () => exporting() || trimBusy();

  // ---- loading
  function load(clip) {
    curKey = keyOf(clip);
    metaReady = false;
    muted.game = muted.chat = muted.mic = false;
    trim.start = 0;
    trim.end = clip.duration_s;
    hiddenAt = null;
    // While this clip is being trimmed the file is being replaced; the finished trim reloads it.
    if (trimBusy()) {
      unload();
      showBusy('Trimming…');
    } else {
      if (!exporting()) hideProgress(); // a "Trimming…" box from another clip must not linger
      video.src = videoUrl(clip);
      audio.load(clip);
      video.play().catch(() => {});
    }
    drawHeader();
    drawTracks();
    draw();
    drawBusy();
  }

  // Release the file so Windows lets the backend replace it.
  function unload() {
    cancelAnimationFrame(raf);
    video.pause();
    video.removeAttribute('src');
    audio.release();
    video.load();
    metaReady = false;
  }

  video.addEventListener('loadedmetadata', () => {
    metaReady = true;
    const d = dur();
    // Container length can differ slightly from the recorded estimate; whole-clip trim follows it.
    if (trim.start === 0 && Math.abs(trim.end - (cur()?.duration_s || 0)) < 1e-6) trim.end = d;
    trim.end = Math.min(trim.end, d);
    if (hiddenAt != null) { video.currentTime = hiddenAt; hiddenAt = null; }
    draw();
  });
  video.addEventListener('play', () => { drawPlay(); loop(); });
  video.addEventListener('pause', drawPlay);
  video.addEventListener('seeked', draw);
  video.addEventListener('click', () => toggle());
  video.addEventListener('error', () => {
    if (video.getAttribute('src')) toast("This clip can't be played.", { kind: 'error' });
  });

  function loop() {
    cancelAnimationFrame(raf);
    const tick = () => {
      // Preview loops inside the trim so you hear exactly what you will copy.
      if (!video.paused && video.currentTime >= trim.end - 0.02) {
        video.currentTime = trim.start;
      }
      draw(true);
      if (!video.paused && !document.hidden) raf = requestAnimationFrame(tick);
    };
    raf = requestAnimationFrame(tick);
  }

  function toggle() {
    if (!video.src) return;
    if (video.paused) {
      if (video.currentTime >= trim.end - 0.05 || video.currentTime < trim.start) video.currentTime = trim.start;
      video.play().catch(() => {});
    } else video.pause();
  }

  function seek(t) {
    if (trimBusy()) return;
    video.currentTime = clamp(t, 0, dur());
    draw(true);
  }

  function frame(dir) {
    video.pause();
    seek(video.currentTime + dir / FPS);
  }

  function setIn() {
    if (trimBusy()) return;
    trim.start = clamp(video.currentTime, 0, trim.end - MIN_TRIM);
    draw();
  }
  function setOut() {
    if (trimBusy()) return;
    trim.end = clamp(video.currentTime, trim.start + MIN_TRIM, dur());
    draw();
  }
  function toggleVolume() {
    previewMuted = !previewMuted;
    applyMute();
    audio.setMaster(previewMuted);
    clear(volBtn).append(icon(previewMuted ? 'speakerOff' : 'speaker'));
    volBtn.setAttribute('aria-pressed', String(previewMuted));
  }

  // ---- drawing
  function drawPlay() {
    clear(playBtn).append(icon(video.paused ? 'play' : 'pause', 20));
    const label = video.paused ? 'Play (Space)' : 'Pause (Space)';
    playBtn.setAttribute('aria-label', label);
    playBtn.title = label;
  }

  function drawTracks() {
    let any = false;
    for (const [k, b] of Object.entries(trackBtns)) {
      audio.setMuted(k, muted[k]);
      b.setAttribute('aria-pressed', String(muted[k]));
      b.classList.toggle('muted', muted[k]);
      b.querySelector('.icon').replaceWith(icon(muted[k] ? 'speakerOff' : { game: 'game', chat: 'chat', mic: 'mic' }[k], 15));
      b.querySelector('[data-state]').textContent = muted[k] ? ' muted in copy' : ' included in copy';
      any = any || muted[k];
    }
    note.hidden = !any;
  }

  function drawHeader() {
    const c = cur();
    if (!c) return;
    clear(titleBtn).append(h('span', { text: clipTitle(c) }));
    const todo = queue.map((k) => store.clips.find((x) => keyOf(x) === k)).filter((x) => x && x.review === 'unreviewed');
    const idx = queue.indexOf(curKey);
    pos.textContent = queue.length > 1 ? `${idx + 1} of ${queue.length}` + (todo.length ? `, ${todo.length} to review` : '') : '';
    prevBtn.disabled = idx <= 0;
    nextBtn.disabled = idx < 0 || idx >= queue.length - 1;
    keepBtn.hidden = c.review === 'kept';
  }

  function draw(light = false) {
    const d = dur() || 1;
    const t = video.currentTime || 0;
    const pct = (x) => `${clamp(x / d, 0, 1) * 100}%`;
    playhead.style.left = pct(t);
    fill.style.width = pct(t);
    if (light && !video.paused) { timeEl.textContent = `${timecode(t)} / ${timecode(d)}`; return; }
    dimL.style.width = pct(trim.start);
    dimR.style.width = `${100 - clamp(trim.end / d, 0, 1) * 100}%`;
    region.style.left = pct(trim.start);
    region.style.width = `${clamp((trim.end - trim.start) / d, 0, 1) * 100}%`;
    hStart.style.left = pct(trim.start);
    hEnd.style.left = pct(trim.end);
    for (const [hd, v, lo, hi] of [[hStart, trim.start, 0, trim.end - MIN_TRIM], [hEnd, trim.end, trim.start + MIN_TRIM, d]]) {
      hd.setAttribute('aria-valuemin', lo.toFixed(2));
      hd.setAttribute('aria-valuemax', hi.toFixed(2));
      hd.setAttribute('aria-valuenow', v.toFixed(2));
      hd.setAttribute('aria-valuetext', `${timecode(v)}`);
    }
    // Ticks every second, stronger every five; spacing follows the clip length.
    const w = track.clientWidth || 1;
    track.style.setProperty('--tick', `${w / d}px`);
    timeEl.textContent = `${timecode(t)} / ${timecode(d)}`;
    const len = trim.end - trim.start;
    const whole = isWhole();
    // Same shape of text while hidden, so the reserved width matches.
    trimEl.textContent = `Trim ${timecode(whole ? 0 : trim.start)} to ${timecode(whole ? 0 : trim.end)}, ${(whole ? 0 : len).toFixed(1)} s`;
    trimTools.classList.toggle('off', whole);
    trimTools.inert = whole;
    trimTools.setAttribute('aria-hidden', String(whole));
  }

  function isWhole() {
    const d = dur();
    return trim.start < 0.05 && trim.end > d - 0.05;
  }

  // ---- timeline pointer handling
  const timeAt = (e) => {
    const r = track.getBoundingClientRect();
    return clamp((e.clientX - r.left) / r.width, 0, 1) * dur();
  };
  let scrub = false;
  track.addEventListener('pointerdown', (e) => {
    if (e.target === hStart || e.target === hEnd || e.button !== 0 || trimBusy()) return;
    scrub = true;
    track.setPointerCapture(e.pointerId);
    seek(timeAt(e));
  });
  track.addEventListener('pointermove', (e) => { if (scrub) seek(timeAt(e)); });
  const endScrub = () => { scrub = false; };
  track.addEventListener('pointerup', endScrub);
  track.addEventListener('pointercancel', endScrub);

  for (const [hd, which] of [[hStart, 'start'], [hEnd, 'end']]) {
    let dragging = false;
    hd.addEventListener('pointerdown', (e) => {
      if (e.button !== 0 || trimBusy()) return;
      dragging = true;
      hd.setPointerCapture(e.pointerId);
      hd.focus();
      video.pause();
      e.preventDefault();
    });
    hd.addEventListener('pointermove', (e) => {
      if (!dragging || trimBusy()) return;
      const t = timeAt(e);
      if (which === 'start') trim.start = clamp(t, 0, trim.end - MIN_TRIM);
      else trim.end = clamp(t, trim.start + MIN_TRIM, dur());
      // Show the frame under the handle so the cut point is visible while dragging.
      video.currentTime = which === 'start' ? trim.start : Math.max(trim.start, trim.end - 1 / FPS);
      draw();
    });
    const up = () => { dragging = false; };
    hd.addEventListener('pointerup', up);
    hd.addEventListener('pointercancel', up);
    hd.addEventListener('keydown', (e) => {
      const stepS = e.shiftKey ? 1 : 0.1;
      let dlt = 0;
      if (e.key === 'ArrowLeft') dlt = -stepS;
      else if (e.key === 'ArrowRight') dlt = stepS;
      else return;
      e.preventDefault();
      e.stopPropagation();
      if (trimBusy()) return;
      if (which === 'start') trim.start = clamp(trim.start + dlt, 0, trim.end - MIN_TRIM);
      else trim.end = clamp(trim.end + dlt, trim.start + MIN_TRIM, dur());
      video.pause();
      video.currentTime = which === 'start' ? trim.start : Math.max(trim.start, trim.end - 1 / FPS);
      draw();
    });
  }

  // ---- title editing
  function editTitle() {
    const c = cur();
    if (!c || titleWrap.querySelector('input')) return;
    const input = h('input', { class: 'title-input', type: 'text', maxlength: '80', value: c.title || '', placeholder: clipTitle(c), 'aria-label': 'Clip title' });
    let done = false;
    const finish = async (save) => {
      if (done) return;
      done = true;
      input.remove();
      titleBtn.hidden = false;
      if (save && input.value.trim() !== (c.title || '')) {
        try {
          await api.rename(c, input.value);
          c.title = input.value.trim() || null; // reflect at once; the next poll confirms
          drawHeader();
        } catch (e) { toast(String(e), { kind: 'error' }); }
      }
      el.focus({ preventScroll: true });
    };
    input.addEventListener('keydown', (e) => {
      e.stopPropagation();
      if (e.key === 'Enter') finish(true);
      else if (e.key === 'Escape') finish(false);
    });
    input.addEventListener('blur', () => finish(true));
    titleBtn.hidden = true;
    titleWrap.append(input);
    input.focus();
    input.select();
  }

  // ---- clip menu (right-click on the picture): the library's menu without Open
  video.addEventListener('contextmenu', (e) => {
    e.preventDefault();
    const c = cur();
    if (!c) return;
    openMenu({
      x: e.clientX, y: e.clientY,
      items: [
        { label: 'Rename', icon: 'edit', run: editTitle },
        { label: 'Copy for Discord', icon: 'copy', run: () => doCopy('discord') },
        { label: 'Copy original', icon: 'copy', run: () => doCopy('original') },
        { label: 'Show in File Explorer', icon: 'folder', run: () => api.openFolder(c).catch((err) => toast(String(err), { kind: 'error' })) },
        '-',
        c.review === 'unreviewed' && { label: 'Keep', icon: 'check', run: doKeep },
        '-',
        { label: 'Delete', icon: 'trash', danger: true, run: doDelete },
      ],
    });
  });

  // ---- navigation
  function advance(fromKey) {
    const idx = queue.indexOf(fromKey);
    const pending = (k) => {
      const c = store.clips.find((x) => keyOf(x) === k);
      return c && c.review === 'unreviewed' && k !== fromKey;
    };
    const after = queue.slice(idx + 1).find(pending);
    const before = queue.slice(0, Math.max(idx, 0)).reverse().find(pending);
    const next = after || before;
    if (next) openKey(next);
    else {
      toast("All caught up. Nothing left to review.");
      exit();
    }
  }

  function step(dir) {
    const idx = queue.indexOf(curKey);
    for (let i = idx + dir; i >= 0 && i < queue.length; i += dir) {
      if (store.clips.some((c) => keyOf(c) === queue[i])) return openKey(queue[i]);
    }
  }

  function openKey(k) {
    const c = store.clips.find((x) => keyOf(x) === k);
    if (c) load(c);
  }

  // ---- actions
  async function doKeep() {
    const c = cur();
    if (!c || busy()) return;
    try {
      if (c.review !== 'kept') {
        await api.keep(c);
        c.review = 'kept';
        store.unreviewed = Math.max(0, store.unreviewed - 1);
        toast('Kept');
      }
      advance(keyOf(c));
    } catch (e) { toast(String(e), { kind: 'error' }); }
  }

  async function doDelete() {
    const c = cur();
    if (!c || busy()) return;
    const key = keyOf(c);
    const snapshot = { ...c };
    try {
      await api.remove(c);
    } catch (e) { return toast(String(e), { kind: 'error' }); }
    // Hide it locally right away; the backend hides it from the next listing too.
    store.clips = store.clips.filter((x) => keyOf(x) !== key);
    if (c.review === 'unreviewed') store.unreviewed = Math.max(0, store.unreviewed - 1);
    const idx = queue.indexOf(key);
    queue = queue.filter((k) => k !== key);
    lastDelete = snapshot;
    toast('Deleted', {
      ms: UNDO_MS, countdown: true,
      action: { label: 'Undo', run: () => undoDelete(snapshot, idx) },
    });
    advanceFromRemoved(idx);
  }

  function advanceFromRemoved(idx) {
    const pending = (k) => {
      const c = store.clips.find((x) => keyOf(x) === k);
      return c && c.review === 'unreviewed';
    };
    const next = queue.slice(idx).find(pending) || queue.slice(0, idx).reverse().find(pending);
    if (next) openKey(next);
    else { toast('All caught up. Nothing left to review.'); exit(); }
  }

  async function undoDelete(snapshot, idx) {
    const ok = await api.undoRemove(snapshot).catch(() => false);
    lastDelete = null;
    if (!ok) return toast('Too late, that clip was already deleted.', { kind: 'error' });
    const k = keyOf(snapshot);
    store.clips.push(snapshot);
    store.clips.sort((a, b) => b.created_unix - a.created_unix);
    if (!queue.includes(k)) queue.splice(Math.min(idx ?? queue.length, queue.length), 0, k);
    if (snapshot.review === 'unreviewed') store.unreviewed += 1;
    toast('Restored');
    // Return to the clip so the undo feels like a rewind.
    if (!el.hidden) openKey(k);
  }

  function doCopy(mode) {
    const c = cur();
    if (!c || busy()) return;
    video.pause();
    startExport(c, { start: trim.start, end: trim.end, muted: { ...muted }, mode }, {
      progress: (label, pct, note) => { showProgress(label, pct, note); drawBusy(); },
      end: () => { hideProgress(); drawBusy(); },
    });
  }

  // Permanently cut the saved clip to the selection.
  async function doTrim() {
    const c = cur();
    if (!c || busy() || isWhole()) return;
    const key = keyOf(c);
    const { start, end } = trim;
    const at = video.currentTime;
    const mine = { key };
    trimming = mine;
    unload(); // Windows would refuse to replace a file the video element still holds
    showBusy('Trimming…');
    drawBusy();
    let failure = null;
    try { await api.trim(c, start, end); } catch (e) { failure = e; }
    // Fresh bytes and duration, so the player URL changes with the file.
    if (!failure) await refreshClips();
    if (trimming === mine) trimming = null;
    // The user may have moved on while this ran: only touch the player if it still shows this clip.
    const here = curKey === key && !el.hidden;
    if (here) {
      hideProgress();
      const fresh = cur();
      if (fresh) {
        load(fresh);
        if (failure) { // Keep the selection they had.
          trim.start = start;
          trim.end = end;
          hiddenAt = at;
          draw();
        }
      }
    }
    drawBusy();
    if (failure) return toast(String(failure), { kind: 'error', ms: 6000 });
    toast('Clip trimmed', {
      ms: TRIM_UNDO_MS, countdown: true,
      action: { label: 'Undo', run: () => undoTrim({ game_id: c.game_id, id: c.id }) },
    });
  }

  async function undoTrim(ref) {
    const key = keyOf(ref);
    if (trimming && trimming.key === key) return toast('Wait for the trim to finish.', { kind: 'error' });
    const ok = await api.undoTrim(ref).catch(() => false);
    if (!ok) return toast('Too late, that trim can no longer be undone.', { kind: 'error' });
    await refreshClips();
    toast('Trim undone');
    if (curKey === key && !el.hidden && !trimming) {
      const fresh = cur();
      if (fresh) load(fresh);
    }
  }

  function showBusy(label) {
    exportBox.hidden = false;
    append(clear(exportBox), [
      h('div', { class: 'export-top' }, h('span', { class: 'export-label', text: label })),
      h('div', { class: 'bar indeterminate', role: 'progressbar', 'aria-label': label }, h('div', { class: 'bar-fill' }))]);
  }

  const showProgress = (label, pct, note) => drawProgress(exportBox, label, pct, note);
  function hideProgress() { exportBox.hidden = true; clear(exportBox); }
  function drawBusy() {
    for (const b of [discordBtn, origBtn, keepBtn, delBtn, trimBtn, resetTrim]) b.disabled = busy();
    const tb = trimBusy();
    for (const hd of [hStart, hEnd]) {
      hd.setAttribute('tabindex', tb ? '-1' : '0');
      hd.setAttribute('aria-disabled', String(tb));
    }
    track.classList.toggle('locked', tb);
  }
  // ---- visibility: unload the video while the window is hidden
  function onHidden() {
    if (el.hidden || !video.getAttribute('src')) return;
    hiddenAt = video.currentTime;
    video.pause();
    video.removeAttribute('src');
    audio.release();
    video.load();
  }
  function onVisible() {
    if (el.hidden || video.getAttribute('src') || hiddenAt == null || trimBusy()) return;
    const c = cur();
    if (c) video.src = videoUrl(c);
      audio.load(c);
  }

  function onKey(e) {
    const k = e.key;
    const ctrl = e.ctrlKey || e.metaKey;
    if (trimBusy()) {
      // The file is being rewritten: only moving between clips or leaving is safe.
      if (ctrl || e.altKey) return false;
      const nav = { j: -1, J: -1, ArrowDown: -1, k: 1, K: 1, ArrowUp: 1 }[k];
      if (nav) step(nav);
      else if (k === 'Escape') exit();
      else if (k !== ' ' && k !== 'Enter' && k !== 'Delete' && k !== 'Backspace') return false;
      e.preventDefault();
      return true;
    }
    if (ctrl && (k === 'c' || k === 'C')) { e.preventDefault(); doCopy(e.shiftKey ? 'original' : 'discord'); return true; }
    if (ctrl && (k === 'z' || k === 'Z') && lastDelete) { e.preventDefault(); undoDelete(lastDelete, undefined); return true; }
    if (ctrl || e.altKey) return false;
    switch (k) {
      case ' ': toggle(); break;
      case 'Enter': doKeep(); break;
      case 'Delete': case 'Backspace': doDelete(); break;
      case 'j': case 'J': case 'ArrowDown': step(-1); break;
      case 'k': case 'K': case 'ArrowUp': step(1); break;
      case 'ArrowLeft': seek(video.currentTime - (e.shiftKey ? 5 : 1)); break;
      case 'ArrowRight': seek(video.currentTime + (e.shiftKey ? 5 : 1)); break;
      case ',': case '<': frame(-1); break;
      case '.': case '>': frame(1); break;
      case 'i': case 'I': setIn(); break;
      case 'o': case 'O': setOut(); break;
      case 'm': case 'M': toggleVolume(); break;
      case '1': muted.game = !muted.game; drawTracks(); break;
      case '2': muted.chat = !muted.chat; drawTracks(); break;
      case '3': muted.mic = !muted.mic; drawTracks(); break;
      case 'Escape':
        if (busy()) cancelExport(); else exit();
        break;
      default: return false;
    }
    e.preventDefault();
    return true;
  }

  return {
    el,
    open(clip, clips) {
      queue = clips.map(keyOf);
      el.hidden = false;
      load(clip);
      drawBusy();
    },
    leave() {
      cancelAnimationFrame(raf);
      video.pause();
      video.removeAttribute('src');
    audio.release();
      video.load();
      curKey = null;
    },
    onKey,
    onHidden,
    onVisible,
    /** Called when the clip list changes while reviewing. */
    onClips() { if (curKey && !el.hidden) { drawHeader(); } },
  };
}
