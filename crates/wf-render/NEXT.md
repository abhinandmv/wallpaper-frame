# wf-render — left to do

Round 2 is finished except for the three items below. The crate is green:
- 21 unit/integration tests + 1 doctest pass (20 synthetic, the corpus test, 9 unit tests).
- Clippy passes with `-D warnings`.
- Corpus: 68/68 scenes render.

## Left to do
1. **Morph targets (`MORPHING`).**
   - The stock `genericimage4.vert` reads morph deltas from a buffer at `t15` (`MORPH_BUFFER_REGISTER`), driven by `g_MorphOffsets` and `g_MorphWeights`.
   - To do: upload `wf_pkg::mdl::Mesh::morph_targets` as a structured buffer, and feed `wf_puppet::Pose::morph_weights()` in.
   - Where: `src/renderer.rs`, `Skin::combos` and `Skin::evaluate`; the buffer is bound in `src/draw.rs::draw`.
   - Today morphing puppets draw without their blend shapes.
2. **Hardware video decode.**
   - `src/video.rs::VideoPlayer::open` decodes in software: the source reader's video processor outputs RGB32, which is uploaded with `UpdateSubresource`.
   - A faster path: an `IMFDXGIDeviceManager` on our device (`MF_SOURCE_READER_D3D_MANAGER`), NV12 output, and a small NV12 → RGB pass.
3. **Audio-reactive particle emitters.**
   - wf-particles has no audio input. Emitters with `audioprocessingmode` currently emit at their plain rate.
   - The hook already exists: `extend::ParticleRequest::audio` carries the spectrum to app simulators.
   - When wf-particles gains an audio setter, call it from `renderer.rs::step_particles` next to `set_cursor`.
