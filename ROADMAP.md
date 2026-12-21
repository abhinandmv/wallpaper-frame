# wallpaper frame roadmap

Goal: a complete, lightweight wallpaper engine for Windows, written from scratch.

Status: [x] done · [~] implemented, not yet verified against the real thing · [ ] not started

## Milestone 1: core engine
- [x] Video wallpaper behind the icons: hardware decode, fit, loop, mute
- [x] Pause while a fullscreen app is in front, tray menu, reattach after Explorer restarts
- [x] Settings file: atomic save, clamping invalid values, playlists, per-app rules, per-monitor choices, per-wallpaper sound overrides (`wf-settings`)
- [x] Fit modes and layouts: per monitor, same on every monitor, span (`wf-fit`)
- [x] Image wallpapers: PNG, JPG, BMP, WebP, TIFF, animated GIF (`wf-images`)
- [x] Start with Windows, global hotkeys, single instance that wakes the first copy (`wf-system`)
- [x] Pause rules: per-monitor fullscreen, battery and battery saver, per-app pause / keep running / mute (`wf-pause`)
- [x] Wallpaper library: project.json, JSON with comments, type inference, path-traversal blocking, Steam libraries (`wf-library`)
- [x] Playback speed, sound and volume, playlists with Next, Library menu, lock / display-off pause, memory trimming

## Milestone 2: web and program wallpapers
- [x] Web wallpapers in WebView2: private origin, frame cap, user properties, audio and media bridge (`wf-web`)
- [x] Program (.exe) wallpapers in a job object, approved once per program (`wf-appwall`)
- [~] Byte-range streaming for video inside web pages (`wf-web`, unit-tested; not yet checked with a real video page)

## Milestone 3: audio and media
- [x] System audio capture (WASAPI loopback) and spectrum with auto gain (`wf-audio`)
- [x] Wallpaper sound playback with volume, mute and pause (`wf-audio`, used by scenes)
- [~] Now playing: title, artist, art, playback state, timeline (`wf-media`; not yet checked with a live media player)

## Milestone 4: manager, Workshop and updates
- [x] Manager window: library grid, thumbnails, favourites, search, per-monitor pickers, playlists, settings (`wf-manager`)
- [x] Safe import of files and .zip/.7z archives (`wf-import`)
- [x] Background worker process supervised in a job object, with restart and state replay (`wf-worker`)
- [x] Steam Workshop browsing; subscribing hands the item to Steam (`wf-workshop`)
- [~] Workshop subscription watcher (runs; not yet seen reacting to a real subscription)
- [x] Free online sources: Wallhaven, NASA, Wikimedia Commons search with a host allow-list
- [~] Downloading a full-size online image (wired with progress and cancel; not yet run against a real picture)
- [x] Updater: check, SHA-256 and Ed25519 verification, staging, swap and rollback (`wf-update`)
- [~] Installing a real release end to end (needs a signing key in `RELEASE_PUBLIC_KEY` and a published release)
- [x] Release tool: portable zip, SHA256SUMS, signing, verification, notes (`wf-release`, `cargo release-pack`)

## Milestone 5: Wallpaper Engine scenes
- [x] `.pkg` archives, `.tex` textures (block-compressed, LZ4, embedded images and video, sprite sheets), `.mdl` models (`wf-pkg`)
- [x] Scene model: scene.json, materials, effects, particles, user properties, dynamic values, timelines (`wf-scene`)
- [x] Direct3D 11 renderer: layers, multi-pass effects, particles, text, 3D models, video textures, offscreen capture (`wf-render`, `wf-particles`)
- [x] Skeletal animation: layer blending, skinning, morph weights (`wf-puppet`)
- [x] Shader translation to HLSL (`wf-shader`; 99.8% of stock shaders translate)
- [x] SceneScript runtime: sandboxed QuickJS with time and memory budgets (`wf-script`)
- [x] Scenes as wallpapers: quality knobs, frame-time governor, audio-reactive input, now-playing for scripts, cursor and clicks, scene sounds, user properties with live updates, one renderer shared by every monitor showing a scene (68 of 68 local scenes load and render in tests)

## Milestone 6: Live2D
- [x] Cubism 3/4/5 loader, animator and Direct3D 11 renderer: masks, physics, blinking, breathing, idle motions, cursor tracking, hit areas (`wf-live2d`, clean-room)
- [~] Live2D on a real model (so far checked only with synthetic models)

## Milestone 7: CLI and quality
- [x] Command-line tool: list, info, pkg, tex, mdl, scene info, shader check, render to PNG, compare, scripts check (`wf-cli`)
- [x] Quality presets, Auto mode, frame-time governor, GPU policy or a specific adapter (`wf-quality`)

## Next
- [ ] GPU morph targets for scene models (morphs are applied on the CPU today)
- [ ] `MORPHING_MODIFIERS` shader support
- [ ] Remaining Live2D features: glue, blend shapes, multiply/screen colours
- [ ] Per-monitor scene audio
- [ ] Installer (today: portable zip)
- [ ] Localisation of the tray and manager
- [ ] Accessibility review of the manager window
