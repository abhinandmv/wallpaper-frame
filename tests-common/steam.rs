// Where this PC keeps Wallpaper Engine's Steam files, for the tests that check real
// wallpapers. `WF_STEAM_ROOT` overrides; otherwise the Steam folder Windows records. When
// neither exists the paths point nowhere and those tests skip.
// Included by tests with `#[path = "../../../tests-common/steam.rs"] mod steam;`.
#![allow(dead_code)]

use std::path::PathBuf;
use std::sync::LazyLock;

static ROOT: LazyLock<PathBuf> = LazyLock::new(|| {
    if let Some(root) = std::env::var_os("WF_STEAM_ROOT").filter(|v| !v.is_empty()) {
        return PathBuf::from(root);
    }
    std::process::Command::new("reg")
        .args(["query", r"HKCU\Software\Valve\Steam", "/v", "SteamPath"])
        .output()
        .ok()
        .and_then(|o| {
            let text = String::from_utf8_lossy(&o.stdout).into_owned();
            let line = text.lines().find(|l| l.contains("SteamPath"))?.to_owned();
            Some(PathBuf::from(line.split("REG_SZ").nth(1)?.trim()))
        })
        .unwrap_or_else(|| PathBuf::from(r"\\no-steam-here"))
});

/// `<steam>\steamapps\workshop\content\431960`: installed Workshop wallpapers.
pub static WORKSHOP: LazyLock<String> = LazyLock::new(|| ROOT.join(r"steamapps\workshop\content\431960").to_string_lossy().into_owned());
/// `<steam>\steamapps\common\wallpaper_engine`.
pub static WE_ROOT: LazyLock<String> = LazyLock::new(|| ROOT.join(r"steamapps\common\wallpaper_engine").to_string_lossy().into_owned());
/// Wallpaper Engine's stock assets folder.
pub static ASSETS: LazyLock<String> = LazyLock::new(|| ROOT.join(r"steamapps\common\wallpaper_engine\assets").to_string_lossy().into_owned());
