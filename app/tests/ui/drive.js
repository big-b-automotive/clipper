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

await step('library lists the clip as new, with nothing to approve', async () => {
  await until(() => $('.card-open'), 'a clip card');
  if (!$('.new-badge')) throw new Error('an unwatched clip is not marked');
  if ($('.act.keep')) throw new Error('there is still a Keep button');
});

await step('watching a clip is reported once', async () => {
  $('.card-open').click();
  const video = await until(() => $('.player:not([hidden]) video'), 'the player');
  // The test clip has no picture to play, so say it has played.
  Object.defineProperty(video, 'played', { configurable: true, get: () => ({ length: 1, start: () => 0, end: () => 3 }) });
  video.dispatchEvent(new Event('timeupdate'));
  video.dispatchEvent(new Event('timeupdate'));
  await until(() => window.__report.viewed === 1, 'one view_clip call');
  delete video.played;
});

const openPage = async (id) => {
  $(`[data-page=${id}]`).click();
  await until(() => $(`[data-page=${id}].on`), `the ${id} page`);
};

await step('settings has a page per topic', async () => {
  $('[data-view=settings]').click();
  await until(() => $('[data-page]'), 'the settings sections');
  for (const id of ['recording', 'clipping', 'phrases', 'apps', 'storage', 'general']) {
    await openPage(id);
    if (!$('.settings-pane .row')) throw new Error(`the ${id} page is empty`);
  }
});

await step('the clip folder can be chosen and reset', async () => {
  await openPage('storage');
  $('#clips-dir-choose').click();
  await until(() => window.__report.saved.some((c) => c.clips_dir === 'C:\\ClipsElsewhere'), 'the folder to be saved');
  await until(() => $('#clips-dir-reset'), 'the reset button');
  $('#clips-dir-reset').click();
  await until(() => window.__report.saved.at(-1)?.clips_dir === '', 'the default to be saved');
});

await step('the microphone can be chosen, and its absence shows', async () => {
  await openPage('recording');
  await until(() => $('#mic-device'), 'the microphone choice');
  $('#mic-device').click();
  await until(() => document.querySelector('.select-menu'), 'the microphone list');
  const opt = [...document.querySelectorAll('.select-menu [role=option]')].find((o) => o.textContent.includes('Headset'));
  if (!opt) throw new Error('the headset is not offered');
  opt.click();
  await until(() => window.__report.saved.at(-1)?.mic_device === 'mic-b', 'the microphone to be saved');
  $('#mic').click();
  await until(() => window.__report.saved.at(-1)?.record_mic === false, 'the microphone to be switched off');
  await until(() => document.getElementById('no-mic'), 'the crossed-out microphone');
  if ($('#mic-device')) throw new Error('the choice stays while the microphone is off');
  $('#mic').click();
  await until(() => window.__report.saved.at(-1)?.record_mic === true && !document.getElementById('no-mic'), 'the microphone to come back');
});

await step('the trigger switches sit under the master switch', async () => {
  await openPage('clipping');
  $('#clip-game').click();
  await until(() => window.__report.saved.at(-1)?.clip_game === false, 'clip_game to be saved as off');
  if (window.__report.saved.at(-1).clip_phrases !== true) throw new Error('phrases were switched off too');
  $('#auto').click();
  await until(() => $('.sub-rows.off')?.inert, 'the triggers to grey out');
  await openPage('phrases');
  if (!$('#phrases-off')) throw new Error('the phrases page does not say they are switched off');
  await openPage('clipping');
  $('#auto').click();
  await until(() => window.__report.saved.at(-1)?.auto_clip === true && !$('.sub-rows.off'), 'the triggers to come back');
});

await step('the recording page saves "Always"', async () => {
  await openPage('recording');
  $('#when').click();
  const opt = await until(() => [...document.querySelectorAll('[role=option]')].find((o) => o.textContent === 'Always'), 'the Always option');
  opt.click();
  await until(() => window.__report.saved.at(-1)?.record_when === 'always', 'record_when to be saved as always');
  await openPage('apps');
  await until(() => document.querySelectorAll('.row.off').length === 2, 'the app lists to grey out');
});

await step('desktop capture offers each screen and saves the choice', async () => {
  await openPage('recording');
  const tile = await until(() => $('[data-screen="screen-b"]'), 'the second screen');
  if (!$('[data-screen=""]')) throw new Error('there is no automatic choice');
  tile.click();
  await until(() => window.__report.saved.some((c) => c.capture_screen === 'screen-b'), 'the choice to be saved');
  if ($('[data-screen="screen-b"]').getAttribute('aria-pressed') !== 'true') throw new Error('the choice is not marked');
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
