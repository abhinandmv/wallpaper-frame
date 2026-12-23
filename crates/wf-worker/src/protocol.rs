//! Messages and framing shared by the supervisor and the worker.

use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::Value;
use std::io::{self, Read, Write};

/// Bump on any incompatible change to [`Command`], [`Report`] or framing.
pub const PROTOCOL_VERSION: u32 = 4;
/// Largest frame body either side will write or accept.
pub const MAX_FRAME: usize = 4 * 1024 * 1024;

/// First frame in each direction. Both sides refuse a peer that doesn't match exactly.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Hello {
    pub protocol: u32,
    pub app_version: String,
    pub pid: u32,
}

impl Hello {
    pub fn current() -> Self {
        Hello {
            protocol: PROTOCOL_VERSION,
            app_version: env!("CARGO_PKG_VERSION").to_string(),
            pid: std::process::id(),
        }
    }

    /// `Err(reason)` when the peer speaks another protocol or is another build of the app.
    pub fn check(&self) -> Result<(), String> {
        let me = Hello::current();
        if self.protocol != me.protocol || self.app_version != me.app_version {
            return Err(format!(
                "protocol mismatch: peer speaks v{} (app {}), we speak v{} (app {})",
                self.protocol, self.app_version, me.protocol, me.app_version
            ));
        }
        Ok(())
    }
}

/// UI → worker. Payloads the app owns (settings, wallpaper descriptions) travel as JSON values.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Command {
    /// Full settings snapshot; replaces the previous one.
    ApplySettings {
        settings: Value,
    },
    /// Show `wallpaper` on `monitor` (device name); `None` clears it.
    SetWallpaper {
        monitor: String,
        wallpaper: Option<Value>,
    },
    /// User property values for the wallpaper on `monitor`.
    SetProperties {
        monitor: String,
        properties: Value,
    },
    /// Pause / mute decided for one monitor (fullscreen apps, battery, app rules...).
    SetPlayback {
        monitor: String,
        paused: bool,
        muted: bool,
        /// Nobody can see this monitor (away, locked, display off, fullscreen app): desktop
        /// widgets on it stop too. Missing means they keep running.
        #[serde(default)]
        widgets_paused: bool,
    },
    Pause,
    Resume,
    /// Let the user arrange the desktop widgets on `monitor` itself, full-screen. Without a
    /// known one it opens on the main monitor. Not replayed: a worker that dies meanwhile
    /// leaves the saved layout as it was.
    ArrangeWidgets {
        #[serde(default)]
        monitor: String,
    },
    Ping {
        id: u64,
    },
    /// Finish up and exit with code 0.
    Shutdown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WallpaperState {
    Loading,
    Playing,
    Paused,
    Stopped,
    Failed,
}

/// Worker → UI.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Report {
    Ready,
    Heartbeat {
        ram_bytes: u64,
        cpu_percent: f32,
    },
    WallpaperState {
        monitor: String,
        state: WallpaperState,
        detail: Option<String>,
    },
    Error {
        message: String,
    },
    Notice {
        message: String,
    },
    NowPlaying {
        info: Value,
    },
    /// Quality preset in effect (after a retune or a governor step) and the GPU drawing.
    Quality {
        preset: String,
        adapter: String,
    },
    /// The user finished [`Command::ArrangeWidgets`]: the widgets they changed, and the ids of
    /// those they removed.
    WidgetsArranged {
        #[serde(default)]
        changed: Vec<Value>,
        #[serde(default)]
        removed: Vec<String>,
    },
    /// Arranging ended without changes.
    ArrangeCancelled,
    Pong {
        id: u64,
    },
}

/// Writes one frame in a single `write_all`, so a frame is never split by another writer
/// holding the same lock.
pub fn write_frame<T: Serialize>(w: &mut impl Write, msg: &T) -> io::Result<()> {
    let body = serde_json::to_vec(msg)?;
    if body.len() > MAX_FRAME {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "frame of {} bytes exceeds the {MAX_FRAME}-byte cap",
                body.len()
            ),
        ));
    }
    let mut buf = Vec::with_capacity(4 + body.len());
    buf.extend_from_slice(&(body.len() as u32).to_le_bytes());
    buf.extend_from_slice(&body);
    w.write_all(&buf)
}

/// Reads one frame. Oversized lengths are refused before anything is allocated.
pub fn read_frame<T: DeserializeOwned>(r: &mut impl Read) -> io::Result<T> {
    let mut len = [0u8; 4];
    r.read_exact(&mut len)?;
    let len = u32::from_le_bytes(len) as usize;
    if len > MAX_FRAME {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("invalid frame: {len} bytes exceeds the {MAX_FRAME}-byte cap"),
        ));
    }
    let mut body = vec![0u8; len];
    r.read_exact(&mut body)?;
    serde_json::from_slice(&body)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, format!("invalid frame: {e}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn round_trip<T: Serialize + DeserializeOwned>(msg: &T) -> T {
        let mut buf = Vec::new();
        write_frame(&mut buf, msg).unwrap();
        let mut r = &buf[..];
        let back = read_frame(&mut r).unwrap();
        assert!(r.is_empty(), "frame left trailing bytes");
        back
    }

    #[test]
    fn every_message_round_trips() {
        let cmds = [
            Command::ApplySettings {
                settings: json!({"fps": 30}),
            },
            Command::SetWallpaper {
                monitor: r"\\.\DISPLAY1".into(),
                wallpaper: Some(json!({"path": "a.mp4"})),
            },
            Command::SetWallpaper {
                monitor: "m".into(),
                wallpaper: None,
            },
            Command::SetProperties {
                monitor: "m".into(),
                properties: json!({"speed": 2}),
            },
            Command::SetPlayback {
                monitor: "m".into(),
                paused: true,
                muted: false,
                widgets_paused: true,
            },
            Command::Pause,
            Command::Resume,
            Command::ArrangeWidgets {
                monitor: r"\\.\DISPLAY1".into(),
            },
            Command::Ping { id: 9 },
            Command::Shutdown,
        ];
        for c in &cmds {
            assert_eq!(&round_trip(c), c);
        }
        let reports = [
            Report::Ready,
            Report::Heartbeat {
                ram_bytes: 1 << 30,
                cpu_percent: 3.5,
            },
            Report::WallpaperState {
                monitor: "m".into(),
                state: WallpaperState::Playing,
                detail: None,
            },
            Report::Error {
                message: "e".into(),
            },
            Report::Notice {
                message: "n".into(),
            },
            Report::NowPlaying {
                info: json!({"title": "t"}),
            },
            Report::Quality {
                preset: "High".into(),
                adapter: "GPU".into(),
            },
            Report::WidgetsArranged {
                changed: vec![json!({"id": "w1", "x": 4.5})],
                removed: vec!["w2".into()],
            },
            Report::ArrangeCancelled,
            Report::Pong { id: 1 },
        ];
        for r in &reports {
            assert_eq!(&round_trip(r), r);
        }
        assert_eq!(round_trip(&Hello::current()), Hello::current());
    }

    #[test]
    fn playback_without_the_widget_field_keeps_widgets_running() {
        let old = json!({"type": "set_playback", "monitor": "m", "paused": true, "muted": false});
        let want = Command::SetPlayback {
            monitor: "m".into(),
            paused: true,
            muted: false,
            widgets_paused: false,
        };
        assert_eq!(serde_json::from_value::<Command>(old).unwrap(), want);
    }

    #[test]
    fn arranging_messages_may_leave_fields_out() {
        assert_eq!(
            serde_json::from_value::<Command>(json!({"type": "arrange_widgets"})).unwrap(),
            Command::ArrangeWidgets {
                monitor: String::new()
            }
        );
        assert_eq!(
            serde_json::from_value::<Report>(json!({"type": "widgets_arranged"})).unwrap(),
            Report::WidgetsArranged {
                changed: Vec::new(),
                removed: Vec::new()
            }
        );
    }

    #[test]
    fn several_frames_in_one_stream() {
        let mut buf = Vec::new();
        write_frame(&mut buf, &Command::Pause).unwrap();
        write_frame(&mut buf, &Command::Ping { id: 2 }).unwrap();
        let mut r = &buf[..];
        assert_eq!(read_frame::<Command>(&mut r).unwrap(), Command::Pause);
        assert_eq!(
            read_frame::<Command>(&mut r).unwrap(),
            Command::Ping { id: 2 }
        );
    }

    #[test]
    fn oversized_frames_are_refused_both_ways() {
        let mut r = &u32::MAX.to_le_bytes()[..];
        let err = read_frame::<Command>(&mut r).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);

        let huge = Command::ApplySettings {
            settings: json!("x".repeat(MAX_FRAME)),
        };
        let err = write_frame(&mut Vec::new(), &huge).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
    }

    #[test]
    fn malformed_and_truncated_frames_are_errors() {
        let mut buf = 5u32.to_le_bytes().to_vec();
        buf.extend_from_slice(b"{{{{{");
        let err = read_frame::<Report>(&mut &buf[..]).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);

        let mut buf = Vec::new();
        write_frame(&mut buf, &Report::Ready).unwrap();
        buf.pop();
        let err = read_frame::<Report>(&mut &buf[..]).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::UnexpectedEof);

        let mut buf = Vec::new();
        write_frame(&mut buf, &json!({"type": "launch_missiles"})).unwrap();
        assert!(read_frame::<Command>(&mut &buf[..]).is_err());
    }

    #[test]
    fn hello_check_refuses_mismatches() {
        assert!(Hello::current().check().is_ok());
        let old = Hello {
            protocol: PROTOCOL_VERSION + 1,
            ..Hello::current()
        };
        assert!(old.check().unwrap_err().contains("protocol mismatch"));
        let other_build = Hello {
            app_version: "0.0.0-other".into(),
            ..Hello::current()
        };
        assert!(other_build.check().is_err());
    }
}
