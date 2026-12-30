//! The soft edge around Habbo's 720 x 540 pictures in a stage as large as the browser window (Habbo fork).
//!
//! The hotel view and the public rooms are pictures with straight sides. Where the stage goes on past them, its border
//! pixels are carried outward, shifted a little along the border so they don't show as streaks, and thin out into the black
//! of the stage in an ordered dither: only colours that are in the picture, no blending. The picture itself isn't touched,
//! and it is done anew every frame, so it follows what moves at the edge.
//!
//! The movie says where: a sprite whose member is called `fluid_edge` is not drawn; its rectangle is the picture, and its
//! place in the draw order decides what belongs to the picture (everything drawn before it) and what lies on top (windows).
//! Its blend is how far the edge reaches, in movie pixels.

use wasm_bindgen::JsValue;
use web_sys::{WebGl2RenderingContext as Gl, WebGlProgram, WebGlTexture, WebGlUniformLocation};

use super::context::WebGL2Context;
use crate::player::geometry::IntRect;

pub const MEMBER: &str = "fluid_edge";
/// A dither dot's side in movie pixels.
const DOT: f64 = 1.0;

const VERTEX: &str = r#"#version 300 es
void main() {
    vec2 p = vec2(float((gl_VertexID << 1) & 2), float(gl_VertexID & 2));
    gl_Position = vec4(p * 2.0 - 1.0, 0.0, 1.0);
}
"#;

const FRAGMENT: &str = r#"#version 300 es
precision highp float;
precision highp int;
uniform sampler2D u_frame;
uniform ivec4 u_box;   // left, top, right, bottom; from the top left corner
uniform int u_height;
uniform float u_reach;
uniform int u_dot;     // a dither dot's side
out vec4 color;

vec3 at(int x, int y) { return texelFetch(u_frame, ivec2(x, u_height - 1 - y), 0).rgb; }
bool dark(vec3 c) { return max(c.r, max(c.g, c.b)) < 0.08; }

float bayer(ivec2 c) {
    int v = 0;
    for (int i = 0; i < 2; i++) {
        int x = (c.x >> i) & 1, y = (c.y >> i) & 1;
        v |= ((x ^ y) << (3 - 2 * i)) | (y << (2 - 2 * i));
    }
    return (float(v) + 0.5) / 16.0;
}

// Back into the picture where a shift goes past its corner.
ivec2 inside(ivec2 p) {
    ivec2 lo = u_box.xy, hi = u_box.zw - 1;
    p = ivec2(p.x < lo.x ? 2 * lo.x - p.x : p.x, p.y < lo.y ? 2 * lo.y - p.y : p.y);
    return ivec2(p.x > hi.x ? 2 * hi.x - p.x : p.x, p.y > hi.y ? 2 * hi.y - p.y : p.y);
}

// The colour of the picture's border pixel `edge`; `in_` is the way into the picture. Pictures are drawn with black outlines:
// where one runs along the border the colour behind it counts.
vec3 border(ivec2 edge, ivec2 in_) {
    ivec2 side = ivec2(in_.y, in_.x) * 2 * u_dot;
    vec3 c = at(edge.x, edge.y);
    ivec2 a = inside(edge - side), b = inside(edge + side);
    if (!dark(c) || !dark(at(a.x, a.y)) || !dark(at(b.x, b.y))) return c;
    for (int i = 1; i < 5; i++) {
        ivec2 p = edge + in_ * i * u_dot;
        vec3 behind = at(p.x, p.y);
        if (!dark(behind)) return behind;
    }
    return c;
}

// A number from 0 to 1 for each dot, the same in every frame.
float noise(ivec2 c) {
    uint v = uint(c.x) * 374761393u + uint(c.y) * 668265263u;
    v = (v ^ (v >> 13)) * 1274126177u;
    return float((v ^ (v >> 16)) & 65535u) / 65536.0;
}

void main() {
    ivec2 p = ivec2(int(gl_FragCoord.x), u_height - 1 - int(gl_FragCoord.y));
    if (p.x >= u_box.x && p.x < u_box.z && p.y >= u_box.y && p.y < u_box.w) discard;
    ivec2 cell = ivec2(floor(vec2(p - u_box.xy) / float(u_dot)));
    ivec2 q = cell * u_dot + u_box.xy;
    ivec2 d = max(max(u_box.xy - q, q + u_dot - u_box.zw), ivec2(0));
    float r = length(vec2(d));
    color = vec4(0.0, 0.0, 0.0, 1.0);
    if (r > u_reach || bayer(cell & 3) <= (r - float(u_dot)) / u_reach) return;
    // Which border pixel: the nearest, shifted along the border by chance, more the further out, so nothing shows as a streak.
    bool side = d.x >= d.y;
    float far = float(max(d.x, d.y)) / float(u_dot);
    int shift = int(round((noise(cell) * 2.0 - 1.0) * (2.0 + 0.3 * far))) * u_dot;
    ivec2 edge = inside(clamp(q, u_box.xy, u_box.zw - 1) + (side ? ivec2(0, shift) : ivec2(shift, 0)));
    color.rgb = border(edge, side ? ivec2(q.x < u_box.x ? 1 : -1, 0) : ivec2(0, q.y < u_box.y ? 1 : -1));
}
"#;

pub struct SoftEdge {
    program: WebGlProgram,
    frame: WebGlTexture,
    u_box: Option<WebGlUniformLocation>,
    u_height: Option<WebGlUniformLocation>,
    u_reach: Option<WebGlUniformLocation>,
    u_dot: Option<WebGlUniformLocation>,
}

impl SoftEdge {
    pub fn new(context: &WebGL2Context) -> Result<Self, JsValue> {
        let gl = context.gl();
        let vertex = context.compile_shader(Gl::VERTEX_SHADER, VERTEX)?;
        let fragment = context.compile_shader(Gl::FRAGMENT_SHADER, FRAGMENT)?;
        let program = context.link_program(&vertex, &fragment)?;
        gl.delete_shader(Some(&vertex));
        gl.delete_shader(Some(&fragment));
        let frame = gl.create_texture().ok_or_else(|| JsValue::from_str("Failed to create texture"))?;
        let at = |name: &str| gl.get_uniform_location(&program, name);
        let (u_box, u_height, u_reach, u_dot) = (at("u_box"), at("u_height"), at("u_reach"), at("u_dot"));
        Ok(Self { program, frame, u_box, u_height, u_reach, u_dot })
    }

    /// `picture` in canvas pixels, `reach` in movie pixels, `zoom` canvas pixels per movie pixel. A vertex array is bound (its buffers aren't read);
    /// the caller resets the shader manager afterwards.
    pub fn draw(&self, gl: &Gl, canvas: (u32, u32), picture: &IntRect, reach: f64, zoom: f64) {
        let (w, h) = (canvas.0 as i32, canvas.1 as i32);
        let (l, t) = (picture.left.max(0), picture.top.max(0));
        let (r, b) = (picture.right.min(w), picture.bottom.min(h));
        if (l == 0 && t == 0 && r == w && b == h) || r - l < 4 || b - t < 4 {
            return;
        }
        gl.active_texture(Gl::TEXTURE0);
        gl.bind_texture(Gl::TEXTURE_2D, Some(&self.frame));
        for (name, value) in [
            (Gl::TEXTURE_MIN_FILTER, Gl::NEAREST),
            (Gl::TEXTURE_MAG_FILTER, Gl::NEAREST),
            (Gl::TEXTURE_WRAP_S, Gl::CLAMP_TO_EDGE),
            (Gl::TEXTURE_WRAP_T, Gl::CLAMP_TO_EDGE),
        ] {
            gl.tex_parameteri(Gl::TEXTURE_2D, name, value as i32);
        }
        gl.bind_framebuffer(Gl::READ_FRAMEBUFFER, None);
        gl.copy_tex_image_2d(Gl::TEXTURE_2D, 0, Gl::RGBA, 0, 0, w, h, 0);
        gl.use_program(Some(&self.program));
        gl.uniform4i(self.u_box.as_ref(), l, t, r, b);
        gl.uniform1i(self.u_height.as_ref(), h);
        gl.uniform1f(self.u_reach.as_ref(), (reach * zoom) as f32);
        gl.uniform1i(self.u_dot.as_ref(), ((DOT * zoom).round() as i32).max(1));
        gl.disable(Gl::BLEND);
        gl.draw_arrays(Gl::TRIANGLES, 0, 3);
        gl.enable(Gl::BLEND);
        gl.bind_texture(Gl::TEXTURE_2D, None);
    }
}
