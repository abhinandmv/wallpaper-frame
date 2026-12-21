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
  library: 'M4 5h7v6H4zM13 5h7v6h-7zM4 13h7v6H4zM13 13h7v6h-7z',
  monitors: 'M3 5h18v11H3zM9 20h6M12 16v4',
  playlists: 'M4 6h12M4 11h12M4 16h7M17 14v6l5-3z',
  performance: 'M12 13l4-5M4 17a8 8 0 1 1 16 0',
  settings: 'M12 9a3 3 0 1 0 0 6 3 3 0 0 0 0-6zM4 12h2M18 12h2M12 4v2M12 18v2M6.3 6.3l1.4 1.4M16.3 16.3l1.4 1.4M6.3 17.7l1.4-1.4M16.3 7.7l1.4-1.4',
  workshop: 'M4 8l8-4 8 4-8 4zM4 8v8l8 4 8-4V8M12 12v8',
  online: 'M12 3a9 9 0 1 0 0 18 9 9 0 0 0 0-18zM3 12h18M12 3c3 3 3 15 0 18M12 3c-3 3-3 15 0 18',
  star: 'M12 3.5l2.6 5.3 5.9.9-4.3 4.1 1 5.8-5.2-2.7-5.2 2.7 1-5.8-4.3-4.1 5.9-.9z',
  chevron: 'M6 9l6 6 6-6',
  up: 'M6 15l6-6 6 6', down: 'M6 9l6 6 6-6', x: 'M6 6l12 12M18 6L6 18',
  search: 'M10.5 4a6.5 6.5 0 1 0 0 13 6.5 6.5 0 0 0 0-13zM20 20l-4.8-4.8',
};
function icon(name, filled) {
  const ns = 'http://www.w3.org/2000/svg';
  const svg = document.createElementNS(ns, 'svg');
  svg.setAttribute('viewBox', '0 0 24 24');
  svg.setAttribute('aria-hidden', 'true');
  const p = document.createElementNS(ns, 'path');
  p.setAttribute('d', ICONS[name]);
  p.setAttribute('fill', filled ? 'currentColor' : 'none');
  p.setAttribute('stroke', 'currentColor');
  p.setAttribute('stroke-width', '1.8');
  p.setAttribute('stroke-linecap', 'round');
  p.setAttribute('stroke-linejoin', 'round');
  svg.append(p);
  return svg;
}
function toggle(checked, onchange, label) {
  return h('label', { class: 'switch' },
    h('input', { type: 'checkbox', checked, 'aria-label': label, onChange: (e) => onchange(e.target.checked) }), h('span'));
}
function seg(options, current, onpick, label) {
  return h('div', { class: 'seg', role: 'group', 'aria-label': label },
    options.map(([v, text]) => h('button', { 'aria-pressed': String(v === current), onClick: () => onpick(v) }, text)));
}
function select(options, current, onpick, label) {
  return h('select', { 'aria-label': label, onChange: (e) => onpick(e.target.value) },
    options.map(([v, text]) => h('option', { value: v, selected: v === current }, text)));
}
function row(label, hint, ...ctl) {
  return h('div', { class: 'row' }, h('div', { class: 'lbl' }, label, hint ? h('small', {}, hint) : null), h('div', { class: 'ctl' }, ctl));
}
function fmtBytes(n) {
  if (!n) return '—';
  const u = ['B', 'KB', 'MB', 'GB']; let i = 0;
  while (n >= 1024 && i < u.length - 1) { n /= 1024; i += 1; }
  return `${n.toFixed(n < 10 && i ? 1 : 0)} ${u[i]}`;
}
const KIND_LABEL = { video: 'Video', image: 'Image', gif: 'GIF', web: 'Web', application: 'App', scene: 'Scene', live2d: 'Live2D', preset: 'Preset', unknown: 'Other' };
function thumb(item, kindText) {
  const box = h('div', { class: 'thumb' });
  const glyph = () => box.replaceChildren(h('span', { class: 'glyph' }, kindText || KIND_LABEL[item && item.kind] || '—'));
  if (!item) { glyph(); return box; }
  const img = h('img', { src: `/thumb/${encodeURIComponent(item.id)}`, alt: '', loading: 'lazy', decoding: 'async' });
  img.addEventListener('error', glyph, { once: true });
  box.append(img);
  return box;
}
function toast(text, level) {
  const t = h('div', { class: `toast ${level || 'info'}` }, text);
  document.getElementById('toasts').append(t);
  setTimeout(() => t.remove(), level === 'error' ? 7000 : 4000);
}

/* ---------------- state ---------------- */
const ui = {
  state: null, version: '', theme: null, page: 'library', selected: null,
  filter: { text: '', kind: 'all', sort: 'title', favs: false },
  monitor: null, playlist: null, copy: null,
  workshop: { query: { text: '', sort: 'trend', page: 1 }, page: null, busy: false, view: 'installed', filter: 'all', chosen: new Set() },
  online: { query: { source: 'wallhaven', text: '', page: 1 }, page: null, busy: false },
  downloads: {},
};
/** Library items plus installed Workshop wallpapers: everything that can be shown. */
const allItems = () => (ui.state ? ui.state.items.concat(ui.state.workshop || []) : []);
const byId = (id) => allItems().find((i) => i.id === id);

async function request(req, quiet) {
  const res = await bridge.call(req);
  if (res.kind === 'state') { ui.state = res.state; render(); }
  if (res.kind === 'error' && !quiet) toast(res.message, 'error');
  return res;
}
let saveTimer = 0;
/** Applies `change` to a copy of the settings, re-renders, and saves after a short pause. */
function edit(change) {
  change(ui.state.settings);
  render();
  clearTimeout(saveTimer);
  saveTimer = setTimeout(() => request({ op: 'save_settings', settings: ui.state.settings }), 350);
}

/* ---------------- theme ---------------- */
function applyTheme(theme) {
  ui.theme = theme;
  const p = theme.prefers_dark ? theme.dark : theme.light;
  const root = document.documentElement;
  root.classList.toggle('light', !theme.prefers_dark);
  const vars = { bg: p.bg, surface: p.surface, raised: p.raised, border: p.border, text: p.text, muted: p.muted, accent: p.accent, 'accent-hover': p.accent_hover, 'on-accent': p.on_accent, 'accent-soft': p.accent_soft };
  for (const [k, v] of Object.entries(vars)) root.style.setProperty(`--${k}`, v);
}

/* ---------------- navigation ---------------- */
const PAGES = [
  ['library', 'Library'], ['monitors', 'Monitors'], ['playlists', 'Playlists'], ['performance', 'Performance'], ['settings', 'Settings'],
];
const ONLINE_PAGES = [['workshop', 'Workshop'], ['online', 'Online']];
function renderNav() {
  const btn = ([id, text]) => h('button', { class: 'nav', 'aria-current': ui.page === id ? 'page' : null, onClick: () => { ui.page = id; render(); } }, icon(id), text);
  document.getElementById('nav-main').replaceChildren(...PAGES.map(btn));
  document.getElementById('nav-online').replaceChildren(...ONLINE_PAGES.map(btn));
  const pause = document.getElementById('pause');
  const paused = ui.state && ui.state.paused;
  pause.textContent = paused ? 'Resume wallpapers' : 'Pause wallpapers';
  pause.className = paused ? 'btn primary pause-btn' : 'btn pause-btn';
  pause.onclick = () => request({ op: 'set_paused', paused: !paused });
}

function render() {
  renderNav();
  const main = document.getElementById('main');
  if (!ui.state) { main.replaceChildren(h('div', { class: 'empty' }, h('b', {}, 'Loading…'))); return; }
  const scrollers = [...main.querySelectorAll('.body, .drawer')].map((e) => e.scrollTop);
  const focusKey = document.activeElement && document.activeElement.dataset ? document.activeElement.dataset.key : null;
  const page = { library: pageLibrary, monitors: pageMonitors, playlists: pagePlaylists, performance: pagePerformance, settings: pageSettings, workshop: pageWorkshop, online: pageOnline }[ui.page];
  main.replaceChildren(...page().filter(Boolean));
  // Keep scroll position and the focused search box across re-renders.
  [...main.querySelectorAll('.body, .drawer')].forEach((e, i) => { if (scrollers[i]) e.scrollTop = scrollers[i]; });
  if (focusKey) {
    const el = main.querySelector(`[data-key="${focusKey}"]`);
    if (el) { el.focus(); if (el.setSelectionRange && el.value) el.setSelectionRange(el.value.length, el.value.length); }
  }
}
function header(title, ...tools) { return h('header', { class: 'head' }, h('h1', {}, title), tools); }

/* ---------------- library ---------------- */
function filteredItems() {
  const { text, kind, sort, favs } = ui.filter;
  const q = text.trim().toLowerCase();
  const favSet = new Set(ui.state.favourites);
  let list = ui.state.items.filter((i) =>
    (kind === 'all' || i.kind === kind) &&
    (!favs || favSet.has(i.id)) &&
    (!q || i.title.toLowerCase().includes(q) || i.tags.some((t) => t.toLowerCase().includes(q))));
  const by = {
    title: (a, b) => a.title.localeCompare(b.title, undefined, { sensitivity: 'base', numeric: true }),
    kind: (a, b) => a.kind.localeCompare(b.kind) || a.title.localeCompare(b.title),
    size: (a, b) => b.size_bytes - a.size_bytes,
    favourite: (a, b) => Number(favSet.has(b.id)) - Number(favSet.has(a.id)) || a.title.localeCompare(b.title),
  }[sort];
  list = list.slice().sort(by);
  return list;
}
function liveIds() {
  return new Set(Object.values(ui.state.settings.screens || {}).map((s) => s.wallpaper).filter(Boolean));
}
function pageLibrary() {
  const favSet = new Set(ui.state.favourites);
  const live = liveIds();
  const kinds = [['all', 'All'], ['video', 'Video'], ['image', 'Image'], ['gif', 'GIF'], ['web', 'Web'], ['application', 'App'], ['scene', 'Scene'], ['live2d', 'Live2D']];
  const list = filteredItems();
  const search = h('input', { type: 'search', class: 'search', placeholder: 'Search title or tag', 'aria-label': 'Search wallpapers', 'data-key': 'lib-search', value: ui.filter.text,
    onInput: (e) => { ui.filter.text = e.target.value; render(); } });
  const tools = [
    search,
    select([['title', 'Sort: Name'], ['kind', 'Sort: Type'], ['size', 'Sort: Size'], ['favourite', 'Sort: Favourites first']], ui.filter.sort, (v) => { ui.filter.sort = v; render(); }, 'Sort'),
    h('button', { class: 'btn primary', 'data-key': 'add-wallpapers', onClick: () => request({ op: 'add_wallpapers' }) }, 'Add wallpapers…'),
  ];
  const chips = h('div', { class: 'chips', role: 'group', 'aria-label': 'Filter by type' },
    kinds.map(([v, t]) => h('button', { class: 'chip', 'aria-pressed': String(ui.filter.kind === v), onClick: () => { ui.filter.kind = v; render(); } }, t)),
    h('button', { class: 'chip', 'aria-pressed': String(ui.filter.favs), onClick: () => { ui.filter.favs = !ui.filter.favs; render(); } }, '★ Favourites'));
  const cards = list.map((item) => {
    const on = favSet.has(item.id);
    return h('div', { class: 'card', role: 'button', tabindex: '0', 'aria-selected': String(ui.selected === item.id), 'aria-label': item.title,
      onClick: () => { ui.selected = item.id; render(); },
      onKeydown: (e) => { if (e.key === 'Enter' || e.key === ' ') { e.preventDefault(); ui.selected = item.id; render(); } } },
    thumb(item),
    live.has(item.id) ? h('span', { class: 'badge-live' }, 'On screen') : null,
    h('button', { class: `fav${on ? ' on' : ''}`, 'aria-label': on ? 'Remove from favourites' : 'Add to favourites', 'aria-pressed': String(on),
      onClick: (e) => { e.stopPropagation(); request({ op: 'set_favourite', id: item.id, on: !on }); } }, icon('star', on)),
    h('div', { class: 'info' }, h('div', { class: 'title', title: item.title }, item.title),
      h('div', { class: 'meta' }, h('span', { class: 'kind' }, KIND_LABEL[item.kind] || item.kind), h('span', {}, fmtBytes(item.size_bytes)))));
  });
  const body = h('div', { class: 'body' },
    cards.length ? h('div', { class: 'grid' }, cards)
      : h('div', { class: 'empty' }, h('b', {}, ui.state.items.length ? 'Nothing matches' : 'Your library is empty'),
        ui.state.items.length ? 'Try another search or filter.' : 'Use Add wallpapers… or drop videos, pictures, GIFs, pages or .zip/.7z files here. They are copied into your wallpaper folder.'));
  const sel = byId(ui.selected);
  return [header('Library', tools), h('div', { class: 'toolbar' }, chips,
    h('span', { class: 'muted', title: ui.state.library_folder }, `${list.length} of ${ui.state.items.length} in ${ui.state.library_folder.split(/[\\/]/).pop() || ui.state.library_folder}`)), copyBanner(),
    h('div', { class: 'split' }, body, sel ? details(sel) : null)];
}

function monitorName(id) {
  const m = ui.state.monitors.find((x) => x.id === id);
  return m ? `${m.name}${m.primary ? ' (main)' : ''}` : id;
}
function setMenu(item) {
  const wrap = h('div', { class: 'setmenu' });
  let menu = null;
  const close = () => { if (menu) { menu.remove(); menu = null; document.removeEventListener('click', outside, true); } };
  const outside = (e) => { if (!wrap.contains(e.target)) close(); };
  const open = () => {
    if (menu) { close(); return; }
    menu = h('div', { class: 'menu', role: 'menu' },
      h('button', { role: 'menuitem', onClick: () => { close(); request({ op: 'set_wallpaper', id: item.id, monitor: null }); } }, 'All monitors'),
      ui.state.monitors.map((m) => h('button', { role: 'menuitem', onClick: () => { close(); request({ op: 'set_wallpaper', id: item.id, monitor: m.id }); } }, `${monitorName(m.id)} — ${m.width}×${m.height}`)));
    wrap.append(menu);
    document.addEventListener('click', outside, true);
  };
  wrap.append(
    h('button', { class: 'btn primary', onClick: () => request({ op: 'set_wallpaper', id: item.id, monitor: null }) }, 'Set as wallpaper'),
    h('button', { class: 'btn primary', 'aria-label': 'Choose a monitor', 'aria-haspopup': 'menu', onClick: open }, icon('chevron')));
  return wrap;
}
function details(item) {
  const fav = ui.state.favourites.includes(item.id);
  const facts = [['Type', KIND_LABEL[item.kind] || item.kind], ['Size', fmtBytes(item.size_bytes)], ['Rating', item.rating], ['Workshop', item.workshop_id], ['Folder', item.folder]]
    .filter(([, v]) => v);
  return h('aside', { class: 'drawer', 'aria-label': 'Wallpaper details' },
    h('div', { style: 'display:flex;justify-content:flex-end;margin:-6px -6px -8px 0' }, h('button', { class: 'icon-btn', 'aria-label': 'Close details', onClick: () => { ui.selected = null; render(); } }, icon('x'))),
    thumb(item),
    h('h2', {}, item.title),
    h('dl', { class: 'facts' }, facts.map(([k, v]) => [h('dt', {}, k), h('dd', {}, v)])),
    item.tags.length ? h('div', { class: 'chips' }, item.tags.map((t) => h('span', { class: 'tag' }, t))) : null,
    h('div', { class: 'actions' }, setMenu(item),
      h('button', { class: 'btn', 'aria-pressed': String(fav), onClick: () => request({ op: 'set_favourite', id: item.id, on: !fav }) }, icon('star', fav), fav ? 'Favourite' : 'Favourite'),
      h('button', { class: 'btn', onClick: () => request({ op: 'open_folder', id: item.id }) }, 'Open folder'),
      item.deletable ? h('button', { class: 'btn danger', onClick: () => {
        if (window.confirm(`Delete "${item.title}" from your library? Its files will be removed.`)) { ui.selected = null; request({ op: 'delete_item', id: item.id }); }
      } }, 'Delete') : null),
    speedEditor(item),
    item.properties.length ? propsEditor(item) : null);
}

/* per-wallpaper speed (the global speed lives in Settings) */
const ANIMATED = ['video', 'gif', 'web', 'scene', 'live2d'];
function speedEditor(item) {
  if (item.kind === 'application') return h('div', { class: 'muted', style: 'font-size:12px' }, 'Speed: not supported for programs.');
  if (!ANIMATED.includes(item.kind)) return null;
  const global = ui.state.settings.speed;
  const own = item.speed !== null && item.speed !== undefined;
  const value = own ? item.speed : global;
  const out = h('span', { class: 'val' }, `${value.toFixed(2)}×`);
  return h('section', { class: 'props', 'aria-label': 'Speed', 'data-key': 'speed-editor' },
    row('Speed', own ? 'Just this wallpaper' : `Global speed (${global.toFixed(2)}×)`,
      h('input', { type: 'range', min: 0.1, max: 2, step: 0.05, value, 'aria-label': 'Speed of this wallpaper',
        onInput: (e) => { out.textContent = `${Number(e.target.value).toFixed(2)}×`; },
        onChange: (e) => request({ op: 'set_speed', id: item.id, speed: Number(e.target.value) }) }), out),
    own ? h('div', { style: 'display:flex;justify-content:flex-end' },
      h('button', { class: 'btn ghost', onClick: () => request({ op: 'set_speed', id: item.id, speed: null }) }, 'Use global speed')) : null);
}

/* user properties */
function propsEditor(item) {
  const send = (key, value) => {
    const p = item.properties.find((x) => x.key === key);
    if (p) p.value = value;
    request({ op: 'set_property', id: item.id, key, value }, false);
  };
  const rows = item.properties.map((p) => {
    const name = p.label || p.key;
    const label = p.label ? (p.full_label ? h('span', { title: p.full_label }, p.label) : p.label) : (p.control === 'text' || p.control === 'group' ? '' : p.key);
    switch (p.control) {
      case 'bool': case 'checkbox':
        return row(label, null, toggle(!!p.value, (v) => send(p.key, v), name));
      case 'slider': {
        const out = h('span', { class: 'val' }, Number(p.value).toFixed(p.step && p.step >= 1 ? 0 : 2));
        return row(label, null, h('input', { type: 'range', min: p.min ?? 0, max: p.max ?? 1, step: p.step ?? 0.01, value: p.value, 'aria-label': name,
          onInput: (e) => { out.textContent = Number(e.target.value).toFixed(p.step && p.step >= 1 ? 0 : 2); },
          onChange: (e) => send(p.key, Number(e.target.value)) }), out);
      }
      case 'color':
        return row(label, null, h('input', { type: 'color', value: p.value || '#000000', 'aria-label': name, onChange: (e) => send(p.key, e.target.value) }));
      case 'combo':
        return row(label, null, h('select', { 'aria-label': name, onChange: (e) => {
          const opt = p.options[Number(e.target.value)];
          if (opt) send(p.key, opt.value);
        } }, p.options.map((o, i) => h('option', { value: String(i), selected: String(o.value) === String(p.value) }, o.label || String(o.value)))));
      case 'textinput':
        return row(label, null, h('input', { type: 'text', value: p.value ?? '', 'aria-label': name, onChange: (e) => send(p.key, e.target.value) }));
      case 'file': case 'directory': {
        const shown = h('span', { class: 'muted', style: 'max-width:140px;overflow:hidden;text-overflow:ellipsis;white-space:nowrap' }, p.value || 'None');
        return row(label, null, shown, h('button', { class: 'btn', onClick: async () => {
          const r = await bridge.call({ op: 'pick_path', pick: p.control === 'file' ? 'file' : 'folder' });
          if (r.kind === 'path' && r.path) { shown.textContent = r.path; send(p.key, r.path); }
        } }, 'Browse…'));
      }
      case 'text': case 'group':
        return label ? h('div', { class: 'row heading' }, label) : null;
      default:
        return row(label, `Unsupported control: ${p.control}`);
    }
  });
  return h('section', { class: 'props', 'aria-label': 'Wallpaper settings' },
    h('div', { style: 'display:flex;align-items:center' }, h('h2', { style: 'font-size:15px;margin:0 auto 0 0' }, 'Wallpaper settings'),
      h('button', { class: 'btn ghost', onClick: () => request({ op: 'reset_properties', id: item.id }) }, 'Reset')), rows);
}

/* picker dialog for choosing wallpapers (monitors, playlists) */
function pickWallpapers(title, multi) {
  return new Promise((resolve) => {
    const chosen = new Set();
    let text = '';
    const grid = h('div', { class: 'grid' });
    const fill = () => {
      const q = text.toLowerCase();
      grid.replaceChildren(...allItems().filter((i) => !q || i.title.toLowerCase().includes(q)).map((i) =>
        h('div', { class: 'card', role: 'button', tabindex: '0', 'aria-selected': String(chosen.has(i.id)), onClick: () => {
          if (!multi) { dlg.close(); resolve([i.id]); return; }
          if (chosen.has(i.id)) chosen.delete(i.id); else chosen.add(i.id);
          fill();
        } }, thumb(i), h('div', { class: 'info' }, h('div', { class: 'title' }, i.title)))));
    };
    const dlg = h('dialog', { 'aria-label': title },
      h('div', { class: 'dhead' }, h('h2', {}, title), h('input', { type: 'search', placeholder: 'Search', 'aria-label': 'Search', onInput: (e) => { text = e.target.value; fill(); } })),
      h('div', { class: 'dbody' }, grid),
      h('div', { class: 'dfoot' }, h('button', { class: 'btn', onClick: () => { dlg.close(); resolve([]); } }, 'Cancel'),
        multi ? h('button', { class: 'btn primary', onClick: () => { dlg.close(); resolve([...chosen]); } }, 'Add selected') : null));
    dlg.addEventListener('close', () => { dlg.remove(); resolve([]); });
    document.body.append(dlg);
    fill();
    dlg.showModal();
  });
}

/* ---------------- monitors ---------------- */
function pageMonitors() {
  const s = ui.state.settings;
  const mons = ui.state.monitors;
  if (!ui.monitor || !mons.some((m) => m.id === ui.monitor)) ui.monitor = (mons.find((m) => m.primary) || mons[0] || {}).id;
  const desk = h('div', { class: 'desk', role: 'group', 'aria-label': 'Monitor layout' });
  if (mons.length) {
    const minX = Math.min(...mons.map((m) => m.x)), minY = Math.min(...mons.map((m) => m.y));
    const maxX = Math.max(...mons.map((m) => m.x + m.width)), maxY = Math.max(...mons.map((m) => m.y + m.height));
    const scale = Math.min(0.86 * 760 / (maxX - minX), 0.82 * 300 / (maxY - minY));
    const offX = (100 - 100 * scale * (maxX - minX) / 760) / 2;
    mons.forEach((m) => {
      const wp = s.layout === 'per_monitor' || s.layout === 'permonitor' || !s.layout ? (s.screens[m.id] || {}).wallpaper : firstWallpaper();
      const item = byId(wp);
      desk.append(h('button', { class: 'mon', 'aria-pressed': String(ui.monitor === m.id), 'aria-label': monitorName(m.id),
        style: `left:${offX + 100 * scale * (m.x - minX) / 760}%;top:${9 + scale * (m.y - minY) * 100 / 300}%;width:${100 * scale * m.width / 760}%;height:${100 * scale * m.height / 300}%`,
        onClick: () => { ui.monitor = m.id; render(); } },
      item ? h('img', { src: `/thumb/${encodeURIComponent(item.id)}`, alt: '', onError: (e) => e.target.remove() }) : null,
      h('span', {}, `${monitorName(m.id)}  ${m.width}×${m.height}`)));
    });
  } else desk.append(h('div', { class: 'empty' }, 'No monitors found.'));

  const m = mons.find((x) => x.id === ui.monitor);
  const screen = (m && s.screens[m.id]) || {};
  const current = byId(screen.wallpaper);
  const perMon = m ? h('div', { class: 'panel' }, h('h2', {}, monitorName(m.id)),
    row('Wallpaper', current ? current.title : 'None', h('button', { class: 'btn', onClick: async () => {
      const [id] = await pickWallpapers(`Wallpaper for ${monitorName(m.id)}`, false);
      if (id) request({ op: 'set_wallpaper', id, monitor: m.id });
    } }, 'Choose…')),
    row('Fit', 'How the wallpaper fills this screen', select([['', `Default (${s.fit})`], ['cover', 'Fill'], ['contain', 'Fit'], ['stretch', 'Stretch'], ['center', 'Centre']], screen.fit || '',
      (v) => edit((st) => { const sc = st.screens[m.id] || (st.screens[m.id] = {}); if (v) sc.fit = v; else delete sc.fit; }), 'Fit mode')),
    row('Playlist', 'Rotates wallpapers on this screen', select([['', 'None'], ...s.playlists.map((p) => [p.name, p.name])], screen.playlist || '',
      (v) => edit((st) => { const sc = st.screens[m.id] || (st.screens[m.id] = {}); if (v) sc.playlist = v; else delete sc.playlist; }), 'Playlist'))) : null;

  return [header('Monitors'), h('div', { class: 'body' }, desk,
    h('div', { class: 'panel' }, h('h2', {}, 'Layout'),
      row('Multiple monitors', 'Own wallpaper per screen, the same everywhere, or one stretched across all',
        seg([['permonitor', 'Per monitor'], ['clone', 'Clone'], ['span', 'Span']], s.layout, (v) => edit((st) => { st.layout = v; }), 'Layout')),
      row('Default fit', null, select([['cover', 'Fill'], ['contain', 'Fit'], ['stretch', 'Stretch'], ['center', 'Centre']], s.fit, (v) => edit((st) => { st.fit = v; }), 'Default fit'))),
    perMon)];
}
function firstWallpaper() {
  const p = ui.state.monitors.find((m) => m.primary) || ui.state.monitors[0];
  return p && (ui.state.settings.screens[p.id] || {}).wallpaper;
}

/* ---------------- playlists ---------------- */
function pagePlaylists() {
  const s = ui.state.settings;
  if (ui.playlist !== null && !s.playlists[ui.playlist]) ui.playlist = s.playlists.length ? 0 : null;
  if (ui.playlist === null && s.playlists.length) ui.playlist = 0;
  const add = () => edit((st) => {
    let n = 1; while (st.playlists.some((p) => p.name.toLowerCase() === `playlist ${n}`)) n += 1;
    st.playlists.push({ name: `Playlist ${n}`, items: [], interval_secs: 300, shuffle: false });
    ui.playlist = st.playlists.length - 1;
  });
  const list = h('div', { class: 'panel list' }, s.playlists.map((p, i) =>
    h('button', { class: 'item', 'aria-current': String(i === ui.playlist), onClick: () => { ui.playlist = i; render(); } }, p.name, h('div', { class: 'muted', style: 'font-size:12px' }, `${p.items.length} wallpapers`))),
  s.playlists.length ? null : h('div', { class: 'muted', style: 'padding:8px' }, 'No playlists yet.'));
  const p = s.playlists[ui.playlist];
  let editor = h('div', { class: 'empty' }, h('b', {}, 'Make a playlist'), 'Playlists change the wallpaper on a timer.');
  if (p) {
    const idx = ui.playlist;
    const move = (from, to) => edit((st) => { const it = st.playlists[idx].items; const [x] = it.splice(from, 1); it.splice(to, 0, x); });
    const mins = Math.round(p.interval_secs / 60);
    editor = h('div', {},
      h('div', { class: 'panel' }, h('h2', {}, 'Playlist'),
        row('Name', null, h('input', { type: 'text', value: p.name, 'aria-label': 'Playlist name', onChange: (e) => {
          const old = p.name; const name = e.target.value.trim() || old;
          edit((st) => { st.playlists[idx].name = name; Object.values(st.screens).forEach((sc) => { if (sc.playlist === old) sc.playlist = name; }); });
        } })),
        row('Change every', 'Minutes (or seconds below one minute)', h('input', { type: 'number', min: 0, step: 1, value: p.interval_secs >= 60 ? mins : p.interval_secs, style: 'width:90px', 'aria-label': 'Interval',
          onChange: (e) => edit((st) => { const v = Math.max(0, Number(e.target.value) || 0); st.playlists[idx].interval_secs = p.interval_secs >= 60 ? Math.max(60, v * 60) : Math.max(5, v); }) }),
        seg([['min', 'min'], ['sec', 'sec']], p.interval_secs >= 60 ? 'min' : 'sec', (v) => edit((st) => { st.playlists[idx].interval_secs = v === 'min' ? Math.max(60, Math.round(p.interval_secs / 60) * 60) : Math.min(59, Math.max(5, p.interval_secs)); }), 'Unit')),
        row('Shuffle', null, toggle(p.shuffle, (v) => edit((st) => { st.playlists[idx].shuffle = v; }), 'Shuffle')),
        row('Plays on', null, h('div', { class: 'chips' }, ui.state.monitors.map((m) => {
          const on = (s.screens[m.id] || {}).playlist === p.name;
          return h('button', { class: 'chip', 'aria-pressed': String(on), onClick: () => edit((st) => {
            const sc = st.screens[m.id] || (st.screens[m.id] = {});
            if (on) delete sc.playlist; else sc.playlist = p.name;
          }) }, monitorName(m.id));
        }))),
        h('div', { class: 'row' }, h('div', { class: 'lbl' }), h('button', { class: 'btn danger', onClick: () => {
          if (window.confirm(`Delete playlist "${p.name}"?`)) edit((st) => { st.playlists.splice(idx, 1); Object.values(st.screens).forEach((sc) => { if (sc.playlist === p.name) delete sc.playlist; }); });
        } }, 'Delete playlist'))),
      h('div', { class: 'panel' }, h('div', { style: 'display:flex;align-items:center;margin-bottom:10px' }, h('h2', { style: 'margin:0 auto 0 0' }, 'Wallpapers'),
        h('button', { class: 'btn', onClick: async () => {
          const ids = await pickWallpapers('Add to playlist', true);
          if (ids.length) edit((st) => { ids.forEach((id) => { if (!st.playlists[idx].items.includes(id)) st.playlists[idx].items.push(id); }); });
        } }, 'Add wallpapers…')),
      h('div', { class: 'entries' }, p.items.map((id, i) => {
        const it = byId(id);
        return h('div', { class: 'entry' }, thumb(it, 'Missing'), h('span', { class: 't' }, it ? it.title : id),
          h('button', { class: 'icon-btn', 'aria-label': 'Move up', disabled: i === 0, onClick: () => move(i, i - 1) }, icon('up')),
          h('button', { class: 'icon-btn', 'aria-label': 'Move down', disabled: i === p.items.length - 1, onClick: () => move(i, i + 1) }, icon('down')),
          h('button', { class: 'icon-btn', 'aria-label': 'Remove', onClick: () => edit((st) => { st.playlists[idx].items.splice(i, 1); }) }, icon('x')));
      }), p.items.length ? null : h('div', { class: 'muted' }, 'Empty — add some wallpapers.'))));
  }
  return [header('Playlists', h('button', { class: 'btn primary', onClick: add }, 'New playlist')), h('div', { class: 'body' }, h('div', { class: 'two' }, list, editor))];
}

/* ---------------- performance ---------------- */
function pagePerformance() {
  const s = ui.state.settings;
  const fps = s.fps_cap;
  const fpsOut = h('span', { class: 'val' }, fps ? `${fps} fps` : 'No cap');
  const rules = s.app_rules.map((r, i) => h('div', { class: 'row' }, h('div', { class: 'lbl' }, r.exe),
    h('div', { class: 'ctl' }, select([['pause', 'Pause'], ['mute', 'Mute'], ['keeprunning', 'Keep running']], r.action, (v) => edit((st) => { st.app_rules[i].action = v; }), `Action for ${r.exe}`),
      h('button', { class: 'icon-btn', 'aria-label': `Remove rule for ${r.exe}`, onClick: () => edit((st) => { st.app_rules.splice(i, 1); }) }, icon('x')))));
  return [header('Performance'), h('div', { class: 'body' },
    h('div', { class: 'panel' }, h('h2', {}, 'Pause automatically'),
      row('When an app is fullscreen', 'Games and videos get the whole GPU', toggle(s.pause.fullscreen, (v) => edit((st) => { st.pause.fullscreen = v; }), 'Pause on fullscreen')),
      row('Which screens pause', null, seg([['samemonitor', 'That screen'], ['allmonitors', 'All screens']], s.pause.fullscreen_scope, (v) => edit((st) => { st.pause.fullscreen_scope = v; }), 'Fullscreen scope')),
      row('On battery power', null, toggle(s.pause.on_battery, (v) => edit((st) => { st.pause.on_battery = v; }), 'Pause on battery')),
      row('When battery saver is on', null, toggle(s.pause.battery_saver, (v) => edit((st) => { st.pause.battery_saver = v; }), 'Pause with battery saver')),
      row('When a window is maximised', null, toggle(ui.state.pause_maximized, (v) => request({ op: 'set_pause_maximized', on: v }), 'Pause when maximised'))),
    h('div', { class: 'panel' }, h('div', { style: 'display:flex;align-items:center;margin-bottom:6px' }, h('h2', { style: 'margin:0 auto 0 0' }, 'App rules'),
      h('button', { class: 'btn', onClick: async () => {
        const r = await bridge.call({ op: 'pick_path', pick: 'exe' });
        if (r.kind === 'path' && r.path) {
          const exe = r.path.split(/[\\/]/).pop().toLowerCase();
          edit((st) => { if (!st.app_rules.some((x) => x.exe === exe)) st.app_rules.push({ exe, action: 'pause' }); });
        }
      } }, 'Add app…')),
    h('div', { class: 'muted', style: 'font-size:12px;margin-bottom:6px' }, 'While one of these apps runs, wallpapers do what you pick. The first match wins.'),
    rules.length ? rules : h('div', { class: 'muted' }, 'No rules yet.')),
    h('div', { class: 'panel' }, h('h2', {}, 'Quality'),
      row('Frame-rate cap', 'Lower saves power', h('input', { type: 'range', min: 0, max: 240, step: 1, value: fps, 'aria-label': 'Frame-rate cap',
        onInput: (e) => { const v = Number(e.target.value); fpsOut.textContent = v < 10 ? 'No cap' : `${v} fps`; },
        onChange: (e) => { const v = Number(e.target.value); edit((st) => { st.fps_cap = v < 10 ? 0 : v; }); } }), fpsOut),
      row('Preset', ui.state.quality_now ? `In use: ${ui.state.quality_now}` : null,
        seg([['auto', 'Auto'], ['low', 'Low'], ['medium', 'Medium'], ['high', 'High'], ['ultra', 'Ultra']], s.quality_mode === 'fixed' ? s.quality : 'auto',
          (v) => edit((st) => { if (v === 'auto') { st.quality_mode = 'auto'; } else { st.quality_mode = 'fixed'; st.quality = v; } }), 'Quality preset')),
      row('Graphics card', ui.state.gpu_in_use ? `In use: ${ui.state.gpu_in_use}` : null, select(gpuChoices(), gpuValue(s.gpu_policy), (v) => edit((st) => { st.gpu_policy = gpuPolicy(v); }), 'Graphics card'))))];
}
function gpuChoices() {
  return [['auto', 'Automatic'], ['power_saving', 'Power saving'], ['high_performance', 'High performance'],
    ...ui.state.adapters.map((a) => [`luid:${a.luid}`, a.name])];
}
function gpuValue(p) { return typeof p === 'object' && p ? `luid:${p.adapter}` : p; }
function gpuPolicy(v) { return v.startsWith('luid:') ? { adapter: Number(v.slice(5)) } : v; }

/* ---------------- settings ---------------- */
function pageSettings() {
  const s = ui.state.settings;
  const vol = h('span', { class: 'val' }, `${s.sound.volume}%`);
  const spd = h('span', { class: 'val' }, `${s.speed.toFixed(2)}×`);
  return [header('Settings'), h('div', { class: 'body' },
    h('div', { class: 'panel' }, h('h2', {}, 'Sound'),
      row('Mute wallpapers', null, toggle(s.sound.muted, (v) => edit((st) => { st.sound.muted = v; }), 'Mute')),
      row('Volume', null, h('input', { type: 'range', min: 0, max: 100, value: s.sound.volume, 'aria-label': 'Volume', disabled: s.sound.muted,
        onInput: (e) => { vol.textContent = `${e.target.value}%`; }, onChange: (e) => edit((st) => { st.sound.volume = Number(e.target.value); }) }), vol)),
    h('div', { class: 'panel' }, h('h2', {}, 'Playback'),
      row('Speed', 'For every wallpaper without its own speed', h('input', { type: 'range', min: 0.1, max: 2, step: 0.05, value: s.speed, 'aria-label': 'Speed',
        onInput: (e) => { spd.textContent = `${Number(e.target.value).toFixed(2)}×`; }, onChange: (e) => edit((st) => { st.speed = Number(e.target.value); }) }), spd)),
    h('div', { class: 'panel' }, h('h2', {}, 'General'),
      row('Start with Windows', null, toggle(s.start_with_windows, (v) => edit((st) => { st.start_with_windows = v; }), 'Start with Windows')),
      row('Keyboard shortcuts', null, toggle(s.hotkeys, (v) => edit((st) => { st.hotkeys = v; }), 'Keyboard shortcuts')),
      s.hotkeys ? ui.state.hotkeys.map((k) => row(h('span', { class: 'muted' }, k.action), null, h('span', { class: 'tag' }, k.keys))) : null,
      row('Check for updates', 'Looks for a new version at start', toggle(s.check_updates, (v) => edit((st) => { st.check_updates = v; }), 'Check for updates'),
        h('button', { class: 'btn', onClick: async () => { const r = await request({ op: 'check_updates' }); if (r.kind === 'ok') toast('Checking for updates…'); } }, 'Check now')),
      ui.state.update ? row(`Version ${ui.state.update} is available`, 'wallpaper frame restarts to finish', ui.downloads.update
        ? h('div', { class: 'progress' }, h('i', { style: `width:${ui.downloads.update.total ? 100 * ui.downloads.update.done / ui.downloads.update.total : 5}%` }))
        : h('button', { class: 'btn primary', onClick: () => { ui.downloads.update = { done: 0, total: 0 }; render(); request({ op: 'install_update' }).then((r) => { if (r.kind === 'error') { delete ui.downloads.update; render(); } }); } }, 'Install')) : null),
    h('div', { class: 'panel' }, h('h2', {}, 'Wallpaper folder'),
      h('div', { class: 'muted', style: 'font-size:12px;margin-bottom:6px' }, 'The Library shows only the wallpapers in this folder (and its subfolders). Nothing else on your PC is scanned.'),
      row(h('span', { style: 'word-break:break-all' }, ui.state.library_folder), null,
        h('button', { class: 'btn', onClick: () => request({ op: 'open_library_folder' }) }, 'Open folder'),
        h('button', { class: 'btn', onClick: async () => {
          const r = await bridge.call({ op: 'pick_path', pick: 'folder' });
          if (r.kind === 'path' && r.path) request({ op: 'set_library_folder', path: r.path });
        } }, 'Change folder…'))),
    h('div', { class: 'panel' }, h('h2', {}, 'About'),
      h('div', {}, h('b', {}, 'wallpaper frame'), ` — version ${ui.version}`),
      h('div', { class: 'muted', style: 'font-size:13px;margin-top:4px' }, 'Animated wallpapers for Windows.')))];
}

/* ---------------- workshop & online ---------------- */
function remoteGrid(page, button) {
  if (!page) return h('div', { class: 'empty' }, h('b', {}, 'Search to begin'));
  if (!page.items.length) return h('div', { class: 'empty' }, h('b', {}, 'No results'));
  return h('div', { class: 'grid' }, page.items.map((r) => h('div', { class: 'card', tabindex: '0' },
    h('div', { class: 'thumb' }, r.preview_url ? h('img', { src: r.preview_url, alt: '', loading: 'lazy', referrerpolicy: 'no-referrer' }) : h('span', { class: 'glyph' }, r.kind || r.source)),
    h('div', { class: 'info' }, h('div', { class: 'title', title: r.title }, r.title),
      h('div', { class: 'meta' }, h('span', {}, r.author || r.source), h('span', {}, r.size_bytes ? fmtBytes(r.size_bytes) : '')),
      h('div', { style: 'margin-top:8px' }, button(r))))));
}
function pager(box, kind) {
  const q = box.query;
  const go = (n) => { q.page = n; search(kind); };
  return h('div', { style: 'display:flex;gap:8px;justify-content:center;margin-top:16px' },
    h('button', { class: 'btn', disabled: q.page <= 1, onClick: () => go(q.page - 1) }, 'Previous'),
    h('span', { class: 'muted', style: 'align-self:center' }, `Page ${q.page}`),
    h('button', { class: 'btn', disabled: !(box.page && box.page.more), onClick: () => go(q.page + 1) }, 'Next'));
}
async function search(kind) {
  const box = ui[kind];
  box.busy = true; render();
  const res = await request({ op: kind === 'workshop' ? 'workshop_search' : 'online_search', query: box.query });
  if (res.kind !== 'ok') box.busy = false;
  render();
}
function searchBar(kind, extra) {
  const box = ui[kind];
  return h('form', { style: 'display:flex;gap:8px', onSubmit: (e) => { e.preventDefault(); box.query.page = 1; search(kind); } },
    extra, h('input', { type: 'search', class: 'search', placeholder: 'Search', 'aria-label': 'Search', 'data-key': `${kind}-search`, value: box.query.text, onInput: (e) => { box.query.text = e.target.value; } }),
    h('button', { class: 'btn primary', type: 'submit' }, box.busy ? 'Searching…' : 'Search'));
}
/** Why the Workshop has nothing, and what to do about it; null when all is well. */
const STEAM_REASONS = {
  no_steam: ['Steam isn\'t installed', 'Workshop wallpapers come through Steam.', 'Get Steam'],
  no_wallpaper_engine: ['Wallpaper Engine isn\'t installed on this PC',
    'Steam only downloads Workshop wallpapers for people who own Wallpaper Engine, and scene wallpapers also need its files. Your own videos, images, GIFs, web pages, Live2D models and free online wallpapers still work.',
    'Wallpaper Engine on Steam'],
};
function steamPanel(installedView) {
  const st = ui.state.steam;
  const r = STEAM_REASONS[st];
  if (r) {
    return h('div', { class: 'panel', role: 'status', 'data-key': `steam-${st}` }, h('h2', {}, r[0]), h('div', { class: 'muted', style: 'margin-bottom:10px' }, r[1]),
      h('button', { class: 'btn primary', onClick: () => request({ op: 'open_steam_store' }) }, r[2]));
  }
  if (installedView && st === 'no_items') {
    return h('div', { class: 'panel', role: 'status', 'data-key': 'steam-no_items' }, h('h2', {}, 'No Workshop wallpapers yet'),
      h('div', { class: 'muted' }, 'Subscribe to one in Browse and Steam will download it here.'));
  }
  return null;
}
function subscribe(id) {
  const r = STEAM_REASONS[ui.state.steam];
  if (r) { toast(`${r[0]}. ${r[1]}`, 'warning'); return; }
  request({ op: 'workshop_subscribe', id });
}
function pageWorkshop() {
  const box = ui.workshop;
  const sort = select([['trend', 'Trending'], ['recent', 'Newest'], ['top', 'Most popular'], ['subscribed', 'Most subscribed']], box.query.sort, (v) => { box.query.sort = v; }, 'Sort');
  const views = seg([['installed', 'Installed'], ['browse', 'Browse']], box.view, (v) => { box.view = v; render(); }, 'Workshop view');
  if (box.view === 'installed') return pageInstalled(views);
  return [header('Workshop', views, searchBar('workshop', sort)), h('div', { class: 'body' },
    steamPanel(false),
    h('div', { class: 'muted', style: 'margin-bottom:12px' }, 'Wallpapers you subscribe to in Steam show up under Installed (they need Wallpaper Engine on Steam).'),
    remoteGrid(box.page, (r) => r.installed
      ? h('button', { class: 'btn', onClick: () => request({ op: 'workshop_unsubscribe', id: r.id }) }, 'Unsubscribe')
      : h('button', { class: 'btn primary', onClick: () => subscribe(r.id) }, 'Subscribe')),
    box.page ? pager(box, 'workshop') : null)];
}
/** Installed Workshop wallpapers: Steam keeps them up to date; copies of them go into the Library. */
function pageInstalled(views) {
  const box = ui.workshop;
  const all = (ui.state.workshop || []).slice().sort((a, b) => a.title.localeCompare(b.title, undefined, { sensitivity: 'base', numeric: true }));
  const nCopied = all.filter((i) => i.copied).length;
  const items = all.filter((i) => box.filter === 'all' || (box.filter === 'copied') === i.copied);
  const chosen = new Set([...box.chosen].filter((id) => all.some((i) => i.id === id)));
  box.chosen = chosen;
  const pick = (id, on) => { if (on) chosen.add(id); else chosen.delete(id); render(); };
  const cards = items.map((item) => h('div', { class: 'card', role: 'button', tabindex: '0', 'aria-selected': String(ui.selected === item.id), 'aria-label': item.title,
    onClick: () => { ui.selected = item.id; render(); },
    onKeydown: (e) => { if (e.key === 'Enter' || e.key === ' ') { e.preventDefault(); ui.selected = item.id; render(); } } },
  thumb(item),
  h('label', { class: 'pick', onClick: (e) => e.stopPropagation() },
    h('input', { type: 'checkbox', checked: chosen.has(item.id), 'aria-label': `Choose ${item.title}`, onChange: (e) => pick(item.id, e.target.checked) })),
  h('div', { class: 'info' }, h('div', { class: 'title', title: item.title }, item.title),
    h('div', { class: 'meta' }, h('span', { class: 'kind' }, KIND_LABEL[item.kind] || item.kind), h('span', {}, fmtBytes(item.size_bytes)),
      item.copied ? h('span', { class: 'tag copied' }, 'Copied') : null),
    h('div', { style: 'margin-top:8px' }, h('button', { class: 'btn primary', onClick: (e) => { e.stopPropagation(); request({ op: 'set_wallpaper', id: item.id, monitor: null }); } }, 'Set as wallpaper')))));
  const sel = items.find((i) => i.id === ui.selected);
  const panel = steamPanel(true);
  const left = uncopied();
  const tools = all.length ? h('div', { class: 'toolbar', style: 'padding:0 0 12px' },
    seg([['all', `All (${all.length})`], ['copied', `Copied (${nCopied})`], ['not', `Not copied (${all.length - nCopied})`]], box.filter, (v) => { box.filter = v; render(); }, 'Show'),
    h('button', { class: 'btn ghost', disabled: !items.length, onClick: () => { items.forEach((i) => chosen.add(i.id)); render(); } }, 'Select all'),
    h('button', { class: 'btn ghost', disabled: !chosen.size, onClick: () => { chosen.clear(); render(); } }, 'Select none'),
    h('button', { class: 'btn', 'data-key': 'copy-selected', disabled: !chosen.size || !!ui.copy, onClick: () => { const ids = [...chosen]; chosen.clear(); copyWorkshop(ids); } }, `Copy selected (${chosen.size})`),
    h('button', { class: 'btn primary', 'data-key': 'copy-all', disabled: !left.length || !!ui.copy, onClick: () => copyWorkshop(left.map((i) => i.id)) }, `Copy all (${left.length})`)) : null;
  const body = h('div', { class: 'body' }, panel,
    all.length ? h('div', { class: 'muted', style: 'margin-bottom:12px' }, `${all.length} installed from the Steam Workshop. Copy them into your library to keep them without Wallpaper Engine. Subscribe or unsubscribe under Browse.`) : null,
    tools, copyProgress(),
    cards.length ? h('div', { class: 'grid' }, cards)
      : all.length ? h('div', { class: 'empty' }, h('b', {}, 'Nothing here'), box.filter === 'copied' ? 'None of these are copied yet.' : 'Every Workshop wallpaper is copied.')
        : (panel ? null : h('div', { class: 'empty' }, h('b', {}, 'No Workshop wallpapers installed'), 'Subscribe to wallpapers under Browse; Steam downloads them here.')));
  return [header('Workshop', views), h('div', { class: 'split' }, body, sel ? details(sel) : null)];
}
/* copying Workshop wallpapers into the wallpaper folder */
const uncopied = () => (ui.state.workshop || []).filter((i) => !i.copied && !i.copy_deleted);
function copyWorkshop(ids) {
  if (!ids.length || ui.copy) return;
  ui.copy = { done: 0, total: ids.length }; render();
  request({ op: 'workshop_copy', ids }).then((r) => { if (r.kind === 'error') { ui.copy = null; render(); } });
}
function copyProgress() {
  return ui.copy ? h('div', { class: 'copybar', role: 'status', 'data-key': 'copy-progress' }, `Copying ${Math.min(ui.copy.done + 1, ui.copy.total)} of ${ui.copy.total}…`,
    h('div', { class: 'progress' }, h('i', { style: `width:${ui.copy.total ? 100 * ui.copy.done / ui.copy.total : 5}%` }))) : null;
}
/** Ids the user waved the copy banner away for; it comes back only for new ones. */
const BANNER_KEY = 'wf.copyBannerHidden';
let bannerMemory = [];
const bannerHidden = () => { try { return new Set(JSON.parse(localStorage.getItem(BANNER_KEY) || '[]')); } catch { return new Set(bannerMemory); } };
/** Library: Wallpaper Engine wallpapers that aren't in the wallpaper folder yet. */
function copyBanner() {
  if (ui.copy) return h('div', { class: 'banner' }, copyProgress());
  const left = uncopied();
  const hidden = bannerHidden();
  if (!left.length || left.every((i) => hidden.has(i.id))) return null;
  const dismiss = () => {
    bannerMemory = left.map((i) => i.id);
    try { localStorage.setItem(BANNER_KEY, JSON.stringify(bannerMemory)); } catch { /* storage off: hidden for this session */ }
    render();
  };
  return h('div', { class: 'banner', 'data-key': 'copy-banner' },
    h('span', {}, `Wallpaper Engine has ${left.length} wallpaper${left.length === 1 ? '' : 's'} not in your library`),
    h('button', { class: 'btn primary', onClick: () => copyWorkshop(left.map((i) => i.id)) }, 'Copy all'),
    h('button', { class: 'btn', onClick: () => { ui.page = 'workshop'; ui.workshop.view = 'installed'; ui.workshop.filter = 'not'; render(); } }, 'Choose…'),
    h('button', { class: 'btn icon close', title: 'Hide', 'aria-label': 'Hide this message', onClick: dismiss }, '×'));
}
function pageOnline() {
  const box = ui.online;
  const src = select([['wallhaven', 'Wallhaven'], ['nasa', 'NASA'], ['wikimedia', 'Wikimedia Commons']], box.query.source, (v) => { box.query.source = v; }, 'Source');
  return [header('Online', searchBar('online', src)), h('div', { class: 'body' },
    h('div', { class: 'muted', style: 'margin-bottom:12px' }, 'Free wallpapers from public sources. Downloads go into the Downloads folder inside your wallpaper folder.'),
    remoteGrid(box.page, (r) => {
      const key = `${r.source}:${r.id}`;
      const d = ui.downloads[key];
      if (r.installed) return h('span', { class: 'tag' }, 'In library');
      if (d) return h('div', {}, h('div', { class: 'progress' }, h('i', { style: `width:${d.total ? 100 * d.done / d.total : 5}%` })),
        h('button', { class: 'btn ghost', onClick: () => request({ op: 'cancel_download', key }) }, 'Cancel'));
      return h('button', { class: 'btn primary', onClick: () => { ui.downloads[key] = { done: 0, total: 0 }; render(); request({ op: 'online_download', source: r.source, id: r.id }).then((res) => { if (res.kind === 'error') { delete ui.downloads[key]; render(); } }); } }, 'Download');
    }),
    box.page ? pager(box, 'online') : null)];
}

/* ---------------- pushes from the app ---------------- */
bridge.on('state_changed', (e) => { ui.state = e.state; render(); });
bridge.on('theme', (e) => applyTheme(e.theme));
// Scans run on their own and stay quiet; only skipped items are worth a word.
bridge.on('scan_finished', (e) => { if (e.warnings.length) toast(`${e.warnings.length} items were skipped.`, 'warning'); });
bridge.on('workshop_copy_progress', (e) => {
  const item = e.copied && ui.state && (ui.state.workshop || []).find((i) => i.id === e.copied);
  if (item) { item.copied = true; item.copy_deleted = false; }
  ui.copy = e.done >= e.total ? null : { done: e.done, total: e.total };
  render();
});
bridge.on('notice', (e) => toast(e.text, e.level));
bridge.on('update_available', (e) => toast(`Update available: version ${e.version}. Install it from Settings.`));
bridge.on('workshop_results', (e) => { ui.workshop.page = e.page; ui.workshop.busy = false; render(); });
bridge.on('online_results', (e) => { ui.online.page = e.page; ui.online.busy = false; render(); });
bridge.on('download_progress', (e) => { ui.downloads[e.key] = { done: e.done, total: e.total }; if (ui.page === 'online' || e.key === 'update') render(); });
bridge.on('download_finished', (e) => {
  delete ui.downloads[e.key];
  const what = e.key === 'update' ? 'Update downloaded; restarting…' : 'Downloaded to your wallpaper folder.';
  toast(e.error ? `Download failed: ${e.error}` : what, e.error ? 'error' : 'info');
  render();
});

/* ---------------- start ---------------- */
document.addEventListener('keydown', (e) => {
  if (e.ctrlKey && e.key.toLowerCase() === 'f' && ui.page === 'library') { e.preventDefault(); const s = document.querySelector('[data-key="lib-search"]'); if (s) s.focus(); }
  if (e.key === 'Escape' && ui.selected && !document.querySelector('dialog[open]')) { ui.selected = null; render(); }
});
// Files dropped anywhere on the window are copied into the wallpaper folder.
document.addEventListener('dragover', (e) => { e.preventDefault(); if (e.dataTransfer) e.dataTransfer.dropEffect = 'copy'; });
document.addEventListener('drop', (e) => {
  e.preventDefault();
  const files = e.dataTransfer ? [...e.dataTransfer.files] : [];
  if (!files.length) return;
  ui.page = 'library'; render();
  bridge.callWithFiles({ op: 'add_wallpapers' }, files).then((r) => { if (r.kind === 'error') toast(r.message, 'error'); });
});
document.addEventListener('contextmenu', (e) => { if (!e.target.closest('input, textarea')) e.preventDefault(); });
(async () => {
  render();
  const hello = await bridge.call({ op: 'ready' });
  if (hello.kind === 'welcome') { ui.version = hello.version; applyTheme(hello.theme); }
  await request({ op: 'get_state' });
  window.wfReady = true;
})();
