// Settings page: pausing, app rules, sound, quality, general, the wallpaper folder, about.
'use strict';

const set = (title, ...kids) => h('section', { class: 'set' }, h('h2', {}, title), kids);

function pageSettings() {
  const { state } = ui;
  const s = state.settings;
  /** A switch for one of the settings; `at` finds the object it lives in. */
  const flag = (at, key, label) => toggle(at(s)[key], (v) => edit((st) => { at(st)[key] = v; }), label);
  const pause = (st) => st.pause, all = (st) => st, sound = (st) => st.sound;
  return [wrap(head('Settings'), h('div', { class: 'sets' },
    set('Pause automatically',
      row('When an app is fullscreen', 'Games and films get the whole graphics card', flag(pause, 'fullscreen', 'Pause when an app is fullscreen')),
      s.pause.fullscreen ? row('Which screens', null, seg([['samemonitor', 'That screen'], ['allmonitors', 'All screens']], s.pause.fullscreen_scope, (v) => edit((st) => { st.pause.fullscreen_scope = v; }), 'Which screens pause')) : null,
      row('When a window is maximised', null, toggle(state.pause_maximized, (v) => request({ op: 'set_pause_maximized', on: v }), 'Pause when a window is maximised')),
      row('On battery power', null, flag(pause, 'on_battery', 'Pause on battery power')),
      row('When battery saver is on', null, flag(pause, 'battery_saver', 'Pause when battery saver is on'))),
    set('App rules',
      h('p', { class: 'm' }, 'What wallpapers do while one of these apps is running. The first match wins.'),
      s.app_rules.map((r, i) => row(r.exe, null, select([['pause', 'Pause'], ['mute', 'Mute'], ['keeprunning', 'Keep running']], r.action, (v) => edit((st) => { st.app_rules[i].action = v; }), `Rule for ${r.exe}`),
        iconBtn('x', `Remove rule for ${r.exe}`, () => removed(`Removed the rule for ${r.exe}`, (st) => { st.app_rules.splice(i, 1); }, (st) => { if (!st.app_rules.some((x) => x.exe === r.exe)) st.app_rules.splice(i, 0, r); })))),
      h('div', { class: 'row' }, btn('Add an app…', addRule))),
    set('Sound and speed',
      row('Mute wallpapers', null, flag(sound, 'muted', 'Mute wallpapers')),
      row('Volume', null, slider('Volume', { min: 0, max: 100, value: s.sound.volume, disabled: s.sound.muted }, (v) => `${v}%`, (v) => edit((st) => { st.sound.volume = v; }))),
      row('Speed', 'For wallpapers without their own speed', slider('Speed', { min: 0.1, max: 2, step: 0.05, value: s.speed }, speedText, (v) => edit((st) => { st.speed = v; })))),
    set('Quality',
      row('Quality', state.quality_now ? `In use: ${state.quality_now}` : null,
        seg([['auto', 'Auto'], ['low', 'Low'], ['medium', 'Medium'], ['high', 'High'], ['ultra', 'Ultra']], s.quality_mode === 'fixed' ? s.quality : 'auto',
          (v) => edit((st) => { if (v === 'auto') { st.quality_mode = 'auto'; } else { st.quality_mode = 'fixed'; st.quality = v; } }), 'Quality')),
      row('Frame limit', 'Lower uses less power', slider('Frame limit', { min: 0, max: 240, step: 1, value: s.fps_cap }, (v) => (v < 10 ? 'No limit' : `${v} fps`), (v) => edit((st) => { st.fps_cap = v < 10 ? 0 : v; }))),
      row('Graphics card', state.gpu_in_use ? `In use: ${state.gpu_in_use}` : null, select(gpuChoices(), gpuValue(s.gpu_policy), (v) => edit((st) => { st.gpu_policy = gpuPolicy(v); }), 'Graphics card'))),
    set('General',
      row('Start with Windows', null, flag(all, 'start_with_windows', 'Start with Windows')),
      row('Keyboard shortcuts', s.hotkeys ? state.hotkeys.map((k) => h('span', { class: 'key' }, k.action, h('kbd', {}, k.keys))) : null, flag(all, 'hotkeys', 'Keyboard shortcuts')),
      row('Check for updates', 'Looks for a new version once a day', btn('Check now', async () => { const r = await request({ op: 'check_updates' }); if (r.kind === 'ok') toast('Checking for updates…'); }), flag(all, 'check_updates', 'Check for updates')),
      state.update ? row(`Version ${state.update} is available`, 'wallpaper frame restarts to finish', ui.downloads.update ? progress(ui.downloads.update, 'Downloading the update') : btn('Install', installUpdate, 'p')) : null),
    set('Wallpaper folder',
      h('p', { class: 'm' }, 'The library shows only what is in this folder and its subfolders. Nothing else on your PC is scanned.'),
      row(h('span', { class: 'folder' }, state.library_folder), null, btn('Open', () => request({ op: 'open_library_folder' }), '', { 'aria-label': 'Open the wallpaper folder' }),
        btn('Change…', async () => {
          const r = await bridge.call({ op: 'pick_path', pick: 'folder' });
          if (r.kind === 'path' && r.path) request({ op: 'set_library_folder', path: r.path });
        }, '', { 'aria-label': 'Change the wallpaper folder' }))),
    set('About', row('wallpaper frame', 'Animated wallpapers for Windows', h('span', { class: 'm' }, `Version ${ui.version}`)))))];
}
async function addRule() {
  const r = await bridge.call({ op: 'pick_path', pick: 'exe' });
  if (r.kind !== 'path' || !r.path) return;
  const exe = r.path.split(/[\\/]/).pop().toLowerCase();
  edit((st) => { if (!st.app_rules.some((x) => x.exe === exe)) st.app_rules.push({ exe, action: 'pause' }); });
}
function installUpdate() {
  ui.downloads.update = { done: 0, total: 0 }; render();
  request({ op: 'install_update' }).then((r) => { if (r.kind === 'error') { delete ui.downloads.update; render(); } });
}
function gpuChoices() {
  return [['auto', 'Automatic'], ['power_saving', 'Power saving'], ['high_performance', 'High performance'],
    ...ui.state.adapters.map((a) => [`luid:${a.luid}`, a.name])];
}
function gpuValue(p) { return typeof p === 'object' && p ? `luid:${p.adapter}` : p; }
function gpuPolicy(v) { return v.startsWith('luid:') ? { adapter: Number(v.slice(5)) } : v; }
