# Contributing to wallpaper frame

Thanks for helping. Bug reports, wallpaper compatibility reports and pull requests are all
welcome.

## Building

You need Windows 10/11 x64, a stable Rust toolchain (`x86_64-pc-windows-msvc`), Visual Studio
Build Tools (MSVC) and the Windows SDK (its `rc.exe` embeds the app icon).

```powershell
cargo build --release -p wallpaper-frame   # the app
cargo build --release -p wf-cli            # wallpaper-frame-cli
```

## Before you open a pull request

```powershell
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
```

- Tests that need Wallpaper Engine's installed scenes or stock shaders skip when it isn't
  installed. `WF_TEST_VIDEO=<file>` enables the video decoding tests. See the
  [README](README.md#development) for the other test variables.
- Clippy must pass with no warnings.
- Keep one feature or fix per commit, with a message that says what changed and why.
- Add a test for new logic (parsers, geometry, pause rules, anything security-related).

## Ground rules

- **Original code only.** Don't copy code from other wallpaper engines, SDKs or decompiled
  binaries. The Live2D and scene support are clean-room implementations and must stay that way.
- **No proprietary assets in the repo.** No Workshop items, Wallpaper Engine assets, Live2D
  sample models or copyrighted media, including in tests and fixtures. Tests that need such
  files read them from the user's own installation and skip when they're missing.
- **No telemetry and no new network hosts** without discussion. Network access goes through the
  host allow-lists in `wf-workshop` and `wf-update`.
- By contributing you agree your work is dual licensed under MIT OR Apache-2.0, as described in
  the [README](README.md#license).

## Reporting a wallpaper compatibility issue

If a Workshop wallpaper doesn't look or behave right, open an issue with:

1. The Workshop id (the number in the item's URL or folder name) and its type (scene, web,
   video, ...).
2. What you expected and what you see; a screenshot of each helps.
3. The output of:

   ```powershell
   wallpaper-frame-cli scene info <workshop id> --json
   wallpaper-frame-cli render <workshop id> out.png --time 2 --frames 60
   ```

   and, for scenes with scripts, `wallpaper-frame-cli scripts check <workshop id>`. Attach
   `out.png`.
4. Your Windows version, GPU, and the quality preset in use.

Please don't attach the wallpaper's files themselves; the id is enough to find it.

## Issue labels

| Label | Used for |
| --- | --- |
| `area: video & images` | Video, image and GIF wallpapers, fit and layouts |
| `area: scenes` | Wallpaper Engine scenes: renderer, shaders, particles, SceneScript |
| `area: live2d` | Live2D models |
| `area: web & apps` | Web and program wallpapers |
| `area: manager` | The manager window, library and tray |
| `area: workshop & online` | Steam Workshop and free online sources |
| `area: performance` | CPU, GPU and memory use, quality presets |
| `area: updater & release` | Self-updates and release packaging |
| `wallpaper compatibility` | A specific wallpaper doesn't work right |
| `needs repro` | Waiting for steps or files to reproduce |
