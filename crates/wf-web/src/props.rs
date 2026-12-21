//! Wallpaper Engine user properties (project.json `general.properties`) in the shape web
//! wallpapers receive them: `{ "key": { "value": v } }`.

use serde_json::{Map, Value};

/// Converts one stored property value into what the page should see, by property `kind`
/// (`bool`, `slider`, `color`, `combo`, `textinput`, `file`, `directory`, ...).
/// Returns `None` for label-only kinds (`text`, `group`) and empty values of unknown kinds.
pub fn normalize_property(kind: &str, value: &Value) -> Option<Value> {
    match kind.to_ascii_lowercase().as_str() {
        "text" | "group" => None,
        "bool" | "checkbox" => Some(Value::Bool(truthy(value))),
        "slider" => Some(slider_number(value)),
        "color" => Some(Value::String(match value {
            Value::String(s) => s
                .split([' ', ','])
                .filter(|p| !p.is_empty())
                .collect::<Vec<_>>()
                .join(" "),
            _ => "0 0 0".into(),
        })),
        "textinput" | "file" | "directory" | "scenetexture" => Some(match value {
            Value::Null => Value::String(String::new()),
            Value::String(_) => value.clone(),
            other => Value::String(other.to_string()),
        }),
        // combo and anything newer: pass the stored value through untouched.
        _ => (!value.is_null()).then(|| value.clone()),
    }
}

/// Sliders always reach the page as a number; anything unreadable becomes `0`.
fn slider_number(value: &Value) -> Value {
    let parsed = match value {
        Value::Number(_) => return value.clone(),
        Value::Bool(on) => return Value::from(i32::from(*on)),
        Value::String(text) => text.trim().parse::<f64>().ok(),
        _ => None,
    };
    match parsed {
        Some(x) if x.is_finite() => Value::from(x),
        _ => Value::from(0),
    }
}

fn truthy(value: &Value) -> bool {
    const ON_WORDS: [&str; 4] = ["1", "on", "yes", "true"];
    match value {
        Value::Bool(on) => *on,
        Value::Number(n) => n.as_f64().is_some_and(|x| x.abs() > 0.0),
        Value::String(text) => {
            let word = text.trim();
            ON_WORDS.iter().any(|w| w.eq_ignore_ascii_case(word))
        }
        _ => false,
    }
}

/// All user properties of a parsed project.json, ready for `applyUserProperties`.
pub fn properties_from_project(project: &Value) -> Map<String, Value> {
    let Some(props) = project
        .pointer("/general/properties")
        .and_then(Value::as_object)
    else {
        return Map::new();
    };
    props
        .iter()
        .filter_map(|(key, prop)| {
            let kind = prop.get("type").and_then(Value::as_str).unwrap_or_default();
            let value = prop.get("value").unwrap_or(&Value::Null);
            let value = normalize_property(kind, value)?;
            Some((key.clone(), serde_json::json!({ "value": value })))
        })
        .collect()
}

/// Wallpaper Engine labels may hold HTML (`<h3>Night<br/>Sky</h3>`); this returns the plain text.
pub fn strip_label_tags(label: &str) -> String {
    const BREAKING: [&str; 11] = [
        "br", "p", "div", "li", "tr", "h1", "h2", "h3", "h4", "h5", "h6",
    ];
    let mut text = String::with_capacity(label.len());
    let mut rest = label;
    while let Some(open) = rest.find('<') {
        text.push_str(&rest[..open]);
        let Some(close) = rest[open..].find('>') else {
            // A lone '<' is text, not a tag.
            text.push_str(&rest[open..]);
            rest = "";
            break;
        };
        let tag = &rest[open + 1..open + close];
        let name: String = tag
            .trim_start_matches('/')
            .chars()
            .take_while(char::is_ascii_alphanumeric)
            .collect::<String>()
            .to_ascii_lowercase();
        if BREAKING.contains(&name.as_str()) {
            text.push(' ');
        }
        rest = &rest[open + close + 1..];
    }
    text.push_str(rest);
    let text = text
        .replace("&nbsp;", " ")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&amp;", "&");
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// `"0.2 0.6 0.4"` (or comma separated) → `"#339966"`. Components are clamped to 0..=1.
pub fn color_to_hex(color: &str) -> Option<String> {
    let parts: Vec<f64> = color
        .split([' ', ','])
        .filter(|p| !p.is_empty())
        .map(str::parse)
        .collect::<Result<_, _>>()
        .ok()?;
    let [r, g, b] = parts.as_slice() else {
        return None;
    };
    let byte = |c: f64| (c.clamp(0.0, 1.0) * 255.0).round() as u8;
    Some(format!("#{:02x}{:02x}{:02x}", byte(*r), byte(*g), byte(*b)))
}

/// `"#40c0a0"` or `"#0a0"` → `"0.25098 0.75294 0.62745"`.
pub fn hex_to_color(hex: &str) -> Option<String> {
    let digits = hex.trim().trim_start_matches('#');
    let digits: String = match digits.len() {
        3 => digits.chars().flat_map(|c| [c, c]).collect(),
        6 => digits.to_string(),
        _ => return None,
    };
    let channel = |i: usize| u8::from_str_radix(digits.get(i..i + 2)?, 16).ok();
    let (r, g, b) = (channel(0)?, channel(2)?, channel(4)?);
    let unit = |c: u8| f64::from(c) / 255.0;
    Some(format!("{:.5} {:.5} {:.5}", unit(r), unit(g), unit(b)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn converts_project_properties_to_listener_shape() {
        let project = json!({
            "title": "Tide Pool",
            "type": "web",
            "file": "main.html",
            "general": { "properties": {
                "water_tint": { "type": "color", "value": "0.2,0.6, 0.4" },
                "bubbles": { "type": "bool", "value": false },
                "caustics": { "type": "bool", "value": "Yes" },
                "fog": { "type": "bool", "value": 3 },
                "fish_count": { "type": "slider", "value": " 42 " },
                "current": { "type": "slider", "value": 0.75 },
                "currentflag": { "type": "slider", "value": true },
                "section_note": { "type": "text", "value": "Ocean Options" },
                "camera": { "type": "combo", "value": "orbit" },
                "caption": { "type": "textinput", "value": "deep 'blue' sea" },
                "count_as_text": { "type": "textinput", "value": 7 },
                "playlist_dir": { "type": "directory", "value": null },
                "sand_texture": { "type": "file", "value": "" },
                "rock_texture": { "type": "file", "value": "D:\\pool\\rock.jpg" },
                "missing_value": { "type": "file" }
            }}
        });
        let map = properties_from_project(&project);
        assert_eq!(map["water_tint"], json!({ "value": "0.2 0.6 0.4" }));
        assert_eq!(map["bubbles"], json!({ "value": false }));
        assert_eq!(map["caustics"], json!({ "value": true }));
        assert_eq!(map["fog"], json!({ "value": true }));
        assert_eq!(map["fish_count"]["value"].as_f64(), Some(42.0));
        assert_eq!(map["current"]["value"].as_f64(), Some(0.75));
        assert_eq!(map["currentflag"], json!({ "value": 1 }));
        assert!(!map.contains_key("section_note"));
        assert_eq!(map["camera"], json!({ "value": "orbit" }));
        assert_eq!(map["caption"], json!({ "value": "deep 'blue' sea" }));
        assert_eq!(map["count_as_text"], json!({ "value": "7" }));
        assert_eq!(map["playlist_dir"], json!({ "value": "" }));
        assert_eq!(map["sand_texture"], json!({ "value": "" }));
        assert_eq!(map["rock_texture"], json!({ "value": r"D:\pool\rock.jpg" }));
        assert_eq!(map["missing_value"], json!({ "value": "" }));
        assert_eq!(map.len(), 14);
    }

    #[test]
    fn projects_without_properties_give_nothing() {
        assert!(properties_from_project(&json!({ "file": "x.html" })).is_empty());
        assert!(
            properties_from_project(&json!({ "general": { "properties": "none" } })).is_empty()
        );
        assert_eq!(normalize_property("slider", &json!("NaN")), Some(json!(0)));
        assert_eq!(normalize_property("slider", &json!("lots")), Some(json!(0)));
        assert_eq!(normalize_property("slider", &Value::Null), Some(json!(0)));
        assert_eq!(normalize_property("combo", &Value::Null), None);
        assert_eq!(normalize_property("Group", &json!("x")), None);
        assert_eq!(
            normalize_property("BOOL", &json!("TRUE")),
            Some(json!(true))
        );
        assert_eq!(
            normalize_property("checkbox", &json!("nope")),
            Some(json!(false))
        );
        assert_eq!(normalize_property("color", &json!(5)), Some(json!("0 0 0")));
    }

    #[test]
    fn strips_html_from_labels() {
        assert_eq!(strip_label_tags("<h2>Wave<br>Height</h2>"), "Wave Height");
        assert_eq!(strip_label_tags("<i>Moon</i>   Phase "), "Moon Phase");
        assert_eq!(strip_label_tags("Untouched Words"), "Untouched Words");
        assert_eq!(
            strip_label_tags("<p>first</p><p>second</p>"),
            "first second"
        );
        assert_eq!(strip_label_tags("<em class=\"k\">Ti</em>de"), "Tide");
        assert_eq!(
            strip_label_tags("Salt &amp; Pepper&nbsp;&gt;_&lt;"),
            "Salt & Pepper >_<"
        );
        assert_eq!(strip_label_tags("3 < 4 always"), "3 < 4 always");
        assert_eq!(strip_label_tags("   "), "");
    }

    #[test]
    fn converts_colors_both_ways() {
        assert_eq!(color_to_hex("0.2 0.6 0.4").as_deref(), Some("#339966"));
        assert_eq!(color_to_hex("1,1,1").as_deref(), Some("#ffffff"));
        assert_eq!(color_to_hex("-3 0.5 9").as_deref(), Some("#0080ff"));
        assert_eq!(color_to_hex("0.1 0.2 0.3 0.4"), None);
        assert_eq!(color_to_hex("teal"), None);
        assert_eq!(
            hex_to_color("#40c0a0").as_deref(),
            Some("0.25098 0.75294 0.62745")
        );
        assert_eq!(
            hex_to_color(" #0a0 ").as_deref(),
            Some("0.00000 0.66667 0.00000")
        );
        assert_eq!(hex_to_color("#abcd"), None);
        assert_eq!(hex_to_color("#zz9911"), None);
        let back = hex_to_color("#40c0a0").unwrap();
        assert_eq!(color_to_hex(&back).as_deref(), Some("#40c0a0"));
    }
}
