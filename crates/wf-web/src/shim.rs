//! JavaScript that runs inside a web wallpaper: the preload bridge (`bridge.js`) and the
//! one-line calls Rust sends to it.

use serde_json::{Map, Value, json};

const BRIDGE: &str = include_str!("bridge.js");
const ENTRY: &str = "window.__wallpaperFrame&&window.__wallpaperFrame";

/// Serializes `value` as a JavaScript literal that is safe anywhere, even inside an inline
/// `<script>` (`</` is split) and in pre-ES2019 engines (U+2028/U+2029 are escaped).
pub fn js_literal(value: &Value) -> String {
    value
        .to_string()
        .replace("</", "<\\/")
        .replace('\u{2028}', "\\u2028")
        .replace('\u{2029}', "\\u2029")
}

/// The script injected before every document: WE web API shim, FPS cap (`0` = uncapped),
/// pause support, and the starting user properties (`{ key: { value } }`).
pub fn preload_script(fps: u32, properties: &Map<String, Value>) -> String {
    BRIDGE.replace("/*FPS*/0", &fps.to_string()).replace(
        "/*PROPS*/{}",
        &js_literal(&Value::Object(properties.clone())),
    )
}

/// Delivers changed user properties (`{ key: { value } }`) to `applyUserProperties`.
pub fn user_properties_call(changes: &Map<String, Value>) -> String {
    format!(
        "{ENTRY}.userProperties({});",
        js_literal(&Value::Object(changes.clone()))
    )
}

/// Changes the frame cap (`0` = uncapped) and tells the page through `applyGeneralProperties`.
pub fn fps_call(fps: u32) -> String {
    format!("{ENTRY}.frameCap({fps});{ENTRY}.generalProperties({{\"fps\":{fps}}});")
}

/// Freezes (`true`) or thaws the page: animation frames, playing media, CSS animations.
pub fn pause_call(paused: bool) -> String {
    format!("{ENTRY}.pause({paused});")
}

/// Hands one audio frame to every `wallpaperRegisterAudioListener` callback.
/// Wallpaper Engine sends 128 values: 64 left-channel bands then 64 right.
pub fn audio_call(samples: &[f32]) -> String {
    let mut list = String::with_capacity(samples.len() * 7 + 2);
    list.push('[');
    for (i, s) in samples.iter().enumerate() {
        if i > 0 {
            list.push(',');
        }
        let s = if s.is_finite() {
            (*s * 10_000.0).round() / 10_000.0
        } else {
            0.0
        };
        list.push_str(&format!("{s}"));
    }
    list.push(']');
    format!("{ENTRY}.audio({list});")
}

/// Playback state as Wallpaper Engine numbers it (`wallpaperMediaIntegration.PLAYBACK_*`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Playback {
    Stopped = 0,
    Playing = 1,
    Paused = 2,
}

/// "Now playing" information for the media listeners.
#[derive(Debug, Clone, PartialEq)]
pub enum MediaEvent {
    /// Whether media integration is on at all.
    Status {
        enabled: bool,
    },
    Properties {
        title: String,
        artist: String,
        sub_title: String,
        album_title: String,
        album_artist: String,
        genres: String,
        content_type: String,
    },
    /// Cover art as a `data:` URL plus the colours picked from it (`#rrggbb`).
    Thumbnail {
        thumbnail: String,
        primary_color: String,
        secondary_color: String,
        tertiary_color: String,
        text_color: String,
        high_contrast_color: String,
    },
    Playback {
        state: Playback,
    },
    /// Seconds.
    Timeline {
        position: f64,
        duration: f64,
    },
}

impl MediaEvent {
    fn kind_and_payload(&self) -> (&'static str, Value) {
        match self {
            MediaEvent::Status { enabled } => ("status", json!({ "enabled": enabled })),
            MediaEvent::Properties {
                title,
                artist,
                sub_title,
                album_title,
                album_artist,
                genres,
                content_type,
            } => (
                "properties",
                json!({
                    "title": title, "artist": artist, "subTitle": sub_title,
                    "albumTitle": album_title, "albumArtist": album_artist,
                    "genres": genres, "contentType": content_type,
                }),
            ),
            MediaEvent::Thumbnail {
                thumbnail,
                primary_color,
                secondary_color,
                tertiary_color,
                text_color,
                high_contrast_color,
            } => (
                "thumbnail",
                json!({
                    "thumbnail": thumbnail, "primaryColor": primary_color,
                    "secondaryColor": secondary_color, "tertiaryColor": tertiary_color,
                    "textColor": text_color, "highContrastColor": high_contrast_color,
                }),
            ),
            MediaEvent::Playback { state } => ("playback", json!({ "state": *state as u8 })),
            MediaEvent::Timeline { position, duration } => (
                "timeline",
                json!({ "position": finite(*position), "duration": finite(*duration) }),
            ),
        }
    }
}

fn finite(v: f64) -> f64 {
    if v.is_finite() { v.max(0.0) } else { 0.0 }
}

/// Delivers a media event to the matching `wallpaperRegisterMedia*Listener` callbacks.
pub fn media_call(event: &MediaEvent) -> String {
    let (kind, payload) = event.kind_and_payload();
    format!("{ENTRY}.media(\"{kind}\",{});", js_literal(&payload))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Pulls the single argument list out of `...name(ARGS);` and parses it as JSON.
    fn argument(call: &str, name: &str) -> Value {
        let start = call.find(&format!("{name}(")).unwrap() + name.len() + 1;
        let end = call[start..].find(");").unwrap() + start;
        serde_json::from_str(&call[start..end].replace("<\\/", "</")).unwrap()
    }

    #[test]
    fn preload_defines_the_wallpaper_engine_api() {
        let mut props = Map::new();
        props.insert("speed".into(), json!({ "value": 2 }));
        let script = preload_script(30, &props);
        for needle in [
            "Object.defineProperty(window, 'wallpaperPropertyListener'",
            "applyUserProperties",
            "applyGeneralProperties",
            "setPaused",
            "window.wallpaperRegisterAudioListener",
            "wallpaperRegisterMediaStatusListener",
            "wallpaperRegisterMediaPropertiesListener",
            "wallpaperRegisterMediaThumbnailListener",
            "wallpaperRegisterMediaPlaybackListener",
            "wallpaperRegisterMediaTimelineListener",
            "PLAYBACK_PLAYING: 1",
            "wallpaperRequestRandomFileForProperty",
            "window.requestAnimationFrame =",
            "window.cancelAnimationFrame =",
            "const START_FPS = 30;",
            r#"const START_PROPS = {"speed":{"value":2}};"#,
        ] {
            assert!(script.contains(needle), "missing {needle}");
        }
        assert!(!script.contains("/*FPS*/"));
        assert!(!script.contains("/*PROPS*/"));
        assert!(preload_script(0, &Map::new()).contains("const START_FPS = 0;"));
    }

    #[test]
    fn preload_braces_balance() {
        let script = preload_script(60, &Map::new());
        let count = |c| script.chars().filter(|&x| x == c).count();
        assert_eq!(count('{'), count('}'));
        assert_eq!(count('('), count(')'));
        assert_eq!(count('['), count(']'));
    }

    #[test]
    fn escapes_hostile_strings() {
        let mut props = Map::new();
        props.insert(
            "note".into(),
            json!({ "value": "say \"hi\"\nthen </script><script>alert(1)</script>\u{2028}" }),
        );
        let call = user_properties_call(&props);
        assert!(
            call.starts_with("window.__wallpaperFrame&&window.__wallpaperFrame.userProperties({")
        );
        assert!(call.ends_with("});"));
        assert!(!call.contains("</script"));
        assert!(!call.contains('\n'));
        assert!(!call.contains('\u{2028}'));
        assert!(call.contains(r#"say \"hi\"\nthen <\/script>"#));
        assert_eq!(
            argument(&call, "userProperties"),
            Value::Object(props.clone())
        );

        let preload = preload_script(0, &props);
        assert!(!preload.contains("</script"));
    }

    #[test]
    fn builds_audio_frames() {
        let mut samples = [0.25f32; 128];
        samples[1] = f32::NAN;
        samples[2] = 0.123_456;
        let call = audio_call(&samples);
        assert!(call.starts_with(
            "window.__wallpaperFrame&&window.__wallpaperFrame.audio([0.25,0,0.1235,0.25,"
        ));
        let parsed = argument(&call, "audio");
        assert_eq!(parsed.as_array().unwrap().len(), 128);
        assert_eq!(
            audio_call(&[]),
            "window.__wallpaperFrame&&window.__wallpaperFrame.audio([]);"
        );
    }

    #[test]
    fn builds_media_events() {
        let call = media_call(&MediaEvent::Playback {
            state: Playback::Playing,
        });
        assert!(
            call.contains(r#".media("playback",{"state":1});"#),
            "{call}"
        );

        let call = media_call(&MediaEvent::Timeline {
            position: 12.5,
            duration: f64::NAN,
        });
        let payload = &call[call.find(',').unwrap() + 1..call.len() - 2];
        assert_eq!(
            serde_json::from_str::<Value>(payload).unwrap(),
            json!({ "position": 12.5, "duration": 0.0 })
        );

        let call = media_call(&MediaEvent::Properties {
            title: "Song \"A\"".into(),
            artist: "B".into(),
            sub_title: String::new(),
            album_title: "C".into(),
            album_artist: String::new(),
            genres: String::new(),
            content_type: "music".into(),
        });
        assert!(call.contains(r#".media("properties",{"#));
        assert!(call.contains(r#""title":"Song \"A\"""#));
        assert!(call.contains(r#""albumTitle":"C""#));

        assert!(
            media_call(&MediaEvent::Status { enabled: true })
                .contains(r#"("status",{"enabled":true})"#)
        );
        let thumb = media_call(&MediaEvent::Thumbnail {
            thumbnail: "data:image/png;base64,AAAA".into(),
            primary_color: "#112233".into(),
            secondary_color: String::new(),
            tertiary_color: String::new(),
            text_color: "#ffffff".into(),
            high_contrast_color: String::new(),
        });
        assert!(thumb.contains(r##""primaryColor":"#112233""##));
    }

    #[test]
    fn builds_pause_and_fps_calls() {
        assert_eq!(
            pause_call(true),
            "window.__wallpaperFrame&&window.__wallpaperFrame.pause(true);"
        );
        assert!(pause_call(false).ends_with(".pause(false);"));
        let fps = fps_call(24);
        assert!(fps.contains(".frameCap(24);"));
        assert!(fps.contains(r#".generalProperties({"fps":24});"#));
    }
}
