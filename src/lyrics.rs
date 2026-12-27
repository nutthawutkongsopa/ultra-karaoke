//! Lyric line rasterizer. egui does no text shaping (Thai marks would stack wrong), so lines are
//! shaped by cosmic-text and drawn into two images: unsung and sung. The UI wipes between them.

use cosmic_text::{Attrs, Buffer, Color, Family, FontSystem, Metrics, Shaping, SwashCache, Weight};

const OUTLINE: i32 = 3;

pub struct Rendered {
    pub w: usize,
    pub h: usize,
    pub unsung: Vec<u8>, // RGBA
    pub sung: Vec<u8>,
    /// x (px) where each char starts, plus the line end; monotonic.
    pub char_x: Vec<f32>,
}

/// Built in (OFL, `assets/fonts/OFL.txt`), so every machine shows the same Thai and Latin.
const FONT: &str = "Noto Sans Thai";
const REGULAR: &[u8] = include_bytes!("../assets/fonts/NotoSansThai-Regular.ttf");
/// Lyrics are always bold.
const BOLD: &[u8] = include_bytes!("../assets/fonts/NotoSansThai-Bold.ttf");

/// Make it the UI font (lyrics keep their own setting); egui's fonts stay behind it for symbols and emoji.
pub fn ui_font(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    fonts.font_data.insert(FONT.into(), std::sync::Arc::new(egui::FontData::from_static(REGULAR)));
    fonts.families.entry(egui::FontFamily::Proportional).or_default().insert(0, FONT.into());
    // columns of digits stay monospaced, Thai falls through to it
    fonts.families.entry(egui::FontFamily::Monospace).or_default().push(FONT.into());
    ctx.set_fonts(fonts);
}

/// Lyric look: font family ("" = the app's own font) and RGB colors.
#[derive(Clone, PartialEq)]
pub struct Style {
    pub family: String,
    pub fill: [u8; 3],
    pub outline: [u8; 3],
    pub sung_fill: [u8; 3],
    pub sung_outline: [u8; 3],
}

impl Default for Style {
    fn default() -> Self {
        Style {
            family: String::new(),
            fill: [255, 255, 255],
            outline: [10, 20, 90],
            sung_fill: [40, 110, 255],
            sung_outline: [255, 255, 255],
        }
    }
}

pub struct Renderer {
    pub fonts: FontSystem,
    cache: SwashCache,
}

impl Renderer {
    pub fn new() -> Self {
        let mut fonts = FontSystem::new();
        #[cfg(target_os = "android")]
        {
            // fontdb does not know where Android keeps its fonts
            // (the serif ones are left out, or they get picked for what this one lacks)
            for f in std::fs::read_dir("/system/fonts").into_iter().flatten().flatten() {
                if !f.file_name().to_string_lossy().contains("Serif") {
                    let _ = fonts.db_mut().load_font_file(f.path());
                }
            }
        }
        // the system's copy would be picked over ours, and it often has no Latin
        let db = fonts.db_mut();
        let system: Vec<_> = db.faces().filter(|f| f.families.iter().any(|(n, _)| n == FONT)).map(|f| f.id).collect();
        for id in system {
            db.remove_face(id);
        }
        db.load_font_data(BOLD.to_vec());
        Renderer { fonts, cache: SwashCache::new() }
    }

    /// Font family names installed on the system (for the settings picker).
    pub fn families(&mut self) -> Vec<String> {
        let mut v: Vec<String> =
            self.fonts.db_mut().faces().flat_map(|f| f.families.iter().map(|(n, _)| n.clone())).collect();
        v.sort();
        v.dedup();
        v
    }

    fn shape(&mut self, text: &str, px: f32, family: &str) -> Buffer {
        let mut b = Buffer::new(&mut self.fonts, Metrics::new(px, px * 1.5));
        b.set_size(None, None);
        let fam = Family::Name(if family.is_empty() { FONT } else { family });
        b.set_text(text, &Attrs::new().family(fam).weight(Weight::BOLD), Shaping::Advanced, None);
        b.shape_until_scroll(&mut self.fonts, false);
        b
    }

    fn width(b: &Buffer) -> f32 {
        b.layout_runs().map(|r| r.line_w).fold(0.0, f32::max)
    }

    /// Render `text` at `px`, shrunk so it fits `max_w`.
    pub fn render(&mut self, text: &str, mut px: f32, max_w: f32, st: &Style) -> Rendered {
        let mut b = self.shape(text, px, &st.family);
        let w0 = Self::width(&b);
        if w0 > max_w - 2.0 * OUTLINE as f32 && w0 > 0.0 {
            px *= (max_w - 2.0 * OUTLINE as f32) / w0;
            b = self.shape(text, px, &st.family);
        }
        let pad = OUTLINE + 1;
        let w = (Self::width(&b).ceil() as i32 + 2 * pad).max(1) as usize;
        let h = ((px * 1.5).ceil() as i32 + 2 * pad) as usize;

        let mut mask = vec![0u8; w * h];
        b.draw(&mut self.fonts, &mut self.cache, Color::rgb(255, 255, 255), |x, y, gw, gh, c| {
            for yy in y..y + gh as i32 {
                for xx in x..x + gw as i32 {
                    let (px, py) = (xx + pad, yy + pad);
                    if px >= 0 && py >= 0 && (px as usize) < w && (py as usize) < h {
                        let m = &mut mask[py as usize * w + px as usize];
                        *m = (*m).max(c.a());
                    }
                }
            }
        });
        let outline = dilate(&mask, w, h, OUTLINE);
        let unsung = compose(&mask, &outline, st.fill, st.outline);
        let sung = compose(&mask, &outline, st.sung_fill, st.sung_outline);

        // char start x from glyph clusters (byte ranges); marks share their base's cluster
        let mut char_x = Vec::new();
        let glyphs: Vec<_> = b.layout_runs().flat_map(|r| r.glyphs.to_vec()).collect();
        let mut last = 0.0f32;
        for (bi, _) in text.char_indices() {
            if let Some(g) = glyphs.iter().filter(|g| g.start <= bi && bi < g.end).min_by(|a, b| a.x.total_cmp(&b.x)) {
                last = last.max(g.x);
            }
            char_x.push(last + pad as f32);
        }
        char_x.push((Self::width(&b) + pad as f32).max(last + pad as f32));
        Rendered { w, h, unsung, sung, char_x }
    }
}

fn dilate(m: &[u8], w: usize, h: usize, r: i32) -> Vec<u8> {
    let mut out = vec![0u8; w * h];
    for y in 0..h as i32 {
        for x in 0..w as i32 {
            let mut v = 0;
            for dy in -r..=r {
                for dx in -r..=r {
                    if dx * dx + dy * dy > r * r {
                        continue;
                    }
                    let (sx, sy) = (x + dx, y + dy);
                    if sx >= 0 && sy >= 0 && (sx as usize) < w && (sy as usize) < h {
                        v = v.max(m[sy as usize * w + sx as usize]);
                    }
                }
            }
            out[y as usize * w + x as usize] = v;
        }
    }
    out
}

fn compose(fill: &[u8], outline: &[u8], fc: [u8; 3], oc: [u8; 3]) -> Vec<u8> {
    let mut out = Vec::with_capacity(fill.len() * 4);
    for (&f, &o) in fill.iter().zip(outline) {
        let a = f as u32;
        let mix = |i: usize| ((fc[i] as u32 * a + oc[i] as u32 * (255 - a)) / 255) as u8;
        out.extend_from_slice(&[mix(0), mix(1), mix(2), o.max(f)]);
    }
    out
}

/// Wipe position (px) at `tick` for a line with per-char `ticks` (len = chars + 1).
pub fn wipe_x(ticks: &[u32], char_x: &[f32], tick: u32) -> f32 {
    let n = ticks.len().min(char_x.len());
    if n == 0 || tick < ticks[0] {
        return 0.0;
    }
    let mut j = 0;
    while j < n - 1 {
        // Thai marks share their base's x: the whole cluster fills over the time of all its chars,
        // or the color would wait at the letter's left edge while the marks take their turns
        let mut k = j + 1;
        while k < n - 1 && char_x[k] <= char_x[j] {
            k += 1;
        }
        let (t0, t1) = (ticks[j], ticks[k]);
        if tick < t1 {
            let f = if t1 > t0 && t1 != u32::MAX { (tick - t0) as f32 / (t1 - t0) as f32 } else { 0.0 };
            return char_x[j] + (char_x[k] - char_x[j]) * f.clamp(0.0, 1.0);
        }
        j = k;
    }
    char_x[n - 1]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wipe() {
        let xs = [0.0, 10.0, 20.0, 30.0];
        let t = [100, 200, 200, 400];
        assert_eq!(wipe_x(&t, &xs, 50), 0.0);
        assert_eq!(wipe_x(&t, &xs, 150), 5.0);
        assert_eq!(wipe_x(&t, &xs, 300), 25.0);
        assert_eq!(wipe_x(&t, &xs, 999), 30.0);
        assert_eq!(wipe_x(&[0, u32::MAX], &[0.0, 10.0], 5), 0.0);
        // a letter with two marks fills steadily from its first tick
        assert_eq!(wipe_x(&[0, 100, 200, 300], &[0.0, 0.0, 0.0, 12.0], 150), 6.0);
    }

    #[test]
    fn default_font_is_built_in() {
        let mut r = Renderer::new();
        let b = r.shape("Love กี่", 40.0, "");
        for g in b.layout_runs().flat_map(|l| l.glyphs) {
            let face = r.fonts.db().face(g.font_id).unwrap();
            assert_eq!(face.families[0].0, FONT);
            assert!(matches!(face.source, cosmic_text::fontdb::Source::Binary(_)));
        }
    }

    #[test]
    fn thai_marks_share_base_x() {
        let mut r = Renderer::new();
        let out = r.render("กี่", 40.0, 2000.0, &Style::default());
        assert_eq!(out.char_x.len(), 4);
        // สระอี and ไม้เอก are combining: no advance past ก
        assert!(out.char_x[1] - out.char_x[0] < 25.0);
        assert!(out.char_x[3] > out.char_x[0]);
        assert!(out.unsung.iter().skip(3).step_by(4).any(|&a| a > 0), "rendered nothing (no fonts?)");
    }
}
