// Stands in for the Tauri side so the real UI can boot in a plain browser. Served in front of
// the app's own scripts, under the app's own Content-Security-Policy.
(() => {
  const report = { csp: [], warnings: [], errors: [], saved: [] };
  window.__report = report;
  // The first thing a blocked fetch or script leaves behind, before anything else can hide it.
  document.addEventListener('securitypolicyviolation', (e) => {
    report.csp.push(`${e.violatedDirective} blocked ${e.blockedURI}`);
  });
  window.addEventListener('error', (e) => report.errors.push(String(e.message)));
  window.addEventListener('unhandledrejection', (e) => report.errors.push(String(e.reason)));
  const warn = console.warn.bind(console);
  console.warn = (...a) => { report.warnings.push(a.map(String).join(' ')); warn(...a); };

  const config = JSON.parse(JSON.stringify(window.__DEFAULT_CONFIG));
  const clip = {
    id: '20260101-000000-000', game_id: 'testgame', game_name: 'Test Game', created_unix: 1767225600,
    duration_s: 1, score: 0.9, reasons: ['hotkey'], viewed: false, title: null, bytes: 1234,
  };
  const commands = {
    list_clips: () => ({ clips: [clip], pending: [], games: [{ id: clip.game_id, name: clip.game_name }], used_bytes: 1234, cap_bytes: 0 }),
    app_status: () => ({ running: true, recording: null, recording_id: null, paused: false, problem: null, phrases_active: false, mic_missing: false, background: null, background_id: null }),
    get_config: () => ({ config: JSON.parse(JSON.stringify(config)), kws_installed: true, kws_dir: 'models' }),
    set_config: ({ config: c }) => { Object.assign(config, c); report.saved.push(JSON.parse(JSON.stringify(c))); return c; },
    list_screens: () => [
      { id: 'screen-a', number: 1, width: 3840, height: 2160, primary: true, preview: null },
      { id: 'screen-b', number: 2, width: 1920, height: 1080, primary: false, preview: null },
    ],
    list_mics: () => [
      { id: 'mic-a', name: 'Desk microphone', default: true },
      { id: 'mic-b', name: 'Headset (USB)', default: false },
    ],
    view_clip: () => { report.viewed = (report.viewed || 0) + 1; return null; },
    browse_folder: () => 'C:\\ClipsElsewhere',
    get_autostart: () => false,
    update_info: () => ({ current: 'test', latest: null, checked_unix: 0, enabled: false }),
  };
  // Windows, events and anything not listed above answer with nothing, like an idle backend.
  const quiet = () => new Proxy(function () {}, {
    get: (_, k) => (k === 'then' ? undefined : quiet()),
    apply: () => Promise.resolve(quiet()),
  });
  window.__TAURI__ = {
    core: { invoke: async (cmd, args) => (commands[cmd] ? commands[cmd](args) : null) },
    window: { getCurrentWindow: () => quiet() },
    event: { listen: async () => () => {} },
  };
})();
