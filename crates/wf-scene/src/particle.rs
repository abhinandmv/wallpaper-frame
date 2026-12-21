//! Particle system presets (`particles/*.json`).

use crate::coerce::{Fields, integer, number, vector};
use crate::{SceneError, root_object};
use serde_json::{Map, Value};

/// Where an emitter spawns particles.
#[derive(Debug, Clone, PartialEq)]
pub enum EmitterShape {
    Box,
    Sphere,
    Other(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Emitter {
    pub shape: EmitterShape,
    pub id: Option<i64>,
    /// Particles per second.
    pub rate: f32,
    pub origin: [f32; 3],
    pub directions: [f32; 3],
    pub distance_min: [f32; 3],
    pub distance_max: [f32; 3],
    /// Every other field as written.
    pub params: Map<String, Value>,
}

/// An initializer, operator or renderer: a name plus free-form parameters.
#[derive(Debug, Clone, PartialEq)]
pub struct Module {
    pub name: String,
    pub id: Option<i64>,
    pub params: Map<String, Value>,
}

impl Module {
    pub fn f32(&self, key: &str) -> Option<f32> {
        self.params.get(key).and_then(number)
    }

    pub fn vec3(&self, key: &str) -> Option<[f32; 3]> {
        self.params.get(key).and_then(|v| vector(v, [0.0; 3]))
    }

    /// A colour written on the 0..255 scale, returned in 0..1.
    pub fn color255(&self, key: &str) -> Option<[f32; 3]> {
        self.vec3(key).map(|c| c.map(|x| x / 255.0))
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ControlPoint {
    pub id: i64,
    pub flags: i64,
    pub offset: [f32; 3],
}

/// A nested particle system spawned by this one.
#[derive(Debug, Clone, PartialEq)]
pub struct ChildSystem {
    /// Path of the child preset.
    pub path: String,
    pub id: Option<i64>,
    /// `static`, `eventfollow`, `eventspawn`, `eventdeath`...
    pub kind: Option<String>,
    pub max_count: Option<u32>,
    pub origin: [f32; 3],
    pub scale: [f32; 3],
    pub angles: [f32; 3],
    pub probability: f32,
    pub control_point_start: i64,
    pub extra: Map<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct ParticleSystem {
    pub material: Option<String>,
    pub max_count: u32,
    pub start_time: f32,
    pub flags: i64,
    pub animation_mode: Option<String>,
    pub sequence_multiplier: f32,
    pub emitters: Vec<Emitter>,
    pub initializers: Vec<Module>,
    pub operators: Vec<Module>,
    pub renderers: Vec<Module>,
    pub control_points: Vec<ControlPoint>,
    pub children: Vec<ChildSystem>,
    pub extra: Map<String, Value>,
}

fn module(v: Value) -> Option<Module> {
    let mut f = Fields::of(v)?;
    Some(Module {
        name: f.text("name").unwrap_or_default(),
        id: f.int("id"),
        params: f.rest(),
    })
}

fn emitter(v: Value) -> Option<Emitter> {
    let mut f = Fields::of(v)?;
    let name = f.text("name").unwrap_or_default();
    Some(Emitter {
        shape: match name.as_str() {
            "boxrandom" => EmitterShape::Box,
            "sphererandom" => EmitterShape::Sphere,
            _ => EmitterShape::Other(name),
        },
        id: f.int("id"),
        rate: f.f32("rate").unwrap_or(5.0),
        origin: f.vec("origin", [0.0; 3]).unwrap_or([0.0; 3]),
        // emitters are flat unless they spread along z
        directions: f.vec("directions", [1.0, 1.0, 0.0]).unwrap_or([1.0, 1.0, 0.0]),
        distance_min: f.vec("distancemin", [0.0; 3]).unwrap_or([0.0; 3]),
        distance_max: f.vec("distancemax", [0.0; 3]).unwrap_or([256.0; 3]),
        params: f.rest(),
    })
}

fn child(v: Value) -> Option<ChildSystem> {
    let mut f = Fields::of(v)?;
    Some(ChildSystem {
        path: f.text("name")?,
        id: f.int("id"),
        kind: f.text("type"),
        max_count: f.int("maxcount").map(|n| n.max(0) as u32),
        origin: f.vec("origin", [0.0; 3]).unwrap_or([0.0; 3]),
        scale: f.vec("scale", [1.0; 3]).unwrap_or([1.0; 3]),
        angles: f.vec("angles", [0.0; 3]).unwrap_or([0.0; 3]),
        probability: f.f32("probability").unwrap_or(1.0),
        control_point_start: f.int("controlpointstartindex").unwrap_or(0),
        extra: f.rest(),
    })
}

impl ParticleSystem {
    pub fn parse(text_in: &str) -> Result<ParticleSystem, SceneError> {
        let mut f = Fields(root_object(text_in)?);
        let modules = |f: &mut Fields, key: &str| -> Vec<Module> {
            f.list(key).into_iter().filter_map(module).collect()
        };
        Ok(ParticleSystem {
            material: f.text("material"),
            max_count: f.int("maxcount").map_or(100, |n| n.max(0) as u32),
            start_time: f.f32("starttime").unwrap_or(0.0),
            flags: f.int("flags").unwrap_or(0),
            animation_mode: f.text("animationmode"),
            sequence_multiplier: f.f32("sequencemultiplier").unwrap_or(1.0),
            emitters: f.list("emitter").into_iter().filter_map(emitter).collect(),
            initializers: modules(&mut f, "initializer"),
            operators: modules(&mut f, "operator"),
            renderers: modules(&mut f, "renderer"),
            control_points: f
                .list("controlpoint")
                .into_iter()
                .filter_map(|c| {
                    let m = c.as_object()?;
                    Some(ControlPoint {
                        id: m.get("id").and_then(integer)?,
                        flags: m.get("flags").and_then(integer).unwrap_or(0),
                        offset: m.get("offset").and_then(|o| vector(o, [0.0; 3])).unwrap_or([0.0; 3]),
                    })
                })
                .collect(),
            children: f.list("children").into_iter().filter_map(child).collect(),
            extra: f.rest(),
        })
    }

    /// Initializer by name, e.g. `colorrandom`.
    pub fn initializer(&self, name: &str) -> Option<&Module> {
        self.initializers.iter().find(|m| m.name == name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rain_preset_with_sphere_emitter_and_trail_renderer() {
        let p = ParticleSystem::parse(
            r#"{
            "material": "materials/drizzle.json",
            "maxcount": "300", "starttime": 1.5,
            "emitter": [{ "name": "sphererandom", "origin": [10, 900, 0], "directions": "0.5 1 0",
                          "distancemax": 640, "rate": "75", "sizeclamp": 2 }],
            "initializer": [
                { "name": "lifetimerandom", "min": 1.2, "max": 2 },
                { "name": "colorrandom", "min": "51 102 204", "max": "200 220 255" }
            ],
            "operator": [{ "name": "movement", "gravity": "0 -350 0", "drag": 0.1 }],
            "renderer": [{ "name": "spritetrail", "length": 0.02, "maxlength": 40 }]
        }"#,
        )
        .unwrap();
        assert_eq!((p.max_count, p.start_time), (300, 1.5));
        assert_eq!(p.material.as_deref(), Some("materials/drizzle.json"));
        let e = &p.emitters[0];
        assert_eq!(e.shape, EmitterShape::Sphere);
        assert_eq!(e.rate, 75.0);
        assert_eq!(e.distance_max, [640.0; 3]);
        assert_eq!(e.distance_min, [0.0; 3]);
        assert_eq!(e.origin, [10.0, 900.0, 0.0]);
        assert!(e.params.contains_key("sizeclamp"));
        let c = p.initializer("colorrandom").unwrap().color255("min").unwrap();
        assert!((c[0] - 0.2).abs() < 1e-6 && (c[1] - 0.4).abs() < 1e-6 && (c[2] - 0.8).abs() < 1e-6);
        assert_eq!(p.initializer("lifetimerandom").unwrap().f32("max"), Some(2.0));
        assert_eq!(p.operators[0].vec3("gravity"), Some([0.0, -350.0, 0.0]));
        assert_eq!(p.renderers[0].name, "spritetrail");
    }

    #[test]
    fn leaves_preset_with_box_emitter_children_and_control_points() {
        let p = ParticleSystem::parse(
            r#"{
            "children": [{ "id": 5, "name": "particles/sparkchild.json", "type": "eventfollow", "maxcount": "20" }],
            "controlpoint": [{ "flags": 0, "id": 0, "offset": "0 0 0" }, { "flags": 1, "id": 1, "offset": "5 6 0" }],
            "emitter": [{ "directions": "1 0.1 0", "distancemax": "512 256 0", "id": 6, "name": "boxrandom", "rate": 10 }],
            "initializer": [{ "id": 2, "max": 5, "min": 3, "name": "lifetimerandom" }],
            "operator": null,
            "renderer": [{ "id": 1, "name": "rope" }],
            "material": "materials/presets/leaf.json", "maxcount": 40, "starttime": 3,
            "animationmode": "randomframe", "sequencemultiplier": 2, "brandnew": 1
        }"#,
        )
        .unwrap();
        assert_eq!(p.emitters[0].shape, EmitterShape::Box);
        assert_eq!(p.emitters[0].distance_max, [512.0, 256.0, 0.0]);
        assert_eq!(p.children[0].path, "particles/sparkchild.json");
        assert_eq!(p.children[0].kind.as_deref(), Some("eventfollow"));
        assert_eq!(p.children[0].max_count, Some(20));
        assert_eq!(p.control_points[1].offset, [5.0, 6.0, 0.0]);
        assert!(p.operators.is_empty());
        assert_eq!(p.start_time, 3.0);
        assert_eq!(p.animation_mode.as_deref(), Some("randomframe"));
        assert!(p.extra.contains_key("brandnew"));
    }
}
