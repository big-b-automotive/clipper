import { createSelect } from './select.js';
import { api } from './api.js';
import { store, refreshConfig, refreshUpdate, announce } from './store.js';
import { toast } from './toast.js';
import { h, icon, clear, vkFromCode, hotkeyLabel, appIcon } from './util.js';

// One short page at a time, listed down the side.
const PAGES = [
  ['recording', 'Recording'],
  ['clipping', 'Clipping'],
  ['phrases', 'Phrases'],
  ['apps', 'Apps'],
  ['storage', 'Storage'],
  ['general', 'General'],
];
const ROLES = { heads_up: 'Heads-up', clip_it: 'Clip it' };
const WHEN = [
  ['game_running', 'When a game is running'],
  ['game_focused', 'When a game is focused'],
  ['always', 'Always'],
];
// Each "when" keeps its own capture choice, so the box below follows the selected one.
const CAPTURE_KEY = { game_focused: 'capture_focused', game_running: 'capture_running', always: 'capture_always' };
const CAPTURE = [['window', 'Game window'], ['desktop', 'Desktop']];
const WHEN_NOTE = {
  game_running: 'Starts when a game comes to the front (a game you added starts as soon as it is open) and keeps going when you tab out, until the game closes. If the game window goes away, the picture turns black but sound keeps recording.',
  game_focused: 'Records while a game is in front. When you tab out, the picture turns black and nothing is heard, and recording carries on when you return.',
  always: 'Records whatever you are doing, with no game needed.',
};

export function createSettings({ updater }) {
  const el = h('section', { class: 'settings', 'aria-label': 'Settings' });
  let capture = null; // { which, button }
  // The open page, kept while the app is open.
  let page = 'recording';
  let saveTimer = null;
  let saveSeq = 0;
  // From the registry, not the config: another copy or the tray menu may have changed it.
  let autostart = false;
  // Screens with a picture of each, taken when asked for. Null until then.
  let screens = null;
  let mics = null;
  let picturing = false;
  // Result of the last "Check now" in this visit: { text, error } or null while checking.
  let checked = { text: '', error: false };
  let checking = false;

  const cfg = () => store.config;

  /** Saves instantly (debounced a hair so sliders and typing do not hammer the disk). */
  function save() {
    clearTimeout(saveTimer);
    saveTimer = setTimeout(async () => {
      const seq = ++saveSeq;
      try {
        const clean = await api.setConfig(cfg());
        // Adopt the backend's cleaned values only if nothing newer was typed meanwhile.
        if (seq === saveSeq) Object.assign(store.config, clean);
      } catch (e) {
        toast(`Couldn't save settings: ${e}`, { kind: 'error' });
      }
    }, 200);
  }

  const row = (label, desc, control, id) => h('div', { class: 'row' },
    h('div', { class: 'row-text' },
      h('label', { class: 'row-label', for: id, text: label }),
      desc ? h('div', { class: 'row-desc', id: `${id}-d`, text: desc }) : null),
    h('div', { class: 'row-ctl' }, control));

  const section = (title, intro, ...rows) => h('section', { class: 'group' },
    h('h2', { text: title }), intro ? h('p', { class: 'group-intro' }, intro) : null, h('div', { class: 'rows' }, rows));

  function sw(id, key, onChange) {
    const i = h('input', { type: 'checkbox', class: 'switch', id, checked: !!cfg()[key], 'aria-describedby': `${id}-d` });
    i.addEventListener('change', () => { cfg()[key] = i.checked; save(); onChange?.(); });
    return i;
  }

  function autostartSwitch(id) {
    const i = h('input', { type: 'checkbox', class: 'switch', id, checked: autostart, 'aria-describedby': `${id}-d` });
    i.addEventListener('change', async () => {
      const want = i.checked;
      i.disabled = true;
      try {
        autostart = await api.setAutostart(want);
      } catch (e) {
        autostart = !want;
        toast(`Couldn't change start with Windows: ${e}`, { kind: 'error', ms: 6000 });
      }
      i.checked = autostart;
      i.disabled = false;
    });
    return i;
  }

  function versionRow() {
    const u = store.update;
    const status = h('span', { id: 'checknow-d', role: 'status', 'aria-live': 'polite', text: checking ? 'Checking…' : checked.text });
    status.classList.toggle('bad', !checking && checked.error);
    const btn = h('button', { class: 'btn', type: 'button', id: 'checknow', disabled: checking, 'aria-describedby': 'checknow-d', onclick: checkNow }, checking ? 'Checking…' : 'Check now');
    return h('div', { class: 'row' },
      h('div', { class: 'row-text' },
        h('span', { class: 'row-label', text: `Clipper ${u?.current ?? ''}` }),
        h('div', { class: 'row-desc' }, status)),
      h('div', { class: 'row-ctl' }, btn));
  }

  async function checkNow() {
    if (checking) return;
    checking = true;
    render();
    try {
      store.update = await api.checkUpdate();
      checked = store.update.latest
        ? { text: `Clipper ${store.update.latest} is out.`, error: false }
        : { text: "You're up to date.", error: false };
      updater.show();
    } catch (e) {
      checked = { text: `Couldn't check: ${e}`, error: true };
    }
    checking = false;
    render();
    document.getElementById('checknow')?.focus();
  }

  function numberInput(id, key, { min, max, step, unit }) {
    const i = h('input', { type: 'number', id, class: 'num', min, max, step, value: cfg()[key], 'aria-describedby': `${id}-d` });
    i.addEventListener('input', () => {
      const v = Number(i.value);
      if (i.value !== '' && Number.isFinite(v)) { cfg()[key] = Math.min(max, Math.max(min, v)); save(); }
    });
    return h('div', { class: 'num-wrap' }, i, h('span', { class: 'unit', text: unit }));
  }

  // Saved at once rather than through the debounce, so a folder that can't be used is refused
  // while the person is still looking at it.
  async function setClipsDir(dir) {
    try {
      const clean = await api.setConfig({ ...cfg(), clips_dir: dir });
      Object.assign(store.config, clean);
    } catch (e) {
      toast(String(e), { kind: 'error', ms: 6000 });
    }
    render();
  }

  function folderPicker(id) {
    const shown = cfg().clips_dir || 'Videos\\Clipper (default)';
    const path = h('code', { class: 'folder-path', id, text: shown, title: shown });
    const choose = h('button', { class: 'btn', type: 'button', id: `${id}-choose`, onclick: async () => {
      try {
        const dir = await api.browseFolder();
        if (dir) await setClipsDir(dir);
      } catch (e) {
        toast(`Couldn't open the folder picker: ${e}`, { kind: 'error', ms: 6000 });
      }
    } }, 'Choose…');
    const reset = cfg().clips_dir
      ? h('button', { class: 'btn', type: 'button', id: `${id}-reset`, onclick: () => setClipsDir('') }, 'Use default')
      : null;
    return h('div', { class: 'folder-wrap' }, path, choose, reset);
  }

  function hotkeyButton(id, which) {
    const b = h('button', { class: 'btn hotkey', type: 'button', id, 'aria-describedby': `${id}-d` }, hotkeyLabel(cfg()[which]));
    b.addEventListener('click', () => {
      if (capture) endCapture(false);
      capture = { which, button: b };
      b.classList.add('capturing');
      b.textContent = 'Press the new keys, or Esc to cancel';
    });
    return b;
  }

  function endCapture(applied) {
    if (!capture) return;
    const { which, button } = capture;
    capture = null;
    button.classList.remove('capturing');
    button.textContent = hotkeyLabel(cfg()[which]);
    if (applied) save();
  }

  function onKeyCapture(e) {
    if (!capture) return false;
    e.preventDefault();
    e.stopPropagation();
    if (e.key === 'Escape') { endCapture(false); return true; }
    if (['Control', 'Shift', 'Alt', 'Meta'].includes(e.key)) return true;
    const vk = vkFromCode(e.code);
    const isF = vk >= 0x70 && vk <= 0x87;
    if (!vk) return true;
    if (!isF && !e.ctrlKey && !e.altKey) {
      toast('Add Ctrl or Alt so the hotkey does not fire while you type in a game.');
      return true;
    }
    cfg()[capture.which] = { ctrl: e.ctrlKey, alt: e.altKey, shift: e.shiftKey, vk };
    endCapture(true);
    return true;
  }

  function tagList(key, placeholder, id) {
    const wrap = h('div', { class: 'taglist' });
    const input = h('input', { type: 'text', id, class: 'tag-input', placeholder, maxlength: '80', 'aria-describedby': `${id}-d` });
    const add = () => {
      const v = input.value.trim().toLowerCase();
      if (!v || cfg()[key].includes(v)) { input.value = ''; return; }
      cfg()[key].push(v);
      input.value = '';
      save();
      draw();
      document.getElementById(id)?.focus();
    };
    input.addEventListener('keydown', (e) => { if (e.key === 'Enter') { e.preventDefault(); add(); } });
    const draw = () => {
      clear(wrap).append(
        h('ul', { class: 'tags' }, cfg()[key].map((v) => h('li', { class: 'tag' },
          appIcon(v, 16),
          h('span', { text: v }),
          h('button', {
            class: 'tag-x', type: 'button', 'aria-label': `Remove ${v}`,
            onclick: () => { cfg()[key] = cfg()[key].filter((x) => x !== v); save(); draw(); },
          }, icon('x', 12))))),
        h('div', { class: 'add-row' }, input, h('button', { class: 'btn small', type: 'button', onclick: add }, icon('plus', 14), 'Add')));
    };
    draw();
    return wrap;
  }

  function phrases() {
    const list = h('div', { class: 'phrases' });
    const text = h('input', { type: 'text', class: 'tag-input', id: 'new-phrase', maxlength: '80', placeholder: 'A short phrase, like "that was insane"', 'aria-label': 'New phrase' });
    const roles = Object.entries(ROLES);
    const role = createSelect({ label: 'Role for the new phrase', options: roles, value: roles[0][0] });
    const draw = () => {
      clear(list).append(...cfg().phrases.map((p, i) => {
        const sel = createSelect({
          label: `Role for "${p.text}"`, options: roles, value: p.role,
          onChange: (v) => { p.role = v; save(); },
        });
        return h('div', { class: 'phrase' },
          h('span', { class: 'phrase-text', text: `“${p.text}”` }), sel.button,
          h('button', {
            class: 'icon-btn', type: 'button', 'aria-label': `Remove "${p.text}"`,
            onclick: () => { cfg().phrases.splice(i, 1); save(); draw(); },
          }, icon('x', 14)));
      }));
      if (!cfg().phrases.length) list.append(h('p', { class: 'muted', text: 'No phrases yet.' }));
    };
    const add = () => {
      const v = text.value.trim().toLowerCase();
      if (!v || cfg().phrases.some((p) => p.text === v)) { text.value = ''; return; }
      cfg().phrases.push({ text: v, role: role.value });
      text.value = '';
      save();
      draw();
      text.focus();
    };
    text.addEventListener('keydown', (e) => { if (e.key === 'Enter') { e.preventDefault(); add(); } });
    draw();
    return h('div', {},
      list,
      h('div', { class: 'add-row phrase-add' }, text, role.button, h('button', { class: 'btn small', type: 'button', onclick: add }, icon('plus', 14), 'Add')));
  }

  function slider() {
    const id = 'sens';
    const i = h('input', { type: 'range', id, class: 'range', min: 0, max: 100, step: 1, value: Math.round(cfg().sensitivity * 100), 'aria-describedby': 'sens-d' });
    const out = h('output', { for: id, class: 'range-out' });
    const text = () => {
      const v = Number(i.value);
      out.textContent = v < 20 ? 'Only the very best' : v < 45 ? 'Picky' : v < 65 ? 'Balanced' : v < 85 ? 'Generous' : 'Everything';
      i.style.setProperty('--fill', `${v}%`);
      i.setAttribute('aria-valuetext', out.textContent);
    };
    i.addEventListener('input', () => { cfg().sensitivity = Number(i.value) / 100; text(); save(); });
    text();
    return h('div', { class: 'sens' },
      h('div', { class: 'sens-top' }, h('span', { class: 'row-label', text: 'How many moments to save' }), out),
      i,
      h('div', { class: 'sens-ends' }, h('span', { text: 'Only the best' }), h('span', { text: 'Catch everything' })),
      h('p', { class: 'row-desc', id: 'sens-d', text: 'Clipper learns from what you watch and delete.' }));
  }

  function learning() {
    const box = h('div', { class: 'confirm-row' });
    const idle = () => clear(box).append(h('button', { class: 'btn', type: 'button', onclick: ask, id: 'reset-learning' }, 'Reset learning'));
    const ask = () => {
      clear(box).append(
        h('span', { class: 'muted', text: 'Forget everything learned from what you watch and delete?' }),
        h('button', {
          class: 'btn danger', type: 'button', onclick: async () => {
            try { await api.resetLearning(); toast('Learning reset'); } catch (e) { toast(String(e), { kind: 'error' }); }
            idle();
          },
        }, 'Reset'),
        h('button', { class: 'btn ghost', type: 'button', onclick: idle }, 'Cancel'));
      box.querySelector('.btn.danger').focus();
    };
    idle();
    return box;
  }

  function whenSelect() {
    const sel = createSelect({
      label: 'When to record', options: WHEN, value: cfg().record_when,
      onChange: (v) => { cfg().record_when = v; save(); render(); },
    });
    sel.button.id = 'when';
    sel.button.setAttribute('aria-describedby', 'when-d');
    return sel.button;
  }

  async function loadMics() {
    try {
      mics = await api.listMics();
    } catch (e) {
      mics = [];
      toast(`Couldn't list your microphones: ${e}`, { kind: 'error' });
    }
    if (page === 'recording' && el.isConnected) render();
  }

  function micSelect() {
    if (!mics) loadMics();
    const list = mics || [];
    const chosen = cfg().mic_device;
    const options = [['', 'Default microphone']];
    for (const m of list) options.push([m.id, m.default ? `${m.name} (default)` : m.name]);
    // A chosen microphone that is unplugged stays visible, so it is clear what is being waited for.
    if (chosen && mics && !list.some((m) => m.id === chosen)) options.push([chosen, 'Chosen microphone (not connected)']);
    const sel = createSelect({
      label: 'Microphone', options, value: chosen,
      onChange: (v) => { cfg().mic_device = v; save(); render(); },
    });
    sel.button.id = 'mic-device';
    sel.button.setAttribute('aria-describedby', 'mic-device-d');
    return sel.button;
  }

  async function loadScreens() {
    if (picturing) return;
    picturing = true;
    try {
      screens = await api.listScreens();
    } catch (e) {
      screens = [];
      toast(`Couldn't list your screens: ${e}`, { kind: 'error' });
    }
    picturing = false;
    if (page === 'recording' && el.isConnected) render();
  }

  function pickScreen(id) {
    cfg().capture_screen = id;
    save();
    render();
  }

  /** One button per screen, each with a picture of what it shows. */
  function screenPicker() {
    if (!screens) loadScreens();
    const chosen = cfg().capture_screen;
    const tile = (id, key, label, detail, preview) => h('button', {
      class: 'screen-tile', type: 'button', id: `screen-${key}`, 'data-screen': id,
      'aria-pressed': String(chosen === id), onclick: () => pickScreen(id),
    },
    h('span', { class: 'screen-shot' }, preview ? h('img', { src: preview, alt: '' }) : icon('film', 22)),
    h('span', { class: 'screen-name', text: label }),
    h('span', { class: 'screen-size', text: detail }));
    const list = screens || [];
    const gone = screens && chosen && !list.some((s) => s.id === chosen);
    return h('div', { class: 'row wide' },
      h('div', { class: 'screen-head' },
        h('div', { class: 'row-text' },
          h('span', { class: 'row-label', id: 'screen-label', text: 'Screen to record' }),
          h('div', { class: 'row-desc', text: 'Automatic records the screen the game is on, or your main screen without a game.' })),
        h('button', { class: 'btn small ghost', type: 'button', id: 'screen-refresh', onclick: loadScreens }, 'Refresh pictures')),
      gone ? h('p', { class: 'callout warn' }, icon('alert', 16), 'The screen you chose is not connected, so the picture stays black until it is, or until you choose another.') : null,
      h('div', { class: 'screen-pick', role: 'group', 'aria-labelledby': 'screen-label' },
        tile('', 'auto', 'Automatic', 'Follows the game', null),
        list.map((s) => tile(s.id, s.number, `Screen ${s.number}${s.primary ? ' (main)' : ''}`, `${s.width} × ${s.height}`, s.preview))));
  }

  /** The capture choice for the selected "when", boxed under that name. */
  function captureBox() {
    const when = cfg().record_when;
    const key = CAPTURE_KEY[when];
    const title = WHEN.find(([v]) => v === when)[1];
    const sel = createSelect({
      label: `What to capture ${title.toLowerCase()}`, options: CAPTURE, value: cfg()[key],
      onChange: (v) => { cfg()[key] = v; save(); render(); },
    });
    sel.button.id = 'capture';
    sel.button.setAttribute('aria-describedby', 'capture-d');
    const desc = cfg()[key] === 'desktop'
      ? 'The whole screen, including everything on it. Audio is everything your PC plays.'
      : 'Only the game, so nothing else on your screen is recorded.';
    return h('div', { class: 'mode-box', role: 'group', 'aria-labelledby': 'mode-box-title' },
      h('h3', { class: 'mode-box-title', id: 'mode-box-title', text: title }),
      row('What to capture', desc, sel.button, 'capture'),
      cfg()[key] === 'desktop' ? screenPicker() : null);
  }

  /** Greys a row out and makes it unusable while another setting makes it irrelevant. */
  function off(r, when, why) {
    if (when) {
      r.classList.add('off');
      r.inert = true;
      r.title = why;
    }
    return r;
  }

  const alwaysWhy = 'Not used while recording is set to Always.';

  function recordingPage() {
    return [
      section('When to record', null,
        row('When to record', WHEN_NOTE[cfg().record_when], whenSelect(), 'when'),
        captureBox()),
      section('Sound', null,
        row('Listen to my microphone', 'Your reactions are the strongest sign of a good moment.', sw('mic', 'record_mic', () => { announce('config'); render(); }), 'mic'),
        cfg().record_mic ? row('Microphone', 'Which one to use. With none connected, Clipper records without a microphone and shows a crossed-out microphone at the top.', micSelect(), 'mic-device') : null,
        row("Listen to friends' voices", 'Voice chat apps are recorded as their own track.', sw('chat', 'record_chat', render), 'chat')),
    ];
  }

  function clippingPage() {
    const c = cfg();
    const manual = !c.auto_clip;
    const manualWhy = 'Not used while automatic clips are off.';
    const trigger = (id, key, label, desc) => row(label, desc, sw(id, key), id);
    const sens = h('div', { class: 'row wide' }, slider());
    return [
      section('Automatic clips', null,
        row('Save clips automatically', 'Turn off to clip only with the hotkey.', sw('auto', 'auto_clip', render), 'auto'),
        off(h('div', { class: 'sub-rows', role: 'group', 'aria-label': 'What can start a clip' },
          off(trigger('clip-mic', 'clip_mic', 'My reactions', c.record_mic ? 'You shouting or laughing.' : 'The microphone is switched off under Recording.'),
            !c.record_mic, 'The microphone is switched off under Recording.'),
          off(trigger('clip-chat', 'clip_chat', "Friends' reactions", c.record_chat ? 'Excitement in voice chat.' : "Friends' voices are switched off under Recording."),
            !c.record_chat, "Friends' voices are switched off under Recording."),
          trigger('clip-game', 'clip_game', 'Game sound', 'A sudden loud or busy moment in the game.'),
          trigger('clip-phrases', 'clip_phrases', 'Phrases', 'Things you say, like “clip that”.')),
        manual, manualWhy),
        off(sens, manual, manualWhy)),
      section('Hotkey', null,
        row('Save the last 30 seconds', 'Works while a game is being recorded.', hotkeyButton('hk-save', 'save_hotkey'), 'hk-save')),
      section('Learning', null,
        row('What Clipper learned', 'Watching a clip makes similar moments more likely, deleting makes them less likely, per game. Nothing leaves your PC.', learning(), 'reset-learning')),
    ];
  }

  function phrasesPage() {
    const c = cfg();
    const unused = !c.auto_clip || !c.clip_phrases;
    const modelNote = store.kws.installed
      ? h('p', { class: 'callout ok' }, icon('check', 16), 'Voice model installed. Phrases are active when the recorder runs.')
      : h('p', { class: 'callout warn' }, icon('alert', 16),
        h('span', {}, "The voice model isn't installed, so phrases won't do anything yet. Everything else works. Put the model in ",
          h('code', { text: store.kws.dir }), '.'));
    return [
      section('Phrases', null,
        unused ? h('p', { class: 'callout warn', id: 'phrases-off' }, icon('alert', 16), 'Phrases are switched off under Clipping, so none of these do anything right now.') : null,
        h('div', { class: 'explain' },
          h('div', {}, h('strong', { text: 'Heads-up' }), ' never clips on its own. After you say one, a single moderate moment in the next 90 seconds is enough, and the clip starts at the phrase.'),
          h('div', {}, h('strong', { text: 'Clip it' }), ' saves a clip right away when you say it. From a friend in voice chat, it needs one moderate sound as well.')),
        modelNote,
        h('div', { class: 'row wide' }, phrases())),
    ];
  }

  function appsPage() {
    const always = cfg().record_when === 'always';
    return [
      section('Apps', always ? 'Only voice chat apps matter while recording is set to Always.' : null,
        row('Voice chat apps', 'Always recorded as Chat. Use the program name, like discord.exe.', tagList('chat_apps', 'name.exe', 'chatapps'), 'chatapps'),
        off(row('Treat as games', 'Programs Clipper should always treat as games, even if they are not in your library yet. Use the program name.', tagList('games', 'name.exe', 'gameapps'), 'gameapps'), always, alwaysWhy),
        off(row('Never record', 'Clipper will ignore these programs.', tagList('ignored', 'name.exe', 'ignoreapps'), 'ignoreapps'), always, alwaysWhy)),
    ];
  }

  function storagePage() {
    return [
      section('Storage', null,
        row('Library size limit', '0 means no limit. Past it, the oldest clips you have not watched go to the Recycle Bin first.',
          numberInput('cap', 'library_cap_gb', { min: 0, max: 10000, step: 1, unit: 'GB' }), 'cap'),
        row('Clip folder', 'Where new clips are saved. Clips already saved stay where they are and no longer show in the library.', folderPicker('clips-dir'), 'clips-dir')),
    ];
  }

  function generalPage() {
    return [
      section('General', null,
        row('Start with Windows', 'Clipper starts quietly in the tray when you sign in.', autostartSwitch('autostart'), 'autostart'),
        row('Check for updates', 'Asks GitHub about once a day whether there is a new version.', sw('updates', 'check_updates', () => setTimeout(async () => { await refreshUpdate(); updater.draw(); }, 450)), 'updates'),
        versionRow()),
      section('Alerts', null,
        row('Show a pop-up when a clip is saved', 'A warning that the disk is too full to clip shows either way.', sw('toast', 'toast'), 'toast'),
        row('Play a sound when a clip is saved', null, sw('sound', 'sound'), 'sound')),
      section('Advanced', null,
        row('Developer mode', 'Logs what the detector sees (numbers only, no audio or video) so sensitivity can be tuned. Adds a hotkey to mark good moments.',
          sw('dev', 'developer_mode', render), 'dev'),
        cfg().developer_mode ? row('Mark a good moment', 'Press it right after something worth clipping, even if a clip was saved.', hotkeyButton('hk-mark', 'mark_hotkey'), 'hk-mark') : null),
    ];
  }

  const BUILD = { recording: recordingPage, clipping: clippingPage, phrases: phrasesPage, apps: appsPage, storage: storagePage, general: generalPage };

  function open(next) {
    endCapture(false);
    page = next;
    render();
    el.querySelector('.settings-pane').scrollTop = 0;
    el.querySelector('.settings-tab.on').focus();
  }

  function render() {
    if (!cfg()) return;
    // Rebuilding must not lose the place or the focus of someone flipping switches.
    const scroll = el.querySelector('.settings-pane')?.scrollTop ?? 0;
    const focused = el.contains(document.activeElement) ? document.activeElement.id : '';
    const title = PAGES.find(([id]) => id === page)[1];
    clear(el).append(
      h('nav', { class: 'settings-nav', 'aria-label': 'Settings sections' },
        h('h1', { text: 'Settings' }),
        PAGES.map(([id, name]) => h('button', {
          class: `settings-tab${id === page ? ' on' : ''}`, type: 'button', 'data-page': id,
          'aria-current': id === page ? 'page' : 'false', onclick: () => open(id),
        }, name)),
        h('p', { class: 'saved-note', text: 'Changes save as you make them.' })),
      h('div', { class: 'settings-pane' },
        h('div', { class: 'settings-inner', 'aria-label': title }, BUILD[page]())));
    el.querySelector('.settings-pane').scrollTop = scroll;
    if (focused) document.getElementById(focused)?.focus();
  }

  return {
    el,
    async show() {
      try { await refreshConfig(); } catch (e) { toast(`Couldn't load settings: ${e}`, { kind: 'error' }); }
      autostart = await api.getAutostart().catch(() => false);
      screens = null; // picture them afresh on each visit
      await refreshUpdate();
      render();
    },
    onKey: onKeyCapture,
    capturing: () => capture != null,
  };
}
