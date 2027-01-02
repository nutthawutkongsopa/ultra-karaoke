//! A background in a file of its own (`.ukbg`): WebAssembly, the same file for every system. It only works out
//! shapes and colors, which are drawn like those of the scenes built in. It reaches nothing of the computer, and
//! one that hangs or wants too much is stopped. An example is in `scenes/ribbons`.

use crate::i18n::t;
use crate::spectrum::Levels;
use egui::epaint::{Vertex, WHITE_UV};
use egui::{Color32, Mesh, Rect};
use std::path::Path;
use wasmi::{Config, Engine, Linker, Memory, Store, StoreLimits, StoreLimitsBuilder, TypedFunc};

const VERSION: u32 = 1;
/// Steps one picture may take; the ribbons take 10 million, 5 ms on a laptop of 2018.
const STEPS: u64 = 60_000_000;
const MEMORY: usize = 64 << 20;
const VERTICES: usize = 300_000;
/// Bytes of a vertex: place, place in a picture (not used yet), color.
const VERTEX: usize = 20;

pub fn is_module(p: &Path) -> bool {
    p.extension().is_some_and(|e| e.eq_ignore_ascii_case("ukbg"))
}

pub struct Module {
    store: Store<StoreLimits>,
    memory: Memory,
    draw: TypedFunc<(f32, f32, f32, f32), u32>,
    levels: usize,
}

/// In words for everybody; what exactly is for whoever makes the file.
fn said(e: impl std::fmt::Display) -> String {
    eprintln!("scene file: {e}");
    t("ไฟล์ฉากนี้ใช้ไม่ได้").into()
}

impl Module {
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
        Ok(Module { store, memory, draw, levels })
    }

    /// The picture `t` seconds in, `dt` after the last, over `rect`. `ppp`: pixels of the screen to a point.
    pub fn draw(&mut self, rect: Rect, ppp: f32, heard: &Levels, t: f32, dt: f32) -> Result<Mesh, String> {
        let bytes: Vec<u8> = heard.iter().flat_map(|l| l.to_le_bytes()).collect();
        self.memory.write(&mut self.store, self.levels, &bytes).map_err(said)?;
        self.store.set_fuel(STEPS).map_err(said)?;
        let made = self.draw.call(&mut self.store, (rect.width() * ppp, rect.height() * ppp, t, dt)).map_err(said)?;
        let all = self.memory.data(&self.store);
        let part = |from: usize, n: usize, size: usize| n.checked_mul(size).and_then(|n| all.get(from..from.checked_add(n)?)).ok_or_else(|| said("address"));
        let number = |b: &[u8; 4]| u32::from_le_bytes(*b) as usize;
        let words: Vec<usize> = part(made as usize, 4, 4)?.as_chunks().0.iter().map(number).collect();
        if words[1] > VERTICES || words[3] > VERTICES * 6 || words[3] % 3 != 0 {
            return Err(said("size"));
        }
        let mut mesh = Mesh::default();
        mesh.vertices.extend(part(words[0], words[1], VERTEX)?.as_chunks::<VERTEX>().0.iter().map(|v| {
            let f = |i: usize| f32::from_le_bytes([v[i], v[i + 1], v[i + 2], v[i + 3]]) / ppp;
            Vertex { pos: rect.min + egui::vec2(f(0), f(4)), uv: WHITE_UV, color: Color32::from_rgba_premultiplied(v[16], v[17], v[18], v[19]) }
        }));
        mesh.indices.extend(part(words[2], words[3], 4)?.as_chunks().0.iter().map(|b| number(b) as u32));
        if !mesh.is_valid() || mesh.vertices.iter().any(|v| !v.pos.is_finite()) {
            return Err(said("shape"));
        }
        Ok(mesh)
    }
}

#[cfg(test)]
pub const RIBBONS: &[u8] = include_bytes!("../assets/backgrounds/ribbons.ukbg");

#[cfg(test)]
mod tests {
    use super::*;
    use egui::pos2;

    #[test]
    fn draws_what_the_file_says() {
        let mut m = Module::new(RIBBONS, 7).unwrap();
        for size in [[1920.0, 1080.0], [1080.0, 1920.0], [300.0, 200.0]] {
            let rect = Rect::from_min_size(pos2(50.0, -20.0), size.into());
            let quiet = m.draw(rect, 2.0, &[0.0; 128], 1.0, 0.03).unwrap();
            assert!(quiet.vertices.len() > 10_000 && quiet.calc_bounds().contains_rect(rect.shrink(0.1)), "{size:?}");
            let light = |mesh: &Mesh| mesh.vertices.iter().map(|v| u64::from(v.color.r())).sum::<u64>();
            let loud = (0..30).map(|i| m.draw(rect, 2.0, &[1.0; 128], 1.0 + i as f32 / 30.0, 1.0 / 30.0).unwrap()).last().unwrap();
            assert!(light(&loud) * 10 > light(&quiet) * 11, "{size:?}");
            m.draw(rect, 2.0, &[0.0; 128], 2.0, 9.0).unwrap();
        }
    }

    /// By hand, as no compiler is at hand: a module whose `uk_scene_draw` has this body.
    fn made_of(body: &[u8], pages: u8) -> Vec<u8> {
        let section = |id: u8, content: Vec<u8>| [vec![id, content.len() as u8], content].concat();
        let name = |n: &str, kind: u8, i: u8| [vec![n.len() as u8], n.as_bytes().to_vec(), vec![kind, i]].concat();
        let code = |b: &[u8]| [vec![b.len() as u8 + 2, 0], b.to_vec(), vec![0x0b]].concat();
        let exports = [name("memory", 2, 0), name("uk_scene_version", 0, 0), name("uk_scene_start", 0, 1), name("uk_scene_levels", 0, 2), name("uk_scene_draw", 0, 3)];
        [
            b"\0asm\x01\0\0\0".to_vec(),
            section(1, vec![3, 0x60, 0, 1, 0x7f, 0x60, 1, 0x7f, 0, 0x60, 4, 0x7d, 0x7d, 0x7d, 0x7d, 1, 0x7f]),
            section(3, vec![4, 0, 1, 0, 2]),
            section(5, vec![1, 0, pages]),
            section(7, [vec![5], exports.concat()].concat()),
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
        assert!(run(&[0x41, 0x80, 0x08]).unwrap().vertices.is_empty(), "nothing at all is fine");
        assert!(Module::new(b"<html>", 1).is_err() && Module::new(&RIBBONS[..9000], 1).is_err());
        // more memory than there is for it: 1600 pages are 100 MB
        let mut big = made_of(&[0x41, 0], 1);
        let at = big.windows(5).position(|w| w == [5, 3, 1, 0, 1]).unwrap();
        big.splice(at..at + 5, [5, 4, 1, 0, 0xc0, 0x0c]);
        assert!(Module::new(&big, 1).is_err());
    }
}
