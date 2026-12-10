// The "Add" dropdown in the status pill: pick an open app and Clipper always records it.
import { api } from './api.js';
import { refreshConfig } from './store.js';
import { toast } from './toast.js';
import { h, icon, clear, appIcon } from './util.js';

export function createAddGame({ onChange }) {
  const button = h('button', {
    class: 'add-btn', type: 'button', title: 'Add a game',
    'aria-label': 'Add a game', 'aria-haspopup': 'menu', 'aria-expanded': 'false',
    onclick: () => (isOpen() ? close() : open()),
  }, 'Add', icon('down', 13));

  const list = h('div', { class: 'add-list' });
  const browse = h('button', { class: 'add-item', type: 'button', role: 'menuitem', tabindex: '-1', onclick: pickFile },
    icon('folder', 16), h('span', { class: 'names' }, h('span', { text: 'Choose a program…' })));
  const menu = h('div', { class: 'add-menu', role: 'menu', 'aria-label': 'Add a game', hidden: true },
    h('div', { class: 'add-head', role: 'presentation' },
      h('strong', { text: 'Add a game' }), h('span', { text: 'Pick an open app to always record it.' })),
    list, h('div', { class: 'add-foot', role: 'presentation' }, browse));

  const isOpen = () => !menu.hidden;
  const items = () => [...menu.querySelectorAll('.add-item')];

  function place() {
    const r = button.getBoundingClientRect();
    menu.style.top = `${Math.round(r.bottom + 10)}px`;
    menu.style.right = `${Math.max(12, Math.round(window.innerWidth - r.right - 6))}px`;
  }

  async function open() {
    menu.hidden = false;
    button.setAttribute('aria-expanded', 'true');
    place();
    clear(list);
    browse.focus();
    let apps;
    try { apps = await api.openApps(); } catch (e) { close(); fail(e); return; }
    if (!isOpen()) return;
    clear(list);
    if (apps.length) list.append(...apps.map(item));
    else list.append(h('div', { class: 'add-empty', text: 'No apps are open. Start your game, then try again.' }));
    items()[0].focus();
  }

  function close(refocus = false) {
    if (!isOpen()) return;
    menu.hidden = true;
    button.setAttribute('aria-expanded', 'false');
    if (refocus) button.focus();
  }

  function item(a) {
    const el = h('button', {
      class: 'add-item', type: 'button', role: 'menuitemcheckbox', tabindex: '-1', title: a.title,
      onclick: () => { close(true); set(a.exe, a.title, !a.added); },
    }, appIcon(a.exe, 22), h('span', { class: 'names' }, h('span', { text: a.title }), h('span', { class: 'exe', text: a.added ? `${a.exe}, added` : a.exe })),
    icon(a.added ? 'check' : 'plus', 15));
    el.setAttribute('aria-checked', String(a.added));
    return el;
  }

  async function set(exe, name, on, undoable = true) {
    try {
      await api.setGame(exe, on);
      await refreshConfig();
      onChange();
      toast(on ? `Clipper will always record ${name}` : `${name} is no longer always recorded`, {
        ms: 5000,
        action: undoable ? { label: 'Undo', run: () => set(exe, name, !on, false) } : null,
      });
    } catch (e) { fail(e); }
  }

  async function pickFile() {
    close(true);
    try {
      const exe = await api.browseGame();
      if (exe) await set(exe, exe, true);
    } catch (e) { fail(e); }
  }

  const fail = (e) => toast(`Couldn't add the game: ${e}`, { kind: 'error', ms: 6000 });

  function onKey(e) {
    const all = items();
    const at = all.indexOf(document.activeElement);
    const to = { ArrowDown: at + 1, ArrowUp: at - 1, Home: 0, End: all.length - 1 }[e.key];
    if (e.key === 'Escape') { e.preventDefault(); close(true); }
    else if (e.key === 'Tab') close();
    else if (to !== undefined) { e.preventDefault(); all[(to + all.length) % all.length].focus(); }
  }

  document.addEventListener('pointerdown', (e) => {
    if (isOpen() && !menu.contains(e.target) && !button.contains(e.target)) close();
  });
  window.addEventListener('resize', () => close());

  return { button, menu, isOpen, close, onKey };
}
