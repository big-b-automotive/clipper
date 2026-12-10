import { h, icon } from './util.js';

let host;
let live;

export function initToasts(parent) {
  host = h('div', { class: 'toasts' });
  live = h('div', { class: 'sr-only', role: 'status', 'aria-live': 'polite' });
  parent.append(host, live);
}

/**
 * kind: 'info' | 'error'. `action` = { label, run }. `ms` = 0 keeps it until dismissed.
 * Returns { dismiss }.
 */
export function toast(message, { kind = 'info', action = null, ms = 3500, countdown = false } = {}) {
  const el = h('div', { class: `toast ${kind}` },
    kind === 'error' ? icon('alert', 16) : null,
    h('span', { class: 'toast-msg', text: message }));
  let gone = false;
  const dismiss = () => {
    if (gone) return;
    gone = true;
    el.classList.add('leaving');
    setTimeout(() => el.remove(), 160);
  };
  if (action) {
    el.append(h('button', {
      class: 'toast-action',
      onclick: () => { dismiss(); action.run(); },
    }, action.label));
  }
  if (ms === 0) {
    el.append(h('button', { class: 'icon-btn', 'aria-label': 'Dismiss', onclick: dismiss }, icon('x', 14)));
  }
  if (countdown && ms > 0) {
    const bar = h('span', { class: 'toast-bar' });
    bar.style.animationDuration = `${ms}ms`;
    el.append(bar);
  }
  host.append(el);
  while (host.children.length > 3) host.firstChild.remove();
  live.textContent = message;
  if (ms > 0) setTimeout(dismiss, ms);
  return { dismiss };
}
