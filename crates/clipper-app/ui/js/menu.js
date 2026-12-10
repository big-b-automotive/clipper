// The clip menu: one popup, used by right-click, the Menu key and the three-dots button.
import { h, icon } from './util.js';

let current = null;

/**
 * items: [{ label, icon, danger, run }, ...]; '-' makes a separator (extra ones are dropped); false entries are skipped.
 * Place it with `x`/`y` (the pointer) or under `anchor` (a button). `restore()` names the element
 * to focus on close, for when the opener was rebuilt by a refresh in the meantime.
 */
export function openMenu({ items, x, y, anchor, restore }) {
  closeMenu();
  const opener = document.activeElement;
  // Separators only between items: drop any that would lead, trail or follow another.
  const clean = [];
  for (const it of items.filter(Boolean)) if (it !== '-' || (clean.length && clean[clean.length - 1] !== '-')) clean.push(it);
  while (clean[clean.length - 1] === '-') clean.pop();
  if (!clean.length) return;

  const menu = h('div', { class: 'ctx-menu', role: 'menu', 'aria-label': 'Clip actions' },
    clean.map((it) => (it !== '-' ? h('button', {
      class: `ctx-item${it.danger ? ' danger' : ''}`, type: 'button', role: 'menuitem', tabindex: '-1',
      onclick: () => { closeMenu(true); it.run(); },
    }, icon(it.icon, 16), h('span', { text: it.label })) : h('div', { class: 'ctx-sep', role: 'separator' }))));
  document.body.append(menu);

  // Inside the window, whatever the starting point: flips up or left when it would not fit.
  const m = menu.getBoundingClientRect();
  const W = window.innerWidth;
  const H = window.innerHeight;
  let left;
  let top;
  if (anchor) {
    const r = anchor.getBoundingClientRect();
    left = r.right - m.width;
    top = r.bottom + 4;
    if (top + m.height > H - 8) top = r.top - 4 - m.height;
  } else {
    left = x;
    top = y;
    if (top + m.height > H - 8) top = y - m.height;
  }
  menu.style.left = `${Math.round(Math.max(8, Math.min(left, W - m.width - 8)))}px`;
  menu.style.top = `${Math.round(Math.max(8, Math.min(top, H - m.height - 8)))}px`;

  const items$ = () => [...menu.querySelectorAll('.ctx-item')];
  const onKey = (e) => {
    // The app's own shortcuts (Delete, Enter, J/K...) must not see keys meant for the menu.
    e.stopPropagation();
    const all = items$();
    const at = all.indexOf(document.activeElement);
    const to = { ArrowDown: (at + 1) % all.length, ArrowUp: (at - 1 + all.length) % all.length, Home: 0, End: all.length - 1 }[e.key];
    if (e.key === 'Escape') { e.preventDefault(); closeMenu(true); }
    else if (e.key === 'Tab') { e.preventDefault(); closeMenu(true); }
    else if (to !== undefined) { e.preventDefault(); all[to].focus(); }
  };
  const outside = (e) => { if (!menu.contains(e.target)) closeMenu(); };
  const scrolled = (e) => { if (!menu.contains(e.target)) closeMenu(); };
  const away = () => closeMenu();
  menu.addEventListener('keydown', onKey);
  menu.addEventListener('contextmenu', (e) => e.preventDefault());
  document.addEventListener('pointerdown', outside, true);
  document.addEventListener('scroll', scrolled, true);
  window.addEventListener('resize', away);
  window.addEventListener('blur', away);

  current = {
    menu,
    close(refocus) {
      menu.remove();
      document.removeEventListener('pointerdown', outside, true);
      document.removeEventListener('scroll', scrolled, true);
      window.removeEventListener('resize', away);
      window.removeEventListener('blur', away);
      if (refocus) {
        const back = (restore && restore()) || (opener && opener.isConnected ? opener : null);
        back?.focus();
      }
    },
  };
  items$()[0].focus();
}

export function closeMenu(refocus = false) {
  const c = current;
  current = null;
  c?.close(refocus === true);
}

export const menuOpen = () => current != null;
