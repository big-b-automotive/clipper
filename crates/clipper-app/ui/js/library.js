import { api } from './api.js';
import {
  store, visibleClips, visiblePending, reviewCounts, refreshClips, setView, hasFilters, clearFilters, DATE_RANGES,
} from './store.js';
import { toast } from './toast.js';
import {
  h, icon, clear, duration, clockTime, dayLabel, clipTitle, thumbUrl, videoUrl,
  hotkeyLabel, keyOf, gameIcon, bytes,
} from './util.js';
import { createSelect } from './select.js';
import { openMenu } from './menu.js';
import { startExport, exporting, drawProgress } from './exporter.js';
const UNDO_MS = 5000; // as the player's delete

/** Newest first, split by calendar day: [{ label, clips }]. */
function byDay(clips) {
  const days = [];
  for (const c of clips) {
    const label = dayLabel(c.created_unix);
    if (!days.length || days[days.length - 1].label !== label) days.push({ label, clips: [] });
    days[days.length - 1].clips.push(c);
  }
  return days;
}

/** One group per game, the game with the newest clip first. Input is newest first. */
function byGame(clips) {
  const games = new Map();
  for (const c of clips) {
    if (!games.has(c.game_id)) games.set(c.game_id, { id: c.game_id, name: c.game_name, clips: [] });
    games.get(c.game_id).clips.push(c);
  }
  return [...games.values()];
}

/** The time on a card: the day is already a heading in the Recent view. */
function stamp(c, withDay) {
  const t = clockTime(c.created_unix);
  if (!withDay) return t;
  const d = dayLabel(c.created_unix);
  return d === 'Today' || d === 'Yesterday' ? `${d}, ${t}`
    : `${new Date(c.created_unix * 1000).toLocaleDateString([], { month: 'short', day: 'numeric' })}, ${t}`;
}

export function createLibrary({ openClip, goSettings }) {
  // Everything in the bar is built once and updated in place, so the 1.5 s refresh can never
  // steal focus, move the caret in the search box or close a menu.
  const tabs = [['all', 'All'], ['unreviewed', 'To review'], ['kept', 'Kept']].map(([key, label]) => {
    const count = h('span', { class: 'count' });
    const b = h('button', { type: 'button', class: 'seg', onclick: () => { store.filter.review = key; render(); } }, label, count);
    return { key, b, count };
  });
  const views = [['recent', 'Recent'], ['game', 'By game']].map(([key, label]) => ({
    key, b: h('button', { type: 'button', class: 'seg', onclick: () => { setView(key); render(); } }, label),
  }));
  const reviewing = h('button', {
    class: 'pill-btn', type: 'button', hidden: true,
    onclick: () => { store.filter.game = ''; store.reviewBanner = false; render(); },
  });
  const search = h('input', {
    type: 'text', class: 'search-input', placeholder: 'Search clips and games', 'aria-label': 'Search clips',
    autocomplete: 'off', spellcheck: 'false', maxlength: '120',
  });
  const searchClear = h('button', { class: 'search-x', type: 'button', hidden: true, title: 'Clear search', 'aria-label': 'Clear search', onclick: () => { setSearch(''); search.focus(); } }, icon('x', 12));
  search.addEventListener('input', () => { store.filter.search = search.value; render(); });
  search.addEventListener('keydown', (e) => {
    if (e.key !== 'Escape') return;
    e.preventDefault();
    if (search.value) setSearch(''); else search.blur();
  });
  function setSearch(v) { search.value = v; store.filter.search = v; render(); }

  const gameSelect = createSelect({
    label: 'Game', options: [['', 'All games']], value: '',
    onChange: (v) => { store.filter.game = v; render(); },
  });
  const dateSelect = createSelect({
    label: 'Date', options: DATE_RANGES, value: '',
    onChange: (v) => { store.filter.date = v; render(); },
  });

  const filters = h('div', { class: 'filters' },
    h('div', { class: 'filter-row' },
      h('div', { class: 'segmented', role: 'group', 'aria-label': 'Show' }, tabs.map((t) => t.b)),
      reviewing,
      h('div', { class: 'spacer' }),
      h('div', { class: 'segmented', role: 'group', 'aria-label': 'Layout' }, views.map((v) => v.b))),
    h('div', { class: 'filter-row' },
      h('div', { class: 'search' }, icon('search', 16), search, searchClear),
      gameSelect.button, dateSelect.button));
  const body = h('div', { class: 'lib-body' });
  const el = h('section', { class: 'library', 'aria-label': 'Library' }, filters, body);
  let shown = []; // clips in the order they are on screen, for the player's queue

  let preview = null;

  function stopPreview() {
    if (!preview) return;
    clearTimeout(preview.timer);
    if (preview.video) {
      preview.video.pause();
      preview.video.removeAttribute('src');
      preview.video.load();
      preview.video.remove();
    }
    preview.card.classList.remove('previewing');
    preview = null;
  }

  function startPreview(card, clip) {
    stopPreview();
    const state = { card, timer: null, video: null };
    preview = state;
    // A short delay so sweeping the mouse across the grid does not open a dozen decoders.
    state.timer = setTimeout(() => {
      const v = h('video', { muted: true, loop: true, playsinline: true, preload: 'auto', 'aria-hidden': 'true' });
      v.muted = true;
      v.addEventListener('loadedmetadata', () => {
        // The interesting part is usually past the middle (the trigger sits near the end of the pre-roll).
        if (Number.isFinite(v.duration)) v.currentTime = v.duration * 0.4;
      }, { once: true });
      v.addEventListener('playing', () => card.classList.add('previewing'), { once: true });
      v.src = videoUrl(clip);
      card.querySelector('.thumb').append(v);
      state.video = v;
      v.play().catch(() => {});
    }, 280);
  }


  /** The film icon sits behind the image, so it shows when there is no image. */
  function picture(src) {
    return [
      h('div', { class: 'thumb-empty' }, icon('film', 28)),
      src ? h('img', { src, alt: '', loading: 'lazy', draggable: 'false', onerror: (e) => e.target.remove() }) : null,
    ];
  }

  /** The game's icon and name: the one line that says which game a clip is from. */
  const gameLine = (c) => h('span', { class: 'card-game' },
    gameIcon(c.game_id, 14), h('span', { class: 'card-game-name', text: c.game_name }));

  /** A clip that has been triggered but is not a file yet. No menu: there is nothing to act on. */
  function pendingCard(c) {
    const text = c.saving ? 'Saving…' : 'Still recording…';
    return h('div', { class: 'card pending', role: 'status', 'data-key': keyOf(c) },
      // The query keeps this frame apart from the finished clip's picture in the cache.
      h('div', { class: 'thumb' }, picture(c.has_thumb ? `${thumbUrl(c)}?pending` : null)),
      h('div', { class: 'card-meta' }, h('div', { class: 'card-text' },
        h('div', { class: 'card-title', text: clipTitle(c) }),
        h('div', { class: 'card-sub' }, gameLine(c),
          h('span', { class: 'busy' }, h('span', { class: 'spinner', 'aria-hidden': 'true' }), text)))));
  }

  const cardOf = (key) => [...body.querySelectorAll('.card')].find((n) => n.dataset.key === key) || null;

  /** The key of the card to land on once this one is gone: the next, else the one before. */
  function neighborKey(key) {
    const all = [...body.querySelectorAll('.card:not(.pending)')];
    const i = all.findIndex((n) => n.dataset.key === key);
    return (all[i + 1] || all[i - 1])?.dataset.key || null;
  }

  function focusCard(...keys) {
    for (const k of keys) {
      const b = k && cardOf(k)?.querySelector('.card-open');
      if (b) { b.focus(); return; }
    }
    if (document.activeElement === document.body || !document.activeElement?.isConnected) focusFirstCard();
  }

  function focusFirstCard() { body.querySelector('.card-open')?.focus(); }

  async function keep(c, btn) {
    const key = keyOf(c);
    const next = neighborKey(key);
    if (btn) btn.disabled = true;
    try { await api.keep(c); } catch (e) { if (btn) btn.disabled = false; return toast(String(e), { kind: 'error' }); }
    await refreshClips();
    focusCard(key, next);
  }

  async function discard(c, btn) {
    const next = neighborKey(keyOf(c));
    const snapshot = { ...c };
    if (btn) btn.disabled = true;
    try { await api.remove(c); } catch (e) { if (btn) btn.disabled = false; return toast(String(e), { kind: 'error' }); }
    await refreshClips();
    focusCard(next);
    toast('Deleted', {
      ms: UNDO_MS, countdown: true,
      action: {
        label: 'Undo',
        run: async () => {
          const ok = await api.undoRemove(snapshot).catch(() => false);
          if (!ok) return toast('Too late, that clip was already deleted.', { kind: 'error' });
          await refreshClips();
          toast('Restored');
        },
      },
    });
  }

  // ---- copying (the whole clip, nothing muted)
  const exportBox = h('div', { class: 'export-box lib', hidden: true, role: 'status' });
  el.append(exportBox);

  function copy(c, mode) {
    if (exporting()) { toast('Another copy is still running.'); return; }
    startExport(c, { start: 0, end: c.duration_s, muted: { game: false, chat: false, mic: false }, mode }, {
      progress: (label, pct, note) => drawProgress(exportBox, label, pct, note),
      end: () => { exportBox.hidden = true; clear(exportBox); },
    });
  }

  // ---- renaming in the card's own title
  // The edit lives here, not in the card, because the 1.5 s refresh rebuilds every card: the input
  // is one persistent element that each render puts back in place and refocuses.
  let editing = null; // { key, input }
  let rendering = false;

  function rename(c) {
    if (editing) editing.input.blur();
    const input = h('input', {
      class: 'title-input card-title-input', type: 'text', maxlength: '80', value: c.title || '',
      placeholder: clipTitle(c), 'aria-label': 'Clip title',
    });
    const mine = { key: keyOf(c), input };
    editing = mine;
    let done = false;
    const finish = async (save) => {
      if (done) return;
      done = true;
      if (editing === mine) editing = null;
      const key = mine.key;
      const value = input.value;
      if (save && value.trim() !== (c.title || '')) {
        try { await api.rename(c, value); } catch (e) { toast(String(e), { kind: 'error' }); }
      }
      await refreshClips();
      render();
      focusCard(key);
    };
    input.addEventListener('keydown', (e) => {
      e.stopPropagation();
      if (e.key === 'Enter') { e.preventDefault(); finish(true); } else if (e.key === 'Escape') { e.preventDefault(); finish(false); }
    });
    input.addEventListener('click', (e) => e.stopPropagation());
    // A render takes the input out of the page and puts it back; that is not leaving it.
    input.addEventListener('blur', () => { if (!rendering) finish(true); });
    render();
    input.focus();
    input.select();
  }

  // ---- the clip menu
  function menu(c, at) {
    const key = keyOf(c);
    openMenu({
      ...at,
      // The card may have been rebuilt by a refresh while the menu was open.
      restore: () => cardOf(key)?.querySelector('.card-more') || cardOf(key)?.querySelector('.card-open'),
      items: [
        { label: 'Open', icon: 'play', run: () => { stopPreview(); openClip(c, shown); } },
        { label: 'Rename', icon: 'edit', run: () => rename(c) },
        { label: 'Copy for Discord', icon: 'copy', run: () => copy(c, 'discord') },
        { label: 'Copy original', icon: 'copy', run: () => copy(c, 'original') },
        { label: 'Show in File Explorer', icon: 'folder', run: () => api.openFolder(c).catch((e) => toast(String(e), { kind: 'error' })) },
        '-',
        c.review === 'unreviewed' && { label: 'Keep', icon: 'check', run: () => keep(c) },
        '-',
        { label: 'Delete', icon: 'trash', danger: true, run: () => discard(c) },
      ],
    });
  }

  function card(c, withDay) {
    if (c.pending) return pendingCard(c);
    const key = keyOf(c);
    const unreviewed = c.review === 'unreviewed';
    const title = clipTitle(c);
    const open = () => { stopPreview(); openClip(c, shown); };
    const openBtn = h('button', { class: 'card-open', type: 'button', 'aria-label': `Open ${title}`, onclick: open },
      h('div', { class: 'thumb' }, picture(thumbUrl(c)), h('span', { class: 'dur', text: duration(c.duration_s) })));
    const titleEl = h('div', { class: 'card-title' }, editing && editing.key === key ? editing.input : title);
    if (!(editing && editing.key === key)) titleEl.title = title;
    // Where the picture shows the game is what the section says; in the one list each card says it.
    const when = `${stamp(c, withDay)} · ${bytes(c.bytes)}`;
    const more = h('button', {
      class: 'card-more', type: 'button', title: 'More actions', 'aria-label': `More actions: ${title}`,
      'aria-haspopup': 'menu', onclick: (e) => menu(c, { anchor: e.currentTarget }),
    }, icon('more', 16));
    const meta = h('div', { class: 'card-meta' },
      h('div', { class: 'card-text' }, titleEl,
        h('div', { class: 'card-sub' }, withDay ? null : gameLine(c), h('span', { class: 'card-when', text: when }))),
      more);
    // The text beside the picture opens the clip too, for the mouse; the picture button is the keyboard's.
    meta.addEventListener('click', (e) => { if (e.target === meta || e.target.closest('.card-text') && !e.target.closest('input')) open(); });
    // Real buttons cannot live inside the open button, so they sit on the picture beside it.
    const act = (cls, label, ic, run) => h('button', {
      class: `act ${cls}`, type: 'button', title: label, 'aria-label': `${label}: ${title}`,
      onclick: (e) => run(c, e.currentTarget),
    }, icon(ic, 15));
    // Kept clips show nothing extra: keeping is the normal state, and Delete is in the menu.
    const node = h('div', { class: 'card', 'data-key': key },
      openBtn, meta,
      unreviewed ? h('div', { class: 'card-acts' }, act('keep', 'Keep', 'check', keep), act('discard', 'Discard', 'trash', discard)) : null);
    // Hover preview is a mouse nicety; keyboard users get the thumbnail and open the clip directly.
    node.addEventListener('pointerenter', (e) => { if (e.pointerType === 'mouse') startPreview(node, c); });
    node.addEventListener('pointerleave', stopPreview);
    openBtn.addEventListener('blur', stopPreview);
    node.addEventListener('contextmenu', (e) => {
      if (e.target.closest('input')) return; // the native menu is useful while editing text
      e.preventDefault();
      if (Date.now() - keyMenuAt < 300) return;
      menu(c, { x: e.clientX, y: e.clientY });
    });
    node.addEventListener('keydown', (e) => {
      if (e.target.closest('input') || !(e.key === 'ContextMenu' || (e.key === 'F10' && e.shiftKey))) return;
      e.preventDefault();
      keyMenuAt = Date.now();
      menu(c, { anchor: more });
    });
    return node;
  }
  let keyMenuAt = 0;

  function renderFilters() {
    const f = store.filter;
    const n = reviewCounts();
    for (const t of tabs) {
      t.b.classList.toggle('on', f.review === t.key);
      t.b.setAttribute('aria-pressed', String(f.review === t.key));
      t.count.textContent = n[t.key];
    }
    for (const v of views) {
      v.b.classList.toggle('on', store.view === v.key);
      v.b.setAttribute('aria-pressed', String(store.view === v.key));
    }
    const games = store.games.map((g) => [g.id, g.name, () => gameIcon(g.id, 16)]);
    // A game whose last clip is gone stays selectable as the filter, so the button never lies.
    if (f.game && !games.some(([id]) => id === f.game)) games.push([f.game, f.game, () => gameIcon(f.game, 16)]);
    gameSelect.setOptions([['', 'All games'], ...games], f.game);
    dateSelect.setOptions(DATE_RANGES, f.date);
    if (search.value !== f.search) search.value = f.search;
    searchClear.hidden = !f.search;
    const name = f.game && store.games.find((g) => g.id === f.game)?.name;
    reviewing.hidden = !(f.game && f.review === 'unreviewed' && store.reviewBanner);
    if (!reviewing.hidden) clear(reviewing).append(`Reviewing ${name || f.game}`, icon('x', 12));
  }

  function empty() {
    const f = store.filter;
    const hasAny = store.clips.length > 0 || store.pending.length > 0;
    const key = store.config ? hotkeyLabel(store.config.save_hotkey) : null;
    const running = store.status && store.status.running;
    if (hasAny) {
      const caughtUp = f.review === 'unreviewed' && !hasFilters(f);
      return h('div', { class: 'empty' },
        h('div', { class: 'empty-art' }, icon(caughtUp ? 'check' : 'film', 34)),
        h('h2', { text: caughtUp ? "You're all caught up" : 'No clips match' }),
        h('p', { text: caughtUp ? 'Every clip has been reviewed. New moments will show up here.' : 'Try different words, or loosen the filters.' }),
        caughtUp
          ? h('button', { class: 'btn', type: 'button', onclick: () => { f.review = 'all'; render(); } }, 'Show all clips')
          : h('button', { class: 'btn', type: 'button', onclick: () => { clearFilters(); store.reviewBanner = false; render(); } }, 'Clear all filters'));
    }
    return h('div', { class: 'empty first' },
      h('div', { class: 'empty-art' }, h('img', { src: 'img/logo.svg', alt: '', width: 48, height: 48, draggable: false })),
      h('h2', { text: 'Nothing clipped yet' }),
      h('p', {}, 'Play a game. Clipper watches for the moments you react to and saves them here.'),
      key ? h('p', {}, 'Missed one? Press ', h('kbd', { text: key }), ' to save the last 30 seconds.') : null,
      running ? null : h('p', { class: 'muted', text: "The recorder isn't running yet. Start it from the top bar." }),
      h('button', { class: 'btn ghost', type: 'button', onclick: goSettings }, icon('sliders', 16), 'Adjust sensitivity'));
  }

  function draw() {
    stopPreview();
    renderFilters();
    const clips = [...visiblePending().map((c) => ({ ...c, pending: true })), ...visibleClips()]
      .sort((a, b) => b.created_unix - a.created_unix);
    const scroll = body.scrollTop;
    clear(body);
    if (!store.loaded) return;
    if (clips.length === 0) {
      shown = [];
      body.append(empty());
      return;
    }
    if (store.view === 'game') {
      const groups = byGame(clips);
      shown = groups.flatMap((g) => g.clips.filter((c) => !c.pending));
      for (const g of groups) {
        body.append(h('section', { class: 'game-section', 'aria-label': g.name },
          h('div', { class: 'game-head' },
            gameIcon(g.id, 24),
            h('h2', { text: g.name }),
            h('span', { class: 'game-count', text: `${g.clips.length} ${g.clips.length === 1 ? 'clip' : 'clips'}` })),
          h('div', { class: 'grid' }, g.clips.map((c) => card(c, true)))));
      }
    } else {
      shown = clips.filter((c) => !c.pending);
      for (const day of byDay(clips)) {
        body.append(h('section', { class: 'day' },
          h('h2', { class: 'day-title', text: day.label }),
          h('div', { class: 'grid' }, day.clips.map((c) => card(c, false)))));
      }
    }
    body.scrollTop = scroll;
  }

  function render() {
    const e = editing && editing.input;
    const was = e && { focused: document.activeElement === e, from: e.selectionStart, to: e.selectionEnd };
    rendering = true;
    try { draw(); } finally { rendering = false; }
    if (!e) return;
    if (!e.isConnected) editing = null; // its card is gone (deleted, or filtered out)
    else if (was.focused) { e.focus(); e.setSelectionRange(was.from, was.to); }
  }

  return {
    el,
    render,
    hide: stopPreview,
    /** Focus the first card so keyboard users land in the grid. */
    focusFirst() { el.querySelector('.card-open')?.focus(); },
    focusSearch() { search.focus(); search.select(); },
  };
}
