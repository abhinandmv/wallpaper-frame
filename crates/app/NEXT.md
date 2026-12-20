# Manager integration: where it stands

Status when paused: `cargo test -p wallpaper-frame -p wf-settings` passes (38 + 12), and
`cargo clippy -p wallpaper-frame -p wf-settings --all-targets -- -D warnings` is clean.
The release build and the live check have **not** been run yet.

## Done (code written, compiles, unit tested where pure)

- `crates/wf-settings/src/lib.rs`: new fields `pause_maximized`, `library_folders`, `favourites`,
  `property_values` (each loads tolerantly through `or_default`; `tidy()` dedupes folders and
  favourites and drops empty value maps). Test: `manager_fields_round_trip_tidy_and_tolerate_bad_values`.
- `crates/app/src/manage.rs` (pure, no windows):
  - `plan(request, settings, items, managed, fill) -> Vec<Effect>` handles every `Request`.
  - `to_page` / `from_page` / `shown_fill` map between wallpaper paths in settings and ids on the
    page, and fill in each monitor's current wallpaper.
  - `with_values` / `merged_properties` handle per-wallpaper property values. Colours are stored
    as "r g b" and shown as #hex.
  - `workshop_query`, `workshop_page`, `online_search`, `online_page`, `subscription_notice`.
  - 7 tests: set_wallpaper routing, favourites, delete-guard refusal, property persist/merge/reset,
    save_settings mapping, small requests, workshop sorts and notices.
- `crates/app/src/app/hub.rs` (glue, UI thread):
  - `Hub` holds the manager, the request inbox and the state snapshot, a worker channel woken by
    `WM_NULL` to the tray window, downloads with cancel flags, the picture cache and the
    `SubscriptionWatcher` (15 s).
  - `Bridge`, our `ManagerBackend`, queues requests and returns `Ok`. `CheckUpdates` replies
    "not available yet".
  - `App::open_manager`, `publish`, `serve` (called from `tick`; it also drops a closed manager
    and trims memory 2 s later), `effect`, `settings_changed` (hotkeys, start with Windows, fps,
    refresh, probe), `import`, `finished`.
- `crates/app/src/app.rs`:
  - New fields `catalog`, `infos`, `hub`, `hotkeys`.
  - The pause policy uses `pause_maximized`.
  - Web pages start with the stored property values (`Live::open` takes `(fps, muted)` plus the values).
  - Tray picks `Manager` and `Import`; `shut_down` closes the manager first.
- `crates/app/src/library.rs`:
  - `Scan { items, infos, warnings }` is built off the UI thread.
  - Scan roots are Videos, Pictures, `library_folders`, workshop folders and
    `%LOCALAPPDATA%\wallpaper-frame\downloads`.
  - Imports go to `downloads\imported`, online pictures to `downloads\online`. Both are deletable
    from the manager.
- `crates/app/src/system.rs`:
  - `choose_import`, and a shared `open_dialog`.
  - `recycle` uses SHFileOperationW with FO_DELETE and FOF_ALLOWUNDO, plus FOF_WANTNUKEWARNING so Windows warns before anything would be permanently deleted.
  - `reveal` runs `explorer /select`.
- `crates/app/src/tray.rs`:
  - "Open wallpaper frame…" is the first item, followed by "Import…".
  - Double-click opens the manager.
- `crates/app/src/main.rs`: starting a second copy opens the manager (no balloon any more).
- `crates/app/src/live.rs`: `Live::send_properties` for live property updates.

## Left to do

1. `cargo build --release -p wallpaper-frame`.
2. Live check with a scratch APPDATA/LOCALAPPDATA. Never touch the real settings or the Run key,
   and never toggle start-with-Windows.
   - Start the exe, then start it again: the second copy should open the manager.
   - The page should load with items and thumbnails.
   - Set a wallpaper from the page.
   - Change a setting and check it takes effect.
   - Close the window and confirm the msedgewebview2 child processes exit and RAM drops. Record
     the RAM numbers with the window open and closed.
   - Run one online search per source. Download nothing, subscribe to nothing.
   - Stop the processes by PID.
3. Check in the live run that `wf_manager::monitors()` ids match `system::monitors()` ids
   (`\\.\DISPLAYn`). Per-monitor `set_wallpaper` depends on it.
4. Drag-and-drop import: wf-manager doesn't expose it, so only the tray "Import…" item exists.
   Test it live with a small local .zip.
5. Update README.md (tray menu, double-click, second copy, manager, import, Workshop/online,
   library folders) and tick ROADMAP.md Milestone 4 items once they're verified end to end.
6. Known limits:
   - Scenes are refused by `set_wallpaper` ("can't be shown yet") until wf-render lands.
   - Workshop unsubscribe just opens the item in Steam.
   - A download's `id` is `stable_id(path)`; the item appears in the page after the rescan that
     follows.
