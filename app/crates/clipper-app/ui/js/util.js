// Small DOM helpers. Everything user-controlled (titles, game names) goes in as text nodes,
// never as HTML, so a hostile clip title cannot inject markup.

const SVG_NS = 'http://www.w3.org/2000/svg';

export function h(tag, props, ...kids) {
  const el = document.createElement(tag);
  for (const [k, v] of Object.entries(props || {})) {
    if (v == null || v === false) continue;
    if (k === 'class') el.className = v;
    else if (k === 'text') el.textContent = v;
    else if (k.startsWith('on')) el.addEventListener(k.slice(2).toLowerCase(), v);
    else if (k === 'value' || k === 'checked' || k === 'disabled' || k === 'hidden') el[k] = v;
    else el.setAttribute(k, v === true ? '' : String(v));
  }
  append(el, kids);
  return el;
}

export function append(el, kids) {
  for (const kid of kids.flat(Infinity)) {
    if (kid == null || kid === false) continue;
    el.append(kid instanceof Node ? kid : document.createTextNode(String(kid)));
  }
  return el;
}

export function clear(el) {
  el.replaceChildren();
  return el;
}

// 24x24 line icons. `fill` marks the few solid glyphs.
const ICONS = {
  play: { d: 'M8 5.2v13.6L19 12z', fill: true },
  pause: { d: 'M7 5h3.5v14H7zM13.5 5H17v14h-3.5z', fill: true },
  stepBack: { d: 'M6 5v14M19 5.5L9 12l10 6.5z' },
  stepFwd: { d: 'M18 5v14M5 5.5L15 12 5 18.5z' },
  check: { d: 'M5 12.5l4.5 4.5L19 7.5' },
  trash: { d: 'M4.5 7h15M9.5 7V4.5h5V7M6.5 7l1 12.5h9l1-12.5M10 11v5M14 11v5' },
  copy: { d: 'M8.5 8.5h11v11h-11zM5 15.5V4.5h11' },
  folder: { d: 'M3.5 7v11h17V9H12l-2-2.5z' },
  back: { d: 'M15 5l-7 7 7 7' },
  prev: { d: 'M15 5l-7 7 7 7' },
  down: { d: 'M6 9.5l6 6 6-6' },
  next: { d: 'M9 5l7 7-7 7' },
  sliders: { d: 'M4 7h9M17 7h3M4 17h3M11 17h9M15 4.5v5M9 14.5v5' },
  grid: { d: 'M4.5 4.5h6v6h-6zM13.5 4.5h6v6h-6zM4.5 13.5h6v6h-6zM13.5 13.5h6v6h-6z' },
  speaker: { d: 'M4 9.5h3.5L12 6v12l-4.5-3.5H4zM15.5 9.2a4 4 0 010 5.6M18 6.7a7.5 7.5 0 010 10.6' },
  speakerOff: { d: 'M4 9.5h3.5L12 6v12l-4.5-3.5H4zM16 9.5l5 5M21 9.5l-5 5' },
  mic: { d: 'M12 4a2.5 2.5 0 00-2.5 2.5v5a2.5 2.5 0 005 0v-5A2.5 2.5 0 0012 4zM6.5 11a5.5 5.5 0 0011 0M12 16.5V20' },
  micOff: { d: 'M12 4a2.5 2.5 0 00-2.5 2.5v5a2.5 2.5 0 005 0v-5A2.5 2.5 0 0012 4zM6.5 11a5.5 5.5 0 0011 0M12 16.5V20M4 4l16 16' },
  chat: { d: 'M4.5 5.5h15v10.5h-7L8 19.5V16H4.5z' },
  game: { d: 'M7.5 8h9a4.5 4.5 0 014.4 5.4l-.6 2.8a2.2 2.2 0 01-3.7 1.1L14.5 15h-5l-2.1 2.3a2.2 2.2 0 01-3.7-1.1l-.6-2.8A4.5 4.5 0 017.5 8zM8.5 10.5v3M7 12h3' },
  x: { d: 'M6 6l12 12M18 6L6 18' },
  download: { d: 'M12 4.5v10M7.5 10.5l4.5 4.5 4.5-4.5M5 19.5h14' },
  winMin: { d: 'M5 12h14' },
  winMax: { d: 'M5.5 5.5h13v13h-13z' },
  winRestore: { d: 'M5 8.5h10.5V19H5zM8.5 8.5V5H19v10.5h-3.5' },
  plus: { d: 'M12 5v14M5 12h14' },
  undo: { d: 'M9 7L4 12l5 5M5 12h9.5a4.5 4.5 0 010 9H12' },
  alert: { d: 'M12 4.5l9 15.5H3zM12 10v4M12 17h.01' },
  record: { d: 'M12 7.5a4.5 4.5 0 100 9 4.5 4.5 0 000-9z', fill: true },
  keyboard: { d: 'M3.5 6.5h17v11h-17zM7 10h.01M10 10h.01M13 10h.01M16 10h.01M7.5 14h9' },
  film: { d: 'M4 4.5h16v15H4zM8 4.5v15M16 4.5v15M4 9h4M4 15h4M16 9h4M16 15h4' },
  search: { d: 'M10.5 4a6.5 6.5 0 100 13 6.5 6.5 0 000-13zM15.3 15.3L20 20' },
  more: { d: 'M12 4.4a1.7 1.7 0 100 3.4 1.7 1.7 0 000-3.4zM12 10.3a1.7 1.7 0 100 3.4 1.7 1.7 0 000-3.4zM12 16.2a1.7 1.7 0 100 3.4 1.7 1.7 0 000-3.4z', fill: true },
  edit: { d: 'M5 19l.8-3.8L16.4 4.6a1.8 1.8 0 012.5 0l.5.5a1.8 1.8 0 010 2.5L8.8 18.2zM14.6 6.4l3 3' },
};

export function icon(name, size = 18) {
  const def = ICONS[name];
  const svg = document.createElementNS(SVG_NS, 'svg');
  svg.setAttribute('viewBox', '0 0 24 24');
  svg.setAttribute('width', size);
  svg.setAttribute('height', size);
  svg.setAttribute('aria-hidden', 'true');
  svg.setAttribute('class', 'icon');
  const p = document.createElementNS(SVG_NS, 'path');
  p.setAttribute('d', def ? def.d : '');
  if (def && def.fill) {
    p.setAttribute('fill', 'currentColor');
  } else {
    p.setAttribute('fill', 'none');
    p.setAttribute('stroke', 'currentColor');
    p.setAttribute('stroke-width', name.startsWith('win') ? '1.4' : '1.8');
    p.setAttribute('stroke-linecap', 'round');
    p.setAttribute('stroke-linejoin', 'round');
  }
  svg.append(p);
  return svg;
}

export const clamp = (v, lo, hi) => Math.min(hi, Math.max(lo, v));

/** m:ss.cc for the player; whole seconds elsewhere. */
export function timecode(s) {
  s = Math.max(0, Number.isFinite(s) ? s : 0);
  const m = Math.floor(s / 60);
  const sec = Math.floor(s % 60);
  const cs = Math.floor((s * 100) % 100);
  return `${m}:${String(sec).padStart(2, '0')}.${String(cs).padStart(2, '0')}`;
}

export function duration(s) {
  s = Math.max(0, Math.round(Number.isFinite(s) ? s : 0));
  return `${Math.floor(s / 60)}:${String(s % 60).padStart(2, '0')}`;
}

export function bytes(n) {
  if (n >= 1 << 30) return `${(n / (1 << 30)).toFixed(1)} GB`;
  if (n >= 1 << 20) return `${(n / (1 << 20)).toFixed(n >= 100 * (1 << 20) ? 0 : 1)} MB`;
  return `${Math.max(1, Math.round(n / 1024))} KB`;
}

export function clockTime(unix) {
  return new Date(unix * 1000).toLocaleTimeString([], { hour: 'numeric', minute: '2-digit' });
}

export function dayLabel(unix, now = new Date()) {
  const d = new Date(unix * 1000);
  const start = (x) => new Date(x.getFullYear(), x.getMonth(), x.getDate()).getTime();
  const diff = Math.round((start(now) - start(d)) / 86400000);
  if (diff === 0) return 'Today';
  if (diff === 1) return 'Yesterday';
  return d.toLocaleDateString([], {
    weekday: 'long', month: 'short', day: 'numeric',
    ...(d.getFullYear() !== now.getFullYear() ? { year: 'numeric' } : {}),
  });
}

export function clipTitle(c) {
  return c.title || `${c.game_name} at ${clockTime(c.created_unix)}`;
}

const base = 'http://clip.localhost';
// The size is a cache buster: trimming rewrites the file. Pending clips have no size yet.
const stamp = (c) => (c.bytes ? `?v=${c.bytes}` : '');
export const videoUrl = (c) => `${base}/${encodeURIComponent(c.game_id)}/${encodeURIComponent(c.id)}.mp4${stamp(c)}`;
export const trackUrl = (c, name) => `${base}/${encodeURIComponent(c.game_id)}/${encodeURIComponent(c.id)}.${name}.m4a${stamp(c)}`;
export const thumbUrl = (c) => `${base}/${encodeURIComponent(c.game_id)}/${encodeURIComponent(c.id)}.jpg${stamp(c)}`;

// Program and game icons. The library re-renders every time the poll sees a change, so what is
// known about each URL is remembered: no flicker for icons that loaded, and a missing one is not
// requested again on every render (it is retried after a while, as the recorder may find it later).
const FAIL_MS = 30000;
const failed = new Map();
const loaded = new Set();

function iconImage(url, size) {
  const box = h('span', { class: 'gicon', 'aria-hidden': 'true' }, icon('game', Math.round(size * 0.85)));
  box.style.width = `${size}px`;
  box.style.height = `${size}px`;
  if (loaded.has(url)) box.classList.add('ok');
  const t = failed.get(url);
  if (t && Date.now() - t < FAIL_MS) return box;
  const img = h('img', { src: url, alt: '', draggable: 'false' });
  img.addEventListener('load', () => { loaded.add(url); failed.delete(url); box.classList.add('ok'); });
  img.addEventListener('error', () => { failed.set(url, Date.now()); loaded.delete(url); img.remove(); box.classList.remove('ok'); });
  box.append(img);
  return box;
}

export const gameIcon = (gameId, size = 16) => iconImage(`${base}/.icons/game/${encodeURIComponent(gameId)}.png`, size);
export const appIcon = (exe, size = 16) => iconImage(`${base}/.icons/app/${encodeURIComponent(String(exe).toLowerCase())}.png`, size);

export const keyOf = (c) => `${c.game_id}/${c.id}`;

// Windows virtual-key codes for hotkey rebinding, keyed by KeyboardEvent.code.
export function vkFromCode(code) {
  let m;
  if ((m = /^Key([A-Z])$/.exec(code))) return m[1].charCodeAt(0);
  if ((m = /^Digit([0-9])$/.exec(code))) return m[1].charCodeAt(0);
  if ((m = /^F([0-9]{1,2})$/.exec(code)) && +m[1] >= 1 && +m[1] <= 24) return 0x6f + +m[1];
  const map = {
    Space: 0x20, Insert: 0x2d, Delete: 0x2e, Home: 0x24, End: 0x23, PageUp: 0x21, PageDown: 0x22,
    Backquote: 0xc0, Minus: 0xbd, Equal: 0xbb, BracketLeft: 0xdb, BracketRight: 0xdd,
    Semicolon: 0xba, Quote: 0xde, Comma: 0xbc, Period: 0xbe, Slash: 0xbf, Backslash: 0xdc,
    Numpad0: 0x60, Numpad1: 0x61, Numpad2: 0x62, Numpad3: 0x63, Numpad4: 0x64,
    Numpad5: 0x65, Numpad6: 0x66, Numpad7: 0x67, Numpad8: 0x68, Numpad9: 0x69,
  };
  return map[code] || 0;
}

export function vkName(vk) {
  if (vk >= 0x41 && vk <= 0x5a) return String.fromCharCode(vk);
  if (vk >= 0x30 && vk <= 0x39) return String.fromCharCode(vk);
  if (vk >= 0x70 && vk <= 0x87) return `F${vk - 0x6f}`;
  if (vk >= 0x60 && vk <= 0x69) return `Num ${vk - 0x60}`;
  const names = {
    0x20: 'Space', 0x2d: 'Insert', 0x2e: 'Delete', 0x24: 'Home', 0x23: 'End', 0x21: 'Page Up',
    0x22: 'Page Down', 0xc0: '`', 0xbd: '-', 0xbb: '=', 0xdb: '[', 0xdd: ']', 0xba: ';',
    0xde: "'", 0xbc: ',', 0xbe: '.', 0xbf: '/', 0xdc: '\\',
  };
  return names[vk] || `Key ${vk}`;
}

export function hotkeyLabel(k) {
  return [k.ctrl && 'Ctrl', k.alt && 'Alt', k.shift && 'Shift', vkName(k.vk)].filter(Boolean).join(' + ');
}
