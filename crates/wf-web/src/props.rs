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
        "slider" => Some(match value {
            Value::String(s) => s
                .trim()
                .parse::<f64>()
                .ok()
                .and_then(serde_json::Number::from_f64)
                .map_or(Value::from(0), Value::Number),
            Value::Number(_) => value.clone(),
            Value::Bool(b) => Value::from(u8::from(*b)),
            _ => Value::from(0),
        }),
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

fn truthy(value: &Value) -> bool {
    match value {
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|f| f != 0.0),
        Value::String(s) => matches!(
            s.trim().to_ascii_lowercase().as_str(),
            "true" | "1" | "yes" | "on"
        ),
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

/// Wallpaper Engine labels may hold HTML (`<h4><br>Audio</h4>`); this returns the plain text.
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

/// `"1 0.5 0"` (or comma separated) → `"#ff8000"`. Components are clamped to 0..=1.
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

/// `"#2d8cff"` or `"#fff"` → `"0.17647 0.54902 1.00000"`.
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
            "title": "Clock",
            "type": "web",
            "file": "index.html",
            "general": { "properties": {
                "clock_color": { "type": "color", "value": "1, 0.5,0" },
                "show_seconds": { "type": "bool", "value": true },
                "glow": { "type": "bool", "value": "true" },
                "shadow": { "type": "bool", "value": 0 },
                "size": { "type": "slider", "value": "150" },
                "speed": { "type": "slider", "value": 2.5 },
                "heading": { "type": "text", "value": "Settings" },
                "layout": { "type": "combo", "value": "2" },
                "greeting": { "type": "textinput", "value": "hi \"you\"" },
                "folder": { "type": "directory", "value": null },
                "picture": { "type": "file", "value": "" },
                "background": { "type": "file", "value": "C:\\bg.png" },
                "no_value_text": { "type": "textinput" }
            }}
        });
        let map = properties_from_project(&project);
        assert_eq!(map["clock_color"], json!({ "value": "1 0.5 0" }));
        assert_eq!(map["show_seconds"], json!({ "value": true }));
        assert_eq!(map["glow"], json!({ "value": true }));
        assert_eq!(map["shadow"], json!({ "value": false }));
        assert_eq!(map["size"]["value"].as_f64(), Some(150.0));
        assert_eq!(map["speed"]["value"].as_f64(), Some(2.5));
        assert!(!map.contains_key("heading"));
        assert_eq!(map["layout"], json!({ "value": "2" }));
        assert_eq!(map["greeting"], json!({ "value": "hi \"you\"" }));
        assert_eq!(map["folder"], json!({ "value": "" }));
        assert_eq!(map["picture"], json!({ "value": "" }));
        assert_eq!(map["background"], json!({ "value": r"C:\bg.png" }));
        assert_eq!(map["no_value_text"], json!({ "value": "" }));
        assert_eq!(map.len(), 12);
    }

    #[test]
    fn projects_without_properties_give_nothing() {
        assert!(properties_from_project(&json!({ "type": "web" })).is_empty());
        assert!(properties_from_project(&json!({ "general": { "properties": [] } })).is_empty());
        assert_eq!(normalize_property("slider", &json!("abc")), Some(json!(0)));
        assert_eq!(normalize_property("combo", &Value::Null), None);
        assert_eq!(
            normalize_property("CheckBox", &json!("on")),
            Some(json!(true))
        );
    }

    #[test]
    fn strips_html_from_labels() {
        assert_eq!(
            strip_label_tags("<h4><br>Audio Visualizer</h4>"),
            "Audio Visualizer"
        );
        assert_eq!(strip_label_tags("<b>Rain</b>  Intensity"), "Rain Intensity");
        assert_eq!(strip_label_tags("Plain Label"), "Plain Label");
        assert_eq!(
            strip_label_tags("Line one<br/>line two"),
            "Line one line two"
        );
        assert_eq!(strip_label_tags("<span style='x'>Bo</span>ld"), "Bold");
        assert_eq!(
            strip_label_tags("Fish &amp; Chips&nbsp;&lt;3"),
            "Fish & Chips <3"
        );
        assert_eq!(strip_label_tags("a < b"), "a < b");
        assert_eq!(strip_label_tags(""), "");
    }

    #[test]
    fn converts_colors_both_ways() {
        assert_eq!(color_to_hex("1 0.5 0").as_deref(), Some("#ff8000"));
        assert_eq!(color_to_hex("0, 0, 0").as_deref(), Some("#000000"));
        assert_eq!(color_to_hex("2 -1 1").as_deref(), Some("#ff00ff"));
        assert_eq!(color_to_hex("1 1"), None);
        assert_eq!(color_to_hex("red"), None);
        assert_eq!(
            hex_to_color("#2d8cff").as_deref(),
            Some("0.17647 0.54902 1.00000")
        );
        assert_eq!(
            hex_to_color("fff").as_deref(),
            Some("1.00000 1.00000 1.00000")
        );
        assert_eq!(hex_to_color("#12345"), None);
        assert_eq!(hex_to_color("#gg0000"), None);
        let round = hex_to_color("#2d8cff").unwrap();
        assert_eq!(color_to_hex(&round).as_deref(), Some("#2d8cff"));
    }
}
