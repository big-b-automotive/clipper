// Shared state and polling. Polls only while the window is visible: the recorder must stay
// lightweight and a hidden webview has no reason to wake up the disk.
import { api } from './api.js';
import { clipTitle } from './util.js';

export const store = {
  clips: [],
  // Triggered but not saved yet; the library shows a placeholder for each.
  pending: [],
  games: [],
  used: 0,
  cap: 0,
  unreviewed: 0,
  status: null,
  config: null,
  kws: { installed: false, dir: '' },
  // What the backend knows about versions: { current, latest | null, installed }.
  update: null,
  loaded: false,
  // Library filters live here so they survive a trip into the player.
  filter: { review: 'all', game: '', search: '', date: '' },
  // How the library is laid out: 'recent' (one list) or 'game' (one section per game).
  view: loadView(),
};

function loadView() {
  try { return localStorage.getItem('clipper.view') === 'game' ? 'game' : 'recent'; } catch { return 'recent'; }
}

export function setView(v) {
  store.view = v === 'game' ? 'game' : 'recent';
  try { localStorage.setItem('clipper.view', store.view); } catch { /* private mode: the choice just won't persist */ }
}

const subs = new Set();
export const subscribe = (fn) => { subs.add(fn); return () => subs.delete(fn); };
const notify = (what) => subs.forEach((fn) => fn(what));

let sigClips = '';
let sigStatus = '';

export async function refreshClips() {
  try {
    const l = await api.listClips();
    const sig = JSON.stringify(l);
    store.loaded = true;
    if (sig === sigClips) return;
    sigClips = sig;
    store.clips = l.clips;
    store.pending = l.pending;
    store.games = l.games;
    store.used = l.used_bytes;
    store.cap = l.cap_bytes;
    store.unreviewed = l.unreviewed;
    notify('clips');
  } catch (e) {
    console.error('list_clips failed', e);
  }
}

export async function refreshStatus() {
  try {
    const s = await api.status();
    const sig = JSON.stringify(s);
    if (sig === sigStatus) return;
    sigStatus = sig;
    store.status = s;
    notify('status');
  } catch (e) {
    console.error('status failed', e);
  }
}

export async function refreshConfig() {
  const c = await api.getConfig();
  store.config = c.config;
  store.kws = { installed: c.kws_installed, dir: c.kws_dir };
  notify('config');
}

export async function refreshUpdate() {
  try { store.update = await api.updateInfo(); } catch (e) { console.error('update_info failed', e); }
}

let timer = null;
let wantClips = () => true;

async function tick() {
  timer = null;
  if (document.hidden) return;
  await Promise.all([wantClips() ? refreshClips() : null, refreshStatus()]);
  schedule();
}

function schedule() {
  if (timer == null && !document.hidden) timer = setTimeout(tick, 1500);
}

export function startPolling(needClips) {
  wantClips = needClips;
  document.addEventListener('visibilitychange', () => {
    if (!document.hidden) {
      clearTimeout(timer);
      timer = null;
      tick();
    }
  });
  tick();
}

export const DATE_RANGES = [['', 'Any time'], ['today', 'Today'], ['7d', 'Last 7 days'], ['30d', 'Last 30 days']];

export function hasFilters(f = store.filter) {
  return !!(f.game || f.search.trim() || f.date);
}

export function clearFilters() {
  Object.assign(store.filter, { review: 'all', game: '', search: '', date: '' });
}

/** Everything but the review tab, so the tabs can show what each would contain. */
function matches(c, f) {
  if (f.game && c.game_id !== f.game) return false;
  if (f.date) {
    const now = new Date();
    const since = f.date === 'today'
      ? new Date(now.getFullYear(), now.getMonth(), now.getDate()).getTime() / 1000
      : now.getTime() / 1000 - (f.date === '7d' ? 7 : 30) * 86400;
    if (c.created_unix < since) return false;
  }
  const words = f.search.toLowerCase().split(/\s+/).filter(Boolean);
  if (words.length) {
    const hay = [clipTitle(c), c.game_name].join('\n').toLowerCase();
    if (!words.every((w) => hay.includes(w))) return false;
  }
  return true;
}

const reviewOk = (c, f) => f.review === 'all' || c.review === (f.review === 'kept' ? 'kept' : 'unreviewed');

export function visibleClips() {
  const f = store.filter;
  return store.clips.filter((c) => reviewOk(c, f) && matches(c, f));
}

/** Clips still being saved, under the same filters. They are always unreviewed. */
export function visiblePending() {
  const f = store.filter;
  return store.pending.filter((c) => f.review !== 'kept' && matches(c, f));
}

/** What each tab would show under the other filters. */
export function reviewCounts() {
  const f = store.filter;
  const own = store.clips.filter((c) => matches(c, f));
  const pending = store.pending.filter((c) => matches(c, f)).length;
  const unreviewed = own.filter((c) => c.review === 'unreviewed').length;
  return { all: own.length + pending, unreviewed: unreviewed + pending, kept: own.length - unreviewed };
}
