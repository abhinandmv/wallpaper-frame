// Playlists page: one card per playlist.
'use strict';

/** Shows `text` with an Undo button after `change` took something away. */
function removed(text, change, undo) { edit(change); toast(text, 'info', () => edit(undo)); }

function pagePlaylists() {
  const { playlists } = ui.state.settings;
  const add = () => {
    let n = 1; while (playlists.some((p) => p.name.toLowerCase() === `playlist ${n}`)) n += 1;
    edit((st) => { st.playlists.unshift({ name: `Playlist ${n}`, items: [], interval_secs: 300, shuffle: false }); });
  };
  return [wrap(head('Playlists', btn([icon('plus'), 'New playlist'], add, 'p')),
    playlists.length ? playlists.map(playlistCard) : empty('No playlists yet', 'A playlist changes your wallpaper on a timer.'))];
}
function playlistCard(p, idx) {
  const list = (st) => st.playlists[idx];
  const move = (from, to) => edit((st) => { const it = list(st).items; it.splice(to, 0, ...it.splice(from, 1)); });
  const rename = (e) => {
    const old = p.name, name = e.target.value.trim();
    if (name === old) return;
    const taken = ui.state.settings.playlists.some((x) => x !== p && x.name.toLowerCase() === name.toLowerCase());
    if (!name || taken) { if (taken) toast(`There is already a playlist called ${name}.`, 'warning'); e.target.value = old; return; }
    edit((st) => { list(st).name = name; Object.values(st.screens).forEach((sc) => { if (sc.playlist === old) sc.playlist = name; }); });
  };
  const remove = () => {
    const users = Object.entries(ui.state.settings.screens).filter(([, sc]) => sc.playlist === p.name).map(([id]) => id);
    removed(`Deleted ${p.name}`, (st) => { st.playlists.splice(idx, 1); users.forEach((id) => { delete st.screens[id].playlist; }); }, (st) => {
      if (st.playlists.some((x) => x.name === p.name)) return;
      st.playlists.splice(idx, 0, p);
      users.forEach((id) => { const sc = screenOf(st, id); if (!sc.playlist) sc.playlist = p.name; });
    });
  };
  const frame = (id, i) => {
    const it = byId(id);
    const title = it ? it.title : id.split(/[\\/]/).pop();
    return h('li', { class: 'fr' }, art(it, 'Missing'), h('div', { class: 'r' }, h('span', { title }, title),
      iconBtn('left', `Move ${title} earlier`, () => move(i, i - 1), { disabled: i === 0 }),
      iconBtn('right', `Move ${title} later`, () => move(i, i + 1), { disabled: i === p.items.length - 1 }),
      iconBtn('x', `Remove ${title}`, () => removed(`Removed ${title} from ${p.name}`, (st) => { list(st).items.splice(i, 1); }, (st) => {
        const back = st.playlists.find((x) => x.name === p.name);
        if (back && !back.items.includes(id)) back.items.splice(i, 0, id);
      }))));
  };
  const addItems = async () => {
    const ids = await pickWallpapers('Choose wallpapers', true);
    if (ids.length) edit((st) => { const to = st.playlists.find((x) => x.name === p.name); if (to) to.items.push(...ids.filter((id) => !to.items.includes(id))); });
  };
  const inMinutes = p.interval_secs >= 60;
  const setEvery = (e) => edit((st) => { const v = Math.max(0, Number(e.target.value) || 0); list(st).interval_secs = inMinutes ? Math.max(60, Math.round(v * 60)) : Math.max(5, Math.round(v)); });
  const setUnit = (v) => { if ((v === 'min') !== inMinutes) edit((st) => { list(st).interval_secs = v === 'min' ? 60 : 30; }); };
  const targets = shared() || ui.state.monitors.length < 2 ? ui.state.monitors.slice(0, 1) : ui.state.monitors;
  return h('section', { class: 'pl', 'aria-label': p.name },
    h('div', { class: 'top' }, h('input', { type: 'text', value: p.name, 'aria-label': 'Playlist name', 'data-key': `pl-name-${idx}`, onChange: rename }),
      h('span', { class: 'm' }, count(p.items.length)), btn('Delete', remove, 'g', { 'aria-label': `Delete ${p.name}` })),
    h('ul', { class: 'film', 'data-scroll': `film-${idx}` }, p.items.map(frame),
      h('li', { class: 'fr' }, h('button', { type: 'button', class: 'add', 'aria-label': `Add wallpapers to ${p.name}`, onClick: addItems }, icon('plus'), 'Add wallpapers'))),
    h('div', { class: 'opts' },
      h('div', {}, 'Change every', h('input', { type: 'number', min: inMinutes ? 1 : 5, step: 1, value: inMinutes ? Math.round(p.interval_secs / 60) : p.interval_secs, 'aria-label': 'Interval', onChange: setEvery }),
        select([['sec', 'seconds'], ['min', 'minutes']], inMinutes ? 'min' : 'sec', setUnit, 'Unit')),
      h('div', {}, 'Shuffle', toggle(p.shuffle, (v) => edit((st) => { list(st).shuffle = v; }), `Shuffle ${p.name}`)),
      h('div', {}, 'Plays on', targets.map((m) => {
        const on = playlistOf(m) === p.name;
        const name = targets.length > 1 ? monitorName(m.id) : ui.state.monitors.length > 1 ? 'Every monitor' : m.name;
        return btn([on ? icon('check') : null, name], () => edit((st) => setPlaylist(st, m, on ? '' : p.name)), '', { 'aria-pressed': String(on), 'aria-label': `Play ${p.name} on ${name}` });
      }))));
}
