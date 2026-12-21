//! Our own small shaders, written in the engine's dialect so they go through the same
//! translator, cache and constant-packing path as scene shaders.

pub const MVP_VS: &str = "
uniform mat4 g_ModelViewProjectionMatrix;
attribute vec3 a_Position;
attribute vec2 a_TexCoord;
varying vec2 v_TexCoord;
#if BLENDMODE
varying vec3 v_ScreenCoord;
#endif
void main() {
    gl_Position = mul(vec4(a_Position, 1.0), g_ModelViewProjectionMatrix);
    v_TexCoord = a_TexCoord;
#if BLENDMODE
    v_ScreenCoord = gl_Position.xyw;
    v_ScreenCoord.y = -v_ScreenCoord.y;
#endif
}
";

/// Texture × colour; with `BLENDMODE` it blends against the frame copy in slot 1.
pub const COMPOSE_FS: &str = "
// [COMBO] {\"combo\":\"BLENDMODE\",\"default\":0}
#if BLENDMODE
#include \"common_blending.h\"
uniform sampler2D g_Texture1;
varying vec3 v_ScreenCoord;
#endif
uniform sampler2D g_Texture0;
uniform vec4 g_Color4;
varying vec2 v_TexCoord;
void main() {
    vec4 c = texSample2D(g_Texture0, v_TexCoord) * g_Color4;
#if BLENDMODE
    vec2 sc = v_ScreenCoord.xy / v_ScreenCoord.z * vec2(0.5, 0.5) + 0.5;
    vec4 screen = texSample2D(g_Texture1, sc);
    c.rgb = ApplyBlending(BLENDMODE, screen.rgb, c.rgb, c.a);
    c.a = screen.a;
#endif
    gl_FragColor = c;
}
";

/// Keeps what is above a threshold (bloom input).
pub const BLOOM_EXTRACT_FS: &str = "
uniform sampler2D g_Texture0;
uniform float g_BloomThreshold;
varying vec2 v_TexCoord;
void main() {
    vec3 c = texSample2D(g_Texture0, v_TexCoord).rgb;
    float l = max(c.r, max(c.g, c.b));
    float k = saturate((l - g_BloomThreshold) / max(1.0 - g_BloomThreshold, 0.001));
    gl_FragColor = vec4(c * k, 1.0);
}
";

/// 9-tap separable Gaussian; `g_BlurStep` is one texel along the blur axis.
pub const BLUR_FS: &str = "
uniform sampler2D g_Texture0;
uniform vec2 g_BlurStep;
varying vec2 v_TexCoord;
void main() {
    vec3 c = texSample2D(g_Texture0, v_TexCoord).rgb * 0.227027;
    c += texSample2D(g_Texture0, v_TexCoord + g_BlurStep * 1.384615).rgb * 0.316216;
    c += texSample2D(g_Texture0, v_TexCoord - g_BlurStep * 1.384615).rgb * 0.316216;
    c += texSample2D(g_Texture0, v_TexCoord + g_BlurStep * 3.230769).rgb * 0.070270;
    c += texSample2D(g_Texture0, v_TexCoord - g_BlurStep * 3.230769).rgb * 0.070270;
    gl_FragColor = vec4(c, 1.0);
}
";

/// Adds the blurred highlights back, tinted and scaled (drawn with additive blending).
pub const BLOOM_ADD_FS: &str = "
uniform sampler2D g_Texture0;
uniform vec4 g_Color4;
varying vec2 v_TexCoord;
void main() {
    gl_FragColor = vec4(texSample2D(g_Texture0, v_TexCoord).rgb * g_Color4.rgb * g_Color4.a, 1.0);
}
";

/// Camera-facing particle quads from the instance stream (see `ParticleInstance`).
pub const PARTICLE_VS: &str = "
// [COMBO] {\"combo\":\"REFRACT\",\"default\":0}
uniform mat4 g_ViewProjectionMatrix;
uniform vec3 g_ViewRight;
uniform vec3 g_ViewUp;
uniform vec4 g_WfSheet;
attribute vec3 a_Position;
attribute vec2 a_TexCoord;
attribute vec4 a_TexCoordC5;
attribute vec4 a_TexCoordC6;
attribute vec4 a_TexCoordC7;
varying vec2 v_TexCoord;
varying vec4 v_Color;
#if REFRACT
uniform float g_RefractAmount; // {\"material\":\"ui_editor_properties_refract_amount\",\"default\":0.05}
varying vec3 v_ScreenCoord;
varying vec4 v_ScreenTangents;
#endif
void main() {
    // sprite trails stretch along their travel direction (z = angle, w = length)
    float stretched = step(0.000001, a_TexCoordC6.w);
    float ang = mix(a_TexCoordC6.x, a_TexCoordC6.z, stretched);
    vec2 q = a_Position.xy * vec2(mix(a_TexCoordC5.w, a_TexCoordC6.w, stretched), a_TexCoordC5.w);
    float s = sin(ang);
    float c = cos(ang);
    vec2 corner = vec2(q.x * c - q.y * s, q.x * s + q.y * c);
    vec3 p = a_TexCoordC5.xyz + g_ViewRight * corner.x + g_ViewUp * corner.y;
    gl_Position = mul(vec4(p, 1.0), g_ViewProjectionMatrix);
#if REFRACT
    v_ScreenCoord = vec3(gl_Position.x, -gl_Position.y, gl_Position.w);
    // the sprite's own right/up axes on screen, so the normal map bends along the rotated sprite
    v_ScreenTangents = vec4(c, -s, s, c) * g_RefractAmount;
#endif
    float cols = max(g_WfSheet.x, 1.0);
    float rows = max(g_WfSheet.y, 1.0);
    float f = floor(a_TexCoordC6.y);
    vec2 cell = vec2(f - cols * floor(f / cols), floor(f / cols));
    v_TexCoord = (a_TexCoord + cell) / vec2(cols, rows);
    v_Color = a_TexCoordC7;
}
";

pub const PARTICLE_FS: &str = "
// [COMBO] {\"combo\":\"REFRACT\",\"default\":0}
uniform sampler2D g_Texture0;
// x: two-channel texture (luminance, alpha); y: one-channel texture (alpha only);
// z: the refraction normal map is two-channel (x, y in red, green)
uniform vec3 g_WfTexFormat;
#if REFRACT
uniform sampler2D g_Texture1;
uniform sampler2D g_Texture2;
varying vec3 v_ScreenCoord;
varying vec4 v_ScreenTangents;
#endif
varying vec2 v_TexCoord;
varying vec4 v_Color;
void main() {
    vec4 t = texSample2D(g_Texture0, v_TexCoord);
    t = mix(t, t.rrrg, g_WfTexFormat.x);
    t = mix(t, vec4(1.0, 1.0, 1.0, t.r), g_WfTexFormat.y);
    gl_FragColor = t * v_Color;
#if REFRACT
    // refraction tints the particle with the frame behind it (slot 2), bent by the normal map (slot 1).
    // Four-channel normal maps keep x in alpha and the bend mask in red; two-channel ones x, y in red, green.
    vec4 n = texSample2D(g_Texture1, v_TexCoord);
    n = mix(n.agbr, n, g_WfTexFormat.z);
    vec2 bend = (v_ScreenTangents.xy * (n.x * 2.0 - 1.0) + v_ScreenTangents.zw * (n.y * 2.0 - 1.0)) * n.w * v_Color.a;
    vec2 sc = v_ScreenCoord.xy / v_ScreenCoord.z * 0.5 + 0.5;
    gl_FragColor.rgb *= texSample2D(g_Texture2, sc + bend).rgb;
#endif
}
";

/// Strips for rope and rope-trail particles; vertex colour rides in the tangent slot.
pub const ROPE_VS: &str = "
uniform mat4 g_ViewProjectionMatrix;
attribute vec3 a_Position;
attribute vec2 a_TexCoord;
attribute vec4 a_Tangent;
varying vec2 v_TexCoord;
varying vec4 v_Color;
void main() {
    gl_Position = mul(vec4(a_Position, 1.0), g_ViewProjectionMatrix);
    v_TexCoord = a_TexCoord;
    v_Color = a_Tangent;
}
";

/// Hardware-decoded video: NV12 luma (slot 0) and chroma (slot 1) planes to RGB.
/// `g_WfYuv.x` picks BT.601 over BT.709 coefficients, `g_WfYuv.y` full over studio range.
pub const NV12_FS: &str = "
uniform sampler2D g_Texture0;
uniform sampler2D g_Texture1;
uniform vec2 g_WfUvScale;
uniform vec2 g_WfYuv;
varying vec2 v_TexCoord;
void main() {
    vec2 uv = v_TexCoord * g_WfUvScale;
    float luma = texSample2D(g_Texture0, uv).r;
    vec2 c = texSample2D(g_Texture1, uv).rg - 0.5;
    float y = mix((luma - 0.0625) * 1.1644, luma, g_WfYuv.y);
    c *= mix(1.1384, 1.0, g_WfYuv.y);
    vec3 k709 = vec3(1.5748, 0.1873, 0.4681);
    vec3 k601 = vec3(1.4020, 0.3441, 0.7141);
    vec3 k = mix(k709, k601, g_WfYuv.x);
    float kb = mix(1.8556, 1.7720, g_WfYuv.x);
    vec3 rgb = vec3(y + k.x * c.y, y - k.y * c.x - k.z * c.y, y + kb * c.x);
    gl_FragColor = vec4(saturate(rgb), 1.0);
}
";
