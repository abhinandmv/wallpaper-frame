<p align="center"><img src="assets/logo-256.png" width="128" alt="wallpaper frame logo"></p>

# wallpaper frame

A lightweight wallpaper engine for Windows 10/11, written in Rust.

- Shows **videos** (MP4/H.264/HEVC and anything Media Foundation plays), **still images**
  (PNG, JPG, BMP, TIFF, WebP) and **animated GIFs** behind the desktop icons.
- **Web wallpapers** (an `.html` file, or a folder whose `project.json` says `"type": "web"`) run in
  Microsoft Edge WebView2 from a private origin, one page per monitor. Pages get their
  `project.json` user properties at start, a frame cap (tray **Web frame rate**: 15/30/60/uncapped),
  the system audio spectrum about 30 times a second and now-playing info, through the usual
  Wallpaper Engine web API (`wallpaperRegisterAudioListener`, `wallpaperPropertyListener`,
  `wallpaperRegisterMedia*Listener`). Audio capture and now-playing run only while a page plays.
- **Wallpaper Engine scenes** (a workshop folder whose `project.json` says `"type": "scene"`, or
  its `scene.json` / `scene.pkg`) are drawn with Direct3D 11 by `wf-render` straight into the
  monitor's surface. Scenes get the cursor position and desktop clicks, their user properties
  (changes from the manager apply live), the system audio spectrum when `project.json` says they
  react to sound, now-playing info for their scripts, and their own sound files, which follow
  Mute, volume and per-wallpaper sound settings. One scene renderer runs per monitor.
- **Live2D models** (Cubism 3/4/5: a `.model3.json`, or a folder whose `project.json` says
  `"type": "live2d"`) render with `wf-live2d`: idle motions, blinking, breathing, physics, the
  model looking at the mouse, and tap motions when you click the desktop over a hit area. The
  background colour comes from a `project.json` property whose key mentions "background".
- **Quality**: tray **Quality ▸** Auto/Low/Medium/High/Ultra and **GPU ▸** Auto/Power saving/High
  performance (a specific graphics card can be picked on the manager's Performance page, which
  also shows the card in use and the preset in effect). Auto picks a preset from the GPU, the
  monitors and battery state; presets set the frame rate of scenes, models and GIFs, the web frame
  rate, scene render resolution and detail, the largest video decode height and image size.
  While scenes or models run slow, the preset steps down on its own and climbs back later.
- **Updates**: once a day (when **Check for updates** is on) and from the manager's **Check now**,
  GitHub Releases is asked for a newer version. Nothing installs without you clicking **Install**
  (manager, or the tray item that appears); the download is checked (SHA-256 and signature), and
  the app restarts into the new version, rolling back if it doesn't start. Until a release signing
  key is built in, checking says "Updates aren't set up yet."
- **Program wallpapers** (an `.exe`, or `"type": "application"`): the program runs inside a job
  object (it is closed with us), its window is embedded behind the icons, and pausing suspends it.
  The first time a program is used wallpaper frame asks before running it; approvals are kept in
  `%APPDATA%\wallpaper-frame\approved-apps.json`.
- Uses only what ships with Windows: Media Foundation for hardware video decoding,
  Windows Imaging Component for images, Direct2D + DirectComposition for drawing,
  and the Edge WebView2 Runtime (part of Windows 11) for web wallpapers. No extra DLLs.
- Fit modes: Fill (crop), Fit (black bars), Stretch, Center. Layouts: a different wallpaper per
  monitor, the same on every monitor, or one wallpaper spanned across all of them.
  Monitors showing the same wallpaper share one decoder.
- Pauses on its own while an app is fullscreen (only on that monitor, or everywhere), on battery
  or battery saver, while the PC is locked or the display is off, and per app
  (`app_rules`: pause / keep running / mute). Still images use no CPU or GPU after the first draw.
- Sound is muted on first run; volume, mute and per-wallpaper overrides come from settings.
- Playlists per monitor with an interval and optional shuffle (every item once before repeating).
- **Manager window** (tray **Open wallpaper frame…**, double-click the tray icon, or start the app
  again while it runs): a library grid with thumbnails, favourites and search; set a wallpaper on
  one monitor or all; per-wallpaper settings for web wallpapers (saved, and sent to a running page
  right away); monitors, playlists, pause rules, sound, speed, fit and layout; extra library
  folders; Steam Workshop browsing (subscribing hands the item to your Steam client, and the
  library follows Steam's changes on its own); free pictures from Wallhaven, NASA and Wikimedia
  Commons, downloaded with progress and cancel. Imports and downloads live in
  `%LOCALAPPDATA%\wallpaper-frame\downloads`, and only those can be deleted from the manager (to the
  Recycle Bin). Closing the window shuts down its WebView2 processes.
- **Import…** (tray): copies a video, picture, page, `.zip` or `.7z` into the library. Archives are
  unpacked safely: paths that try to escape, links, zip bombs and oversized archives are refused.
- Tray menu (right-click the icon): **Open wallpaper frame…**, **Choose file…** (also `.html`, `project.json`, `.model3.json`, `scene.pkg`, `.exe`), **Import…**,
  **Library ▸** (videos, pictures, web pages, programs, scenes and Live2D models from your Videos and Pictures folders and installed Wallpaper Engine workshop items), **Next**,
  **Pause/Resume**, **Mute**, **Fit ▸**, **Layout ▸**, **Speed ▸** (0.25x–2x), **Web frame rate ▸**,
  **Quality ▸**, **GPU ▸**, **Pause when an app is fullscreen**, **Start with Windows**, **Exit**.
  In the per-monitor layout a wallpaper picked from the tray goes to the monitor under the mouse.
- Hotkeys: **Ctrl+Alt+P** pause, **Ctrl+Alt+M** mute, **Ctrl+Alt+N** next (playlist, or next Library item).
- One copy at a time: starting it again opens the running copy's manager window.
- Closes cleanly on `taskkill` (without `/F`, also while the manager is open), sign-out and shutdown.
- Runs at below-normal priority and trims its memory after loading and while paused.
- Two processes: the tray / manager / settings process stays small (about 20 MB working set,
  5 MB private), and a supervised worker (the same exe with `--worker`, kept in a job object)
  does all the drawing. If the worker crashes or hangs it is restarted within a second or so
  and the wallpapers come back; after 5 crashes in 5 minutes it is left stopped and the tray
  menu offers **Restart wallpapers**. Crash dumps and a restart log go to
  `%LOCALAPPDATA%\wallpaper-frame\crashes`.

## Build and run

```powershell
cargo build --release -p wallpaper-frame
.\target\release\wallpaper-frame.exe "C:\path\to\video.mp4"   # or an image / GIF
.\target\release\wallpaper-frame.exe --tray                     # start quietly in the tray
```

Run it without a path to reuse the last wallpaper, or to pick one.

## Settings

`%APPDATA%\wallpaper-frame\settings.json` (written by the tray menu; safe to edit while the app is
closed). Besides what the menu sets it holds per-monitor choices (`screens`, keyed by
`\\.\DISPLAY1`… or `*` for all monitors), `playlists`, `app_rules` and per-wallpaper
`sound_tweaks`, plus what the manager sets: `library_folders`, `favourites`, `pause_maximized` and
`property_values` (per-wallpaper user settings), `quality_mode` (`auto` or `fixed`, which uses
`quality`) and `gpu_policy` (`auto`, `power_saving`, `high_performance` or `{ "adapter": <LUID> }`). Unknown or out-of-range values fall back to defaults.

## Code layout

- `crates/app` – the program: `main.rs` (startup and loop; `--worker` branches into `worker.rs`),
  `app.rs` (UI process: state, pause decisions, commands, what the worker is told),
  `worker.rs` (the worker process: monitors, surfaces and every wallpaper that draws),
  `app/hub.rs` (manager window, background searches, downloads, imports, Workshop watcher),
  `manage.rs` (what each manager request does, pure),
  `plan.rs` (which monitor shows what, pure), `playlist.rs`, `source.rs` (video and image
  sources), `live.rs` (web and program wallpapers, program approvals, now-playing events), `gfx.rs` (scenes and Live2D models, one renderer per wallpaper drawn into each monitor showing it; scene sounds),
  `quality.rs` (settings → presets, what the knobs mean for each source), `gpu.rs` (graphics
  device on the chosen adapter, Direct2D / Direct3D drawing into per-monitor swap chains), `desktop.rs` (embedding
  behind the icons), `tray.rs`, `library.rs`, `system.rs`; `build.rs` embeds `assets/logo.ico` as
  the exe, tray and window icon (with the Windows SDK's `rc.exe`; without it the build is iconless).
- `crates/wf-*` – libraries: settings, fit geometry, image decoding, pause rules, Windows
  integration, wallpaper library, web wallpapers (`wf-web`), program wallpapers (`wf-appwall`),
  audio capture and sound (`wf-audio`), now playing (`wf-media`), the manager window
  (`wf-manager`), Workshop and online sources (`wf-workshop`), safe imports (`wf-import`), scenes (`wf-render`, `wf-scene` and friends), Live2D (`wf-live2d`),
  quality presets and GPU choice (`wf-quality`), updates (`wf-update`), the supervised
  worker process (`wf-worker`).

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT), at your option.

Unless you explicitly state otherwise, any contribution you submit for inclusion in this project, as defined in the Apache-2.0 license, is dual licensed as above, without any additional terms or conditions.
