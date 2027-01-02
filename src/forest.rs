//! The moonlit forest as the stage's background, drawn by the graphics chip itself: painted layers
//! (`assets/forest`, made from `assets/backgrounds/moonlit-forest.html` by `tools/bake-forest.mjs`) with the lights
//! that move between them. The same picture as that page, without a browser.

use crate::spectrum::Levels;
use egui::{Color32, ColorImage, Mesh, Painter, Pos2, Rect, Shape, TextureHandle, TextureId, pos2, vec2};
use std::f32::consts::{PI, TAU};
use std::sync::mpsc::{Receiver, channel};

const W: f32 = 1920.0;
const H: f32 = 1080.0;
const MOON: Pos2 = pos2(1240.0, 285.0);
const MOON_R: f32 = 92.0;
const POND: Pos2 = pos2(1060.0, 838.0);
/// Everything but the fireflies repeats after this many seconds.
const LOOP: f32 = 19.0;
/// Rays of one channel.
const N: usize = 64;

/// The layers from the back to the front: the file, where it is in the picture, and how far down it can be seen.
const LAYERS: [(&[u8], [f32; 4], f32); 8] = [
    (include_bytes!("../assets/forest/sky.webp"), [0.0, 0.0, 1920.0, 1080.0], 700.0),
    (include_bytes!("../assets/forest/moon.webp"), [1057.0, 102.0, 366.0, 366.0], H),
    (include_bytes!("../assets/forest/clouds.webp"), [0.0, 31.0, 1920.0, 573.0], H),
    (include_bytes!("../assets/forest/far.webp"), [0.0, 417.0, 1920.0, 657.0], 750.0),
    (include_bytes!("../assets/forest/water.webp"), [570.0, 730.0, 980.0, 216.0], H),
    (include_bytes!("../assets/forest/meadow.webp"), [0.0, 691.0, 1920.0, 389.0], H),
    (include_bytes!("../assets/forest/front.webp"), [0.0, 0.0, 1920.0, 1080.0], H),
    (include_bytes!("../assets/forest/logo.webp"), [20.0, 20.0, 400.0, 120.0], H),
];
const SKY: usize = 0;
const MOON_DISC: usize = 1;
const CLOUDS: usize = 2;
const FAR: usize = 3;
const WATER: usize = 4;
const MEADOW: usize = 5;
const FRONT: usize = 6;
const LOGO: usize = 7;

/// A decoded layer: its place, its pixels, and the parts of it that are not empty (of 1).
struct Layer<T> {
    at: Rect,
    tex: T,
    tiles: Vec<Rect>,
}

struct Fly {
    /// 0 among the far trees, 1 close to us.
    near: f32,
    at: Pos2,
    way: f32,
    turn: f32,
    speed: f32,
    size: f32,
    clock: f32,
    rest: f32,
    lit: f32,
    hue: f32,
    on: f32,
}

pub struct Forest {
    coming: Option<Receiver<Vec<Layer<ColorImage>>>>,
    layers: Vec<Layer<TextureHandle>>,
    sprites: Option<TextureHandle>,
    level: [f32; 128],
    bass: f32,
    flies: Vec<Fly>,
    /// Stars: place, times they blink in `LOOP`, when.
    stars: Vec<(Pos2, f32, f32)>,
    random: Random,
    last: f64,
    /// Without the logo.
    pub bare: bool,
}

pub struct Random(u64);

impl Random {
    /// Different every time.
    pub fn new() -> Self {
        let seed = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(7, |d| d.as_nanos() as u64);
        let mut r = Random(seed);
        r.any(0.0, 1.0);
        r
    }

    pub fn any(&mut self, a: f32, b: f32) -> f32 {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        a + (b - a) * ((self.0 >> 40) as f32 / (1u64 << 24) as f32)
    }
}

pub fn mix(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    std::array::from_fn(|i| a[i] + (b[i] - a[i]) * t)
}

/// Light: added to what is behind it, which is what a premultiplied color without alpha does.
pub fn light(c: [f32; 3], much: f32) -> Color32 {
    let [r, g, b] = c.map(|v| (v * much) as u8);
    Color32::from_rgba_premultiplied(r, g, b, 0)
}

/// The sprites' picture: a glow, a disc, and across a strip of it a bar with soft edges.
const SPRITES: [usize; 2] = [256, 128];
pub const GLOW: Rect = Rect { min: pos2(0.5 / 256.0, 0.5 / 128.0), max: pos2(127.5 / 256.0, 127.5 / 128.0) };
pub const DISC: Rect = Rect { min: pos2(160.5 / 256.0, 0.5 / 128.0), max: pos2(223.5 / 256.0, 63.5 / 128.0) };
const BAR: Rect = Rect { min: pos2(160.5 / 256.0, 96.0 / 128.0), max: pos2(191.5 / 256.0, 96.0 / 128.0) };

pub fn sprites() -> ColorImage {
    let mut img = ColorImage::filled(SPRITES, Color32::TRANSPARENT);
    for y in 0..SPRITES[1] {
        for x in 0..SPRITES[0] {
            let from = |cx: f32, cy: f32| (x as f32 + 0.5 - cx).hypot(y as f32 + 0.5 - cy);
            let v = if x < 128 {
                let d = from(64.0, 64.0) / 63.0;
                let stops = [1.0, 0.55, 0.22, 0.06, 0.0, 0.0];
                let i = ((d * 4.0) as usize).min(4);
                let t = (d * 4.0 - i as f32).min(1.0);
                stops[i] + (stops[i + 1] - stops[i]) * t
            } else if x >= 160 && y < 64 {
                ((31.0 - from(192.0, 32.0)) / 6.0).clamp(0.0, 1.0)
            } else if (160..192).contains(&x) && y >= 80 {
                ((15.0 - (x as f32 + 0.5 - 176.0).abs()) / 7.0).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let v = (v * 255.0).round() as u8;
            img.pixels_mut()[y * SPRITES[0] + x] = Color32::from_rgba_premultiplied(v, v, v, 0);
        }
    }
    img
}

/// A picture of ours, its colors multiplied with its alpha.
fn load(file: &[u8]) -> image::RgbaImage {
    let mut img = image::load_from_memory_with_format(file, image::ImageFormat::WebP).expect("our own picture").into_rgba8();
    for p in img.pixels_mut() {
        let [r, g, b, a] = p.0;
        let k = |v: u8| (u16::from(v) * u16::from(a) / 255) as u8;
        p.0 = [k(r), k(g), k(b), a];
    }
    img
}

/// The program's name for a corner of a background, and where it is in a picture 1080 high.
pub fn logo() -> (ColorImage, Rect) {
    let (file, [x, y, w, h], _) = LAYERS[LOGO];
    (ColorImage::from_rgba_premultiplied([w as usize, h as usize], load(file).as_raw()), Rect::from_min_size(pos2(x, y), vec2(w, h)))
}

/// On phones and TVs the layers are smaller, as their screens or their memories are.
fn decode() -> Vec<Layer<ColorImage>> {
    let k = if cfg!(target_os = "android") { 1.5 } else { 1.0 };
    LAYERS.iter().map(|&(file, [x, y, w, h], seen)| {
        let mut img = load(file);
        if k > 1.0 {
            img = image::imageops::resize(&img, (w / k) as u32, (h / k) as u32, image::imageops::FilterType::Triangle);
        }
        let size = [img.width() as usize, img.height() as usize];
        let img = ColorImage::from_rgba_premultiplied(size, img.as_raw());
        // most of a layer is often empty, and drawing nothing costs as much as drawing something
        let n = [(w / 60.0).ceil() as usize, (h / 60.0).ceil() as usize];
        let mut tiles: Vec<Rect> = Vec::new();
        for ty in 0..n[1] {
            let edge = |i: usize, axis: usize| i * size[axis] / n[axis];
            let mut open = false;
            for tx in 0..n[0] {
                // a texel more on each side, which the chip blends in
                let (x0, x1) = (edge(tx, 0).saturating_sub(1), (edge(tx + 1, 0) + 1).min(size[0]));
                let (y0, y1) = (edge(ty, 1).saturating_sub(1), (edge(ty + 1, 1) + 1).min(size[1]));
                let full = y + h * ty as f32 / (n[1] as f32) < seen && (y0..y1).any(|r| img.pixels()[r * size[0] + x0..r * size[0] + x1].iter().any(|p| p.a() > 0));
                let at = |tx: usize, ty: usize| pos2(edge(tx, 0) as f32 / size[0] as f32, edge(ty, 1) as f32 / size[1] as f32);
                match tiles.last_mut() {
                    Some(t) if open && full => t.max = at(tx + 1, ty + 1),
                    _ if full => tiles.push(Rect::from_min_max(at(tx, ty), at(tx + 1, ty + 1))),
                    _ => {}
                }
                open = full;
            }
        }
        Layer { at: Rect::from_min_size(pos2(x, y), vec2(w, h)), tex: img, tiles }
    }).collect()
}

/// Darker where the words are; the upper part keeps its light.
pub fn shade(painter: &Painter, rect: Rect) {
    let mut shade = Mesh::with_texture(TextureId::default());
    for (y, a) in [(0.0, 26), (0.3, 26), (0.58, 115), (1.0, 128)] {
        for x in [rect.left(), rect.right()] {
            shade.colored_vertex(pos2(x, rect.top() + rect.height() * y), Color32::from_black_alpha(a));
        }
    }
    for i in [0, 2, 4] {
        shade.add_triangle(i, i + 1, i + 2);
        shade.add_triangle(i + 1, i + 2, i + 3);
    }
    painter.add(Shape::mesh(shade));
}

/// From the picture's coordinates to the stage's, and the mesh of lights being made.
struct Lights {
    scale: f32,
    origin: Pos2,
    mesh: Mesh,
}

impl Lights {
    fn to(&self, p: Pos2) -> Pos2 {
        self.origin + p.to_vec2() * self.scale
    }

    fn sprite(&mut self, uv: Rect, c: Pos2, rx: f32, ry: f32, color: Color32) {
        if color != Color32::TRANSPARENT {
            self.mesh.add_rect_with_uv(Rect::from_center_size(self.to(c), vec2(rx, ry) * 2.0 * self.scale), uv, color);
        }
    }

    fn glow(&mut self, c: Pos2, r: f32, color: [f32; 3], a: f32) {
        self.sprite(GLOW, c, r, r, light(color, a));
    }

    /// A ray from the moon: for each distance, half its width there and its light.
    fn ray(&mut self, angle: f32, rows: [(f32, f32, Color32); 3]) {
        let (along, across) = (vec2(angle.cos(), angle.sin()), vec2(-angle.sin(), angle.cos()));
        let first = self.mesh.vertices.len() as u32;
        for (far, half, color) in rows {
            // the soft edge takes some of the width, and needs about a pixel
            let half = half * 1.1 + 0.5 / self.scale;
            for (side, u) in [(-half, BAR.min), (half, BAR.max)] {
                self.mesh.vertices.push(egui::epaint::Vertex { pos: self.to(MOON + along * far + across * side), uv: u, color });
            }
        }
        for r in [0, 2] {
            self.mesh.add_triangle(first + r, first + r + 1, first + r + 2);
            self.mesh.add_triangle(first + r + 1, first + r + 2, first + r + 3);
        }
    }

    fn done(&mut self, painter: &Painter) {
        let id = self.mesh.texture_id;
        painter.add(Shape::mesh(std::mem::replace(&mut self.mesh, Mesh::with_texture(id))));
    }
}

impl Forest {
    /// `news`: the layers are ready.
    pub fn new(news: impl FnOnce() + Send + 'static) -> Self {
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            let _ = tx.send(decode());
            news();
        });
        let mut r = Random::new();
        let flies = (0..75).map(|_| {
            let near = r.any(0.0, 1.0).powf(1.6);
            let at = pos2(r.any(40.0, W - 40.0), r.any(560.0, 800.0) + near * r.any(-60.0, 230.0));
            Fly { near, at, way: r.any(0.0, TAU), turn: 0.0, speed: r.any(14.0, 34.0) * (0.5 + near), size: 1.6 + near * 3.6, clock: r.any(0.0, 9.0), rest: r.any(1.5, 5.0), lit: r.any(1.2, 3.0), hue: r.any(0.0, 1.0), on: 0.0 }
        }).collect();
        let stars = (0..60).map(|_| (pos2(r.any(0.0, W), r.any(0.0, 480.0)), 2.0 + r.any(0.0, 6.0).floor(), r.any(0.0, 1.0))).collect();
        Forest { coming: Some(rx), layers: Vec::new(), sprites: None, level: [0.0; 128], bass: 0.0, flies, stars, random: r, last: 0.0, bare: false }
    }

    /// Whether there is something to draw. `texture` makes one.
    pub fn ready(&mut self, mut texture: impl FnMut(&str, ColorImage) -> TextureHandle) -> bool {
        if let Some(rx) = &self.coming
            && let Ok(all) = rx.try_recv()
        {
            self.coming = None;
            self.layers = all.into_iter().map(|l| Layer { at: l.at, tex: texture("forest", l.tex), tiles: l.tiles }).collect();
            self.sprites = Some(texture("forest-lights", sprites()));
        }
        self.sprites.is_some()
    }

    fn step(&mut self, heard: &Levels, now: f64) {
        let dt = ((now - self.last) as f32).clamp(0.0, 0.1);
        self.last = now;
        if dt == 0.0 {
            return; // drawn once more for another screen
        }
        let ease = |k: f32| 1.0 - (1.0 - k).powf(dt * 30.0);
        for (l, want) in self.level.iter_mut().zip(heard) {
            let want = want.min(1.2);
            *l += (want - *l) * ease(if want > *l { 0.6 } else { 0.22 });
        }
        let low: f32 = (0..8).map(|i| (self.level[i] + self.level[N + i]) / 16.0).sum();
        self.bass += (low - self.bass) * ease(0.4);
        let r = &mut self.random;
        for f in &mut self.flies {
            f.turn = f.turn * 0.97f32.powf(dt * 60.0) + r.any(-1.0, 1.0) * 0.22 * (dt * 60.0).sqrt();
            f.way += f.turn * dt * 4.0;
            // turn back before leaving the picture or the height of the undergrowth
            if !(60.0..=W - 60.0).contains(&f.at.x) || !(500.0..=1040.0).contains(&f.at.y) {
                f.way += ((770.0 - f.at.y).atan2(W / 2.0 - f.at.x) - f.way).sin() * dt * 3.0;
            }
            f.at += vec2(f.way.cos(), f.way.sin() * 0.7) * f.speed * dt;
            f.clock += dt;
            if f.clock > f.rest + f.lit {
                (f.clock, f.rest, f.lit) = (0.0, r.any(0.8, 4.5), r.any(1.2, 3.2));
            }
            f.on = if f.clock < f.rest { 0.0 } else { ((f.clock - f.rest) / f.lit * PI).sin().max(0.0).powf(1.5) };
        }
    }

    pub fn draw(&mut self, painter: &Painter, rect: Rect, heard: &Levels, now: f64) {
        self.step(heard, now);
        let Some(sprites) = &self.sprites else { return };
        if rect.width() < 1.0 || rect.height() < 1.0 {
            return;
        }
        let t = (now % f64::from(LOOP)) as f32;
        let wave = |times: f32, phase: f32| (TAU * (t * times / LOOP + phase)).sin();
        let (level, bass) = (&self.level, self.bass);
        let scale = (rect.width() / W).max(rect.height() / H);
        let origin = rect.center() - vec2(W, H) * scale / 2.0;
        let mut g = Lights { scale, origin, mesh: Mesh::with_texture(sprites.id()) };
        let layer = |i: usize, origin: Pos2, scale: f32, dx: f32, tint: Color32| {
            let l = &self.layers[i];
            let mut m = Mesh::with_texture(l.tex.id());
            for uv in &l.tiles {
                let at = |p: Pos2| origin + (l.at.min.to_vec2() + vec2(dx, 0.0) + p.to_vec2() * l.at.size()) * scale;
                m.add_rect_with_uv(Rect::from_min_max(at(uv.min), at(uv.max)), *uv, tint);
            }
            painter.add(Shape::mesh(m));
        };
        let put = |i, dx, tint| layer(i, origin, scale, dx, tint);
        let full = Color32::WHITE;

        put(SKY, 0.0, full);
        for &(at, times, phase) in &self.stars {
            g.glow(at, 9.0, [235.0, 215.0, 255.0], 0.5 + 0.5 * wave(times, phase));
        }
        // moonlight: one soft ray for each level, bass at the bottom, left channel to the left
        g.glow(MOON, 430.0 + bass * 330.0, [150.0, 140.0, 255.0], 0.30 + bass * 0.42);
        g.glow(MOON, 210.0 + bass * 110.0, [200.0, 205.0, 255.0], 0.28 + bass * 0.36);
        for (i, l) in level.iter().enumerate() {
            let k = (i % N) as f32;
            let angle = PI / 2.0 + if i < N { 1.0 } else { -1.0 } * (k + 0.5) / N as f32 * PI;
            let (from, long, w) = (MOON_R + 12.0, 6.0 + l * 215.0, PI / N as f32 * 0.2);
            let tint = mix([222.0, 190.0, 255.0], [160.0, 205.0, 255.0], k / N as f32);
            let row = |part: f32, a: f32, c| (from + long * part, w * (1.0 + 0.25 * part) * (from + long * part), light(c, a));
            g.ray(angle, [row(0.0, 0.75, mix(tint, [255.0; 3], 0.5)), row(0.5, 0.38, tint), row(1.0, 0.0, tint)]);
        }
        g.done(painter);
        put(MOON_DISC, 0.0, full);
        put(CLOUDS, 14.0 * wave(1.0, 0.0), full.gamma_multiply(0.62));
        put(FAR, 0.0, full);
        // broad shafts that fall through the trees into the clearing
        for i in 0..7 {
            let band = (level[i * 5] + level[N + i * 5]) / 2.0;
            let angle = PI / 2.0 + (i as f32 - 2.2) * 0.17 + 0.03 * wave(1.0, i as f32 * 0.37);
            let row = |far: f32, a: f32| (far, far * 0.05, light([220.0, 175.0, 255.0], a));
            g.ray(angle, [row(MOON_R, 0.0), row(MOON_R + 0.35 * (780.0 - MOON_R), 0.05 + band * 0.20), row(780.0, 0.0)]);
        }
        g.done(painter);
        // the moon in the pond: strips as wide as the music is loud
        put(WATER, 0.0, full);
        g.glow(pos2(MOON.x, POND.y), 190.0 + bass * 130.0, [200.0, 180.0, 255.0], 0.2 + bass * 0.3);
        for i in 0..22 {
            let (v, k) = ((level[i * 2] + level[N + i * 2]) / 2.0, i as f32);
            let at = pos2(MOON.x + 9.0 * wave(4.0, k * 0.31), POND.y - 82.0 + k * 8.0);
            g.sprite(DISC, at, 16.0 + k * 1.2 + v * 95.0, 2.4, light([226.0, 214.0, 255.0], 0.12 + v * 0.34));
        }
        let water = self.layers[WATER].at;
        g.done(&painter.with_clip_rect(painter.clip_rect().intersect(Rect::from_min_max(g.to(water.min), g.to(water.max)))));
        put(MEADOW, 0.0, full);
        let mut fireflies = |close: bool| {
            for f in self.flies.iter().filter(|f| (f.near >= 0.55) == close && f.on > 0.02) {
                let (c, a) = (mix([215.0, 255.0, 110.0], [255.0, 214.0, 96.0], f.hue), f.on * (1.0 + bass * 0.35));
                g.glow(f.at, f.size * 13.0, c, a.min(1.8) * 0.55);
                g.sprite(DISC, f.at, f.size * 1.1, f.size * 1.1, light([255.0, 255.0, 222.0], a.min(1.0)));
                // its light on the water
                if ((f.at.x - POND.x) / 470.0).powi(2) < 0.8 && f.at.y < POND.y - 20.0 {
                    g.glow(pos2(f.at.x, POND.y + (POND.y - f.at.y) * 0.35), f.size * 8.0, c, a * 0.22);
                }
            }
            g.done(painter);
        };
        fireflies(false);
        put(FRONT, 0.0, full);
        fireflies(true);
        // in the corner of the screen, which may be wider than the picture
        if !self.bare {
            layer(LOGO, rect.min, rect.height() / H, 0.0, full);
        }
        shade(painter, rect);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layers_decode() {
        let all = decode();
        for (l, (_, [_, _, w, h], _)) in all.iter().zip(LAYERS) {
            assert_eq!(l.tex.resolution(), [w as usize, h as usize]);
            assert!(!l.tiles.is_empty());
        }
        // the clearing is not drawn
        let area: f32 = all[FRONT].tiles.iter().map(|t| t.area()).sum();
        assert!(area < 0.7, "{area}");
    }

    #[test]
    fn stays_in_the_picture() {
        let mut f = Forest::new(|| {});
        for i in 1..3000 {
            f.step(&[1.0; 128], f64::from(i) / 30.0);
        }
        assert!(f.level[0] > 0.9 && f.bass > 0.9);
        for fly in &f.flies {
            assert!((-60.0..W + 60.0).contains(&fly.at.x) && (380.0..H + 80.0).contains(&fly.at.y), "{:?}", fly.at);
        }
    }
}
