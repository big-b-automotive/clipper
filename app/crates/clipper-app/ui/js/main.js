import { api } from './api.js';
import { store, subscribe, startPolling, refreshClips, refreshConfig, refreshUpdate } from './store.js';
import { initToasts, toast } from './toast.js';
import { createLibrary } from './library.js';
import { createPlayer } from './player.js';
import { createSettings } from './settings.js';
import { createHelp } from './help.js';
import { createAddGame } from './addgame.js';
import { createUpdater } from './updater.js';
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
const updater = createUpdater();
// Tauri only drags from the exact element that carries the attribute; the rest of the bar's
// passive parts let the pointer through to it (see app.css).
const topbar = h('header', { class: 'topbar', 'data-tauri-drag-region': true },
  h('div', { class: 'brand' }, h('img', { src: 'img/logo.svg', alt: '', width: 24, height: 24, draggable: false }), h('span', { text: 'Clipper' })),
  nav,
  h('div', { class: 'spacer' }),
  storageEl, updater.button, statusEl, createWindowButtons());
const main = h('main', { class: 'main' });
app.append(topbar, main);
initToasts(app);

const help = createHelp();
app.append(help.el);

const addGame = createAddGame({ onChange: () => { if (view === 'settings') settings.show(); } });
app.append(addGame.menu, updater.menu);

const library = createLibrary({ openClip, goSettings: () => go('settings') });
const player = createPlayer({ exit: () => go('library'), showHelp: () => help.open() });
const settings = createSettings({ updater });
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
  if (!s.running) text = "The recorder isn't responding";
  else if (s.problem) text = s.problem;
  else if (s.paused) text = 'Paused';
  else if (s.recording) text = `Recording ${s.recording}`;
  else if (s.background) text = `${s.background} is in the background`;
  else text = 'Ready, waiting for a game';
  // Which program, when one is being recorded or waiting in the background (ids may be missing).
  const gid = !s.running || s.problem || s.paused ? null : s.recording ? s.recording_id : s.background ? s.background_id : null;
  append(statusEl, [h('span', { class: 'dot', 'aria-hidden': 'true' }), gid ? gameIcon(gid, 16) : null, h('span', { class: 'status-text', text, title: text })]);
  // Recording carries on without a microphone; this only says so.
  if (s.running && store.config) {
    const why = !store.config.record_mic ? 'The microphone is switched off, so clips have no microphone sound. You can turn it on under Settings, Recording.'
      : s.mic_missing ? 'No microphone is connected, so clips have no microphone sound. Plug one in or choose another under Settings, Recording.' : null;
    if (why) statusEl.append(h('span', { class: 'no-mic', id: 'no-mic', role: 'img', 'aria-label': why, title: why }, icon('micOff', 15)));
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
    storageEl.title = store.cap > 0 ? `Library: ${bytes(store.used)} of ${bytes(store.cap)}. Past the limit, the oldest unwatched clips go to the Recycle Bin.` : `Library: ${bytes(store.used)}`;
    append(storageEl, [
      h('span', { class: 'storage-text', text: store.cap > 0 ? `${bytes(store.used)} of ${bytes(store.cap)}` : bytes(store.used) }),
      store.cap > 0 ? h('span', { class: 'meter', role: 'img', 'aria-label': `${Math.round(frac * 100)} percent of the library limit used` }, bar) : null]);
  }
}

subscribe((what) => {
  if (what === 'status' || what === 'config') drawChrome();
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
  if (updater.isOpen() && e.key === 'Escape') { updater.onKey(e); return; }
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
    // A focused button keeps Enter and Space for itself, so they press it rather than play or pause.
    if (t instanceof HTMLElement && t.tagName === 'BUTTON' && (e.key === 'Enter' || e.key === ' ')) return;
    player.onKey(e);
  } else if (e.key === 'Escape' && view === 'settings') go('library');
});

// ---- hidden window: stop doing work
document.addEventListener('visibilitychange', () => {
  if (document.hidden) { library.hide(); player.onHidden(); } else player.onVisible();
});

async function boot() {
  go('library');
  refreshConfig().catch(() => {});
  // Straight from the cache, so a version found earlier shows on every fresh open.
  refreshUpdate().then(() => updater.draw());
  startPolling(() => view !== 'settings');
  await refreshClips();
  library.render();
  drawChrome();
}

boot();
