// wallpaper frame page bridge: Wallpaper Engine web API compatibility, FPS cap and pause.
// Injected before any page script. Rust fills in the two constants below.
(() => {
  'use strict';
  if (window.__wallpaperFrame) return;
  const START_FPS = /*FPS*/0;
  const START_PROPS = /*PROPS*/{};

  const state = {
    fps: START_FPS,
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
  const giveEverything = () => {
    if (hasKeys(state.general)) giveGeneral(Object.assign({}, state.general));
    if (hasKeys(state.userProps)) giveUser(Object.assign({}, state.userProps));
    const l = state.listener;
    if (state.paused && l && typeof l.setPaused === 'function') safely(l.setPaused, l, true);
  };
  Object.defineProperty(window, 'wallpaperPropertyListener', {
    configurable: true,
    enumerable: true,
    get: () => state.listener,
    set: (value) => {
      state.listener = value || null;
      // Before load the load handler delivers; after load a late listener gets a replay.
      if (state.listener && state.loaded) later(giveEverything);
    },
  });
  window.addEventListener('load', () => {
    state.loaded = true;
    later(giveEverything);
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

  // ---- frame cap and pause ---------------------------------------------------------------
  const nativeFrame = window.requestAnimationFrame.bind(window);
  let waiting = new Map();
  let nextTicket = 1;
  let lastRun = 0;
  let armed = false;
  const tick = (now) => {
    armed = false;
    if (state.paused || waiting.size === 0) return;
    const gap = state.fps > 0 ? 1000 / state.fps : 0;
    if (gap && now - lastRun < gap - 1) { arm(); return; }
    lastRun = now;
    const due = waiting;
    waiting = new Map();
    for (const cb of due.values()) safely(cb, window, now);
  };
  const arm = () => {
    if (!armed && !state.paused) { armed = true; nativeFrame(tick); }
  };
  window.requestAnimationFrame = (cb) => {
    const ticket = nextTicket++;
    waiting.set(ticket, cb);
    arm();
    return ticket;
  };
  window.cancelAnimationFrame = (ticket) => { waiting.delete(ticket); };

  let heldMedia = [];
  const freezeCss = document.createElement('style');
  freezeCss.textContent = '*,*::before,*::after{animation-play-state:paused!important}';
  const setPaused = (paused) => {
    paused = !!paused;
    if (paused === state.paused) return;
    state.paused = paused;
    if (paused) {
      heldMedia = Array.from(document.querySelectorAll('video,audio')).filter((m) => !m.paused);
      heldMedia.forEach((m) => m.pause());
      (document.head || document.documentElement).appendChild(freezeCss);
    } else {
      freezeCss.remove();
      heldMedia.forEach((m) => { const p = m.play(); if (p && p.catch) p.catch(() => {}); });
      heldMedia = [];
      arm();
    }
    const l = state.listener;
    if (l && typeof l.setPaused === 'function') safely(l.setPaused, l, paused);
  };

  // ---- host side entry points (called from Rust through ExecuteScript) -------------------
  Object.defineProperty(window, '__wallpaperFrame', {
    value: Object.freeze({
      userProperties(changes) {
        Object.assign(state.userProps, changes);
        if (state.loaded) giveUser(changes);
      },
      generalProperties(changes) {
        Object.assign(state.general, changes);
        if (state.loaded) giveGeneral(changes);
      },
      audio(samples) {
        if (state.paused) return;
        for (const sink of state.audioSinks) safely(sink, window, samples);
      },
      media(kind, event) {
        if (!(kind in state.mediaSinks)) return;
        state.mediaLast[kind] = event;
        for (const sink of state.mediaSinks[kind]) safely(sink, window, event);
      },
      pause: setPaused,
      frameCap(fps) {
        state.fps = Math.max(0, Number(fps) || 0);
      },
    }),
  });

  window.__wallpaperFrame.userProperties(START_PROPS);
  if (START_FPS > 0) window.__wallpaperFrame.generalProperties({ fps: START_FPS });
})();
