//! "Now playing" info from Windows media sessions (Spotify, browsers, players...).
//!
//! [`MediaWatcher`] polls the system's current media session on a background
//! thread, keeps the latest [`NowPlaying`] snapshot and sends a [`MediaEvent`]
//! whenever something meaningful changed. Read-only: it never controls playback.

use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime};

#[cfg(windows)]
mod os;

/// While playing, a timeline event is sent at least this often.
pub const TIMELINE_EVERY: Duration = Duration::from_secs(1);

/// Album art larger than this is skipped.
pub const MAX_ART_BYTES: u64 = 4 * 1024 * 1024;

/// A seek or duration change smaller than this (seconds) is not reported.
pub const TIMELINE_JUMP_SECS: f64 = 1.5;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Playback {
    Closed,
    Opened,
    Changing,
    Stopped,
    Playing,
    Paused,
}

#[derive(Clone, Debug, PartialEq)]
pub struct NowPlaying {
    /// App user model id of the player, e.g. `Spotify.exe`.
    pub source_app: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub album_artist: String,
    pub track_number: i32,
    pub genres: Vec<String>,
    pub status: Playback,
    /// Seconds, as last reported by the player.
    pub position: f64,
    pub start: f64,
    pub end: f64,
    /// When the player last reported `position`; `None` if it never did.
    pub reported_at: Option<SystemTime>,
    /// Encoded image bytes (usually PNG/JPEG), shared between snapshots of the same track.
    pub art: Option<Arc<Vec<u8>>>,
}

impl NowPlaying {
    /// Track length in seconds, `None` if the player doesn't say.
    pub fn duration(&self) -> Option<f64> {
        let d = self.end - self.start;
        (d > 0.0).then_some(d)
    }

    /// Best guess of the position right now (seconds).
    pub fn position_now(&self) -> f64 {
        self.position_at(SystemTime::now())
    }

    pub fn position_at(&self, at: SystemTime) -> f64 {
        let elapsed = self
            .reported_at
            .and_then(|t| at.duration_since(t).ok())
            .map_or(0.0, |d| d.as_secs_f64());
        estimate_position(
            self.position,
            self.duration(),
            elapsed,
            self.status == Playback::Playing,
        )
    }

    fn same_track(&self, other: &NowPlaying) -> bool {
        self.source_app == other.source_app
            && self.title == other.title
            && self.artist == other.artist
            && self.album == other.album
            && self.album_artist == other.album_artist
            && self.track_number == other.track_number
            && self.genres == other.genres
    }
}

/// Estimates the playback position `elapsed` seconds after `reported` was reported.
/// Advances only while playing, never goes below 0 or past a known `duration`.
/// Garbage inputs (NaN, negative elapsed from clock skew) don't move the position.
pub fn estimate_position(reported: f64, duration: Option<f64>, elapsed: f64, playing: bool) -> f64 {
    let base = if reported.is_finite() {
        reported.max(0.0)
    } else {
        0.0
    };
    let step = if playing && elapsed.is_finite() {
        elapsed.max(0.0)
    } else {
        0.0
    };
    match duration.filter(|d| d.is_finite() && *d > 0.0) {
        Some(d) => (base + step).min(d),
        None => base + step,
    }
}

/// What differs between two snapshots.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Changes {
    /// A session appeared or went away.
    pub session: bool,
    /// Different track or metadata (title, artist, album, art source app...).
    pub track: bool,
    pub status: bool,
    /// Seek, or duration changed, beyond `threshold`; the watcher also sets it every
    /// [`TIMELINE_EVERY`] while playing.
    pub timeline: bool,
}

impl Changes {
    pub fn any(&self) -> bool {
        self.session || self.track || self.status || self.timeline
    }
}

/// Compares two snapshots. Normal playback progress is not a change: the old
/// position is extrapolated to the new report time before comparing.
pub fn diff(old: Option<&NowPlaying>, new: Option<&NowPlaying>, threshold: f64) -> Changes {
    let (old, new) = match (old, new) {
        (None, None) => return Changes::default(),
        (Some(_), None) | (None, Some(_)) => {
            return Changes {
                session: true,
                ..Changes::default()
            };
        }
        (Some(o), Some(n)) => (o, n),
    };
    let duration_moved = match (old.duration(), new.duration()) {
        (Some(a), Some(b)) => (a - b).abs() > threshold,
        (a, b) => a.is_some() != b.is_some(),
    };
    let predicted = new.reported_at.map_or(old.position, |t| old.position_at(t));
    Changes {
        session: false,
        // art often arrives a poll after the title
        track: !old.same_track(new) || old.art.is_some() != new.art.is_some(),
        status: old.status != new.status,
        timeline: duration_moved || (new.position - predicted).abs() > threshold,
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct MediaEvent {
    pub changes: Changes,
    /// The new snapshot; `None` means no media session any more.
    pub now: Option<NowPlaying>,
}

/// Background poller of the current media session.
pub struct MediaWatcher {
    latest: Arc<Mutex<Option<NowPlaying>>>,
    events: Receiver<MediaEvent>,
    stop: Option<Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl MediaWatcher {
    /// Starts polling every `interval` (clamped to at least 100 ms).
    pub fn start(interval: Duration) -> Self {
        let interval = interval.max(Duration::from_millis(100));
        let latest = Arc::new(Mutex::new(None));
        let (event_tx, events) = mpsc::channel();
        let (stop, stop_rx) = mpsc::channel::<()>();
        let shared = latest.clone();
        let thread = std::thread::Builder::new()
            .name("wf-media".into())
            .spawn(move || run(interval, &shared, &event_tx, &stop_rx))
            .ok();
        Self {
            latest,
            events,
            stop: Some(stop),
            thread,
        }
    }

    /// The most recent snapshot; `None` when nothing is playing or the API is unavailable.
    pub fn latest(&self) -> Option<NowPlaying> {
        self.latest.lock().map_or(None, |g| g.clone())
    }

    /// Change events, in order. Unread events queue up; drain with `try_iter()`.
    pub fn events(&self) -> &Receiver<MediaEvent> {
        &self.events
    }

    /// Stops the poller and waits for its thread. Idempotent; also done on drop.
    pub fn stop(&mut self) {
        self.stop.take(); // dropping the sender wakes the thread at once
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl Drop for MediaWatcher {
    fn drop(&mut self) {
        self.stop();
    }
}

fn run(
    interval: Duration,
    latest: &Mutex<Option<NowPlaying>>,
    events: &Sender<MediaEvent>,
    stop: &Receiver<()>,
) {
    #[cfg(windows)]
    let mut source = os::Source::default();
    let mut prev: Option<NowPlaying> = None;
    let mut last_timeline = Instant::now();
    loop {
        #[cfg(windows)]
        let now = source.read(prev.as_ref());
        #[cfg(not(windows))]
        let now: Option<NowPlaying> = None;

        let mut changes = diff(prev.as_ref(), now.as_ref(), TIMELINE_JUMP_SECS);
        // Like Wallpaper Engine, report the position about once a second while playing:
        // progress bars in scenes only move on timeline events.
        if now.as_ref().is_some_and(|n| n.status == Playback::Playing) && last_timeline.elapsed() >= TIMELINE_EVERY {
            changes.timeline = true;
        }
        if changes.timeline || changes.track || changes.session {
            last_timeline = Instant::now();
        }
        if let Ok(mut g) = latest.lock() {
            g.clone_from(&now);
        }
        if changes.any() {
            let _ = events.send(MediaEvent {
                changes,
                now: now.clone(),
            });
        }
        prev = now;
        match stop.recv_timeout(interval) {
            Err(RecvTimeoutError::Timeout) => {}
            _ => return,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-9
    }

    #[test]
    fn estimate_advances_while_playing() {
        assert!(close(estimate_position(10.0, Some(200.0), 2.5, true), 12.5));
    }

    #[test]
    fn estimate_holds_while_paused() {
        assert!(close(
            estimate_position(10.0, Some(200.0), 30.0, false),
            10.0
        ));
    }

    #[test]
    fn estimate_clamps_to_known_duration() {
        assert!(close(
            estimate_position(199.0, Some(200.0), 5.0, true),
            200.0
        ));
        assert!(close(
            estimate_position(250.0, Some(200.0), 0.0, false),
            200.0
        ));
    }

    #[test]
    fn estimate_unbounded_when_duration_unknown() {
        assert!(close(estimate_position(10.0, None, 3.0, true), 13.0));
        assert!(close(estimate_position(10.0, Some(0.0), 3.0, true), 13.0));
        assert!(close(
            estimate_position(10.0, Some(f64::NAN), 3.0, true),
            13.0
        ));
    }

    #[test]
    fn estimate_ignores_garbage() {
        assert!(close(estimate_position(-5.0, Some(100.0), 2.0, true), 2.0));
        assert!(close(
            estimate_position(10.0, Some(100.0), -4.0, true),
            10.0
        ));
        assert!(close(estimate_position(f64::NAN, None, 1.0, true), 1.0));
        assert!(close(
            estimate_position(10.0, None, f64::INFINITY, true),
            10.0
        ));
        assert!(close(estimate_position(10.0, None, f64::NAN, true), 10.0));
    }

    fn song() -> NowPlaying {
        NowPlaying {
            source_app: "Player.exe".into(),
            title: "Song".into(),
            artist: "Band".into(),
            album: "Record".into(),
            album_artist: "Band".into(),
            track_number: 3,
            genres: vec!["Rock".into()],
            status: Playback::Playing,
            position: 10.0,
            start: 0.0,
            end: 200.0,
            reported_at: Some(SystemTime::UNIX_EPOCH + Duration::from_secs(1_000)),
            art: None,
        }
    }

    fn later(s: &NowPlaying, secs: u64, position: f64) -> NowPlaying {
        NowPlaying {
            position,
            reported_at: s.reported_at.map(|t| t + Duration::from_secs(secs)),
            ..s.clone()
        }
    }

    #[test]
    fn position_at_uses_report_time() {
        let s = song();
        let t = s.reported_at.unwrap() + Duration::from_secs(4);
        assert!(close(s.position_at(t), 14.0));
        // A clock earlier than the report doesn't rewind.
        assert!(close(s.position_at(SystemTime::UNIX_EPOCH), 10.0));
        assert_eq!(NowPlaying { end: 0.0, ..song() }.duration(), None);
    }

    #[test]
    fn diff_nothing_when_identical_or_both_empty() {
        assert!(!diff(None, None, 1.0).any());
        assert!(!diff(Some(&song()), Some(&song()), 1.0).any());
    }

    #[test]
    fn diff_session_appears_and_disappears() {
        let s = song();
        assert_eq!(
            diff(None, Some(&s), 1.0),
            Changes {
                session: true,
                ..Default::default()
            }
        );
        assert_eq!(
            diff(Some(&s), None, 1.0),
            Changes {
                session: true,
                ..Default::default()
            }
        );
    }

    #[test]
    fn diff_normal_progress_is_not_a_change() {
        let s = song();
        assert!(!diff(Some(&s), Some(&later(&s, 5, 15.2)), 1.0).any());
    }

    #[test]
    fn diff_detects_seek() {
        let s = song();
        let c = diff(Some(&s), Some(&later(&s, 5, 90.0)), 1.0);
        assert_eq!(
            c,
            Changes {
                timeline: true,
                ..Default::default()
            }
        );
        // Seeking back while paused.
        let p = NowPlaying {
            status: Playback::Paused,
            ..song()
        };
        assert!(diff(Some(&p), Some(&later(&p, 5, 2.0)), 1.0).timeline);
    }

    #[test]
    fn diff_detects_duration_change() {
        let s = song();
        assert!(
            diff(
                Some(&s),
                Some(&NowPlaying {
                    end: 240.0,
                    ..song()
                }),
                1.0
            )
            .timeline
        );
        assert!(diff(Some(&s), Some(&NowPlaying { end: 0.0, ..song() }), 1.0).timeline);
    }

    #[test]
    fn diff_detects_status_and_track() {
        let s = song();
        let paused = NowPlaying {
            status: Playback::Paused,
            ..song()
        };
        assert_eq!(
            diff(Some(&s), Some(&paused), 1.0),
            Changes {
                status: true,
                ..Default::default()
            }
        );
        let next = NowPlaying {
            title: "Other".into(),
            position: 0.0,
            ..song()
        };
        let c = diff(Some(&s), Some(&next), 1.0);
        assert!(c.track && c.timeline && !c.status && !c.session);
        assert!(
            diff(
                Some(&s),
                Some(&NowPlaying {
                    source_app: "B.exe".into(),
                    ..song()
                }),
                1.0
            )
            .track
        );
    }

    #[test]
    fn diff_ignores_art_bytes_but_not_art_arriving() {
        let art = |b: Vec<u8>| NowPlaying {
            art: Some(Arc::new(b)),
            ..song()
        };
        assert!(!diff(Some(&art(vec![1])), Some(&art(vec![2])), 1.0).any());
        assert_eq!(
            diff(Some(&song()), Some(&art(vec![1])), 1.0),
            Changes {
                track: true,
                ..Default::default()
            }
        );
    }

    // Real system, read-only: passes whether or not anything is playing.
    #[test]
    fn watcher_polls_then_stops_cleanly() {
        let mut w = MediaWatcher::start(Duration::from_millis(100));
        std::thread::sleep(Duration::from_millis(450));
        if let Some(n) = w.latest() {
            assert!(n.position >= 0.0 && n.position_now() >= 0.0);
            assert!(
                n.art
                    .as_ref()
                    .is_none_or(|a| a.len() as u64 <= MAX_ART_BYTES)
            );
        }
        // At most one event per poll, each a real change.
        let evs: Vec<_> = w.events().try_iter().collect();
        assert!(evs.len() <= 6 && evs.iter().all(|e| e.changes.any()));
        w.stop();
        assert!(w.thread.is_none());
        w.stop(); // idempotent
        assert!(w.events().try_iter().next().is_none());
    }

    #[test]
    fn watcher_drop_stops_promptly() {
        let w = MediaWatcher::start(Duration::from_secs(3600));
        let t = std::time::Instant::now();
        drop(w);
        // Long interval, but stop wakes the sleeper immediately (allow time for the first poll).
        assert!(t.elapsed() < Duration::from_secs(10));
    }
}
