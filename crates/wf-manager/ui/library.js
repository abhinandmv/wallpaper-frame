// Library page and the wallpaper details panel (also used by Discover).
'use strict';

function filteredItems() {
  const { text, kind, sort, favs } = ui.filter;
  const q = text.trim().toLowerCase();
  const favSet = new Set(ui.state.favourites);
  const name = (a, b) => a.title.localeCompare(b.title, undefined, { sensitivity: 'base', numeric: true });
  const by = {
    title: name,
    kind: (a, b) => a.kind.localeCompare(b.kind) || name(a, b),
    size: (a, b) => b.size_bytes - a.size_bytes,
    favourite: (a, b) => Number(favSet.has(b.id)) - Number(favSet.has(a.id)) || name(a, b),
  }[sort];
  return ui.state.items.filter((i) =>
    (kind === 'all' || i.kind === kind) &&
    (!favs || favSet.has(i.id)) &&
    (!q || i.title.toLowerCase().includes(q) || i.tags.some((t) => t.toLowerCase().includes(q)))).sort(by);
}
/** "On Display 1", "On every monitor"; null when it isn't on screen. */
function whereShown(id) {
  const on = ui.state.monitors.filter((m) => ui.state.shown[m.id] === id);
  if (!on.length) return null;
  if (ui.state.monitors.length === 1) return 'On screen';
  return on.length === ui.state.monitors.length ? 'On every monitor' : `On ${on.map((m) => m.name).join(', ')}`;
}
function openDetails(id) { ui.selected = ui.selected === id ? null : id; ui.armed = null; render(); }
function closeDetails() {
  const { selected } = ui;
  openDetails(selected);
  const card = document.querySelector(`main [data-key="open-${CSS.escape(selected)}"]`);
  if (card) card.focus({ preventScroll: true });
}
const favButton = (item) => h('button', { type: 'button', class: 'fav', 'aria-pressed': String(ui.state.favourites.includes(item.id)), 'aria-label': `Favourite ${item.title}`, title: 'Favourite', onClick: () => toggleFavourite(item) }, icon('star'));
const toggleFavourite = (item) => request({ op: 'set_favourite', id: item.id, on: !ui.state.favourites.includes(item.id) });
/** The card's picture as a button that opens the details. */
const openButton = (item, ...kids) => h('button', { type: 'button', class: 'o', 'data-key': `open-${item.id}`, 'aria-label': `${item.title}, ${about(item)}`, 'aria-expanded': String(ui.selected === item.id), onClick: () => openDetails(item.id) }, kids);
const KINDS = [['all', 'All'], ['video', 'Video'], ['image', 'Image'], ['gif', 'GIF'], ['web', 'Web'], ['application', 'App'], ['scene', 'Scene'], ['live2d', 'Live2D']];
const SORTS = [['title', 'Name'], ['kind', 'Type'], ['size', 'Size'], ['favourite', 'Favourites first']];

function pageLibrary() {
  const f = ui.filter;
  const { items } = ui.state;
  const list = filteredItems();
  const cards = list.map((item) => {
    const where = whereShown(item.id);
    return h('div', { class: `pic${ui.selected === item.id ? ' on' : ''}` }, art(item), openButton(item, caption(item)),
      where ? h('span', { class: 'pill' }, where) : null, favButton(item));
  });
  const wall = cards.length ? h('div', { class: 'wall' }, cards)
    : items.length ? empty('Nothing matches', 'Try another word or type.')
      : empty('Your library is empty', 'Add videos, pictures, GIFs, web pages or .zip and .7z files, or drop them on this window. They are copied into your wallpaper folder.',
        btn('Find free pictures', () => { ui.discover = 'online'; go('discover'); }));
  const sel = byId(ui.selected);
  return [wrap(
    head('Library', btn([icon('plus'), 'Add wallpapers'], () => request({ op: 'add_wallpapers' }), 'p', { 'data-key': 'add-wallpapers' })),
    h('div', { class: 'tools' },
      h('input', { type: 'search', placeholder: 'Search name or tag', 'aria-label': 'Search wallpapers', 'data-key': 'lib-search', value: f.text, onInput: (e) => { f.text = e.target.value; render(); } }),
      seg(KINDS, f.kind, (v) => { f.kind = v; render(); }, 'Type'),
      btn([icon('star'), 'Favourites'], () => { f.favs = !f.favs; render(); }, '', { 'aria-pressed': String(f.favs) }),
      h('span', { class: 'sp m', role: 'status', title: ui.state.library_folder }, `${list.length} of ${items.length}`),
      select(SORTS, f.sort, (v) => { f.sort = v; render(); }, 'Sort by')),
    copyBanner(),
    h('div', { class: sel ? 'two' : '' }, wall, sel ? details(sel) : null))];
}

function details(item) {
  const fav = ui.state.favourites.includes(item.id);
  const facts = [['Type', kindOf(item)], ['Size', fmtBytes(item.size_bytes)], ['Rating', item.rating], ['Workshop', item.workshop_id], ['Folder', item.folder]].filter(([, v]) => v);
  const several = ui.state.monitors.length > 1;
  const armed = ui.armed === item.id;
  return h('aside', { class: 'det', 'aria-label': `Details of ${item.title}`, 'data-scroll': `det-${item.id}` },
    h('div', { class: 'top' }, art(item), h('button', { type: 'button', class: 'fav', 'aria-label': 'Close details', title: 'Close details', onClick: closeDetails }, icon('x'))),
    h('div', { class: 'in' },
      h('h2', {}, item.title),
      h('p', { class: 'm' }, whereShown(item.id)),
      h('div', { class: 'acts' },
        btn(several && !shared() ? 'Set on all monitors' : 'Set as wallpaper', () => setWallpaper(item.id), 'p'),
        several && !shared() ? ui.state.monitors.map((m) => btn(m.name, () => setWallpaper(item.id, m), '', { 'aria-label': `Set on ${monitorName(m.id)}`, title: `Set on ${monitorName(m.id)}` })) : null),
      speedEditor(item),
      item.properties.length ? propsEditor(item) : null,
      h('dl', { class: 'facts' }, facts.map(([k, v]) => [h('dt', {}, k), h('dd', {}, v)])),
      item.tags.length ? h('div', { class: 'tags' }, item.tags.map((t) => h('span', { class: 'tag' }, t))) : null,
      h('div', { class: 'acts' },
        btn([icon('star'), 'Favourite'], () => toggleFavourite(item), '', { 'aria-pressed': String(fav) }),
        btn('Open folder', () => request({ op: 'open_folder', id: item.id })),
        item.deletable ? btn(armed ? 'Move to Recycle Bin?' : 'Delete', () => {
          if (!armed) { ui.armed = item.id; render(); return; }
          Object.assign(ui, { selected: null, armed: null });
          request({ op: 'delete_item', id: item.id });
        }, armed ? 'p' : '', { 'data-key': 'delete-item' }) : null)));
}

/* per-wallpaper speed (the global speed lives in Settings) */
const ANIMATED = ['video', 'gif', 'web', 'scene', 'live2d'];
function speedEditor(item) {
  if (item.kind === 'application') return h('p', { class: 'm' }, 'Programs run at their own speed.');
  if (!ANIMATED.includes(item.kind)) return null;
  const global = ui.state.settings.speed;
  const own = item.speed !== null && item.speed !== undefined;
  return h('section', { 'aria-label': 'Speed', 'data-key': 'speed-editor' },
    row('Speed', own ? 'Only this wallpaper' : 'Same as all wallpapers', slider('Speed of this wallpaper', { min: 0.1, max: 2, step: 0.05, value: own ? item.speed : global }, speedText,
      (speed) => request({ op: 'set_speed', id: item.id, speed })),
    own ? btn('Use global speed', () => request({ op: 'set_speed', id: item.id, speed: null }), 'g') : null));
}

/* user properties */
function propsEditor(item) {
  const send = (key, value) => {
    const p = item.properties.find((x) => x.key === key);
    if (p) p.value = value;
    request({ op: 'set_property', id: item.id, key, value });
  };
  const rows = item.properties.map((p) => {
    const name = p.label || p.key;
    const label = p.label ? (p.full_label ? h('span', { title: p.full_label }, p.label) : p.label) : (p.control === 'text' || p.control === 'group' ? '' : p.key);
    switch (p.control) {
      case 'bool': case 'checkbox':
        return row(label, null, toggle(!!p.value, (v) => send(p.key, v), name));
      case 'slider':
        return row(label, null, slider(name, { min: p.min ?? 0, max: p.max ?? 1, step: p.step ?? 0.01, value: p.value }, (v) => v.toFixed(p.step && p.step >= 1 ? 0 : 2), (v) => send(p.key, v)));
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
        const shown = h('span', { class: 'path m', title: p.value || null }, p.value || 'None');
        return row(label, null, shown, btn('Browse…', async () => {
          const r = await bridge.call({ op: 'pick_path', pick: p.control === 'file' ? 'file' : 'folder' });
          if (r.kind === 'path' && r.path) { shown.textContent = r.path; send(p.key, r.path); }
        }, '', { 'aria-label': `Browse for ${name}` }));
      }
      case 'text': case 'group':
        return label ? h('div', { class: 'row heading' }, label) : null;
      default:
        return row(label, `Unsupported control: ${p.control}`);
    }
  });
  return h('section', { 'aria-label': 'Wallpaper settings' },
    h('div', { class: 'sechead' }, h('h3', {}, 'Options'), btn('Reset', () => request({ op: 'reset_properties', id: item.id }), 'g', { 'aria-label': 'Reset options' })), rows);
}

/* copying Workshop wallpapers into the wallpaper folder */
const uncopied = () => (ui.state.workshop || []).filter((i) => !i.copied && !i.copy_deleted);
function copyWorkshop(ids) {
  if (!ids.length || ui.copy) return;
  ui.copy = { done: 0, total: ids.length }; render();
  request({ op: 'workshop_copy', ids }).then((r) => { if (r.kind === 'error') { ui.copy = null; render(); } });
}
function copyProgress() {
  return ui.copy ? h('div', { class: 'copybar', role: 'status', 'data-key': 'copy-progress' }, `Copying ${Math.min(ui.copy.done + 1, ui.copy.total)} of ${ui.copy.total}…`, progress(ui.copy, 'Copying')) : null;
}
/** Ids the user waved the copy banner away for; it comes back only for new ones. */
const BANNER_KEY = 'wf.copyBannerHidden';
let bannerMemory = [];
const bannerHidden = () => { try { return new Set(JSON.parse(localStorage.getItem(BANNER_KEY) || '[]')); } catch { return new Set(bannerMemory); } };
/** Library: Wallpaper Engine wallpapers that aren't in the wallpaper folder yet. */
function copyBanner() {
  if (ui.copy) return h('div', { class: 'note' }, copyProgress());
  const left = uncopied();
  const hidden = bannerHidden();
  if (!left.length || left.every((i) => hidden.has(i.id))) return null;
  const dismiss = () => {
    bannerMemory = left.map((i) => i.id);
    try { localStorage.setItem(BANNER_KEY, JSON.stringify(bannerMemory)); } catch { /* storage off: hidden for this session */ }
    render();
  };
  return h('div', { class: 'note', 'data-key': 'copy-banner' },
    h('p', {}, `Wallpaper Engine has ${count(left.length)} not in your library`),
    btn('Copy all', () => copyWorkshop(left.map((i) => i.id)), 'p'),
    btn('Choose…', () => { ui.discover = 'installed'; ui.workshop.filter = 'not'; go('discover'); }),
    iconBtn('x', 'Hide this message', dismiss, { class: 'b g ic close' }));
}
