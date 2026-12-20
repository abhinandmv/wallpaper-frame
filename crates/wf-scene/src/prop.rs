//! Properties that may be literal, bound to a user setting, keyframed or scripted.

use crate::coerce::{color, flag, number, text, vector};
use crate::timeline::Timeline;
use serde_json::{Map, Value};
use std::collections::BTreeMap;

/// A link from a property to a user setting in project.json.
#[derive(Debug, Clone, PartialEq)]
pub struct UserBinding {
    /// The setting's key.
    pub name: String,
    /// When set, the property becomes `true` exactly when the setting equals this.
    pub condition: Option<String>,
}

/// A SceneScript attached to a property.
#[derive(Debug, Clone, PartialEq)]
pub struct Script {
    pub source: String,
    /// Values the author chose for the script's own settings.
    pub settings: Map<String, Value>,
}

/// One scene property: its written value plus whatever drives it at runtime.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Prop {
    /// The value as written (or the default when the field was absent).
    pub value: Value,
    pub user: Option<UserBinding>,
    pub animation: Option<Timeline>,
    pub script: Option<Script>,
}

/// Current values of a wallpaper's user settings, by key.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct UserValues(pub BTreeMap<String, Value>);

impl UserValues {
    /// Setting defaults from a manifest, then its preset overrides on top.
    pub fn from_manifest(m: &wf_library::Manifest) -> UserValues {
        let mut map: BTreeMap<String, Value> = m
            .settings
            .iter()
            .map(|s| (s.key.clone(), s.default.clone()))
            .collect();
        map.extend(m.overrides.iter().map(|(k, v)| (k.clone(), v.clone())));
        UserValues(map)
    }

    /// Sets one value (e.g. after the user moves a slider).
    pub fn set(&mut self, key: &str, v: Value) {
        self.0.insert(key.to_owned(), v);
    }

    pub fn get(&self, key: &str) -> Option<&Value> {
        self.0.get(key)
    }
}

/// Combo values arrive as `"2"`, `2` or `2.0`; compare as numbers when both are numeric.
fn same(a: &Value, b: &str) -> bool {
    let Some(a) = text(a) else { return false };
    match (a.trim().parse::<f64>(), b.trim().parse::<f64>()) {
        (Ok(x), Ok(y)) => x == y,
        _ => a.trim() == b.trim(),
    }
}

impl Prop {
    pub fn literal(v: Value) -> Prop {
        Prop { value: v, ..Prop::default() }
    }

    /// Reads a property; a missing field becomes `default`.
    pub fn parse(raw: Option<Value>, default: Value) -> Prop {
        let Some(raw) = raw.filter(|v| !v.is_null()) else {
            return Prop::literal(default);
        };
        let Value::Object(m) = &raw else {
            return Prop::literal(raw);
        };
        if !["value", "user", "animation", "script"].iter().any(|k| m.contains_key(*k)) {
            return Prop::literal(raw);
        }
        let user = match m.get("user") {
            Some(Value::String(s)) if !s.is_empty() => Some(UserBinding { name: s.clone(), condition: None }),
            Some(Value::Object(u)) => u.get("name").and_then(text).map(|name| UserBinding {
                name,
                condition: u.get("condition").and_then(text),
            }),
            _ => None,
        };
        let script = m.get("script").and_then(Value::as_str).map(|s| Script {
            source: s.to_owned(),
            settings: m
                .get("scriptproperties")
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default(),
        });
        Prop {
            value: m.get("value").filter(|v| !v.is_null()).cloned().unwrap_or(default),
            user,
            animation: m.get("animation").and_then(Timeline::parse),
            script,
        }
    }

    /// True when anything other than the written value can change it.
    pub fn is_dynamic(&self) -> bool {
        self.user.is_some() || self.animation.is_some() || self.script.is_some()
    }

    /// The user setting this follows, if any.
    pub fn user_key(&self) -> Option<&str> {
        self.user.as_ref().map(|u| u.name.as_str())
    }

    /// The value after applying user settings (animation and scripts are the
    /// renderer's job: use [`Prop::animation`] / [`Prop::script`]).
    pub fn resolve(&self, user: &UserValues) -> Value {
        let bound = self.user.as_ref().and_then(|b| Some((b, user.get(&b.name)?)));
        match bound {
            Some((b, v)) => match &b.condition {
                Some(c) => Value::Bool(same(v, c)),
                None => v.clone(),
            },
            None => self.value.clone(),
        }
    }

    /// Typed read: the resolved value, falling back to the written one if the user value is unusable.
    fn read<T>(&self, user: &UserValues, f: impl Fn(&Value) -> Option<T>) -> Option<T> {
        f(&self.resolve(user)).or_else(|| f(&self.value))
    }

    pub fn f32(&self, user: &UserValues) -> Option<f32> {
        self.read(user, number)
    }

    pub fn flag(&self, user: &UserValues) -> Option<bool> {
        self.read(user, flag)
    }

    pub fn vec3(&self, user: &UserValues) -> Option<[f32; 3]> {
        self.read(user, |v| vector(v, [0.0; 3]))
    }

    pub fn color(&self, user: &UserValues) -> Option<[f32; 3]> {
        self.read(user, color)
    }

    pub fn text(&self, user: &UserValues) -> Option<String> {
        self.read(user, text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn p(v: Value) -> Prop {
        Prop::parse(Some(v), Value::Null)
    }

    #[test]
    fn conditional_binding_follows_combo_value() {
        let a = p(json!({ "user": { "name": "background", "condition": "1" }, "value": true }));
        let b = p(json!({ "user": { "name": "background", "condition": "2" }, "value": false }));
        let mut u = UserValues::default();
        assert_eq!(a.flag(&u), Some(true), "unset setting keeps the written value");
        assert_eq!(b.flag(&u), Some(false));
        u.set("background", json!("1"));
        assert_eq!((a.resolve(&u), b.resolve(&u)), (json!(true), json!(false)));
        u.set("background", json!(2));
        assert_eq!((a.resolve(&u), b.resolve(&u)), (json!(false), json!(true)));
    }

    #[test]
    fn user_values_from_manifest_apply_preset_overrides() {
        let m = wf_library::Manifest::parse(
            r#"{ "type": "scene", /* c */ "file": "scene.json",
                 "general": { "properties": {
                    "schemecolor": { "type": "color", "value": "1 0 0", },
                    "speed": { "order": "10", "type": "slider", "value": 2, "min": "0.1" },
                    "night": { "type": "bool", "value": false } } },
                 "preset": { "speed": 4, "night": null } }"#,
        )
        .unwrap();
        let u = UserValues::from_manifest(&m);
        let speed = p(json!({ "user": "speed", "value": 1 }));
        let tint = p(json!({ "user": "schemecolor", "value": "0 0 1" }));
        let night = p(json!({ "user": "night", "value": true }));
        assert_eq!(speed.f32(&u), Some(4.0));
        assert_eq!(tint.color(&u), Some([1.0, 0.0, 0.0]));
        assert_eq!(night.flag(&u), Some(false));
        assert_eq!(speed.user_key(), Some("speed"));
    }

    #[test]
    fn literal_scripted_and_animated_shapes() {
        assert!(!p(json!(0.5)).is_dynamic());
        let s = p(json!({ "script": "export function update(v){return v}", "scriptproperties": { "k": 1 }, "value": true }));
        assert_eq!(s.script.as_ref().unwrap().settings["k"], json!(1));
        assert!(s.is_dynamic());
        let a = p(json!({ "animation": { "c0": [{ "frame": 0, "value": 1 }], "options": { "fps": 30, "length": 60, "mode": "loop" } }, "value": "1 1 1" }));
        assert!(a.animation.is_some());
        assert_eq!(a.vec3(&UserValues::default()), Some([1.0; 3]));
        // Plain objects without binding keys stay literal.
        assert_eq!(p(json!({ "width": 1 })).value, json!({ "width": 1 }));
        // A user value of the wrong type falls back to the written one.
        let mut u = UserValues::default();
        u.set("x", json!("not a number"));
        assert_eq!(p(json!({ "user": "x", "value": 3 })).f32(&u), Some(3.0));
    }
}
