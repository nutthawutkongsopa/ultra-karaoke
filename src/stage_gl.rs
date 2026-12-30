//! The shared stage drawn by the graphics chip, on Android: `share::draw` would take most of a phone's processor, and
//! the video is a texture there already.

use eframe::glow::{self, HasContext};
use egui::{ClippedPrimitive, ColorImage, Pos2, epaint::Primitive};

const VERTEX: &str = "#version 300 es
precision highp float;
uniform vec2 size; uniform vec2 origin;
layout(location = 0) in vec2 pos; layout(location = 1) in vec2 tc; layout(location = 2) in vec4 color;
out vec2 at; out vec4 tint;
void main() { gl_Position = vec4(2.0 * (pos - origin) / size - 1.0, 0.0, 1.0); at = tc; tint = color; }"; // top row first
const FRAGMENT: &str = "#version 300 es
precision highp float;
uniform sampler2D tex; in vec2 at; in vec4 tint; out vec4 color;
void main() { color = tint * texture(tex, at); }";

pub struct Stage {
    size: [usize; 2],
    program: glow::Program,
    vao: glow::VertexArray,
    vertices: glow::Buffer,
    indices: glow::Buffer,
    fbo: glow::Framebuffer,
    /// Filled by the chip in turn: the one read is a picture old, so that nobody waits for it.
    out: [glow::Buffer; 2],
    drawn: usize,
}

impl Stage {
    /// For `new` and `draw` the window's GL context has to be current, as in a paint callback.
    pub fn new(gl: &glow::Context, size: [usize; 2]) -> Result<Self, String> {
        // SAFETY: as said above.
        unsafe {
            let program = gl.create_program()?;
            for (kind, text) in [(glow::VERTEX_SHADER, VERTEX), (glow::FRAGMENT_SHADER, FRAGMENT)] {
                let s = gl.create_shader(kind)?;
                gl.shader_source(s, text);
                gl.compile_shader(s);
                if !gl.get_shader_compile_status(s) {
                    return Err(gl.get_shader_info_log(s));
                }
                gl.attach_shader(program, s);
                gl.delete_shader(s); // with the program
            }
            gl.link_program(program);
            if !gl.get_program_link_status(program) {
                return Err(gl.get_program_info_log(program));
            }
            let (vao, vertices, indices) = (gl.create_vertex_array()?, gl.create_buffer()?, gl.create_buffer()?);
            gl.bind_vertex_array(Some(vao));
            gl.bind_buffer(glow::ARRAY_BUFFER, Some(vertices));
            gl.bind_buffer(glow::ELEMENT_ARRAY_BUFFER, Some(indices));
            let stride = size_of::<egui::epaint::Vertex>() as i32;
            for (i, n, kind, norm, at) in [(0, 2, glow::FLOAT, false, 0), (1, 2, glow::FLOAT, false, 8), (2, 4, glow::UNSIGNED_BYTE, true, 16)] {
                gl.enable_vertex_attrib_array(i);
                gl.vertex_attrib_pointer_f32(i, n, kind, norm, stride, at);
            }
            gl.bind_vertex_array(None);
            let (tex, fbo) = (gl.create_texture()?, gl.create_framebuffer()?);
            gl.bind_texture(glow::TEXTURE_2D, Some(tex));
            gl.tex_storage_2d(glow::TEXTURE_2D, 1, glow::RGBA8, size[0] as i32, size[1] as i32);
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(fbo));
            gl.framebuffer_texture_2d(glow::FRAMEBUFFER, glow::COLOR_ATTACHMENT0, glow::TEXTURE_2D, Some(tex), 0);
            gl.bind_framebuffer(glow::FRAMEBUFFER, None);
            let out = [gl.create_buffer()?, gl.create_buffer()?];
            for b in out {
                gl.bind_buffer(glow::PIXEL_PACK_BUFFER, Some(b));
                gl.buffer_data_size(glow::PIXEL_PACK_BUFFER, (size[0] * size[1] * 4) as i32, glow::STREAM_READ);
            }
            gl.bind_buffer(glow::PIXEL_PACK_BUFFER, None);
            Ok(Self { size, program, vao, vertices, indices, fbo, out, drawn: 0 })
        }
    }

    /// Draw a picture, and get the one before it.
    pub fn draw(&mut self, painter: &eframe::egui_glow::Painter, shapes: &[ClippedPrimitive], origin: Pos2) -> Option<ColorImage> {
        let gl = painter.gl();
        let [w, h] = self.size;
        // SAFETY: the context is current (see `new`); the slices are plain numbers in the layout set there.
        unsafe {
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(self.fbo));
            gl.viewport(0, 0, w as i32, h as i32);
            gl.disable(glow::SCISSOR_TEST);
            gl.clear_color(0.0, 0.0, 0.0, 1.0);
            gl.clear(glow::COLOR_BUFFER_BIT);
            gl.enable(glow::SCISSOR_TEST);
            gl.disable(glow::CULL_FACE);
            gl.enable(glow::BLEND);
            gl.blend_func(glow::ONE, glow::ONE_MINUS_SRC_ALPHA);
            gl.use_program(Some(self.program));
            gl.uniform_2_f32(gl.get_uniform_location(self.program, "size").as_ref(), w as f32, h as f32);
            gl.uniform_2_f32(gl.get_uniform_location(self.program, "origin").as_ref(), origin.x, origin.y);
            gl.active_texture(glow::TEXTURE0);
            gl.bind_vertex_array(Some(self.vao));
            gl.bind_buffer(glow::ARRAY_BUFFER, Some(self.vertices));
            for s in shapes {
                let Primitive::Mesh(m) = &s.primitive else { continue };
                let Some(tex) = painter.texture(m.texture_id) else { continue };
                let (a, b) = (s.clip_rect.min - origin, s.clip_rect.max - origin);
                let edge = |v: f32, to: usize| v.round().clamp(0.0, to as f32) as i32;
                let (x, y) = (edge(a.x, w), edge(a.y, h));
                gl.scissor(x, y, (edge(b.x, w) - x).max(0), (edge(b.y, h) - y).max(0));
                gl.bind_texture(glow::TEXTURE_2D, Some(tex));
                let bytes = |p: *const u8, len: usize| std::slice::from_raw_parts(p, len);
                gl.buffer_data_u8_slice(glow::ARRAY_BUFFER, bytes(m.vertices.as_ptr().cast(), size_of_val(&m.vertices[..])), glow::STREAM_DRAW);
                gl.buffer_data_u8_slice(glow::ELEMENT_ARRAY_BUFFER, bytes(m.indices.as_ptr().cast(), size_of_val(&m.indices[..])), glow::STREAM_DRAW);
                gl.draw_elements(glow::TRIANGLES, m.indices.len() as i32, glow::UNSIGNED_INT, 0);
            }
            gl.bind_vertex_array(None);
            gl.bind_buffer(glow::PIXEL_PACK_BUFFER, Some(self.out[self.drawn % 2]));
            gl.read_pixels(0, 0, w as i32, h as i32, glow::RGBA, glow::UNSIGNED_BYTE, glow::PixelPackData::BufferOffset(0));
            self.drawn += 1;
            let mut img = None;
            if self.drawn > 1 {
                gl.bind_buffer(glow::PIXEL_PACK_BUFFER, Some(self.out[self.drawn % 2]));
                let p = gl.map_buffer_range(glow::PIXEL_PACK_BUFFER, 0, (w * h * 4) as i32, glow::MAP_READ_BIT);
                if !p.is_null() {
                    img = Some(ColorImage::new([w, h], std::slice::from_raw_parts(p.cast::<egui::Color32>(), w * h).to_vec()));
                    gl.unmap_buffer(glow::PIXEL_PACK_BUFFER);
                }
            }
            gl.bind_buffer(glow::PIXEL_PACK_BUFFER, None);
            gl.bind_framebuffer(glow::FRAMEBUFFER, painter.intermediate_fbo());
            img
        }
    }
}
