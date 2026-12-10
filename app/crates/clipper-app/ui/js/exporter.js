// Copying a clip to the clipboard (Discord-sized or original) is one job at a time for the whole
// app, whether it was started from the library or from the player.
import { api } from './api.js';
import { toast } from './toast.js';
import { h, clear, append, bytes } from './util.js';

let job = null;
export const exporting = () => job != null;

const labelOf = (mode) => (mode === 'discord' ? 'Preparing for Discord' : 'Copying original');

/**
 * Starts the job. `ui` = { progress(label, pct, note), end() }; `end` runs on any outcome, after
 * which the result has been announced in a toast. Returns false when another copy is running.
 */
export async function startExport(clip, opts, ui) {
  if (job) { toast('Another copy is still running.'); return false; }
  // Only one export runs at a time, so events that arrive before the id is known belong to this job.
  const mine = { id: null, mode: opts.mode, cancelRequested: false, ui };
  job = mine;
  ui.progress(labelOf(opts.mode), 0, null);
  try {
    const id = await api.exportClip(clip, opts);
    if (mine.id == null) mine.id = id;
    if (mine.cancelRequested) api.cancelExport(id).catch(() => {});
  } catch (e) {
    if (job === mine) {
      job = null;
      ui.end();
      toast(String(e), { kind: 'error', ms: 6000 });
    }
  }
  return true;
}

export function cancelExport() {
  if (!job) return;
  job.cancelRequested = true;
  if (job.id != null) api.cancelExport(job.id).catch(() => {});
}

api.on('export-progress', (p) => {
  if (!job) return;
  if (job.id == null) job.id = p.job;
  else if (job.id !== p.job) return;
  if (p.state === 'running') return job.ui.progress(labelOf(job.mode), p.pct, p.note);
  const { mode, ui } = job;
  job = null;
  ui.end();
  if (p.state === 'done') {
    toast(mode === 'discord' ? `Copied, ${bytes(p.bytes)}. Paste it into Discord.` : `Copied, ${bytes(p.bytes)}. Paste it where you like.`, { ms: 4500 });
  } else if (p.state === 'error') {
    toast(p.message || 'Export failed.', { kind: 'error', ms: 0 });
  } else {
    toast('Copy cancelled');
  }
}).catch(() => {});

/** The progress box shared by the player and the library. */
export function drawProgress(box, label, pct, note) {
  box.hidden = false;
  const done = pct >= 1;
  const fill = h('div', { class: 'bar-fill' });
  fill.style.width = `${Math.round(pct * 100)}%`;
  append(clear(box), [
    h('div', { class: 'export-top' },
      h('span', { class: 'export-label', text: label }),
      note ? h('span', { class: 'export-note', text: note }) : null,
      h('button', { class: 'btn small ghost', type: 'button', disabled: done, onclick: cancelExport }, 'Cancel')),
    h('div', { class: 'bar', role: 'progressbar', 'aria-valuemin': 0, 'aria-valuemax': 100, 'aria-valuenow': Math.round(pct * 100) }, fill)]);
}
