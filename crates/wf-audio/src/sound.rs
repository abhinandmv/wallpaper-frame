//! Playing a wallpaper's own music: Media Foundation decodes the file to float
//! PCM, a shared-mode WASAPI stream plays it (Windows converts the rate).

use std::io;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use windows::Win32::Media::Audio::{
    AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM, AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
    IAudioClient, IAudioRenderClient, WAVEFORMATEX,
};
use windows::Win32::Media::MediaFoundation::{
    IMFAttributes, IMFSourceReader, MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE, MF_SOURCE_READER_ALL_STREAMS,
    MF_SOURCE_READER_FIRST_AUDIO_STREAM, MF_SOURCE_READERF_ENDOFSTREAM, MF_SOURCE_READERF_ERROR, MF_VERSION,
    MFAudioFormat_Float, MFCreateMediaType, MFCreateSourceReaderFromURL, MFCreateWaveFormatExFromMFMediaType,
    MFMediaType_Audio, MFSTARTUP_NOSOCKET, MFShutdown, MFStartup,
};
use windows::Win32::System::Com::CLSCTX_ALL;
use windows::core::{HSTRING, PCWSTR};

use crate::SampleFormat;
use crate::com::{ComScope, CoMem, Layout, default_render_device, device_enumerator, device_id, layout};

const TICK: Duration = Duration::from_millis(10);
const DEVICE_CHECK: Duration = Duration::from_millis(1000);
/// WASAPI buffer length in 100 ns units (200 ms).
const BUFFER: i64 = 2_000_000;
const AUDIO: u32 = MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32;

enum Command {
    Pause(bool),
    Stop,
}

struct State {
    volume: AtomicU8,
    muted: AtomicBool,
    paused: AtomicBool,
    finished: AtomicBool,
    frames: AtomicU64,
    rate: AtomicU32,
}

/// Plays one audio file (anything Media Foundation can decode: mp3, wav, flac,
/// ogg where the codec is installed, aac/m4a…) on the default output device.
///
/// Volume and mute apply to this player only; the system volume is never touched.
pub struct SoundPlayer {
    tx: Sender<Command>,
    thread: Option<JoinHandle<()>>,
    state: Arc<State>,
}

impl SoundPlayer {
    /// Opens `path` and starts playing at `volume` (0–100). With `looping`
    /// the file restarts at its end; otherwise the player finishes.
    /// Fails if the file can't be decoded or there is no output device.
    pub fn open(path: impl AsRef<Path>, volume: u8, looping: bool) -> io::Result<Self> {
        let state = Arc::new(State {
            volume: AtomicU8::new(volume.min(100)),
            muted: AtomicBool::new(false),
            paused: AtomicBool::new(false),
            finished: AtomicBool::new(false),
            frames: AtomicU64::new(0),
            rate: AtomicU32::new(0),
        });
        let (tx, rx) = mpsc::channel();
        let (ready_tx, ready_rx) = mpsc::sync_channel(1);
        let path = path.as_ref().to_path_buf();
        let s = state.clone();
        let thread = thread::Builder::new()
            .name("wf-audio-sound".into())
            .spawn(move || play(&path, looping, &s, &rx, &ready_tx))?;
        match ready_rx.recv() {
            Ok(Ok(())) => Ok(Self { tx, thread: Some(thread), state }),
            Ok(Err(e)) => {
                let _ = thread.join();
                Err(e)
            }
            Err(_) => {
                let _ = thread.join();
                Err(io::Error::other("sound thread exited during setup"))
            }
        }
    }

    /// 0–100; larger values are clamped.
    pub fn set_volume(&self, volume: u8) {
        self.state.volume.store(volume.min(100), Ordering::Relaxed);
    }

    pub fn volume(&self) -> u8 {
        self.state.volume.load(Ordering::Relaxed)
    }

    pub fn set_muted(&self, muted: bool) {
        self.state.muted.store(muted, Ordering::Relaxed);
    }

    pub fn is_muted(&self) -> bool {
        self.state.muted.load(Ordering::Relaxed)
    }

    /// Pausing holds the position; resuming continues from it.
    pub fn set_paused(&self, paused: bool) {
        self.state.paused.store(paused, Ordering::Relaxed);
        let _ = self.tx.send(Command::Pause(paused));
    }

    pub fn is_paused(&self) -> bool {
        self.state.paused.load(Ordering::Relaxed)
    }

    /// True once a non-looping file has played to its end.
    pub fn is_finished(&self) -> bool {
        self.state.finished.load(Ordering::Relaxed)
    }

    /// Total audio handed to the device so far (counts every loop; runs up to
    /// one 200 ms buffer ahead of what is heard).
    pub fn played(&self) -> Duration {
        let rate = self.state.rate.load(Ordering::Relaxed).max(1);
        Duration::from_secs_f64(self.state.frames.load(Ordering::Relaxed) as f64 / rate as f64)
    }

    /// Stops playback and releases the device. Safe to call more than once.
    pub fn stop(&mut self) {
        let _ = self.tx.send(Command::Stop);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl Drop for SoundPlayer {
    fn drop(&mut self) {
        self.stop();
    }
}

struct MfScope;

impl MfScope {
    fn start() -> io::Result<Self> {
        // SAFETY: plain Media Foundation start-up, balanced by MFShutdown in Drop.
        unsafe { MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET) }?;
        Ok(Self)
    }
}

impl Drop for MfScope {
    fn drop(&mut self) {
        // SAFETY: balances the successful MFStartup.
        let _ = unsafe { MFShutdown() };
    }
}

/// Opens `path` for decoding its first audio stream to float PCM.
fn open_reader(path: &Path) -> io::Result<IMFSourceReader> {
    let url = HSTRING::from(path.as_os_str());
    // SAFETY: `url` outlives the call; MF is started on this thread.
    unsafe {
        let reader = MFCreateSourceReaderFromURL(PCWSTR(url.as_ptr()), None::<&IMFAttributes>)?;
        reader.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false)?;
        reader.SetStreamSelection(AUDIO, true)?;
        let want = MFCreateMediaType()?;
        want.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
        want.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_Float)?;
        reader.SetCurrentMediaType(AUDIO, None, &want)?;
        Ok(reader)
    }
}

/// The reader's output format as a WAVEFORMATEX (owned) plus its layout.
fn output_format(reader: &IMFSourceReader) -> io::Result<(CoMem<WAVEFORMATEX>, Layout)> {
    // SAFETY: the out-pointer receives a CoTaskMemAlloc block owned by CoMem.
    unsafe {
        let media_type = reader.GetCurrentMediaType(AUDIO)?;
        let mut wf = std::ptr::null_mut();
        MFCreateWaveFormatExFromMFMediaType(&media_type, &mut wf, None, 0)?;
        let wf = CoMem(wf);
        let fmt = layout(wf.0)?;
        if fmt.format != SampleFormat::F32 {
            return Err(io::Error::new(io::ErrorKind::Unsupported, "decoder did not give float audio"));
        }
        Ok((wf, fmt))
    }
}

/// Decodes the next chunk onto `out`. Returns true at the end of the stream.
fn read_chunk(reader: &IMFSourceReader, out: &mut Vec<f32>) -> io::Result<bool> {
    let mut flags = 0u32;
    let mut sample = None;
    // SAFETY: synchronous read into valid locals.
    unsafe { reader.ReadSample(AUDIO, 0, None, Some(&mut flags), None, Some(&mut sample)) }?;
    if flags & MF_SOURCE_READERF_ERROR.0 as u32 != 0 {
        return Err(io::Error::other("decoder error"));
    }
    if let Some(sample) = sample {
        // SAFETY: Lock gives `len` readable bytes until Unlock.
        unsafe {
            let buffer = sample.ConvertToContiguousBuffer()?;
            let mut data = std::ptr::null_mut();
            let mut len = 0u32;
            buffer.Lock(&mut data, None, Some(&mut len))?;
            let bytes = std::slice::from_raw_parts(data, len as usize);
            out.extend(bytes.as_chunks::<4>().0.iter().map(|b| f32::from_le_bytes(*b)));
            buffer.Unlock()?;
        }
    }
    Ok(flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0)
}

/// A shared-mode stream on the default output device.
struct Output {
    client: IAudioClient,
    render: IAudioRenderClient,
    size: u32,
    device: String,
}

impl Output {
    fn open(wf: *const WAVEFORMATEX) -> io::Result<Self> {
        let device = default_render_device(&device_enumerator()?)?;
        let id = device_id(&device)?;
        // SAFETY: COM initialised; `wf` is a valid float format from the decoder,
        // and AUTOCONVERTPCM lets Windows resample/remix it to the device mix.
        unsafe {
            let client: IAudioClient = device.Activate(CLSCTX_ALL, None)?;
            client.Initialize(
                AUDCLNT_SHAREMODE_SHARED,
                AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
                BUFFER,
                0,
                wf,
                None,
            )?;
            let render: IAudioRenderClient = client.GetService()?;
            let size = client.GetBufferSize()?;
            Ok(Self { client, render, size, device: id })
        }
    }

    fn set_running(&self, run: bool) -> io::Result<()> {
        // SAFETY: initialised client; Start/Stop are idempotent enough (errors ignored by callers).
        unsafe { if run { self.client.Start() } else { self.client.Stop() } }?;
        Ok(())
    }

    fn queued(&self) -> io::Result<u32> {
        // SAFETY: initialised client.
        Ok(unsafe { self.client.GetCurrentPadding() }?)
    }

    /// Writes as many whole frames of `samples` as fit, scaled by `gain`. Returns frames written.
    fn write(&self, samples: &[f32], channels: usize, gain: f32) -> io::Result<usize> {
        let free = (self.size - self.queued()?) as usize;
        let frames = free.min(samples.len() / channels);
        if frames == 0 {
            return Ok(0);
        }
        // SAFETY: GetBuffer gives room for `frames` frames of the float format we
        // initialised with; we fill exactly that and release the same count.
        unsafe {
            let dst = self.render.GetBuffer(frames as u32)?.cast::<f32>();
            for (i, s) in samples[..frames * channels].iter().enumerate() {
                dst.add(i).write_unaligned(s * gain);
            }
            self.render.ReleaseBuffer(frames as u32, 0)?;
        }
        Ok(frames)
    }
}

fn play(
    path: &Path,
    looping: bool,
    state: &State,
    rx: &Receiver<Command>,
    ready: &mpsc::SyncSender<io::Result<()>>,
) {
    let _com = ComScope::enter();
    let setup = || -> io::Result<_> {
        let mf = MfScope::start()?;
        let reader = open_reader(path)?;
        let (wf, fmt) = output_format(&reader)?;
        let out = Output::open(wf.0)?;
        out.set_running(true)?;
        Ok((mf, reader, wf, fmt, out))
    };
    let (_mf, mut reader, wf, fmt, out) = match setup() {
        Ok(v) => v,
        Err(e) => {
            let _ = ready.send(Err(e));
            return;
        }
    };
    state.rate.store(fmt.rate, Ordering::Relaxed);
    let _ = ready.send(Ok(()));

    let mut out = Some(out);
    let mut paused = false;
    let mut ended = false;
    let mut pending: Vec<f32> = Vec::new();
    let mut pos = 0;
    let mut frames_this_pass = 0u64;
    let mut last_device_check = Instant::now();

    loop {
        let idle = paused || state.finished.load(Ordering::Relaxed);
        let command = if idle {
            rx.recv().unwrap_or(Command::Stop)
        } else {
            match rx.recv_timeout(TICK) {
                Ok(c) => c,
                Err(RecvTimeoutError::Disconnected) => Command::Stop,
                Err(RecvTimeoutError::Timeout) => Command::Pause(paused),
            }
        };
        match command {
            Command::Stop => break,
            Command::Pause(p) if p != paused => {
                paused = p;
                if let Some(o) = &out {
                    let _ = o.set_running(!paused);
                }
                continue;
            }
            Command::Pause(_) => {}
        }
        if paused {
            continue;
        }

        // Follow default-device changes and recover from a lost device.
        if last_device_check.elapsed() > DEVICE_CHECK {
            last_device_check = Instant::now();
            let current = device_enumerator().and_then(|e| default_render_device(&e)).and_then(|d| device_id(&d)).ok();
            if out.is_none() || out.as_ref().map(|o| Some(&o.device)) != Some(current.as_ref()) {
                if let Some(o) = out.take() {
                    let _ = o.set_running(false);
                }
                out = Output::open(wf.0).ok().filter(|o| o.set_running(true).is_ok());
            }
        }
        let Some(o) = &out else { continue };

        // Keep the device buffer full.
        let gain = if state.muted.load(Ordering::Relaxed) {
            0.0
        } else {
            state.volume.load(Ordering::Relaxed) as f32 / 100.0
        };
        let mut lost = false;
        loop {
            if pos >= pending.len() && !ended {
                pending.clear();
                pos = 0;
                match read_chunk(&reader, &mut pending) {
                    Ok(false) => {}
                    Ok(true) if looping && (frames_this_pass > 0 || !pending.is_empty()) => {
                        // shortcut: loops by reopening the file (tiny gap); seek instead if gapless loops matter.
                        frames_this_pass = 0;
                        match open_reader(path) {
                            Ok(r) => reader = r,
                            Err(_) => ended = true,
                        }
                    }
                    Ok(true) | Err(_) => ended = true,
                }
            }
            if pos >= pending.len() {
                break;
            }
            match o.write(&pending[pos..], fmt.channels, gain) {
                Ok(0) => break,
                Ok(n) => {
                    pos += n * fmt.channels;
                    frames_this_pass += n as u64;
                    state.frames.fetch_add(n as u64, Ordering::Relaxed);
                }
                Err(_) => {
                    lost = true;
                    break;
                }
            }
        }
        if lost {
            out = None;
            continue;
        }
        if ended && pos >= pending.len() && o.queued().unwrap_or(0) == 0 {
            state.finished.store(true, Ordering::Relaxed);
        }
    }
    if let Some(o) = out {
        let _ = o.set_running(false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    const RATE: u32 = 44_100;

    /// Writes a 16-bit stereo 440 Hz sine WAV of `frames` frames and returns its path.
    fn wav(name: &str, frames: u32) -> PathBuf {
        let mut data = Vec::with_capacity(frames as usize * 4);
        for n in 0..frames {
            let s = ((n as f32 * 440.0 * std::f32::consts::TAU / RATE as f32).sin() * 16_000.0) as i16;
            data.extend_from_slice(&s.to_le_bytes());
            data.extend_from_slice(&s.to_le_bytes());
        }
        let mut f = Vec::new();
        f.extend_from_slice(b"RIFF");
        f.extend_from_slice(&(36 + data.len() as u32).to_le_bytes());
        f.extend_from_slice(b"WAVEfmt ");
        f.extend_from_slice(&16u32.to_le_bytes());
        f.extend_from_slice(&1u16.to_le_bytes()); // PCM
        f.extend_from_slice(&2u16.to_le_bytes()); // channels
        f.extend_from_slice(&RATE.to_le_bytes());
        f.extend_from_slice(&(RATE * 4).to_le_bytes());
        f.extend_from_slice(&4u16.to_le_bytes());
        f.extend_from_slice(&16u16.to_le_bytes());
        f.extend_from_slice(b"data");
        f.extend_from_slice(&(data.len() as u32).to_le_bytes());
        f.extend_from_slice(&data);
        let dir = std::env::temp_dir().join(format!("wf-audio-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(name);
        std::fs::write(&path, f).unwrap();
        path
    }

    fn has_output_device() -> bool {
        let _com = ComScope::enter();
        device_enumerator().and_then(|e| default_render_device(&e)).is_ok()
    }

    /// Opens silently, or returns None (with a note) on machines without audio output.
    fn open_silent(path: &Path, looping: bool) -> Option<SoundPlayer> {
        if !has_output_device() {
            eprintln!("note: no audio output device; skipping playback part of this test");
            return None;
        }
        Some(SoundPlayer::open(path, 0, looping).expect("synthetic wav opens"))
    }

    #[test]
    fn decodes_synthetic_wav_to_float_frames() {
        let path = wav("decode.wav", 4_410);
        let _com = ComScope::enter();
        let _mf = MfScope::start().unwrap();
        let reader = open_reader(&path).unwrap();
        let (_wf, fmt) = output_format(&reader).unwrap();
        assert_eq!((fmt.rate, fmt.channels, fmt.format), (RATE, 2, SampleFormat::F32));
        let mut all = Vec::new();
        while !read_chunk(&reader, &mut all).unwrap() {}
        assert_eq!(all.len(), 4_410 * 2);
        let peak = all.iter().fold(0.0f32, |m, v| m.max(v.abs()));
        assert!((peak - 16_000.0 / 32_768.0).abs() < 0.01, "peak {peak}");
        assert_eq!(all[200], all[201], "both channels carry the same tone");
    }

    #[test]
    fn missing_or_bad_files_fail_to_open() {
        assert!(SoundPlayer::open("Z:/definitely/not/here.mp3", 0, false).is_err());
        let junk = std::env::temp_dir().join(format!("wf-audio-junk-{}.wav", std::process::id()));
        std::fs::write(&junk, b"not audio at all").unwrap();
        assert!(SoundPlayer::open(&junk, 0, false).is_err());
        let _ = std::fs::remove_file(junk);
    }

    #[test]
    fn pause_resume_volume_mute_and_stop() {
        let path = wav("lifecycle.wav", RATE * 2);
        let Some(mut p) = open_silent(&path, true) else { return };
        // Mute before raising volume so nothing is ever audible.
        p.set_muted(true);
        assert!(p.is_muted());
        p.set_volume(60);
        assert_eq!(p.volume(), 60);
        p.set_volume(250);
        assert_eq!(p.volume(), 100);

        thread::sleep(Duration::from_millis(300));
        assert!(p.played() > Duration::ZERO, "should be playing");

        p.set_paused(true);
        assert!(p.is_paused());
        thread::sleep(Duration::from_millis(100));
        let held = p.played();
        thread::sleep(Duration::from_millis(250));
        assert_eq!(p.played(), held, "paused player must not advance");

        p.set_paused(false);
        thread::sleep(Duration::from_millis(400));
        assert!(p.played() > held, "resumed player advances");
        assert!(!p.is_finished());

        p.stop();
        let after = p.played();
        thread::sleep(Duration::from_millis(50));
        assert_eq!(p.played(), after);
        p.stop(); // idempotent
    }

    #[test]
    fn short_file_finishes_or_loops() {
        let path = wav("short.wav", RATE / 5); // 200 ms
        let Some(once) = open_silent(&path, false) else { return };
        let Some(looped) = open_silent(&path, true) else { return };
        let deadline = Instant::now() + Duration::from_secs(3);
        while !once.is_finished() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(20));
        }
        assert!(once.is_finished(), "non-looping file reaches its end");
        let played = once.played().as_secs_f64();
        assert!((played - 0.2).abs() < 1e-3, "every frame played exactly once: {played}");
        thread::sleep(Duration::from_millis(300));
        assert!(!looped.is_finished());
        // More than the file's 200 ms was played, so it wrapped around.
        assert!(looped.played() > Duration::from_millis(400), "looping file wraps: {:?}", looped.played());
    }
}
