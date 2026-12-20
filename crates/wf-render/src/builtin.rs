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
void main() {
    float s = sin(a_TexCoordC6.x);
    float c = cos(a_TexCoordC6.x);
    vec2 corner = vec2(a_Position.x * c - a_Position.y * s, a_Position.x * s + a_Position.y * c) * a_TexCoordC5.w;
    vec3 p = a_TexCoordC5.xyz + g_ViewRight * corner.x + g_ViewUp * corner.y;
    gl_Position = mul(vec4(p, 1.0), g_ViewProjectionMatrix);
    float cols = max(g_WfSheet.x, 1.0);
    float rows = max(g_WfSheet.y, 1.0);
    float f = floor(a_TexCoordC6.y);
    vec2 cell = vec2(f - cols * floor(f / cols), floor(f / cols));
    v_TexCoord = (a_TexCoord + cell) / vec2(cols, rows);
    v_Color = a_TexCoordC7;
}
";

pub const PARTICLE_FS: &str = "
uniform sampler2D g_Texture0;
uniform float g_WfAlphaOnly;
varying vec2 v_TexCoord;
varying vec4 v_Color;
void main() {
    vec4 t = texSample2D(g_Texture0, v_TexCoord);
    t = mix(t, vec4(1.0, 1.0, 1.0, t.r), g_WfAlphaOnly);
    gl_FragColor = t * v_Color;
}
";
