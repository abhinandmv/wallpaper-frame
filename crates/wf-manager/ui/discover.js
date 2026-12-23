// Discover page: free pictures, the Steam Workshop, and what Steam has installed.
'use strict';

const VIEWS = [['online', 'Free pictures'], ['browse', 'Steam Workshop'], ['installed', 'Installed from Steam']];
const SOURCES = [['wallhaven', 'Wallhaven'], ['nasa', 'NASA'], ['wikimedia', 'Wikimedia Commons']];
const WORKSHOP_SORTS = [['trend', 'Trending'], ['recent', 'Newest'], ['top', 'Most popular'], ['subscribed', 'Most subscribed']];

function pageDiscover() {
  const view = { online: viewOnline, browse: viewBrowse, installed: viewInstalled }[ui.discover];
  return [wrap(head('Discover', seg(VIEWS, ui.discover, (v) => { ui.discover = v; ui.selected = null; render(); }, 'Where to look')), view())];
}

/* searching (kind: 'workshop' or 'online') */
async function search(kind, page) {
  const box = ui[kind];
  box.query.page = page;
  box.busy = true; render();
  const res = await request({ op: kind === 'workshop' ? 'workshop_search' : 'online_search', query: box.query });
  if (res.kind !== 'ok') { box.busy = false; render(); }
}
function searchBar(kind, what, ...extra) {
  const box = ui[kind];
  return h('form', { class: 'tools', role: 'search', onSubmit: (e) => { e.preventDefault(); search(kind, 1); } },
    h('input', { type: 'search', placeholder: `Search ${what}`, 'aria-label': `Search ${what}`, 'data-key': `${kind}-search`, value: box.query.text, onInput: (e) => { box.query.text = e.target.value; } }),
    btn(box.busy ? 'Searching…' : 'Search', null, 'p', { type: 'submit', 'data-key': `${kind}-go` }), extra);
}
function remoteWall(kind, button, start) {
  const { page, busy, query } = ui[kind];
  if (!page) return busy ? empty('Searching…') : empty(...start);
  if (!page.items.length) return empty('No results', 'Try another word.');
  return [
    h('div', { class: 'wall' }, page.items.map((r) => h('div', { class: 'card' },
      h('div', { class: 'art' }, r.preview_url ? h('img', { src: r.preview_url, alt: '', loading: 'lazy', referrerpolicy: 'no-referrer' }) : h('span', { class: 'glyph' }, KIND_LABEL[r.kind] || r.source)),
      h('div', { class: 'in' }, h('b', { class: 'title', title: r.title }, r.title),
        h('small', {}, [r.author || KIND_LABEL[r.kind] || r.source, fmtBytes(r.size_bytes)].filter(Boolean).join(', ')), button(r))))),
    h('div', { class: 'pager' },
      btn('Previous', () => search(kind, query.page - 1), '', { disabled: query.page <= 1 || busy }),
      h('span', { class: 'm', role: 'status' }, `Page ${query.page}`),
      btn('Next', () => search(kind, query.page + 1), '', { disabled: !page.more || busy })),
  ];
}

/* free pictures */
function viewOnline() {
  const { query } = ui.online;
  return [
    searchBar('online', 'free pictures',
      seg(SOURCES, query.source, (v) => { query.source = v; if (ui.online.page) search('online', 1); else render(); }, 'Source'),
      h('span', { class: 'sp m' }, 'Saved to Downloads in your wallpaper folder.')),
    remoteWall('online', downloadButton, ['Find a free picture', 'Search for something, or see what each source has picked out.', btn('Show popular pictures', () => search('online', 1), 'p')]),
  ];
}
function downloadButton(r) {
  const key = `${r.source}:${r.id}`;
  const d = ui.downloads[key];
  const got = ui.downloaded[key];
  if (d) return [progress(d, `Downloading ${r.title}`), btn('Cancel', () => request({ op: 'cancel_download', key }), 'g', { 'aria-label': `Cancel ${r.title}` })];
  if (got && byId(got)) return btn('Set as wallpaper', () => setWallpaper(got), '', { 'aria-label': `Set ${r.title} as wallpaper` });
  if (got || r.installed) return h('span', { class: 'tag done' }, icon('check'), 'In library');
  return btn('Download', () => {
    ui.downloads[key] = { done: 0, total: 0 }; render();
    request({ op: 'online_download', source: r.source, id: r.id }).then((res) => { if (res.kind === 'error') { delete ui.downloads[key]; render(); } });
  }, 'p', { 'aria-label': `Download ${r.title}` });
}

/** Why the Workshop has nothing, and what to do about it. */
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
    return h('div', { class: 'note', role: 'status', 'data-key': `steam-${st}` }, h('div', { class: 'grow' }, h('h3', {}, r[0]), h('p', { class: 'm' }, r[1])),
      btn(r[2], () => request({ op: 'open_steam_store' }), 'p'));
  }
  if (installedView && st === 'no_items') {
    return h('div', { class: 'note', role: 'status', 'data-key': 'steam-no_items' }, h('div', { class: 'grow' }, h('h3', {}, 'No Workshop wallpapers yet'),
      h('p', { class: 'm' }, 'Subscribe to one under Steam Workshop and Steam will download it here.')));
  }
  return null;
}
function subscribe(id) {
  const r = STEAM_REASONS[ui.state.steam];
  if (r) { toast(`${r[0]}. ${r[1]}`, 'warning'); return; }
  request({ op: 'workshop_subscribe', id });
}
function viewBrowse() {
  const { query } = ui.workshop;
  return [
    steamPanel(false),
    searchBar('workshop', 'the Workshop',
      select(WORKSHOP_SORTS, query.sort, (v) => { query.sort = v; if (ui.workshop.page) search('workshop', 1); }, 'Sort by'),
      h('span', { class: 'sp m' }, 'Steam downloads what you subscribe to. Needs Wallpaper Engine.')),
    remoteWall('workshop', (r) => (r.installed
      ? btn('Unsubscribe', () => request({ op: 'workshop_unsubscribe', id: r.id }), '', { 'aria-label': `Unsubscribe from ${r.title}` })
      : btn('Subscribe', () => subscribe(r.id), 'p', { 'aria-label': `Subscribe to ${r.title}` })),
    ['Browse the Steam Workshop', 'Search for something, or see what is popular this week.', btn('Show trending wallpapers', () => search('workshop', 1), 'p')]),
  ];
}

/** Installed Workshop wallpapers: Steam keeps them up to date; copies of them go into the Library. */
function viewInstalled() {
  const box = ui.workshop;
  const all = (ui.state.workshop || []).slice().sort((a, b) => a.title.localeCompare(b.title, undefined, { sensitivity: 'base', numeric: true }));
  const nCopied = all.filter((i) => i.copied).length;
  const items = all.filter((i) => box.filter === 'all' || (box.filter === 'copied') === i.copied);
  const chosen = box.chosen = new Set([...box.chosen].filter((id) => all.some((i) => i.id === id)));
  const pick = (id, on) => { if (on) chosen.add(id); else chosen.delete(id); render(); };
  if (!all.length) return steamPanel(true) || empty('No Workshop wallpapers installed', 'Subscribe to wallpapers under Steam Workshop; Steam downloads them here.');
  const cards = items.map((item) => h('div', { class: `card${ui.selected === item.id ? ' on' : ''}` },
    h('div', { class: 'top' }, art(item), openButton(item),
      item.copied ? h('span', { class: 'pill' }, 'Copied') : null,
      h('label', { class: 'pick' }, h('input', { type: 'checkbox', checked: chosen.has(item.id), 'aria-label': `Choose ${item.title}`, onChange: (e) => pick(item.id, e.target.checked) }))),
    h('div', { class: 'in' }, h('b', { class: 'title', title: item.title }, item.title), h('small', {}, [about(item), whereShown(item.id)].filter(Boolean).join(', ')),
      btn('Set as wallpaper', () => setWallpaper(item.id), '', { 'aria-label': `Set ${item.title} as wallpaper` }))));
  const left = uncopied();
  const sel = items.find((i) => i.id === ui.selected);
  return [
    steamPanel(true),
    h('div', { class: 'tools' },
      seg([['all', `All (${all.length})`], ['copied', `Copied (${nCopied})`], ['not', `Not copied (${all.length - nCopied})`]], box.filter, (v) => { box.filter = v; render(); }, 'Show'),
      btn('Select all', () => { items.forEach((i) => chosen.add(i.id)); render(); }, 'g', { disabled: !items.length }),
      btn('Select none', () => { chosen.clear(); render(); }, 'g', { disabled: !chosen.size }),
      h('span', { class: 'sp' }),
      btn(`Copy selected (${chosen.size})`, () => { const ids = [...chosen]; chosen.clear(); copyWorkshop(ids); }, '', { 'data-key': 'copy-selected', disabled: !chosen.size || !!ui.copy }),
      btn(`Copy all (${left.length})`, () => copyWorkshop(left.map((i) => i.id)), 'p', { 'data-key': 'copy-all', disabled: !left.length || !!ui.copy })),
    h('p', { class: 'm lead' }, 'Copy these into your library to keep them even without Wallpaper Engine.'),
    ui.copy ? h('div', { class: 'note' }, copyProgress()) : null,
    h('div', { class: sel ? 'two' : '' },
      cards.length ? h('div', { class: 'wall' }, cards) : empty('Nothing here', box.filter === 'copied' ? 'None of these are copied yet.' : 'Every Workshop wallpaper is copied.'),
      sel ? details(sel) : null),
  ];
}
