import { store, visibleClips, visiblePending } from './store.js';
import {
  h, icon, clear, duration, clockTime, dayLabel, REASONS, clipTitle, thumbUrl, videoUrl, bytes,
  hotkeyLabel, keyOf, append,
} from './util.js';
import { createSelect } from './select.js';

const SESSION_GAP_S = 90 * 60;
const MAX_CHIPS = 3;

/** Day -> sessions (same game, no gap over 90 minutes). Input is newest first. */
export function group(clips) {
  const days = [];
  for (const c of clips) {
    const label = dayLabel(c.created_unix);
    let day = days[days.length - 1];
    if (!day || day.label !== label) days.push((day = { label, sessions: [] }));
    const s = day.sessions[day.sessions.length - 1];
    const oldest = s && s.clips[s.clips.length - 1];
    if (s && s.game_id === c.game_id && oldest.created_unix - c.created_unix <= SESSION_GAP_S) {
      s.clips.push(c);
    } else {
      day.sessions.push({ game_id: c.game_id, game_name: c.game_name, clips: [c] });
    }
  }
  return days;
}

export function createLibrary({ openClip, goSettings }) {
  const filters = h('div', { class: 'filters' });
  const body = h('div', { class: 'lib-body' });
  const el = h('section', { class: 'library', 'aria-label': 'Library' }, filters, body);
  // Kept across renders, so a background refresh cannot close it or drop its focus.
  const gameSelect = createSelect({
    label: 'Filter by game',
    options: [['', 'All games']],
    value: '',
    onChange: (v) => { store.filter.game = v; store.filterTouched = true; render(); },
  });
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

  function chips(c) {
    const shown = c.reasons.slice(0, MAX_CHIPS);
    const more = c.reasons.length - shown.length;
    return h('div', { class: 'chips' },
      shown.map((r) => h('span', { class: `chip r-${r}`, text: REASONS[r] || r })),
      more > 0 ? h('span', { class: 'chip more', text: `+${more}` }) : null);
  }

  /** The film icon sits behind the image, so it shows when there is no image. */
  function picture(src) {
    return [
      h('div', { class: 'thumb-empty' }, icon('film', 28)),
      src ? h('img', { src, alt: '', loading: 'lazy', draggable: 'false', onerror: (e) => e.target.remove() }) : null,
    ];
  }

  /** A clip that has been triggered but is not a file yet. */
  function pendingCard(c) {
    const text = c.saving ? 'Saving…' : 'Still recording…';
    return h('div', { class: 'card pending', role: 'status', 'data-key': keyOf(c) },
      // The query keeps this frame apart from the finished clip's picture in the cache.
      h('div', { class: 'thumb' }, picture(c.has_thumb ? `${thumbUrl(c)}?pending` : null)),
      h('div', { class: 'card-meta' },
        h('div', { class: 'card-title', text: clipTitle(c) }),
        h('div', { class: 'card-sub' }, h('span', { class: 'busy' }, h('span', { class: 'spinner', 'aria-hidden': 'true' }), text))));
  }

  function card(c) {
    if (c.pending) return pendingCard(c);
    const thumb = h('div', { class: 'thumb' },
      picture(thumbUrl(c)),
      h('span', { class: 'dur', text: duration(c.duration_s) }),
      c.review === 'unreviewed'
        ? h('span', { class: 'new', title: 'Not reviewed yet' }, h('span', { class: 'sr-only', text: 'Not reviewed. ' }))
        : h('span', { class: 'kept', title: 'Kept' }, icon('check', 12), h('span', { class: 'sr-only', text: 'Kept' })));
    const b = h('button', {
      class: 'card',
      type: 'button',
      'data-key': keyOf(c),
      onclick: () => { stopPreview(); openClip(c, visibleClips()); },
    },
    thumb,
    h('div', { class: 'card-meta' },
      h('div', { class: 'card-title', text: clipTitle(c) }),
      h('div', { class: 'card-sub' },
        h('span', { text: clockTime(c.created_unix) }),
        h('span', { text: bytes(c.bytes) })),
      chips(c)));
    // Hover preview is a mouse nicety; keyboard users get the thumbnail and open the clip directly.
    b.addEventListener('pointerenter', (e) => { if (e.pointerType === 'mouse') startPreview(b, c); });
    b.addEventListener('pointerleave', stopPreview);
    b.addEventListener('blur', stopPreview);
    return b;
  }

  function renderFilters() {
    const f = store.filter;
    const seg = (key, label, count) => h('button', {
      type: 'button',
      class: `seg${f.review === key ? ' on' : ''}`,
      'aria-pressed': f.review === key,
      onclick: () => { f.review = key; store.filterTouched = true; render(); },
    }, label, count != null ? h('span', { class: 'count', text: count }) : null);
    const kept = store.clips.filter((c) => c.review === 'kept').length;
    gameSelect.setOptions([['', 'All games'], ...store.games.map((g) => [g.id, g.name])], f.game);
    const hadFocus = document.activeElement === gameSelect.button;
    append(clear(filters), [
      h('div', { class: 'segmented', role: 'group', 'aria-label': 'Show' },
        seg('unreviewed', 'To review', store.unreviewed),
        seg('kept', 'Kept', kept),
        seg('all', 'All', store.clips.length)),
      store.games.length > 1 || f.game ? gameSelect.button : null,
      f.game && f.review === 'unreviewed' && store.reviewBanner
        ? h('button', { class: 'pill-btn', type: 'button', onclick: () => { f.game = ''; store.reviewBanner = false; render(); } },
          `Reviewing ${store.games.find((g) => g.id === f.game)?.name || f.game}`, icon('x', 12))
        : null]);
    if (hadFocus) gameSelect.button.focus();
  }

  function empty() {
    const f = store.filter;
    const hasAny = store.clips.length > 0;
    const key = store.config ? hotkeyLabel(store.config.save_hotkey) : null;
    const running = store.status && store.status.running;
    if (hasAny) {
      const caughtUp = f.review === 'unreviewed' && !f.game;
      return h('div', { class: 'empty' },
        h('div', { class: 'empty-art' }, icon(caughtUp ? 'check' : 'film', 34)),
        h('h2', { text: caughtUp ? "You're all caught up" : 'No clips match' }),
        h('p', { text: caughtUp ? 'Every clip has been reviewed. New moments will show up here.' : 'Try a different filter.' }),
        h('button', { class: 'btn', type: 'button', onclick: () => { f.review = 'all'; f.game = ''; store.filterTouched = true; render(); } }, 'Show all clips'));
    }
    return h('div', { class: 'empty first' },
      h('div', { class: 'empty-art' }, icon('bracket', 40)),
      h('h2', { text: 'Nothing clipped yet' }),
      h('p', {}, 'Play a game. Clipper watches for the moments you react to and saves them here.'),
      key ? h('p', {}, 'Missed one? Press ', h('kbd', { text: key }), ' to save the last 30 seconds.') : null,
      running ? null : h('p', { class: 'muted', text: "The recorder isn't running yet. Start it from the top bar." }),
      h('button', { class: 'btn ghost', type: 'button', onclick: goSettings }, icon('sliders', 16), 'Adjust sensitivity'));
  }

  function render() {
    stopPreview();
    renderFilters();
    const clips = [...visiblePending().map((c) => ({ ...c, pending: true })), ...visibleClips()]
      .sort((a, b) => b.created_unix - a.created_unix);
    const scroll = body.scrollTop;
    clear(body);
    if (!store.loaded) return;
    if (clips.length === 0) {
      body.append(empty());
      return;
    }
    for (const day of group(clips)) {
      const d = h('section', { class: 'day' }, h('h2', { class: 'day-title', text: day.label }));
      for (const s of day.sessions) {
        const newest = s.clips[0];
        const oldest = s.clips[s.clips.length - 1];
        d.append(h('div', { class: 'session' },
          h('div', { class: 'session-head' },
            h('h3', { text: s.game_name }),
            h('span', {
              class: 'session-sub',
              text: `${s.clips.length} ${s.clips.length === 1 ? 'clip' : 'clips'}, ${clockTime(oldest.created_unix)}${newest === oldest ? '' : ' to ' + clockTime(newest.created_unix)}`,
            })),
          h('div', { class: 'grid' }, s.clips.map(card))));
      }
      body.append(d);
    }
    body.scrollTop = scroll;
  }

  return {
    el,
    render,
    hide: stopPreview,
    /** Focus the first card so keyboard users land in the grid. */
    focusFirst() { el.querySelector('.card')?.focus(); },
  };
}
