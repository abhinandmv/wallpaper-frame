// wallpaper frame — manager page. Plain JS; all data goes into the DOM as text, never markup.
'use strict';

/* ---------------- bridge to the app ---------------- */
const bridge = (() => {
  const host = window.chrome && window.chrome.webview;
  const waiting = new Map();
  const listeners = new Map();
  let seq = 0;
  if (host) {
    host.addEventListener('message', (e) => {
      const m = e.data;
      if (m && typeof m.seq === 'number') {
        const p = waiting.get(m.seq);
        if (p) { waiting.delete(m.seq); p(m.res); }
      } else if (m && m.event) {
        (listeners.get(m.event.event) || []).forEach((fn) => fn(m.event));
      }
    });
  }
  return {
    /** Sends a request; resolves with the response object ({kind: ...}). */
    call(req) {
      if (!host) return Promise.resolve({ kind: 'error', message: 'Not running inside wallpaper frame.' });
      seq += 1;
      const id = seq;
      return new Promise((resolve) => { waiting.set(id, resolve); host.postMessage({ seq: id, req }); });
    },
    /** Like call, with dropped File objects attached (the app reads their real paths). */
    callWithFiles(req, files) {
      if (!host || !host.postMessageWithAdditionalObjects) return Promise.resolve({ kind: 'error', message: 'Dropping files needs a newer WebView2 runtime. Use Add wallpapers… instead.' });
      seq += 1;
      const id = seq;
      return new Promise((resolve) => { waiting.set(id, resolve); host.postMessageWithAdditionalObjects({ seq: id, req }, files); });
    },
    on(name, fn) { if (!listeners.has(name)) listeners.set(name, []); listeners.get(name).push(fn); },
  };
})();
window.wf = bridge; // reachable from tests via ExecuteScript

/* ---------------- tiny DOM helpers ---------------- */
function h(tag, props, ...kids) {
  const el = document.createElement(tag);
  for (const [k, v] of Object.entries(props || {})) {
    if (v === undefined || v === null || v === false) continue;
    if (k.startsWith('on')) el.addEventListener(k.slice(2).toLowerCase(), v);
    else if (k === 'class') el.className = v;
    else if (k === 'value') el.value = v;
    else if (k === 'checked') el.checked = !!v;
    else el.setAttribute(k, v === true ? '' : String(v));
  }
  for (const kid of kids.flat(Infinity)) {
    if (kid === null || kid === undefined || kid === false) continue;
    el.append(kid instanceof Node ? kid : document.createTextNode(String(kid)));
  }
  return el;
}
const ICONS = {
  mute: 'M4 9v6h4l5 4V5L8 9zM17 9l4 6M21 9l-4 6',
  sound: 'M4 9v6h4l5 4V5L8 9zM16.5 9a4 4 0 0 1 0 6M19 6.5a8 8 0 0 1 0 11',
  pause: 'M8 5v14M16 5v14', play: 'M7 5l12 7-12 7z', next: 'M6 5l9 7-9 7zM18 5v14',
  star: 'M12 3.5l2.6 5.3 5.9.9-4.3 4.1 1 5.8-5.2-2.7-5.2 2.7 1-5.8-4.3-4.1 5.9-.9z',
  x: 'M6 6l12 12M18 6L6 18', left: 'M15 5l-7 7 7 7', right: 'M9 5l7 7-7 7', plus: 'M12 5v14M5 12h14', full: 'M9 4H4v5M15 4h5v5M4 15v5h5M20 15v5h-5', check: 'M5 12.5l4.5 4.5L19 7',
};
function icon(name) {
  const ns = 'http://www.w3.org/2000/svg';
  const svg = document.createElementNS(ns, 'svg');
  svg.setAttribute('viewBox', '0 0 24 24');
  svg.setAttribute('aria-hidden', 'true');
  svg.setAttribute('class', 'i');
  const p = document.createElementNS(ns, 'path');
  p.setAttribute('d', ICONS[name]);
  svg.append(p);
  return svg;
}
/** `cls`: p = primary, g = ghost, ic = icon only. */
const btn = (kids, onClick, cls, props) => h('button', { type: 'button', class: `b ${cls || ''}`.trim(), onClick, ...props }, kids);
const iconBtn = (name, label, onClick, props) => btn(icon(name), onClick, 'g ic', { 'aria-label': label, title: label, ...props });
function toggle(checked, onchange, label) {
  return h('label', { class: 'sw' },
    h('input', { type: 'checkbox', checked, 'aria-label': label, onChange: (e) => onchange(e.target.checked) }), h('i'));
}
function seg(options, current, onpick, label) {
  return h('div', { class: 'seg', role: 'group', 'aria-label': label },
    options.map(([v, text]) => h('button', { type: 'button', 'aria-pressed': String(v === current), onClick: () => onpick(v) }, text)));
}
function select(options, current, onpick, label) {
  return h('select', { 'aria-label': label, onChange: (e) => onpick(e.target.value) },
    options.map(([v, text]) => h('option', { value: v, selected: v === current }, text)));
}
/** A range input plus its live value; `props` are the input's, `onset` gets the final number. */
function slider(label, props, fmt, onset) {
  const out = h('span', { class: 'val' }, fmt(Number(props.value)));
  return [h('input', { type: 'range', 'aria-label': label, 'aria-valuetext': fmt(Number(props.value)), ...props,
    onInput: (e) => { out.textContent = fmt(Number(e.target.value)); e.target.setAttribute('aria-valuetext', out.textContent); },
    onChange: (e) => onset(Number(e.target.value)) }), out];
}
function row(label, hint, ...ctl) {
  return h('div', { class: 'row' }, h('div', { class: 'l' }, label, hint ? h('small', {}, hint) : null), h('div', { class: 'ctl' }, ctl));
}
/** `n` wallpapers, in words. */
const count = (n) => `${n} wallpaper${n === 1 ? '' : 's'}`;
const speedText = (v) => `${v.toFixed(2)}×`;
function progress(d, label) {
  const pct = d.total ? Math.round(100 * d.done / d.total) : 5;
  return h('div', { class: 'prog', role: 'progressbar', 'aria-label': label, 'aria-valuemin': 0, 'aria-valuemax': 100, 'aria-valuenow': d.total ? pct : null }, h('i', { style: `width:${pct}%` }));
}
function fmtBytes(n) {
  if (!n) return '';
  const u = ['B', 'KB', 'MB', 'GB']; let i = 0;
  while (n >= 1024 && i < u.length - 1) { n /= 1024; i += 1; }
  return `${n.toFixed(n < 10 && i ? 1 : 0)} ${u[i]}`;
}
const KIND_LABEL = { video: 'Video', image: 'Image', gif: 'GIF', web: 'Web', application: 'App', scene: 'Scene', live2d: 'Live2D', preset: 'Preset', unknown: 'Other' };
const kindOf = (item) => KIND_LABEL[item.kind] || item.kind;
const about = (item) => [kindOf(item), fmtBytes(item.size_bytes)].filter(Boolean).join(', ');
const thumbUrl = (id) => `/thumb/${encodeURIComponent(id)}`;
/** A picture box; shows the kind (or `text`) when there is no picture. */
function art(item, text) {
  const box = h('div', { class: 'art' });
  const glyph = () => box.replaceChildren(h('span', { class: 'glyph' }, text || (item ? kindOf(item) : 'No picture')));
  if (!item) { glyph(); return box; }
  const img = h('img', { src: thumbUrl(item.id), alt: '', loading: 'lazy', decoding: 'async' });
  img.addEventListener('error', glyph, { once: true });
  box.append(img);
  return box;
}
/** A message at the bottom of the window; `undo` adds an Undo button. */
function toast(text, level, undo) {
  const t = h('div', { class: `toast ${level || 'info'}` }, h('span', {}, text),
    undo ? h('button', { type: 'button', onClick: () => { t.remove(); undo(); } }, 'Undo') : null);
  let timer = 0;
  const stay = () => clearTimeout(timer);
  const leave = () => { stay(); timer = setTimeout(() => t.remove(), level === 'error' || undo ? 8000 : 5000); };
  t.addEventListener('mouseenter', stay);
  t.addEventListener('mouseleave', leave);
  t.addEventListener('focusin', stay);
  t.addEventListener('focusout', leave);
  document.getElementById('toasts').append(t);
  leave();
}

/* ---------------- state ---------------- */
const ui = {
  state: null, version: '', theme: null, page: 'library', selected: null, armed: null,
  filter: { text: '', kind: 'all', sort: 'title', favs: false },
  monitor: null, copy: null,
  widget: null, dragging: false, // selected widget's id; a widget is being dragged
  discover: 'online', // online | browse | installed
  workshop: { query: { text: '', sort: 'trend', page: 1 }, page: null, busy: false, filter: 'all', chosen: new Set() },
  online: { query: { source: 'wallhaven', text: '', page: 1 }, page: null, busy: false },
  downloads: {}, downloaded: {},
};
/** Library items plus installed Workshop wallpapers: everything that can be shown. */
const allItems = () => (ui.state ? ui.state.items.concat(ui.state.workshop || []) : []);
const byId = (id) => allItems().find((i) => i.id === id);

/* monitors: in the clone and span layouts one entry ("*") stands for all of them */
const shared = () => ui.state.settings.layout !== 'permonitor';
function currentMonitor() {
  const mons = ui.state.monitors;
  return mons.find((m) => m.id === ui.monitor) || mons.find((m) => m.primary) || mons[0];
}
function monitorName(id) {
  const m = ui.state.monitors.find((x) => x.id === id);
  return m ? `${m.name}${m.primary && ui.state.monitors.length > 1 ? ' (main)' : ''}` : id;
}
const screenOf = (st, id) => st.screens[id] || (st.screens[id] = {});
function playlistOf(m) {
  const sc = ui.state.settings.screens;
  if (!shared()) return (sc[m.id] || {}).playlist;
  // Without a "*" entry the app shows the first monitor's choice everywhere.
  const one = [sc['*'], ...ui.state.monitors.map((x) => sc[x.id])].find((s) => s && (s.playlist || s.wallpaper));
  return one && one.playlist;
}
function setPlaylist(st, m, name) {
  if (name) { screenOf(st, shared() ? '*' : m.id).playlist = name; return; }
  const keys = shared() ? ['*', ...ui.state.monitors.map((x) => x.id)] : [m.id];
  keys.forEach((k) => { if (st.screens[k]) delete st.screens[k].playlist; });
}
/** Shows wallpaper `id` on monitor `m`, or everywhere without one. */
const setWallpaper = (id, m) => request({ op: 'set_wallpaper', id, monitor: m && !shared() ? m.id : null });

async function request(req, quiet) {
  if (saveTimer && req.op !== 'save_settings') save(); // keep the order the user did things in
  const res = await bridge.call(req);
  if (res.kind === 'state') { ui.state = res.state; render(); }
  if (res.kind === 'error' && !quiet) toast(res.message, 'error');
  return res;
}
let saveTimer = 0;
function save() {
  clearTimeout(saveTimer);
  saveTimer = 0;
  return request({ op: 'save_settings', settings: ui.state.settings });
}
/** Applies `change` to the settings, re-renders, and saves after a short pause. */
function edit(change) {
  change(ui.state.settings);
  render();
  clearTimeout(saveTimer);
  saveTimer = setTimeout(save, 350);
}

/* ---------------- theme ---------------- */
// Colours follow the wallpaper on the selected monitor: app.css builds them all from one hue.
// Without a (colourful) picture to read, the palette made from the Windows accent takes over.
const hues = new Map();
function applyTheme(theme) {
  ui.theme = theme;
  document.documentElement.classList.toggle('light', !theme.prefers_dark);
  tint();
}
function tint() {
  const m = ui.state && currentMonitor();
  const item = m && byId(ui.state.shown[m.id]);
  if (item && !hues.has(item.id)) {
    hues.set(item.id, undefined);
    const img = new Image();
    const done = (hue) => { hues.set(item.id, hue); tint(); };
    img.onload = () => done(averageHue(img));
    img.onerror = () => done(null);
    img.src = thumbUrl(item.id);
  }
  const hue = item ? hues.get(item.id) : null;
  if (hue === undefined || !ui.theme) return; // still reading the picture: keep the colours
  const root = document.documentElement;
  const p = ui.theme.prefers_dark ? ui.theme.dark : ui.theme.light;
  const vars = { bg: p.bg, panel: p.surface, raise: p.raised, line: p.border, ink: p.text, mute: p.muted, acc: p.accent, 'acc-hover': p.accent_hover, on: p.on_accent, well: p.raised };
  for (const [k, v] of Object.entries(vars)) {
    if (hue === null) root.style.setProperty(`--${k}`, v); else root.style.removeProperty(`--${k}`);
  }
  if (hue !== null) root.style.setProperty('--h', hue);
}
/** Average OKLab hue of a picture in degrees, vivid pixels counting more; null when it is grey. */
function averageHue(img) {
  const n = 24;
  const ctx = Object.assign(document.createElement('canvas'), { width: n, height: n }).getContext('2d', { willReadFrequently: true });
  let px;
  try { ctx.drawImage(img, 0, 0, n, n); px = ctx.getImageData(0, 0, n, n).data; } catch { return null; }
  const lin = (c) => ((c /= 255) <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4);
  let sa = 0, sb = 0;
  for (let i = 0; i < px.length; i += 4) {
    const r = lin(px[i]), g = lin(px[i + 1]), b = lin(px[i + 2]);
    const l = Math.cbrt(0.4122 * r + 0.5363 * g + 0.0815 * b), m = Math.cbrt(0.2119 * r + 0.6807 * g + 0.1074 * b), s = Math.cbrt(0.0883 * r + 0.2817 * g + 0.6300 * b);
    const A = 1.978 * l - 2.4286 * m + 0.4506 * s, B = 0.0259 * l + 0.7828 * m - 0.8087 * s, c = Math.hypot(A, B);
    sa += A * c; sb += B * c;
  }
  if (Math.hypot(sa, sb) / (n * n) < 0.0004) return null;
  return Math.round((Math.atan2(sb, sa) * 180 / Math.PI + 360) % 360);
}

/* ---------------- shell ---------------- */
const PAGES = {
  desktop: ['Desktop', () => pageDesktop()], library: ['Library', () => pageLibrary()], discover: ['Discover', () => pageDiscover()],
  playlists: ['Playlists', () => pagePlaylists()], settings: ['Settings', () => pageSettings()],
};
function go(page) {
  Object.assign(ui, { page, selected: null, armed: null, widget: null });
  render();
  document.getElementById('main').scrollTop = 0;
}
function renderBar() {
  document.getElementById('nav').replaceChildren(...Object.entries(PAGES).map(([id, [text]]) =>
    h('button', { type: 'button', 'aria-current': ui.page === id ? 'page' : null, onClick: () => go(id) }, text)));
  const s = ui.state;
  document.getElementById('end').replaceChildren(...(s ? [
    iconBtn(s.settings.sound.muted ? 'mute' : 'sound', s.settings.sound.muted ? 'Unmute wallpapers' : 'Mute wallpapers', () => edit((st) => { st.sound.muted = !st.sound.muted; }), { 'data-key': 'mute' }),
    btn([icon(s.paused ? 'play' : 'pause'), s.paused ? 'Resume' : 'Pause'], () => request({ op: 'set_paused', paused: !s.paused }), s.paused ? 'p' : '', { 'data-key': 'pause', 'aria-label': s.paused ? 'Resume wallpapers' : 'Pause wallpapers' }),
  ] : []));
}
const wrap = (...kids) => h('div', { class: 'wrap' }, kids);
const head = (title, ...tools) => h('div', { class: 'head' }, h('h1', {}, title), tools);
const empty = (title, text, ...kids) => h('div', { class: 'empty' }, h('b', {}, title), text, kids.length ? h('div', { class: 'acts' }, kids) : null);

// Every render rebuilds the page, so put the focus back on "the same" control: its data-key,
// else its name (the nth one of that name), else whatever took its place.
const controls = () => [...document.querySelectorAll('.bar button:enabled, main :is(button, input, select):enabled, main [role=button]')];
const nameOf = (e) => `${e.tagName} ${e.getAttribute('aria-label') || e.textContent}`;
function rememberFocus() {
  const el = document.activeElement;
  const all = controls();
  const at = all.indexOf(el);
  if (at < 0) return () => {};
  const { key } = el.dataset, name = nameOf(el);
  const nth = all.filter((e) => nameOf(e) === name).indexOf(el);
  return () => {
    const now = controls();
    const to = (key && now.find((e) => e.dataset.key === key)) || now.filter((e) => nameOf(e) === name)[nth] || now[Math.min(at, now.length - 1)];
    if (!to) return;
    to.focus({ preventScroll: true });
    if (to.type === 'search') to.setSelectionRange(to.value.length, to.value.length);
  };
}
function render() {
  stale = false;
  const main = document.getElementById('main');
  const refocus = rememberFocus();
  // Scroll positions survive too: the page's own, and those of named inner scrollers.
  const top = main.scrollTop;
  const inner = new Map([...main.querySelectorAll('[data-scroll]')].map((e) => [e.dataset.scroll, [e.scrollLeft, e.scrollTop]]));
  renderBar();
  main.dataset.page = ui.page;
  main.replaceChildren(...(ui.state ? PAGES[ui.page][1]() : [wrap(empty('Loading…'))]));
  main.scrollTop = top;
  main.querySelectorAll('[data-scroll]').forEach((e) => { if (inner.has(e.dataset.scroll)) [e.scrollLeft, e.scrollTop] = inner.get(e.dataset.scroll); });
  refocus();
  tint();
}
// A push from the app must not rebuild a field somebody is typing in or a slider they hold.
let editing = false, stale = false;
const refresh = () => { if (editing || ui.dragging) stale = true; else render(); };
document.addEventListener('input', (e) => { if (e.target.matches('main input:not([type=search], [type=checkbox])')) editing = true; }, true);
for (const done of ['change', 'focusout']) document.addEventListener(done, () => { editing = false; if (stale) setTimeout(refresh); }, true);

/* picker dialog for choosing wallpapers (desktop, playlists) */
function pickWallpapers(title, multi) {
  return new Promise((resolve) => {
    const chosen = new Set();
    const close = (ids) => { resolve(ids); dlg.close(); dlg.remove(); };
    const add = multi ? btn('Add', () => close([...chosen]), 'p', { disabled: true }) : null;
    const grid = h('div', { class: 'wall' });
    const fill = (text) => {
      const q = text.trim().toLowerCase();
      const list = allItems().filter((i) => !i.copied && (!q || i.title.toLowerCase().includes(q)));
      grid.replaceChildren(...list.map((i) => {
        const on = chosen.has(i.id);
        const o = h('button', { type: 'button', class: 'o', 'aria-pressed': multi ? String(on) : null, onClick: () => {
          if (!multi) { close([i.id]); return; }
          if (!chosen.delete(i.id)) chosen.add(i.id);
          o.setAttribute('aria-pressed', String(chosen.has(i.id)));
          card.classList.toggle('on', chosen.has(i.id));
          add.disabled = !chosen.size;
          add.textContent = chosen.size ? `Add ${chosen.size}` : 'Add';
        } }, caption(i));
        const card = h('div', { class: `pic${on ? ' on' : ''}` }, art(i), o);
        return card;
      }));
      if (!list.length) grid.append(h('p', { class: 'm' }, allItems().length ? 'Nothing matches. Try another word.' : 'Your library is empty. Add wallpapers to it first.'));
    };
    const dlg = h('dialog', { 'aria-label': title },
      h('div', { class: 'head' }, h('h2', {}, title), h('input', { type: 'search', placeholder: 'Search', 'aria-label': 'Search wallpapers', onInput: (e) => fill(e.target.value) }),
        btn('Cancel', () => close([])), add),
      grid);
    dlg.addEventListener('close', () => { dlg.remove(); resolve([]); });
    document.body.append(dlg);
    fill('');
    dlg.showModal();
  });
}
const caption = (item) => h('span', { class: 'cap' }, h('b', { title: item.title }, item.title), h('span', {}, about(item)));

/* ---------------- pushes from the app ---------------- */
bridge.on('state_changed', (e) => {
  // An edit that isn't saved yet wins.
  if (saveTimer) Object.assign(e.state, { settings: ui.state.settings, placed: ui.state.placed });
  ui.state = e.state;
  refresh();
});
bridge.on('theme', (e) => applyTheme(e.theme));
// Scans run on their own and stay quiet; only skipped items are worth a word.
bridge.on('scan_finished', (e) => { if (e.warnings.length) toast(`${e.warnings.length} items were skipped.`, 'warning'); });
bridge.on('workshop_copy_progress', (e) => {
  const item = e.copied && ui.state && (ui.state.workshop || []).find((i) => i.id === e.copied);
  if (item) { item.copied = true; item.copy_deleted = false; }
  ui.copy = e.done >= e.total ? null : { done: e.done, total: e.total };
  refresh();
});
bridge.on('notice', (e) => toast(e.text, e.level));
bridge.on('update_available', (e) => toast(`Version ${e.version} is available. Install it from Settings.`));
bridge.on('workshop_results', (e) => { ui.workshop.page = e.page; ui.workshop.busy = false; refresh(); });
bridge.on('online_results', (e) => { ui.online.page = e.page; ui.online.busy = false; refresh(); });
bridge.on('download_progress', (e) => { ui.downloads[e.key] = { done: e.done, total: e.total }; if (ui.page === (e.key === 'update' ? 'settings' : 'discover')) refresh(); });
bridge.on('download_finished', (e) => {
  delete ui.downloads[e.key];
  if (e.id) ui.downloaded[e.key] = e.id;
  const what = e.key === 'update' ? 'Update downloaded; restarting…' : 'Saved to your library.';
  toast(e.error ? `Download failed: ${e.error}` : what, e.error ? 'error' : 'info');
  refresh();
});

/* ---------------- start ---------------- */
document.addEventListener('keydown', (e) => {
  if (e.ctrlKey && e.key.toLowerCase() === 'f') { const s = document.querySelector('main input[type=search]'); if (s) { e.preventDefault(); s.focus(); } }
  if (e.key === 'Escape' && ui.selected && !document.querySelector('dialog[open]')) { closeDetails(); }
});
// Files dropped anywhere on the window are copied into the wallpaper folder.
document.addEventListener('dragover', (e) => { e.preventDefault(); if (e.dataTransfer) e.dataTransfer.dropEffect = 'copy'; });
document.addEventListener('drop', (e) => {
  e.preventDefault();
  const files = e.dataTransfer ? [...e.dataTransfer.files] : [];
  if (!files.length) return;
  go('library');
  bridge.callWithFiles({ op: 'add_wallpapers' }, files).then((r) => { if (r.kind === 'error') toast(r.message, 'error'); });
});
document.addEventListener('contextmenu', (e) => { if (!e.target.closest('input, textarea')) e.preventDefault(); });
(async () => {
  render();
  const hello = await bridge.call({ op: 'ready' });
  if (hello.kind === 'welcome') { ui.version = hello.version; applyTheme(hello.theme); }
  const first = await bridge.call({ op: 'get_state' });
  if (first.kind === 'state') {
    ui.state = first.state;
    if (Object.keys(ui.state.shown).length) ui.page = 'desktop'; // nothing on screen yet: start in the Library
    render();
  } else toast(first.message, 'error');
  window.wfReady = true;
})();
