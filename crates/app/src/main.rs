//! wallpaper-frame: a lightweight wallpaper engine for Windows 10/11.
//! Shows videos, still images, animated GIFs, web pages and programs behind the desktop icons, lives in the
//! tray, and pauses while a fullscreen app or game is in front.
//!
//! Two processes: this one (tray, manager window, settings, library) and a supervised worker,
//! the same exe started with `--worker`, that draws everything (see `worker.rs`).
#![windows_subsystem = "windows"]

mod app;
mod archive;
mod arrange;
mod desktop;
mod gfx;
mod gpu;
mod library;
mod live;
mod manage;
mod migrate;
mod plan;
mod playlist;
mod quality;
mod source;
mod starter;
mod system;
mod tray;
mod widgets;
mod worker;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::WAIT_OBJECT_0;
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx};
use windows::Win32::UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext};
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, MSG, MsgWaitForMultipleObjects, PM_REMOVE, PeekMessageW, QS_ALLINPUT,
    TranslateMessage, WM_CLOSE, WM_QUIT,
};
use wf_settings::Settings;
use wf_system::single_instance::{self, Instance};
use wf_system::startup::TRAY_ARG;

use app::App;

fn main() {
    // SAFETY: process-wide setup calls made once at startup on the UI thread.
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }
    if wf_worker::is_worker_launch() {
        return worker::run();
    }
    // WF_INSTANCE names a separate single-instance slot, so a test copy can run beside yours.
    let instance = std::env::var("WF_INSTANCE").ok().filter(|v| !v.is_empty());
    let guard = match single_instance::acquire_as(instance.as_deref().unwrap_or(single_instance::APP_ID)) {
        Ok(Instance::Primary(guard)) => guard,
        Ok(Instance::Secondary) => return, // the running copy opens its manager window
        Err(e) => {
            system::message(&format!("Couldn't start: {e}"), true);
            return;
        }
    };
    system::lower_priority();
    // Confirms an update that just started (so it isn't rolled back) and tidies leftovers.
    let _ = wf_update::Updater::new(wf_update::UpdateConfig::default()).finish_after_restart();

    let args: Vec<String> = std::env::args().skip(1).collect();
    let tray_only = args.iter().any(|a| a == TRAY_ARG);
    let file_arg = args.iter().find(|a| !a.starts_with("--")).cloned();

    let settings_path = wf_settings::default_path();
    let mut settings = load_settings(settings_path.as_deref());
    // the wallpaper folder moved from Pictures to the app's own folder: bring old files along
    let library = settings.library_dir();
    let moved = migrate::move_old_library(&mut settings, &wf_settings::old_default_library_dir(), &library) > 0;
    let added = starter::add_once(&mut settings, &library);
    if (moved || added)
        && let Some(p) = settings_path.as_deref()
    {
        let _ = wf_settings::save(&settings, p);
    }
    if !has_wallpaper(&settings)
        && file_arg.is_none()
        && let Some(old) = legacy_wallpaper()
    {
        settings.screen_mut(plan::ALL_SCREENS).wallpaper = Some(old);
    }
    // opened by hand (Start menu, shortcut, installer) with nothing to play: show the window,
    // where the Library offers wallpapers; start-with-Windows (--tray) stays in the tray
    let show_window = !tray_only && file_arg.is_none();
    let first = file_arg.map(live::resolve_pick);

    let tray = match tray::create_window() {
        Ok(h) => h,
        Err(e) => {
            system::message(&format!("Couldn't create the tray window: {}", e.message()), true);
            return;
        }
    };
    tray::add_icon(tray);

    let mut app = match App::new(tray, settings, settings_path) {
        Ok(a) => a,
        Err(e) => {
            tray::remove_icon(tray);
            system::message(&format!("Couldn't start the wallpaper process: {e}"), true);
            return;
        }
    };
    app.reattach();
    if let Some(p) = first {
        app.set_wallpaper(p, plan::ALL_SCREENS);
    }
    if show_window {
        app.open_manager();
    }

    let mut msg = MSG::default();
    // The activation event auto-resets, so the wait below that wakes on it also consumes it.
    let mut activated = false;
    'run: loop {
        // SAFETY: standard Win32 message pump on the thread that owns our windows.
        unsafe {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                // `taskkill` (without /F) posts WM_CLOSE to our visible windows, which may be
                // only the manager: treat any posted close as "exit" rather than "close that window".
                if msg.message == WM_QUIT || msg.message == WM_CLOSE {
                    break 'run;
                }
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        for cmd in tray::take_commands() {
            if !app.handle(cmd) {
                break 'run;
            }
        }
        if app.exit {
            break 'run;
        }
        if std::mem::take(&mut activated) || guard.wait_for_activation(Duration::ZERO) {
            // Someone started a second copy: show them the window they were after.
            app.open_manager();
        }

        app.tick(Instant::now());

        // SAFETY: sleeps until input, a second copy starting, or the next timer.
        unsafe {
            let wait = app.idle_wait(Instant::now());
            let ms = wait.as_millis().min(u128::from(u32::MAX - 1)) as u32;
            activated = MsgWaitForMultipleObjects(Some(&[guard.activation_event()]), false, ms, QS_ALLINPUT) == WAIT_OBJECT_0;
        }
    }
    app.shut_down();
    if let Some((updater, staged)) = app.take_staged_update() {
        // The new copy needs the single-instance lock and the desktop to itself.
        drop(app);
        drop(guard);
        if let Err(e) = updater.apply_on_exit(staged) {
            system::message(&format!("The update couldn't be installed: {e}"), true);
        }
    }
}

/// Settings from disk. A first run starts muted; a broken file is reported once.
fn load_settings(path: Option<&Path>) -> Settings {
    let Some(path) = path else { return Settings::default() };
    if !path.exists() {
        let mut s = Settings::default();
        s.sound.muted = true;
        return s;
    }
    let mut loaded = wf_settings::load(path);
    if let Some(problem) = loaded.problem {
        // the starter wallpapers may have been added and deleted before: don't bring them back
        loaded.settings.starter_wallpapers_added = true;
        system::message(&format!("Your settings couldn't be read, so defaults are used.\n\n{problem}"), true);
    }
    loaded.settings
}

fn has_wallpaper(s: &Settings) -> bool {
    s.screens.values().any(|sc| sc.wallpaper.is_some() || sc.playlist.is_some())
}

/// The video remembered by versions before settings.json existed.
fn legacy_wallpaper() -> Option<String> {
    let file = PathBuf::from(std::env::var_os("APPDATA")?).join("wallpaper-frame").join("wallpaper.txt");
    let path = std::fs::read_to_string(file).ok()?.trim().to_string();
    Path::new(&path).is_file().then_some(path)
}
