//! Is some other program making sound? (Used to mute or pause wallpaper audio.)

use windows::Win32::Media::Audio::Endpoints::IAudioMeterInformation;
use windows::Win32::Media::Audio::{AudioSessionStateActive, IAudioSessionControl2, IAudioSessionManager2};
use windows::Win32::System::Com::CLSCTX_ALL;
use windows::core::Interface;

use crate::com::{ComScope, default_render_device, device_enumerator};

/// Peak level below which an "active" session is treated as silent
/// (browsers keep streams open while paused).
const AUDIBLE: f32 = 0.001;

/// True if a process other than this one is currently playing audible sound on
/// the default output device. Returns false when there is no device.
pub fn other_apps_playing() -> bool {
    let _com = ComScope::enter();
    check().unwrap_or(false)
}

fn check() -> windows::core::Result<bool> {
    let device = default_render_device(&device_enumerator()?)?;
    let me = std::process::id();
    // SAFETY: COM is initialised; all calls are on valid interfaces from WASAPI.
    unsafe {
        let manager: IAudioSessionManager2 = device.Activate(CLSCTX_ALL, None)?;
        let sessions = manager.GetSessionEnumerator()?;
        for i in 0..sessions.GetCount()? {
            let Ok(session) = sessions.GetSession(i) else { continue };
            if session.GetState().ok() != Some(AudioSessionStateActive) {
                continue;
            }
            let Ok(control) = session.cast::<IAudioSessionControl2>() else { continue };
            // S_OK means it is the system sounds session.
            if control.IsSystemSoundsSession().0 == 0 || control.GetProcessId().ok() == Some(me) {
                continue;
            }
            let peak = session.cast::<IAudioMeterInformation>().and_then(|m| m.GetPeakValue()).unwrap_or(0.0);
            if peak > AUDIBLE {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

#[cfg(test)]
mod tests {
    #[test]
    fn other_apps_check_runs_without_a_device_or_with_one() {
        // Result depends on the machine; it just must not panic or hang.
        let _ = super::other_apps_playing();
        let _ = super::other_apps_playing();
    }
}
