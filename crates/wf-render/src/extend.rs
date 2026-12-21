//! Plug-in points for simulation crates that live outside the renderer.
//!
//! * Particles: the renderer runs `wf-particles` itself (children, sprite trails, ropes). An app
//!   can replace that with its own [`ParticleSimulator`], which turns a particle node into
//!   [`ParticleInstance`]s each frame, drawn as quads with the root system's material.
//! * Puppets / 3D models: a [`Poser`] fills a bone palette (row-major 4×3 per bone) for a model;
//!   without one, the built-in `wf-puppet` player animates them from the scene's animation layers.

/// One particle as the renderer draws it (48 bytes, instance stream).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ParticleInstance {
    /// Scene-space centre.
    pub position: [f32; 3],
    /// Quad edge length in scene units.
    pub size: f32,
    /// Rotation around the view axis, radians.
    pub rotation: f32,
    /// Sprite-sheet frame (fractional frames are floored).
    pub frame: f32,
    /// Sprite trails: (angle of travel in the view plane, length); zero length = plain sprite.
    pub stretch: [f32; 2],
    /// Straight RGBA.
    pub color: [f32; 4],
}

/// What the renderer knows about a particle node when asking for instances.
pub struct ParticleRequest<'a> {
    pub node_id: i64,
    pub node_name: &'a str,
    /// The preset path (`particles/x.json`) and its parsed JSON.
    pub preset: &'a str,
    pub definition: &'a serde_json::Value,
    /// Node transform (scene space) as a row-vector matrix, flattened row by row.
    pub transform: [f32; 16],
    pub time: f32,
    pub dt: f32,
    pub user: &'a wf_scene::UserValues,
    /// Audio spectrum (64 left then 64 right bins); the built-in simulation feeds it to
    /// `audioprocessing*` modules once the app has supplied audio.
    pub audio: &'a [f32; 128],
}

pub trait ParticleSimulator {
    /// Writes the live particles of one system into `out` (cleared by the caller).
    fn simulate(&mut self, request: &ParticleRequest, out: &mut Vec<ParticleInstance>);
}

/// A row-major 4×3 bone matrix (`float4x3`, what `g_Bones` holds).
pub type BoneMatrix = [f32; 12];

pub struct PoseRequest<'a> {
    pub node_id: i64,
    pub model: &'a wf_pkg::Model,
    pub time: f32,
    pub dt: f32,
}

pub trait Poser {
    /// Fills the palette (one entry per skeleton bone); leaving it empty means rest pose.
    fn pose(&mut self, request: &PoseRequest, palette: &mut Vec<BoneMatrix>);
}

pub const IDENTITY_BONE: BoneMatrix = [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0];
