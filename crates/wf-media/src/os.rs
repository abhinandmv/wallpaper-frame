//! Reads the current session through the WinRT media transport controls API.

use std::sync::Arc;
use std::time::{Duration, SystemTime};

use windows::Foundation::{DateTime, TimeSpan};
use windows::Media::Control::{
    GlobalSystemMediaTransportControlsSession as Session,
    GlobalSystemMediaTransportControlsSessionManager as Manager,
    GlobalSystemMediaTransportControlsSessionMediaProperties as Props,
    GlobalSystemMediaTransportControlsSessionPlaybackStatus as Status,
};
use windows::Storage::Streams::{DataReader, IRandomAccessStreamReference};

use crate::{MAX_ART_BYTES, NowPlaying, Playback};

/// 100 ns ticks between 1601-01-01 (Windows epoch) and 1970-01-01.
const UNIX_EPOCH_TICKS: i64 = 116_444_736_000_000_000;

#[derive(Default)]
pub(crate) struct Source {
    manager: Option<Manager>,
}

impl Source {
    /// The current session, or `None` if there is none or the API fails.
    /// Art is copied from `prev` when the track didn't change.
    pub(crate) fn read(&mut self, prev: Option<&NowPlaying>) -> Option<NowPlaying> {
        if self.manager.is_none() {
            self.manager = Manager::RequestAsync().and_then(|op| op.join()).ok();
        }
        let session = self.manager.as_ref()?.GetCurrentSession().ok()?;
        let props = session
            .TryGetMediaPropertiesAsync()
            .and_then(|op| op.join())
            .ok();
        let mut now = snapshot(&session, props.as_ref())?;
        now.art = match prev {
            // players often publish the cover a moment after the title: keep asking until it's there
            Some(p) if p.same_track(&now) && p.art.is_some() => p.art.clone(),
            _ => props
                .and_then(|p| p.Thumbnail().ok())
                .and_then(|t| read_art(&t))
                .map(Arc::new),
        };
        Some(now)
    }
}

fn snapshot(session: &Session, props: Option<&Props>) -> Option<NowPlaying> {
    let text = |r: windows::core::Result<windows::core::HSTRING>| {
        r.map(|s| s.to_string_lossy()).unwrap_or_default()
    };
    let status = match session
        .GetPlaybackInfo()
        .and_then(|i| i.PlaybackStatus())
        .ok()?
    {
        Status::Opened => Playback::Opened,
        Status::Changing => Playback::Changing,
        Status::Stopped => Playback::Stopped,
        Status::Playing => Playback::Playing,
        Status::Paused => Playback::Paused,
        _ => Playback::Closed,
    };
    let timeline = session.GetTimelineProperties().ok();
    let span = |f: fn(
        &windows::Media::Control::GlobalSystemMediaTransportControlsSessionTimelineProperties,
    ) -> windows::core::Result<TimeSpan>| {
        timeline
            .as_ref()
            .and_then(|t| f(t).ok())
            .map_or(0.0, |s| s.Duration as f64 / 1e7)
    };
    let genres = props
        .and_then(|p| p.Genres().ok())
        .map(|v| {
            (0..v.Size().unwrap_or(0))
                .filter_map(|i| v.GetAt(i).ok())
                .map(|s| s.to_string_lossy())
                .collect()
        })
        .unwrap_or_default();
    Some(NowPlaying {
        source_app: text(session.SourceAppUserModelId()),
        title: props.map(|p| text(p.Title())).unwrap_or_default(),
        artist: props.map(|p| text(p.Artist())).unwrap_or_default(),
        album: props.map(|p| text(p.AlbumTitle())).unwrap_or_default(),
        album_artist: props.map(|p| text(p.AlbumArtist())).unwrap_or_default(),
        track_number: props.and_then(|p| p.TrackNumber().ok()).unwrap_or(0),
        genres,
        status,
        position: span(|t| t.Position()),
        start: span(|t| t.StartTime()),
        end: span(|t| t.EndTime()),
        reported_at: timeline
            .and_then(|t| t.LastUpdatedTime().ok())
            .and_then(to_system_time),
        art: None,
    })
}

fn to_system_time(t: DateTime) -> Option<SystemTime> {
    let since_unix = t.UniversalTime.checked_sub(UNIX_EPOCH_TICKS)?;
    // 0 / pre-1970 means "never reported".
    let ticks = u64::try_from(since_unix).ok().filter(|t| *t > 0)?;
    SystemTime::UNIX_EPOCH.checked_add(Duration::from_nanos(ticks.checked_mul(100)?))
}

fn read_art(thumb: &IRandomAccessStreamReference) -> Option<Vec<u8>> {
    let stream = thumb.OpenReadAsync().and_then(|op| op.join()).ok()?;
    let size = stream
        .Size()
        .ok()
        .filter(|s| *s > 0 && *s <= MAX_ART_BYTES)?;
    let reader = DataReader::CreateDataReader(&stream).ok()?;
    let got = reader
        .LoadAsync(size as u32)
        .and_then(|op| op.join())
        .ok()?;
    let mut buf = vec![0u8; got as usize];
    reader.ReadBytes(&mut buf).ok()?;
    Some(buf)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filetime_conversion() {
        assert_eq!(to_system_time(DateTime { UniversalTime: 0 }), None);
        assert_eq!(
            to_system_time(DateTime {
                UniversalTime: UNIX_EPOCH_TICKS
            }),
            None
        );
        let t = to_system_time(DateTime {
            UniversalTime: UNIX_EPOCH_TICKS + 15_000_000,
        })
        .unwrap();
        assert_eq!(t, SystemTime::UNIX_EPOCH + Duration::from_millis(1500));
    }
}
