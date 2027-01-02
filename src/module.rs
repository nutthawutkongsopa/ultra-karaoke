//! A background in a file of its own (`.ukbg`): WebAssembly, the same file for every system. It only works out
//! shapes and colors, and may bring pictures to cover them with. It reaches nothing of the computer, and one that hangs
//! or wants too much is stopped. They are made in the ultra-karaoke-scenes repository.

use crate::i18n::t;
use crate::spectrum::Levels;
use egui::epaint::{Vertex, WHITE_UV};
use egui::{Color32, ColorImage, Mesh, Rect, TextureHandle, TextureId};
use std::io::Cursor;
use std::path::Path;
use wasmi::{Config, Engine, Linker, Memory, Store, StoreLimits, StoreLimitsBuilder, TypedFunc};

/// Of what the app and a scene say to each other.
pub const VERSION: u32 = 1;
/// Steps one picture may take; the ribbons take 10 million, 5 ms on a laptop of 2018.
const STEPS: u64 = 60_000_000;
const MEMORY: usize = 64 << 20;
const VERTICES: usize = 300_000;
/// Bytes of a vertex: place, place in a picture, color.
const VERTEX: usize = 20;
const PICTURES: usize = 24;
/// Of one side, which every graphics chip can take, and of all pictures together: 64 MB.
const SIDE: u32 = 2048;
const PIXELS: u64 = 16 << 20;
/// On phones and TVs the pictures are smaller by this, as their screens or their memories are.
const SMALLER: f32 = if cfg!(target_os = "android") { 1.5 } else { 1.0 };
/// Changes from one picture to another.
const PARTS: usize = 1000;

pub fn is_module(p: &Path) -> bool {
    p.extension().is_some_and(|e| e.eq_ignore_ascii_case("ukbg"))
}

pub struct Module {
    store: Store<StoreLimits>,
    memory: Memory,
    draw: TypedFunc<(f32, f32, f32, f32), u32>,
    levels: usize,
    /// Its pictures, until they are shown.
    read: Vec<ColorImage>,
    pictures: Vec<TextureHandle>,
}

/// The files of a scene, ready to draw.
fn decode(files: &[&[u8]]) -> Result<Vec<ColorImage>, String> {
    fn open(file: &[u8]) -> Result<image::ImageReader<Cursor<&[u8]>>, String> {
        image::ImageReader::new(Cursor::new(file)).with_guessed_format().map_err(said)
    }
    // how large they are before any is read
    let mut pixels = 0;
    for file in files {
        let (w, h) = open(file)?.into_dimensions().map_err(said)?;
        pixels += u64::from(w) * u64::from(h);
        if w.max(h) > SIDE || pixels > PIXELS {
            return Err(said(format!("a picture of {w}x{h}")));
        }
    }
    files.iter().map(|file| {
        let mut img = open(file)?.decode().map_err(said)?.into_rgba8();
        // its colors multiplied with its alpha
        for p in img.pixels_mut() {
            let [r, g, b, a] = p.0;
            let k = |v: u8| (u16::from(v) * u16::from(a) / 255) as u8;
            p.0 = [k(r), k(g), k(b), a];
        }
        if SMALLER > 1.0 {
            let less = |v: u32| ((v as f32 / SMALLER) as u32).max(1);
            img = image::imageops::resize(&img, less(img.width()), less(img.height()), image::imageops::FilterType::Triangle);
        }
        Ok(ColorImage::from_rgba_premultiplied([img.width() as usize, img.height() as usize], img.as_raw()))
    }).collect()
}

/// `n` things of `size` bytes at `from` in its memory.
fn part(memory: &[u8], from: usize, n: usize, size: usize) -> Result<&[u8], String> {
    n.checked_mul(size).and_then(|n| memory.get(from..from.checked_add(n)?)).ok_or_else(|| said("address"))
}

fn numbers(memory: &[u8], from: usize, n: usize) -> Result<Vec<usize>, String> {
    Ok(part(memory, from, n, 4)?.as_chunks().0.iter().map(|b| u32::from_le_bytes(*b) as usize).collect())
}

/// In words for everybody; what exactly is for whoever makes the file.
fn said(e: impl std::fmt::Display) -> String {
    eprintln!("scene file: {e}");
    t("ไฟล์ฉากนี้ใช้ไม่ได้").into()
}

impl Module {
    /// Takes a moment when there are pictures.
    pub fn open(file: &Path, seed: u32) -> Result<Self, String> {
        Self::new(&std::fs::read(file).map_err(|_| format!("{} {}", t("ไม่พบไฟล์"), file.display()))?, seed)
    }

    fn new(bytes: &[u8], seed: u32) -> Result<Self, String> {
        let mut config = Config::default();
        config.consume_fuel(true);
        let engine = Engine::new(&config);
        let module = wasmi::Module::new(&engine, bytes).map_err(said)?;
        let mut store = Store::new(&engine, StoreLimitsBuilder::new().memory_size(MEMORY).build());
        store.limiter(|l| l);
        store.set_fuel(STEPS).map_err(said)?;
        // nothing is given to it: one that asks for anything does not start
        let scene = Linker::new(&engine).instantiate_and_start(&mut store, &module).map_err(said)?;
        let version = scene.get_typed_func::<(), u32>(&store, "uk_scene_version").map_err(said)?.call(&mut store, ()).map_err(said)?;
        if version != VERSION {
            return Err(said(format!("version {version}")));
        }
        scene.get_typed_func::<u32, ()>(&store, "uk_scene_start").map_err(said)?.call(&mut store, seed).map_err(said)?;
        let levels = scene.get_typed_func::<(), u32>(&store, "uk_scene_levels").map_err(said)?.call(&mut store, ()).map_err(said)? as usize;
        let draw = scene.get_typed_func(&store, "uk_scene_draw").map_err(said)?;
        let memory = scene.get_memory(&store, "memory").ok_or_else(|| said("memory"))?;
        let at = scene.get_typed_func::<(), u32>(&store, "uk_scene_pictures").map_err(said)?.call(&mut store, ()).map_err(said)? as usize;
        let all = memory.data(&store);
        let n = numbers(all, at, 1)?[0];
        if n > PICTURES {
            return Err(said(format!("{n} pictures")));
        }
        let places = numbers(all, at, 1 + 2 * n)?;
        let files = places[1..].as_chunks::<2>().0.iter().map(|&[from, n]| part(all, from, n, 1)).collect::<Result<Vec<_>, String>>()?;
        let read = decode(&files)?;
        Ok(Module { store, memory, draw, levels, read, pictures: Vec::new() })
    }

    /// Before the first picture. `texture` makes one.
    pub fn show(&mut self, mut texture: impl FnMut(&str, ColorImage) -> TextureHandle) {
        self.pictures = self.read.drain(..).map(|img| texture("scene", img)).collect();
    }

    /// The picture `t` seconds in, `dt` after the last, over `rect`. `ppp`: pixels of the screen to a point.
    pub fn draw(&mut self, rect: Rect, ppp: f32, heard: &Levels, t: f32, dt: f32) -> Result<Vec<Mesh>, String> {
        let bytes: Vec<u8> = heard.iter().flat_map(|l| l.to_le_bytes()).collect();
        self.memory.write(&mut self.store, self.levels, &bytes).map_err(said)?;
        self.store.set_fuel(STEPS).map_err(said)?;
        let made = self.draw.call(&mut self.store, (rect.width() * ppp, rect.height() * ppp, t, dt)).map_err(said)?;
        let all = self.memory.data(&self.store);
        let words = numbers(all, made as usize, 6)?;
        if words[1] > VERTICES || words[3] > VERTICES * 6 || words[5] > PARTS {
            return Err(said("size"));
        }
        let mut vertices = part(all, words[0], words[1], VERTEX)?.as_chunks::<VERTEX>().0;
        let mut indices = part(all, words[2], words[3], 4)?.as_chunks::<4>().0;
        // the picture, how many vertices, how many indices
        let parts = numbers(all, words[4], words[5] * 3)?;
        parts.as_chunks::<3>().0.iter().map(|&[picture, v, i]| {
            let of = if picture == 0 { None } else { Some(self.pictures.get(picture - 1).ok_or_else(|| said("no such picture"))?.id()) };
            let (some, rest) = vertices.split_at_checked(v).ok_or_else(|| said("part"))?;
            let (three, more) = indices.split_at_checked(i).filter(|_| i % 3 == 0).ok_or_else(|| said("part"))?;
            (vertices, indices) = (rest, more);
            let mut mesh = Mesh::with_texture(of.unwrap_or(TextureId::default()));
            mesh.vertices.extend(some.iter().map(|v| {
                let f = |i: usize| f32::from_le_bytes([v[i], v[i + 1], v[i + 2], v[i + 3]]);
                let uv = if of.is_some() { egui::pos2(f(8), f(12)) } else { WHITE_UV };
                Vertex { pos: rect.min + egui::vec2(f(0), f(4)) / ppp, uv, color: Color32::from_rgba_premultiplied(v[16], v[17], v[18], v[19]) }
            }));
            mesh.indices.extend(three.iter().map(|b| u32::from_le_bytes(*b)));
            if !mesh.is_valid() || mesh.vertices.iter().any(|v| !v.pos.is_finite() || !v.uv.is_finite()) {
                return Err(said("shape"));
            }
            Ok(mesh)
        }).collect()
    }
}

/// `visualizer.ukbg` of that repository.
#[cfg(test)]
pub const EXAMPLE: &[u8] = include_bytes!("../assets/test/visualizer.ukbg");

#[cfg(test)]
mod tests {
    use super::*;
    use egui::pos2;

    #[test]
    fn draws_what_the_file_says() {
        let ctx = egui::Context::default();
        for size in [[1920.0, 1080.0], [1080.0, 1920.0], [300.0, 200.0]] {
            let mut m = Module::new(EXAMPLE, 7).unwrap();
            m.show(|name, img| ctx.load_texture(name, img, Default::default()));
            assert!(m.pictures.len() == 1 && m.pictures[0].resolution() == [256, 128]);
            let rect = Rect::from_min_size(pos2(50.0, -20.0), size.into());
            let quiet = m.draw(rect, 2.0, &[0.0; 128], 1.0, 0.03).unwrap();
            // colors over the whole, dust with the picture of the lights, then the bars
            let all: Vec<TextureId> = quiet.iter().map(|m| m.texture_id).collect();
            assert_eq!(all, [TextureId::default(), m.pictures[0].id(), TextureId::default()]);
            assert!(quiet[0].calc_bounds().contains_rect(rect.shrink(0.1)) && quiet[0].vertices[0].uv == WHITE_UV, "{size:?}");
            assert!(quiet[1].vertices.iter().all(|v| (0.0..=1.0).contains(&v.uv.x) && (0.0..=1.0).contains(&v.uv.y)));
            let top = |all: &[Mesh]| all[2].vertices.iter().filter(|v| v.color.a() == 255 && v.color.g() > 9).map(|v| v.pos.y).fold(f32::MAX, f32::min);
            let loud = (0..30).map(|i| m.draw(rect, 2.0, &[1.0; 128], 1.0 + i as f32 / 30.0, 1.0 / 30.0).unwrap()).last().unwrap();
            assert!(top(&loud) < top(&quiet) - size[1] * 0.3, "{size:?}");
        }
    }

    #[test]
    fn brings_good_pictures_only() {
        let png = |w, h| {
            let mut file = Cursor::new(Vec::new());
            image::DynamicImage::new_rgba8(w, h).write_to(&mut file, image::ImageFormat::Png).unwrap();
            file.into_inner()
        };
        assert!(decode(&[&png(SIDE, 2)]).is_ok() && decode(&[&png(SIDE + 1, 2)]).is_err() && decode(&[b"GIF89a"]).is_err());
        let mut bad = EXAMPLE.to_vec();
        let at = bad.windows(4).rposition(|w| w == b"WEBP").unwrap();
        bad[at] = b'X';
        assert!(Module::new(&bad, 1).is_err());
    }

    /// By hand, as no compiler is at hand: a module whose `uk_scene_draw` has this body.
    fn made_of(body: &[u8], pages: u8) -> Vec<u8> {
        let section = |id: u8, content: Vec<u8>| [vec![id, content.len() as u8], content].concat();
        let name = |n: &str, kind: u8, i: u8| [vec![n.len() as u8], n.as_bytes().to_vec(), vec![kind, i]].concat();
        let code = |b: &[u8]| [vec![b.len() as u8 + 2, 0], b.to_vec(), vec![0x0b]].concat();
        let exports = [name("memory", 2, 0), name("uk_scene_version", 0, 0), name("uk_scene_start", 0, 1), name("uk_scene_levels", 0, 2), name("uk_scene_draw", 0, 3), name("uk_scene_pictures", 0, 2)];
        [
            b"\0asm\x01\0\0\0".to_vec(),
            section(1, vec![3, 0x60, 0, 1, 0x7f, 0x60, 1, 0x7f, 0, 0x60, 4, 0x7d, 0x7d, 0x7d, 0x7d, 1, 0x7f]),
            section(3, vec![4, 0, 1, 0, 2]),
            section(5, vec![1, 0, pages]),
            section(7, [vec![6], exports.concat()].concat()),
            section(10, [vec![4], code(&[0x41, 1]), code(&[]), code(&[0x41, 0]), code(body)].concat()),
        ]
        .concat()
    }

    #[test]
    fn a_bad_file_is_stopped() {
        let rect = Rect::from_min_size(pos2(0.0, 0.0), [100.0, 100.0].into());
        let run = |body: &[u8]| Module::new(&made_of(body, 1), 1).unwrap().draw(rect, 1.0, &[1.0; 128], 0.0, 0.0);
        assert!(run(&[0x03, 0x40, 0x0c, 0, 0x0b, 0x41, 0]).is_err(), "never ends");
        assert!(run(&[0]).is_err(), "gives up");
        assert!(run(&[0x41, 0x7f]).is_err(), "outside its memory");
        // the levels, 1.0 each, as addresses and sizes
        assert!(run(&[0x41, 0]).is_err(), "too much");
        assert!(run(&[0x41, 0x80, 0x08]).unwrap().is_empty(), "nothing at all is fine");
        assert!(Module::new(b"<html>", 1).is_err() && Module::new(&EXAMPLE[..9000], 1).is_err());
        // more memory than there is for it: 1600 pages are 100 MB
        let mut big = made_of(&[0x41, 0], 1);
        let at = big.windows(5).position(|w| w == [5, 3, 1, 0, 1]).unwrap();
        big.splice(at..at + 5, [5, 4, 1, 0, 0xc0, 0x0c]);
        assert!(Module::new(&big, 1).is_err());
    }
}
