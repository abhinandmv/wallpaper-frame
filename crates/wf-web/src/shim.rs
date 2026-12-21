//! JavaScript that runs inside a web wallpaper: the preload bridge (`bridge.js`) and the
//! one-line calls Rust sends to it.

use serde_json::{Map, Value, json};

const BRIDGE: &str = include_str!("bridge.js");
/// Every host message goes through one page function: `__wfHost("event", argument)`.
fn host_call(event: &str, argument: &str) -> String {
    format!("typeof __wfHost==='function'&&__wfHost(\"{event}\",{argument});")
}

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
    host_call("props", &js_literal(&Value::Object(changes.clone())))
}

/// Changes the frame cap (`0` = uncapped) and tells the page through `applyGeneralProperties`.
pub fn fps_call(fps: u32) -> String {
    host_call("fps", &fps.to_string()) + &host_call("general", &format!("{{\"fps\":{fps}}}"))
}

/// Sets the page's time scale (0.1–2): animation frames, `performance.now()`, CSS
/// animations and media all follow it.
pub fn speed_call(speed: f32) -> String {
    let speed = if speed.is_finite() { speed.clamp(0.1, 2.0) } else { 1.0 };
    host_call("speed", &format!("{speed}"))
}

/// Freezes (`true`) or thaws the page: animation frames, playing media, CSS animations.
pub fn pause_call(paused: bool) -> String {
    host_call("pause", &paused.to_string())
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
    host_call("audio", &list)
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
    host_call("media", &js_literal(&json!([kind, payload])))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Splits `...__wfHost("event",ARG);` into the event name and the parsed argument.
    fn host_args(call: &str) -> (String, Value) {
        let open = call.find("__wfHost(\"").unwrap() + "__wfHost(\"".len();
        let close = call[open..].find('"').unwrap() + open;
        let arg = &call[close + 2..call.len() - 2];
        let arg = serde_json::from_str(&arg.replace("<\\/", "</")).unwrap();
        (call[open..close].to_string(), arg)
    }

    #[test]
    fn preload_defines_the_wallpaper_engine_api() {
        let mut props = Map::new();
        props.insert("tide".into(), json!({ "value": "low" }));
        let script = preload_script(45, &props);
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
            "PLAYBACK_PAUSED: 2",
            "wallpaperRequestRandomFileForProperty",
            "window.requestAnimationFrame = function",
            "window.cancelAnimationFrame = function",
            "document.getAnimations()",
            "Object.defineProperty(window, '__wfHost'",
            "const START_FPS = 45;",
            r#"const START_PROPS = {"tide":{"value":"low"}};"#,
        ] {
            assert!(script.contains(needle), "missing {needle}");
        }
        assert!(!script.contains("/*FPS*/"));
        assert!(!script.contains("/*PROPS*/"));
        assert!(preload_script(0, &Map::new()).contains("const START_FPS = 0;"));
    }

    #[test]
    fn preload_braces_balance() {
        let script = preload_script(144, &Map::new());
        let count = |c| script.chars().filter(|&x| x == c).count();
        assert_eq!(count('{'), count('}'));
        assert_eq!(count('('), count(')'));
        assert_eq!(count('['), count(']'));
    }

    #[test]
    fn escapes_hostile_strings() {
        let mut props = Map::new();
        props.insert(
            "motd".into(),
            json!({ "value": "it's \"fine\"\r\n<!-- </SCRIPT></script><img onerror=x> \u{2029}" }),
        );
        let call = user_properties_call(&props);
        assert!(call.starts_with("typeof __wfHost==='function'&&__wfHost(\"props\",{"));
        assert!(call.ends_with("});"));
        assert!(!call.contains("</script"));
        assert!(!call.contains("</SCRIPT"));
        assert!(!call.contains('\n'));
        assert!(!call.contains('\u{2029}'));
        assert!(call.contains(r#"it's \"fine\"\r\n<!-- <\/SCRIPT><\/script>"#));
        assert_eq!(
            host_args(&call),
            ("props".into(), Value::Object(props.clone()))
        );

        assert!(!preload_script(0, &props).contains("</script"));
    }

    #[test]
    fn builds_audio_frames() {
        let mut samples = [0.5f32; 128];
        samples[0] = f32::INFINITY;
        samples[3] = 0.987_654;
        let call = audio_call(&samples);
        assert!(
            call.contains(r#"__wfHost("audio",[0,0.5,0.5,0.9877,0.5,"#),
            "{call}"
        );
        let (event, list) = host_args(&call);
        assert_eq!(event, "audio");
        assert_eq!(list.as_array().unwrap().len(), 128);
        assert_eq!(host_args(&audio_call(&[])), ("audio".into(), json!([])));
    }

    #[test]
    fn builds_media_events() {
        let call = media_call(&MediaEvent::Playback {
            state: Playback::Paused,
        });
        assert_eq!(
            host_args(&call),
            ("media".into(), json!(["playback", { "state": 2 }]))
        );

        let call = media_call(&MediaEvent::Timeline {
            position: -4.0,
            duration: 181.25,
        });
        assert_eq!(
            host_args(&call).1,
            json!(["timeline", { "position": 0.0, "duration": 181.25 }])
        );

        let (_, args) = host_args(&media_call(&MediaEvent::Properties {
            title: "Low \"Tide\"".into(),
            artist: "The Gulls".into(),
            sub_title: String::new(),
            album_title: "Shoreline".into(),
            album_artist: String::new(),
            genres: "ambient".into(),
            content_type: "music".into(),
        }));
        assert_eq!(args[0], "properties");
        assert_eq!(args[1]["title"], "Low \"Tide\"");
        assert_eq!(args[1]["albumTitle"], "Shoreline");
        assert_eq!(args[1]["subTitle"], "");

        assert_eq!(
            host_args(&media_call(&MediaEvent::Status { enabled: false })).1,
            json!(["status", { "enabled": false }])
        );
        let (_, thumb) = host_args(&media_call(&MediaEvent::Thumbnail {
            thumbnail: "data:image/jpeg;base64,QUJD".into(),
            primary_color: "#7a4410".into(),
            secondary_color: String::new(),
            tertiary_color: String::new(),
            text_color: "#f0f0f0".into(),
            high_contrast_color: "#000000".into(),
        }));
        assert_eq!(thumb[1]["primaryColor"], "#7a4410");
        assert_eq!(thumb[1]["highContrastColor"], "#000000");
    }

    #[test]
    fn builds_clamped_speed_calls() {
        assert_eq!(speed_call(0.5), "typeof __wfHost==='function'&&__wfHost(\"speed\",0.5);");
        assert!(speed_call(0.01).contains(r#"("speed",0.1);"#));
        assert!(speed_call(9.0).contains(r#"("speed",2);"#));
        assert!(speed_call(f32::NAN).contains(r#"("speed",1);"#));
        assert!(BRIDGE.contains("speed: setSpeed"), "the bridge handles it");
    }

    #[test]
    fn builds_pause_and_fps_calls() {
        assert_eq!(
            pause_call(false),
            "typeof __wfHost==='function'&&__wfHost(\"pause\",false);"
        );
        assert!(pause_call(true).ends_with(r#"("pause",true);"#));
        let fps = fps_call(48);
        assert!(fps.contains(r#"__wfHost("fps",48);"#));
        assert!(fps.contains(r#"__wfHost("general",{"fps":48});"#));
    }
}
