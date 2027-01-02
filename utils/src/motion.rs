//! The player's moving backgrounds as the pictures of a video: the same scenes, drawn by the processor.

use crate::scenes::Scene;
use crate::spectrum::{self, Levels};
use crate::video::Size;
use crate::raster;
use egui::{Color32, ColorImage, Context, LayerId, Pos2, RawInput, Rect, TextureHandle, TextureId, vec2};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

const FPS: f64 = 30.0;

pub struct Motion {
    ctx: Context,
    scene: Scene,
    images: HashMap<TextureId, Arc<ColorImage>>,
    _textures: Vec<TextureHandle>,
    frames: usize,
    size: Size,
    picture: ColorImage,
}

impl Motion {
    /// `path`: one of `scenes::ALL` or a file. Takes the time its pictures need to be read.
    pub fn new(path: &str, size: Size) -> Result<Self, String> {
        let ctx = Context::default();
        // nothing but the one white pixel of the fonts' picture is used
        let mut images = HashMap::from([(TextureId::default(), Arc::new(ColorImage::filled([1, 1], Color32::WHITE)))]);
        let mut textures = Vec::new();
        let mut scene = Scene::new(path, || {}).bare();
        if let Some(e) = scene.failure() {
            return Err(e.into());
        }
        while !scene.ready(|name, img| {
            let img = Arc::new(img);
            let tex = ctx.load_texture(name, egui::ImageData::Color(img.clone()), Default::default());
            images.insert(tex.id(), img);
            textures.push(tex.clone());
            tex
        }) {
            std::thread::sleep(Duration::from_millis(5));
        }
        Ok(Motion { ctx, scene, images, _textures: textures, frames: 0, size, picture: ColorImage::default() })
    }

    /// 1/30 s further; as RGBA with `words` (straight alpha, as large) on top.
    pub fn frame(&mut self, levels: &Levels, words: &[u8]) -> Result<&[u8], String> {
        let shapes = self.step(levels);
        if let Some(e) = self.scene.failure() {
            return Err(e.into());
        }
        self.picture = ColorImage::new(self.size, raster::draw(&shapes, &self.images, Pos2::ZERO, self.size, usize::MAX, true));
        for (p, w) in self.picture.pixels_mut().iter_mut().zip(words.as_chunks::<4>().0) {
            if w[3] > 0 {
                let (a, under) = (u32::from(w[3]), p.to_array());
                let [r, g, b] = [0, 1, 2].map(|i| ((u32::from(w[i]) * a + u32::from(under[i]) * (255 - a) + 127) / 255) as u8);
                *p = Color32::from_rgb(r, g, b);
            }
        }
        Ok(self.picture.as_raw())
    }

    fn step(&mut self, levels: &Levels) -> Vec<egui::ClippedPrimitive> {
        self.frames += 1;
        let now = self.frames as f64 / FPS;
        let rect = Rect::from_min_size(Pos2::ZERO, vec2(self.size[0] as f32, self.size[1] as f32));
        let input = RawInput { screen_rect: Some(rect), ..Default::default() };
        let mut out = self.ctx.run_ui(input, |ui| {
            let painter = ui.ctx().layer_painter(LayerId::background());
            self.scene.draw(&painter, rect, levels, now);
        });
        out.textures_delta.clear(); // the pictures are kept by the scene
        self.ctx.tessellate(out.shapes, out.pixels_per_point)
    }
}

/// What a scene looks like some seconds into a song.
pub fn still(path: &str, size: Size) -> Result<ColorImage, String> {
    let (mut m, levels) = (Motion::new(path, size)?, spectrum::example());
    for _ in 0..90 {
        m.step(&levels);
    }
    m.frame(&levels, &[])?;
    Ok(m.picture)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::video::{TALL, WIDE};

    #[test]
    fn scenes_as_pictures() {
        let file = std::env::temp_dir().join(format!("uk-scene-{}-{}.ukbg", std::process::id(), env!("CARGO_PKG_NAME")));
        std::fs::write(&file, crate::module::RIBBONS).unwrap();
        for path in crate::scenes::ALL.map(|s| s.0).into_iter().chain(file.to_str()) {
            let [w, h] = WIDE;
            let m = still(path, WIDE).unwrap();
            let lit = m.pixels().iter().filter(|p| u32::from(p.r()) + u32::from(p.g()) + u32::from(p.b()) > 40).count();
            assert!(m.resolution() == [w, h] && lit > w * h / 50, "{path}: {lit}");
        }
        std::fs::write(&file, "no scene").unwrap();
        assert!(still(file.to_str().unwrap(), WIDE).is_err());
        let _ = std::fs::remove_file(&file);
        // words cover the scene, and where there are none it shows
        let mut m = Motion::new(":neon-grid", TALL).unwrap();
        let mut words = vec![0; TALL[0] * TALL[1] * 4];
        words[..8].copy_from_slice(&[255, 255, 255, 255, 10, 20, 30, 0]);
        let px = m.frame(&[0.0; 128], &words).unwrap();
        assert!(px[..4] == [255; 4] && px[4..8] != [10, 20, 30, 255] && px[7] == 255, "{:?}", &px[..8]);
    }
}
