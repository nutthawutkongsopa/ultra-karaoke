//! Backgrounds that the graphics chip draws by itself, without a browser. All but the forest are the pages of
//! `assets/backgrounds` once more, drawn in units of 1/720 of the stage's height, as wide as it is.

use crate::forest::{DISC, Forest, GLOW, Random, light, logo, mix, shade, sprites};
use crate::module::{Module, is_module};
use crate::spectrum::Levels;
use egui::epaint::{Vertex, WHITE_UV};
use egui::{Color32, ColorImage, Mesh, Painter, Pos2, Rect, Shape, TextureHandle, TextureId, pos2, vec2};
use std::f32::consts::{PI, TAU};
use std::path::Path;

/// What `bg_path` says for each, and its name.
pub const ALL: [(&str, &str); 5] = [
    (":moonlit-forest", "ป่าแสงจันทร์"),
    (":visualizer", "แท่งเสียง"),
    (":fireflies", "หิ่งห้อย"),
    (":neon-grid", "ตารางนีออน"),
    (":plasma", "พลาสมา"),
];

/// The name of the scene that `bg_path` asks for, if it does.
pub fn name(bg_path: &str) -> Option<&'static str> {
    ALL.iter().find(|s| s.0 == bg_path).map(|s| s.1)
}

/// Whether it moves with the music; the others go their own way.
#[allow(dead_code)] // only the video export asks
pub fn hears(bg_path: &str) -> bool {
    matches!(bg_path, ":moonlit-forest" | ":visualizer") || is_module(Path::new(bg_path))
}

const H: f32 = 720.0;
/// Bars of one channel.
const N: usize = 64;

pub struct Scene {
    kind: Kind,
    sprites: Option<TextureHandle>,
    logo: Option<(TextureHandle, Rect)>,
    bare: bool,
    start: Option<f64>,
    last: f64,
}

enum Kind {
    Forest(Box<Forest>),
    Bars { level: Levels, bass: f32, hue: f32, dust: Vec<Dust> },
    Fireflies { hills: [f32; 3], flies: Vec<Fly> },
    Neon,
    Plasma { hue: f32, from: f32 },
    /// From a file, or why not.
    File(Result<Box<Module>, String>),
}

struct Dust {
    way: f32,
    /// 0 in the middle, 1 outside.
    far: f32,
    speed: f32,
    size: f32,
}

struct Fly {
    /// `x` is of 1.
    at: Pos2,
    size: f32,
    speed: [f32; 2],
    phase: [f32; 2],
}

/// 0xrrggbb
fn rgb(c: u32) -> [f32; 3] {
    [16, 8, 0].map(|s| (c >> s & 255) as f32)
}

/// The color `c`, covering `a` of what is behind it.
fn cover(c: [f32; 3], a: f32) -> Color32 {
    let a = a.clamp(0.0, 1.0);
    let [r, g, b] = c.map(|v| (v * a).round() as u8);
    Color32::from_rgba_premultiplied(r, g, b, (a * 255.0).round() as u8)
}

/// As in CSS; `h` in degrees, the others of 1.
fn hsl(h: f32, s: f32, l: f32) -> [f32; 3] {
    [0.0, 8.0, 4.0].map(|n| {
        let k = (n + h / 30.0).rem_euclid(12.0);
        255.0 * (l - s * l.min(1.0 - l) * (k - 3.0).min(9.0 - k).clamp(-1.0, 1.0))
    })
}

/// Good to 0.001, and several at once where the compiler can.
fn quick_sin(x: f32) -> f32 {
    let x = x / TAU;
    let x = x - (x + 0.5 + if x < -0.5 { -1.0 } else { 0.0 }) as i32 as f32;
    let y = x * (8.0 - 16.0 * x.abs());
    y * (0.775 + 0.225 * y.abs())
}

/// What is being drawn, from the back to the front.
struct Canvas<'a> {
    painter: &'a Painter,
    rect: Rect,
    unit: f32,
    /// Half a pixel of the screen, over which edges fade.
    soft: f32,
    mesh: Mesh,
}

impl Canvas<'_> {
    fn width(&self) -> f32 {
        self.rect.width() / self.unit
    }

    fn to(&self, p: Pos2) -> Pos2 {
        self.rect.min + p.to_vec2() * self.unit
    }

    fn flush(&mut self) {
        let id = self.mesh.texture_id;
        self.painter.add(Shape::mesh(std::mem::replace(&mut self.mesh, Mesh::with_texture(id))));
    }

    fn using(&mut self, id: TextureId) {
        if self.mesh.texture_id != id {
            self.flush();
            self.mesh.texture_id = id;
        }
    }

    fn vertex(&mut self, p: Pos2, color: Color32) {
        let pos = self.to(p);
        self.mesh.vertices.push(Vertex { pos, uv: WHITE_UV, color });
    }

    /// Triangles between rows of `n` vertices each, the first of which is `first`.
    fn join(&mut self, first: u32, n: u32, rows: u32) {
        for i in (1..rows).flat_map(|r| (1..n).map(move |x| first + r * n + x)) {
            self.mesh.add_triangle(i - n - 1, i - n, i - 1);
            self.mesh.add_triangle(i - n, i - 1, i);
        }
    }

    /// A shape from cuts through it, whose both ends fade over a pixel.
    fn cuts(&mut self, cuts: impl IntoIterator<Item = (Pos2, Pos2, Color32)>) {
        self.using(TextureId::default());
        let first = self.mesh.vertices.len() as u32;
        for (a, b, color) in cuts {
            let edge = (b - a).normalized() * self.soft;
            let inside = edge * ((b - a).length() / 2.0 / self.soft).min(1.0);
            for (p, c) in [(a - edge, Color32::TRANSPARENT), (a + inside, color), (b - inside, color), (b + edge, Color32::TRANSPARENT)] {
                self.vertex(p, c);
            }
        }
        self.join(first, 4, (self.mesh.vertices.len() as u32 - first) / 4);
    }

    /// The whole width, in colors from the top down.
    fn sky(&mut self, rows: &[(f32, [f32; 3])]) {
        self.using(TextureId::default());
        let (first, w) = (self.mesh.vertices.len() as u32, self.width());
        for &(y, c) in rows {
            self.vertex(pos2(0.0, y), cover(c, 1.0));
            self.vertex(pos2(w, y), cover(c, 1.0));
        }
        self.join(first, 2, rows.len() as u32);
    }

    /// Light around `c`: even up to `from`, gone at `to`.
    fn halo(&mut self, c: Pos2, from: f32, to: f32, color: Color32) {
        self.using(TextureId::default());
        let first = self.mesh.vertices.len() as u32;
        const SIDES: u32 = 64;
        for (r, color) in [(0.0, color), (from, color), (to, Color32::TRANSPARENT)] {
            for i in 0..=SIDES {
                let (sin, cos) = (i as f32 / SIDES as f32 * TAU).sin_cos();
                self.vertex(c + vec2(cos, sin) * r, color);
            }
        }
        self.join(first, SIDES + 1, 3);
    }

    fn sprite(&mut self, id: TextureId, uv: Rect, c: Pos2, r: f32, color: Color32) {
        self.using(id);
        let at = Rect::from_center_size(self.to(c), vec2(r, r) * 2.0 * self.unit);
        self.mesh.add_rect_with_uv(at, uv, color);
    }
}

impl Scene {
    /// `bg_path`: one of `ALL`, or a file. `news`: there is something to draw now. An unknown `bg_path` is the forest.
    pub fn new(bg_path: &str, news: impl FnOnce() + Send + 'static) -> Self {
        let mut r = Random::new();
        let kind = match bg_path {
            ":visualizer" => Kind::Bars {
                level: [0.0; 128],
                bass: 0.0,
                hue: r.any(0.0, 360.0),
                dust: (0..90).map(|_| Dust { way: r.any(0.0, TAU), far: r.any(0.0, 1.0), speed: r.any(0.03, 0.1), size: r.any(1.0, 4.0) }).collect(),
            },
            ":fireflies" => Kind::Fireflies {
                hills: std::array::from_fn(|_| r.any(0.0, 9.0)),
                flies: (0..70)
                    .map(|_| Fly { at: pos2(r.any(0.0, 1.0), r.any(H * 0.1, H)), size: r.any(3.0, 9.0), speed: [r.any(0.1, 0.4), r.any(0.1, 0.4)], phase: [r.any(0.0, 7.0), r.any(0.0, 7.0)] })
                    .collect(),
            },
            ":neon-grid" => Kind::Neon,
            ":plasma" => Kind::Plasma { hue: r.any(0.0, TAU), from: r.any(0.0, 100.0) },
            file if is_module(Path::new(file)) => Kind::File(Module::open(Path::new(file), r.any(1.0, 1e6) as u32).map(Box::new)),
            _ => Kind::Forest(Box::new(Forest::new(news))),
        };
        Scene { kind, sprites: None, logo: None, bare: false, start: None, last: 0.0 }
    }

    /// Without the logo: a video has its own, over every background.
    #[allow(dead_code)] // only the video export asks
    pub fn bare(mut self) -> Self {
        self.bare = true;
        if let Kind::Forest(f) = &mut self.kind {
            f.bare = true;
        }
        self
    }

    /// Why there will never be anything to draw.
    pub fn failure(&self) -> Option<&str> {
        match &self.kind {
            Kind::File(Err(e)) => Some(e),
            _ => None,
        }
    }

    /// Whether there is something to draw. `texture` makes one.
    pub fn ready(&mut self, mut texture: impl FnMut(&str, ColorImage) -> TextureHandle) -> bool {
        if let Kind::Forest(f) = &mut self.kind {
            return f.ready(texture);
        }
        if let Kind::File(m) = &self.kind {
            return m.is_ok();
        }
        if self.logo.is_none() {
            let (img, at) = logo();
            self.logo = Some((texture("logo", img), at));
            self.sprites = Some(texture("lights", sprites()));
        }
        true
    }

    pub fn draw(&mut self, painter: &Painter, rect: Rect, heard: &Levels, now: f64) {
        if let Kind::Forest(f) = &mut self.kind {
            return f.draw(painter, rect, heard, now);
        }
        if let Kind::File(file) = &mut self.kind {
            let Ok(m) = file else { return };
            if rect.width() < 1.0 || rect.height() < 1.0 {
                return;
            }
            let dt = ((now - self.last) as f32).clamp(0.0, 0.1);
            self.last = now;
            let t = (now - *self.start.get_or_insert(now)) as f32;
            match m.draw(rect, painter.pixels_per_point(), heard, t, dt) {
                Ok(mesh) => _ = painter.with_clip_rect(painter.clip_rect().intersect(rect)).add(Shape::mesh(mesh)),
                Err(e) => *file = Err(e),
            }
            return;
        }
        let (Some(lights), Some((logo, at))) = (&self.sprites, &self.logo) else { return };
        if rect.width() < 1.0 || rect.height() < 1.0 {
            return;
        }
        // 0 when drawn once more for another screen
        let dt = ((now - self.last) as f32).clamp(0.0, 0.1);
        self.last = now;
        let t = (now - *self.start.get_or_insert(now)) as f32;
        let (lights, unit) = (lights.id(), rect.height() / H);
        let painter = painter.with_clip_rect(painter.clip_rect().intersect(rect));
        let mut c = Canvas { painter: &painter, rect, unit, soft: 0.5 / painter.pixels_per_point() / unit, mesh: Mesh::default() };
        match &mut self.kind {
            Kind::Forest(_) | Kind::File(_) => {}
            Kind::Bars { level, bass, hue, dust } => {
                hear(level, bass, heard, dt);
                bars(&mut c, lights, level, *bass, *hue + t * 4.0, dust, dt);
            }
            Kind::Fireflies { hills, flies } => fireflies(&mut c, lights, hills, flies, t),
            Kind::Neon => neon(&mut c, t),
            Kind::Plasma { hue, from } => plasma(&mut c, *from + t, *hue),
        }
        c.flush();
        if !self.bare {
            let k = rect.height() / 1080.0;
            let at = Rect::from_min_size(rect.min + at.min.to_vec2() * k, at.size() * k);
            painter.image(logo.id(), at, Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0)), Color32::WHITE);
        }
        shade(&painter, rect);
    }
}

/// Quick to rise, slower to fall.
fn hear(level: &mut Levels, bass: &mut f32, heard: &Levels, dt: f32) {
    let ease = |k: f32| 1.0 - (1.0 - k).powf(dt * 30.0);
    for (l, want) in level.iter_mut().zip(heard) {
        let want = want.min(1.2);
        *l += (want - *l) * ease(if want > *l { 0.7 } else { 0.35 });
    }
    let low: f32 = (0..8).map(|i| (level[i] + level[N + i]) / 16.0).sum();
    *bass += (low - *bass) * ease(0.35);
}

fn bars(c: &mut Canvas, lights: TextureId, level: &Levels, bass: f32, hue: f32, dust: &mut [Dust], dt: f32) {
    let (w, floor) = (c.width(), H * 0.54);
    let middle = pos2(w / 2.0, floor);
    c.sky(&[(0.0, rgb(0x05030f)), (H, rgb(0x05030f))]);
    c.halo(middle, 0.0, H * (0.5 + bass * 0.6), cover(hsl(hue, 0.9, 0.45), 0.15 + bass * 0.55));
    // dust flies out of the middle, faster with the bass
    for p in dust {
        p.far = (p.far + p.speed * dt * (1.0 + bass * 6.0)) % 1.0;
        let at = middle + vec2(p.way.cos(), p.way.sin()) * p.far * w * 0.6;
        c.sprite(lights, DISC, at, p.size * (0.5 + p.far) * 1.1, light([255.0; 3], p.far * 0.6));
    }
    // left channel to the left, right to the right, bass in the middle
    let gap = w / (2 * N) as f32;
    for (i, l) in level.iter().enumerate() {
        let k = (i % N) as f32;
        let x = middle.x + if i < N { -1.0 } else { 1.0 } * (k + 0.5) * gap;
        let (h, hue) = (4.0 + l * H * 0.36, hue + k * 2.2);
        let mut bar = |top: f32, bottom: f32, color| c.cuts([top, bottom].map(|y| (pos2(x - gap * 0.36, y), pos2(x + gap * 0.36, y), color)));
        bar(floor - h, floor, cover(hsl(hue, 0.95, 0.62), 1.0));
        // faint below, where the words are
        bar(floor + 4.0, floor + 4.0 + h * 0.6, cover(hsl(hue, 0.9, 0.5), 0.18));
    }
}

fn fireflies(c: &mut Canvas, lights: TextureId, hills: &[f32; 3], flies: &[Fly], t: f32) {
    let w = c.width();
    c.sky(&[(0.0, rgb(0x07122e)), (H * 0.7, rgb(0x14505a)), (H, rgb(0x0a2a30))]);
    for (s, (y, color)) in hills.iter().zip([(0.62, 0x0a2a30), (0.74, 0x07202a), (0.86, 0x04141b)]) {
        let color = cover(rgb(color), 1.0);
        c.cuts((0..=(w / 20.0).ceil() as u32).map(|i| {
            let x = i as f32 * 20.0;
            (pos2(x, H * y + 40.0 * (x / 260.0 + s).sin() + 18.0 * (x / 90.0 + s * 2.0).sin()), pos2(x, H + 2.0), color)
        }));
    }
    for f in flies {
        let ([a, b], [p, q]) = (f.speed, f.phase);
        let at = pos2(f.at.x * w + 120.0 * (t * a + p).sin(), f.at.y + 80.0 * (t * b + q).sin());
        let on = (t * (a + b) * 3.0 + p).sin().max(0.0).powi(2);
        c.sprite(lights, GLOW, at, f.size * 7.0, light([175.0, 225.0, 85.0], on * 0.55));
        c.sprite(lights, GLOW, at, f.size * 2.2, light([230.0, 255.0, 140.0], on * 0.7));
    }
}

/// A retro sun over a floor that rolls towards the viewer.
fn neon(c: &mut Canvas, t: f32) {
    const VH: f32 = H / 100.0;
    let (w, x) = (c.width(), c.width() / 2.0);
    let (night, pink) = (rgb(0x0b0524), rgb(0xff4f8b));
    c.sky(&[(0.0, night), (45.0 * VH, rgb(0x3a0b5e)), (60.0 * VH, pink)]);
    c.halo(pos2(x, 36.0 * VH), 17.7 * VH, 49.5 * VH, cover(pink, 0.8 * (0.575 - 0.225 * (PI * t / 5.0).cos())));
    // the sun, cut by stripes
    let (r, top) = (22.0 * VH, 14.0 * VH);
    for (from, to) in [(0.0, 0.55), (0.58, 0.68), (0.72, 0.81), (0.86, 1.0)] {
        let (from, to) = (from * 2.0 * r, to * 2.0 * r);
        let round = (0..=64).map(|i| r - r * (PI * i as f32 / 64.0).cos()).filter(|y| (from + 0.01..to - 0.01).contains(y));
        c.cuts(std::iter::once(from).chain(round).chain([to]).map(|y| {
            let half = (r * r - (y - r) * (y - r)).max(0.0).sqrt();
            let color = mix(rgb(0xffd76a), rgb(0xff5e8a), (y / (1.5 * r)).min(1.0));
            (pos2(x - half, top + y), pos2(x + half, top + y), cover(color, 1.0))
        }));
    }
    // the floor, seen from 40 vh away and leaning back by 72 degrees
    let horizon = 60.0 * VH;
    c.sky(&[(horizon, night), (H, night)]);
    let (sin, cos) = 72f32.to_radians().sin_cos();
    // where a point of the floor is, both in vh, and how large things are there
    let seen = |y: f32| {
        let k = 1.0 / (1.0 - y * sin / 40.0);
        (horizon + y * cos * k * VH, k)
    };
    // the line of the floor that is at the lower edge of the picture
    let near = 40.0 / (cos + sin);
    let many = (w / VH / 24.0) as i32 + 1;
    for i in -many..=many {
        c.cuts([0.0, near].map(|y| {
            let (down, k) = seen(y);
            let at = |side: f32| pos2(x + (i as f32 * 12.0 + side) * k * VH, down);
            (at(-0.2), at(0.2), cover(rgb(0xff3fd0), 1.0))
        }));
    }
    for i in 0..4 {
        let y = (i as f32 + t / 2.0 % 1.0) * 12.0 - 12.0;
        let (from, to) = (y.max(0.0), (y + 0.5).min(near));
        if from < to {
            let (a, b) = (seen(from).0, seen(to).0);
            c.cuts([0.0, w].map(|x| (pos2(x, a), pos2(x, b), cover(rgb(0x29e0ff), 1.0))));
        }
    }
}

/// Slow silk folds.
fn plasma(c: &mut Canvas, t: f32, hue: f32) {
    const ROWS: usize = 60;
    let (w, step) = (c.width(), H / ROWS as f32);
    let n = (w / step).ceil() as usize + 1;
    let first = c.mesh.vertices.len() as u32;
    let steps: [(f32, f32, f32, f32); 4] = std::array::from_fn(|i| {
        let i = i as f32 + 1.0;
        (0.55 / i, i * 1.7, (t * 0.21 + i * hue) % TAU, (t * 0.17 + i * hue) % TAU)
    });
    for row in 0..=ROWS {
        for x in 0..n {
            let (sx, sy) = (x as f32 * step, row as f32 * step);
            let (mut px, mut py) = ((sx * 2.0 - w) / H * 1.1, (H - sy * 2.0) / H * 1.1);
            for (much, k, a, b) in steps {
                (px, py) = (px + much * quick_sin(k * py + a), py + much * quick_sin(k * px + b));
            }
            let fold = 0.5 + 0.5 * quick_sin(px * 2.0 + py);
            let bright = fold * fold;
            let gleam = (bright * bright * bright).powi(2) * bright * 0.25;
            let color = [(0.02, 0.0), (0.02, 2.1), (0.06, 4.2)].map(|(dark, turn)| {
                let tint = 0.5 + 0.5 * quick_sin(hue + py * 0.6 + turn + PI / 2.0);
                255.0 * ((dark + (tint - dark) * bright) * 0.85 + gleam)
            });
            let [r, g, b] = color.map(|v| v as u8);
            c.vertex(pos2(sx, sy), Color32::from_rgb(r, g, b));
        }
    }
    c.join(first, n as u32, ROWS as u32 + 1);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sines_and_colors() {
        for i in -2000..2000 {
            let x = i as f32 * 0.013;
            assert!((quick_sin(x) - x.sin()).abs() < 0.002, "{x}: {} {}", quick_sin(x), x.sin());
        }
        assert_eq!(hsl(0.0, 1.0, 0.5).map(|v| v.round()), [255.0, 0.0, 0.0]);
        assert_eq!(hsl(480.0, 1.0, 0.25).map(|v| v.round()), [0.0, 128.0, 0.0]);
        assert_eq!(hsl(200.0, 0.0, 1.0).map(|v| v.round()), [255.0; 3]);
    }

    /// Every scene, in every shape of window: nothing that is not a number, and the stage is covered.
    #[test]
    fn scenes_fill_the_stage() {
        for (path, _) in ALL {
            let ctx = egui::Context::default();
            let mut s = Scene::new(path, || {});
            // the forest's layers are read by another thread
            while !s.ready(|name, img| ctx.load_texture(name, img, Default::default())) {
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            for size in [vec2(1280.0, 720.0), vec2(1612.0, 720.0), vec2(300.0, 700.0), vec2(0.0, 0.0)] {
                let rect = Rect::from_min_size(pos2(-5000.0, 0.0), size);
                let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                    let painter = ui.ctx().layer_painter(egui::LayerId::background()).with_clip_rect(rect);
                    assert!(s.ready(|name, img| ui.ctx().load_texture(name, img, Default::default())));
                    for i in 0..90 {
                        s.draw(&painter, rect, &[1.0; 128], 1e5 + f64::from(i) / 30.0);
                    }
                });
                out.textures_delta.clear();
                let meshes = out.shapes.iter().filter_map(|s| match &s.shape {
                    Shape::Mesh(m) => Some(m),
                    _ => None,
                });
                let mut covered = Rect::NOTHING;
                for m in meshes {
                    assert!(m.is_valid() && m.vertices.iter().all(|v| v.pos.is_finite()), "{path} {size:?}");
                    covered = covered.union(m.calc_bounds());
                }
                // the logo is whole in the corner, however wide the screen
                let k = size.y / 1080.0;
                let logo = Rect::from_min_size(rect.min + vec2(20.0, 20.0) * k, vec2(400.0, 120.0) * k);
                let drawn = |s: &egui::epaint::ClippedShape| (s.shape.visual_bounding_rect().min - logo.min).length() < 1.0 && (s.shape.visual_bounding_rect().max - logo.max).length() < 1.0;
                assert!(size.x == 0.0 || out.shapes.iter().any(drawn), "{path} {size:?}");
                assert!(size.x == 0.0 || covered.contains_rect(rect.shrink(0.5)), "{path} {size:?} {covered:?}");
            }
        }
    }
}
