// Shared state and polling. Polls only while the window is visible: the recorder must stay
// lightweight and a hidden webview has no reason to wake up the disk.
import { api } from './api.js';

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
  kws: { installed: false, dir: '', recorderFound: true },
  loaded: false,
  // Library filters live here so they survive a trip into the player.
  filter: { review: 'unreviewed', game: '' },
  filterTouched: false,
};

const subs = new Set();
export const subscribe = (fn) => { subs.add(fn); return () => subs.delete(fn); };
const notify = (what) => subs.forEach((fn) => fn(what));

let sigClips = '';
let sigStatus = '';

export async function refreshClips() {
  try {
    const l = await api.listClips();
    const sig = JSON.stringify(l);
    const first = !store.loaded;
    store.loaded = true;
    if (sig === sigClips) return;
    sigClips = sig;
    store.clips = l.clips;
    store.pending = l.pending;
    store.games = l.games;
    store.used = l.used_bytes;
    store.cap = l.cap_bytes;
    store.unreviewed = l.unreviewed;
    if (first && !store.filterTouched && l.unreviewed === 0) store.filter.review = 'all';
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
  store.kws = { installed: c.kws_installed, dir: c.kws_dir, recorderFound: c.recorder_found };
  notify('config');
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

export function visibleClips() {
  const f = store.filter;
  return store.clips.filter((c) =>
    (f.review === 'all' || (f.review === 'kept' ? c.review === 'kept' : c.review === 'unreviewed')) &&
    (!f.game || c.game_id === f.game));
}

/** Clips still being saved, under the same filters. They are always unreviewed. */
export function visiblePending() {
  const f = store.filter;
  return store.pending.filter((c) => f.review !== 'kept' && (!f.game || c.game_id === f.game));
}
