// A dropdown that matches the rest of the app, with the keyboard behavior of a native one.
import { h, icon } from './util.js';

/**
 * `options` is [[value, label, makeIcon?], ...]; `makeIcon()` returns a fresh element (a game's
 * icon, say) shown before the label. Returns the button plus `value` and `setOptions`.
 */
export function createSelect({ label, options, value, onChange = () => {} }) {
  const text = h('span', { class: 'select-text' });
  const lead = h('span', { class: 'select-lead', hidden: true });
  const button = h('button', {
    class: 'select', type: 'button', 'aria-haspopup': 'listbox', 'aria-expanded': 'false',
    onclick: () => (menu ? close() : open()),
  }, lead, text, icon('down', 14));
  let shown = null; // what the button currently displays, so a refresh that changes nothing leaves it alone
  let menu = null;
  let typed = '';
  let typedAt = 0;

  function sync() {
    const cur = options.find(([v]) => v === value) || options[0] || ['', ''];
    const sig = `${cur[0]}\n${cur[1]}\n${cur[2] ? 1 : 0}`;
    if (sig === shown) return;
    shown = sig;
    text.textContent = cur[1];
    lead.replaceChildren(...(cur[2] ? [cur[2]()] : []));
    lead.hidden = !cur[2];
    button.setAttribute('aria-label', `${label}: ${cur[1]}`);
  }

  function pick(v) {
    close(true);
    if (v === value) return;
    value = v;
    sync();
    onChange(v);
  }

  function open() {
    menu = h('div', { class: 'select-menu', role: 'listbox', 'aria-label': label },
      options.map(([v, l, mk]) => h('button', {
        class: 'select-item', type: 'button', role: 'option', tabindex: '-1',
        'aria-selected': String(v === value), onclick: () => pick(v),
      }, mk ? mk() : null, h('span', { text: l, title: l }), icon('check', 15))));
    menu.addEventListener('keydown', onKey);
    document.body.append(menu);
    place();
    button.setAttribute('aria-expanded', 'true');
    document.addEventListener('pointerdown', outside, true);
    document.addEventListener('scroll', scrolled, true);
    window.addEventListener('resize', close);
    window.addEventListener('blur', close);
    (menu.querySelector('[aria-selected="true"]') || menu.firstElementChild)?.focus();
  }

  function place() {
    const r = button.getBoundingClientRect();
    menu.style.minWidth = `${Math.round(r.width)}px`;
    const m = menu.getBoundingClientRect();
    const below = r.bottom + 6;
    // Opens upward when there is no room below.
    const top = below + m.height > window.innerHeight - 12 ? Math.max(12, r.top - 6 - m.height) : below;
    menu.style.top = `${Math.round(top)}px`;
    menu.style.left = `${Math.round(Math.max(12, Math.min(r.left, window.innerWidth - m.width - 12)))}px`;
  }

  function close(refocus) {
    if (!menu) return;
    menu.remove();
    menu = null;
    button.setAttribute('aria-expanded', 'false');
    document.removeEventListener('pointerdown', outside, true);
    document.removeEventListener('scroll', scrolled, true);
    window.removeEventListener('resize', close);
    window.removeEventListener('blur', close);
    // Listeners pass an event here; only an explicit `true` moves focus.
    if (refocus === true) button.focus();
  }

  function outside(e) { if (!menu.contains(e.target) && !button.contains(e.target)) close(); }
  function scrolled(e) { if (!menu.contains(e.target)) close(); }

  function onKey(e) {
    // The app's own shortcuts must not see keys meant for the list.
    e.stopPropagation();
    const items = [...menu.children];
    const at = items.indexOf(document.activeElement);
    const to = { ArrowDown: Math.min(at + 1, items.length - 1), ArrowUp: Math.max(at - 1, 0), Home: 0, End: items.length - 1 }[e.key];
    if (e.key === 'Escape') { e.preventDefault(); close(true); }
    else if (e.key === 'Tab') close(true);
    else if (to !== undefined) { e.preventDefault(); items[to].focus(); }
    else if (e.key.length === 1 && e.key !== ' ' && !e.ctrlKey && !e.altKey && !e.metaKey) {
      typed = (e.timeStamp - typedAt < 600 ? typed : '') + e.key.toLowerCase();
      typedAt = e.timeStamp;
      items[options.findIndex(([, l]) => l.toLowerCase().startsWith(typed))]?.focus();
    }
  }

  button.addEventListener('keydown', (e) => {
    if (!menu && (e.key === 'ArrowDown' || e.key === 'ArrowUp')) {
      e.preventDefault();
      e.stopPropagation();
      open();
    }
  });

  sync();
  return {
    button,
    get value() { return value; },
    setOptions(next, v) {
      // A list that is open stays as it is; a refresh must not move things under the pointer.
      if (menu) return;
      options = next;
      value = v;
      sync();
    },
  };
}
