// Desktop page: what each monitor shows. Plain functions; shared helpers live in app.js.
'use strict';

const FITS = [['cover', 'Fill'], ['contain', 'Fit'], ['stretch', 'Stretch'], ['center', 'Centre']];
const LAYOUTS = [['permonitor', 'Separate'], ['clone', 'Same'], ['span', 'Span']];

/** Title of whatever is on monitor `m`; null when nothing is. */
function shownTitle(m) {
  const id = ui.state.shown[m.id];
  const item = byId(id);
  return item ? item.title : id ? id.split(/[\\/]/).pop() : null;
}
async function changeWallpaper(m) {
  const [id] = await pickWallpapers('Choose a wallpaper', false);
  if (id) setWallpaper(id, m);
}
function pageDesktop() {
  const m = currentMonitor();
  if (!m) return [wrap(empty('No monitors found', 'Connect a monitor to choose its wallpaper.'))];
  const pickers = ui.state.monitors.map((x) => h('button', { type: 'button', class: 'monb', 'aria-pressed': String(x.id === m.id), onClick: () => { ui.monitor = x.id; ui.widget = null; render(); } },
    art(byId(ui.state.shown[x.id]), ' '), h('span', {}, x.name, h('small', {}, `${x.primary ? 'Main, ' : ''}${x.width} × ${x.height}`))));
  return [h('div', { class: 'desk' },
    h('div', { class: 'well' },
      h('div', { class: 'mons', role: 'group', 'aria-label': 'Monitors' }, pickers,
        btn([icon('full'), 'Arrange on real desktop'], () => request({ op: 'arrange_widgets', monitor: m.id }), 'arr', { 'data-key': 'arrange' })),
      h('div', { class: 'hold' }, screenPreview(m)),
      widgetTray(m)),
    h('aside', { class: 'insp', 'aria-label': 'Details', 'data-scroll': 'insp' }, inspector(m)))];
}
function screenPreview(m) {
  const item = byId(ui.state.shown[m.id]);
  const fit = (ui.state.settings.screens[m.id] || {}).fit || ui.state.settings.fit;
  // A preview.jpg has its own shape, so only pictures of the media itself can show the fit.
  const shape = item && !item.preview ? { contain: 'contain', stretch: 'fill' }[fit] : null;
  const pic = art(item, item ? null : shownTitle(m) || 'No wallpaper yet');
  const img = pic.querySelector('img');
  if (img) { img.loading = 'eager'; img.decoding = 'sync'; if (shape) img.style.objectFit = shape; }
  return h('div', { class: 'scr', role: 'group', 'aria-label': `${m.name} preview`, style: `--ar:${m.width / m.height}` }, pic,
    widgetLayer(m),
    ui.state.paused ? h('span', { class: 'badge' }, 'Wallpaper paused') : null);
}
function inspector(m) {
  const w = selectedWidget(m);
  if (w) return widgetInspector(m, w);
  const s = ui.state.settings;
  const own = (s.screens[m.id] || {}).fit;
  const title = shownTitle(m);
  const item = byId(ui.state.shown[m.id]);
  const fitName = FITS.find(([v]) => v === s.fit)[1];
  return [
    h('small', {}, shared() && ui.state.monitors.length > 1 ? 'On every monitor' : `On ${m.name}`),
    h('h2', {}, title || 'No wallpaper yet'),
    h('p', { class: 'm' }, item ? about(item) : title ? 'Not in your library' : 'Choose one to put it behind your desktop icons.'),
    h('div', { class: 'acts' }, btn(title ? 'Change wallpaper' : 'Choose a wallpaper', () => changeWallpaper(m), 'p', { 'data-key': 'change-wallpaper' }),
      ui.state.items.length || playlistOf(m) ? btn([icon('next'), 'Next'], () => request({ op: 'next_wallpaper', monitor: shared() ? null : m.id })) : null),
    row('Fit', own ? 'Only this monitor' : null, seg(FITS, own || s.fit, (v) => edit((st) => { screenOf(st, m.id).fit = v; }), 'Fit'),
      own ? btn(`Use the default (${fitName})`, () => edit((st) => { delete st.screens[m.id].fit; }), 'g') : null),
    row('Playlist', 'Changes the wallpaper on a timer', select([['', 'None'], ...s.playlists.map((p) => [p.name, p.name])], playlistOf(m) || '', (v) => edit((st) => setPlaylist(st, m, v)), 'Playlist')),
    widgetList(m),
    h('section', {}, h('h3', {}, 'All monitors'),
      row('Wallpapers', { permonitor: 'Each monitor has its own', clone: 'The same one on every monitor', span: 'One stretched across all monitors' }[s.layout], seg(LAYOUTS, s.layout, (v) => edit((st) => setLayout(st, v)), 'Monitor layout')),
      row('Default fit', 'For monitors without their own', select(FITS, s.fit, (v) => edit((st) => { st.fit = v; }), 'Default fit'))),
  ];
}
/** Switches the layout, taking the selected monitor's wallpaper (or the shared playlist) along. */
function setLayout(st, layout) {
  const was = shared(), m = currentMonitor();
  const list = playlistOf(m);
  if (!was && layout !== 'permonitor') {
    st.screens['*'] = { wallpaper: ui.state.shown[m.id], ...(list ? { playlist: list } : {}) };
  } else if (was && layout === 'permonitor' && st.screens['*'] && st.screens['*'].playlist) {
    delete st.screens['*'].playlist;
    ui.state.monitors.forEach((x) => { const sc = screenOf(st, x.id); if (!sc.playlist) sc.playlist = list; });
  }
  st.layout = layout;
}
