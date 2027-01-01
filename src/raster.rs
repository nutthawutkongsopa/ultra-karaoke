//! Draws what egui made for the graphics chip with the processor: for the shared stage and for videos.

use egui::epaint::{ClippedPrimitive, Mesh, Primitive, Vertex};
use egui::{Color32, ColorImage, Pos2, Rect, TextureId};
use std::collections::HashMap;
use std::sync::Arc;

/// Work on a picture `width` wide with up to `threads`: each gets its first row's number and its rows.
pub fn in_bands(px: &mut [Color32], width: usize, threads: usize, work: impl Fn(usize, &mut [Color32]) + Sync) {
    let rows = (px.len() / width).div_ceil(std::thread::available_parallelism().map_or(1, |n| n.get().min(threads)));
    std::thread::scope(|s| {
        for (i, band) in px.chunks_mut(rows * width).enumerate() {
            let work = &work;
            s.spawn(move || work(i * rows, band));
        }
    });
}

/// The shapes as a picture of `size`, whose corner is at `origin`. `dither`: no steps in slow gradients, for which
/// a video needs more bits.
pub fn draw(shapes: &[ClippedPrimitive], images: &HashMap<TextureId, Arc<ColorImage>>, origin: Pos2, size: [usize; 2], threads: usize, dither: bool) -> Vec<Color32> {
    let mut px = vec![Color32::BLACK; size[0] * size[1]];
    in_bands(&mut px, size[0], threads, |top, band| {
        for p in shapes {
            if let Primitive::Mesh(m) = &p.primitive
                && let Some(img) = images.get(&m.texture_id)
            {
                mesh(m, img, p.clip_rect.translate(-origin.to_vec2()), origin, &mut Band { px: band, top, width: size[0], dither });
            }
        }
    });
    px
}

/// Some rows of the picture, from `top` on.
struct Band<'a> {
    px: &'a mut [Color32],
    top: usize,
    width: usize,
    dither: bool,
}

fn mesh(m: &Mesh, img: &ColorImage, clip: Rect, origin: Pos2, band: &mut Band) {
    let edge = |v: f32, max: usize| v.round().clamp(0.0, max as f32) as usize;
    let (x0, x1) = (edge(clip.left(), band.width), edge(clip.right(), band.width));
    let (top, end) = (band.top, band.top + band.px.len() / band.width);
    let (y0, y1) = (edge(clip.top(), end).max(top), edge(clip.bottom(), end).max(top));
    for tri in m.indices.as_chunks::<3>().0 {
        let v = tri.map(|i| {
            let v = m.vertices[i as usize];
            Vertex { pos: v.pos - origin.to_vec2(), ..v }
        });
        triangle(&v, img, [x0, x1], [y0, y1], band);
    }
}

/// Position in the picture (texels), then color: what changes evenly across a triangle.
type Values = [f32; 6];

fn triangle(v: &[Vertex; 3], img: &ColorImage, [cx0, cx1]: [usize; 2], [cy0, cy1]: [usize; 2], band: &mut Band) {
    let [a, b, c] = v.map(|v| v.pos);
    let area = (b.x - a.x) * (c.y - a.y) - (c.x - a.x) * (b.y - a.y);
    if area.abs() < 1e-6 {
        return;
    }
    let [w, h] = img.resolution().map(|n| n as f32);
    let vals = v.map(|v| -> Values { [v.uv.x * w - 0.5, v.uv.y * h - 0.5, v.color.r().into(), v.color.g().into(), v.color.b().into(), v.color.a().into()] });
    // how much each value grows per pixel to the right, and down
    let grow = |i: usize| {
        let (p, q) = (vals[1][i] - vals[0][i], vals[2][i] - vals[0][i]);
        ((p * (c.y - a.y) - q * (b.y - a.y)) / area, (q * (b.x - a.x) - p * (c.x - a.x)) / area)
    };
    let d: [(f32, f32); 6] = std::array::from_fn(grow);
    let one_texel = d[0] == (0.0, 0.0) && d[1] == (0.0, 0.0);
    let one_color = v[0].color == v[1].color && v[0].color == v[2].color;
    // a pixel belongs to the triangle its center is in, so that neighbours never both draw it
    let first = |p: f32, lo: usize, hi: usize| (p - 0.5).ceil().clamp(lo as f32, hi as f32) as usize;
    let (top, bottom) = (a.y.min(b.y).min(c.y), a.y.max(b.y).max(c.y));
    for y in first(top, cy0, cy1)..first(bottom, cy0, cy1) {
        let yc = y as f32 + 0.5;
        let (mut l, mut r) = (f32::MAX, f32::MIN);
        for (p, q) in [(a, b), (b, c), (c, a)] {
            if (p.y <= yc) != (q.y <= yc) {
                let x = p.x + (yc - p.y) * (q.x - p.x) / (q.y - p.y);
                (l, r) = (l.min(x), r.max(x));
            }
        }
        if l >= r {
            continue;
        }
        let (x0, x1) = (first(l, cx0, cx1), first(r, cx0, cx1));
        if x0 >= x1 {
            continue;
        }
        let (dx, dy) = (x0 as f32 + 0.5 - a.x, yc - a.y);
        let mut at: Values = std::array::from_fn(|i| vals[0][i] + d[i].0 * dx + d[i].1 * dy);
        let row = &mut band.px[(y - band.top) * band.width..][x0..x1];
        // not `round`, which is a call for each on older processors
        let color = |at: &Values, up: f32| {
            let [r, g, b, a] = [at[2], at[3], at[4], at[5]].map(|v| (v + up) as i32 as u8);
            Color32::from_rgba_premultiplied(r, g, b, a)
        };
        if one_texel && one_color {
            let s = tint(texel(img, at[0], at[1]), v[0].color);
            row.iter_mut().for_each(|p| *p = over(s, *p));
            continue;
        }
        if one_texel {
            let s = texel(img, at[0], at[1]);
            for (x, p) in row.iter_mut().enumerate() {
                let up = if band.dither { noise(x0 + x, y) } else { 0.5 };
                *p = over(tint(s, color(&at, up)), *p);
                for i in 2..6 {
                    at[i] += d[i].0;
                }
            }
            continue;
        }
        for p in row {
            let s = tint(texel(img, at[0], at[1]), if one_color { v[0].color } else { color(&at, 0.5) });
            *p = over(s, *p);
            for i in 0..if one_color { 2 } else { 6 } {
                at[i] += d[i].0;
            }
        }
    }
}

/// Spread evenly from 0 to almost 1, and never the same next to each other.
fn noise(x: usize, y: usize) -> f32 {
    let v = x as f32 * 0.067_110_56 + y as f32 * 0.005_837_15;
    let v = (v - v as i32 as f32) * 52.982_918;
    (v - v as i32 as f32) * 0.998
}

/// `a * b / 255`, rounded.
fn mul(a: u8, b: u8) -> u8 {
    let x = u32::from(a) * u32::from(b) + 128;
    ((x + (x >> 8)) >> 8) as u8
}

fn tint(s: Color32, c: Color32) -> Color32 {
    if c == Color32::WHITE {
        return s;
    }
    let (s, c) = (s.to_array(), c.to_array());
    let [r, g, b, a] = std::array::from_fn(|i| mul(s[i], c[i]));
    Color32::from_rgba_premultiplied(r, g, b, a)
}

fn over(s: Color32, under: Color32) -> Color32 {
    match s.a() {
        255 => s,
        0 if s == Color32::TRANSPARENT => under,
        a => {
            let (s, u) = (s.to_array(), under.to_array());
            let [r, g, b, _] = std::array::from_fn(|i| s[i].saturating_add(mul(u[i], 255 - a)));
            Color32::from_rgb(r, g, b)
        }
    }
}

/// Between the four pixels around (x, y).
pub fn texel(img: &ColorImage, x: f32, y: f32) -> Color32 {
    let [w, h] = img.resolution();
    if w == 0 || h == 0 {
        return Color32::TRANSPARENT;
    }
    let (x, y) = (x.clamp(0.0, (w - 1) as f32), y.clamp(0.0, (h - 1) as f32));
    let (x0, y0) = (x as usize, y as usize);
    let (fx, fy) = (((x - x0 as f32) * 256.0) as u64, ((y - y0 as f32) * 256.0) as u64);
    let (x1, y1) = ((x0 + 1).min(w - 1), (y0 + 1).min(h - 1));
    let px = img.pixels();
    let at = |x: usize, y: usize| px[y * w + x];
    let four = [at(x0, y0), at(x1, y0), at(x0, y1), at(x1, y1)];
    if four[1] == four[0] && four[2] == four[0] && four[3] == four[0] {
        return four[0];
    }
    // all four colors at once, 16 bits each
    let lanes = |c: Color32| {
        let c = u64::from(u32::from_le_bytes(c.to_array()));
        let c = (c | c << 16) & 0x0000_ffff_0000_ffff;
        (c | c << 8) & 0x00ff_00ff_00ff_00ff
    };
    let mix = |p: u64, q: u64, f: u64| ((p * (256 - f) + q * f) >> 8) & 0x00ff_00ff_00ff_00ff;
    let [p, q, r, s] = four.map(lanes);
    let c = mix(mix(p, q, fx), mix(r, s, fx), fy);
    let c = (c | c >> 8) & 0x0000_ffff_0000_ffff;
    let [r, g, b, a] = ((c | c >> 16) as u32).to_le_bytes();
    Color32::from_rgba_premultiplied(r, g, b, a)
}
