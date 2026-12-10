import { h, icon, clear } from './util.js';

const KEYS = [
  ['Review', [
    ['Space', 'Play or pause'],
    ['Enter', 'Keep and go to the next clip'],
    ['Del', 'Delete (you can undo for 5 seconds)'],
    ['J / K', 'Previous / next clip'],
    ['Esc', 'Back to the library, or cancel a copy'],
    ['/', 'Search the library'],
  ]],
  ['Trim and play', [
    ['I / O', 'Set trim start / end at the playhead (then press Trim)'],
    ['Left / Right', 'Skip 1 second (Shift: 5 seconds)'],
    [', / .', 'Step one frame back / forward'],
    ['M', 'Mute the preview'],
  ]],
  ['Copy', [
    ['Ctrl + C', 'Copy for Discord (under 20 MB)'],
    ['Ctrl + Shift + C', 'Copy original quality'],
    ['1 2 3', 'Leave out Game / Chat / Mic in the copy'],
    ['Ctrl + Z', 'Undo the last delete'],
  ]],
];

export function createHelp() {
  const dialog = h('div', { class: 'help-backdrop', hidden: true, onclick: (e) => { if (e.target === dialog) close(); } });
  let opener = null;
  function open() {
    opener = document.activeElement;
    clear(dialog).append(h('div', { class: 'help', role: 'dialog', 'aria-modal': 'true', 'aria-label': 'Keyboard shortcuts' },
      h('div', { class: 'help-head' }, h('h2', { text: 'Keyboard shortcuts' }),
        h('button', { class: 'icon-btn', type: 'button', 'aria-label': 'Close', onclick: close }, icon('x'))),
      h('div', { class: 'help-cols' }, KEYS.map(([title, rows]) => h('div', {},
        h('h3', { text: title }),
        h('dl', {}, rows.map(([k, d]) => h('div', { class: 'kv' },
          h('dt', {}, k.split(' / ').map((p, i) => [i ? ' / ' : null, h('kbd', { text: p })])),
          h('dd', { text: d })))))))));
    dialog.hidden = false;
    dialog.querySelector('button').focus();
  }
  function close() {
    dialog.hidden = true;
    if (opener && opener.focus) opener.focus();
  }
  return { el: dialog, open, close, isOpen: () => !dialog.hidden };
}
