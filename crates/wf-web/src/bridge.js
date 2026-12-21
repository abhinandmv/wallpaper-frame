// wallpaper frame page bridge: Wallpaper Engine web API compatibility, FPS cap and pause.
// Injected before any page script. Rust fills in the two constants below.
(() => {
  'use strict';
  if (typeof window.__wfHost === 'function') return;
  const START_FPS = /*FPS*/0;
  const START_PROPS = /*PROPS*/{};

  const state = {
    fps: START_FPS,
    speed: 1,
    paused: false,
    loaded: false,
    listener: null,
    userProps: {},
    general: {},
    audioSinks: [],
    mediaSinks: { status: [], properties: [], thumbnail: [], playback: [], timeline: [] },
    mediaLast: {},
  };

  const safely = (fn, self, ...args) => {
    try { fn.apply(self, args); } catch (err) { console.error('[wallpaper frame]', err); }
  };
  const later = (fn) => setTimeout(fn, 0);
  const hasKeys = (o) => Object.keys(o).length > 0;

  // ---- user / general properties -------------------------------------------------
  const giveUser = (changes) => {
    const l = state.listener;
    if (l && typeof l.applyUserProperties === 'function') safely(l.applyUserProperties, l, changes);
  };
  const giveGeneral = (changes) => {
    const l = state.listener;
    if (l && typeof l.applyGeneralProperties === 'function') safely(l.applyGeneralProperties, l, changes);
  };
  // A listener assigned after load missed the first delivery, so it gets the current state
  // on its own. One assigned earlier is served by the load handler below.
  const catchUp = (l) => {
    if (l !== state.listener) return; // replaced again before we got to it
    const general = Object.assign({}, state.general);
    const user = Object.assign({}, state.userProps);
    if (hasKeys(general)) giveGeneral(general);
    if (hasKeys(user)) giveUser(user);
    if (state.paused && typeof l.setPaused === 'function') safely(l.setPaused, l, true);
  };
  Object.defineProperty(window, 'wallpaperPropertyListener', {
    configurable: true,
    enumerable: true,
    get() { return state.listener; },
    set(next) {
      state.listener = next || null;
      if (state.loaded && state.listener) {
        const l = state.listener;
        later(() => catchUp(l));
      }
    },
  });
  window.addEventListener('load', () => {
    state.loaded = true;
    if (state.listener) {
      const l = state.listener;
      later(() => catchUp(l));
    }
  }, { once: true });

  // ---- audio ------------------------------------------------------------------------
  window.wallpaperRegisterAudioListener = (sink) => {
    if (typeof sink === 'function') state.audioSinks.push(sink);
  };

  // ---- media integration --------------------------------------------------------------
  window.wallpaperMediaIntegration = Object.freeze({
    PLAYBACK_STOPPED: 0,
    PLAYBACK_PLAYING: 1,
    PLAYBACK_PAUSED: 2,
  });
  const mediaRegistrars = [
    ['wallpaperRegisterMediaStatusListener', 'status'],
    ['wallpaperRegisterMediaPropertiesListener', 'properties'],
    ['wallpaperRegisterMediaThumbnailListener', 'thumbnail'],
    ['wallpaperRegisterMediaPlaybackListener', 'playback'],
    ['wallpaperRegisterMediaTimelineListener', 'timeline'],
  ];
  for (const [name, kind] of mediaRegistrars) {
    window[name] = (sink) => {
      if (typeof sink !== 'function') return;
      state.mediaSinks[kind].push(sink);
      if (kind in state.mediaLast) later(() => safely(sink, window, state.mediaLast[kind]));
    };
  }
  // No file pool behind this yet: answer with an empty path so pages keep going.
  window.wallpaperRequestRandomFileForProperty = (property, reply) => {
    if (typeof reply === 'function') later(() => safely(reply, window, property, ''));
  };

  // ---- speed ------------------------------------------------------------------------------
  // The page sees a clock that runs at `state.speed`: animation-frame timestamps and
  // performance.now() follow it, and CSS animations and media play at that rate.
  const realNow = performance.now.bind(performance);
  let clockBase = realNow();
  let clockStart = clockBase;
  const pageNow = (real) => clockStart + (real - clockBase) * state.speed;
  performance.now = () => pageNow(realNow());
  const rateOf = (target) => {
    if (target && 'playbackRate' in target) {
      try { target.playbackRate = state.speed; } catch (err) { /* read-only on some elements */ }
    }
  };
  const applyRate = () => {
    if (typeof document.getAnimations === 'function') document.getAnimations().forEach(rateOf);
    document.querySelectorAll('video,audio').forEach(rateOf);
  };
  // Animations and media that start later get the rate as they start.
  ['animationstart', 'transitionrun', 'play'].forEach((t) => document.addEventListener(t, (e) => {
    if (state.speed === 1) return;
    rateOf(e.target);
    if (e.target && typeof e.target.getAnimations === 'function') e.target.getAnimations().forEach(rateOf);
  }, true));
  const setSpeed = (speed) => {
    speed = Math.min(2, Math.max(0.1, Number(speed) || 1));
    const real = realNow();
    clockStart = pageNow(real);
    clockBase = real;
    state.speed = speed;
    applyRate();
  };

  // ---- frame cap and pause ---------------------------------------------------------------
  // Callbacks queue up as [id, fn] pairs; one real frame drains the queue once the cap allows.
  const realFrame = window.requestAnimationFrame.bind(window);
  let queue = [];
  let lastId = 0;
  let lastDrain = -Infinity;
  let scheduled = false;
  const drain = (now) => {
    scheduled = false;
    if (state.paused || !queue.length) return;
    const minGap = state.fps > 0 ? 1000 / state.fps : 0;
    // 1ms of slack so a 60 Hz display still hits a 60 fps cap.
    if (now - lastDrain + 1 < minGap) { schedule(); return; }
    lastDrain = now;
    const batch = queue;
    queue = [];
    const pageTime = pageNow(now);
    batch.forEach(([, fn]) => safely(fn, window, pageTime));
  };
  const schedule = () => {
    if (scheduled || state.paused) return;
    scheduled = true;
    realFrame(drain);
  };
  window.requestAnimationFrame = function (fn) {
    lastId += 1;
    queue.push([lastId, fn]);
    schedule();
    return lastId;
  };
  window.cancelAnimationFrame = function (id) {
    queue = queue.filter(([queued]) => queued !== id);
  };

  // Pausing stops running Web Animations (CSS animations and transitions included) through
  // the API; one that starts while we are frozen is caught by its start event and paused too.
  const START_EVENTS = ['animationstart', 'transitionrun'];
  let stopped = { media: [], anims: [] };
  const holdStarting = (e) => {
    const el = e.target;
    if (!el || typeof el.getAnimations !== 'function') return;
    el.getAnimations()
      .filter((a) => a.playState === 'running')
      .forEach((a) => { a.pause(); stopped.anims.push(a); });
  };
  const freeze = () => {
    const anims = typeof document.getAnimations === 'function'
      ? document.getAnimations().filter((a) => a.playState === 'running')
      : [];
    anims.forEach((a) => a.pause());
    const media = [...document.querySelectorAll('video,audio')].filter((m) => !m.paused);
    media.forEach((m) => m.pause());
    stopped = { media, anims };
    START_EVENTS.forEach((t) => document.addEventListener(t, holdStarting, true));
  };
  const thaw = () => {
    START_EVENTS.forEach((t) => document.removeEventListener(t, holdStarting, true));
    stopped.anims.forEach((a) => safely(a.play, a));
    stopped.media.forEach((m) => { const p = m.play(); if (p && p.catch) p.catch(() => {}); });
    stopped = { media: [], anims: [] };
  };
  const setPaused = (paused) => {
    paused = !!paused;
    if (paused === state.paused) return;
    state.paused = paused;
    if (paused) freeze(); else { thaw(); schedule(); }
    const l = state.listener;
    if (l && typeof l.setPaused === 'function') safely(l.setPaused, l, paused);
  };

  // ---- host side entry point (Rust sends `__wfHost("event", arg)` through ExecuteScript) ----
  const onHost = {
    props(changes) {
      Object.assign(state.userProps, changes);
      if (state.loaded) giveUser(changes);
    },
    general(changes) {
      Object.assign(state.general, changes);
      if (state.loaded) giveGeneral(changes);
    },
    audio(samples) {
      if (!state.paused) state.audioSinks.forEach((sink) => safely(sink, window, samples));
    },
    media([kind, event]) {
      const sinks = state.mediaSinks[kind];
      if (!sinks) return;
      state.mediaLast[kind] = event;
      sinks.forEach((sink) => safely(sink, window, event));
    },
    pause: setPaused,
    speed: setSpeed,
    fps(cap) {
      state.fps = Math.max(0, Number(cap) || 0);
    },
  };
  Object.defineProperty(window, '__wfHost', {
    value: (event, arg) => {
      if (Object.prototype.hasOwnProperty.call(onHost, event)) onHost[event](arg);
    },
  });

  window.__wfHost('props', START_PROPS);
  if (START_FPS > 0) window.__wfHost('general', { fps: START_FPS });
})();
