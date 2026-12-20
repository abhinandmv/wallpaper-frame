//! Small COM/WASAPI helpers shared by capture, playback and session checks.

use std::ffi::c_void;
use std::io;

use windows::Win32::Media::Audio::{
    IMMDevice, IMMDeviceEnumerator, MMDeviceEnumerator, WAVEFORMATEX, WAVEFORMATEXTENSIBLE, eConsole, eRender,
};
use windows::Win32::Media::MediaFoundation::MFAudioFormat_Float;
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize,
};

use crate::SampleFormat;

/// Keeps COM initialised on this thread for the scope's lifetime.
pub(crate) struct ComScope(bool);

impl ComScope {
    pub fn enter() -> Self {
        // SAFETY: plain COM initialisation; a thread already in an STA gets
        // RPC_E_CHANGED_MODE, COM still works there and we must not uninitialise.
        let ok = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok();
        Self(ok)
    }
}

impl Drop for ComScope {
    fn drop(&mut self) {
        if self.0 {
            // SAFETY: balances the successful CoInitializeEx on this same thread.
            unsafe { CoUninitialize() };
        }
    }
}

/// Owns a block allocated by COM (CoTaskMemAlloc), freed on drop.
pub(crate) struct CoMem<T>(pub *mut T);

impl<T> Drop for CoMem<T> {
    fn drop(&mut self) {
        // SAFETY: the pointer came from a COM API that hands ownership to the caller.
        unsafe { CoTaskMemFree(Some(self.0 as *const c_void)) };
    }
}

pub(crate) fn device_enumerator() -> windows::core::Result<IMMDeviceEnumerator> {
    // SAFETY: COM is initialised by the calling thread's ComScope.
    unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }
}

pub(crate) fn default_render_device(e: &IMMDeviceEnumerator) -> windows::core::Result<IMMDevice> {
    // SAFETY: valid enumerator; fails with E_NOTFOUND when there is no output device.
    unsafe { e.GetDefaultAudioEndpoint(eRender, eConsole) }
}

pub(crate) fn device_id(d: &IMMDevice) -> windows::core::Result<String> {
    // SAFETY: GetId returns a COM-allocated string we free via CoMem.
    unsafe {
        let p = d.GetId()?;
        let _free = CoMem(p.0);
        Ok(p.to_string().unwrap_or_default())
    }
}

/// What we need to know about a stream format.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Layout {
    pub format: SampleFormat,
    pub channels: usize,
    pub rate: u32,
    pub block_align: usize,
}

/// Reads a WAVEFORMATEX (or the extensible variant) into a [`Layout`].
///
/// # Safety
/// `wf` must point to a valid WAVEFORMATEX whose `cbSize` extra bytes are readable.
pub(crate) unsafe fn layout(wf: *const WAVEFORMATEX) -> io::Result<Layout> {
    // SAFETY: caller guarantees `wf` is valid; the struct is packed, so read unaligned.
    let w = unsafe { wf.read_unaligned() };
    let tag = w.wFormatTag;
    let extensible_float = tag == 0xFFFE
        && w.cbSize >= 22
        // SAFETY: cbSize >= 22 means the full WAVEFORMATEXTENSIBLE is present.
        && { unsafe { wf.cast::<WAVEFORMATEXTENSIBLE>().read_unaligned() }.SubFormat } == MFAudioFormat_Float;
    let format = SampleFormat::from_wave(tag, w.wBitsPerSample, extensible_float);
    let channels = w.nChannels as usize;
    let block_align = w.nBlockAlign as usize;
    match format {
        Some(format) if channels > 0 && block_align == channels * format.size() => {
            Ok(Layout { format, channels, rate: w.nSamplesPerSec, block_align })
        }
        _ => Err(io::Error::new(
            io::ErrorKind::Unsupported,
            format!("unsupported audio format: tag {tag:#x}, {} bits, {channels} ch", { w.wBitsPerSample }),
        )),
    }
}
