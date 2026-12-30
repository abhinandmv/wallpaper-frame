<p align="center">
  <img src="assets/logo-256.png" width="128" alt="wallpaper frame logo">
</p>

<h1 align="center">wallpaper frame</h1>

<p align="center">A lightweight live-wallpaper engine for Windows 10 and 11, written in Rust.</p>

<p align="center">
  <a href="https://abhinandmv.github.io/wallpaper-frame/">Website</a> ·
  <a href="https://github.com/abhinandmv/wallpaper-frame/releases/latest">Download</a> ·
  <a href="https://github.com/abhinandmv/wallpaper-frame/issues">Report a problem</a>
</p>

<p align="center">
  <a href="https://github.com/abhinandmv/wallpaper-frame/releases/latest"><img src="https://img.shields.io/github/v/release/abhinandmv/wallpaper-frame" alt="Latest release"></a>
  <img src="https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue" alt="License: MIT OR Apache-2.0">
  <img src="https://img.shields.io/badge/platform-Windows%2010%20%7C%2011-0078d4" alt="Platform: Windows 10 | 11">
  <img src="https://img.shields.io/badge/language-Rust-b7410e" alt="Language: Rust">
</p>

<p align="center">
  <img src="docs/screenshots/desktop-page.png" width="820" alt="The wallpaper frame window on its Desktop page: a preview of the monitor with a wallpaper and widgets on it, a row of widgets to add below, and the wallpaper's settings beside it">
</p>

## What it is

wallpaper frame puts videos, images, GIFs, web pages, programs, Wallpaper Engine scenes and
Live2D models behind your desktop icons, with widgets such as a clock, system readings and
what's playing on top of them. It lives in the tray, pauses itself when you don't need
it, and splits into a small UI process and a supervised worker that does all the drawing. It
uses Windows' own media, imaging and graphics APIs, so there are no extra DLLs to ship.

## Install

Download the latest version from
[Releases](https://github.com/abhinandmv/wallpaper-frame/releases/latest):

- **`wallpaperframe_installer.exe`** (recommended). One setup window walks you through it:
  - **Install** puts the app in `%LOCALAPPDATA%\Programs\wallpaper frame`, or
    **Change location…** picks another folder (the app gets its own `wallpaper frame` folder
    inside it).
  - **Create a desktop shortcut** is ticked by default; the Start menu shortcut is always added.
  - When it's done, **Start wallpaper frame now** opens the app.
  - It installs for your Windows user only, so it never asks for administrator rights. Running
    a newer installer updates an existing install in place.
- **`wallpaper-frame-X.Y.Z-win64.zip`** (portable). Unzip anywhere and run
  `wallpaper-frame.exe`. Nothing is installed; delete the folder to remove it.

`SHA256SUMS` on the release page lists the checksums of both files.

The installer isn't code-signed yet, so Windows SmartScreen may show "Windows protected your
PC". Click **More info**, then **Run anyway**.

**Uninstall** from **Settings > Apps > Installed apps**. It removes the app and its shortcuts and
keeps your wallpapers folder, unless you tick **Also remove my wallpapers (to the Recycle Bin)
and settings**; even then the wallpapers go to the Recycle Bin, not straight away.

## Features

### Wallpaper types

- **Video**: MP4/H.264/HEVC and anything Media Foundation plays, hardware-decoded at the
  video's full resolution and scaled once with high-quality filtering.
- **Images and GIFs**: PNG, JPG, BMP, TIFF, WebP and animated GIF through Windows Imaging
  Component. Still images use no CPU or GPU after the first draw.
- **Web**: an `.html` file or a `"type": "web"` folder, hosted in Microsoft Edge WebView2 on a
  private origin, one page per monitor. Pages get their user properties, the system audio
  spectrum, now-playing info and a frame cap (15/30/60/uncapped).
- **Programs**: an `.exe` (or `"type": "application"`) runs inside a job object, its window is
  embedded behind the icons and pausing suspends it. You are asked before a program runs the
  first time.
- **Wallpaper Engine scenes**: `scene.pkg` / `scene.json` wallpapers are drawn with Direct3D 11:
  layers, multi-pass effects, particles, text, 3D models with skeletal animation, video textures
  and SceneScript (JavaScript in a sandboxed QuickJS runtime with time and memory limits). Scenes
  get the cursor, desktop clicks, the audio spectrum, now-playing info (title, artist, album
  art) and their own sounds. Clocks, dates and music widgets update live.
- **Live2D**: Cubism 3/4/5 models (`.model3.json`) through a clean-room loader and renderer:
  idle motions, blinking, breathing, physics, looking at the mouse and tap motions on hit areas.

### Your wallpaper folder

- Everything the Library shows lives in one folder: **`wallpapers`, next to the app** (for an
  install, `%LOCALAPPDATA%\Programs\wallpaper frame\wallpapers`). Nothing else on your PC is
  scanned. **Settings > Wallpaper folder > Change…** points it anywhere else.
- **Add wallpapers…** (Library page or tray), or dropping files onto the window, copies videos,
  pictures, GIFs and web pages into it, leaving the originals where they were. `.zip` and `.7z`
  files are unpacked into it. A name that is already taken gets ` (2)`, ` (3)`…
- Updating from an older version moves an existing `Pictures\wallpaper frame` folder into the
  new one once, and your settings (the current wallpaper, favourites, per-wallpaper speed and
  options) follow.
- Twelve original wallpapers (nine pictures and three gently moving web pages) are added once, in
  `Starter`. They are yours to delete; they don't come back.
- **Delete** moves an item to the Recycle Bin and only works inside the wallpaper folder.
- The Library updates on its own; it only shows a message when something couldn't be read.

<p align="center">
  <img src="docs/screenshots/library.png" width="820" alt="The Library page showing the twelve wallpapers that come with the app">
</p>

### Wallpaper Engine and the Steam Workshop

- **Discover > Installed from Steam** lists every Workshop wallpaper Steam has downloaded, including new
  subscriptions, with an **All / Copied / Not copied** filter.
- **Copy all**, or tick the ones you want and **Copy selected**, to keep copies in your
  wallpapers folder (`wallpapers\Workshop\<id>`). Copied wallpapers show in the Library and keep
  working after Wallpaper Engine is uninstalled. The first copy also keeps a private copy of
  Wallpaper Engine's shared assets (`we-assets` next to the app) so scenes still render without
  it. Nothing is copied unless you ask.
- When Wallpaper Engine has wallpapers you haven't copied, the Library shows a banner with
  **Copy all** and **Choose…**. The **×** hides it until something new arrives.
- **Discover > Steam Workshop** searches the Steam Workshop. Subscribing hands the item to your Steam
  client; wallpaper frame never downloads Workshop content itself.
- Without Steam or Wallpaper Engine, the Discover page says what's missing. Your own videos,
  images, GIFs, web pages, Live2D models and online pictures work without either.
- **Discover > Free pictures** searches free pictures from Wallhaven, NASA and Wikimedia Commons, with progress
  and cancel. Downloads land in `Downloads` inside your wallpaper folder.

### Per-wallpaper settings

- Each wallpaper's panel shows its **music** and **time** options (music player, visualizer,
  clock, date, 24-hour format and their colours and sizes), matched in English, Russian and
  Chinese. Other options a wallpaper ships with keep their defaults and stay out of the way.
- **Speed** from 0.1x to 2x: one global speed in Settings, and an own speed per wallpaper. It
  slows or speeds videos, GIFs, scenes (particles, timelines, scripts), Live2D models and web
  pages.
- **Volume** and mute in Settings.

### Desktop widgets

<p align="center">
  <img src="docs/screenshots/widgets.png" width="820" alt="A desktop with a clock, the date, CPU and memory bars and network speed drawn over the wallpaper">
</p>

- Seven widgets: **Clock**, **Date**, **CPU and memory**, **Network speed**, **Battery**,
  **Now playing** and an audio **Visualizer**. They are drawn over any kind of wallpaper and
  behind your desktop icons, and they are the app's own: no skins or scripts to install.
- Add one on the **Desktop** page by clicking its tile under the monitor preview, or drag the
  tile onto the preview. Drag a widget to move it and pull a corner to resize it; it snaps to
  edges, the centre and other widgets. Arrow keys move the selected widget, **Delete** removes it.
- Each widget has its own monitor, size, colour and opacity, and can be switched off without
  removing it. The layout is the same whatever wallpaper is showing and is kept across restarts.
  A widget whose monitor is unplugged moves to the main one until it is back.
- The clock and date follow your Windows time and date format, on the desktop and in the
  preview alike. Each clock can also be set to **12-hour** or **24-hour** time on its own; it
  shows digits only, without AM or PM. On a PC without a battery the Battery widget isn't offered.
- They are light: a widget is redrawn only when what it shows changes, and readings, audio
  capture and now-playing are only running while a visible widget needs them. With no widgets,
  nothing extra runs.
- Widgets stop while the PC is locked, the screen is off or a fullscreen app covers their
  monitor. Pausing wallpapers by hand leaves them running, except the visualizer.

### Arranging desktop widgets

- **Desktop > Arrange on real desktop** opens the monitor itself, full-screen, with your wallpaper
  running a little dimmed behind the widgets. Drag them anywhere and pull a corner to resize.
  They snap to edges, margins, the centre and each other; hold **Alt** to turn that off.
- Keyboard: **Tab** goes through the widgets and buttons, arrow keys move by 1 (with **Shift** by
  10), **Delete** removes. **Done** or **Enter** saves, **Cancel** or **Esc** leaves everything as
  it was. **Show Display N** goes on to the next monitor and keeps your changes.
- Outside this mode clicks go straight through widgets to the desktop.
- Each text widget has its own **Font** and **Boldness** on the Desktop page, next to its size and
  colour. The font list is every font family installed on your PC (none are bundled), each shown
  in its own typeface; type a name to jump to it. Boldness goes from Thin to Black in nine steps;
  a font shows the nearest weight it has. **Default** keeps the look a widget had before: a light
  clock, regular text, a semibold song title. A title stays two steps bolder than the rest. Text
  that gets too wide for its box is drawn smaller so it still fits, and a long song title is cut
  off with an ellipsis.

### Multi-monitor and fit

- Fit modes: Fill (crop), Fit (bars), Stretch, Center.
- Layouts: a different wallpaper per monitor, the same on every monitor, or one spanned across
  all of them. Monitors showing the same wallpaper share one decoder or renderer.
- Playlists per monitor with an interval and optional shuffle.

### Smart pausing

- Pauses while an app is fullscreen (only on that monitor, or everywhere), on battery or battery
  saver, while the PC is locked and while the display is off.
- Per-app rules: pause, keep running or mute when a given program is in front.

### Performance

- **Two processes**: the tray / manager / settings process stays small, and a worker process (the
  same exe with `--worker`, kept in a job object) does all the drawing. A crashed or hung worker
  is restarted within about a second; after 5 crashes in 5 minutes it stays stopped and the tray
  offers **Restart wallpapers**.
- **Quality presets**: Auto, Low, Medium, High and Ultra. Auto picks a preset from the GPU, the
  monitors and battery state, and steps down on its own when scenes run slow. High and Ultra
  decode videos at full resolution; Medium never below your screen's height.
- **GPU choice**: Auto, Power saving, High performance, or a specific graphics card.
- Runs at below-normal priority and trims its memory after loading and while paused.

### Startup, hotkeys and updates

- Opening the app (Start menu, desktop shortcut or the installer) shows the manager window.
  **Start with Windows** starts it quietly in the tray.
- Global hotkeys for pause, mute and next.
- One copy at a time: starting it again brings up the running copy's window.
- **Signed updates** from GitHub Releases are built in (SHA-256 and Ed25519 checks, automatic
  rollback), but aren't switched on yet; see [Known limitations](#known-limitations).

## Requirements

To run:

- Windows 10 or 11, x64.
- [Microsoft Edge WebView2 Runtime](https://developer.microsoft.com/microsoft-edge/webview2/)
  for web wallpapers and the manager window (part of Windows 11; usually present on Windows 10).
- [Wallpaper Engine](https://store.steampowered.com/app/431960/Wallpaper_Engine/) through Steam,
  only for Workshop wallpapers and scenes you haven't copied yet. Nothing from Wallpaper Engine
  is bundled with wallpaper frame; copies are made on your own PC from your own installation.

To build:

- A stable Rust toolchain (edition 2024) with the `x86_64-pc-windows-msvc` target.
- Visual Studio Build Tools (MSVC) and the Windows SDK. The SDK's `rc.exe` embeds the icon and
  the installer's manifest; without it the build still works but the exes have no icon.

## Usage

### Tray menu

Double-click the tray icon (or start the app again) to open the manager window. Right-click it
for the menu:

| Item | What it does |
| --- | --- |
| Open wallpaper frame… | Opens the manager window |
| Restart wallpapers | Shown only after the worker was given up on; starts it again |
| Choose file… | Pick a video, picture, GIF, page or archive; it is copied into the wallpaper folder and shown |
| Add wallpapers… | Copy files or archives into the wallpaper folder |
| Library ▸ | What is in the wallpaper folder |
| Next / Pause / Mute | Same as the hotkeys |
| Fit ▸, Layout ▸, Speed ▸ | Fit mode, monitor layout, playback speed |
| Web frame rate ▸ | 15, 30, 60 fps or uncapped |
| Quality ▸, GPU ▸ | Quality preset and graphics card policy |
| Pause when an app is fullscreen | Toggle |
| Start with Windows | Toggle |
| Exit | Quit both processes |

In the per-monitor layout, a wallpaper picked from the tray goes to the monitor under the mouse.

### Hotkeys

| Keys | Action |
| --- | --- |
| Ctrl+Alt+P | Pause / resume |
| Ctrl+Alt+M | Mute / unmute |
| Ctrl+Alt+N | Next (playlist, or the next library item) |

### Command line

```text
wallpaper-frame.exe [path]     show this wallpaper (video, image, page, scene, model or program)
wallpaper-frame.exe --tray     start quietly in the tray
```

The app closes cleanly on `taskkill` (without `/F`), sign-out and shutdown.

### CLI tool

`wallpaper-frame-cli` (crate `wf-cli`, shipped next to the app) inspects and tests wallpapers
without the app running. Run `wallpaper-frame-cli <command> --help` for details. Exit codes: 0
success, 1 the command ran but failed, 2 bad arguments.

| Command | What it does |
| --- | --- |
| `list [--roots DIR...] [--json]` | List wallpapers (default: the wallpaper folder and installed Workshop items) |
| `info <id\|title\|path> [--json]` | `project.json` details and user properties |
| `pkg list <scene.pkg>` / `pkg extract <scene.pkg> <out_dir>` | List or extract a scene package |
| `tex info <tex>` / `tex png <tex> <out.png>` | Texture header, or decode a texture to PNG |
| `mdl info <mdl>` | Meshes, skeleton and animation clips of a model |
| `scene info <wallpaper> [--json]` | Node, effect, particle and script counts, plus fields not understood |
| `shader check [--assets DIR] [<vert> <frag>]` | Translate and compile one shader pair, or audit all stock shaders |
| `render <wallpaper> <out.png> [--size WxH] [--time S] [--frames N] [--warp] [--media-art IMG]` | Render a scene offscreen to PNG (script clocks follow scene time) |
| `compare <a.png> <b.png> [--diff out.png]` | PSNR, SSIM and pixel differences of two images |
| `scripts check <wallpaper> [--frames N]` | Load and run a scene's SceneScripts |
| `version` | Print the version |

## Settings and data locations

| Path | Contents |
| --- | --- |
| `<app folder>\wallpapers` | The wallpaper folder (default; change it in Settings): your added files, unpacked archives, `Workshop\<id>` copies, online `Downloads` and the `Starter` wallpapers. The only place the manager deletes from (to the Recycle Bin). |
| `<app folder>\we-assets` | Private copy of Wallpaper Engine's shared assets, made with your first Workshop copy |
| `%APPDATA%\wallpaper-frame\settings.json` | All settings. Safe to edit while the app is closed; unknown or out-of-range values fall back to defaults. |
| `%APPDATA%\wallpaper-frame\approved-apps.json` | Programs you allowed to run as wallpapers |
| `%LOCALAPPDATA%\wallpaper-frame\thumbs` | Thumbnails (pruned automatically) |
| `%LOCALAPPDATA%\wallpaper-frame\shader-cache` | Compiled scene shaders |
| `%LOCALAPPDATA%\wallpaper-frame\manager-webview` | WebView2 profile of the manager window |
| `%LOCALAPPDATA%\wallpaper-frame\crashes` | Worker crash dumps and restart log |
| `%LOCALAPPDATA%\wallpaper-frame\updates` | Staged update downloads |

`settings.json` also holds per-monitor choices (`screens`, keyed by `\\.\DISPLAY1`… or `*`),
`playlists`, `app_rules`, `sound_tweaks`, `speed_tweaks`, `library_folder`, `favourites`,
`property_values`, `quality_mode`, `gpu_policy` and `starter_wallpapers_added`.

## Performance

Measured on one test machine (RTX 5080, 2560×1440). Your numbers will differ with hardware,
resolution and wallpaper.

| What | Measured |
| --- | --- |
| UI process, manager closed | ~20 MB working set, ~5 MB private |
| Worker, image wallpaper | ~1 MB working set after trimming |
| Worker, scene wallpaper | 8–12 MB working set |
| Worker, video wallpaper | ~30 MB working set |
| Scene CPU use | ~0.2% of all 16 cores; 0% while paused |
| Scene render time | 1.2–4.6 ms per 1080p frame; heaviest scene ~8.4 ms |
| Scene compatibility | All 69 locally installed Wallpaper Engine scenes load and render in tests |
| Shader translation | 99.8% of stock shaders translate and compile |

## Architecture

```text
 ┌──────────────────────────────┐        named pipe         ┌───────────────────────────────┐
 │ UI process                   │  (per launch, current     │ Worker process                │
 │ wallpaper-frame.exe          │   user + SYSTEM only)     │ wallpaper-frame.exe --worker  │
 │                              │ ────── commands ────────▶ │                               │
 │ tray, hotkeys, settings,     │ ◀───── reports ────────── │ monitors, surfaces behind the │
 │ pause rules, manager window, │   heartbeats, events      │ icons, video / image / web /  │
 │ library, workshop, updater   │                           │ program / scene / Live2D      │
 │ supervisor: restart, replay  │                           │ (kept in a kill-on-close job) │
 └──────────────────────────────┘                           └───────────────────────────────┘
```

Desktop widgets are drawn by the worker on one see-through window per monitor, between the
wallpaper and the icons. Each has its own small surface, redrawn only when what it shows changes.
They stop while nobody can see them (locked, display off, a fullscreen app on that monitor); with
no widgets there is no window and no sampling. A widget's font is looked up by family name in the
system's fonts with DirectWrite; one that isn't installed (settings from another PC) is drawn with
the app's own font and kept in the settings. The manager lists the installed families when a
widget's settings are first opened, and its preview uses the same family and weight.

While they are arranged on the real desktop, the same surfaces hang on a temporary full-screen
window instead. Under it a second window shows a live DWM thumbnail of Explorer's desktop window,
so any kind of wallpaper goes on running in it. The snapping is `wf-widgets`' own, as in the
manager's preview. The worker reports the changed widgets and the UI process saves them.

Messages are a little-endian `u32` length plus a JSON body. State-bearing commands are
remembered and replayed to every new worker, so a restart is invisible.

| Crate | Purpose |
| --- | --- |
| `app` (`wallpaper-frame`) | The program: startup, UI process, worker process, tray, desktop embedding, Workshop copies |
| `wf-appwall` | Run a chosen program (.exe) as a live wallpaper, kept inside a job object |
| `wf-audio` | Audio-reactive input (system loopback + spectrum) and wallpaper sound playback |
| `wf-cli` (`wallpaper-frame-cli`) | Command-line tool for inspecting and testing wallpapers |
| `wf-fit` | Pure geometry: how a picture or video fits each monitor, and multi-monitor layouts |
| `wf-images` | Still and animated image decoding through Windows Imaging Component |
| `wf-import` | Importing dropped files and .zip/.7z archives into the library safely |
| `wf-installer` (`wallpaperframe_installer`) | One-window per-user installer and uninstaller: shortcuts, Installed apps entry |
| `wf-library` | Finding and reading wallpapers: project.json, JSON with comments, Steam libraries |
| `wf-live2d` | Live2D Cubism 3/4/5 model loading, animation and Direct3D 11 rendering (clean-room) |
| `wf-manager` | Manager window: WebView2 UI for wallpapers, monitors, playlists and settings |
| `wf-media` | Now-playing info from Windows media sessions |
| `wf-particles` | CPU simulation of Wallpaper Engine particle systems |
| `wf-pause` | When to pause, throttle or mute: fullscreen apps, battery, per-app rules |
| `wf-pkg` | Readers for scene assets: .pkg archives, .tex textures, .mdl models |
| `wf-puppet` | Skeletal animation: pose sampling, layer blending, skinning palettes, morph weights |
| `wf-quality` | Quality presets, Auto mode, frame-time governor, GPU choice and monitor info |
| `wf-release` | Release packaging: portable zip, installer, SHA256SUMS, Ed25519 signature, verification, notes |
| `wf-render` | Direct3D 11 scene renderer: layers, effects, text, models and offscreen capture |
| `wf-scene` | Typed model of scene descriptions: scene.json, materials, effects, particles, timelines |
| `wf-script` | SceneScript runtime: sandboxed QuickJS with time and memory budgets |
| `wf-settings` | User settings: load/save, validation, playlists, per-app rules, per-monitor choices, widgets |
| `wf-shader` | Translates Wallpaper Engine's GLSL-dialect shaders to HLSL and compiles them |
| `wf-system` | Windows integration: start with Windows, global hotkeys, single instance, live CPU, memory, network and battery readings |
| `wf-update` | Self-updates from GitHub Releases: check, verify, stage, swap, roll back |
| `wf-web` | Web (HTML/JS) wallpapers hosted in WebView2 |
| `wf-widgets` | Desktop widget logic: sizes, layout, snapping, what each shows, when it runs |
| `wf-worker` | Supervised worker process: job object, named-pipe IPC, heartbeats, restarts |
| `wf-workshop` | Steam Workshop browsing, subscription watcher and free online sources |

## Development

### Build from source

```powershell
git clone https://github.com/abhinandmv/wallpaper-frame
cd wallpaper-frame
cargo build --release -p wallpaper-frame
.\target\release\wallpaper-frame.exe
```

A build run from `target\release` keeps its wallpaper folder in `target\release\wallpapers`.

### Starter wallpapers

`assets/starter` holds the wallpapers that come with the app, all drawn in code by
`assets/starter/make.mjs`. After changing the script, run `node assets/starter/make.mjs`: it
rewrites the SVGs, the web pages and their `project.json`, and renders the PNGs with headless
Microsoft Edge (set `EDGE` if it isn't in its usual place). The app embeds the PNGs and pages.

### Tests and lints

```powershell
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
```

- Corpus tests (`wf-render`, `wf-shader`, `wf-scene`, `wf-script`, `wf-particles`, `wf-pkg`,
  `wf-puppet`, `wf-cli`) run against the Workshop wallpapers and stock assets of the Wallpaper
  Engine installed on the machine, found the same way the app finds Steam
  (`tests-common/steam.rs`), and skip quietly when it isn't there. `WF_RENDER_DUMP=1` writes the
  rendered frames to `%TEMP%\wf-render-corpus`; `WF_SHADER_DUMP=<dir>` writes the HLSL of
  shaders that fail.
- `WF_STEAM_ROOT=<dir>` replaces the Steam folder from the registry (a missing folder means "no
  Steam"), for the app and the tests.
- `WF_TEST_VIDEO=<file>` points the video decoding tests at a local video; they skip without it.
- `WF_RELEASE_FULL=1` runs the slow full release-build test (`WF_RELEASE_TARGET_DIR` picks its
  target folder).
- `WF_RENDER_WARP=1` forces the software rasteriser (WARP) for scene rendering.
- `WF_INSTANCE=<name>` gives a test copy of the app its own single-instance slot, so it runs
  beside your everyday copy.
- The installer takes test hooks so it never touches a real install:
  `--dir <folder> --start-menu <folder> --desktop <folder> --reg-key <name>`, plus `--quiet`.

### Releases

`cargo release-pack` (an alias for the `wf-release` crate) builds, signs and checks a release.
It never publishes, tags or uploads; it prints the `gh release create` command to run.

```powershell
cargo release-pack build  [--version X.Y.Z] [--out DIR] [--allow-dirty] [--target-dir DIR]
cargo release-pack sign   --key <private key file outside the repo>
cargo release-pack verify dist\wallpaper-frame-X.Y.Z-win64.zip
cargo release-pack notes  [--since TAG]
```

- `build` makes `dist\wallpaper-frame-X.Y.Z-win64.zip`, `dist\wallpaperframe_installer.exe`
  (the `wf-installer` program with that zip attached) and `SHA256SUMS` for both. Use
  `--target-dir` while `target\release\wallpaper-frame.exe` is running.
- `sign` writes the Ed25519 `.sig` with a private key (32 raw bytes or 64 hex characters). The
  key must live outside any git checkout; the tool refuses one inside.
- The app only trusts releases signed by `RELEASE_PUBLIC_KEY` in `crates/wf-update/src/lib.rs`.
  While it is `None`, the updater refuses every download and says updates aren't set up yet.
- `verify` makes the same checks as the updater, in the same order.

### Website

The project site (`docs/index.html`) is served by GitHub Pages from the `docs` folder of `main`.

## Privacy and security

- **No telemetry, no accounts.** Only these parts of the app talk to the network, all over HTTPS
  through WinHTTP with a fixed host allow-list:
  - Workshop browsing and online sources: `steamcommunity.com`, `api.steampowered.com`,
    `steamuserimages-a.akamaihd.net`, `images.steamusercontent.com`, `wallhaven.cc`,
    `w.wallhaven.cc`, `th.wallhaven.cc`, `images-api.nasa.gov`, `images-assets.nasa.gov`,
    `commons.wikimedia.org`, `upload.wikimedia.org`.
  - The updater: `api.github.com`, `github.com`, `objects.githubusercontent.com`,
    `release-assets.githubusercontent.com`.
  Web and program wallpapers are third-party content: a web page can't navigate away from its
  own origin or open windows, but what a page or program fetches is up to it.
- **Program wallpapers** ask before their first run, and run in a job object that closes them
  with the app.
- **The worker pipe** is created per launch and only the current user (and SYSTEM) can open it.
- **Updates** are signed and verified before anything is replaced, with rollback.
- **Imports** are unpacked into a staging folder and refuse path escapes, links and zip bombs.
- **Your files stay yours.** Deleting from the manager or the uninstaller always goes through the
  Recycle Bin.
- **Nothing proprietary is bundled.** Scenes use your own Wallpaper Engine installation (or the
  copy made from it on your PC); the Live2D support is a clean-room implementation with no Live2D
  SDK code or binaries.

## Known limitations

- Automatic updates need a release signing key built in; until then the updater reports that
  updates aren't set up. Install new versions with the installer from the release page.
- The installer isn't code-signed, so SmartScreen warns on first run.
- Workshop copies don't refresh on their own when Steam updates the original; select the
  wallpaper on Discover > Installed from Steam and use **Copy selected** to refresh it.
- Live2D has only been tested with synthetic models so far. Glue, blend shapes and deformer
  multiply/screen colours are not applied yet.
- A few scene features are approximated: some particle modules aren't simulated (the scene loads
  with a warning), shaders using `MORPHING_MODIFIERS` aren't supported, and about 0.2% of stock
  shaders don't translate.
- Scenes are drawn by the app's own renderer, checked against Workshop previews, so some look a
  little different from Wallpaper Engine. Particle layers set to perspective rendering in a 2D
  scene are drawn flat, and HDR bloom isn't drawn.
- Desktop widgets keep clear of the taskbar only at the bottom of the screen, and a changed PC
  time or regional format shows on them within a minute.
- Arranging widgets on the real desktop ends without saving when a monitor, its scaling or its
  taskbar changes, the PC is locked, or Explorer or the wallpaper process restarts. Screen readers
  can't read what it draws; the widget settings on the Desktop page do the same job.
- Windows only, x64 only.

## Contributing

Bug reports, wallpaper compatibility reports and pull requests are welcome. See
[CONTRIBUTING.md](CONTRIBUTING.md).

## License

Copyright (c) 2026 Abhinand Meethele Valappil.

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or
[MIT license](LICENSE-MIT), at your option.

Unless you explicitly state otherwise, any contribution you submit for inclusion in this project,
as defined in the Apache-2.0 license, is dual licensed as above, without any additional terms or
conditions.
