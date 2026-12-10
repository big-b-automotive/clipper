// Minimize, maximize and close, since the window has no native title bar.
import { api } from './api.js';
import { h, icon } from './util.js';

export function createWindowButtons() {
  const win = api.window();
  // Out of the tab order, like the native buttons they replace.
  const btn = (cls, label, ic, onclick) => h('button', {
    class: `win-btn ${cls}`, type: 'button', tabindex: '-1', title: label, 'aria-label': label, onclick,
  }, icon(ic, 16));
  const max = btn('max', 'Maximize', 'winMax', () => win.toggleMaximize());

  let shown = false;
  async function sync() {
    const on = await win.isMaximized().catch(() => false);
    if (on === shown) return;
    shown = on;
    const label = on ? 'Restore' : 'Maximize';
    max.title = label;
    max.setAttribute('aria-label', label);
    max.replaceChildren(icon(on ? 'winRestore' : 'winMax', 16));
  }
  window.addEventListener('resize', sync);
  sync();

  return h('div', { class: 'win-btns' },
    btn('min', 'Minimize', 'winMin', () => win.minimize()),
    max,
    btn('close', 'Close', 'x', () => win.close()));
}
