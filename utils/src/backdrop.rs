//! Moving backgrounds for the video export. Slow and soft, so YouTube's compression has little to
//! ruin, and darker where the words are. Every motion makes whole turns in `LOOP` seconds, so the
//! loop has no seam.

use std::f32::consts::TAU;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

/// Everything is out of focus, so a small picture scaled up looks the same.
pub const W: usize = 480;
pub const H: usize = 270;
/// Seconds until the picture repeats.
pub const LOOP: f64 = 30.0;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Scene {
    Stage,
    Bokeh,
    Aurora,
}

pub const SCENES: [(Scene, &str); 3] = [(Scene::Stage, "ไฟเวที"), (Scene::Bokeh, "โบเก้"), (Scene::Aurora, "แสงเหนือ")];

type Rgb = [f32; 3];

/// The same "random" 0..1 for the same numbers.
fn noise(i: usize, salt: usize) -> f32 {
    let x = (i as u32 + 1).wrapping_mul(0x9E37_79B9) ^ (salt as u32 + 1).wrapping_mul(0x85EB_CA6B);
    let x = (x ^ (x >> 15)).wrapping_mul(0x2C1B_3C6D);
    let x = (x ^ (x >> 12)).wrapping_mul(0x297A_2D39);
    (x ^ (x >> 15)) as f32 / u32::MAX as f32
}

fn smooth(a: f32, b: f32, x: f32) -> f32 {
    let t = ((x - a) / (b - a)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn add(to: &mut Rgb, color: Rgb, much: f32) {
    for (t, c) in to.iter_mut().zip(color) {
        *t += c * much;
    }
}

/// A light out of focus: where it is, its size, color and strength.
struct Disc {
    x: f32,
    y: f32,
    r: f32,
    color: Rgb,
    power: f32,
}

/// Lights that rise through the picture and come in again from below.
fn discs(n: usize, size: (f32, f32), power: f32, colors: &[Rgb], p: f32) -> Vec<Disc> {
    (0..n)
        .map(|i| {
            let r = size.0 + (size.1 - size.0) * noise(i, 0).powi(2);
            // one trip a loop, from just below the picture to just above it
            let y = 1.0 + r - (noise(i, 1) + p).fract() * (1.0 + 2.0 * r);
            let sway = 0.03 * (TAU * (p + noise(i, 2))).sin();
            let twinkle = 0.65 + 0.35 * (TAU * ((2 + i % 3) as f32 * p + noise(i, 3))).sin();
            Disc { x: noise(i, 4) * 16.0 / 9.0 + sway, y, r, color: colors[i % colors.len()], power: power * twinkle }
        })
        .collect()
}

/// The picture at second `t`, RGB 0..1. `y` runs 0..1 and `x` 0..16/9.
pub fn draw(scene: Scene, t: f64) -> Vec<Rgb> {
    let p = (t / LOOP).fract() as f32;
    let turn = |times: f32, from: f32| (TAU * (times * p + from)).sin();
    let (top, bottom, discs): (Rgb, Rgb, Vec<Disc>) = match scene {
        Scene::Stage => ([0.030, 0.035, 0.130], [0.120, 0.030, 0.170], discs(26, (0.004, 0.014), 0.35, &[[1.0, 0.85, 0.6], [0.7, 0.8, 1.0]], p)),
        Scene::Bokeh => ([0.050, 0.030, 0.110], [0.150, 0.050, 0.110], discs(34, (0.03, 0.15), 0.34, &[[1.0, 0.62, 0.25], [1.0, 0.35, 0.45], [0.65, 0.35, 1.0], [1.0, 0.80, 0.45]], p)),
        Scene::Aurora => ([0.010, 0.030, 0.090], [0.020, 0.060, 0.110], discs(40, (0.002, 0.005), 0.45, &[[0.8, 0.9, 1.0]], 0.0)),
    };
    // spotlights above the picture: place, direction (as x per y) and color
    let beams: Vec<(f32, f32, Rgb)> = [
        (0.10, 0.55, 0.30, [0.20, 0.55, 1.00]),
        (0.55, 0.05, 0.45, [0.90, 0.20, 0.75]),
        (1.20, -0.05, 0.45, [0.45, 0.30, 1.00]),
        (1.68, -0.55, 0.30, [1.00, 0.60, 0.20]),
    ]
    .into_iter()
    .enumerate()
    .map(|(i, (x, lean, swing, color))| (x, lean + swing * turn(1.0 + (i % 2) as f32, i as f32 * 0.27), color))
    .collect();

    let mut out = Vec::with_capacity(W * H);
    for py in 0..H {
        let y = (py as f32 + 0.5) / H as f32;
        for px in 0..W {
            let x = (px as f32 + 0.5) / H as f32;
            let mut c: Rgb = std::array::from_fn(|i| top[i] + (bottom[i] - top[i]) * y);
            match scene {
                Scene::Stage => {
                    let down = y + 0.12;
                    for &(from, lean, color) in &beams {
                        let off = (x - from - lean * down) / (0.035 + 0.17 * down);
                        add(&mut c, color, 0.62 * (-off * off).exp() * (1.0 - 0.55 * y));
                    }
                }
                Scene::Bokeh => {}
                Scene::Aurora => {
                    for (i, color) in [[0.10, 0.90, 0.55], [0.10, 0.60, 0.95], [0.60, 0.25, 0.95]].into_iter().enumerate() {
                        let f = i as f32;
                        let low = 0.40 + 0.09 * f + 0.09 * (x * (2.2 + 0.7 * f) + TAU * (p + 0.3 * f)).sin() + 0.04 * (x * 5.1 - TAU * (p + 0.2 * f)).sin();
                        // sharp lower hem, long fade upwards, folds moving sideways
                        let up = low - y;
                        let hem = smooth(-0.07, 0.03, up) * (-up.max(0.0) * 4.2).exp();
                        let folds = 0.65 + 0.35 * (x * (9.0 + 3.0 * f) + 2.0 * (x * 2.0 + TAU * p).sin() + TAU * (1.0 + f) * p).sin();
                        add(&mut c, color, 0.50 * hem * folds);
                    }
                }
            }
            for d in &discs {
                let (dx, dy) = (x - d.x, y - d.y);
                if dx.abs() < d.r * 1.2 && dy.abs() < d.r * 1.2 {
                    let far = (dx * dx + dy * dy).sqrt() / d.r;
                    // a lens draws the rim a little brighter
                    add(&mut c, d.color, d.power * (1.0 - smooth(0.80, 1.12, far)) * (0.75 + 0.25 * far.min(1.0).powi(4)));
                }
            }
            // the words are in the lower half
            let shade = 1.0 - 0.50 * smooth(0.35, 0.65, y);
            // bright spots level off instead of clipping
            out.push(c.map(|v| 1.0 - (-v * shade).exp()));
        }
    }
    out
}

/// The picture at second `t` as 8-bit RGB, for the preview.
pub fn rgb8(scene: Scene, t: f64) -> Vec<u8> {
    draw(scene, t).into_iter().flatten().map(|v| (v * 255.0 + 0.5) as u8).collect()
}

/// Write one loop to `out`, with 10 bits per color: 8 would show steps in the dark gradients.
pub fn render(scene: Scene, out: &Path, fps: usize, progress: &dyn Fn(f32)) -> Result<(), String> {
    let mut child = Command::new("ffmpeg")
        .args(["-hide_banner", "-loglevel", "error", "-y", "-f", "rawvideo", "-pix_fmt", "rgb48le", "-s", &format!("{W}x{H}"), "-r", &fps.to_string(), "-i", "pipe:0"])
        .args(["-c:v", "ffv1", "-pix_fmt", "gbrp10le"])
        .arg(out)
        .stdin(Stdio::piped())
        .spawn()
        .map_err(|e| format!("เรียก ffmpeg ไม่ได้ (ติดตั้ง ffmpeg ก่อน): {e}"))?;
    let mut stdin = child.stdin.take().ok_or("ffmpeg: no stdin")?;
    let frames = LOOP as usize * fps;
    for n in 0..frames {
        if n % 15 == 0 {
            progress(n as f32 / frames as f32);
        }
        let bytes: Vec<u8> = draw(scene, n as f64 / fps as f64).into_iter().flatten().flat_map(|v| ((v * 65535.0) as u16).to_le_bytes()).collect();
        if stdin.write_all(&bytes).is_err() {
            break; // ffmpeg stopped: its exit code tells
        }
    }
    drop(stdin);
    if child.wait().map_err(|e| e.to_string())?.success() { Ok(()) } else { Err("ffmpeg: สร้างพื้นหลังไม่สำเร็จ".into()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loops_without_a_seam_and_keeps_the_words_readable() {
        for (scene, name) in SCENES {
            let frame = 1.0 / 30.0;
            let most = |a: &[u8], b: &[u8]| a.iter().zip(b).map(|(a, b)| a.abs_diff(*b)).max().unwrap();
            let (last, first, second) = (rgb8(scene, LOOP - frame), rgb8(scene, 0.0), rgb8(scene, frame));
            assert!(most(&last, &first) <= most(&first, &second) + 6, "{name} jumps");
            assert!(most(&first, &rgb8(scene, 7.0)) > 20, "{name} does not move");
            // white words on the lower part: at least 4.5:1 everywhere
            for t in 0..10 {
                let picture = draw(scene, t as f64 * 3.0);
                let linear = |v: f32| if v <= 0.040 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) };
                let brightest = picture[W * H * 6 / 10..].iter().map(|c| 0.2126 * linear(c[0]) + 0.7152 * linear(c[1]) + 0.0722 * linear(c[2])).fold(0.0, f32::max);
                assert!(1.05 / (brightest + 0.05) > 4.5, "{name} too bright at {t}: {brightest}");
            }
        }
    }
}
