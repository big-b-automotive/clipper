import { api } from './api.js';
import { store } from './store.js';
import { toast } from './toast.js';
import {
  h, icon, clear, append, clamp, timecode, REASONS, clipTitle, videoUrl, keyOf, bytes,
} from './util.js';

const MIN_TRIM = 0.5;
const FPS = 60; // Clips are 60 fps CFR (docs/ARCHITECTURE.md), so one frame is a fixed step.
const UNDO_MS = 5000;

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
  const chipsEl = h('div', { class: 'chips' });
  const pos = h('span', { class: 'pos' });
  const prevBtn = h('button', { class: 'icon-btn', type: 'button', 'aria-label': 'Previous clip (J)', title: 'Previous clip (J)', onclick: () => step(-1) }, icon('prev'));
  const nextBtn = h('button', { class: 'icon-btn', type: 'button', 'aria-label': 'Next clip (K)', title: 'Next clip (K)', onclick: () => step(1) }, icon('next'));
  const header = h('header', { class: 'p-head' },
    h('button', { class: 'btn ghost back', type: 'button', onclick: () => exit(), title: 'Back to library (Esc)' }, icon('back', 16), 'Library'),
    h('div', { class: 'p-title' }, titleWrap, chipsEl),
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
  const resetTrim = h('button', { class: 'btn small ghost', type: 'button', onclick: () => { trim.start = 0; trim.end = dur(); draw(); } }, 'Reset trim');
  const volBtn = h('button', { class: 'icon-btn', type: 'button', 'aria-label': 'Mute preview (M)', title: 'Mute preview (M)', onclick: () => toggleVolume() }, icon('speaker'));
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
      trimEl,
      h('button', { class: 'btn small', type: 'button', title: 'Set start here (I)', onclick: () => setIn() }, 'Set start'),
      h('button', { class: 'btn small', type: 'button', title: 'Set end here (O)', onclick: () => setOut() }, 'Set end'),
      resetTrim));

  // Actions
  const delBtn = h('button', { class: 'btn danger', type: 'button', title: 'Delete (Del)', onclick: () => doDelete() }, icon('trash', 16), 'Delete');
  const discordBtn = h('button', { class: 'btn', type: 'button', title: 'Copy for Discord, under 10 MB (Ctrl+C)', onclick: () => doCopy('discord') }, icon('copy', 16), 'Copy for Discord');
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
  let job = null;
  let hiddenAt = null; // playback position saved while the video is unloaded
  let lastDelete = null;

  const cur = () => store.clips.find((c) => keyOf(c) === curKey) || null;
  const dur = () => (Number.isFinite(video.duration) && video.duration > 0 ? video.duration : (cur()?.duration_s || 0));
  const busy = () => job != null;

  // ---- loading
  function load(clip) {
    curKey = keyOf(clip);
    metaReady = false;
    muted.game = muted.chat = muted.mic = false;
    trim.start = 0;
    trim.end = clip.duration_s;
    hiddenAt = null;
    video.src = videoUrl(clip);
    video.play().catch(() => {});
    drawHeader();
    drawTracks();
    draw();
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
    video.currentTime = clamp(t, 0, dur());
    draw(true);
  }

  function frame(dir) {
    video.pause();
    seek(video.currentTime + dir / FPS);
  }

  function setIn() {
    trim.start = clamp(video.currentTime, 0, trim.end - MIN_TRIM);
    draw();
  }
  function setOut() {
    trim.end = clamp(video.currentTime, trim.start + MIN_TRIM, dur());
    draw();
  }
  function toggleVolume() {
    video.muted = !video.muted;
    clear(volBtn).append(icon(video.muted ? 'speakerOff' : 'speaker'));
    volBtn.setAttribute('aria-pressed', String(video.muted));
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
    append(clear(chipsEl), [
      h('span', { class: `status-tag ${c.review}`, text: c.review === 'kept' ? 'Kept' : 'New' }),
      c.reasons.map((r) => h('span', { class: `chip r-${r}`, text: REASONS[r] || r }))]);
    const todo = queue.map((k) => store.clips.find((x) => keyOf(x) === k)).filter((x) => x && x.review === 'unreviewed');
    const idx = queue.indexOf(curKey);
    pos.textContent = queue.length > 1 ? `${idx + 1} of ${queue.length}` + (todo.length ? `, ${todo.length} to review` : '') : '';
    prevBtn.disabled = idx <= 0;
    nextBtn.disabled = idx < 0 || idx >= queue.length - 1;
    keepBtn.classList.toggle('done', c.review === 'kept');
    clear(keepBtn).append(icon('check', 16), c.review === 'kept' ? 'Kept' : 'Keep');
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
    const whole = trim.start < 0.05 && trim.end > d - 0.05;
    trimEl.textContent = whole ? `Whole clip, ${len.toFixed(1)} s` : `Trim ${timecode(trim.start)} to ${timecode(trim.end)}, ${len.toFixed(1)} s`;
    resetTrim.hidden = whole;
  }

  // ---- timeline pointer handling
  const timeAt = (e) => {
    const r = track.getBoundingClientRect();
    return clamp((e.clientX - r.left) / r.width, 0, 1) * dur();
  };
  let scrub = false;
  track.addEventListener('pointerdown', (e) => {
    if (e.target === hStart || e.target === hEnd || e.button !== 0) return;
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
      if (e.button !== 0) return;
      dragging = true;
      hd.setPointerCapture(e.pointerId);
      hd.focus();
      video.pause();
      e.preventDefault();
    });
    hd.addEventListener('pointermove', (e) => {
      if (!dragging) return;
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

  async function doCopy(mode) {
    const c = cur();
    if (!c || busy()) return;
    video.pause();
    const label = mode === 'discord' ? 'Preparing for Discord' : 'Copying original';
    showProgress(label, 0, null);
    // Only one export runs at a time, so events that arrive before the id is known belong to this job.
    job = { id: null, mode, cancelRequested: false };
    const mine = job;
    try {
      const id = await api.exportClip(c, { start: trim.start, end: trim.end, muted: { ...muted }, mode });
      if (mine.id == null) mine.id = id;
      if (mine.cancelRequested) api.cancelExport(id).catch(() => {});
    } catch (e) {
      job = null;
      hideProgress();
      toast(String(e), { kind: 'error', ms: 6000 });
    }
    drawBusy();
  }

  function showProgress(label, pct, noteText) {
    exportBox.hidden = false;
    const done = pct >= 1;
    append(clear(exportBox), [
      h('div', { class: 'export-top' },
        h('span', { class: 'export-label', text: label }),
        noteText ? h('span', { class: 'export-note', text: noteText }) : null,
        h('button', { class: 'btn small ghost', type: 'button', disabled: done, onclick: cancelExport }, 'Cancel')),
      h('div', { class: 'bar', role: 'progressbar', 'aria-valuemin': 0, 'aria-valuemax': 100, 'aria-valuenow': Math.round(pct * 100) },
        (() => { const f = h('div', { class: 'bar-fill' }); f.style.width = `${Math.round(pct * 100)}%`; return f; })())]);
  }
  function hideProgress() { exportBox.hidden = true; clear(exportBox); }
  function drawBusy() {
    for (const b of [discordBtn, origBtn, keepBtn, delBtn]) b.disabled = busy();
  }
  function cancelExport() {
    if (!job) return;
    job.cancelRequested = true;
    if (job.id != null) api.cancelExport(job.id).catch(() => {});
  }

  api.on('export-progress', (p) => {
    if (!job) return;
    if (job.id == null) job.id = p.job;
    else if (job.id !== p.job) return;
    const label = job.mode === 'discord' ? 'Preparing for Discord' : 'Copying original';
    if (p.state === 'running') return showProgress(label, p.pct, p.note);
    const mode = job.mode;
    job = null;
    hideProgress();
    drawBusy();
    if (p.state === 'done') {
      toast(mode === 'discord' ? `Copied, ${bytes(p.bytes)}. Paste it into Discord.` : `Copied, ${bytes(p.bytes)}. Paste it where you like.`, { ms: 4500 });
    } else if (p.state === 'error') {
      toast(p.message || 'Export failed.', { kind: 'error', ms: 0 });
    } else {
      toast('Copy cancelled');
    }
  });

  // ---- visibility: unload the video while the window is hidden
  function onHidden() {
    if (el.hidden || !video.getAttribute('src')) return;
    hiddenAt = video.currentTime;
    video.pause();
    video.removeAttribute('src');
    video.load();
  }
  function onVisible() {
    if (el.hidden || video.getAttribute('src') || hiddenAt == null) return;
    const c = cur();
    if (c) video.src = videoUrl(c);
  }

  function onKey(e) {
    const k = e.key;
    const ctrl = e.ctrlKey || e.metaKey;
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
