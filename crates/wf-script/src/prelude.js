// SceneScript globals for wallpaper frame. Runs once per ScriptHost before any user script.
// Everything stateful lives in the closure `S`; Rust talks to it only through the frozen `__wf` API.
'use strict';
(function () {
  const G = globalThis;
  const nativeLog = G.__wfLog;
  delete G.__wfLog;

  const S = {
    scripts: new Map(),   // id -> { id, entry, prop, ns, overrides, props, kinds, bindings, disabled }
    layers: new Map(),    // key -> { state, initial, proxy, anim, animProxy, effectProxies }
    byName: new Map(),    // name -> key of the first layer registered with that name
    order: [],
    dirty: new Set(),
    timers: new Map(),
    nextTimer: 1,
    audio: [],            // { owner, buf }
    storage: { global: {}, screen: {} },
    user: {},
    now: 0,
    current: null,
  };

  // ---------- vectors ----------
  const isVec = (v) => v !== null && typeof v === 'object' && typeof v.x === 'number' && typeof v.y === 'number';
  function makeVec(keys) {
    class V {
      constructor(a, ...rest) {
        if (a === undefined || a === null) { for (const k of keys) this[k] = 0; return; }
        if (typeof a === 'object') { for (const k of keys) this[k] = +(a[k] ?? 0); return; }
        if (typeof a === 'string') {
          const p = a.trim().split(/[\s,]+/).map(Number);
          keys.forEach((k, i) => { this[k] = p.length === 1 ? p[0] : (p[i] ?? 0); });
          return;
        }
        if (rest.length === 0) { for (const k of keys) this[k] = +a; return; }
        const all = [a, ...rest];
        keys.forEach((k, i) => { this[k] = +(all[i] ?? 0); });
      }
    }
    const P = V.prototype;
    const binary = (f) => function (o) {
      const r = new V();
      for (const k of keys) r[k] = f(this[k], typeof o === 'object' && o !== null ? +(o[k] ?? 0) : +o);
      return r;
    };
    const unary = (f) => function () { const r = new V(); for (const k of keys) r[k] = f(this[k]); return r; };
    P.add = binary((a, b) => a + b);
    P.subtract = binary((a, b) => a - b);
    P.multiply = binary((a, b) => a * b);
    P.divide = binary((a, b) => a / b);
    P.min = binary(Math.min);
    P.max = binary(Math.max);
    P.negate = unary((a) => -a);
    P.abs = unary(Math.abs);
    P.floor = unary(Math.floor);
    P.ceil = unary(Math.ceil);
    P.round = unary(Math.round);
    P.dot = function (o) { let s = 0; for (const k of keys) s += this[k] * (o[k] ?? 0); return s; };
    P.lengthSqr = function () { return this.dot(this); };
    P.length = function () { return Math.sqrt(this.lengthSqr()); };
    P.normalize = function () { const l = this.length(); return l > 0 ? this.divide(l) : new V(); };
    P.distance = function (o) { return this.subtract(o).length(); };
    P.mix = function (o, t) { return mix(this, o, t); };
    P.lerp = P.mix;
    P.copy = function () { return new V(this); };
    P.equals = function (o) { return isVec(o) && keys.every((k) => this[k] === o[k]); };
    P.toString = function () { return keys.map((k) => this[k]).join(' '); };
    return V;
  }
  const Vec2 = makeVec(['x', 'y']);
  const Vec3 = makeVec(['x', 'y', 'z']);
  const Vec4 = makeVec(['x', 'y', 'z', 'w']);
  Vec2.prototype.perpendicular = function () { return new Vec2(-this.y, this.x); };
  Vec3.prototype.cross = function (o) {
    return new Vec3(this.y * o.z - this.z * o.y, this.z * o.x - this.x * o.z, this.x * o.y - this.y * o.x);
  };
  Vec3.prototype.reflect = function (n) { return this.subtract(new Vec3(n).multiply(2 * this.dot(n))); };
  const vecClass = (v) => ('w' in v ? Vec4 : 'z' in v ? Vec3 : Vec2);
  const revive = (v) => {
    if (isVec(v)) return new (vecClass(v))(v);
    if (v !== null && typeof v === 'object' && !Array.isArray(v)) {
      for (const k of Object.keys(v)) if (isVec(v[k])) v[k] = new (vecClass(v[k]))(v[k]);
    }
    return v;
  };
  const toArr = (v, n) => {
    if (Array.isArray(v)) return v.slice(0, n).map(Number);
    const V = n === 2 ? Vec2 : Vec3;
    const o = new V(v);
    return n === 2 ? [o.x, o.y] : [o.x, o.y, o.z];
  };

  // Component-wise helper: works for numbers, vectors or a mix (t may be a vector too).
  const componentwise = (f) => function (...args) {
    const proto = args.find(isVec);
    if (!proto) return f(...args.map(Number));
    const r = new (vecClass(proto))();
    for (const k of Object.keys(r)) r[k] = f(...args.map((a) => (isVec(a) ? a[k] : +a)));
    return r;
  };
  const mix = componentwise((a, b, t) => a + (b - a) * t);

  // ---------- WEMath / WEVector / WEColor ----------
  // deg2rad/rad2deg work both as constants (x * WEMath.deg2rad) and as functions (WEMath.deg2rad(x)).
  const scaler = (k) => Object.assign((x) => x * k, { valueOf: () => k });
  const WEMath = Object.freeze({
    PI: Math.PI,
    deg2rad: scaler(Math.PI / 180),
    rad2deg: scaler(180 / Math.PI),
    mix,
    lerp: mix,
    clamp: componentwise((v, lo, hi) => Math.min(Math.max(v, lo), hi)),
    saturate: componentwise((v) => Math.min(Math.max(v, 0), 1)),
    smoothStep: componentwise((e0, e1, x) => {
      const t = Math.min(Math.max((x - e0) / (e1 - e0 || 1e-9), 0), 1);
      return t * t * (3 - 2 * t);
    }),
    step: componentwise((edge, x) => (x < edge ? 0 : 1)),
    fract: componentwise((x) => x - Math.floor(x)),
    sign: componentwise(Math.sign),
    remap: componentwise((v, a0, a1, b0, b1) => b0 + ((v - a0) / (a1 - a0 || 1e-9)) * (b1 - b0)),
  });
  const D2R = Math.PI / 180;
  const WEVector = Object.freeze({
    Vec2, Vec3, Vec4,
    angleVector2: (deg) => new Vec2(Math.cos(deg * D2R), Math.sin(deg * D2R)),
    vectorAngle2: (v) => Math.atan2(v.y, v.x) / D2R,
    // angles = (pitch, yaw, roll) in degrees -> unit direction
    angleVector3: (a) => {
      const p = a.x * D2R, y = a.y * D2R;
      return new Vec3(Math.cos(y) * Math.cos(p), Math.sin(p), Math.sin(y) * Math.cos(p));
    },
    vectorAngle3: (v) => {
      const n = new Vec3(v).normalize();
      return new Vec3(Math.asin(Math.max(-1, Math.min(1, n.y))) / D2R, Math.atan2(n.z, n.x) / D2R, 0);
    },
  });
  const WEColor = Object.freeze({
    rgb2hsv(c) {
      const r = c.x, g = c.y, b = c.z, max = Math.max(r, g, b), min = Math.min(r, g, b), d = max - min;
      let h = 0;
      if (d > 0) {
        if (max === r) h = ((g - b) / d) % 6;
        else if (max === g) h = (b - r) / d + 2;
        else h = (r - g) / d + 4;
        h /= 6;
        if (h < 0) h += 1;
      }
      return new Vec3(h, max > 0 ? d / max : 0, max);
    },
    hsv2rgb(c) {
      const h = ((c.x % 1) + 1) % 1 * 6, s = c.y, v = c.z, i = Math.floor(h), f = h - i;
      const p = v * (1 - s), q = v * (1 - s * f), t = v * (1 - s * (1 - f));
      return [new Vec3(v, t, p), new Vec3(q, v, p), new Vec3(p, v, t), new Vec3(p, q, v), new Vec3(t, p, v), new Vec3(v, p, q)][i % 6];
    },
    normalizeColor: (c) => new Vec3(c).divide(255),
    expandColor: (c) => new Vec3(c).multiply(255),
  });
  const modules = { WEMath, WEVector, WEColor };

  // ---------- layers ----------
  const DEFAULT_LAYER = {
    origin: [0, 0, 0], scale: [1, 1, 1], angles: [0, 0, 0], size: [0, 0], parallaxDepth: [1, 1], alpha: 1, visible: true,
    text: '', color: [1, 1, 1], alignment: 'center', horizontalAlign: 'center', verticalAlign: 'center',
    parent: null, playing: true, videoTime: null, videoRate: 1, videoLoop: true, createdFrom: null, destroyed: false, sortIndex: null,
    textureFrame: 0, textureFrameCount: 0, textureDuration: 0, effects: {},
  };
  const VEC_FIELDS = { origin: 3, scale: 3, angles: 3, size: 2, parallaxDepth: 2, color: 3 };
  const markDirty = (e) => S.dirty.add(e.state.key);
  // Layers are stored by a unique key (the host's node id, or the name when it gives none);
  // names may repeat, and a name lookup finds the first layer registered with it.
  const byKeyOrName = (k) => {
    if (k === null || k === undefined) return undefined;
    const s = String(k);
    return S.layers.get(s) || S.layers.get(S.byName.get(s));
  };

  class Layer {
    constructor(entry) { Object.defineProperty(this, '_e', { value: entry }); }
    get name() { return this._e.state.name; }
    get alpha() { return this._e.state.alpha; }
    set alpha(v) { this._e.state.alpha = +v; markDirty(this._e); }
    get visible() { return this._e.state.visible; }
    set visible(v) { this._e.state.visible = !!v; markDirty(this._e); }
    get text() { return this._e.state.text; }
    set text(v) { this._e.state.text = String(v); markDirty(this._e); }
    getTextureAnimation() { return textureAnimation(this._e); }
    getEffect(name) { return effectProxy(this._e, String(name)); }
    getAnimationLayer(key) { return animationLayerStub(this._e, key); }
    getAnimationLayerCount() { return 0; }
    getParent() { const p = byKeyOrName(this._e.state.parent); return p ? proxyOf(p) : null; }
    getTransformMatrix() { return worldMatrix(this._e); }
    // Sound and video layers.
    play() { this._e.state.playing = true; markDirty(this._e); }
    pause() { this._e.state.playing = false; markDirty(this._e); }
    stop() { this._e.state.playing = false; this._e.state.videoTime = 0; markDirty(this._e); }
    isPlaying() { return this._e.state.playing; }
    getVideoTexture() { return videoProxy(this._e); }
  }
  // Text alignment, both camel-case and the all-lowercase spelling scenes use.
  for (const [field, alias] of [['alignment', null], ['horizontalAlign', 'horizontalalign'], ['verticalAlign', 'verticalalign']]) {
    const desc = {
      get() { return this._e.state[field]; },
      set(v) { this._e.state[field] = String(v); markDirty(this._e); },
    };
    Object.defineProperty(Layer.prototype, field, desc);
    if (alias) Object.defineProperty(Layer.prototype, alias, desc);
  }
  for (const [field, n] of Object.entries(VEC_FIELDS)) {
    const V = n === 2 ? Vec2 : Vec3;
    Object.defineProperty(Layer.prototype, field, {
      get() { return new V(...this._e.state[field]); },
      set(v) { this._e.state[field] = toArr(v, n); markDirty(this._e); },
    });
  }
  const proxyOf = (e) => e.proxy || (e.proxy = new Layer(e));

  function addLayer(state) {
    const s = Object.assign({}, DEFAULT_LAYER, state);
    s.effects = Object.assign({}, s.effects);
    s.key = String(s.key || s.name);
    const e = S.layers.get(s.key);
    if (e) { Object.assign(e.state, s); return e; }
    const entry = { state: s, initial: JSON.parse(JSON.stringify(s)) };
    S.layers.set(s.key, entry);
    S.order.push(s.key);
    if (!S.byName.has(s.name)) S.byName.set(s.name, s.key);
    return entry;
  }

  function textureAnimation(e) {
    if (e.animProxy) return e.animProxy;
    const st = e.state;
    const a = e.anim = { playing: true, rate: 1, time: 0 };
    const count = () => st.textureFrameCount;
    const setFrame = (n) => {
      const c = count();
      st.textureFrame = c > 0 ? Math.max(0, Math.min(c - 1, Math.floor(+n || 0))) : 0;
      a.time = c > 0 ? (st.textureFrame / c) * st.textureDuration : 0;
      markDirty(e);
    };
    e.animProxy = {
      get frameCount() { return count(); },
      get duration() { return st.textureDuration; },
      get rate() { return a.rate; },
      set rate(v) { a.rate = +v; },
      play() { a.playing = true; },
      pause() { a.playing = false; },
      stop() { a.playing = false; setFrame(0); },
      isPlaying() { return a.playing; },
      getFrame() { return st.textureFrame; },
      setFrame,
    };
    return e.animProxy;
  }

  function advanceAnimations(dt) {
    for (const e of S.layers.values()) {
      const a = e.anim, st = e.state;
      if (!a || !a.playing || st.textureFrameCount <= 0 || st.textureDuration <= 0) continue;
      a.time = (a.time + dt * a.rate) % st.textureDuration;
      if (a.time < 0) a.time += st.textureDuration;
      const f = Math.floor((a.time / st.textureDuration) * st.textureFrameCount + 1e-6) % st.textureFrameCount;
      if (f !== st.textureFrame) { st.textureFrame = f; markDirty(e); }
    }
  }

  function effectProxy(e, name) {
    e.effectProxies = e.effectProxies || {};
    return e.effectProxies[name] || (e.effectProxies[name] = {
      name,
      get visible() { return e.state.effects[name] ?? true; },
      set visible(v) { e.state.effects[name] = !!v; markDirty(e); },
    });
  }

  // shortcut: puppet animation layers are tracked locally only, the renderer never sees them; report them once puppets render.
  function animationLayerStub(e, key) {
    e.animLayers = e.animLayers || {};
    if (e.animLayers[key]) return e.animLayers[key];
    let playing = true, frame = 0;
    return (e.animLayers[key] = {
      name: String(key), rate: 1, blend: 1, frameCount: 0,
      play() { playing = true; }, pause() { playing = false; }, stop() { playing = false; frame = 0; },
      isPlaying() { return playing; }, setFrame(n) { frame = +n || 0; }, getFrame() { return frame; },
    });
  }

  function videoProxy(e) {
    const st = e.state;
    return e.videoProxy || (e.videoProxy = {
      play() { st.playing = true; markDirty(e); },
      pause() { st.playing = false; markDirty(e); },
      stop() { st.playing = false; st.videoTime = 0; markDirty(e); },
      isPlaying() { return st.playing; },
      // the host reports the real playback position and length through videoProgress()
      getCurrentTime() { return e.videoPosition ?? st.videoTime ?? 0; },
      setCurrentTime(t) { st.videoTime = Math.max(0, +t || 0); e.videoPosition = st.videoTime; markDirty(e); },
      get duration() { return e.videoDuration || st.textureDuration; },
      get rate() { return st.videoRate; },
      set rate(v) { const r = +v; st.videoRate = Number.isFinite(r) ? Math.max(0, r) : 1; markDirty(e); },
      get loop() { return st.videoLoop; },
      set loop(v) { st.videoLoop = !!v; markDirty(e); },
      addEndedCallback(cb) { (e.ended = e.ended || []).push({ owner: S.current, cb }); },
    });
  }

  // Column-major 4x4 (m[12..14] = translation); angles are degrees, applied X then Y then Z.
  function localMatrix(s) {
    const [ax, ay, az] = s.angles.map((a) => a * D2R);
    const cx = Math.cos(ax), sx = Math.sin(ax), cy = Math.cos(ay), sy = Math.sin(ay), cz = Math.cos(az), sz = Math.sin(az);
    const r = [
      cy * cz, cy * sz, -sy,
      sx * sy * cz - cx * sz, sx * sy * sz + cx * cz, sx * cy,
      cx * sy * cz + sx * sz, cx * sy * sz - sx * cz, cx * cy,
    ];
    const [kx, ky, kz] = s.scale;
    return [r[0] * kx, r[1] * kx, r[2] * kx, 0, r[3] * ky, r[4] * ky, r[5] * ky, 0, r[6] * kz, r[7] * kz, r[8] * kz, 0, s.origin[0], s.origin[1], s.origin[2], 1];
  }
  function mul(a, b) {
    const o = new Array(16).fill(0);
    for (let c = 0; c < 4; c++) for (let r = 0; r < 4; r++) for (let k = 0; k < 4; k++) o[c * 4 + r] += a[k * 4 + r] * b[c * 4 + k];
    return o;
  }
  function worldMatrix(e) {
    let m = localMatrix(e.state);
    let p = byKeyOrName(e.state.parent);
    for (let depth = 0; p && depth < 64; depth++) {
      m = mul(localMatrix(p.state), m);
      p = byKeyOrName(p.state.parent);
    }
    return { m, translation: () => new Vec3(m[12], m[13], m[14]) };
  }

  const camera = { eye: [0, 0, 1], center: [0, 0, 0], up: [0, 1, 0], dirty: false };

  const layerSnapshot = (s) => {
    const o = JSON.parse(JSON.stringify(s));
    for (const [f, n] of Object.entries(VEC_FIELDS)) o[f] = new (n === 2 ? Vec2 : Vec3)(...s[f]);
    return o;
  };
  const entryOf = (key) => (key instanceof Layer ? key._e : typeof key === 'number' ? S.layers.get(S.order[key]) : byKeyOrName(key));
  let spawned = 0;
  const thisScene = Object.freeze({
    getLayer(key) { const e = entryOf(key); return e && !e.state.destroyed ? proxyOf(e) : null; },
    getInitialLayer(key) { const e = entryOf(key); return e ? layerSnapshot(e.initial) : null; },
    getInitialLayerConfig(key) { return thisScene.getInitialLayer(key); },
    enumerateLayers() { return S.order.map((n) => S.layers.get(n)).filter((e) => !e.state.destroyed).map(proxyOf); },
    getLayerCount() { return S.order.length; },
    getLayerIndex(key) { const e = entryOf(key); return e ? S.order.indexOf(e.state.key) : -1; },
    // The host spawns the asset when it sees a change with `createdFrom` set.
    createLayer(asset) {
      const config = typeof asset === 'string' ? { image: asset } : Object.assign({}, asset);
      const source = String(config.image ?? config.model ?? config.name ?? 'layer');
      const state = { name: source + '#' + ++spawned, createdFrom: source };
      for (const [f, n] of Object.entries(VEC_FIELDS)) if (config[f] !== undefined) state[f] = toArr(config[f], n);
      const e = addLayer(state);
      markDirty(e);
      return proxyOf(e);
    },
    destroyLayer(key) {
      const e = entryOf(key);
      if (e) { e.state.destroyed = true; e.state.visible = false; markDirty(e); }
    },
    sortLayer(key, index) {
      const e = entryOf(key);
      if (!e) return;
      const i = Math.max(0, Math.min(S.order.length - 1, Math.floor(+index || 0)));
      S.order.splice(S.order.indexOf(e.state.key), 1);
      S.order.splice(i, 0, e.state.key);
      e.state.sortIndex = i;
      markDirty(e);
    },
    getCameraTransforms() { return { eye: new Vec3(...camera.eye), center: new Vec3(...camera.center), up: new Vec3(...camera.up) }; },
    setCameraTransforms(t) {
      for (const k of ['eye', 'center', 'up']) if (t && t[k] !== undefined) camera[k] = toArr(t[k], 3);
      camera.dirty = true;
    },
  });

  // ---------- timers ----------
  function addTimer(cb, ms, repeat) {
    if (typeof cb !== 'function') return () => {};
    const id = S.nextTimer++;
    const delay = Math.max(0, +ms || 0) / 1000;
    S.timers.set(id, { owner: S.current ? S.current.id : -1, due: S.now + delay, every: repeat ? Math.max(delay, 0.001) : 0, cb });
    const cancel = () => { S.timers.delete(id); };
    cancel.id = id;
    return cancel;
  }
  const clearTimer = (h) => { if (typeof h === 'function') h(); else S.timers.delete(h); };

  // ---------- engine / input / misc globals ----------
  const engine = {
    frametime: 0, runtime: 0, timeOfDay: 0,
    screenResolution: new Vec2(1920, 1080), canvasSize: new Vec2(1920, 1080),
    userProperties: S.user,
    AUDIO_RESOLUTION_16: 16, AUDIO_RESOLUTION_32: 32, AUDIO_RESOLUTION_64: 64,
    _desktop: true,
    isDesktopDevice() { return this._desktop; },
    isMobileDevice() { return !this._desktop; },
    isTabletDevice() { return false; },
    isWallpaper() { return true; },
    isScreensaver() { return false; },
    isRunningInEditor() { return false; },
    isLandscape() { return this.screenResolution.x >= this.screenResolution.y; },
    isPortrait() { return this.screenResolution.x < this.screenResolution.y; },
    registerAudioBuffers(res) {
      const n = Math.max(1, Math.min(64, Math.floor(+res || 64)));
      const buf = { resolution: n, left: new Float32Array(n), right: new Float32Array(n), average: new Float32Array(n) };
      S.audio.push({ owner: S.current ? S.current.id : -1, buf });
      return buf;
    },
    setTimeout: (cb, ms) => addTimer(cb, ms, false),
    setInterval: (cb, ms) => addTimer(cb, ms, true),
    clearTimeout: clearTimer,
    clearInterval: clearTimer,
    openUserShortcut(name) { log(0, 'openUserShortcut(' + name + ') ignored'); },
  };

  const input = { cursorWorldPosition: new Vec3(), cursorScreenPosition: new Vec2(), cursorLeftDown: false };

  const fmt = (args) => args.map((a) => {
    if (typeof a === 'string') return a;
    try { return JSON.stringify(a) ?? String(a); } catch (_) { return String(a); }
  }).join(' ');
  const log = (level, msg) => nativeLog(level, msg);
  const console = Object.freeze({
    log: (...a) => log(0, fmt(a)), info: (...a) => log(0, fmt(a)), debug: (...a) => log(0, fmt(a)),
    warn: (...a) => log(1, fmt(a)), error: (...a) => log(2, fmt(a)),
  });

  const loc = (l) => (l === 'screen' ? 'screen' : 'global');
  const localStorage = Object.freeze({
    LOCATION_GLOBAL: 'global',
    LOCATION_SCREEN: 'screen',
    get(key, l) { const v = S.storage[loc(l)][key]; return v === undefined ? undefined : revive(JSON.parse(JSON.stringify(v))); },
    set(key, value, l) { S.storage[loc(l)][key] = JSON.parse(JSON.stringify(value ?? null)); },
    delete(key, l) { delete S.storage[loc(l)][key]; },
    remove(key, l) { delete S.storage[loc(l)][key]; },
    clear(l) { S.storage[loc(l)] = {}; },
  });

  const unwrapUser = (v) => (v !== null && typeof v === 'object' && !Array.isArray(v) && 'value' in v ? v.value : v);
  const userKey = (u) => (typeof u === 'string' ? u : u && u.name);

  const PROPERTY_KINDS = ['addCheckbox', 'addSlider', 'addText', 'addTextInput', 'addCombo', 'addColor', 'addFile', 'addDirectory', 'addSound', 'addImage'];
  function createScriptProperties() {
    const defaults = {}, kinds = {};
    const builder = {};
    for (const kind of PROPERTY_KINDS) {
      builder[kind] = (def) => {
        if (def && def.name !== undefined) { defaults[def.name] = def.value; kinds[def.name] = kind; }
        return builder;
      };
    }
    builder.finish = () => {
      const rec = S.current;
      const out = Object.assign({}, defaults);
      if (rec) {
        for (const [k, o] of Object.entries(rec.overrides)) {
          if (o !== null && typeof o === 'object' && !isVec(o) && ('user' in o || 'value' in o)) {
            const u = 'user' in o ? userKey(o.user) : undefined;
            if (u !== undefined) rec.bindings[k] = u;
            if (u !== undefined && u in S.user) out[k] = S.user[u];
            else if ('value' in o) out[k] = o.value;
          } else {
            out[k] = o;
          }
        }
        rec.props = out;
        rec.kinds = kinds;
      }
      for (const k of Object.keys(out)) if (kinds[k] === 'addColor' && typeof out[k] === 'string') out[k] = new Vec3(out[k]);
      return out;
    };
    return builder;
  }

  const MediaPlaybackEvent = Object.freeze({ PLAYBACK_STOPPED: 0, PLAYBACK_PLAYING: 1, PLAYBACK_PAUSED: 2 });

  const define = (name, value) => Object.defineProperty(G, name, { value, writable: true, configurable: true });
  define('Vec2', Vec2); define('Vec3', Vec3); define('Vec4', Vec4);
  define('WEMath', WEMath); define('WEVector', WEVector); define('WEColor', WEColor);
  define('engine', engine); define('input', input); define('thisScene', thisScene);
  define('shared', {}); define('console', console); define('localStorage', localStorage);
  define('createScriptProperties', createScriptProperties); define('MediaPlaybackEvent', MediaPlaybackEvent);
  define('setTimeout', engine.setTimeout); define('setInterval', engine.setInterval);
  define('clearTimeout', clearTimer); define('clearInterval', clearTimer);
  define('thisLayer', null);
  define('__wfModule', (name) => {
    if (modules[name]) return modules[name];
    log(1, 'unknown module "' + name + '"');
    return {};
  });

  // ---------- host API (called from Rust) ----------
  const enter = (rec) => { S.current = rec; G.thisLayer = proxyOf(rec.entry); };
  const liveOwner = (id) => { const r = S.scripts.get(id); return !!r && !r.disabled; };
  const anyExport = (prefix) => [...S.scripts.values()].some((r) => !r.disabled && r.ns &&
    Object.keys(r.ns).some((k) => k.startsWith(prefix) && typeof r.ns[k] === 'function'));

  const API = Object.freeze({
    setup(json) {
      const o = JSON.parse(json);
      engine.screenResolution = new Vec2(o.screen[0], o.screen[1]);
      engine.canvasSize = new Vec2(o.canvas[0], o.canvas[1]);
      engine._desktop = !!o.desktop;
      for (const [k, v] of Object.entries(o.user || {})) S.user[k] = unwrapUser(v);
      if (o.storage && typeof o.storage === 'object') {
        S.storage.global = Object.assign({}, o.storage.global);
        S.storage.screen = Object.assign({}, o.storage.screen);
      }
      if (o.sceneClock) {
        // offline renders: wall-clock time advances with scene time, not with how fast frames are made
        const Real = Date, t0 = Real.now(), now = () => t0 + S.now * 1000;
        globalThis.Date = class extends Real {
          constructor(...a) { if (a.length) super(...a); else super(now()); }
          static now() { return now(); }
        };
      }
    },
    addLayer(json) { addLayer(JSON.parse(json)); },
    prepare(id, layer, prop, overridesJson) {
      const entry = byKeyOrName(layer) || addLayer({ name: layer });
      const rec = { id, entry, prop, ns: null, overrides: JSON.parse(overridesJson || 'null') || {}, props: null, kinds: {}, bindings: {}, disabled: false };
      S.scripts.set(id, rec);
      enter(rec);
    },
    attach(id, ns) { S.scripts.get(id).ns = ns; },
    invoke(id, name, argJson) {
      const rec = S.scripts.get(id);
      if (!rec || rec.disabled || !rec.ns) return undefined;
      const f = rec.ns[name];
      if (typeof f !== 'function') return undefined;
      enter(rec);
      const out = f(argJson === undefined || argJson === null ? undefined : revive(JSON.parse(argJson)));
      if (out === undefined || out === null) return undefined;
      if ((name === 'update' || name === 'init') && rec.prop in rec.entry.state && rec.prop !== 'name') {
        // Keep the layer in sync with the scripted property so other scripts read the live value.
        const n = VEC_FIELDS[rec.prop];
        rec.entry.state[rec.prop] = n ? toArr(out, n) : out;
      }
      return JSON.stringify(out);
    },
    beginFrame(json) {
      const f = JSON.parse(json);
      engine.frametime = f.frametime;
      engine.runtime = S.now = f.runtime;
      const d = new Date();
      engine.timeOfDay = (d.getHours() * 3600 + d.getMinutes() * 60 + d.getSeconds() + d.getMilliseconds() / 1000) / 86400;
      input.cursorWorldPosition = new Vec3(...f.cursorWorld);
      input.cursorScreenPosition = new Vec2(...f.cursorScreen);
      for (const { buf } of S.audio) {
        resample(f.left, buf.left);
        resample(f.right, buf.right);
        for (let i = 0; i < buf.resolution; i++) buf.average[i] = (buf.left[i] + buf.right[i]) / 2;
      }
      advanceAnimations(f.frametime);
      const due = [...S.timers.entries()].filter(([, t]) => t.due <= S.now + 1e-9).sort((a, b) => a[1].due - b[1].due);
      return JSON.stringify(due.map(([id, t]) => [id, t.owner]));
    },
    fireTimer(tid) {
      const t = S.timers.get(tid);
      if (!t) return;
      if (t.every > 0) t.due = Math.max(t.due + t.every, S.now + 1e-6);
      else S.timers.delete(tid);
      const rec = S.scripts.get(t.owner);
      if (rec && rec.disabled) return;
      if (rec) enter(rec);
      t.cb();
    },
    cursor(kind, json) {
      const ev = JSON.parse(json);
      input.cursorWorldPosition = new Vec3(ev.worldPosition);
      input.cursorScreenPosition = new Vec2(ev.screenPosition);
      if (kind === 'cursorDown') input.cursorLeftDown = true;
      if (kind === 'cursorUp') input.cursorLeftDown = false;
    },
    setUser(json) {
      const changes = {};
      for (const [k, v] of Object.entries(JSON.parse(json))) changes[k] = S.user[k] = unwrapUser(v);
      for (const rec of S.scripts.values()) {
        if (!rec.props) continue;
        for (const [prop, key] of Object.entries(rec.bindings)) {
          if (!(key in changes)) continue;
          const v = changes[key];
          rec.props[prop] = rec.kinds[prop] === 'addColor' && typeof v === 'string' ? new Vec3(v) : v;
        }
      }
      return JSON.stringify(changes);
    },
    drain() {
      const out = [...S.dirty].map((n) => S.layers.get(n).state);
      S.dirty.clear();
      return JSON.stringify(out);
    },
    disable(id) {
      const rec = S.scripts.get(id);
      if (rec) rec.disabled = true;
      for (const [tid, t] of S.timers) if (t.owner === id) S.timers.delete(tid);
      S.audio = S.audio.filter((a) => a.owner !== id);
    },
    remove(id) { API.disable(id); S.scripts.delete(id); },
    flags() {
      return JSON.stringify({
        audio: S.audio.some((a) => a.owner === -1 || liveOwner(a.owner)),
        media: anyExport('media'),
        cursor: anyExport('cursor'),
      });
    },
    storage() { return JSON.stringify(S.storage); },
    // Ended callbacks run as due-now timers, so they get the same budget and fault handling.
    videoProgress(name, position, duration, playing) {
      const e = byKeyOrName(name);
      if (e) {
        e.videoPosition = position;
        e.videoDuration = duration;
        e.state.playing = playing;
      }
    },
    videoEnded(name) {
      const e = byKeyOrName(name);
      for (const { owner, cb } of (e && e.ended) || []) {
        const prev = S.current;
        S.current = owner;
        addTimer(cb, 0, false);
        S.current = prev;
      }
    },
    setCamera(json) { Object.assign(camera, JSON.parse(json)); camera.dirty = false; },
    takeCamera() {
      if (!camera.dirty) return undefined;
      camera.dirty = false;
      return JSON.stringify({ eye: camera.eye, center: camera.center, up: camera.up });
    },
  });

  function resample(src, dst) {
    const n = src.length, m = dst.length;
    if (!n) { dst.fill(0); return; }
    for (let i = 0; i < m; i++) {
      const lo = Math.floor((i * n) / m), hi = Math.max(lo + 1, Math.floor(((i + 1) * n) / m));
      let s = 0;
      for (let j = lo; j < hi; j++) s += src[j];
      dst[i] = s / (hi - lo);
    }
  }

  Object.defineProperty(G, '__wf', { value: API, writable: false, enumerable: false, configurable: false });
})();
