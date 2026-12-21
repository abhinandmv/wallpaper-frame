//! `wallpaperframe_installer.exe`: installs wallpaper frame for the current user (no admin
//! rights) into `%LOCALAPPDATA%\Programs\wallpaper frame`, adds Start menu (and optionally
//! desktop) shortcuts and an "Installed apps" entry. The same exe, copied into the install
//! folder as `uninstall.exe`, removes it again.
//!
//! ```text
//! wallpaperframe_installer [--quiet] [--dir DIR]
//! uninstall.exe --uninstall [--quiet]
//! ```
//! `--quiet` answers every question with the default (no desktop shortcut, don't start the
//! app, keep settings). Testing hooks: `--start-menu DIR`, `--desktop DIR`, `--reg-key NAME`.
#![windows_subsystem = "windows"]

use wf_installer::payload;
mod setup;
mod win;

use std::path::{Path, PathBuf};
use std::process::Command;

const VERSION: &str = env!("CARGO_PKG_VERSION");
const LINK: &str = "wallpaper frame.lnk";
const DEFAULT_KEY: &str = "WallpaperFrame";

struct Opts {
    uninstall: bool,
    quiet: bool,
    dir: PathBuf,
    start_menu: Option<PathBuf>,
    desktop: Option<PathBuf>,
    reg_key: String,
}

fn main() {
    let opts = match parse(std::env::args().skip(1).collect()) {
        Ok(o) => o,
        Err(e) => {
            win::fail(&e);
            std::process::exit(2);
        }
    };
    let result = if opts.uninstall { uninstall(&opts) } else { install(&opts) };
    if let Err(e) = result {
        if !opts.quiet {
            win::fail(&e);
        }
        eprintln!("{e}");
        std::process::exit(1);
    }
}

fn parse(mut args: Vec<String>) -> Result<Opts, String> {
    let mut take = |flag: &str| -> Option<String> {
        let i = args.iter().position(|a| a == flag)?;
        args.remove(i);
        (i < args.len()).then(|| args.remove(i))
    };
    let dir = take("--dir").map(PathBuf::from);
    let start_menu = take("--start-menu").map(PathBuf::from);
    let desktop = take("--desktop").map(PathBuf::from);
    let reg_key = take("--reg-key").unwrap_or_else(|| DEFAULT_KEY.into());
    let mut flag = |f: &str| match args.iter().position(|a| a == f) {
        Some(i) => {
            args.remove(i);
            true
        }
        None => false,
    };
    let uninstall = flag("--uninstall");
    let quiet = flag("--quiet");
    if let Some(extra) = args.first() {
        return Err(format!("Unknown option: {extra}"));
    }
    let dir = match dir {
        Some(d) => d,
        // the uninstaller lives in the install folder
        None if uninstall => std::env::current_exe().ok().and_then(|e| e.parent().map(Path::to_path_buf)).ok_or("can't find my own folder")?,
        None => default_dir().ok_or("LOCALAPPDATA is not set")?,
    };
    Ok(Opts { uninstall, quiet, dir, start_menu, desktop, reg_key })
}

fn default_dir() -> Option<PathBuf> {
    let base = std::env::var_os("LOCALAPPDATA").filter(|v| !v.is_empty())?;
    Some(PathBuf::from(base).join("Programs").join("wallpaper frame"))
}

fn install(o: &Opts) -> Result<(), String> {
    let me = std::env::current_exe().map_err(|e| e.to_string())?;
    let bytes = std::fs::read(&me).map_err(|e| format!("can't read the installer: {e}"))?;
    let zip = payload::find(&bytes).ok_or("This installer is damaged (no package inside). Download it again.")?;
    let upgrade = o.dir.join(setup::APP_EXE).is_file();
    if !o.quiet {
        let what = if upgrade { "Update" } else { "Install" };
        let q = format!("{what} wallpaper frame {VERSION}?\n\nIt goes to:\n{}\n\nNo administrator rights are needed.", o.dir.display());
        if !win::ask(&q) {
            return Ok(());
        }
    }
    if upgrade && !win::close_app(&o.dir) {
        return Err("wallpaper frame is still running. Quit it from its tray icon, then run the installer again.".into());
    }
    let size = setup::unpack(zip, &o.dir).map_err(|e| format!("Couldn't copy the files: {e}"))?;
    let uninstaller = setup::keep_uninstaller(&me, &o.dir).map_err(|e| format!("Couldn't add the uninstaller: {e}"))?;
    let app = o.dir.join(setup::APP_EXE);

    let menu = o.start_menu.clone().or_else(win::start_menu);
    if let Some(m) = &menu {
        let _ = std::fs::create_dir_all(m);
        win::shortcut(&m.join(LINK), &app, "Live wallpapers for Windows").map_err(|e| format!("Couldn't add the Start menu shortcut: {e}"))?;
    }
    let want_desktop = !o.quiet && win::ask("Add a shortcut to the desktop?");
    if want_desktop && let Some(d) = o.desktop.clone().or_else(win::desktop) {
        let _ = win::shortcut(&d.join(LINK), &app, "Live wallpapers for Windows");
    }
    win::register(&win::Entry { key: &o.reg_key, version: VERSION, dir: &o.dir, uninstaller: &uninstaller, size_bytes: size + bytes.len() as u64 })
        .map_err(|e| format!("Couldn't add wallpaper frame to Installed apps: {e}"))?;

    if !o.quiet && win::ask("wallpaper frame is installed. You'll find it in the Start menu.\n\nStart it now?") {
        let _ = Command::new(&app).current_dir(&o.dir).spawn();
    }
    Ok(())
}

fn uninstall(o: &Opts) -> Result<(), String> {
    let me = std::env::current_exe().map_err(|e| e.to_string())?;
    if !o.quiet && !win::ask("Remove wallpaper frame from this PC?\n\nYour wallpaper folder is kept.") {
        return Ok(());
    }
    if !win::close_app(&o.dir) {
        return Err("wallpaper frame is still running. Quit it from its tray icon, then try again.".into());
    }
    let wipe_settings = !o.quiet && win::ask("Also delete your wallpaper frame settings?");
    // a test run under its own key must not touch the real start-with-Windows entry
    if o.reg_key == DEFAULT_KEY {
        let _ = wf_system::startup::disable();
    }
    for folder in [o.start_menu.clone().or_else(win::start_menu), o.desktop.clone().or_else(win::desktop)].into_iter().flatten() {
        let _ = std::fs::remove_file(folder.join(LINK));
    }
    win::unregister(&o.reg_key);
    let keep = setup::is_inside(&me, &o.dir).then_some(me.as_path());
    let stuck = setup::clear(&o.dir, keep);
    if wipe_settings {
        for var in ["APPDATA", "LOCALAPPDATA"] {
            if let Some(base) = std::env::var_os(var) {
                let _ = std::fs::remove_dir_all(PathBuf::from(base).join("wallpaper-frame"));
            }
        }
    }
    if keep.is_some() {
        // a running exe can't delete itself: a short-lived helper removes it and the folder
        let script = format!("ping -n 3 127.0.0.1 >nul & del /f /q \"{}\" & rmdir /q \"{}\"", me.display(), o.dir.display());
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        // cmd reads its own quoting, not Rust's: hand it the line as is
        let _ = Command::new("cmd").args(["/d", "/c"]).raw_arg(format!("\"{script}\"")).creation_flags(CREATE_NO_WINDOW).spawn();
    } else {
        let _ = std::fs::remove_dir(&o.dir);
    }
    if !o.quiet {
        if stuck.is_empty() {
            win::tell("wallpaper frame has been removed.");
        } else {
            win::tell(&format!("wallpaper frame has been removed, but {} file(s) were in use and will stay until you delete them.", stuck.len()));
        }
    }
    Ok(())
}
