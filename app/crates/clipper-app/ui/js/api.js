// The only file that touches window.__TAURI__. Commands take clip identity as (game_id, id) only.

const T = () => window.__TAURI__;
const call = (cmd, args) => T().core.invoke(cmd, args);

export const api = {
  listClips: () => call('list_clips'),
  status: () => call('app_status'),
  getConfig: () => call('get_config'),
  setConfig: (config) => call('set_config', { config }),
  listScreens: () => call('list_screens'),
  listMics: () => call('list_mics'),
  view: (c) => call('view_clip', { gameId: c.game_id, id: c.id }),
  remove: (c) => call('delete_clip', { gameId: c.game_id, id: c.id }),
  undoRemove: (c) => call('undo_delete', { gameId: c.game_id, id: c.id }),
  trim: (c, start, end) => call('trim_clip', { gameId: c.game_id, id: c.id, start, end }),
  undoTrim: (c) => call('undo_trim', { gameId: c.game_id, id: c.id }),
  rename: (c, title) => call('rename_clip', { gameId: c.game_id, id: c.id, title }),
  openFolder: (c) => call('open_folder', { gameId: c.game_id, id: c.id }),
  resetLearning: () => call('reset_learning'),
  openApps: () => call('open_apps'),
  setGame: (exe, on) => call('set_game', { exe, on }),
  browseGame: () => call('browse_game'),
  browseFolder: () => call('browse_folder'),
  exportClip: (c, o) => call('export_clip', {
    args: { game_id: c.game_id, id: c.id, start: o.start, end: o.end, muted: o.muted, mode: o.mode },
  }),
  cancelExport: (job) => call('cancel_export', { job }),
  getAutostart: () => call('get_autostart'),
  setAutostart: (on) => call('set_autostart', { on }),
  updateInfo: () => call('update_info'),
  checkUpdate: () => call('check_update'),
  openRelease: (version) => call('open_release', { version }),
  installUpdate: (version) => call('install_update', { version }),
  window: () => T().window.getCurrentWindow(),
  on: (event, fn) => T().event.listen(event, (e) => fn(e.payload)),
};
