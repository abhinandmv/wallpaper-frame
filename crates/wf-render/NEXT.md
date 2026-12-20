# wf-render — where round 2 stands

Round 1 is complete and green: `cargo test -p wf-render` passes (21 tests) and clippy reports no warnings. Corpus: 68/68 scenes load and render.

Round 2 has started only as research. **No code has changed yet.** Everything below is left to do.

## Facts gathered for round 2

### wf-particles (`crates\wf-particles\src\lib.rs`)
- Building a simulation: `Simulation::new(&ParticleSystem, &ParticleTuning, seed, quality, &mut |path| -> Option<ParticleSystem>)`.
  - Get the tuning from `wf_scene::ParticleNode::tuning(&user)`.
  - The closure loads child presets.
- Each frame:
  - Call `step(dt)`.
  - Read `instances()` (64-byte `Instance`: position, size, color, rotation[3] where z is the spin, frame, velocity, age).
  - Read `trail_points()` with `trail_stride()`.
  - `renderer()` returns one of `Sprite`, `SpriteTrail{length,min_length,max_length}`, `Rope{subdivision}` or `RopeTrail{length,segments}`.
  - `material()` gives the material path; `children()` and `children_mut()` give child systems, each with its own material.
- Other setters: `set_cursor(Some(particle-space point))`, `set_control_point`, `set_sprite_frames(n)`. Call these on children too.
- Coordinate space: positions are in the system's local space (node origin = 0). The renderer must apply the node's world matrix and scale the size by `scale.x`.
- Audio: **wf-particles has no audio input.** Leave a hook instead: add `audio: &[f32; 128]` to `extend::ParticleRequest`.

### wf-puppet (`crates\wf-puppet\src\lib.rs`, `rig.rs`)
- Calls: `Rig::new(&Model)`, `Pose::new(&rig)`, then `rig.evaluate(&[Layer], seconds, &mut pose)`.
  - `Layer::new(animation_id)` has the fields `rate`, `weight` (from PuppetLayer.blend), `additive`, `visible`.
- `pose.palette()` holds column-major `Mat4`s (translation in elements 12..14). To get our `BoneMatrix` (row-major 4×3 for `float4x3`), take elements `m[r*4 .. r*4+3]` for r = 0..4.
- Other outputs: `pose.bone_alpha()` and `pose.morph_weights()`.

## Left to do (with pointers)

1. **Built-in particles** (`src/renderer.rs`):
   - In `particle_drawable`, build a `wf_particles::Simulation`:
     - Seed: from the node id.
     - Quality: 0.5 for Low, 1.0 otherwise.
     - The child loader parses through `self.assets`.
   - Walk the tree of simulations. For each one, load its material: blending, texture, and the sprite frame count (from `texture.sprites.frames.len()`). Call `set_sprite_frames`, and keep a `Pass` per material path.
   - `prepare_particles`: step the simulation, set the cursor (canvas cursor through the inverse of the node's world matrix), and convert to `ParticleInstance` with the world transform applied. Upload one instance buffer per simulation and draw each with its own pass in `draw_drawable` (the `Content::Particles` arm).
   - Change `ParticleState` to hold a list of per-simulation buffers.
   - When an app installs a `ParticleSimulator`, it overrides the built-in one. Consider changing the trait to output batches per material: `extend.rs`.
   - **SpriteTrail:** use the `_pad` slots of `ParticleInstance` as `stretch = [angle, length]`, and handle it in `builtin::PARTICLE_VS`.
   - **Rope / RopeTrail:** build a dynamic triangle list of `Vertex`es (put the colour in `tangent`) and draw it with a new builtin rope shader.
2. **Puppets** (`renderer.rs`):
   - Add a built-in poser that stores `Rig` and `Pose` per drawable, built from `ImageLayer.puppet_layers` (Model nodes play no layers).
   - In `pass()`, add an `extra` combos path for skinned meshes: `SKINNING=1`, `BONECOUNT=n`, and `SKINNING_ALPHA` when any clip has `bone_alpha`. Rebuild the base `Pass`.
   - Upload `g_Bones` (already handled by `draw.rs::engine_value`) and `g_BonesAlpha`.
   - Morph combos: grep the stock shaders for `MORPH`.
   - Check how wf-shader translates `mat4x3`: it must become float4x3, rows 16 bytes apart.
   - Shading on 3047596375: check `g_LightsColorPremultiplied` and the ambient values, and the `NORMAL` input for mdl meshes (`mdl_mesh`).
3. **Video textures:**
   - `texture.rs::GpuTexture::load` currently uploads a grey 1×1 when `tex.is_video`.
   - Add a Media Foundation `IMFSourceReader` over an in-memory `IMFByteStream` (`MFCreateMFByteStreamOnStream` + `SHCreateMemStream`).
     - Output RGB32, or NV12 with hardware decode through `IMFDXGIDeviceManager`.
     - Loop at end of stream; update the texture each frame in `render_canvas`; honour `pause`.
   - Needs windows features `Win32_Media_MediaFoundation` and `Win32_UI_Shell`.
   - Affected scenes: 3339375188, 3832014292.
4. **Correctness gaps:**
   - **Effect blending:** `renderer.rs::effect` forces `Some(Blend::Opaque)` on every effect pass. Honour the material blend instead, and stop clearing the destination (`ClearRenderTargetView` in the effect step loop) when the blend is not Opaque.
   - **Layer composites:** `draw.rs::resolve` maps `_rt_imageLayerComposite_*` to the frame copy. Keep each layer's final composite per node id instead: give it back to the pool one frame later, and add a lookup map on `Frame`.
   - **Scripts and timelines:** `renderer.rs::evaluate` replaces everything with `layer_override` (all fields). Change it to apply only the fields that differ from the state registered for that layer (store the registered `LayerState` per node).
5. **Tests to add** in `tests/synthetic.rs`:
   - particles drawn by the real simulator;
   - a skinned puppet bending over time (hand-built `wf_pkg::Model`; see the `arm()` fixture in wf-puppet's tests);
   - a video texture changing frames (needs a tiny MP4, which is not available here — maybe generate one with an MF sink writer in the test);
   - effect blending;
   - composite isolation;
   - script and timeline coexisting.
6. Re-run the corpus with `WF_RENDER_DUMP=1` and re-check by eye 3047596375, 3339375188, 3832014292 and the particle-heavy scenes.
