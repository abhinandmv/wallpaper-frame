//! `model3.json` loading ([`Model`]) and per-frame animation state ([`ModelState`]).

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::layers::{breath, Blinker, Expression, ExpressionMixer, Gaze, Pose};
use crate::moc::{self, Moc};
use crate::motion::{Motion, MotionPlayer, Priority};
use crate::physics::Physics;
use crate::rig::{evaluate, point_in_mesh, Snapshot};
use crate::Error;

#[derive(Deserialize, Default)]
#[serde(rename_all = "PascalCase", default)]
struct ModelJson {
    file_references: FileRefs,
    groups: Vec<GroupJson>,
    hit_areas: Vec<HitAreaJson>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "PascalCase", default)]
struct FileRefs {
    moc: String,
    textures: Vec<String>,
    physics: Option<String>,
    pose: Option<String>,
    expressions: Vec<NamedFile>,
    motions: BTreeMap<String, Vec<MotionRef>>,
    user_data: Option<String>,
    display_info: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "PascalCase", default)]
struct NamedFile {
    name: String,
    file: String,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "PascalCase", default)]
struct MotionRef {
    file: String,
    fade_in_time: Option<f32>,
    fade_out_time: Option<f32>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "PascalCase", default)]
struct GroupJson {
    name: String,
    ids: Vec<String>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "PascalCase", default)]
struct HitAreaJson {
    id: String,
    name: String,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "PascalCase", default)]
struct UserDataJson {
    user_data: Vec<UserDataEntry>,
}

/// A `userdata3.json` entry (free text attached to an art mesh).
#[derive(Deserialize, Default, Clone, Debug, PartialEq)]
#[serde(rename_all = "PascalCase", default)]
pub struct UserDataEntry {
    pub target: String,
    pub id: String,
    pub value: String,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "PascalCase", default)]
struct DisplayInfoJson {
    parameters: Vec<DisplayName>,
    parts: Vec<DisplayName>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "PascalCase", default)]
struct DisplayName {
    id: String,
    name: String,
}

/// A clickable region: `mesh` is an art mesh index.
#[derive(Clone, Debug, PartialEq)]
pub struct HitArea {
    pub name: String,
    pub mesh: usize,
}

/// Everything loaded from a model folder; immutable and GPU-independent.
#[derive(Debug)]
pub struct Model {
    pub moc: Moc,
    /// Decoded textures (premultiplied BGRA8), indexed by art mesh texture number.
    pub textures: Vec<wf_images::Image>,
    /// Motion groups: name â†’ indices into `motions`.
    pub motion_groups: BTreeMap<String, Vec<usize>>,
    pub motions: Vec<Motion>,
    pub expressions: Vec<Expression>,
    pub physics: Option<Physics>,
    pub pose: Option<Pose>,
    /// Parameter indices of the `EyeBlink` group.
    pub eye_blink: Vec<usize>,
    /// Parameter indices of the `LipSync` group.
    pub lip_sync: Vec<usize>,
    pub hit_areas: Vec<HitArea>,
    pub user_data: Vec<UserDataEntry>,
    /// Friendly names from `cdi3.json`, keyed by parameter/part id.
    pub display_names: HashMap<String, String>,
    /// Optional files that could not be loaded (the model still works).
    pub warnings: Vec<String>,
    param_ids: HashMap<String, usize>,
    part_ids: HashMap<String, usize>,
}

fn read(path: &Path) -> Result<Vec<u8>, Error> {
    std::fs::read(path).map_err(|source| Error::Io { path: path.to_owned(), source })
}

fn read_text(path: &Path) -> Result<String, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    // Some exporters write a UTF-8 BOM.
    let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&bytes);
    String::from_utf8(bytes.to_vec()).map_err(|e| format!("{}: {e}", path.display()))
}

impl Model {
    /// Loads a model from its `.model3.json`. The moc and textures are
    /// required; every other referenced file is optional and failures are
    /// recorded in [`Model::warnings`].
    pub fn load(model3: impl AsRef<Path>) -> Result<Model, Error> {
        let model3 = model3.as_ref();
        let dir = model3.parent().unwrap_or(Path::new("."));
        let text = read_text(model3).map_err(|_| Error::Io {
            path: model3.to_owned(),
            source: std::io::Error::new(std::io::ErrorKind::InvalidData, "unreadable model3.json"),
        })?;
        let json: ModelJson = serde_json::from_str(&text)
            .map_err(|source| Error::Json { path: model3.to_owned(), source })?;
        let refs = json.file_references;
        if refs.moc.is_empty() {
            return Err(Error::Moc(moc::MocError("model3.json has no Moc file".into())));
        }
        let moc = moc::parse(&read(&dir.join(&refs.moc))?).map_err(Error::Moc)?;
        let textures = refs
            .textures
            .iter()
            .map(|t| wf_images::load(dir.join(t)).map_err(Error::Texture))
            .collect::<Result<Vec<_>, _>>()?;
        let mut model = Model::from_parts(moc, textures);
        let mut warnings = Vec::new();
        let mut warn = |what: &str, p: &PathBuf, e: String| warnings.push(format!("{what} {}: {e}", p.display()));
        let mut motions = Vec::new();
        let mut groups = BTreeMap::new();
        for (group, list) in refs.motions {
            let mut idx = Vec::new();
            for m in list {
                let p = dir.join(&m.file);
                match read_text(&p).and_then(|t| Motion::from_json(&t, m.fade_in_time, m.fade_out_time)) {
                    Ok(motion) => {
                        idx.push(motions.len());
                        motions.push(motion);
                    }
                    Err(e) => warn("motion", &p, e),
                }
            }
            groups.insert(group, idx);
        }
        let mut expressions = Vec::new();
        for e in refs.expressions {
            let p = dir.join(&e.file);
            match read_text(&p).and_then(|t| Expression::from_json(&e.name, &t)) {
                Ok(x) => expressions.push(x),
                Err(err) => warn("expression", &p, err),
            }
        }
        let mut physics = None;
        if let Some(f) = refs.physics.filter(|f| !f.is_empty()) {
            let p = dir.join(f);
            match read_text(&p).and_then(|t| Physics::from_json(&t, |id| model.param_ids.get(id).copied())) {
                Ok(x) => physics = Some(x),
                Err(e) => warn("physics", &p, e),
            }
        }
        let mut pose = None;
        if let Some(f) = refs.pose.filter(|f| !f.is_empty()) {
            let p = dir.join(f);
            match read_text(&p).and_then(|t| Pose::from_json(&t, |id| model.part_ids.get(id).copied())) {
                Ok(x) => pose = Some(x),
                Err(e) => warn("pose", &p, e),
            }
        }
        if let Some(f) = refs.user_data.filter(|f| !f.is_empty()) {
            let p = dir.join(f);
            match read_text(&p).and_then(|t| serde_json::from_str::<UserDataJson>(&t).map_err(|e| e.to_string())) {
                Ok(u) => model.user_data = u.user_data,
                Err(e) => warn("user data", &p, e),
            }
        }
        if let Some(f) = refs.display_info.filter(|f| !f.is_empty()) {
            let p = dir.join(f);
            match read_text(&p).and_then(|t| serde_json::from_str::<DisplayInfoJson>(&t).map_err(|e| e.to_string())) {
                Ok(d) => {
                    model.display_names = d.parameters.into_iter().chain(d.parts).map(|n| (n.id, n.name)).collect()
                }
                Err(e) => warn("display info", &p, e),
            }
        }
        let ids = |name: &str| -> Vec<usize> {
            json.groups
                .iter()
                .filter(|g| g.name == name)
                .flat_map(|g| g.ids.iter().filter_map(|id| model.param_ids.get(id).copied()))
                .collect()
        };
        model.eye_blink = ids("EyeBlink");
        model.lip_sync = ids("LipSync");
        model.hit_areas = json
            .hit_areas
            .iter()
            .filter_map(|h| {
                let mesh = model.moc.meshes.iter().position(|m| m.id == h.id)?;
                Some(HitArea { name: if h.name.is_empty() { h.id.clone() } else { h.name.clone() }, mesh })
            })
            .collect();
        model.warnings = warnings;
        model.motions = motions;
        model.motion_groups = groups;
        model.expressions = expressions;
        model.physics = physics;
        model.pose = pose;
        Ok(model)
    }

    /// Wraps an already parsed moc and textures with no extras.
    pub fn from_parts(moc: Moc, textures: Vec<wf_images::Image>) -> Model {
        let param_ids = moc.parameters.iter().enumerate().map(|(i, p)| (p.id.clone(), i)).collect();
        let part_ids = moc.parts.iter().enumerate().map(|(i, p)| (p.id.clone(), i)).collect();
        Model {
            moc,
            textures,
            motion_groups: BTreeMap::new(),
            motions: Vec::new(),
            expressions: Vec::new(),
            physics: None,
            pose: None,
            eye_blink: Vec::new(),
            lip_sync: Vec::new(),
            hit_areas: Vec::new(),
            user_data: Vec::new(),
            display_names: HashMap::new(),
            warnings: Vec::new(),
            param_ids,
            part_ids,
        }
    }

    /// Parameter index by id.
    pub fn parameter(&self, id: &str) -> Option<usize> {
        self.param_ids.get(id).copied()
    }

    /// Part index by id.
    pub fn part(&self, id: &str) -> Option<usize> {
        self.part_ids.get(id).copied()
    }

    /// Motion group by case-insensitive name.
    pub fn group(&self, name: &str) -> Option<&[usize]> {
        self.motion_groups.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_slice())
    }
}

/// Per-frame input from the host.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Input {
    /// Where the model should look, `[-1,1]Â²` with +y up; `None` relaxes to centre.
    pub look_at: Option<[f32; 2]>,
    /// A click in model units (see [`crate::view::unproject`]).
    pub click: Option<[f32; 2]>,
}

/// Which automatic behaviours run.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Behaviour {
    pub blink: bool,
    pub breath: bool,
    pub idle_motions: bool,
    pub physics: bool,
    pub tracking: bool,
}

impl Default for Behaviour {
    fn default() -> Self {
        Behaviour { blink: true, breath: true, idle_motions: true, physics: true, tracking: true }
    }
}

/// Mutable animation state of one model instance.
pub struct ModelState<'m> {
    pub model: &'m Model,
    pub behaviour: Behaviour,
    /// Parameter values after the last update.
    pub params: Vec<f32>,
    /// Pose-driven part opacities.
    pub part_opacity: Vec<f32>,
    /// Model-wide opacity (driven by `Model/Opacity` curves).
    pub opacity: f32,
    /// Result of the last update.
    pub snapshot: Snapshot,
    base: Vec<f32>,
    switches: Vec<f32>,
    player: MotionPlayer,
    exprs: ExpressionMixer,
    physics: Option<Physics>,
    blinker: Blinker,
    gaze: Gaze,
    clock: f32,
    rng: u32,
}

impl<'m> ModelState<'m> {
    pub fn new(model: &'m Model) -> ModelState<'m> {
        let params: Vec<f32> = model.moc.parameters.iter().map(|p| p.default).collect();
        let np = model.moc.parts.len();
        let switches = model.pose.as_ref().map_or(vec![1.0; np], |p| p.initial_switches(np));
        let snapshot = evaluate(&model.moc, &params, &switches);
        ModelState {
            model,
            behaviour: Behaviour::default(),
            base: params.clone(),
            params,
            part_opacity: switches.clone(),
            opacity: 1.0,
            snapshot,
            switches,
            player: MotionPlayer::default(),
            exprs: ExpressionMixer::default(),
            physics: model.physics.clone(),
            blinker: Blinker::new(0x9E37_79B9),
            gaze: Gaze::default(),
            clock: 0.0,
            rng: 0x2545_F491,
        }
    }

    fn pick(&mut self, n: usize) -> usize {
        self.rng ^= self.rng << 13;
        self.rng ^= self.rng >> 17;
        self.rng ^= self.rng << 5;
        self.rng as usize % n.max(1)
    }

    /// Starts a random motion from `group`. Returns false if the group is
    /// missing/empty or a higher-priority motion is playing.
    pub fn play_group(&mut self, group: &str, priority: Priority) -> bool {
        let Some(list) = self.model.group(group).filter(|l| !l.is_empty()) else { return false };
        let m = list[self.pick(list.len())];
        self.player.start(m, priority)
    }

    /// Fades to the named expression (`None` clears). False if unknown.
    pub fn set_expression(&mut self, name: Option<&str>) -> bool {
        match name {
            None => {
                self.exprs.set(None);
                true
            }
            Some(n) => match self.model.expressions.iter().position(|e| e.name.eq_ignore_ascii_case(n)) {
                Some(i) => {
                    self.exprs.set(Some(i));
                    true
                }
                None => false,
            },
        }
    }

    /// Name of the hit area under `point` (model units), topmost first.
    pub fn hit_test(&self, point: [f32; 2]) -> Option<&'m str> {
        let model = self.model;
        let mut hits: Vec<&HitArea> = model
            .hit_areas
            .iter()
            .filter(|h| {
                self.snapshot.opacity.get(h.mesh).is_some_and(|&a| a > 0.0)
                    && point_in_mesh(&self.snapshot.positions[h.mesh], &model.moc.meshes[h.mesh].indices, point)
            })
            .collect();
        let rank = |m: usize| self.snapshot.order.iter().position(|&o| o == m).unwrap_or(0);
        hits.sort_by_key(|h| std::cmp::Reverse(rank(h.mesh)));
        hits.first().map(|h| h.name.as_str())
    }

    /// Advances the model by `dt` seconds. Returns the hit area name when
    /// `input.click` landed on one; that also starts the `Tap<Name>` (or
    /// `Tap`) motion group.
    pub fn update(&mut self, dt: f32, input: &Input) -> Option<&'m str> {
        let dt = if dt.is_finite() { dt.clamp(0.0, 0.5) } else { 0.0 };
        let model = self.model;
        let defs = &model.moc.parameters;
        self.clock += dt;

        // Motion layer, continuing from last frame's motion result.
        self.params.clone_from(&self.base);
        if self.behaviour.idle_motions && self.player.is_idle() {
            self.play_group("Idle", Priority::Idle);
        }
        let ch = self.player.update(dt, &model.motions, |id| model.parameter(id), &mut self.params);
        for (id, v) in &ch.part_switches {
            if let Some(p) = model.part(id) {
                self.switches[p] = *v;
            }
        }
        self.base.clone_from(&self.params);

        // Procedural layers.
        let eyes = ch.eye_blink.or(self.behaviour.blink.then(|| self.blinker.update(dt)));
        if let Some(e) = eyes {
            for &p in &model.eye_blink {
                self.params[p] *= e;
            }
        }
        if let Some(v) = ch.lip_sync {
            for &p in &model.lip_sync {
                self.params[p] = v;
            }
        }
        self.exprs.update(dt, &model.expressions, |id| model.parameter(id), &mut self.params);
        let mut add = |id: &str, v: f32| {
            if let Some(p) = model.parameter(id) {
                self.params[p] += v;
            }
        };
        if self.behaviour.tracking {
            self.gaze.update(input.look_at.unwrap_or([0.0; 2]), dt);
            for (id, v) in self.gaze.offsets() {
                add(id, v);
            }
        }
        if self.behaviour.breath {
            let (sway, b) = breath(self.clock);
            for (id, v) in sway {
                add(id, v);
            }
            if let Some(p) = model.parameter("ParamBreath") {
                self.params[p] = b;
            }
        }
        for (v, d) in self.params.iter_mut().zip(defs) {
            *v = if d.repeat && d.max > d.min {
                d.min + (*v - d.min).rem_euclid(d.max - d.min)
            } else {
                v.clamp(d.min, d.max)
            };
        }
        if let (true, Some(ph)) = (self.behaviour.physics, &mut self.physics) {
            ph.update(dt, defs, &mut self.params);
        }
        if let Some(pose) = &model.pose {
            pose.update(dt, &self.switches, &mut self.part_opacity);
        }
        self.opacity = ch.opacity.unwrap_or(1.0).clamp(0.0, 1.0);
        self.snapshot = evaluate(&model.moc, &self.params, &self.part_opacity);

        let hit = self.hit_test(input.click?)?;
        let squashed: String = hit.chars().filter(|c| *c != '_').collect();
        if !self.play_group(&format!("Tap{squashed}"), Priority::Normal) {
            self.play_group("Tap", Priority::Normal);
        }
        Some(hit)
    }
}
