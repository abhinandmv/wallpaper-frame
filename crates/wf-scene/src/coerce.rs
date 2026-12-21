//! Turning loosely typed JSON values into numbers, flags, vectors and strings.
//!
//! Every coercion looks through a `{ "value": .. }` wrapper, so a user-bound or
//! scripted literal reads the same as a plain one.

use serde_json::{Map, Value};

fn unwrap(v: &Value) -> &Value {
    match v {
        Value::Object(m) => m.get("value").map_or(v, unwrap),
        _ => v,
    }
}

/// All numbers in `v`: a number, a bool (0/1), a `"1 2 3"` / `"1,2,3"` string or an array.
pub fn numbers(v: &Value) -> Vec<f32> {
    match unwrap(v) {
        Value::Number(n) => vec![n.as_f64().unwrap_or(0.0) as f32],
        Value::Bool(b) => vec![f32::from(u8::from(*b))],
        Value::String(s) => s
            .split(|c: char| c.is_whitespace() || c == ',')
            .filter(|t| !t.is_empty())
            .map_while(|t| t.parse::<f32>().ok())
            .collect(),
        Value::Array(a) => a.iter().filter_map(number).collect(),
        _ => Vec::new(),
    }
}

/// The first number in `v` (so `"32 16"` reads as 32).
pub fn number(v: &Value) -> Option<f32> {
    numbers(v).first().copied()
}

/// A whole number; strings like `"10"` or `"4.0"` count.
pub fn integer(v: &Value) -> Option<i64> {
    match unwrap(v) {
        Value::Number(n) => n.as_i64().or_else(|| n.as_f64().map(|f| f.round() as i64)),
        Value::String(s) => s.trim().parse::<f64>().ok().map(|f| f.round() as i64),
        Value::Bool(b) => Some(i64::from(*b)),
        _ => None,
    }
}

/// A truth value from a bool, a number (non-zero) or a string (`true`/`1`/`yes`...).
pub fn flag(v: &Value) -> Option<bool> {
    // Word spellings first; anything else must read as a number to count.
    const WORDS: [(&str, bool); 7] = [
        ("", false),
        ("on", true),
        ("off", false),
        ("yes", true),
        ("no", false),
        ("true", true),
        ("false", false),
    ];
    let nonzero = |x: f64| x.abs() > 0.0;
    match unwrap(v) {
        Value::Bool(b) => Some(*b),
        Value::Number(n) => n.as_f64().map(nonzero),
        Value::String(s) => {
            let word = s.trim();
            WORDS
                .iter()
                .find(|(w, _)| w.eq_ignore_ascii_case(word))
                .map(|&(_, on)| on)
                .or_else(|| word.parse().ok().map(nonzero))
        }
        _ => None,
    }
}

/// An `N`-vector. One number fills every slot; missing slots come from `fill`.
pub fn vector<const N: usize>(v: &Value, fill: [f32; N]) -> Option<[f32; N]> {
    let got = numbers(v);
    match got.len() {
        0 => None,
        1 => Some([got[0]; N]),
        _ => {
            let mut out = fill;
            for (slot, x) in out.iter_mut().zip(got) {
                *slot = x;
            }
            Some(out)
        }
    }
}

/// An RGB colour in 0..1. Components above 1 mean the 0..255 scale.
// shortcut: "1 1 1" is always read as 0..1; a 0..255 colour that is all 0/1 would be misread.
pub fn color(v: &Value) -> Option<[f32; 3]> {
    let c = vector(v, [0.0; 3])?;
    Some(if c.iter().any(|x| *x > 1.0) {
        c.map(|x| x / 255.0)
    } else {
        c
    })
}

/// A string; numbers are written out (`1` → `"1"`).
pub fn text(v: &Value) -> Option<String> {
    match unwrap(v) {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(match n.as_f64() {
            Some(f) if f.fract() == 0.0 && f.abs() < 1e15 => format!("{}", f as i64),
            _ => n.to_string(),
        }),
        Value::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

/// A list of strings: an array, one bare string, or nothing for `null`.
pub fn texts(v: &Value) -> Vec<String> {
    match unwrap(v) {
        Value::Array(a) => a.iter().filter_map(text).collect(),
        Value::Null => Vec::new(),
        other => text(other).into_iter().collect(),
    }
}

/// A JSON object being read field by field. What is left over is "unknown".
pub(crate) struct Fields(pub Map<String, Value>);

impl Fields {
    pub fn of(v: Value) -> Option<Fields> {
        match v {
            Value::Object(m) => Some(Fields(m)),
            _ => None,
        }
    }

    /// Removes `key`; `null` counts as absent.
    pub fn take(&mut self, key: &str) -> Option<Value> {
        self.0.remove(key).filter(|v| !v.is_null())
    }

    pub fn has(&self, key: &str) -> bool {
        self.0.get(key).is_some_and(|v| !v.is_null())
    }

    pub fn f32(&mut self, key: &str) -> Option<f32> {
        self.take(key).as_ref().and_then(number)
    }

    pub fn int(&mut self, key: &str) -> Option<i64> {
        self.take(key).as_ref().and_then(integer)
    }

    pub fn flag(&mut self, key: &str) -> Option<bool> {
        self.take(key).as_ref().and_then(flag)
    }

    pub fn text(&mut self, key: &str) -> Option<String> {
        self.take(key).as_ref().and_then(text)
    }

    pub fn texts(&mut self, key: &str) -> Vec<String> {
        self.take(key).as_ref().map(texts).unwrap_or_default()
    }

    pub fn vec<const N: usize>(&mut self, key: &str, fill: [f32; N]) -> Option<[f32; N]> {
        self.take(key).as_ref().and_then(|v| vector(v, fill))
    }

    /// An array field; a lone object counts as a one-element list.
    pub fn list(&mut self, key: &str) -> Vec<Value> {
        match self.take(key) {
            Some(Value::Array(a)) => a,
            Some(v @ Value::Object(_)) => vec![v],
            _ => Vec::new(),
        }
    }

    /// An object field as an owned map (anything else → empty).
    pub fn map(&mut self, key: &str) -> Map<String, Value> {
        match self.take(key) {
            Some(Value::Object(m)) => m,
            _ => Map::new(),
        }
    }

    pub fn rest(self) -> Map<String, Value> {
        self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn colours_scale_down_only_when_a_channel_exceeds_one() {
        assert_eq!(color(&json!("51 102 255")), Some([0.2, 0.4, 1.0]));
        assert_eq!(color(&json!({ "value": "0.25,0.75,1" })), Some([0.25, 0.75, 1.0]));
        assert_eq!(color(&json!(0.6)), Some([0.6; 3]));
    }

    #[test]
    fn vectors_spread_single_numbers_and_keep_fill_for_missing_slots() {
        assert_eq!(vector(&json!(-4), [1.0; 2]), Some([-4.0; 2]));
        assert_eq!(vector(&json!([0.5, 8]), [7.0, 7.0, 7.0]), Some([0.5, 8.0, 7.0]));
        assert_eq!(vector(&json!(" 6, 5 4 "), [0.0; 3]), Some([6.0, 5.0, 4.0]));
        assert_eq!(vector::<2>(&json!("x y"), [0.0; 2]), None);
        assert_eq!(vector::<2>(&json!(null), [0.0; 2]), None);
    }

    #[test]
    fn flags_accept_words_and_non_zero_numbers() {
        for (raw, want) in [
            (json!(" no "), Some(false)),
            (json!("On"), Some(true)),
            (json!("TRUE"), Some(true)),
            (json!(""), Some(false)),
            (json!("3"), Some(true)),
            (json!("0.0"), Some(false)),
            (json!(-1), Some(true)),
            (json!(0), Some(false)),
            (json!({ "user": "rain", "value": "yes" }), Some(true)),
            (json!("sometimes"), None),
            (json!([1]), None),
        ] {
            assert_eq!(flag(&raw), want, "flag({raw})");
        }
    }

    #[test]
    fn numbers_integers_and_strings_look_through_wrappers() {
        assert_eq!(number(&json!({ "user": "speed", "value": "0.5,9" })), Some(0.5));
        assert_eq!(number(&json!(true)), Some(1.0));
        assert_eq!(number(&json!("fast")), None);
        assert_eq!(integer(&json!(" 6.6 ")), Some(7));
        assert_eq!(integer(&json!(false)), Some(0));
        assert_eq!(text(&json!(-3.0)), Some("-3".into()));
        assert_eq!(text(&json!(true)), Some("true".into()));
        assert_eq!(texts(&json!(["a.png", 4])), vec!["a.png", "4"]);
        assert_eq!(texts(&json!({ "value": "rain.mp3" })), vec!["rain.mp3"]);
        assert_eq!(texts(&json!(null)), Vec::<String>::new());
    }
}
