use super::*;

const LEFT: isize = 1;
const RIGHT: isize = 2;
const SCREEN_L: Rect = Rect::new(0, 0, 1920, 1080);
// A taller 2560x1440 screen to the right, its top edge 360 px above the primary.
const SCREEN_R: Rect = Rect::new(1920, -360, 4480, 1080);

fn two_screens() -> Snapshot {
    Snapshot {
        displays: vec![
            Display { id: LEFT, bounds: SCREEN_L },
            Display { id: RIGHT, bounds: SCREEN_R },
        ],
        ..Snapshot::default()
    }
}

fn with_window(exe: &str, bounds: Rect, display: isize) -> Snapshot {
    Snapshot {
        active: Some(ActiveWindow { exe: exe.into(), bounds, display, ..Default::default() }),
        ..two_screens()
    }
}

fn win_mut(s: &mut Snapshot) -> &mut ActiveWindow {
    s.active.as_mut().unwrap()
}

fn everywhere() -> Policy {
    Policy { reach: Reach::Everywhere, ..Policy::default() }
}

fn rules(list: &[(&str, AppRule)]) -> Policy {
    Policy {
        app_rules: list.iter().map(|(k, v)| (k.to_string(), *v)).collect(),
        ..Policy::default()
    }
}

const PLAY: Verdict = Verdict::Play;
const FULL: Verdict = Verdict::Pause(Why::Fullscreen);

fn verdicts(s: &Snapshot, p: &Policy) -> Vec<Verdict> {
    decide(s, p).into_iter().map(|(_, v)| v).collect()
}

#[test]
fn nothing_happening_plays_everywhere() {
    assert_eq!(decide(&two_screens(), &Policy::default()), vec![(LEFT, PLAY), (RIGHT, PLAY)]);
}

#[test]
fn small_window_plays() {
    let s = with_window("notepad.exe", Rect::new(100, 100, 900, 700), LEFT);
    assert_eq!(verdicts(&s, &Policy::default()), [PLAY, PLAY]);
}

#[test]
fn game_on_second_screen_pauses_only_that_screen() {
    let s = with_window("game.exe", SCREEN_R, RIGHT);
    assert_eq!(decide(&s, &Policy::default()), vec![(LEFT, PLAY), (RIGHT, FULL)]);
}

#[test]
fn game_on_second_screen_pauses_all_when_reach_is_everywhere() {
    let s = with_window("game.exe", SCREEN_R, RIGHT);
    assert_eq!(verdicts(&s, &everywhere()), [FULL, FULL]);
}

#[test]
fn fullscreen_pause_can_be_turned_off() {
    let s = with_window("game.exe", SCREEN_L, LEFT);
    let p = Policy { pause_on_fullscreen: false, ..Policy::default() };
    assert_eq!(verdicts(&s, &p), [PLAY, PLAY]);
}

#[test]
fn overhang_of_a_few_pixels_still_counts() {
    let s = with_window("game.exe", Rect::new(-2, -2, 1922, 1082), LEFT);
    assert_eq!(verdicts(&s, &Policy::default()), [FULL, PLAY]);
}

#[test]
fn shortfall_within_slack_counts() {
    for b in [
        Rect::new(1, 0, 1920, 1080),
        Rect::new(0, 0, 1919, 1080),
        Rect::new(0, 2, 1920, 1078),
        Rect::new(2, 2, 1918, 1078),
    ] {
        let s = with_window("game.exe", b, LEFT);
        assert_eq!(verdicts(&s, &Policy::default()), [FULL, PLAY], "{b:?}");
    }
}

#[test]
fn shortfall_beyond_slack_does_not_count() {
    let s = with_window("game.exe", Rect::new(0, 0, 1917, 1080), LEFT);
    assert_eq!(verdicts(&s, &Policy::default()), [PLAY, PLAY]);
    let zero = Policy { cover_slack_px: 0, ..Policy::default() };
    let s = with_window("game.exe", Rect::new(0, 0, 1919, 1080), LEFT);
    assert_eq!(verdicts(&s, &zero), [PLAY, PLAY]);
}

#[test]
fn maximized_with_visible_taskbar_is_not_fullscreen() {
    // GetWindowRect of a maximized window: 8px invisible borders, bottom stops at the taskbar.
    let mut s = with_window("code.exe", Rect::new(-8, -8, 1928, 1048), LEFT);
    win_mut(&mut s).maximized = true;
    assert_eq!(verdicts(&s, &Policy::default()), [PLAY, PLAY]);
}

#[test]
fn maximized_pauses_its_screen_when_enabled() {
    let mut s = with_window("code.exe", Rect::new(1912, -368, 4488, 1032), RIGHT);
    win_mut(&mut s).maximized = true;
    let p = Policy { pause_on_maximized: true, ..Policy::default() };
    assert_eq!(verdicts(&s, &p), [PLAY, Verdict::Pause(Why::Maximized)]);
    let p = Policy { pause_on_maximized: true, ..everywhere() };
    assert_eq!(verdicts(&s, &p), [Verdict::Pause(Why::Maximized); 2]);
}

#[test]
fn shell_fullscreen_flag_pauses_the_active_window_screen() {
    let mut s = with_window("game.exe", Rect::new(0, 0, 800, 600), RIGHT);
    s.shell_says_fullscreen = true;
    assert_eq!(verdicts(&s, &Policy::default()), [PLAY, FULL]);
}

#[test]
fn shell_fullscreen_flag_without_window_pauses_all() {
    let mut s = two_screens();
    s.shell_says_fullscreen = true;
    assert_eq!(verdicts(&s, &Policy::default()), [FULL, FULL]);
}

#[test]
fn keep_running_app_overrides_fullscreen() {
    let mut s = with_window("chrome.exe", SCREEN_L, LEFT);
    s.shell_says_fullscreen = true;
    win_mut(&mut s).maximized = true;
    let p = Policy { pause_on_maximized: true, ..rules(&[("chrome.exe", AppRule::KeepRunning)]) };
    assert_eq!(verdicts(&s, &p), [PLAY, PLAY]);
}

#[test]
fn mute_app_plays_muted_even_when_fullscreen() {
    let p = rules(&[("mpc-hc64.exe", AppRule::Mute)]);
    let small = with_window("mpc-hc64.exe", Rect::new(240, 160, 1040, 610), LEFT);
    assert_eq!(verdicts(&small, &p), [Verdict::PlayMuted; 2]);
    let full = with_window("mpc-hc64.exe", SCREEN_L, LEFT);
    assert_eq!(verdicts(&full, &p), [Verdict::PlayMuted; 2]);
}

#[test]
fn pause_app_pauses_even_when_windowed() {
    let s = with_window("obs64.exe", Rect::new(2000, 100, 2800, 600), RIGHT);
    let p = rules(&[("obs64.exe", AppRule::Pause)]);
    assert_eq!(verdicts(&s, &p), [PLAY, Verdict::Pause(Why::AppRule)]);
    let p = Policy { reach: Reach::Everywhere, ..p };
    assert_eq!(verdicts(&s, &p), [Verdict::Pause(Why::AppRule); 2]);
}

#[test]
fn exe_matching_ignores_case_and_path() {
    let p = rules(&[("C:\\Tools\\OBS64.EXE", AppRule::Pause)]);
    for exe in ["obs64.exe", "D:/apps/Obs64.Exe", "C:\\Program Files\\obs-studio\\bin\\64bit\\obs64.exe"] {
        let s = with_window(exe, Rect::new(0, 0, 10, 10), LEFT);
        assert_eq!(verdicts(&s, &p)[0], Verdict::Pause(Why::AppRule), "{exe}");
    }
    let other = with_window("obs.exe", Rect::new(0, 0, 10, 10), LEFT);
    assert_eq!(verdicts(&other, &p), [PLAY, PLAY]);
    assert_eq!(exe_key("A\\B/C.EXE"), "c.exe");
}

#[test]
fn battery_pauses_all_only_when_enabled() {
    let mut s = two_screens();
    s.on_battery = true;
    assert_eq!(verdicts(&s, &Policy::default()), [PLAY, PLAY]);
    let p = Policy { pause_on_battery: true, ..Policy::default() };
    assert_eq!(verdicts(&s, &p), [Verdict::Pause(Why::OnBattery); 2]);
}

#[test]
fn battery_saver_pauses_all_unless_disabled() {
    let mut s = two_screens();
    s.battery_saver = true;
    assert_eq!(verdicts(&s, &Policy::default()), [Verdict::Pause(Why::BatterySaver); 2]);
    let p = Policy { pause_on_battery_saver: false, ..Policy::default() };
    assert_eq!(verdicts(&s, &p), [PLAY, PLAY]);
}

#[test]
fn battery_saver_beats_keep_running_app() {
    let mut s = with_window("chrome.exe", SCREEN_L, LEFT);
    s.battery_saver = true;
    let p = rules(&[("chrome.exe", AppRule::KeepRunning)]);
    assert_eq!(verdicts(&s, &p), [Verdict::Pause(Why::BatterySaver); 2]);
}

#[test]
fn manual_pause_pauses_everything() {
    let s = with_window("chrome.exe", Rect::new(0, 0, 10, 10), LEFT);
    let p = Policy { manual_pause: true, ..rules(&[("chrome.exe", AppRule::KeepRunning)]) };
    assert_eq!(verdicts(&s, &p), [Verdict::Pause(Why::Manual); 2]);
}

#[test]
fn session_away_wins_over_everything() {
    let mut s = with_window("game.exe", SCREEN_L, LEFT);
    s.session_away = true;
    s.battery_saver = true;
    let p = Policy { manual_pause: true, ..Policy::default() };
    assert_eq!(verdicts(&s, &p), [Verdict::Pause(Why::SessionAway); 2]);
}

#[test]
fn shell_window_never_pauses() {
    let mut s = with_window("explorer.exe", SCREEN_L, LEFT);
    win_mut(&mut s).is_shell = true;
    win_mut(&mut s).maximized = true;
    s.shell_says_fullscreen = true;
    let p = Policy { pause_on_maximized: true, ..rules(&[("explorer.exe", AppRule::Pause)]) };
    assert_eq!(verdicts(&s, &p), [PLAY, PLAY]);
}

#[test]
fn our_own_window_never_pauses() {
    let mut s = with_window("wallpaper-frame.exe", SCREEN_R, RIGHT);
    win_mut(&mut s).is_ours = true;
    s.shell_says_fullscreen = true;
    assert_eq!(verdicts(&s, &everywhere()), [PLAY, PLAY]);
}

#[test]
fn window_on_unknown_display_does_not_pause() {
    let s = with_window("game.exe", SCREEN_L, 99);
    assert_eq!(verdicts(&s, &Policy::default()), [PLAY, PLAY]);
}

#[test]
fn no_displays_gives_empty_result() {
    assert!(decide(&Snapshot::default(), &Policy::default()).is_empty());
}

#[cfg(windows)]
#[test]
fn live_probe_is_sane() {
    let s = probe();
    for d in &s.displays {
        assert!(d.bounds.right > d.bounds.left && d.bounds.bottom > d.bounds.top, "{d:?}");
    }
    if let Some(w) = &s.active {
        assert!(w.bounds.right >= w.bounds.left);
    }
    assert_eq!(decide(&s, &Policy::default()).len(), s.displays.len());
}

#[test]
fn covered_screens_do_not_depend_on_what_pauses_wallpapers() {
    let game = with_window("game.exe", SCREEN_R, RIGHT);
    let off = Policy { pause_on_fullscreen: false, manual_pause: true, ..Policy::default() };
    assert_eq!(covered(&game, &off), [RIGHT]);
    assert_eq!(covered(&game, &everywhere()), [RIGHT], "the other screen is still visible");
    assert_eq!(covered(&game, &rules(&[("game.exe", AppRule::KeepRunning)])), [0; 0]);
    assert_eq!(covered(&game, &rules(&[("game.exe", AppRule::Mute)])), [RIGHT]);
}

#[test]
fn only_a_window_that_hides_the_screen_covers_it() {
    let mut s = with_window("code.exe", Rect::new(-8, -8, 1928, 1048), LEFT);
    win_mut(&mut s).maximized = true;
    // Something may be fullscreen elsewhere, but this window leaves its own screen visible.
    s.shell_says_fullscreen = true;
    let p = Policy { pause_on_maximized: true, ..rules(&[("code.exe", AppRule::Pause)]) };
    assert_eq!(covered(&s, &p), [0; 0]);
    s.active = None;
    assert_eq!(covered(&s, &p), [LEFT, RIGHT], "exclusive fullscreen");
    s.shell_says_fullscreen = false;
    assert_eq!(covered(&s, &p), [0; 0]);

    let mut desktop = with_window("explorer.exe", SCREEN_L, LEFT);
    win_mut(&mut desktop).is_shell = true;
    assert_eq!(covered(&desktop, &p), [0; 0]);
}
