<p align="center">
  <img src="assets/logo-256.png" width="128" alt="wallpaper frame logo">
</p>

<h1 align="center">wallpaper frame</h1>

<p align="center">A lightweight live-wallpaper engine for Windows 10 and 11, written in Rust.</p>

<p align="center">
  <img src="https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue" alt="License: MIT OR Apache-2.0">
  <img src="https://img.shields.io/badge/platform-Windows%2010%20%7C%2011-0078d4" alt="Platform: Windows 10 | 11">
  <img src="https://img.shields.io/badge/language-Rust-b7410e" alt="Language: Rust">
</p>

## What it is

wallpaper frame puts videos, images, GIFs, web pages, programs, Wallpaper Engine scenes and
Live2D models behind your desktop icons. It lives in the tray, pauses itself when you don't need
it, and splits into a small UI process and a supervised worker that does all the drawing. It
uses Windows' own media, imaging and graphics APIs, so there are no extra DLLs to ship.

## Features

### Wallpaper types

- **Video**: MP4/H.264/HEVC and anything Media Foundation plays, hardware-decoded and looped.
- **Images and GIFs**: PNG, JPG, BMP, TIFF, WebP and animated GIF through Windows Imaging
  Component. Still images use no CPU or GPU after the first draw.
- **Web**: an `.html` file or a `"type": "web"` folder, hosted in Microsoft Edge WebView2 on a
  private origin, one page per monitor. Pages get their user properties, the system audio
  spectrum (about 30 times a second), now-playing info and a frame cap (15/30/60/uncapped).
- **Programs**: an `.exe` (or `"type": "application"`) runs inside a job object, its window is
  embedded behind the icons and pausing suspends it. You are asked before a program runs the
  first time.
- **Wallpaper Engine scenes**: `scene.pkg` / `scene.json` wallpapers are drawn with Direct3D 11:
  layers, multi-pass effects, particles, text, 3D models with skeletal animation, video
  textures and SceneScript (JavaScript in a sandboxed QuickJS runtime with time and memory
  limits). Scenes get the cursor, desktop clicks, the audio spectrum, now-playing info and their
  own sounds, and user properties apply live.
- **Live2D**: Cubism 3/4/5 models (`.model3.json`) through a clean-room loader and renderer:
  idle motions, blinking, breathing, physics, looking at the mouse and tap motions on hit areas.

### Multi-monitor and fit

- Fit modes: Fill (crop), Fit (bars), Stretch, Center.
- Layouts: a different wallpaper per monitor, the same on every monitor, or one spanned across
  all of them. Monitors showing the same wallpaper share one decoder or renderer.
- Playlists per monitor with an interval and optional shuffle (every item once before repeating).
- Playback speed from 0.25x to 2x; sound is muted on first run, with volume, mute and
  per-wallpaper sound overrides.

### Smart pausing

- Pauses while an app is fullscreen (only on that monitor, or everywhere), on battery or battery
  saver, while the PC is locked and while the display is off.
- Per-app rules: pause, keep running or mute when a given program is in front.

### Performance

- **Two processes**: the tray / manager / settings process stays small, and a worker process (the
  same exe with `--worker`, kept in a job object) does all the drawing. A crashed or hung worker
  is restarted within about a second and the wallpapers come back; after 5 crashes in 5 minutes
  it stays stopped and the tray offers **Restart wallpapers**.
- **Quality presets**: Auto, Low, Medium, High and Ultra. Auto picks a preset from the GPU, the
  monitors and battery state. Presets set frame rates, scene render resolution and detail, the
  largest video decode height and image size. When scenes or models run slow the preset steps
  down on its own and climbs back later.
- **GPU choice**: Auto, Power saving, High performance, or a specific graphics card from the
  manager.
- Runs at below-normal priority and trims its memory after loading and while paused.

### Manager window and library

- A WebView2 window with a library grid, thumbnails, favourites and search; set a wallpaper on
  one monitor or all; per-wallpaper settings; monitors, playlists, pause rules, sound, speed,
  fit, layout, quality and the wallpaper folder.
- **The Library shows only one folder: your wallpaper folder.** It starts as
  `%USERPROFILE%\Pictures\wallpaper frame` (created on first use); **Settings › Wallpaper folder
  › Change folder…** points it anywhere else, and the Library then lists only what is inside
  that folder and its subfolders. Nothing else on your PC (personal photos, screenshots, the
  rest of Videos or Pictures) is scanned.
- **Add wallpapers…** on the Library page (or dropping files onto the window) copies videos,
  pictures, GIFs and web pages into the wallpaper folder, leaving the originals where they were.
  A name that is already taken gets ` (2)`, ` (3)`… `.zip` and `.7z` files are unpacked into it.
- **Delete** moves an item to the Recycle Bin and works only inside the wallpaper folder.
- Thumbnails of anything that is no longer in the Library (or the Workshop list) are removed
  from the thumbnail cache at every scan.
- **Speed** from 0.1× to 2×: one global speed in Settings, and an own speed per wallpaper in its
  settings panel. It slows or speeds videos, GIFs, scenes (particles, timelines, scripts), Live2D
  models and web pages (their animation clock, CSS animations and media); programs keep their own pace.
- Wallpaper settings show readable names: Wallpaper Engine's built-in names get proper words,
  labels that are only an image or a link fall back to the setting's name, and long text is cut
  (the full text is in the tooltip).
- Closing the window shuts down its WebView2 processes entirely.

### Steam Workshop and free online sources

- Browse the Steam Workshop from the manager. Subscribing hands the item to your Steam client;
  wallpaper frame never downloads Workshop content itself.
- Installed Workshop wallpapers are listed on the Workshop page's **Installed** view (not in the
  Library), with thumbnails, settings and **Set as wallpaper**. The list follows Steam's changes
  on its own.
- Workshop wallpapers need Steam and Wallpaper Engine. When either is missing, or nothing is
  downloaded yet, the Workshop page says which and links to what to install; subscribing is
  refused with the same reason. Scene wallpapers also need Wallpaper Engine's own files.
  Everything else (your videos, images, GIFs, web pages, Live2D models and online pictures)
  works without it.
- Search and download free pictures from Wallhaven, NASA and Wikimedia Commons, with progress
  and cancel. Downloads land in the `Downloads` folder inside your wallpaper folder.

### Adding wallpapers

- **Add wallpapers…** (manager or tray) copies videos, pictures, GIFs, pages, `.zip` or `.7z`
  into the wallpaper folder. Archives are unpacked into a staging folder first; paths that try
  to escape, links, zip bombs and oversized archives are refused.

### Hotkeys, startup and updates

- Global hotkeys for pause, mute and next.
- Optional start with Windows (quietly, in the tray).
- One copy at a time: starting it again opens the running copy's manager window.
- **Signed updates** from GitHub Releases: checked once a day (if enabled) or on demand. Nothing
  installs until you click **Install**; the download is checked against SHA-256 and an Ed25519
  signature, and the app restarts into the new version, rolling back if it doesn't start.

## Requirements

To run:

- Windows 10 or 11, x64.
- [Microsoft Edge WebView2 Runtime](https://developer.microsoft.com/microsoft-edge/webview2/)
  for web wallpapers and the manager window (part of Windows 11; usually present on Windows 10).
- [Wallpaper Engine](https://store.steampowered.com/app/431960/Wallpaper_Engine/) installed
  through Steam, only if you want to use scenes and Workshop items. Scenes are drawn from the
  assets of your own installation; nothing proprietary is bundled with wallpaper frame.

To build:

- A stable Rust toolchain (edition 2024) with the `x86_64-pc-windows-msvc` target.
- Visual Studio Build Tools (MSVC) and the Windows SDK. The SDK's `rc.exe` embeds the app icon;
  without it the build still works but the exe has no icon.

## Getting started

### Download

Get the latest version from
[GitHub Releases](https://github.com/abhinandmv/wallpaper-frame/releases):

- **`wallpaperframe_installer.exe`** (recommended): run it and click **Yes**. It installs for
  your Windows user only (no administrator rights) into
  `%LOCALAPPDATA%\Programs\wallpaper frame`, adds **wallpaper frame** to the Start menu
  (and the desktop if you like), and lists it under **Settings > Apps > Installed apps**, where
  you can uninstall it. Running a newer installer updates an existing install in place.
- **`wallpaper-frame-X.Y.Z-win64.zip`** (portable): unzip anywhere and run
  `wallpaper-frame.exe`. Nothing is installed; delete the folder to remove it.

### Build from source

```powershell
git clone https://github.com/abhinandmv/wallpaper-frame
cd wallpaper-frame
cargo build --release -p wallpaper-frame
.\target\release\wallpaper-frame.exe
```

### First run

Without a path, wallpaper frame reuses the last wallpaper or asks you to pick one. You can also
pass a file directly:

```powershell
.\target\release\wallpaper-frame.exe "C:\path\to\video.mp4"
```

After that it lives in the notification area. Right-click the tray icon for the menu;
double-click it (or start the app again) to open the manager window.

## Usage

### Tray menu

| Item | What it does |
| --- | --- |
| Open wallpaper frame… | Opens the manager window |
| Restart wallpapers | Shown only after the worker was given up on; starts it again |
| Install update (x.y.z)… | Shown when an update is available |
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

`wallpaper-frame-cli` (crate `wf-cli`) inspects and tests wallpapers without the app running.
Run `wallpaper-frame-cli <command> --help` for details. Exit codes: 0 success, 1 the command ran
but failed, 2 bad arguments.

| Command | What it does |
| --- | --- |
| `list [--roots DIR...] [--json]` | List wallpapers (default: the wallpaper folder and installed Workshop items) |
| `info <id\|title\|path> [--json]` | `project.json` details and user properties |
| `pkg list <scene.pkg>` / `pkg extract <scene.pkg> <out_dir>` | List or extract a scene package |
| `tex info <tex>` / `tex png <tex> <out.png>` | Texture header, or decode a texture to PNG |
| `mdl info <mdl>` | Meshes, skeleton and animation clips of a model |
| `scene info <wallpaper> [--json]` | Node, effect, particle and script counts, plus fields not understood |
| `shader check [--assets DIR] [<vert> <frag>]` | Translate and compile one shader pair, or audit all stock shaders |
| `render <wallpaper> <out.png> [--size WxH] [--time S] [--frames N] [--warp]` | Render a scene offscreen to PNG |
| `compare <a.png> <b.png> [--diff out.png]` | PSNR, SSIM and pixel differences of two images |
| `scripts check <wallpaper> [--frames N]` | Load and run a scene's SceneScripts |
| `version` | Print the version |

```powershell
cargo build --release -p wf-cli
.\target\release\wallpaper-frame-cli.exe scene info 1234567890
```

## Settings and data locations

| Path | Contents |
| --- | --- |
| `%APPDATA%\wallpaper-frame\settings.json` | All settings. Safe to edit while the app is closed; unknown or out-of-range values fall back to defaults. |
| `%APPDATA%\wallpaper-frame\approved-apps.json` | Programs you allowed to run as wallpapers |
| `%USERPROFILE%\Pictures\wallpaper frame` | The wallpaper folder (default; change it in Settings). Everything the Library shows, your added files, unpacked archives, and online downloads in `Downloads`. The only place the manager can delete from (to the Recycle Bin). |
| `%LOCALAPPDATA%\wallpaper-frame\thumbs` | Thumbnails of Library and Workshop items (pruned at every scan) |
| `%LOCALAPPDATA%\wallpaper-frame\shader-cache` | Compiled scene shaders |
| `%LOCALAPPDATA%\wallpaper-frame\webview` | WebView2 profile |
| `%LOCALAPPDATA%\wallpaper-frame\crashes` | Worker crash dumps and restart log |
| `%LOCALAPPDATA%\wallpaper-frame\updates` | Staged update downloads |

Besides what the tray sets, `settings.json` holds per-monitor choices (`screens`, keyed by
`\\.\DISPLAY1`… or `*`), `playlists`, `app_rules`, `sound_tweaks`, `library_folder`,
`favourites`, `property_values`, `quality_mode` and `gpu_policy`.

## Performance

Measured on one test machine (RTX 5080, 2560×1440) during the project's own test runs. Your
numbers will differ with hardware, resolution and wallpaper.

| What | Measured |
| --- | --- |
| UI process, manager closed | ~20 MB working set, ~5 MB private |
| Worker, image wallpaper | ~1 MB working set after trimming |
| Worker, scene wallpaper | 8–12 MB working set |
| Worker, video wallpaper | ~30 MB working set |
| Scene CPU use | ~0.2% of all 16 cores; 0% while paused |
| Scene render time | 1.2–4.6 ms per 1080p frame; heaviest scene ~8.4 ms |
| Scene compatibility | 68 of 68 locally installed Wallpaper Engine scenes load and render in tests |
| Shader translation | 99.8% of stock shaders translate and compile |

Closing the manager window frees WebView2 entirely.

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

Messages are a little-endian `u32` length plus a JSON body. State-bearing commands are
remembered and replayed to every new worker, so a restart is invisible.

| Crate | Purpose |
| --- | --- |
| `app` (`wallpaper-frame`) | The program: startup, UI process, worker process, tray, desktop embedding |
| `wf-appwall` | Run a chosen program (.exe) as a live wallpaper, kept inside a job object |
| `wf-audio` | Audio-reactive input (system loopback + spectrum) and wallpaper sound playback |
| `wf-cli` (`wallpaper-frame-cli`) | Command-line tool for inspecting and testing wallpapers |
| `wf-fit` | Pure geometry: how a picture or video fits each monitor, and multi-monitor layouts |
| `wf-images` | Still and animated image decoding through Windows Imaging Component |
| `wf-import` | Importing dropped files and .zip/.7z archives into the library safely |
| `wf-library` | Finding and reading wallpapers: project.json, JSON with comments, Steam libraries |
| `wf-live2d` | Live2D Cubism 3/4/5 model loading, animation and Direct3D 11 rendering (clean-room) |
| `wf-manager` | Manager window: WebView2 UI for wallpapers, monitors, playlists and settings |
| `wf-media` | Now-playing info from Windows media sessions |
| `wf-particles` | CPU simulation of Wallpaper Engine particle systems |
| `wf-pause` | When to pause, throttle or mute: fullscreen apps, battery, per-app rules |
| `wf-pkg` | Readers for scene assets: .pkg archives, .tex textures, .mdl models |
| `wf-puppet` | Skeletal animation: pose sampling, layer blending, skinning palettes, morph weights |
| `wf-quality` | Quality presets, Auto mode, frame-time governor, GPU choice and monitor info |
| `wf-installer` | One-file per-user installer and uninstaller: Start menu shortcut, Installed apps entry |
| `wf-release` | Release packaging: portable zip, installer, SHA256SUMS, Ed25519 signature, verification, notes |
| `wf-render` | Direct3D 11 scene renderer: layers, effects, text, models and offscreen capture |
| `wf-scene` | Typed model of scene descriptions: scene.json, materials, effects, particles, timelines |
| `wf-script` | SceneScript runtime: sandboxed QuickJS with time and memory budgets |
| `wf-settings` | User settings: load/save, validation, playlists, per-app rules, per-monitor choices |
| `wf-shader` | Translates Wallpaper Engine's GLSL-dialect shaders to HLSL and compiles them |
| `wf-system` | Windows integration: start with Windows, global hotkeys, single instance |
| `wf-update` | Self-updates from GitHub Releases: check, verify, stage, swap, roll back |
| `wf-web` | Web (HTML/JS) wallpapers hosted in WebView2 |
| `wf-worker` | Supervised worker process: job object, named-pipe IPC, heartbeats, restarts |
| `wf-workshop` | Steam Workshop browsing, subscription watcher and free online sources |

## Development

### Tests and lints

```powershell
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
```

- Corpus tests (`wf-render`, `wf-shader`) use your installed Wallpaper Engine scenes and stock
  shaders, and skip quietly when Wallpaper Engine isn't installed. `WF_RENDER_DUMP=1` writes the
  rendered frames to `%TEMP%\wf-render-corpus`; `WF_SHADER_DUMP=<dir>` writes the HLSL of
  shaders that fail.
- `WF_TEST_VIDEO=<file>` points the video decoding tests at a local video; they skip without it.
- `WF_RELEASE_FULL=1` runs the slow full release-build test (`WF_RELEASE_TARGET_DIR` picks its
  target folder).
- `WF_RENDER_WARP=1` forces the software rasteriser (WARP) for scene rendering.
- `WF_INSTANCE=<name>` gives a test copy of the app its own single-instance slot, so it runs
  beside your everyday copy; `WF_STEAM_ROOT=<dir>` replaces the Steam folder from the registry
  (a missing folder means "no Steam"), for checking the Workshop page's messages.

### Releases

`cargo release-pack` (an alias for the `wf-release` crate) builds, signs and checks a release.
It never publishes, tags or uploads; it prints the `gh release create` command for you to run.

```powershell
cargo release-pack build  [--version X.Y.Z] [--out DIR] [--allow-dirty] [--target-dir DIR]
cargo release-pack sign   --key <private key file outside the repo>
cargo release-pack verify dist\wallpaper-frame-X.Y.Z-win64.zip
cargo release-pack notes  [--since TAG]
```

- `build` makes `dist\wallpaper-frame-X.Y.Z-win64.zip`, `dist\wallpaperframe_installer.exe`
  (the `wf-installer` program with that zip attached) and `SHA256SUMS` for both.
- `sign` writes the Ed25519 `.sig` with a private key (32 raw bytes or 64 hex characters). The
  key must live outside any git checkout; the tool refuses one inside.
- The app only trusts releases signed by `RELEASE_PUBLIC_KEY` in `crates/wf-update/src/lib.rs`.
  While it is `None`, the updater refuses every download and says updates aren't set up yet.
  `sign` prints the public key and warns when it doesn't match.
- `verify` makes the same checks as the updater, in the same order.

## Privacy and security

- **No telemetry.** Only three parts of the app talk to the network, all over HTTPS through
  WinHTTP with a fixed host allow-list:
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
- **Nothing proprietary is bundled.** Scenes use the assets of your own Wallpaper Engine
  installation; the Live2D support is a clean-room implementation with no Live2D SDK code or
  binaries.

## Known limitations

- Live2D has only been tested with synthetic models so far. Glue, blend shapes and deformer
  multiply/screen colours are not applied yet.
- A few scene features are approximated. Some particle modules are not simulated (the scene
  loads with a warning), and the mapping of model morph tracks to morph targets is a best guess
  until a sample model confirms it. Shaders using `MORPHING_MODIFIERS` are not supported, and
  about 0.2% of stock shaders don't translate.
- The updater needs a release signing key built in; until then it reports that updates aren't
  set up. Installing a real release end to end hasn't been tried yet.
- The Workshop watcher, downloading a full-size online image and now-playing with a live media
  player are implemented but not yet verified against the real services.
- Windows only, x64 only.

## Contributing

Bug reports, wallpaper compatibility reports and pull requests are welcome. See
[CONTRIBUTING.md](CONTRIBUTING.md).

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or
[MIT license](LICENSE-MIT), at your option.

Unless you explicitly state otherwise, any contribution you submit for inclusion in this project,
as defined in the Apache-2.0 license, is dual licensed as above, without any additional terms or
conditions.

wallpaper frame is an independent project. It is not affiliated with or endorsed by Wallpaper
Engine, Steam, Valve Corporation or Live2D Inc. All trademarks belong to their owners.
