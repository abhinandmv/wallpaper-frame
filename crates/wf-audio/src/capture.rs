//! Listening to the system mix (WASAPI loopback on the default output device).

use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use windows::Win32::Media::Audio::{
    AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_LOOPBACK, IAudioCaptureClient,
    IAudioClient,
};
use windows::Win32::System::Com::CLSCTX_ALL;

use crate::com::{ComScope, CoMem, default_render_device, device_enumerator, device_id, layout};
use crate::{BANDS, Spectrum, append_stereo};

/// How often the capture thread wakes to drain packets and refresh the spectrum.
const TICK: Duration = Duration::from_millis(16);
/// No packets for this long means nothing is playing.
const QUIET_AFTER: Duration = Duration::from_millis(50);
/// How often to look for a new default output device.
const DEVICE_CHECK: Duration = Duration::from_secs(1);
/// Wait before retrying when there is no usable device.
const RETRY: Duration = Duration::from_secs(1);

struct Shared {
    stop: AtomicBool,
    capturing: AtomicBool,
    levels: Mutex<[f32; 2 * BANDS]>,
}

impl Shared {
    fn publish(&self, levels: [f32; 2 * BANDS]) {
        *self.levels.lock().unwrap_or_else(|e| e.into_inner()) = levels;
    }
}

/// Live spectrum of everything Windows is playing.
///
/// Runs one background thread that follows default-device changes and keeps
/// retrying when no output device exists. After [`stop`](Self::stop) (or drop)
/// the thread is gone, so a stopped capture costs nothing.
pub struct LoopbackCapture {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}

impl LoopbackCapture {
    pub fn start() -> io::Result<Self> {
        let shared = Arc::new(Shared {
            stop: AtomicBool::new(false),
            capturing: AtomicBool::new(false),
            levels: Mutex::new([0.0; 2 * BANDS]),
        });
        let s = shared.clone();
        let thread = thread::Builder::new().name("wf-audio-loopback".into()).spawn(move || run(&s))?;
        Ok(Self { shared, thread: Some(thread) })
    }

    /// 64 left then 64 right levels in 0..1; all zero when silent or stopped.
    pub fn latest_spectrum(&self) -> [f32; 2 * BANDS] {
        *self.shared.levels.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// True while a device is open and being listened to.
    pub fn is_capturing(&self) -> bool {
        self.shared.capturing.load(Ordering::Relaxed)
    }

    /// Stops and joins the thread. Safe to call more than once.
    pub fn stop(&mut self) {
        self.shared.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            t.thread().unpark();
            let _ = t.join();
        }
    }
}

impl Drop for LoopbackCapture {
    fn drop(&mut self) {
        self.stop();
    }
}

fn run(shared: &Shared) {
    let _com = ComScope::enter();
    while !shared.stop.load(Ordering::Relaxed) {
        let result = listen(shared);
        shared.capturing.store(false, Ordering::Relaxed);
        shared.publish([0.0; 2 * BANDS]);
        if result.is_err() {
            // No device / device vanished: try again shortly (stop() unparks us).
            thread::park_timeout(RETRY);
        }
    }
}

/// Captures from the current default device until stopped or the default changes.
fn listen(shared: &Shared) -> io::Result<()> {
    let enumerator = device_enumerator()?;
    let device = default_render_device(&enumerator)?;
    let id = device_id(&device)?;
    // SAFETY: valid device; COM initialised on this thread.
    let client: IAudioClient = unsafe { device.Activate(CLSCTX_ALL, None) }?;
    // SAFETY: GetMixFormat returns a COM allocation owned by `mix`.
    let mix = CoMem(unsafe { client.GetMixFormat() }?);
    // SAFETY: mix points to a valid WAVEFORMATEX from WASAPI.
    let fmt = unsafe { layout(mix.0) }?;
    // SAFETY: shared-mode loopback with the device's own mix format, 100 ms buffer.
    unsafe { client.Initialize(AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_LOOPBACK, 1_000_000, 0, mix.0, None) }?;
    // SAFETY: client is initialised.
    let capture: IAudioCaptureClient = unsafe { client.GetService() }?;
    // SAFETY: client is initialised.
    unsafe { client.Start() }?;
    shared.capturing.store(true, Ordering::Relaxed);

    let result = pump(shared, &enumerator, &id, &capture, fmt);
    // SAFETY: stopping a started client; failure (device gone) is harmless.
    let _ = unsafe { client.Stop() };
    result
}

fn pump(
    shared: &Shared,
    enumerator: &windows::Win32::Media::Audio::IMMDeviceEnumerator,
    id: &str,
    capture: &IAudioCaptureClient,
    fmt: crate::com::Layout,
) -> io::Result<()> {
    let mut spectrum = Spectrum::new(fmt.rate);
    let mut samples = Vec::new();
    let mut last = Instant::now();
    let mut last_packet = last;
    let mut last_check = last;
    while !shared.stop.load(Ordering::Relaxed) {
        thread::park_timeout(TICK);
        let mut got = false;
        // SAFETY: capture client is started; each GetBuffer is paired with ReleaseBuffer.
        while unsafe { capture.GetNextPacketSize() }? > 0 {
            let mut data = std::ptr::null_mut();
            let (mut frames, mut flags) = (0u32, 0u32);
            // SAFETY: out-pointers are valid locals.
            unsafe { capture.GetBuffer(&mut data, &mut frames, &mut flags, None, None) }?;
            samples.clear();
            if flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0 || data.is_null() {
                spectrum.push_silence(frames as usize);
            } else {
                // SAFETY: WASAPI guarantees `frames * block_align` readable bytes until ReleaseBuffer.
                let bytes = unsafe { std::slice::from_raw_parts(data, frames as usize * fmt.block_align) };
                append_stereo(bytes, fmt.channels, fmt.format, &mut samples);
                spectrum.push(&samples);
            }
            // SAFETY: releases exactly what GetBuffer handed out.
            unsafe { capture.ReleaseBuffer(frames) }?;
            got = true;
        }

        let now = Instant::now();
        let dt = now - last;
        last = now;
        if got {
            last_packet = now;
        } else if now - last_packet > QUIET_AFTER {
            // Loopback sends nothing while nothing plays: feed real silence so levels fall to 0.
            spectrum.push_silence((dt.as_secs_f32() * fmt.rate as f32) as usize);
        }
        shared.publish(spectrum.update(dt.as_secs_f32()));

        if now - last_check > DEVICE_CHECK {
            last_check = now;
            if default_render_device(enumerator).and_then(|d| device_id(&d)).ok().as_deref() != Some(id) {
                return Ok(());
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loopback_starts_polls_and_stops_cleanly() {
        let mut cap = LoopbackCapture::start().expect("thread starts");
        thread::sleep(Duration::from_millis(300));
        if !cap.is_capturing() {
            eprintln!("note: no audio output device; only checked that capture idles and stops cleanly");
        }
        let levels = cap.latest_spectrum();
        assert!(levels.iter().all(|v| v.is_finite() && (0.0..=1.0).contains(v)));
        let t = Instant::now();
        cap.stop();
        assert!(t.elapsed() < Duration::from_secs(1), "stop should be quick");
        assert!(!cap.is_capturing());
        assert!(cap.latest_spectrum().iter().all(|&v| v == 0.0), "stopped capture reports silence");
        cap.stop(); // idempotent
    }

    #[test]
    fn dropping_a_running_capture_joins_its_thread() {
        let cap = LoopbackCapture::start().expect("thread starts");
        thread::sleep(Duration::from_millis(50));
        drop(cap);
    }
}
