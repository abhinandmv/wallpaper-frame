//! Single instance: the first copy owns a named mutex; later copies wake it
//! through a named auto-reset event and then exit. Names live in `Local\` (per user session).

use std::io;
use std::time::Duration;

use windows::Win32::Foundation::{
    CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, WAIT_OBJECT_0,
};
use windows::Win32::System::Threading::{
    CreateEventW, CreateMutexW, INFINITE, SetEvent, WaitForSingleObject,
};
use windows::core::HSTRING;

/// Default app id used for the object names.
pub const APP_ID: &str = "WallpaperFrame";

/// Result of [`acquire`].
#[derive(Debug)]
pub enum Instance {
    /// We are the first copy; keep the guard alive for the app's lifetime.
    Primary(PrimaryGuard),
    /// Another copy runs and has been asked to show itself; exit now.
    Secondary,
}

/// Held by the first copy. Closes its handles on drop.
#[derive(Debug)]
pub struct PrimaryGuard {
    mutex: HANDLE,
    activate: HANDLE,
}

// SAFETY: kernel handles are usable from any thread; the guard only waits on/closes them.
unsafe impl Send for PrimaryGuard {}
// SAFETY: waiting on an event from several threads is allowed by Win32.
unsafe impl Sync for PrimaryGuard {}

impl PrimaryGuard {
    /// Auto-reset event signalled when another copy starts (for custom wait loops).
    pub fn activation_event(&self) -> HANDLE {
        self.activate
    }

    /// Waits up to `timeout` for another copy to ask us to show; `true` if it did.
    pub fn wait_for_activation(&self, timeout: Duration) -> bool {
        let ms = u32::try_from(timeout.as_millis()).unwrap_or(INFINITE);
        // SAFETY: `activate` is a live event handle owned by self.
        unsafe { WaitForSingleObject(self.activate, ms) == WAIT_OBJECT_0 }
    }
}

impl Drop for PrimaryGuard {
    fn drop(&mut self) {
        // SAFETY: both handles are owned by self and closed exactly once.
        unsafe {
            let _ = CloseHandle(self.mutex);
            let _ = CloseHandle(self.activate);
        }
    }
}

/// [`acquire_as`] with [`APP_ID`].
pub fn acquire() -> io::Result<Instance> {
    acquire_as(APP_ID)
}

/// Claims the single-instance slot for `app_id`, or signals the copy that holds it.
pub fn acquire_as(app_id: &str) -> io::Result<Instance> {
    // Event first, so a primary always has it before its mutex is visible.
    // SAFETY: valid name; creates or opens the event.
    let activate = unsafe {
        CreateEventW(
            None,
            false,
            false,
            &HSTRING::from(format!(r"Local\{app_id}.Activate")),
        )
    }
    .map_err(io::Error::other)?;
    // SAFETY: valid name; creates or opens the mutex.
    let mutex = unsafe {
        CreateMutexW(
            None,
            false,
            &HSTRING::from(format!(r"Local\{app_id}.Instance")),
        )
    };
    // SAFETY: read immediately after CreateMutexW.
    let existed = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
    let mutex = match mutex {
        Ok(m) => m,
        Err(e) => {
            // SAFETY: closing the event we just opened.
            let _ = unsafe { CloseHandle(activate) };
            return Err(io::Error::other(e));
        }
    };
    if !existed {
        return Ok(Instance::Primary(PrimaryGuard { mutex, activate }));
    }
    // SAFETY: both handles were opened above and are closed once.
    let signalled = unsafe { SetEvent(activate) };
    // SAFETY: as above.
    unsafe {
        let _ = CloseHandle(mutex);
        let _ = CloseHandle(activate);
    }
    signalled.map_err(io::Error::other)?;
    Ok(Instance::Secondary)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unique_id() -> String {
        format!("WallpaperFrameTest-{}", crate::test_suffix())
    }

    #[test]
    fn second_copy_signals_first_and_is_told_to_exit() {
        let id = unique_id();
        let Instance::Primary(primary) = acquire_as(&id).unwrap() else {
            panic!("first acquire must be primary");
        };
        assert!(
            !primary.wait_for_activation(Duration::ZERO),
            "nobody signalled yet"
        );

        assert!(matches!(acquire_as(&id).unwrap(), Instance::Secondary));
        assert!(primary.wait_for_activation(Duration::from_secs(1)));
        assert!(
            !primary.wait_for_activation(Duration::ZERO),
            "event must auto-reset"
        );
    }

    #[test]
    fn slot_is_free_again_after_primary_drops() {
        let id = unique_id();
        let first = acquire_as(&id).unwrap();
        assert!(matches!(first, Instance::Primary(_)));
        drop(first);
        assert!(matches!(acquire_as(&id).unwrap(), Instance::Primary(_)));
    }

    #[test]
    fn different_ids_do_not_collide() {
        let (a, b) = (
            acquire_as(&unique_id()).unwrap(),
            acquire_as(&unique_id()).unwrap(),
        );
        assert!(matches!(a, Instance::Primary(_)) && matches!(b, Instance::Primary(_)));
    }

    #[test]
    fn primary_guard_can_wait_on_another_thread() {
        let id = unique_id();
        let Instance::Primary(primary) = acquire_as(&id).unwrap() else {
            panic!("expected primary");
        };
        let waiter =
            std::thread::spawn(move || primary.wait_for_activation(Duration::from_secs(5)));
        assert!(matches!(acquire_as(&id).unwrap(), Instance::Secondary));
        assert!(waiter.join().unwrap());
    }
}
