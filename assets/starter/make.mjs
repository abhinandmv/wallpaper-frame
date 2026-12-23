// Draws the starter wallpapers. Original art written for this project; nothing third-party.
//
//   node assets/starter/make.mjs
//
// Writes, next to this file, `<title>.svg` + `<title>.png` for the still pictures and a
// `<title>/` folder (index.html, preview.png, project.json) for the moving ones. The PNGs are
// rendered by headless Microsoft Edge. crates/app/src/starter.rs embeds the result.
import { execFileSync } from 'node:child_process';
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

const HERE = dirname(fileURLToPath(import.meta.url));
const EDGE = process.env.EDGE ?? 'C:/Program Files (x86)/Microsoft/Edge/Application/msedge.exe';
const TMP = mkdtempSync(join(tmpdir(), 'wf-starter-'));

// ---- helpers -------------------------------------------------------------------------------
const rnd = s => () => (s = (s * 16807) % 2147483647) / 2147483647;
const range = n => Array.from({ length: n }, (_, i) => i);
const n1 = v => +v.toFixed(1);
const pts = list => 'M' + list.map(([x, y]) => `${n1(x)} ${n1(y)}`).join('L') + 'z';
const svg = (box, body, more = '') => `<svg xmlns="http://www.w3.org/2000/svg" viewBox="${box}"${more}>\n${body}\n</svg>\n`;
/** A full-width band fading from `a` to `b`, top to bottom. `id` names its gradient. */
const fade = (id, a, b, y = 0, h = 1440, oa = 1, ob = 1) =>
  `<defs><linearGradient id="${id}" x2="0" y2="1"><stop stop-color="${a}" stop-opacity="${oa}"/><stop offset="1" stop-color="${b}" stop-opacity="${ob}"/></linearGradient></defs><path fill="url(#${id})" d="M0 ${y}h2560v${h}H0z"/>\n`;
const sky = (a, b) => fade('sky', a, b);
const disc = (x, y, r, fill, more = '') => `<circle cx="${x}" cy="${y}" r="${r}" fill="${fill}"${more && ' ' + more}/>\n`;
const shape = (fill, d, more = '') => `<path fill="${fill}" d="${d}"${more && ' ' + more}/>\n`;
/** Ground from a soft, uneven line around `y` down to the bottom edge. */
const land = (fill, y, amp, period, phase) => shape(fill, 'M0 1440L' + range(129).map(i => {
  const t = i * 20 / period * 2 * Math.PI + phase;
  return `${i * 20} ${n1(y - amp * (Math.sin(t) + .35 * Math.sin(t * 2.3 + phase * 2)))}`;
}).join('L') + 'V1440z');
/** Path of a fir standing on (x, y): four tiers of branches, no trunk. */
const fir = (x, y, h, w) => {
  const side = range(4).flatMap(k => [[w * (k + 1) / 4, h * (k + 1) / 4], [w * (k + 1) / 4 * (k < 3 ? .5 : 0), h * (k + 1) / 4 - (k < 3 ? h * .02 : 0)]]);
  return pts([[x, y - h], ...side.map(([dx, dy]) => [x + dx, y - h + dy]), ...side.reverse().map(([dx, dy]) => [x - dx, y - h + dy])]);
};
const firs = (fill, y, step, h, w, r, skip = () => false) => {
  let d = '';
  for (let x = -40; x < 2620; x += step * (.75 + r() * .5)) {
    const k = .7 + r() * .6;
    if (!skip(x)) d += fir(x, y, h * k, w * (.75 + k * .25));
  }
  return shape(fill, d);
};

// ---- still pictures ------------------------------------------------------------------------
const dunes = ([a, b, s, c, d, e]) => sky(a, b) + disc(620, 420, 105, s)
  + shape('#f3cf98', 'M0 800Q420 720 900 800T1800 770T2560 800V1440H0z')
  + shape(c, 'M0 960C500 920 900 640 1250 640C1500 660 1900 880 2560 900V1440H0z')
  + shape(d, 'M1250 640C1500 660 1900 880 2560 900V1440H900C1150 1250 1480 1120 1330 920C1270 830 1160 760 1250 640z')
  + shape(e, 'M0 1130Q800 900 1500 1220T2560 1190V1440H0z');

const hills = ([a, b, s, ...w]) => sky(a, b) + disc(860, 560, 120, s)
  + w.map((c, i) => land(c, 840 + i * 155, 85 - i * 6, 1900 - i * 130, [3.9, 1.2, 5.2, 2.6][i])).join('');

const peaks = ([a, b, m, sh, n, f]) => {
  const r = rnd(12);
  const mountain = (px, py, left, right, face, dark, cap, capDark) => {
    const H = 1240 - py, at = ([s, t]) => [px + (s < 0 ? left : right) * s * t, py + H * t];
    const poly = (fill, list) => shape(fill, pts(list.map(at)));
    const ridge = [[0, 0], [.2, .14], [-.1, .27]];
    return poly(face, [[0, 0], [1, 1], [-1, 1]])
      + poly(dark, [...ridge, [.16, .5], [-.03, .72], [.08, 1], [1, 1]])
      + poly(cap, [[0, 0], [-1, .3], [-.55, .24], [-.35, .36], ...[...ridge].reverse()])
      + poly(capDark, [...ridge, [.3, .38], [.6, .26], [1, .33]]);
  };
  return sky(a, b)
    + [[150, 660, 520, 560], [960, 560, 560, 600], [1800, 600, 600, 520], [2500, 620, 520, 500]].map(p => mountain(...p, '#b3c9de', '#a3bbd4', '#f1f6fb', '#dfe9f3')).join('')
    + [[2230, 520, 640, 600], [520, 420, 700, 640], [1340, 270, 820, 860]].map(p => mountain(...p, m, sh, n, '#d9e4f0')).join('')
    + land('#dde7f1', 1120, 34, 1900, 1) + firs('#5b7899', 1190, 74, 130, 34, r, x => x > 620 && x < 1750)
    + shape(f, 'M0 1160Q640 1090 1280 1200T2560 1150V1440H0z')
    + range(110).map(() => disc(r() * 2560 | 0, r() * 1440 | 0, 2 + r() * 5 | 0, '#fff', `opacity="${n1(.5 + r() * .5)}"`)).join('');
};

const city = ([a, b, m, c1, c2, w]) => {
  const r = rnd(77);
  let o = sky(a, b) + disc(1900, 380, 120, m);
  for (const [c, h0, n] of [[c1, 520, 16], [c2, 380, 12]]) for (let i = 0; i < n; i++) {
    const W = Math.ceil(2560 / n), x = i * W, y = 1440 - (h0 + r() * 380 | 0);
    o += shape(c, `M${x} ${y}h${W + 1}V1440H${x}z`);
    for (let yy = y + 40; yy < 1130; yy += 62) for (let xx = x + 24; xx < x + W - 30; xx += 46)
      if (r() > .62) o += shape(w, `M${xx} ${yy}h20v28h-20z`, `opacity="${n1(.4 + r() * .6)}"`);
  }
  // the train, on its viaduct
  const dark = '#0d0b20';
  o += shape(dark, 'M0 1212H2560V1440H0z' + range(9).map(i => `M${i * 320 - 130} 1440V1360a110 110 0 0 1 220 0V1440z`).join(''), 'fill-rule="evenodd"')
    + shape('#241d47', 'M0 1200h2560v16H0z');
  for (const x of [330, 760, 1190]) o += shape('#e9dff0', `M${x} 1086h418v104h-418z`) + shape('#a3527a', `M${x} 1160h418v16h-418z`)
    + shape(w, range(6).map(i => `M${x + 26 + i * 64} 1106h46v40h-46z`).join(''));
  o += shape('#e9dff0', 'M1620 1086h330q84 10 112 104h-442z') + shape('#a3527a', 'M1620 1160h432l6 16h-438z')
    + shape(w, range(4).map(i => `M${1646 + i * 64} 1106h46v40h-46z`).join('')) + shape('#241d47', 'M1916 1106h30q50 6 72 40h-102z');
  return o + shape(dark, 'M330 1190h1732v10H330z');
};

const poster = ([a, b, c, d]) => shape(a, 'M0 0h2560v1440H0z') + disc(793, 693, 440, b)
  + shape(c, 'M1240 253h520v887h-520z') + shape(d, 'M1760 1140h460L1760 440z') + disc(2080, 393, 70, '#1c1c1c')
  + '<path stroke="#1c1c1c" stroke-width="14" d="M0 1140H2560M1240 0V1440"/>';

const fog = ([a, b, ...w]) => {
  const r = rnd(31);
  return sky(a, b) + disc(1830, 330, 95, '#f4f7f2') + w.map((c, i) => {
    const y = 860 + i * 190;
    return firs(c, y, 92 + i * 38, 330 + i * 90, 62 + i * 24, r) + shape(c, `M0 ${y - 2}H2560V1440H0z`)
      + (i < 3 ? fade(`fog${i}`, a, a, y - 260, 1700 - y, 0, .85) : '');
  }).join('');
};

const road = ([a, b, ...w]) => {
  const r = rnd(8);
  return sky(a, b) + disc(1298, 610, 130, '#fbeccb')
    + land(w[0], 765, 40, 1700, 2) + firs(w[0], 830, 62, 210, 40, r, x => x > 1130 && x < 1470)
    + firs(w[1], 905, 84, 280, 54, r, x => x > 1060 && x < 1540) + shape(w[1], 'M0 900Q1280 830 2560 900V1440H0z')
    + shape(w[2], 'M0 1000Q700 860 1290 868T2560 1000V1440H0z')
    + shape('#f1c98f', 'M760 1440C960 1210 1590 1140 1440 1010C1370 950 1230 930 1290 867H1308C1275 925 1460 940 1560 1005C1800 1160 1480 1250 1620 1440z')
    + firs(w[3], 1262, 150, 600, 104, r, x => x > 400 && x < 2160) + firs(w[3], 1470, 210, 860, 160, r, x => x > 380 && x < 2150)
    + shape(w[3], 'M0 1190Q420 1200 700 1440H0zM2560 1190Q2000 1200 1740 1440H2560z');
};

const bay = ([a, b, s, ...w]) => sky(a, b) + disc(1660, 480, 150, s)
  + land('#b9c4e4', 690, 60, 1500, 4.4) + land('#a3b0d8', 760, 34, 1100, .4) + [0, 1, 2, 3].map(i => wave(w[i], i, 2560)).join('');

// ---- pieces shared with the moving ones ----------------------------------------------------
/** One wave of the sea; repeats every 1280 units, each wave out of step with the last. */
function wave(fill, i, width) {
  const y = 760 + i * 165, x = [0, -930, -420, -1130][i];
  const line = dy => `M${x} ${y + dy}Q${x + 320} ${y + dy - 90 - i * 14} ${x + 640} ${y + dy}` + range(width / 640 + 1).map(k => `T${x + (k + 2) * 640} ${y + dy}`).join('');
  return shape(fill, `${line(0)}V1440H${x}z`) + `<path fill="none" stroke="#fff" stroke-opacity="${n1(.2 + i * .1)}" stroke-width="${5 + i * 3}" d="${line(24)}"/>\n`;
}
const stars = (r, n) => range(n).map(() => disc(r() * 2560 | 0, r() * 1440 | 0, 1.5 + (r() * 7 | 0) / 2, '#fff', `opacity="${n1(.3 + r() * .7)}"`)).join('');
/** Half of a tilted ring around (x, y): the far half (`back`) goes behind the planet. */
const ring = (x, y, rx, ry, color, width, back, opacity = 1) =>
  `<path fill="none" stroke="${color}" stroke-width="${width}" opacity="${opacity}" transform="rotate(-14 ${x} ${y})" d="M${x - rx} ${y}A${rx} ${ry} 0 0 ${back ? 1 : 0} ${x + rx} ${y}"/>\n`;
const globe = (x, y, r, fill, shade, band) => {
  const line = (dy, w, o) => `<path fill="none" stroke="${band}" stroke-width="${n1(r * w)}" opacity="${o}" d="M${x - r} ${n1(y + r * (dy + .22))}Q${x} ${n1(y + r * (dy + .3))} ${x + r} ${n1(y + r * (dy - .27))}"/>`;
  return `<clipPath id="globe"><circle cx="${x}" cy="${y}" r="${r}"/></clipPath><g clip-path="url(#globe)">` + disc(x, y, r + 2, fill)
    + line(-.55, .1, .35) + line(-.2, .16, .45) + line(.28, .09, .35) + line(.62, .14, .4)
    + disc(x + r * .44, y + r * .32, n1(r * 1.12), shade, 'opacity=".5"') + '</g>\n';
};

const orrery = ([a, b, p, q, rg]) => {
  const x = 1280, y = 720, orbits = [[470, 130, 5], [760, 215, 4], [1080, 310, 3]];
  const on = (i, deg) => { // a point on orbit i, tilted like the rings
    const t = deg * Math.PI / 180, k = -14 * Math.PI / 180, u = orbits[i][0] * Math.cos(t), v = orbits[i][1] * Math.sin(t);
    return [n1(x + u * Math.cos(k) - v * Math.sin(k)), n1(y + u * Math.sin(k) + v * Math.cos(k))];
  };
  const moon = (i, deg, r, fill) => { const [mx, my] = on(i, deg); return disc(mx, my, r, fill); };
  const half = back => orbits.map(([rx, ry, w]) => ring(x, y, rx, ry, rg, w, back, .75)).join('');
  return sky(a, b) + stars(rnd(9), 90) + half(true) + moon(1, 236, 34, '#f0c987') + moon(2, 318, 46, '#5fa3cf')
    + globe(x, y, 270, p, q, rg) + half(false) + moon(0, 62, 24, rg) + moon(1, 28, 40, '#e58e73') + moon(2, 142, 62, '#9fd8e6');
};

const STILLS = {
  'Noon dunes': dunes(['#7cc4d8', '#f9e6c0', '#fff4d6', '#eaa765', '#b86a3d', '#d98a4c']),
  'Late train home': city(['#1b1c44', '#a3527a', '#ffd9b8', '#3a2c5c', '#171532', '#ffcf7a']),
  'First snow': peaks(['#a9cdea', '#f7f4f2', '#8fa9c4', '#6f8bab', '#ffffff', '#f2f6fa']),
  'Fog in the pines': fog(['#dfe9e4', '#a9c6bb', '#8fb3a6', '#588a7c', '#2f6156', '#143a33']),
  'Shapes on paper': poster(['#f3efe6', '#e8553d', '#1f5fa8', '#f2b632']),
  'Evening hills': hills(['#f7b7a3', '#fde4c4', '#fff1cf', '#d97f86', '#a5536f', '#6d3557', '#3c1f3d']),
  'October road': road(['#f6d9a8', '#eeb06a', '#e08a3c', '#c25a2a', '#8c3422', '#4b1c1c']),
  'Orrery': orrery(['#081c33', '#134a6b', '#7cc6e8', '#0b2b4a', '#e9f4ff']),
  'Winter bay': bay(['#c9d3ee', '#f3e4ea', '#fff7ee', '#8c9cca', '#6276ae', '#445790', '#2c3b6c']),
};

// ---- moving pictures -----------------------------------------------------------------------
// Each part that moves is its own element and only its transform or opacity changes, so the
// GPU slides finished layers around and nothing is repainted. --u is one unit of the 2560x1440
// drawing on a stage that covers the window at any shape.
const full = (body, cls = '') => svg('0 0 2560 1440', body, ` class="full${cls && ' ' + cls}"`);
const page = (title, back, css, body) => `<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="utf-8">
<title>${title}</title>
<style>
html, body { margin: 0; height: 100%; overflow: hidden; background: ${back}; }
.stage { --u: calc(max(100vw, 100vh * 16 / 9) / 2560); position: absolute; left: 50%; top: 50%;
  width: calc(2560 * var(--u)); height: calc(1440 * var(--u)); margin: calc(-720 * var(--u)) 0 0 calc(-1280 * var(--u)); overflow: hidden; }
.stage * { position: absolute; }
.stage svg { display: block; overflow: visible; }
.stage svg * { position: static; }
.full { left: 0; top: 0; width: 100%; height: 100%; }
${css}
@media (prefers-reduced-motion: reduce) { * { animation: none !important; } }
</style>
</head>
<body>
<div class="stage" aria-hidden="true">
${body}</div>
</body>
</html>
`;

const tide = ([a, b, s, ...w]) => page('Slow tide', w[3], `.wave { left: 0; width: 150%; animation: drift linear infinite; will-change: transform; }
@keyframes drift { to { transform: translateX(-33.3333%); } }`,
  full(sky(a, b) + disc(1660, 560, 170, s)) + w.map((c, i) => {
    const top = 640 + i * 165;
    return svg(`0 ${top} 3840 ${1440 - top}`, wave(c, i, 3840), ` class="wave" style="top:${n1(top / 14.4)}%;animation-duration:${[110, 84, 64, 48][i]}s"`);
  }).join(''));

const pond = ([a, b, l, k]) => {
  const r = rnd(21), pads = [];
  while (pads.length < 24) { // lily pads that keep clear of each other
    const x = r() * 2560 | 0, y = r() * 1440 | 0, s = 60 + r() * 95 | 0;
    if (pads.every(p => Math.hypot(p.x - x, p.y - y) > p.s + s + 14)) pads.push({ x, y, s, turn: r() * 360 | 0, fill: r() < .5 ? l : '#4f9d68' });
  }
  const pad = ({ x, y, s, turn, fill }) => `<g transform="translate(${x} ${y}) rotate(${turn})">` + shape('#07303a', `M9 14L${s + 9} ${n1(14 - s * .2)}A${s} ${s} 0 1 1 ${n1(9 + s * .8)} ${n1(14 - s * .6)}z`, 'opacity=".35"')
    + shape(fill, `M0 0L${s} ${n1(-s * .2)}A${n1(s * 1.02)} ${n1(s * 1.02)} 0 1 1 ${n1(s * .8)} ${n1(-s * .6)}z`) + '</g>';
  const lily = ({ x, y }) => `<g transform="translate(${x} ${y})">` + range(8).map(i => shape(i % 2 ? '#ffffff' : '#ffd9d2', 'M0 0Q22-26 0-58Q-22-26 0 0z', `transform="rotate(${i * 45})"`)).join('') + disc(0, 0, 12, '#f7c65b') + '</g>';
  // x, y, radius of the circle each fish follows, seconds per lap, start angle, size, direction
  const fish = [[1150, 800, 470, 130, 25, 1, 1], [1620, 640, 520, 165, 90, 1.15, -1], [760, 560, 330, 115, 150, .8, 1]]
    .map(([x, y, R, secs, from, size, dir], i) => `<div class="lap${dir < 0 ? ' back' : ''}" style="left:calc(${x} * var(--u));top:calc(${y} * var(--u));animation-duration:${secs}s;--from:${from}deg">
<div class="fish" style="top:calc(${-R} * var(--u));transform:scale(${size * dir},${size})">`
      + svg('-300 -75 120 150', shape(k, 'M-180 0L-290-70Q-250 0-290 70z'), ` class="tail" style="animation-delay:${-i}s"`)
      + svg('-200 -80 350 160', shape(k, 'M-80-30Q-60-84-20-72L10-30zM-80 30Q-60 84-20 72L10 30z', 'opacity=".65"') + shape(i === 1 ? '#fff4ea' : k, 'M-190 0Q-60-85 90-34Q142 0 90 34Q-60 85-190 0z')
        + shape(i === 1 ? k : '#fff4ea', 'M-60-46Q0-58 40-46Q10 0 40 46Q0 58-60 46Q-30 0-60-46z') + disc(98, -16, 5, '#2b1a14') + disc(98, 16, 5, '#2b1a14'), ' class="body"')
      + '</div></div>\n').join('');
  return page('Koi pond', b, `.lap { width: 0; height: 0; animation: lap linear infinite; will-change: transform; transform: rotate(var(--from)); }
.lap.back { animation-direction: reverse; }
.body { left: calc(-200 * var(--u)); top: calc(-80 * var(--u)); width: calc(350 * var(--u)); height: calc(160 * var(--u)); }
.tail { left: calc(-300 * var(--u)); top: calc(-75 * var(--u)); width: calc(120 * var(--u)); height: calc(150 * var(--u)); transform-origin: 100% 50%; animation: sway 3s ease-in-out infinite alternate; will-change: transform; }
@keyframes lap { from { transform: rotate(var(--from)); } to { transform: rotate(calc(var(--from) + 360deg)); } }
@keyframes sway { from { transform: rotate(-9deg); } to { transform: rotate(9deg); } }`,
  full(sky(a, b)) + fish + full(pads.map(pad).join('') + [3, 11].map(i => lily(pads[i])).join('')));
};

const ringed = ([a, b, p, q, rg]) => {
  const r = rnd(9), x = 1500, y = 740;
  const rings = back => ring(x, y, 780, 170, rg, 30, back) + ring(x, y, 690, 146, rg, 10, back, .6);
  return page('Ringed', a, `.twinkle { animation: twinkle ease-in-out infinite alternate; will-change: opacity; }
.planet { animation: float 40s ease-in-out infinite alternate; will-change: transform; }
@keyframes twinkle { from { opacity: 1; } to { opacity: .25; } }
@keyframes float { from { transform: translate(-.5%, .6%); } to { transform: translate(.5%, -.6%); } }`,
  full(sky(a, b) + stars(r, 50)) + [5, 7, 11].map((s, i) => full(stars(r, 22), 'twinkle').replace('>', ` style="animation-duration:${s}s;animation-delay:${-i * 2}s">`)).join('')
    + full(rings(true) + globe(x, y, 430, p, q, rg) + rings(false), 'planet'));
};

const MOVING = {
  'Slow tide': tide(['#8fd3e0', '#fbe3c8', '#ff8d6b', '#3d9fb5', '#1f7f99', '#145e78', '#0c4258']),
  'Koi pond': pond(['#0f5a5c', '#0a3b44', '#5fae72', '#ff7446']),
  'Ringed': ringed(['#160f26', '#40203f', '#f0896f', '#2a1030', '#ffd3b0']),
};

// ---- rendering -----------------------------------------------------------------------------
function shoot(file, out, w, h) {
  execFileSync(EDGE, ['--headless', '--disable-gpu', '--hide-scrollbars', '--force-device-scale-factor=1', '--no-first-run',
    `--user-data-dir=${join(TMP, 'profile')}`, `--window-size=${w},${h}`, `--screenshot=${out}`, pathToFileURL(file).href], { stdio: 'ignore' });
}

for (const [title, body] of Object.entries(STILLS)) {
  const file = join(HERE, `${title}.svg`);
  writeFileSync(file, svg('0 0 2560 1440', body.trimEnd(), ' width="2560" height="1440"'));
  shoot(file, join(HERE, `${title}.png`), 2560, 1440);
}
for (const [title, html] of Object.entries(MOVING)) {
  const dir = join(HERE, title), file = join(dir, 'index.html');
  mkdirSync(dir, { recursive: true });
  writeFileSync(file, html);
  writeFileSync(join(dir, 'project.json'), JSON.stringify({ title, type: 'web', file: 'index.html', preview: 'preview.png' }, null, 2) + '\n');
  shoot(file, join(dir, 'preview.png'), 960, 540);
}
rmSync(TMP, { recursive: true, force: true, maxRetries: 5, retryDelay: 200 });
