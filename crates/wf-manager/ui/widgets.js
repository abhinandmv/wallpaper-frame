// Desktop widgets on the Desktop page: the row to add them from, the ones drawn over the preview,
// and their settings. The app works out every position and snap (`widget_layout`); this page only
// draws the answer. Lengths marked px are the monitor's own pixels.
'use strict';

/** Kind → [name, sample on its tile]. */
const WIDGETS = {
  clock: ['Clock', '12:45'], date: ['Date', 'Wed 23'], system: ['CPU and memory', '14%'], network: ['Network speed', '↓ ↑'],
  battery: ['Battery', '82%'], now_playing: ['Now playing', '♪'], visualizer: ['Visualizer', '▂▆▃▇'],
};
const widgetName = (w) => WIDGETS[w.kind][0];
/** Font weight as stored → its name; 0 is the widget's own. */
const WEIGHTS = [['0', 'Default'], ['100', 'Thin'], ['200', 'Extra light'], ['300', 'Light'], ['400', 'Regular'], ['500', 'Medium'], ['600', 'Semibold'], ['700', 'Bold'], ['800', 'Extra bold'], ['900', 'Black']];
/** `family` as a CSS font-family, ending in the app's own font, which also stands in for one this PC doesn't have. */
const cssFamily = (family) => (family ? `${JSON.stringify(family)}, var(--display)` : '');
const widgetById = (id) => ui.state.settings.widgets.find((w) => w.id === id);
const placeOf = (id) => ui.state.placed.find((p) => p.id === id);
/** The widgets drawn on monitor `m`, hidden ones included. */
const widgetsOn = (m) => ui.state.settings.widgets.filter((w) => (placeOf(w.id) || {}).monitor === m.id);
const selectedWidget = (m) => widgetsOn(m).find((w) => w.id === ui.widget);
const unitPx = (m) => m.dpi / 96 || 1; // pixels per 96-dpi unit
const widgetEl = (id) => document.querySelector(`#widget-layer [data-key="${CSS.escape(`widget-${id}`)}"]`);

/* ---------------- changes ---------------- */
async function askLayout(change) {
  const res = await bridge.call({ op: 'widget_layout', widgets: ui.state.settings.widgets, change });
  if (res.kind === 'widget_layout') return res;
  toast(res.message, 'error');
  return null;
}
let changes = Promise.resolve();
/** Makes a change and keeps it. One after another, so `make` always starts from the last result. */
function changeWidget(make) {
  nextTry = null;
  changes = changes.then(async () => {
    const change = make();
    const res = change && await askLayout(change);
    if (!res) { render(); return; }
    ui.state.placed = [...new Map([...ui.state.placed, ...res.placed].map((p) => [p.id, p])).values()];
    if (change.do === 'add') ui.widget = res.widget.id;
    edit((st) => {
      const at = st.widgets.findIndex((w) => w.id === res.widget.id);
      if (at >= 0) st.widgets[at] = res.widget; else if (change.do === 'add') st.widgets.push(res.widget);
    });
  }).catch((e) => toast(String(e), 'error'));
}
let nextTry = null, trying = false;
/** Shows a change without keeping it. While one is being worked out only the newest waits. */
async function tryWidget(change) {
  nextTry = change;
  if (trying) return;
  trying = true;
  try {
    while (nextTry) {
      const now = nextTry;
      nextTry = null;
      const res = await askLayout(now);
      const el = res && widgetEl(res.widget.id);
      if (!el) continue;
      styleWidget(el, res.widget, res.placed.find((p) => p.id === res.widget.id));
      drawGuides(res.guides);
    }
  } finally { trying = false; }
}
function removeWidget(w) {
  const at = ui.state.settings.widgets.indexOf(w);
  removed(`Removed ${widgetName(w)}`, (st) => { st.widgets.splice(at, 1); if (ui.widget === w.id) ui.widget = null; },
    (st) => { if (!st.widgets.some((x) => x.id === w.id)) st.widgets.splice(at, 0, w); });
}
function selectWidget(id) { ui.widget = id; render(); }
/** Calls `onMove` until the button is released, then `onEnd(event)`, or `onEnd(null)` when cancelled;
 *  it returns true when it renders by itself. */
function followPointer(id, onMove, onEnd) {
  const stop = new AbortController();
  const on = (type, fn) => document.addEventListener(type, (e) => { if (e.pointerId === id) fn(e); }, { signal: stop.signal });
  const end = (e) => { stop.abort(); ui.dragging = false; if (!onEnd(e) && stale) render(); };
  ui.dragging = true; // pushes from the app must not rebuild what is being dragged
  on('pointermove', onMove);
  on('pointerup', end);
  on('pointercancel', () => end(null));
}

/* ---------------- the row to add from ---------------- */
function widgetTray(m) {
  return h('div', { id: 'widget-tray', class: 'tray', role: 'group', 'aria-label': 'Add a widget' }, Object.entries(WIDGETS).map(([kind, [name, sample]]) => {
    const missing = kind === 'battery' && !ui.state.has_battery;
    let dropped = false;
    const add = (at) => changeWidget(() => ({ do: 'add', kind, monitor: m.id, at }));
    const drag = (e) => {
      if (e.button) return;
      let ghost = null;
      dropped = false;
      followPointer(e.pointerId, (v) => {
        if (!ghost && Math.hypot(v.clientX - e.clientX, v.clientY - e.clientY) > 6) document.body.append(ghost = h('div', { class: 'ghost' }, name));
        if (ghost) Object.assign(ghost.style, { left: `${v.clientX}px`, top: `${v.clientY}px` });
      }, (up) => {
        if (!ghost) return false;
        ghost.remove();
        dropped = true; // the click that follows is not one
        const r = document.getElementById('widget-layer').getBoundingClientRect();
        if (up && up.clientX > r.left && up.clientX < r.right && up.clientY > r.top && up.clientY < r.bottom) {
          add([up.clientX - r.left, up.clientY - r.top].map((v) => Math.round(v * m.width / r.width)));
          return true;
        }
        return false;
      });
    };
    return h('button', { type: 'button', class: 'tile', 'data-key': `add-${kind}`, disabled: missing, title: missing ? null : 'Drag onto the screen, or click to add',
      onPointerdown: drag, onClick: (e) => { if (!dropped || !e.detail) add(null); dropped = false; } },
    h('span', { 'aria-hidden': 'true' }, sample), name, missing ? h('small', {}, 'This PC has none') : null);
  }));
}

/* ---------------- drawn over the preview ---------------- */
function widgetLayer(m) {
  return h('div', { id: 'widget-layer', style: `--u:calc(100cqw / ${m.width})`, onPointerdown: (e) => { if (!e.button && ui.widget) selectWidget(null); } },
    m.reserved_bottom > 0 ? h('div', { class: 'task', style: `height:calc(var(--u) * ${m.reserved_bottom})` }) : null,
    widgetsOn(m).filter((w) => w.enabled).map((w) => widgetBox(m, w)));
}
function widgetBox(m, w) {
  const on = w.id === ui.widget;
  const el = h('div', { class: `w${on ? ' sel' : ''}`, role: 'button', tabindex: 0, 'data-key': `widget-${w.id}`, 'aria-label': `${widgetName(w)} widget`, 'aria-pressed': String(on),
    onPointerdown: (e) => grabWidget(e, m, w), onKeydown: (e) => widgetKey(e, m, w) },
  h('div', { class: 'in' }, widgetFace(w)),
  on ? [[true, true], [false, true], [true, false], [false, false]].map(([left, top]) => h('b', { class: 'hd', onPointerdown: (e) => grabWidget(e, m, w, { left, top }),
    style: `${left ? 'left' : 'right'}:0;${top ? 'top' : 'bottom'}:0;cursor:${left === top ? 'nwse' : 'nesw'}-resize` })) : null);
  styleWidget(el, w, placeOf(w.id));
  return el;
}
function styleWidget(el, w, p) {
  const u = (px) => `calc(var(--u) * ${px})`;
  const [r, g, b] = [1, 3, 5].map((i) => parseInt(w.color.slice(i, i + 2), 16));
  Object.assign(el.style, { left: u(p.x), top: u(p.y), width: u(p.width), height: u(p.height), fontSize: u(p.font_px), color: w.color, textAlign: w.anchor_x,
    fontFamily: cssFamily(w.font_family), fontWeight: p.weight });
  el.style.setProperty('--halo', 0.3 * r + 0.59 * g + 0.11 * b > 128 ? '0, 0, 0' : '255, 255, 255');
  el.style.setProperty('--title', p.title_weight);
  el.querySelector('.in').style.opacity = w.opacity;
  queueMicrotask(() => fitWidget(el)); // once it is on the page: a new one is put there right after this
}
/** Makes every line that is wider than the box smaller, as the app does on the desktop. */
function fitWidget(el) {
  const room = el.getBoundingClientRect().width, range = document.createRange();
  if (!room) return;
  el.querySelectorAll('.fit').forEach((ln) => {
    ln.style.fontSize = ln.style.lineHeight = '';
    let wide = (ln.childNodes.length - 1) * 0.4 * parseFloat(getComputedStyle(ln).fontSize); // the least room between a label and its value
    for (const part of ln.childNodes) { range.selectNodeContents(part); wide += range.getBoundingClientRect().width; }
    if (wide > room) Object.assign(ln.style, { fontSize: `${room / wide}em`, lineHeight: 1.15 * wide / room }); // the line stays as tall
  });
}
/** What a clock or date shows now: the app's own text in Windows' format, as on the desktop.
 *  Until the first answer arrives, the browser's nearest guess (digits only, like the clock box). */
let clock = null, asked = false;
function nowText(kind, hours) {
  if (!asked) { asked = true; askClock(); setInterval(askClock, 2000); } // from the first widget drawn: the bridge exists by then
  if (clock) return kind === 'date' ? clock.date : clock[{ 12: 'time_12', 24: 'time_24' }[hours] || 'time'];
  if (kind === 'date') return new Date().toLocaleDateString(undefined, { weekday: 'long', day: 'numeric', month: 'long' });
  const how = { timeStyle: 'short', ...(hours === '12' || hours === '24' ? { hour12: hours === '12' } : {}) };
  return new Intl.DateTimeFormat(undefined, how).formatToParts().filter((p) => p.type !== 'dayPeriod').map((p) => p.value).join('').trim();
}
function askClock() {
  const shown = document.querySelectorAll('[data-now]');
  if (!shown.length && clock) return; // nothing to keep current
  bridge.call({ op: 'clock' }).then((res) => {
    if (res.kind !== 'clock') return;
    clock = res;
    document.querySelectorAll('[data-now]').forEach((el) => {
      const text = nowText(el.dataset.now, el.dataset.hours);
      if (el.textContent === text) return;
      el.textContent = text;
      const box = el.closest('.w');
      if (box) fitWidget(box);
    });
  });
}

/** The inside of a widget. Readings are samples; the inspector says so. */
function widgetFace(w) {
  const line = (a, b) => h('div', { class: 'ln fit' }, h('span', {}, a), h('span', {}, b));
  const bar = (pct) => h('div', { class: 'br' }, h('i', { style: `width:${pct}%` }));
  switch (w.kind) {
    case 'clock': case 'date': return h('div', { class: `${w.kind} fit`, 'data-now': w.kind, 'data-hours': w.hour_format }, nowText(w.kind, w.hour_format));
    case 'system': return [line('CPU', '14%'), bar(14), line('Memory', '46%'), bar(46)];
    case 'network': return [line('Down', '12.4 MB/s'), line('Up', '0.8 MB/s')];
    case 'battery': return ui.state.has_battery ? [line('Battery', '82%'), bar(82)] : h('div', { class: 'fit' }, 'No battery');
    case 'now_playing': return [h('div', { class: 'song' }, 'Evening Drive'), h('em', {}, 'The Sample Band'), bar(38)];
    default: return h('div', { class: `viz${ui.state.paused ? '' : ' sway'}` }, Array.from({ length: 48 }, (_, i) =>
      h('i', { style: `height:${Math.round(14 + 80 * Math.abs(Math.sin(i * 0.55 + 1) * Math.sin(i * 0.21 + 2)) * (1 - i / 90))}%;animation-delay:${-(i * 7 % 20) / 10}s` })));
  }
}
function drawGuides({ x, y }) {
  const layer = document.getElementById('widget-layer');
  layer.querySelectorAll('.gd').forEach((g) => g.remove());
  layer.append(...x.map((v) => h('div', { class: 'gd x', style: `left:calc(var(--u) * ${v})` })), ...y.map((v) => h('div', { class: 'gd y', style: `top:calc(var(--u) * ${v})` })));
}
/** Starts moving a widget, or pulling its `corner`. */
function grabWidget(e, m, w, corner) {
  if (e.button || ui.dragging) return;
  e.preventDefault();
  e.stopPropagation();
  if (ui.widget !== w.id) selectWidget(w.id);
  const el = widgetEl(w.id);
  el.focus({ preventScroll: true });
  el.setPointerCapture(e.pointerId);
  const p = placeOf(w.id), k = m.width / document.getElementById('widget-layer').clientWidth;
  const from = corner ? [p.x + (corner.left ? 0 : p.width), p.y + (corner.top ? 0 : p.height)] : [p.x, p.y];
  let last = null;
  followPointer(e.pointerId, (v) => {
    const dx = v.clientX - e.clientX, dy = v.clientY - e.clientY;
    if (!last && Math.hypot(dx, dy) < 3) return; // a click, not a drag
    last = { do: corner ? 'resize' : 'move', id: w.id, ...corner, to: [Math.round(from[0] + dx * k), Math.round(from[1] + dy * k)], snap: !v.altKey };
    tryWidget(last);
  }, (up) => {
    if (up && last) changeWidget(() => last);
    else if (last) { nextTry = null; askLayout(null).then(render); } // after a step still being worked out
    return !!last;
  });
}
function widgetKey(e, m, w) {
  const step = { ArrowLeft: [-1, 0], ArrowRight: [1, 0], ArrowUp: [0, -1], ArrowDown: [0, 1] }[e.key];
  if (step && !e.ctrlKey && !e.altKey) {
    const by = (e.shiftKey ? 10 : 1) * unitPx(m);
    ui.widget = w.id;
    changeWidget(() => {
      const p = placeOf(w.id);
      return widgetById(w.id) && { do: 'move', id: w.id, to: [Math.round(p.x + step[0] * by), Math.round(p.y + step[1] * by)], snap: false };
    });
  } else if (e.key === 'Delete') removeWidget(w);
  else if (e.key === 'Enter' || e.key === ' ') selectWidget(w.id);
  else return;
  e.preventDefault();
}
// Windows would move the focus to its own menu when Alt (snapping off) is released.
document.addEventListener('keyup', (e) => { if (e.key === 'Alt' && ui.dragging) e.preventDefault(); });

/* ---------------- inspector ---------------- */
function widgetList(m) {
  const list = widgetsOn(m);
  return h('section', { id: 'widget-list' }, h('h3', {}, 'Widgets on this screen'), list.map((w) => h('div', { class: 'wl' },
    toggle(w.enabled, (on) => edit((st) => { st.widgets.find((x) => x.id === w.id).enabled = on; }), `Show ${widgetName(w)}`),
    h('button', { type: 'button', class: 'n', onClick: () => selectWidget(w.id) }, widgetName(w)),
    iconBtn('x', `Remove ${widgetName(w)}`, () => removeWidget(w)))),
  list.length ? null : h('p', { class: 'm' }, 'None yet. Drag one up from the row below the screen.'));
}
/** Installed font families; asked for once, when a widget's settings first open. */
let fonts = null;
function fontPicker(w) {
  if (!fonts) {
    fonts = [];
    bridge.call({ op: 'fonts' }).then((res) => { if (res.kind === 'fonts') { fonts = res.families; refresh(); } });
  }
  // A font from another PC stays in the list, and is drawn with the app's own until it is installed.
  const missing = w.font_family && fonts.length && !fonts.includes(w.font_family) ? [[w.font_family, `${w.font_family} (not installed)`]] : [];
  // Keeping a font rebuilds this list, which would end typing a name to jump to it. So a pick is only
  // shown at first, and kept once the typing has stopped or the list is left.
  let chosen = null, wait = 0;
  const keep = () => {
    clearTimeout(wait);
    const family = chosen;
    chosen = null;
    if (family !== null) changeWidget(() => ({ do: 'family', id: w.id, family }));
  };
  const pick = select([['', 'Default'], ...missing, ...fonts.map((f) => [f, f])], w.font_family, (v) => {
    chosen = v;
    pick.style.fontFamily = cssFamily(v);
    tryWidget({ do: 'family', id: w.id, family: v });
    clearTimeout(wait);
    wait = setTimeout(keep, 1100);
  }, 'Font');
  pick.addEventListener('blur', keep);
  for (const o of pick.options) o.style.fontFamily = cssFamily(o.value);
  pick.style.fontFamily = cssFamily(w.font_family);
  return pick;
}
function widgetInspector(m, w) {
  const p = placeOf(w.id), unit = unitPx(m);
  const set = (key, v) => edit((st) => { st.widgets.find((x) => x.id === w.id)[key] = v; });
  const live = (over, ...kids) => h('span', { class: 'live', onInput: (e) => { const el = widgetEl(w.id); if (el) over(e.target.value, el); } }, kids);
  const num = (label, key) => h('label', { class: 'num' }, h('small', {}, label), h('input', { type: 'number', 'aria-label': label, value: Math.round(p[key] / unit), onChange: (e) => {
    const v = e.target.valueAsNumber;
    changeWidget(() => (Number.isFinite(v) ? { do: 'place', id: w.id, [key]: v } : null));
  } }));
  const away = w.monitor && w.monitor !== p.monitor;
  const pct = (v) => `${v}%`, opacity = Math.round(w.opacity * 100);
  return [
    btn([icon('left'), m.name], () => selectWidget(null), 'g back', { 'data-key': 'widget-back', 'aria-label': `Back to ${m.name}` }),
    h('h2', {}, widgetName(w)),
    h('p', { class: 'm' }, 'Drag it anywhere on the screen, or pull a corner to resize. Hold Alt to turn snapping off.'),
    ['clock', 'date'].includes(w.kind) ? null : h('p', { class: 'm' }, 'What it shows here is only a sample.'),
    away ? h('p', { class: 'away' }, 'Its own monitor isn\'t connected. It stays here until that monitor is back, or you pick another.') : null,
    h('div', { class: 'rows' },
      row('Show', null, toggle(w.enabled, (on) => set('enabled', on), 'Show')),
      row('Monitor', null, select([...(away ? [[w.monitor, 'Not connected']] : []), ...ui.state.monitors.map((x) => [x.id, monitorName(x.id)])], away ? w.monitor : p.monitor,
        (v) => { ui.monitor = v; changeWidget(() => ({ do: 'monitor', id: w.id, monitor: v })); }, 'Monitor')),
      w.kind === 'clock' ? row('Time format', null, seg([['system', 'Windows'], ['12', '12-hour'], ['24', '24-hour']], w.hour_format || 'system', (v) => set('hour_format', v), 'Time format')) : null,
      w.kind === 'visualizer' ? null : row('Font size', null, live((v) => tryWidget({ do: 'font', id: w.id, size: Number(v) }),
        slider('Font size', { min: 12, max: 240, step: 1, value: Math.round(w.font_size) }, (v) => `${v} px`, (v) => changeWidget(() => ({ do: 'font', id: w.id, size: v }))))),
      w.kind === 'visualizer' ? null : row('Font', null, fontPicker(w)),
      w.kind === 'visualizer' ? null : row('Boldness', null, select(WEIGHTS, String(w.font_weight),
        (v) => changeWidget(() => ({ do: 'weight', id: w.id, weight: Number(v) })), 'Boldness')),
      row('Colour', null, live((v, el) => styleWidget(el, { ...w, color: v }, p), h('input', { type: 'color', 'aria-label': 'Colour', value: w.color, onChange: (e) => set('color', e.target.value) }))),
      row('Opacity', null, live((v, el) => styleWidget(el, { ...w, opacity: v / 100 }, p), slider('Opacity', { min: 20, max: 100, step: 1, value: opacity }, pct, (v) => set('opacity', v / 100)))),
      row('Position', null, num('Left', 'x'), num('Top', 'y')),
      row('Size', null, num('Width', 'width'), num('Height', 'height'))),
    h('div', { class: 'acts' }, btn('Remove widget', () => removeWidget(w), '', { 'data-key': 'widget-remove' })),
  ];
}
