//! Puts our windows behind the desktop icons.
//!
//! Explorer draws the icons in a `SHELLDLL_DefView` window, and message 0x052C to `Progman`
//! asks it to set up a separate layer for a wallpaper. Where that layer lives differs between
//! Windows builds, so rather than branching on the build we take a snapshot of the shell's
//! windows ([`snapshot`]) and decide from where the icons actually are ([`choose`], pure).

use windows::Win32::Foundation::{HWND, LPARAM, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{InvalidateRect, MapWindowPoints};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, EnumChildWindows, EnumWindows, FindWindowExW, FindWindowW, GW_HWNDNEXT, GWL_EXSTYLE,
    GetClassNameW, GetForegroundWindow, GetTopWindow, GetWindow, GetWindowLongW, HWND_TOP, SMTO_NORMAL, SW_HIDE, SW_SHOWNA, SWP_NOACTIVATE, SWP_NOMOVE,
    SWP_NOSIZE, SendMessageTimeoutW, SetWindowPos, ShowWindow, WINDOW_EX_STYLE, WINDOW_STYLE, WS_CHILD,
    WS_CLIPCHILDREN, WS_CLIPSIBLINGS, WS_EX_NOACTIVATE, WS_EX_NOREDIRECTIONBITMAP, WS_EX_TRANSPARENT,
};
use windows::core::{BOOL, PCWSTR, w};

/// Where wallpaper windows go: their parent, and the icon view to stay under when it shares
/// that parent.
#[derive(Clone, Copy)]
pub struct Target {
    pub parent: HWND,
    pub behind: Option<HWND>,
}

/// One top-level shell window, as seen in a [`Shell`] snapshot. Handles are plain numbers so
/// the decision can be tested without windows.
#[derive(Clone, Debug, PartialEq)]
struct ShellWindow {
    hwnd: isize,
    is_progman: bool,
    /// Its `SHELLDLL_DefView` child, when the icons live in it.
    icons: Option<isize>,
}

/// The shell's top-level windows, front to back, plus Progman's own `WorkerW` child if any.
#[derive(Clone, Debug, Default, PartialEq)]
struct Shell {
    windows: Vec<ShellWindow>,
    progman_worker: Option<isize>,
}

/// Where to draw, given a snapshot: `(parent, icons to stay under)`.
///
/// - Icons inside `Progman` (newer Windows 11): draw in `Progman`, under the icon view.
/// - Icons inside a top-level `WorkerW` (older builds): draw in the first empty `WorkerW`
///   further back, the layer Explorer made for us.
/// - Otherwise: Progman's `WorkerW` child, if there is one.
fn choose(shell: &Shell) -> Option<(isize, Option<isize>)> {
    let fallback = shell.progman_worker.map(|w| (w, None));
    let Some(at) = shell.windows.iter().position(|s| s.icons.is_some()) else { return fallback };
    let host = &shell.windows[at];
    if host.is_progman {
        return Some((host.hwnd, host.icons));
    }
    shell.windows[at + 1..]
        .iter()
        .find(|s| !s.is_progman && s.icons.is_none())
        .map(|s| (s.hwnd, None))
        .or(fallback)
}

fn class_of(hwnd: HWND) -> String {
    let mut buf = [0u16; 64];
    // SAFETY: reads the class name into a local buffer.
    let n = unsafe { GetClassNameW(hwnd, &mut buf) };
    String::from_utf16_lossy(&buf[..n.max(0) as usize])
}

fn icon_view(hwnd: HWND) -> Option<isize> {
    // SAFETY: plain child-window lookup.
    unsafe { FindWindowExW(Some(hwnd), None, w!("SHELLDLL_DefView"), None) }.ok().map(|h| h.0 as isize)
}

/// Takes the snapshot [`choose`] decides from.
fn snapshot(progman: HWND) -> Shell {
    unsafe extern "system" fn each(hwnd: HWND, out: LPARAM) -> BOOL {
        let class = class_of(hwnd);
        if class == "Progman" || class == "WorkerW" {
            // SAFETY: `out` is the Vec owned by `snapshot` for this synchronous enumeration.
            let list = unsafe { &mut *(out.0 as *mut Vec<ShellWindow>) };
            list.push(ShellWindow { hwnd: hwnd.0 as isize, is_progman: class == "Progman", icons: icon_view(hwnd) });
        }
        BOOL(1)
    }
    let mut windows = Vec::new();
    // SAFETY: synchronous enumeration (front to back) writing into `windows`.
    unsafe {
        let _ = EnumWindows(Some(each), LPARAM(&raw mut windows as isize));
    }
    // SAFETY: plain child-window lookup.
    let progman_worker = unsafe { FindWindowExW(Some(progman), None, w!("WorkerW"), None) }.ok().map(|h| h.0 as isize);
    Shell { windows, progman_worker }
}

pub fn find_target() -> Option<Target> {
    // SAFETY: window lookups and a timed message to Explorer's Progman window.
    let progman = unsafe {
        let progman = FindWindowW(w!("Progman"), None).ok()?;
        // Asks Explorer to set up its wallpaper layer if it hasn't yet.
        let _ = SendMessageTimeoutW(progman, 0x052C, WPARAM(0xD), LPARAM(1), SMTO_NORMAL, 1000, None);
        progman
    };
    let (parent, behind) = choose(&snapshot(progman))?;
    Some(Target { parent: HWND(parent as _), behind: behind.map(|b| HWND(b as _)) })
}

/// Creates a wallpaper window straight inside the desktop, covering `screen` (virtual-screen
/// pixels) and under the icons. DirectComposition draws into it, or with `hosts_children` it
/// holds another window (a web page or a program).
pub fn create_window(target: Target, screen: RECT, hosts_children: bool) -> Option<HWND> {
    create(target, screen, hosts_children, false)
}

/// A see-through window for widgets over `area`. Clicks pass through it, and it cuts no hole
/// in the wallpaper windows under it (`WS_EX_TRANSPARENT` keeps it out of their clipping).
pub fn create_widget_window(target: Target, area: RECT) -> Option<HWND> {
    create(target, area, false, true)
}

fn create(target: Target, screen: RECT, hosts_children: bool, widget: bool) -> Option<HWND> {
    let mut corners = [POINT { x: screen.left, y: screen.top }, POINT { x: screen.right, y: screen.bottom }];
    // Hidden until it sits in the right place, so it never flashes over the icons.
    let mut style = WINDOW_STYLE(WS_CHILD.0 | WS_CLIPSIBLINGS.0);
    let mut ex = WINDOW_EX_STYLE(WS_EX_NOACTIVATE.0);
    if hosts_children {
        style.0 |= WS_CLIPCHILDREN.0;
    } else {
        // DirectComposition draws it; hosted windows need a normal surface instead.
        ex.0 |= WS_EX_NOREDIRECTIONBITMAP.0;
    }
    if widget {
        ex.0 |= WS_EX_TRANSPARENT.0;
    }
    // Straight under the icons, or for wallpapers under the widgets there, so they stay covered
    // by neither for a moment.
    let above = if widget { target.behind } else { last_widget(target).or(target.behind) };
    // SAFETY: creates our own window of the class registered by `tray::create_window`, as a
    // child of a live Explorer window, then places and shows it.
    unsafe {
        MapWindowPoints(None, Some(target.parent), &mut corners);
        let [a, b] = corners;
        let hwnd = CreateWindowExW(
            ex,
            crate::tray::SURFACE_CLASS,
            w!("wallpaper frame"),
            style,
            a.x,
            a.y,
            b.x - a.x,
            b.y - a.y,
            Some(target.parent),
            None,
            GetModuleHandleW(None).ok().map(Into::into),
            None,
        )
        .ok()?;
        if let Some(above) = above {
            let _ = SetWindowPos(hwnd, Some(above), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
        }
        let _ = ShowWindow(hwnd, SW_SHOWNA);
        Some(hwnd)
    }
}

/// The front window of the wallpaper layer: right under the icons when they share a parent.
fn front(target: Target) -> windows::core::Result<HWND> {
    // SAFETY: read-only Z-order lookup.
    unsafe {
        match target.behind {
            Some(icons) => GetWindow(icons, GW_HWNDNEXT),
            None => GetTopWindow(Some(target.parent)),
        }
    }
}

/// The last of the widget windows in front of the wallpapers, if any.
fn last_widget(target: Target) -> Option<HWND> {
    let mut last = None;
    let mut next = front(target);
    while let Ok(h) = next
        && class_of(h) == "WallpaperFrameSurface"
        // SAFETY: read-only style and Z-order lookups.
        && unsafe { GetWindowLongW(h, GWL_EXSTYLE) } as u32 & WS_EX_TRANSPARENT.0 != 0
    {
        last = Some(h);
        // SAFETY: as above.
        next = unsafe { GetWindow(h, GW_HWNDNEXT) };
    }
    last
}

/// Clicking the desktop can lift our window above the icon view when they share a parent.
/// If `child` is no longer found below the icons, it is moved back under them.
pub fn keep_behind_icons(child: HWND, target: Target) {
    let Some(icons) = target.behind else { return };
    // SAFETY: Z-order walk among the parent's children, and a move of our own window.
    unsafe {
        let mut below = GetWindow(icons, GW_HWNDNEXT);
        while let Ok(h) = below {
            if h == child {
                return;
            }
            below = GetWindow(h, GW_HWNDNEXT);
        }
        let _ = SetWindowPos(child, Some(icons), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
    }
}

/// Keeps the widget windows `layers` in front of every wallpaper window: straight under the
/// icons when they share a parent, else on top of it. A page or program that opens later is
/// put under the icons too, which would cover them.
pub fn keep_in_front(layers: &[HWND], target: Target) {
    // SAFETY: Z-order walk among the parent's children, and moves of our own windows.
    unsafe {
        let mut next = front(target);
        let mut leading = 0;
        while let Ok(h) = next
            && layers.contains(&h)
        {
            leading += 1;
            next = GetWindow(h, GW_HWNDNEXT);
        }
        if leading == layers.len() {
            return;
        }
        for &layer in layers {
            let _ = SetWindowPos(layer, Some(target.behind.unwrap_or(HWND_TOP)), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
        }
    }
}

/// Shows or hides one of our windows; true when it was visible and is now hidden.
pub fn set_visible(child: HWND, visible: bool) -> bool {
    // SAFETY: visibility change of our own window; returns whether it was visible before.
    let was_visible = unsafe { ShowWindow(child, if visible { SW_SHOWNA } else { SW_HIDE }) }.as_bool();
    was_visible && !visible
}

/// Asks the desktop and everything in it to repaint, so the normal wallpaper and the icons
/// come back where our windows were.
pub fn refresh(parent: HWND) {
    unsafe extern "system" fn repaint(hwnd: HWND, _: LPARAM) -> BOOL {
        // SAFETY: invalidation request only.
        let _ = unsafe { InvalidateRect(Some(hwnd), None, true) };
        BOOL(1)
    }
    // SAFETY: invalidation requests only.
    unsafe {
        let _ = InvalidateRect(Some(parent), None, true);
        let _ = EnumChildWindows(Some(parent), Some(repaint), LPARAM(0));
    }
}

/// True while the left mouse button is down over the desktop itself (icons, or the bare
/// wallpaper), not over some window. Read-only polling, no hooks.
pub fn pressed_on_desktop(pt: POINT) -> bool {
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON};
    use windows::Win32::UI::WindowsAndMessaging::{GA_ROOT, GetAncestor, WindowFromPoint};
    // SAFETY: read-only input and window queries.
    unsafe {
        if GetAsyncKeyState(i32::from(VK_LBUTTON.0)) >= 0 {
            return false; // high bit clear: not down
        }
        let root = GetAncestor(WindowFromPoint(pt), GA_ROOT);
        matches!(class_of(root).as_str(), "Progman" | "WorkerW")
    }
}

/// Class of the full-screen windows of "Arrange on real desktop".
pub const ARRANGE_CLASS: PCWSTR = w!("WallpaperFrameArrange");

/// Classes of the worker's windows, which must not count as a fullscreen app.
fn is_our_class(class: &str) -> bool {
    matches!(class, "WallpaperFrameSurface" | "WallpaperFrameArrange")
}

/// True when the foreground window is the worker's, or sits inside one of its wallpaper
/// windows: an embedded program keeps the focus it had as a top-level window.
pub fn foreground_is_ours() -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{GA_PARENT, GetAncestor};
    // SAFETY: read-only window queries.
    unsafe {
        let mut w = GetForegroundWindow();
        for _ in 0..64 {
            if w.is_invalid() {
                break;
            }
            if is_our_class(&class_of(w)) {
                return true;
            }
            w = GetAncestor(w, GA_PARENT);
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn win(hwnd: isize, is_progman: bool, icons: Option<isize>) -> ShellWindow {
        ShellWindow { hwnd, is_progman, icons }
    }

    #[test]
    fn the_worker_s_windows_never_count_as_a_fullscreen_app() {
        // SAFETY: static literals.
        let ours = unsafe { [ARRANGE_CLASS.to_string().unwrap(), crate::tray::SURFACE_CLASS.to_string().unwrap()] };
        assert!(ours.iter().all(|c| is_our_class(c)));
        assert!(!["", "WallpaperFrameTray", "UnrealWindow", "Progman"].into_iter().any(is_our_class));
    }

    #[test]
    fn icons_in_progman_means_draw_in_progman_under_them() {
        let shell = Shell { windows: vec![win(1, false, None), win(2, true, Some(20))], progman_worker: Some(21) };
        assert_eq!(choose(&shell), Some((2, Some(20))));
    }

    #[test]
    fn icons_in_a_workerw_means_the_empty_workerw_behind_it() {
        let shell = Shell {
            // An unrelated empty WorkerW in front must not be picked.
            windows: vec![win(5, false, None), win(6, false, Some(60)), win(7, false, None), win(8, true, None)],
            progman_worker: None,
        };
        assert_eq!(choose(&shell), Some((7, None)));
    }

    #[test]
    fn falls_back_to_progmans_workerw() {
        let no_layer = Shell { windows: vec![win(6, false, Some(60)), win(8, true, None)], progman_worker: Some(9) };
        assert_eq!(choose(&no_layer), Some((9, None)));
        let no_icons = Shell { windows: vec![win(8, true, None)], progman_worker: Some(9) };
        assert_eq!(choose(&no_icons), Some((9, None)));
        assert_eq!(choose(&Shell::default()), None);
    }
}
