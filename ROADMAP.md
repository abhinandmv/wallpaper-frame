# wallpaper frame roadmap

Goal: a complete, lightweight wallpaper engine for Windows, written from scratch.

Status: [x] done · [~] in progress · [ ] not started

## Milestone 1 — core engine (this round)
- [x] Video wallpaper behind icons, hardware decode, cover fit, loop, mute (app)
- [x] Pause while a fullscreen app is in front, tray menu, reattach after Explorer restart (app)
- [x] Settings file: atomic save, clamping invalid values, playlists, per-app rules, per-monitor choices, per-wallpaper audio overrides (`wf-settings`)
- [x] Fit modes (cover, contain, stretch, center, ultrawide) and layouts (per-monitor, clone, span) (`wf-fit`)
- [x] Image wallpapers: PNG, JPG, BMP, WebP, TIFF, animated GIF (`wf-images`)
- [x] Start with Windows, global hotkeys (Ctrl+Alt+P pause, M mute, N next), single instance that wakes the first copy (`wf-system`)
- [x] Pause rules: per-monitor fullscreen, battery and battery saver, per-app Pause/KeepRunning/Mute (`wf-pause`)
- [x] Wallpaper library: project.json, JSON with comments, type inference, path-traversal blocking, library scan, Steam libraryfolders.vdf (`wf-library`)
- [x] Wire all of the above into the app: playback speed 0.25–2.0x, sound/volume, playlists with Next, image rendering, Library menu, lock/display-off pause, memory trimming

## Milestone 2 — web and app wallpapers
- [x] Web (HTML/JS) wallpapers in WebView2, sandboxed local protocol, FPS cap, WE web API properties/audio/media shim (`wf-web`, wired into the app)
- [x] Application (.exe) wallpapers kept in a job object, asked once per program (`wf-appwall`, wired into the app)
- [~] Media byte-range streaming for web video (in `wf-web` with unit tests; not yet checked with a real video page)

## Milestone 3 — audio and media awareness
- [x] System audio capture (WASAPI loopback), spectrum/FFT with auto gain (`wf-audio`; fed to web pages ~30/s, runs only while one plays)
- [~] Windows media info (now playing, timeline) (`wf-media`, forwarded to web pages; not yet checked with a live player)
- [ ] Wallpaper sound playback with volume/pause (`SoundPlayer` is ready in `wf-audio`; first user will be scenes, which carry their own sound files)

## Milestone 4 — manager window
- [x] Manager UI: library grid, previews, settings, per-monitor pickers, playlists, accent colours (`wf-manager`, wired into the app; opens from the tray, double-click or a second copy)
- [x] Import .zip/.7z wallpapers safely (zip-slip blocking) (`wf-import`; tray **Import…**, checked live with a good and a zip-slip archive)
- [~] Free online sources (Wallhaven, NASA, Wikimedia) with host allow-list (`wf-workshop`; live search checked for all three; download wired but not yet run against a real picture)
- [~] Steam Workshop browsing and subscription watcher (live browsing checked; subscribe opens Steam; the watcher runs but hasn't yet been seen reacting to a real subscription)
- [x] Background worker process supervised in a job object (`wf-worker`, wired into the app: the tray/manager process starts `wallpaper-frame.exe --worker`, which owns all drawing; state is replayed after a crash; given up after 5 crashes in 5 minutes with a tray **Restart wallpapers** item; checked live: worker killed with `/F` comes back in ~0.65 s with its wallpaper, `taskkill` without `/F` stops both in ~0.4 s)
- [~] Updates from GitHub Releases with trusted-host check and signature check (`wf-update`, wired into the app: start-up finish/rollback, daily and manual checks, Install → download with progress → restart; checked live up to "Updates aren't set up yet", since no release signing key is built in and the repo is private)

## Milestone 5 — Wallpaper Engine scenes
- [ ] .pkg archives, .tex textures (DXT1/3/5, LZ4, R8/RG88, embedded PNG/MP4)
- [ ] scene.json, materials, effects, particles, user properties
- [ ] GPU renderer: layers, multi-pass effects, particles, sprites, text, 3D models, puppets, lighting
- [ ] Shader translation to HLSL
- [ ] SceneScript (JavaScript) runtime with timeouts and audio/media APIs

- [x] Scenes shown as wallpapers in the app (`wf-render` into each monitor's surface): quality knobs (render scale, fps, detail) and the frame-time governor, audio spectrum for audio-reactive scenes, now-playing for scripts, cursor and desktop clicks, scene sounds with Mute/volume following each sound node's mode (loop through files, random file after a random pause, single), one renderer per scene shared by every monitor showing it, loaded off the worker's loop thread, user properties with live updates, pause rules (checked live with three workshop scenes)

## Milestone 6 — Live2D
- [~] Cubism 3/4/5 models: masks, physics, blink, breathing, idle motions, cursor tracking, hit areas (`wf-live2d`, wired into the app with cursor tracking, desktop clicks, background colour and pause; checked live only with a synthetic model, as there is no real model on the test PC)

## Milestone 7 — CLI and quality
- [ ] Command line (run, list, inspect, render-to-PNG, compare images)
- [x] Quality presets, iGPU preference, memory trimming (`wf-quality`: Auto/fixed presets from tray and manager, GPU policy or a specific adapter, knobs applied to video decode size, GIF/web/scene frame rates, image sizes and scene resolution; GPU switching checked live on an RTX 5080 + Radeon iGPU machine)
