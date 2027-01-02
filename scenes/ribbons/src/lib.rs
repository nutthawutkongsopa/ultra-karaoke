//! Ribbons of light that swell with the music: `assets/backgrounds/ribbons.html` as a scene in a file.
//! Build: `cargo build --release --target wasm32-unknown-unknown`

use std::cell::RefCell;
use std::f32::consts::{PI, TAU};

// ---- what the app calls (see src/module.rs there) ----

/// As egui has it: place, place in a picture (not used), premultiplied color. Alpha 0 adds light.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Vertex {
    pub pos: [f32; 2],
    pub uv: [f32; 2],
    pub color: [u8; 4],
}

/// Where the picture is: vertices and how many, indices and how many.
#[repr(C)]
#[derive(Default)]
pub struct Made(pub [u32; 4]);

thread_local!(static SCENE: RefCell<(Scene, Made)> = RefCell::new((Scene::new(1), Made::default())));

#[unsafe(no_mangle)]
pub extern "C" fn uk_scene_version() -> u32 {
    1
}

/// Before the first picture.
#[unsafe(no_mangle)]
pub extern "C" fn uk_scene_start(seed: u32) {
    SCENE.with_borrow_mut(|s| s.0 = Scene::new(seed));
}

/// Where the app puts 128 levels before each picture: 64 left, 64 right, bass first.
#[unsafe(no_mangle)]
pub extern "C" fn uk_scene_levels() -> *const f32 {
    SCENE.with_borrow(|s| s.0.levels.as_ptr())
}

/// A picture `w`×`h` pixels large, `t` seconds in and `dt` after the last.
#[unsafe(no_mangle)]
pub extern "C" fn uk_scene_draw(w: f32, h: f32, t: f32, dt: f32) -> *const Made {
    SCENE.with_borrow_mut(|(s, made)| {
        s.draw(w, h, t, dt);
        *made = Made([s.vertices.as_ptr() as usize as u32, s.vertices.len() as u32, s.indices.as_ptr() as usize as u32, s.indices.len() as u32]);
        &raw const *made
    })
}

// ---- the scene ----

struct Star {
    at: [f32; 2],
    size: f32,
    light: f32,
    phase: f32,
    speed: f32,
}

struct Orb {
    at: [f32; 2],
    size: f32,
    color: [f32; 3],
    light: f32,
    phase: f32,
}

struct Ribbon {
    y: f32,
    swing: f32,
    width: f32,
    hue: f32,
    lines: u32,
    phase: f32,
    speed: f32,
}

const RIBBONS: [Ribbon; 3] = [
    Ribbon { y: 0.33, swing: 0.055, width: 0.15, hue: 232.0, lines: 64, phase: 0.4, speed: 1.0 },
    Ribbon { y: 0.43, swing: 0.06, width: 0.12, hue: 285.0, lines: 54, phase: 2.3, speed: -0.8 },
    Ribbon { y: 0.8, swing: 0.05, width: 0.13, hue: 250.0, lines: 54, phase: 4.1, speed: 0.7 },
];
/// Pieces of a line.
const STEPS: usize = 64;
const NIGHT: [f32; 3] = [5.0, 3.0, 15.0];

pub struct Scene {
    pub levels: [f32; 128],
    low: f32,
    mid: f32,
    high: f32,
    way: f32,
    stars: Vec<Star>,
    orbs: Vec<Orb>,
    pub vertices: Vec<Vertex>,
    pub indices: Vec<u32>,
}

/// As in CSS; `h` in degrees, the others of 1.
fn hsl(h: f32, s: f32, l: f32) -> [f32; 3] {
    [0.0, 8.0, 4.0].map(|n| {
        let k = (n + h / 30.0).rem_euclid(12.0);
        255.0 * (l - s * l.min(1.0 - l) * (k - 3.0).min(9.0 - k).clamp(-1.0, 1.0))
    })
}

/// How dark it is at `y` of the height, so the words stand out.
fn dark(y: f32) -> f32 {
    const ROWS: [(f32, f32); 8] = [(0.0, 0.35), (0.1, 0.45), (0.24, 0.35), (0.36, 0.3), (0.45, 0.5), (0.7, 0.5), (0.8, 0.15), (1.0, 0.3)];
    let i = ROWS.iter().position(|r| y <= r.0).unwrap_or(7).max(1);
    let ((a, p), (b, q)) = (ROWS[i - 1], ROWS[i]);
    p + (q - p) * ((y - a) / (b - a)).clamp(0.0, 1.0)
}

/// Light that is added to what is behind it.
fn light(c: [f32; 3], much: f32) -> [u8; 4] {
    let [r, g, b] = c.map(|v| (v * much + 0.5) as u8);
    [r, g, b, 0]
}

/// Good to 0.001.
fn quick_sin(x: f32) -> f32 {
    let x = x / TAU;
    let x = x - (x + if x < 0.0 { -0.5 } else { 0.5 }) as i32 as f32;
    let y = x * (8.0 - 16.0 * x.abs());
    y * (0.775 + 0.225 * y.abs())
}

impl Scene {
    pub fn new(seed: u32) -> Self {
        let mut x = seed | 1;
        let mut any = |a: f32, b: f32| {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            a + (b - a) * (x >> 8) as f32 / (1 << 24) as f32
        };
        for _ in 0..8 {
            any(0.0, 1.0); // small seeds start alike
        }
        let way = any(0.0, 20.0);
        let stars = (0..210).map(|_| Star { at: [any(0.0, 1.0), any(0.0, 1.0)], size: 0.6 + any(0.0, 1.0).powi(2) * 2.8, light: any(0.25, 0.95), phase: any(0.0, TAU), speed: any(4.0, 18.0) }).collect();
        let orbs = (0..22).map(|_| Orb { at: [any(0.0, 1.0), any(0.0, 1.0)], size: any(12.0, 54.0), color: hsl(any(230.0, 350.0), 0.9, 0.7), light: any(0.03, 0.1), phase: any(0.0, TAU) }).collect();
        Scene { levels: [0.0; 128], low: 0.0, mid: 0.0, high: 0.0, way, stars, orbs, vertices: Vec::new(), indices: Vec::new() }
    }

    fn vertex(&mut self, x: f32, y: f32, color: [u8; 4]) {
        self.vertices.push(Vertex { pos: [x, y], uv: [0.0; 2], color });
    }

    /// Triangles between rows of `n` vertices each, the first of which is `first`.
    fn join(&mut self, first: u32, n: u32, rows: u32) {
        for r in 1..rows {
            for i in (1..n).map(|x| first + r * n + x) {
                self.indices.extend([i - n - 1, i - n, i - 1, i - n, i - 1, i]);
            }
        }
    }

    /// Light `c`: even up to `from`, gone at `to`.
    fn round(&mut self, [x, y]: [f32; 2], from: f32, to: f32, c: [u8; 4], sides: u32) {
        let first = self.vertices.len() as u32;
        for (r, c) in [(from, c), (to, [0; 4])] {
            for i in 0..=sides {
                let a = i as f32 / sides as f32 * TAU;
                self.vertex(x + quick_sin(a + PI / 2.0) * r, y + quick_sin(a) * r, c);
            }
        }
        self.join(first, sides + 1, 2);
        for i in 1..sides {
            self.indices.extend([first, first + i, first + i + 1]);
        }
    }

    pub fn draw(&mut self, w: f32, h: f32, t: f32, dt: f32) {
        self.vertices.clear();
        self.indices.clear();
        let loud = |from: usize, to: usize| ((from..to).map(|i| self.levels[i] + self.levels[64 + i]).sum::<f32>() / (to - from) as f32 * 0.7).min(1.0);
        // up at once, down slowly
        let follow = |old: f32, now: f32| old + (now - old) * (1.0 - (-dt * if now > old { 14.0 } else { 4.0 }).exp());
        (self.low, self.mid, self.high) = (follow(self.low, loud(0, 8)), follow(self.mid, loud(8, 32)), follow(self.high, loud(32, 64)));
        self.way += dt * (0.35 + 0.55 * self.low);
        let (low, mid, high, way) = (self.low, self.mid, self.high, self.way);
        // drawn for 1080x1920: `px` is one of its pixels; a wide picture shows more of each wave
        let (px, upright) = (w.min(h) / 1080.0, h > w);
        let (tall, waves) = if upright { (h, 1.0) } else { (h * 1.3, 1.5) };

        // the sky, with three large lights
        let big = w.max(h * 0.56);
        let glows = [
            ([0.6, 0.42], 0.95 + 0.12 * low, hsl(285.0, 0.9, 0.4), 0.3 + 0.3 * low),
            ([1.0, 0.2], 0.8, hsl(335.0, 0.9, 0.48), 0.24 + 0.16 * mid),
            ([0.05, 0.68], 0.95, hsl(235.0, 0.9, 0.45), 0.3 + 0.2 * low),
        ];
        let cell = big / 40.0;
        let (columns, rows) = ((w / cell).ceil() as u32, (h / cell).ceil() as u32);
        for row in 0..=rows {
            let y = h * row as f32 / rows as f32;
            let shade = dark(y / h);
            for column in 0..=columns {
                let x = w * column as f32 / columns as f32;
                let mut c = NIGHT;
                for (at, r, color, much) in &glows {
                    let (dx, dy) = (x - at[0] * w, y - at[1] * h);
                    let near = (1.0 - (dx * dx + dy * dy).sqrt() / (r * big)).max(0.0) * much * (1.0 - shade);
                    (0..3).for_each(|i| c[i] += color[i] * near);
                }
                let [r, g, b] = c.map(|v| (v + 0.5) as u8);
                self.vertex(x, y, [r, g, b, 255]);
            }
        }
        self.join(0, columns + 1, rows + 1);

        // many thin lines between one curve and another, soft on both sides
        let side = 0.85 * px + 0.5;
        let strength = 1.7 * px / side * (0.6 + 0.55 * mid);
        let step = w / STEPS as f32;
        for b in &RIBBONS {
            let colors: [[f32; 3]; STEPS + 1] = std::array::from_fn(|s| {
                let u = s as f32 / STEPS as f32;
                hsl(b.hue + u * 104.0, 0.95, 0.66).map(|v| v * (0.45 + 0.55 * quick_sin(u * PI)))
            });
            let (swing, width, p) = (b.swing * (0.75 + 0.6 * low), b.width * (0.7 + 0.5 * low), way * b.speed);
            for i in 0..b.lines {
                let k = i as f32 / b.lines as f32;
                let much = (0.07 + 0.38 * (1.0 - (k - 0.5).abs() * 2.0).powi(2)) * strength;
                let curve = |s: f32| {
                    let u = s / STEPS as f32 * waves;
                    h * b.y
                        + tall * (swing * quick_sin(u * 3.9 + b.phase + k * 1.3 + p)
                            + width * (k - 0.5) * quick_sin(u * 2.5 + b.phase * 1.7 + k * 0.6 - p * 0.6)
                            + 0.012 * quick_sin(u * 9.0 + k * 3.0 + way * 1.4))
                };
                let first = self.vertices.len() as u32;
                let (mut before, mut y) = (curve(-1.0), curve(0.0));
                for (s, color) in colors.iter().enumerate() {
                    let after = curve(s as f32 + 1.0);
                    let slope = (after - before) / (2.0 * step);
                    let (x, off) = (s as f32 * step, side * (1.0 + slope * slope).sqrt());
                    let c = light(*color, much * (1.0 - dark(y / h)));
                    self.vertex(x, y - off, [0; 4]);
                    self.vertex(x, y, c);
                    self.vertex(x, y + off, [0; 4]);
                    (before, y) = (y, after);
                }
                self.join(first, 3, STEPS as u32 + 1);
            }
        }

        for o in std::mem::take(&mut self.orbs) {
            let at = [o.at[0] * w + 30.0 * px * quick_sin(t * 0.3 + o.phase), o.at[1] * h + 40.0 * px * quick_sin(t * 0.23 + o.phase + PI / 2.0)];
            let much = o.light * (0.7 + 0.6 * low) * (1.0 - dark(o.at[1]));
            self.round(at, o.size * px - 0.5, o.size * px + 0.5, light(o.color, much), 48);
            self.orbs.push(o);
        }
        for s in std::mem::take(&mut self.stars) {
            let at = [s.at[0] * w, (s.at[1] * h - s.speed * px * t).rem_euclid(h)];
            let much = s.light * (0.6 + 0.4 * quick_sin(t * 2.0 + s.phase)) * (0.75 + 0.5 * high) * (1.0 - dark(at[1] / h));
            if s.size > 2.2 {
                self.round(at, 0.0, s.size * 7.0 * px, light([225.0, 205.0, 255.0], much * 0.6), 20);
            }
            let r = s.size * px;
            self.round(at, (r - 0.5).max(0.0), r + 0.5, light([255.0; 3], much), 10);
            self.stars.push(s);
        }
    }
}
