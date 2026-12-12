// Drives the real UI like a person would, then leaves the outcome in the page for run.mjs.
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
async function until(fn, what, ms = 10000) {
  const t = Date.now();
  while (Date.now() - t < ms) {
    const v = fn();
    if (v) return v;
    await sleep(50);
  }
  throw new Error(`timed out waiting for ${what}`);
}
const steps = [];
async function step(name, fn) {
  try { await fn(); steps.push({ name, ok: true }); } catch (e) { steps.push({ name, ok: false, detail: String(e.message || e) }); }
}
const $ = (s) => document.querySelector(s);
const sections = () => [...document.querySelectorAll('h2')].map((h) => h.textContent);

await step('library lists the clip', () => until(() => $('.card-open'), 'a clip card'));

await step('settings has a Recording section that saves "Always"', async () => {
  $('[data-view=settings]').click();
  await until(() => sections().includes('Recording'), 'the Recording section');
  $('#when').click();
  const opt = await until(() => [...document.querySelectorAll('[role=option]')].find((o) => o.textContent === 'Always'), 'the Always option');
  opt.click();
  await until(() => window.__report.saved.at(-1)?.record_when === 'always', 'record_when to be saved as always');
  await until(() => document.querySelectorAll('.row.off').length === 2, 'the app lists to grey out');
});

await step('opening a clip loads its three tracks', async () => {
  $('[data-view=library]').click();
  (await until(() => $('.card-open'), 'a clip card')).click();
  const tracks = () => performance.getEntriesByType('resource').filter((e) => /\.m4a(\?|$)/.test(e.name));
  await until(() => tracks().length >= 3, 'three track requests');
  await sleep(500); // time for the decode to succeed or log why it did not
  const bad = window.__report.warnings.filter((w) => w.includes('per-track audio unavailable'));
  if (bad.length) throw new Error(bad.join(' | '));
});

const pre = document.createElement('pre');
pre.id = '__result';
pre.textContent = JSON.stringify({ steps, ...window.__report });
document.body.append(pre);
