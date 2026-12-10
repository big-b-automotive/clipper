// "Update available" in the top bar and its popover. The backend decides what is newer
// (strict version compare, once a day); this only shows it and walks through the update.
import { api } from './api.js';
import { store, refreshUpdate } from './store.js';
import { toast } from './toast.js';
import { h, icon, clear, append } from './util.js';

// If the installer never closes the window, something went wrong without telling us.
const INSTALL_GIVE_UP_MS = 120000;

export function createUpdater() {
  const button = h('button', {
    class: 'update-btn', type: 'button', hidden: true,
    'aria-haspopup': 'dialog', 'aria-expanded': 'false',
    onclick: () => (isOpen() ? close(true) : open()),
  });
  const menu = h('div', { class: 'add-menu update-pop', role: 'dialog', 'aria-label': 'Update available', hidden: true });

  // null, or { state: 'downloading' | 'verifying' | 'installing', done, total }
  let work = null;
  let giveUp = null;
  // Hidden until the next start of the app, which is when this page is loaded afresh.
  let later = null;

  const info = () => store.update;
  const version = () => info()?.latest || null;
  const shown = () => (work != null || (version() && version() !== later));
  const isOpen = () => !menu.hidden;

  function pct() {
    return work && work.total > 0 ? Math.min(100, Math.floor((work.done / work.total) * 100)) : 0;
  }

  function label() {
    if (!work) return 'Update available';
    if (work.state === 'downloading') return `Updating ${pct()}%`;
    if (work.state === 'verifying') return 'Checking download';
    return 'Installing';
  }

  function place() {
    const r = button.getBoundingClientRect();
    menu.style.top = `${Math.round(r.bottom + 10)}px`;
    menu.style.right = `${Math.max(12, Math.round(window.innerWidth - r.right - 6))}px`;
  }

  /** Redraws the button, and the popover if it is open. */
  function draw() {
    const v = version();
    button.hidden = !shown();
    if (button.hidden) { close(); return; }
    button.disabled = false;
    button.classList.toggle('busy', work != null);
    clear(button).append(
      work ? h('span', { class: 'update-dot spin', 'aria-hidden': 'true' }) : icon('download', 15),
      h('span', { class: 'update-long', text: label() }),
      h('span', { class: 'update-short', text: work ? label() : 'Update' }));
    button.title = work ? label() : `Clipper ${v} is out`;
    button.setAttribute('aria-label', label());
    if (isOpen()) drawMenu();
  }

  function drawMenu() {
    const v = version() || '';
    const installed = !!info()?.installed;
    const busy = work != null;
    const go = h('button', { class: 'btn primary small', type: 'button', disabled: busy, onclick: start },
      icon('download', 14), installed ? 'Update' : 'Download');
    const bar = h('span', { class: 'meter-fill' });
    bar.style.width = `${work?.state === 'downloading' ? pct() : 100}%`;
    append(clear(menu), [
      h('div', { class: 'add-head', role: 'presentation' },
        h('strong', { text: `Clipper ${v} is out.` }), h('span', { text: `You have ${info()?.current}.` })),
      busy ? h('div', { class: 'update-progress' },
        h('span', { class: 'update-status', role: 'status', text: label() }),
        h('span', { class: 'meter wide', role: 'img', 'aria-label': label() }, bar)) : null,
      !installed && !busy ? h('p', { class: 'update-note', text: 'This copy was not installed with the setup program, so it opens the download page instead.' }) : null,
      h('div', { class: 'update-actions' },
        go,
        h('button', { class: 'btn ghost small', type: 'button', onclick: whatsNew }, "What's new"),
        h('button', { class: 'btn ghost small', type: 'button', disabled: busy, onclick: postpone }, 'Later'))]);
  }

  function open() {
    if (!version()) return;
    menu.hidden = false;
    button.setAttribute('aria-expanded', 'true');
    drawMenu();
    place();
    (menu.querySelector('.btn:not(:disabled)') || button).focus();
  }

  function close(refocus = false) {
    if (!isOpen()) return;
    menu.hidden = true;
    button.setAttribute('aria-expanded', 'false');
    if (refocus) button.focus();
  }

  function postpone() {
    later = version();
    close(true);
    draw();
  }

  async function whatsNew() {
    try { await api.openRelease(version()); } catch (e) { toast(`Couldn't open the release page: ${e}`, { kind: 'error', ms: 6000 }); }
  }

  async function start() {
    const v = version();
    if (!v || work) return;
    if (!info().installed) {
      // A copy from the zip cannot replace itself: the release page has the new zip and the setup.
      await whatsNew();
      close();
      return;
    }
    work = { state: 'downloading', done: 0, total: 0 };
    draw();
    try {
      await api.installUpdate(v);
      // The installer runs and closes this window; wait for that.
      work = { state: 'installing', done: 0, total: 0 };
      draw();
      giveUp = setTimeout(() => {
        work = null;
        draw();
        toast("The installer didn't finish. Try again.", { kind: 'error', ms: 8000, action: { label: 'Try again', run: () => { open(); } } });
      }, INSTALL_GIVE_UP_MS);
    } catch (e) {
      clearTimeout(giveUp);
      work = null;
      draw();
      toast(`Couldn't update: ${e}`, { kind: 'error', ms: 10000, action: { label: 'Try again', run: start } });
    }
  }

  api.on('update-progress', (p) => {
    if (!work) return;
    work = { state: p.state, done: p.done, total: p.total };
    draw();
  });
  api.on('update-changed', async () => { await refreshUpdate(); draw(); });

  document.addEventListener('pointerdown', (e) => {
    if (isOpen() && !menu.contains(e.target) && !button.contains(e.target)) close();
  });
  window.addEventListener('resize', () => { if (isOpen()) place(); });

  return {
    button, menu, isOpen, close, draw,
    /** The user asked ("Check now"): a version they put off before is news again. */
    show() { later = null; draw(); },
    onKey(e) {
      if (e.key === 'Escape') { e.preventDefault(); close(true); }
    },
  };
}
