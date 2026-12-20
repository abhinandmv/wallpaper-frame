//! Global hotkeys: Ctrl+Alt+P pause, Ctrl+Alt+M mute, Ctrl+Alt+N next wallpaper.

use windows::Win32::Foundation::{HWND, WPARAM};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, RegisterHotKey, UnregisterHotKey,
};
use windows::Win32::UI::WindowsAndMessaging::WM_HOTKEY;

/// What a hotkey asks the app to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HotkeyAction {
    /// Ctrl+Alt+P.
    TogglePause,
    /// Ctrl+Alt+M.
    ToggleMute,
    /// Ctrl+Alt+N.
    NextWallpaper,
}

// Arbitrary id range ("WF") to avoid clashing with other ids on the same window.
const ID_BASE: i32 = 0x5746;

impl HotkeyAction {
    /// Every action, in registration order.
    pub const ALL: [Self; 3] = [Self::TogglePause, Self::ToggleMute, Self::NextWallpaper];

    fn id(self) -> i32 {
        ID_BASE + self as i32
    }

    fn key(self) -> u8 {
        match self {
            Self::TogglePause => b'P',
            Self::ToggleMute => b'M',
            Self::NextWallpaper => b'N',
        }
    }

    /// Human-readable combo, e.g. `Ctrl+Alt+P`.
    pub fn combo(self) -> String {
        format!("Ctrl+Alt+{}", self.key() as char)
    }
}

/// Registered hotkeys; unregisters them on drop. Must be dropped on the registering thread.
#[derive(Debug)]
pub struct Hotkeys {
    window: Option<HWND>,
    registered: Vec<HotkeyAction>,
    failed: Vec<HotkeyAction>,
}

impl Hotkeys {
    /// Hotkeys that are active.
    pub fn registered(&self) -> &[HotkeyAction] {
        &self.registered
    }

    /// Hotkeys that could not be registered (usually taken by another app).
    pub fn failed(&self) -> &[HotkeyAction] {
        &self.failed
    }
}

/// Registers all hotkeys for `window`, or for the calling thread's queue when `None`.
/// One failing combo doesn't stop the others; see [`Hotkeys::failed`].
pub fn register(window: Option<HWND>) -> Hotkeys {
    let (mut registered, mut failed) = (Vec::new(), Vec::new());
    for action in HotkeyAction::ALL {
        // SAFETY: plain Win32 call; an invalid window just makes it fail.
        let ok = unsafe {
            RegisterHotKey(
                window,
                action.id(),
                MOD_CONTROL | MOD_ALT | MOD_NOREPEAT,
                action.key().into(),
            )
        };
        if ok.is_ok() {
            &mut registered
        } else {
            &mut failed
        }
        .push(action);
    }
    Hotkeys {
        window,
        registered,
        failed,
    }
}

impl Drop for Hotkeys {
    fn drop(&mut self) {
        for action in &self.registered {
            // SAFETY: unregisters an id we registered on this window/thread.
            let _ = unsafe { UnregisterHotKey(self.window, action.id()) };
        }
    }
}

/// Maps a window message to our action, if it is one of our `WM_HOTKEY`s.
pub fn action_for(message: u32, wparam: WPARAM) -> Option<HotkeyAction> {
    if message != WM_HOTKEY {
        return None;
    }
    HotkeyAction::ALL
        .into_iter()
        .find(|a| a.id() as usize == wparam.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Foundation::LPARAM;
    use windows::Win32::System::Threading::GetCurrentThreadId;
    use windows::Win32::UI::WindowsAndMessaging::{
        MSG, PM_REMOVE, PeekMessageW, PostThreadMessageW, WM_KEYDOWN,
    };

    #[test]
    fn registers_reports_and_unregisters_on_drop() {
        let first = register(None);
        assert_eq!(first.registered().len() + first.failed().len(), 3);
        let taken = first.failed().to_vec();
        drop(first);

        // After drop our combos are free again, so the same set registers.
        let second = register(None);
        assert_eq!(
            second.failed(),
            taken.as_slice(),
            "drop must release our hotkeys"
        );
    }

    #[test]
    fn translates_only_our_hotkey_messages() {
        for action in HotkeyAction::ALL {
            assert_eq!(
                action_for(WM_HOTKEY, WPARAM(action.id() as usize)),
                Some(action)
            );
            assert_eq!(action_for(WM_KEYDOWN, WPARAM(action.id() as usize)), None);
        }
        assert_eq!(action_for(WM_HOTKEY, WPARAM(1)), None);
        assert_eq!(HotkeyAction::NextWallpaper.combo(), "Ctrl+Alt+N");
    }

    #[test]
    fn hotkey_message_from_thread_queue_is_recognised() {
        let mut msg = MSG::default();
        // SAFETY: creates this thread's message queue; no window involved.
        let _ = unsafe { PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE) };
        let id = HotkeyAction::ToggleMute.id() as usize;
        // SAFETY: posting to our own thread, which now has a queue.
        unsafe { PostThreadMessageW(GetCurrentThreadId(), WM_HOTKEY, WPARAM(id), LPARAM(0)) }
            .unwrap();
        // SAFETY: valid out-pointer; filters to WM_HOTKEY only.
        let got = unsafe { PeekMessageW(&mut msg, None, WM_HOTKEY, WM_HOTKEY, PM_REMOVE) };
        assert!(got.as_bool());
        assert_eq!(
            action_for(msg.message, msg.wParam),
            Some(HotkeyAction::ToggleMute)
        );
    }
}
