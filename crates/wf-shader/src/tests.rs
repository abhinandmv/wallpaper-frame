//! Translation-rule tests: every generated shader must compile with D3DCompile.

use super::*;

const VS: &str = "
uniform mat4 g_ModelViewProjectionMatrix;
attribute vec3 a_Position;
attribute vec2 a_TexCoord;
varying vec2 v_TexCoord;
void main() {
    vec4 pos = vec4(a_Position.xyz, 1.0);
    v_TexCoord = a_TexCoord.xy;
    gl_Position = mul(pos, g_ModelViewProjectionMatrix);
}
";

fn build_with(vs: &str, fs: &str, opts: &TranslateOptions) -> Translated {
    let t = translate(vs, fs, opts).unwrap_or_else(|e| panic!("translate failed: {e}"));
    if let Err(e) = compile(&t) {
        panic!("{e}\n--- vertex ---\n{}\n--- pixel ---\n{}", t.vertex_hlsl, t.pixel_hlsl);
    }
    t
}

fn build(fs: &str) -> Translated {
    build_with(VS, fs, &TranslateOptions::default())
}

#[test]
fn typical_pair_compiles_with_layout_and_linkage() {
    let fs = "
// [COMBO] {\"material\":\"sparkle_toggle\",\"combo\":\"SPARKLE\",\"default\":0}
uniform sampler2D g_Texture0; // {\"material\":\"canvas\",\"label\":\"Canvas\",\"default\":\"util/black\"}
uniform float g_Glow; // {\"material\":\"glow\",\"label\":\"Glow amount\",\"default\":0.75,\"range\":[0,3]}
uniform float g_Fade;
varying vec2 v_TexCoord;
void main() {
    vec4 px = texSample2D(g_Texture0, v_TexCoord);
    px.rgb = lerp(CAST3(saturate(g_Glow * 0.8)), px.rgb, smoothstep(0.2, 0.7, v_TexCoord.y));
    px.a = px.a * g_Fade;
#if SPARKLE
    px = vec4(0.9, 0.9, 1.0, 1.0);
#endif
    gl_FragColor = px;
}
";
    let t = build(fs);
    assert_eq!(t.vertex_constants.size, 64);
    assert_eq!(t.vertex_constants.fields[0].hlsl_type, "float4x4");
    let b = t.pixel_constants.field("g_Glow").unwrap();
    assert_eq!((b.offset, b.material.as_deref(), b.label.as_deref(), b.range), (0, Some("glow"), Some("Glow amount"), Some((0.0, 3.0))));
    assert_eq!(b.default, Some(serde_json::json!(0.75)));
    assert_eq!(t.pixel_constants.field("g_Fade").unwrap().offset, 4);
    assert_eq!(t.pixel_constants.size, 16);
    assert_eq!(t.textures.len(), 1);
    assert_eq!((t.textures[0].slot, t.textures[0].default.as_deref()), (0, Some("util/black")));
    assert_eq!(t.combos[0].name, "SPARKLE");
    assert_eq!(t.inputs.iter().map(|i| (i.semantic.as_str(), i.semantic_index)).collect::<Vec<_>>(), [("POSITION", 0), ("TEXCOORD", 0)]);
    assert!(t.pixel_hlsl.contains("g_Texture0.Sample(g_Texture0_wfs"));
    // identical varying structs in both stages
    let s = |h: &str| h[h.find("struct WfVaryings").unwrap()..].split("};").next().unwrap().to_owned();
    assert_eq!(s(&t.vertex_hlsl), s(&t.pixel_hlsl));
}

#[test]
fn glsl_builtins_map_to_hlsl() {
    let fs = "
uniform sampler2D g_Texture0;
varying vec2 v_TexCoord;
void main() {
    vec2 uv = fract(v_TexCoord * 3.0);
    vec3 a = mix(vec3(0.0), vec3(1.0), 0.5);
    float m = mod(-1.5, 1.0);
    vec2 mv = mod(uv, vec2(0.25));
    float ang = atan(uv.y, uv.x) + atan(uv.x);
    float r = inversesqrt(2.0) + dFdx(uv.x) + dFdy(uv.y) + fwidth(uv.x);
    bvec2 lt = lessThan(uv, vec2(0.5));
    vec4 c = texture2D(g_Texture0, uv) + texSample2DLod(g_Texture0, uv, 0.0) + texture(g_Texture0, uv);
    gl_FragColor = vec4(a * m + float(lt.x) + ang + r, c.a + mv.x);
}
";
    let t = build(fs);
    let p = &t.pixel_hlsl;
    assert!(p.contains("frac(") && p.contains("lerp(") && p.contains("rsqrt(") && p.contains("ddx(") && p.contains("atan2("));
    assert!(p.contains("float mod(float x, float y)") && p.contains("SampleLevel(g_Texture0_wfs"));
}

#[test]
fn constructors_splat_and_truncate() {
    let fs = "
varying vec2 v_TexCoord;
uniform mat4 g_Model;
void main() {
    vec4 big = vec4(v_TexCoord, 0.0, 1.0);
    vec3 t = vec3(big);
    vec4 s = vec4(0.5);
    ivec2 i = ivec2(3);
    mat3 m = mat3(g_Model);
    mat3 rows = mat3(vec3(1, 0, 0), vec3(0, 1, 0), t);
    gl_FragColor = vec4(mul(t, m) + mul(t, rows), s.x + float(i.x));
}
";
    let t = build(fs);
    assert!(t.pixel_hlsl.contains("((float4)(0.5))") && t.pixel_hlsl.contains("((float3)(big))") && t.pixel_hlsl.contains("((float3x3)(g_Model))"));
}

#[test]
fn reserved_hlsl_keywords_are_renamed() {
    let fs = "
uniform sampler2D g_Texture0;
varying vec2 v_TexCoord;
vec4 tint(vec4 input, float line) { return input * line; }
void main() {
    vec4 sample = texSample2D(g_Texture0, v_TexCoord);
    float point = 1.0; float texture = 0.5; vec2 half = vec2(0.5); float linear = 2.0;
    gl_FragColor = tint(sample, point + texture + half.x + linear);
}
";
    let t = build(fs);
    assert!(t.pixel_hlsl.contains("wf_sample") && t.pixel_hlsl.contains("wf_point"));
}

#[test]
fn pow_bool_arithmetic_and_integer_modulo() {
    let fs = "
uniform float g_Power;
varying vec2 v_TexCoord;
void main() {
    float d = v_TexCoord.x - 0.5;
    vec3 p = pow(vec3(d, -d, d), vec3(g_Power));
    float s = pow(d, 2.0);
    d += (d > 0.25) * 3.0;
    uint a = uint(v_TexCoord.x * 100.0);
    uint b = a % 7u;
    int c = int(v_TexCoord.y * 10.0) % 3;
    bool flag = d > 0.0;
    vec4 pick = flag ? vec4(1.0) : vec4(0.0);
    gl_FragColor = vec4(p + s + float(b) + float(c), pick.a);
}
";
    let t = build(fs);
    assert!(t.pixel_hlsl.contains("wf_pow("));
}

#[test]
fn uniform_arrays_and_audio_spectrum_use_16_byte_stride() {
    let fs = "
uniform float g_AudioSpectrum16Left[16];
uniform float g_AudioSpectrum16Right[16];
uniform float g_AudioSpectrum64Left[64];
uniform vec2 g_Pair;
uniform vec3 g_Tint;
uniform float g_After;
uniform mat4x3 g_Bones[2];
varying vec2 v_TexCoord;
float MixBands(float lo[16], float hi[16]) { return lo[5] * 0.5 + hi[10]; }
void main() {
    int bin = int(min(floor(v_TexCoord.y * 64.0), 63.0));
    float level = MixBands(g_AudioSpectrum16Left, g_AudioSpectrum16Right) + g_AudioSpectrum64Left[bin];
    vec3 skinned = mul(vec4(g_Tint, 1.0), g_Bones[1]);
    gl_FragColor = vec4(skinned * level + g_Pair.x, g_After);
}
";
    let t = build(fs);
    let c = &t.pixel_constants;
    let off = |n: &str| (c.field(n).unwrap().offset, c.field(n).unwrap().size);
    assert_eq!(off("g_AudioSpectrum16Left"), (0, 15 * 16 + 4));
    assert_eq!(off("g_AudioSpectrum16Right"), (256, 244));
    assert_eq!(off("g_AudioSpectrum64Left"), (512, 63 * 16 + 4));
    // a float2 packs into the tail of the array's last register
    assert_eq!(off("g_Pair"), (1524, 8));
    // a float3 can't straddle the register boundary
    assert_eq!(off("g_Tint"), (1536, 12));
    assert_eq!(off("g_After"), (1548, 4));
    // row_major float4x3: 4 registers per element, the last row 12 bytes
    assert_eq!(off("g_Bones"), (1552, 64 + 3 * 16 + 12));
    assert_eq!(c.size, 1680);
}

#[test]
fn sampler_aliases_params_and_engine_macros() {
    let fs = "
uniform sampler2D g_Texture0;
uniform sampler2D g_Texture1;
uniform sampler2D g_Cutout; // {\"default\":\"util/clear\",\"combo\":\"CUTOUT\"}
#define g_DetailSampler g_Texture1
varying vec2 v_TexCoord;
vec4 Boost(sampler2D src, vec2 at) { return texSample2D(src, at) * 1.5; }
vec4 Forward(DECLARE_SAMPLER2D_PARAMETER(s), vec2 at) { return Boost(s, at); }
void main() {
    vec4 base = texSample2D(g_Texture0, v_TexCoord);
    vec4 detail = texSample2D(g_DetailSampler, v_TexCoord);
    vec4 cut = Boost(g_Cutout, v_TexCoord) + Forward(MAKE_SAMPLER2D_ARGUMENT(g_Texture0), v_TexCoord);
    gl_FragColor = vec4(base.rgb + detail.rgb * cut.rgb, CASTF(CASTU(3.7)));
}
";
    let t = build(fs);
    let cut = t.textures.iter().find(|x| x.name == "g_Cutout").unwrap();
    assert_eq!((cut.slot, cut.combo.as_deref(), cut.default.as_deref()), (2, Some("CUTOUT"), Some("util/clear")));
    assert!(t.pixel_hlsl.contains("g_Texture1.Sample(g_Texture1_wfs"));
}

#[test]
fn workshop_hlsl_idioms() {
    let fs = "
uniform sampler2D g_Texture0;
uniform sampler2D g_Texture1;
uniform float g_Amount;
uniform float u_Softness;
varying vec2 v_TexCoord;
const mat3 Warmth = mat3(vec3(0.70, 0.25, 0.05), vec3(0.10, 0.80, 0.10), vec3(0.05, 0.20, 0.75));
const float SOFT = u_Softness * 0.25 + 0.1;
float ticks = 0.0;
vec3 Warm(vec3 c) { return saturate(mul(Warmth, c)); }
void main() {
    v_TexCoord.x -= 0.05;
    float lum = texSample2D(g_Texture1, v_TexCoord);
    float weight = lum;
    weight += (weight > 0.3) * 2.5;
    vec3 toned = mix(0.2, Warm(texSample2D(g_Texture0, v_TexCoord) * g_Amount), saturate(weight));
    float inside = step(v_TexCoord.y, 0.75);
    vec4 res = inside ? vec4(toned, 1.0) : vec4(0.1, 0.1, 0.1, 1.0);
    vec4 full = res;
    vec2 pair = full * 0.25;
    ticks += 2.0;
    gl_FragColor = vec4(res.rgb * SOFT + pair.y * ticks, res.a);
}
";
    build(fs);
}

#[test]
fn vertex_shader_samples_with_explicit_lod_and_system_values() {
    let vs = "
uniform mat4 g_ModelViewProjectionMatrix;
uniform sampler2D g_Texture5;
attribute vec4 a_PositionVec4;
attribute vec2 a_TexCoordC1;
attribute uvec4 a_BlendIndices;
varying vec2 v_TexCoord;
varying float v_Instance;
void main() {
    vec4 morph = texSample2D(g_Texture5, vec2(0.5, 0.5));
    v_Instance = CASTF(gl_InstanceID) + CASTF(gl_VertexID) + float(a_BlendIndices.x);
    v_TexCoord = a_TexCoordC1;
    gl_Position = mul(a_PositionVec4 + morph, g_ModelViewProjectionMatrix);
}
";
    let fs = "varying vec2 v_TexCoord; varying float v_Instance; void main() { gl_FragColor = vec4(v_TexCoord, v_Instance, 1.0); }";
    let t = build_with(vs, fs, &TranslateOptions::default());
    assert!(t.vertex_hlsl.contains("SampleLevel(g_Texture5_wfs"));
    assert!(t.vertex_hlsl.contains("SV_InstanceID") && t.vertex_hlsl.contains("SV_VertexID"));
    assert!(t.textures[0].in_vertex && !t.textures[0].in_pixel);
    let sem: Vec<_> = t.inputs.iter().map(|i| format!("{}{}", i.semantic, i.semantic_index)).collect();
    assert_eq!(sem, ["POSITION0", "TEXCOORD1", "BLENDINDICES0"]);
}

#[test]
fn comparison_3d_and_backbuffer_samplers() {
    let fs = "
uniform sampler2DComparison g_Texture6;
uniform sampler3D g_Texture1;
uniform sampler2DBackBuffer g_Texture0;
uniform vec4 g_Texture0Resolution;
varying vec2 v_TexCoord;
void main() {
    float s = texSample2DCompare(g_Texture6, v_TexCoord, 0.5).r;
    vec3 lut = texSample3D(g_Texture1, vec3(v_TexCoord, 0.5)).rgb;
    vec4 bb = texSample2DBackBuffer(g_Texture0, v_TexCoord, g_Texture0Resolution.xy);
    gl_FragColor = vec4(lut * s, bb.r);
}
";
    let t = build(fs);
    assert_eq!(t.textures.iter().map(|x| x.kind).collect::<Vec<_>>(), [TextureKind::Texture2D, TextureKind::Texture3D, TextureKind::Comparison]);
    assert!(t.pixel_hlsl.contains("SamplerComparisonState g_Texture6_wfs"));
}

#[test]
fn require_and_include_are_handled() {
    let dir = std::env::temp_dir().join(format!("wf-shader-req-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("palette.h"), "vec4 palette_dim(vec4 c) { return c * vec4(0.9, 0.8, 0.7, 1.0); }").unwrap();
    let fs = "
#include \"palette.h\"
#require LightingV1
varying vec2 v_TexCoord;
void main() { gl_FragColor = palette_dim(vec4(v_TexCoord.yx, 0.4, 1.0)); }
";
    let opts = TranslateOptions { include_dirs: vec![dir.clone()], ..Default::default() };
    let t = build_with(VS, fs, &opts);
    assert_eq!(t.requires, ["LightingV1"]);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn alpha_output_modes_wrap_early_returns() {
    let fs = "
varying vec2 v_TexCoord;
void main() {
    if (v_TexCoord.y > 0.97) { gl_FragColor = vec4(0.2, 0.4, 0.9, 0.0); return; }
    gl_FragColor = vec4(v_TexCoord.yx, 0.3, 0.6);
}
";
    for (mode, needle) in [(AlphaOutput::Premultiplied, "gl_FragColor.rgb *= gl_FragColor.a"), (AlphaOutput::MixToWhite, "lerp((float3)1.0")] {
        let t = build_with(VS, fs, &TranslateOptions { alpha_output: mode, ..Default::default() });
        let entry = &t.pixel_hlsl[t.pixel_hlsl.find("wf_ps_main").unwrap()..];
        assert!(entry.find("main();").unwrap() < entry.find(needle).unwrap(), "{entry}");
    }
}

#[test]
fn glsl3_in_out_globals() {
    let vs = "in vec3 a_Position; out vec2 v_Uv; void main() { v_Uv = a_Position.xy; gl_Position = vec4(a_Position, 1.0); }";
    let fs = "precision mediump float; in vec2 v_Uv; out vec4 fragColor; void main() { highp float x = v_Uv.x; fragColor = vec4(x); }";
    let t = build_with(vs, fs, &TranslateOptions::default());
    assert!(t.pixel_hlsl.contains("return fragColor;"));
}

#[test]
fn shader_cache_hits_after_miss_and_keys_on_combos() {
    let dir = std::env::temp_dir().join(format!("wf-shader-cache-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let cache = ShaderCache::new(&dir);
    let fs = "// [COMBO] {\"combo\":\"RED\",\"default\":0}\nvoid main() {\n#if RED\ngl_FragColor = vec4(1,0,0,1);\n#else\ngl_FragColor = vec4(0.0);\n#endif\n}";
    let opts = TranslateOptions::default();
    let first = cache.program(VS, fs, &opts).unwrap();
    assert!(!first.from_cache);
    let second = cache.program(VS, fs, &opts).unwrap();
    assert!(second.from_cache);
    assert_eq!(first.bytecode, second.bytecode);
    let mut red = opts.clone();
    red.combos.insert("RED".into(), 1);
    let third = cache.program(VS, fs, &red).unwrap();
    assert!(!third.from_cache);
    assert_ne!(ShaderCache::key(&first.translated), ShaderCache::key(&third.translated));
    // corrupt cache entries are ignored and rebuilt
    let path = dir.join(format!("{}.bin", ShaderCache::key(&first.translated)));
    std::fs::write(&path, b"junk").unwrap();
    assert!(!cache.program(VS, fs, &opts).unwrap().from_cache);
    assert!(ShaderCache::default_dir().ends_with("wallpaper-frame\\shader-cache"));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn compile_errors_carry_the_compiler_log() {
    let t = translate(VS, "void main() { gl_FragColor = undefined_thing; }", &TranslateOptions::default()).unwrap();
    match compile(&t) {
        Err(ShaderError::Compile { stage, log }) => assert!(stage == "pixel" && log.contains("undefined_thing"), "{log}"),
        other => panic!("expected compile error, got {other:?}"),
    }
}

#[test]
fn user_defined_helpers_win_and_macro_tokens_stay_separate() {
    let fs = "
#define DARK -1.3
varying vec2 v_TexCoord;
float mod(float x, float y) { return x - y * floor(x / y); }
mat3 inverse(mat3 m) { return m; }
float Shade(float a, float b) { return a * b; }
void main() {
    mat3 m = inverse(mat3(1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0));
    gl_FragColor = vec4(mod(v_TexCoord.x, 0.5), Shade(v_TexCoord.y, -DARK), m[0][0], 1.0);
}
";
    let t = build(fs);
    assert!(t.pixel_hlsl.contains("- -1.3"), "{}", t.pixel_hlsl);
}

#[test]
fn varying_arrays_are_padded_per_element() {
    let vs = "attribute vec3 a_Position; varying vec2 v_Taps[3]; varying float v_W;
void main() { for (int i = 0; i < 3; ++i) { v_Taps[i] = a_Position.xy * float(i); } v_W = 1.0; gl_Position = vec4(a_Position, 1.0); }";
    let fs = "varying vec2 v_Taps[3]; varying float v_W; void main() { gl_FragColor = vec4(v_Taps[0] + v_Taps[2].yx, v_Taps[1].x, v_W); }";
    let t = build_with(vs, fs, &TranslateOptions::default());
    assert!(t.pixel_hlsl.contains("float4 v_Taps[3] : TEXCOORD0") && t.pixel_hlsl.contains("v_W : TEXCOORD3"));
}

#[test]
fn require_lighting_v1_provides_our_lighting_library() {
    let fs = "
#require LightingV1
varying vec3 v_WorldPos;
void main() {
    vec3 n = vec3(0.0, 0.0, 1.0);
    vec3 a = PerformLighting_V1(v_WorldPos, vec3(1.0), n, n, CAST3(1.0), CAST3(0.04), 0.5, 0.0);
    vec3 b = PerformLighting_V1(v_WorldPos, v_WorldPos, 0.1, vec3(1.0), n, n, CAST3(1.0), CAST3(0.04), 0.5, 0.0);
    gl_FragColor = vec4(a + b, 1.0);
}
";
    let vs = "attribute vec3 a_Position; varying vec3 v_WorldPos; void main() { v_WorldPos = a_Position; gl_Position = vec4(a_Position, 1.0); }";
    let t = build_with(vs, fs, &TranslateOptions::default());
    assert_eq!(t.requires, ["LightingV1"]);
    assert_eq!(t.pixel_constants.field("g_WfLightColor").unwrap().array_len, Some(4));
}
