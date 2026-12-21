//! `wallpaperframe_installer.exe`: installs wallpaper frame for the current user (no admin
//! rights) into `%LOCALAPPDATA%\Programs\wallpaper frame`, adds Start menu (and optionally
//! desktop) shortcuts and an "Installed apps" entry. The same exe, copied into the install
//! folder as `uninstall.exe`, removes it again.
//!
//! Both run in one setup window that moves from page to page (choose, progress, done).
//!
//! ```text
//! wallpaperframe_installer [--quiet] [--dir DIR]
//! uninstall.exe --uninstall [--quiet]
//! ```
//! `--quiet` shows no window and takes the defaults (no desktop shortcut, don't start the app,
//! keep settings). Testing hooks: `--start-menu DIR`, `--desktop DIR`, `--reg-key NAME`.
#![windows_subsystem = "windows"]

use wf_installer::payload;
mod setup;
mod ui;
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
    // run as uninstall.exe it is the uninstaller (older Installed-apps entries passed no flag)
    let as_uninstaller = std::env::current_exe().ok().is_some_and(|e| e.file_name().is_some_and(|n| n.eq_ignore_ascii_case(setup::UNINSTALLER)));
    let uninstall = flag("--uninstall") || as_uninstaller;
    let quiet = flag("--quiet");
    if let Some(extra) = args.first() {
        return Err(format!("Unknown option: {extra}"));
    }
    let dir = match dir {
        Some(d) => d,
        // the uninstaller lives in the install folder
        None if uninstall => std::env::current_exe().ok().and_then(|e| e.parent().map(Path::to_path_buf)).ok_or("can't find my own folder")?,
        // an update goes where the app already is
        None => win::installed_at(&reg_key).or_else(default_dir).ok_or("LOCALAPPDATA is not set")?,
    };
    Ok(Opts { uninstall, quiet, dir, start_menu, desktop, reg_key })
}

fn default_dir() -> Option<PathBuf> {
    let base = std::env::var_os("LOCALAPPDATA").filter(|v| !v.is_empty())?;
    Some(PathBuf::from(base).join("Programs").join("wallpaper frame"))
}

/// What the install and uninstall work needs, owned so it can run on the worker thread.
#[derive(Clone)]
struct Places {
    me: PathBuf,
    start_menu: Option<PathBuf>,
    desktop: Option<PathBuf>,
    reg_key: String,
}

impl Places {
    fn of(o: &Opts) -> Result<Self, String> {
        let me = std::env::current_exe().map_err(|e| e.to_string())?;
        Ok(Places {
            me,
            start_menu: o.start_menu.clone().or_else(win::start_menu),
            desktop: o.desktop.clone().or_else(win::desktop),
            reg_key: o.reg_key.clone(),
        })
    }
}

fn install(o: &Opts) -> Result<(), String> {
    let places = Places::of(o)?;
    let bytes = std::fs::read(&places.me).map_err(|e| format!("can't read the installer: {e}"))?;
    if payload::find(&bytes).is_none() {
        return Err("This installer is damaged (no package inside). Download it again.".into());
    }
    if o.quiet {
        return install_into(&places, &bytes, &o.dir, false).map(|_| ());
    }
    let update = o.dir.join(setup::APP_EXE).is_file();
    let flow = ui::Flow {
        heading: if update { format!("Update wallpaper frame to {VERSION}") } else { format!("Install wallpaper frame {VERSION}") },
        content: "Live wallpapers for your Windows desktop.".into(),
        describe: Box::new(|dir: &Path| format!("Into {}", dir.display())),
        option: ("Create a desktop shortcut".into(), true),
        action: if update { "Update".into() } else { "Install".into() },
        change_dir: true,
        footer: "Installs just for you — no administrator rights needed.".into(),
        working: "Installing wallpaper frame…".into(),
        done_heading: "All set — wallpaper frame is installed".into(),
        done_option: Some(("Start wallpaper frame now".into(), true)),
        work: Box::new(move |dir, desktop| {
            install_into(&places, &bytes, &dir, desktop)?;
            let shortcut = if desktop { " or the shortcut on your desktop" } else { "" };
            Ok(format!("It's in:\n{}\n\nOpen it any time from the Start menu{shortcut}.", dir.display()))
        }),
    };
    let out = ui::run(flow, o.dir.clone());
    if out.done && out.done_option {
        let _ = Command::new(out.dir.join(setup::APP_EXE)).current_dir(&out.dir).spawn();
    }
    Ok(())
}

/// Copies the app into `dir` and hooks it up: uninstaller, shortcuts, "Installed apps".
fn install_into(p: &Places, installer: &[u8], dir: &Path, desktop: bool) -> Result<(), String> {
    let zip = payload::find(installer).ok_or("no package inside the installer")?;
    if dir.join(setup::APP_EXE).is_file() && !win::close_app(dir) {
        return Err("wallpaper frame is still running. Quit it from its tray icon, then run the installer again.".into());
    }
    let size = setup::unpack(zip, dir).map_err(|e| format!("Couldn't copy the files: {e}"))?;
    let uninstaller = setup::keep_uninstaller(&p.me, dir).map_err(|e| format!("Couldn't add the uninstaller: {e}"))?;
    let app = dir.join(setup::APP_EXE);
    if let Some(m) = &p.start_menu {
        let _ = std::fs::create_dir_all(m);
        win::shortcut(&m.join(LINK), &app, "Live wallpapers for Windows").map_err(|e| format!("Couldn't add the Start menu shortcut: {e}"))?;
    }
    if desktop && let Some(d) = &p.desktop {
        let _ = win::shortcut(&d.join(LINK), &app, "Live wallpapers for Windows");
    }
    win::register(&win::Entry { key: &p.reg_key, version: VERSION, dir, uninstaller: &uninstaller, size_bytes: size + installer.len() as u64 })
        .map_err(|e| format!("Couldn't add wallpaper frame to Installed apps: {e}"))
}

fn uninstall(o: &Opts) -> Result<(), String> {
    let places = Places::of(o)?;
    let me = places.me.clone();
    let ran = if o.quiet {
        remove(&places, &o.dir, false)?;
        true
    } else {
        let flow = ui::Flow {
            heading: "Uninstall wallpaper frame".into(),
            content: "This also removes its Start menu and desktop shortcuts. Your wallpapers in its wallpapers folder are kept unless you tick the box below.".into(),
            describe: Box::new(|dir: &Path| format!("Remove it from {}", dir.display())),
            option: ("Also remove my wallpapers (to the Recycle Bin) and settings".into(), false),
            action: "Uninstall".into(),
            change_dir: false,
            footer: String::new(),
            working: "Removing wallpaper frame…".into(),
            done_heading: "wallpaper frame has been removed".into(),
            done_option: None,
            work: Box::new(move |dir, wipe| {
                let stuck = remove(&places, &dir, wipe)?;
                let kept = dir.join(setup::WALLPAPERS);
                Ok(if stuck == 0 && !wipe && kept.is_dir() {
                    format!("Your wallpapers are still in:\n{}", kept.display())
                } else if stuck == 0 {
                    "Thanks for trying it.".to_string()
                } else {
                    format!("{stuck} file(s) were in use and stay until you delete them:\n{}", dir.display())
                })
            }),
        };
        ui::run(flow, o.dir.clone()).done
    };
    if ran && setup::is_inside(&me, &o.dir) {
        // a running exe can't delete itself: once this one exits, a hidden helper removes it
        // and the (now empty) folder
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let script = format!("ping -n 3 127.0.0.1 >nul & del /f /q \"{}\" & rmdir /q \"{}\"", me.display(), o.dir.display());
        // cmd reads its own quoting, not Rust's: hand it the line as is
        let _ = Command::new("cmd").args(["/d", "/c"]).raw_arg(format!("\"{script}\"")).creation_flags(CREATE_NO_WINDOW).spawn();
    }
    Ok(())
}

/// Takes the app out of `dir` and unhooks it. Returns how many files were stuck.
fn remove(p: &Places, dir: &Path, wipe_settings: bool) -> Result<usize, String> {
    if !win::close_app(dir) {
        return Err("wallpaper frame is still running. Quit it from its tray icon, then try again.".into());
    }
    // a test run under its own key must not touch the real start-with-Windows entry
    if p.reg_key == DEFAULT_KEY {
        let _ = wf_system::startup::disable();
    }
    for folder in [&p.start_menu, &p.desktop].into_iter().flatten() {
        let _ = std::fs::remove_file(folder.join(LINK));
    }
    win::unregister(&p.reg_key);
    let keep = setup::is_inside(&p.me, dir).then_some(p.me.as_path());
    // wallpapers are the user's own files: they go to the Recycle Bin, never straight away
    let walls = dir.join(setup::WALLPAPERS);
    if wipe_settings && walls.is_dir() {
        win::recycle(&walls);
    }
    let stuck = setup::clear(dir, keep, true);
    if wipe_settings {
        for var in ["APPDATA", "LOCALAPPDATA"] {
            if let Some(base) = std::env::var_os(var) {
                let _ = std::fs::remove_dir_all(PathBuf::from(base).join("wallpaper-frame"));
            }
        }
    }
    if keep.is_none() {
        let _ = std::fs::remove_dir(dir);
    }
    Ok(stuck.len())
}
