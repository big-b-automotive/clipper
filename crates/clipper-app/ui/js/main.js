import { api } from './api.js';
import { store, subscribe, startPolling, refreshClips, refreshConfig, visibleClips, clearFilters } from './store.js';
import { initToasts, toast } from './toast.js';
import { createLibrary } from './library.js';
import { createPlayer } from './player.js';
import { createSettings } from './settings.js';
import { createHelp } from './help.js';
import { createAddGame } from './addgame.js';
import { createWindowButtons } from './titlebar.js';
import { h, icon, clear, append, bytes, gameIcon } from './util.js';

const app = document.getElementById('app');
let view = 'library';

// ---- chrome
const navBtn = (id, label, ic) => h('button', { class: 'nav-btn', type: 'button', 'data-view': id, onclick: () => go(id) }, icon(ic, 16), label);
const nav = h('nav', { class: 'nav', 'aria-label': 'Main' },
  navBtn('library', 'Library', 'grid'), navBtn('settings', 'Settings', 'sliders'));
const statusEl = h('div', { class: 'status' });
const storageEl = h('div', { class: 'storage', 'data-tauri-drag-region': true });
// Tauri only drags from the exact element that carries the attribute; the rest of the bar's
// passive parts let the pointer through to it (see app.css).
const topbar = h('header', { class: 'topbar', 'data-tauri-drag-region': true },
  h('div', { class: 'brand' }, h('img', { src: 'img/logo.svg', alt: '', width: 24, height: 24, draggable: false }), h('span', { text: 'Clipper' })),
  nav,
  h('div', { class: 'spacer' }),
  storageEl, statusEl, createWindowButtons());
const main = h('main', { class: 'main' });
app.append(topbar, main);
initToasts(app);

const help = createHelp();
app.append(help.el);

const addGame = createAddGame({ onChange: () => { if (view === 'settings') settings.show(); } });
app.append(addGame.menu);

const library = createLibrary({ openClip, goSettings: () => go('settings') });
const player = createPlayer({ exit: () => go('library'), showHelp: () => help.open() });
const settings = createSettings();
player.el.hidden = true;
settings.el.hidden = true;
main.append(library.el, player.el, settings.el);

// ---- routing
function go(next) {
  if (view === 'player' && next !== 'player') player.leave();
  if (view === 'library') library.hide();
  view = next;
  library.el.hidden = view !== 'library';
  player.el.hidden = view !== 'player';
  settings.el.hidden = view !== 'settings';
  topbar.classList.toggle('compact', view === 'player');
  for (const b of nav.children) b.classList.toggle('on', b.dataset.view === (view === 'player' ? 'library' : view));
  for (const b of nav.children) b.setAttribute('aria-current', b.classList.contains('on') ? 'page' : 'false');
  if (view === 'library') library.render();
  if (view === 'settings') settings.show();
  drawChrome();
}

function openClip(clip, list) {
  go('player');
  player.open(clip, list);
}

// ---- chrome drawing
function drawChrome() {
  const s = store.status;
  if (!s) return;
  // Rebuilding the pill would steal focus from the Add button.
  const hadFocus = document.activeElement === addGame.button;
  clear(statusEl);
  const cls = !s.running ? 'off' : s.problem ? 'warn' : s.recording ? 'rec' : 'idle';
  statusEl.className = `status ${cls}`;
  let text;
  if (!s.running) text = "Recorder isn't running";
  else if (s.problem) text = s.problem;
  else if (s.paused) text = 'Paused';
  else if (s.recording) text = `Recording ${s.recording}`;
  else if (s.background) text = `${s.background} is in the background`;
  else text = 'Ready, waiting for a game';
  // Which program, when one is being recorded or waiting in the background (ids may be missing).
  const gid = !s.running || s.problem || s.paused ? null : s.recording ? s.recording_id : s.background ? s.background_id : null;
  append(statusEl, [h('span', { class: 'dot', 'aria-hidden': 'true' }), gid ? gameIcon(gid, 16) : null, h('span', { class: 'status-text', text, title: text })]);
  if (!s.running) {
    statusEl.append(h('button', {
      class: 'btn small', type: 'button', onclick: async (e) => {
        e.currentTarget.disabled = true;
        try { await api.startRecorder(); toast('Starting the recorder'); } catch (err) { toast(String(err), { kind: 'error', ms: 6000 }); }
        setTimeout(() => { e.currentTarget.disabled = false; }, 4000);
      },
    }, 'Start'));
  }
  if (cls === 'idle' && !s.paused) {
    statusEl.append(addGame.button);
    if (hadFocus) addGame.button.focus();
  } else addGame.close();
  clear(storageEl);
  if (store.loaded) {
    const frac = store.cap > 0 ? Math.min(1, store.used / store.cap) : 0;
    const bar = h('span', { class: 'meter-fill' });
    bar.style.width = `${Math.max(store.used > 0 ? 3 : 0, frac * 100)}%`;
    storageEl.classList.toggle('full', frac > 0.9);
    storageEl.title = store.cap > 0 ? `Library: ${bytes(store.used)} of ${bytes(store.cap)}. Kept clips are never removed.` : `Library: ${bytes(store.used)}`;
    append(storageEl, [
      h('span', { class: 'storage-text', text: store.cap > 0 ? `${bytes(store.used)} of ${bytes(store.cap)}` : bytes(store.used) }),
      store.cap > 0 ? h('span', { class: 'meter', role: 'img', 'aria-label': `${Math.round(frac * 100)} percent of the library limit used` }, bar) : null]);
  }
}

subscribe((what) => {
  if (what === 'status') drawChrome();
  if (what === 'clips') {
    drawChrome();
    if (view === 'library') library.render();
    if (view === 'player') player.onClips();
  }
  if (what === 'config' && view === 'library') library.render();
});

// ---- no browser context menu: the app has its own. Text fields keep the native one (cut, copy, paste).
document.addEventListener('contextmenu', (e) => {
  const t = e.target;
  if (t instanceof Element && t.closest('input:not([type="checkbox"]):not([type="range"]), textarea, [contenteditable="true"]')) return;
  e.preventDefault();
});

// ---- keyboard
window.addEventListener('keydown', (e) => {
  if (addGame.isOpen()) { addGame.onKey(e); return; }
  if (settings.capturing()) { settings.onKey(e); return; }
  if (help.isOpen()) {
    if (e.key === 'Escape' || e.key === '?') { e.preventDefault(); help.close(); }
    return;
  }
  const t = e.target;
  const typing = t instanceof HTMLElement && (t.isContentEditable || ['INPUT', 'TEXTAREA', 'SELECT'].includes(t.tagName));
  // "/" and Ctrl+F go to the library's search box, as in most apps with a list.
  if (view === 'library' && !e.altKey && !e.metaKey &&
    ((e.key === '/' && !e.ctrlKey && !typing) || (e.ctrlKey && !e.shiftKey && e.key.toLowerCase() === 'f'))) {
    e.preventDefault();
    library.focusSearch();
    return;
  }
  if (typing) return;
  if (e.key === '?' ) { e.preventDefault(); help.open(); return; }
  if (view === 'player') {
    // A focused button keeps Enter and Space for itself, so Enter on "Delete" never keeps the clip.
    if (t instanceof HTMLElement && t.tagName === 'BUTTON' && (e.key === 'Enter' || e.key === ' ')) return;
    player.onKey(e);
  } else if (e.key === 'Escape' && view === 'settings') go('library');
});

// ---- hidden window: stop doing work
document.addEventListener('visibilitychange', () => {
  if (document.hidden) { library.hide(); player.onHidden(); } else player.onVisible();
});

// ---- `--review <game>` from a second launch or the first
async function review(gameId) {
  await refreshClips();
  if (!gameId) return;
  // Nothing else may hide the clips being reviewed.
  clearFilters();
  store.filter.review = 'unreviewed';
  store.filter.game = gameId;
  store.reviewBanner = true;
  const list = visibleClips();
  if (list.length) {
    // Oldest first reads like the session did.
    const ordered = [...list].reverse();
    openClip(ordered[0], ordered);
  } else {
    go('library');
    toast('Nothing to review for that game.');
  }
}

async function boot() {
  go('library');
  refreshConfig().catch(() => {});
  startPolling(() => view !== 'settings');
  await refreshClips();
  library.render();
  drawChrome();
  const initial = await api.initialReview().catch(() => null);
  if (initial) review(initial);
  api.on('review-request', (gameId) => review(gameId));
}

boot();
