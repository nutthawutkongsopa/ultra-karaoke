//! Export the timed lyrics as a karaoke video. The picture is laid out and drawn with the player's
//! own lyric renderer, so it looks like the stage; ffmpeg lays it over the background and encodes.

use crate::backdrop::{self, Scene};
use crate::motion::Motion;
use crate::{page, scenes};
use crate::lyrics::{self, Rendered, Renderer, Style};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::rc::Rc;

/// Width and height of the picture.
pub type Size = [usize; 2];
pub const WIDE: Size = [1920, 1080];
pub const TALL: Size = [1080, 1920];
const W: usize = WIDE[0];
const H: usize = WIDE[1];
const FPS: f64 = 30.0;
const MARGIN: f32 = 40.0;
/// At the sides of a tall picture.
const TALL_MARGIN: f32 = 60.0;
const GOLD: [u8; 3] = [255, 205, 70];

/// Progress of a long job: a short label and, when known, 0..1.
pub type Progress<'a> = &'a dyn Fn(&str, f32);

/// A lyric line and the second each of its chars starts, plus one more for the line end.
pub struct Cue {
    pub text: String,
    pub times: Vec<f64>,
}

impl Cue {
    pub fn start(&self) -> f64 {
        self.times.first().copied().unwrap_or(f64::INFINITY)
    }

    pub fn end(&self) -> f64 {
        self.times.iter().filter(|t| t.is_finite()).fold(0.0, |m: f64, &t| m.max(t))
    }
}

/// What is sung: header, lines and the length of a beat (for the count-in).
pub struct Clip {
    pub title: String,
    pub artist: String,
    pub cues: Vec<Cue>,
    pub beat: f64,
}

/// What of the song is in the video, and how it begins and ends.
#[derive(Clone, Default)]
pub struct Cut {
    /// Only these seconds of it.
    pub part: Option<Range<f64>>,
    /// The sound comes up and goes down softly.
    pub fade: bool,
    /// The app's card for `CREDIT` seconds more.
    pub credit: bool,
}

pub const CREDIT: f64 = 4.0;

/// The player's lyric settings.
#[derive(Clone, PartialEq)]
pub struct Look {
    pub style: Style,
    /// Multiplier on the normal lyric size.
    pub scale: f32,
    /// Lines on screen: 1 or 2.
    pub lines: u8,
    /// 0 alternate left/right (2 lines), 1 left, 2 center, 3 right.
    pub align: u8,
    /// For a phone held upright: the phrase being sung is big in the middle.
    pub tall: bool,
}

impl Look {
    pub fn size(&self) -> Size {
        if self.tall { TALL } else { WIDE }
    }
}

impl Default for Look {
    fn default() -> Self {
        Look { style: Style::default(), scale: 1.0, lines: 2, align: 0, tall: false }
    }
}

#[derive(Clone, PartialEq)]
pub enum Background {
    /// The stage's own gradient.
    Gradient,
    Motion(Scene),
    /// One of the player's (`scenes::ALL`).
    Player(&'static str),
    /// A scene in a file (`module.rs`).
    File(PathBuf),
    Image(PathBuf),
    /// Animated pages, played in a random order over and over.
    Html(Vec<PathBuf>),
    Video(PathBuf),
}

impl Background {
    /// Used until something else is chosen: the song's own video, or lights that move.
    pub fn usual(video: Option<PathBuf>) -> Self {
        video.map_or(Background::Motion(Scene::Stage), Background::Video)
    }
}

/// Radio buttons for the background; `None` = `Background::usual`.
pub fn choose(ui: &mut egui::Ui, choice: &mut Option<Background>, has_video: bool) {
    if has_video && ui.radio(choice.is_none(), "วิดีโอของเพลง").clicked() {
        *choice = None;
    }
    ui.weak("ขยับตามเสียงเพลง");
    let players = |ui: &mut egui::Ui, choice: &mut Option<Background>, hears: bool| {
        for (path, name) in scenes::ALL.into_iter().filter(|s| scenes::hears(s.0) == hears) {
            if ui.radio(*choice == Some(Background::Player(path)), name).clicked() {
                *choice = Some(Background::Player(path));
            }
        }
    };
    ui.horizontal_wrapped(|ui| players(ui, choice, true));
    ui.weak("เคลื่อนไหวช้าๆ");
    ui.horizontal_wrapped(|ui| {
        for (scene, name) in backdrop::SCENES {
            let motion = Background::Motion(scene);
            let on = choice.as_ref().map_or(!has_video && Background::usual(None) == motion, |c| *c == motion);
            if ui.radio(on, name).clicked() {
                *choice = Some(motion);
            }
        }
        players(ui, choice, false);
    });
    ui.weak("อื่นๆ");
    ui.horizontal_wrapped(|ui| {
        if ui.radio(*choice == Some(Background::Gradient), "สีไล่ระดับ").clicked() {
            *choice = Some(Background::Gradient);
        }
        if ui.radio(matches!(choice, Some(Background::Image(_))), "รูปภาพ…").clicked()
            && let Some(p) = rfd::FileDialog::new().add_filter("รูปภาพ", &["jpg", "jpeg", "png", "webp"]).pick_file()
        {
            *choice = Some(Background::Image(p));
        }
        if ui.radio(matches!(choice, Some(Background::File(_))), "ไฟล์ฉาก…").on_hover_text("ฉากสำเร็จรูป .ukbg ที่ขยับตามเสียงเพลง ไม่ต้องมีเบราว์เซอร์ ส่งออกเร็วกว่า HTML").clicked()
            && let Some(p) = rfd::FileDialog::new().add_filter("ไฟล์ฉาก", &["ukbg"]).pick_file()
        {
            *choice = Some(Background::File(p));
        }
        if ui.radio(matches!(choice, Some(Background::Html(_))), "HTML…").on_hover_text("หน้าเว็บแอนิเมชัน รวมถึงวอลเปเปอร์ชนิดเว็บของ Wallpaper Engine ที่ขยับตามเสียงเพลง เลือกได้หลายไฟล์ (Ctrl/Shift+คลิก) จะสุ่มสลับวนจนจบเพลง ต้องมี Chrome หรือ Edge ในเครื่อง").clicked()
            && let Some(files) = rfd::FileDialog::new().add_filter("HTML", &["html", "htm"]).pick_files()
            && !files.is_empty()
        {
            *choice = Some(Background::Html(files));
        }
    });
    let name = |p: &Path| crate::theme::file_name(&p.to_string_lossy()).to_string();
    match choice {
        Some(Background::Image(p) | Background::File(p)) => _ = ui.weak(name(p)),
        Some(Background::Html(files)) => {
            ui.weak(match &files[..] {
                [one] => name(one),
                _ => format!("สุ่มวน {} ไฟล์: {}", files.len(), files.iter().map(|p| name(p)).collect::<Vec<_>>().join(", ")),
            });
        }
        _ => {}
    }
}

/// One picture on the screen: the first `wipe` columns show the sung colors.
pub struct Item {
    image: Rc<Rendered>,
    x: i32,
    y: i32,
    wipe: i32,
    /// 0..=255 of its light.
    alpha: u8,
    /// Times its own size.
    scale: f32,
}

/// Rows of a line that is too wide for one: the size of the letters and the chars of each.
type Fold = (f32, Vec<Range<usize>>);

/// Lays out and draws frames; keeps the lines it has already rendered.
pub struct Stage {
    renderer: Renderer,
    pub look: Look,
    /// Lines sung from this second on are not shown: the video ends here.
    pub until: f64,
    /// The app's card comes up at this second.
    pub credit: f64,
    cache: HashMap<String, Rc<Rendered>>,
    folds: HashMap<String, Fold>,
}

/// Where a line too wide for one row goes on in a second: the end of the first and the start of the other, in
/// chars. `char_x` is where each char stands.
fn fold(text: &str, char_x: &[f32]) -> Option<(usize, usize)> {
    use icu_segmenter::{LineSegmenter, options::LineBreakOptions};
    let chars: Vec<char> = text.chars().collect();
    let all = char_x.last()?;
    let segmenter = LineSegmenter::new_lstm(LineBreakOptions::default());
    let breaks = segmenter.segment_str(text).map(|byte| text[..byte].chars().count());
    let rows = breaks.filter_map(|to| {
        let from = chars[..to].iter().rposition(|c| !c.is_whitespace())? + 1;
        if to >= chars.len() {
            return None;
        }
        let widest = char_x[from].max(all - char_x[to]);
        // rather where the singer pauses than exactly in the middle
        Some((if from < to { widest } else { widest + all * 0.15 }, (from, to)))
    });
    rows.min_by(|a, b| a.0.total_cmp(&b.0)).map(|r| r.1)
}

/// A box with corners of `r`.
fn plate(w: usize, h: usize, r: f32, [red, green, blue]: [u8; 3]) -> Rendered {
    let mut rgba = Vec::with_capacity(w * h * 4);
    for y in 0..h {
        for x in 0..w {
            let off = |v: usize, n: usize| (r - v as f32 - 0.5).max(v as f32 + 0.5 - (n as f32 - r)).max(0.0);
            let d = off(x, w).hypot(off(y, h));
            rgba.extend_from_slice(&[red, green, blue, ((r.max(0.5) + 0.5 - d).clamp(0.0, 1.0) * 255.0) as u8]);
        }
    }
    still(w, h, rgba)
}

/// A picture that is never wiped.
fn still(w: usize, h: usize, rgba: Vec<u8>) -> Rendered {
    Rendered { w, h, unsung: rgba, sung: Vec::new(), char_x: Vec::new() }
}

fn ms(secs: f64) -> u32 {
    (secs * 1000.0) as u32 // infinity saturates to "never"
}

/// A count-in dot, shaped like any other picture.
fn dot() -> Rendered {
    let n = 34;
    let mut rgba = Vec::with_capacity(n * n * 4);
    for y in 0..n {
        for x in 0..n {
            let d = ((x as f32 - 16.5).powi(2) + (y as f32 - 16.5).powi(2)).sqrt();
            let a = ((16.0 - d).clamp(0.0, 1.0) * 255.0) as u8;
            rgba.extend_from_slice(&[GOLD[0], GOLD[1], GOLD[2], a]);
        }
    }
    Rendered { w: n, h: n, unsung: rgba.clone(), sung: rgba, char_x: Vec::new() }
}

impl Stage {
    pub fn new(look: Look) -> Self {
        Stage { renderer: Renderer::new(), look, until: f64::INFINITY, credit: f64::INFINITY, cache: HashMap::new(), folds: HashMap::new() }
    }

    pub fn set_look(&mut self, look: Look) {
        if self.look != look {
            self.look = look;
            self.cache.clear();
            self.folds.clear();
        }
    }

    pub fn families(&mut self) -> Vec<String> {
        self.renderer.families()
    }

    fn text(&mut self, key: String, text: &str, px: f32, style: Option<&Style>) -> Rc<Rendered> {
        let (renderer, look) = (&mut self.renderer, &self.look);
        let max_w = look.size()[0] as f32 - 2.0 * if look.tall { TALL_MARGIN } else { MARGIN };
        self.cache.entry(format!("{key}|{text}")).or_insert_with(|| Rc::new(renderer.render(text, px, max_w, style.unwrap_or(&look.style)))).clone()
    }

    /// The phrase being sung, big in the middle and in two rows if it needs them, with the next one below it.
    fn tall_scene(&mut self, clip: &Clip, cues: &[&Cue], t: f64) -> Vec<Item> {
        let [w, h] = TALL.map(|v| v as f32);
        let mut items = Vec::new();
        let center = |image: &Rendered| (w as i32 - image.w as i32) / 2;
        let title = self.text("title".into(), &clip.title, 68.0, None);
        let y = (h * 0.13) as i32; // below the logo
        let below = y + title.h as i32;
        items.push(Item { x: center(&title), y, wipe: 0, alpha: 255, scale: 1.0, image: title });
        if !clip.artist.is_empty() {
            let gold = Style { fill: GOLD, ..self.look.style.clone() };
            let artist = self.text("artist".into(), &clip.artist, 42.0, Some(&gold));
            items.push(Item { x: center(&artist), y: below, wipe: 0, alpha: 255, scale: 1.0, image: artist });
        }

        // a phrase comes up once the one before is fully sung, at the latest just before its own first word
        let up = |i: usize| match i {
            0 => f64::NEG_INFINITY,
            _ => (cues[i - 1].end() + 0.12).min(cues[i].start() - 0.12),
        };
        let shown = (0..cues.len()).rposition(|i| up(i) <= t).unwrap_or(0);
        let eased = |since: f64, secs: f64| {
            let x = ((t - since) / secs).clamp(0.0, 1.0) as f32;
            x * x * (3.0 - 2.0 * x)
        };
        let (come, gone, two) = (eased(up(shown), 0.36), eased(up(shown), 0.3), self.look.lines == 2);
        let align = self.look.align;
        let slot_x = |w0: f32| match align {
            1 => TALL_MARGIN,
            3 => w - TALL_MARGIN - w0,
            _ => (w - w0) / 2.0,
        } as i32;
        let mut top = 0;
        for (i, cue) in cues.iter().enumerate().take(shown + 2).skip(shown.saturating_sub(1)) {
            let (px, rows) = self.rows(format!("line{i}"), &cue.text, (h * 0.069 * self.look.scale).clamp(24.0, 190.0));
            let (middle, below) = (h * 0.53 - px * 0.75 * rows.len() as f32, h * 0.677);
            let (y, scale, light) = if i < shown {
                (middle - 90.0 * gone, 1.0, 1.0 - gone) // rises and is gone
            } else if i > shown {
                (below, 0.5, if two { 0.72 * eased(up(shown) + 0.12, 0.3) } else { 0.0 })
            } else {
                let dim = if two { 0.72 } else { 0.0 };
                (below + (middle - below) * come, 0.5 + 0.5 * come, dim + (1.0 - dim) * come)
            };
            if i == shown {
                top = y as i32;
            }
            if light <= 0.0 {
                continue;
            }
            let chars: Vec<char> = cue.text.chars().collect();
            let ticks: Vec<u32> = cue.times.iter().map(|&s| ms(s)).collect();
            for (n, row) in rows.iter().enumerate() {
                let text: String = chars[row.clone()].iter().collect();
                let image = self.text(format!("line{i}.{n}"), &text, px, None);
                let wipe = lyrics::wipe_x(ticks.get(row.start..).unwrap_or(&[]), &image.char_x, ms(t)) as i32;
                let y = (y + px * 1.5 * scale * n as f32) as i32;
                items.push(Item { x: slot_x(image.w as f32 * scale), y, wipe, alpha: (light * 255.0) as u8, scale, image });
            }
        }
        self.count_in(&mut items, clip, cues, t, |_| (slot_x(4.0 * 48.0), top - 60));
        items
    }

    /// The rows `text` is drawn in, and how big at most `px`.
    fn rows(&mut self, key: String, text: &str, px: f32) -> Fold {
        let renderer = &mut self.renderer;
        let style = &self.look.style;
        let fits = TALL[0] as f32 - 2.0 * TALL_MARGIN - 10.0; // and the outline
        self.folds.entry(key).or_insert_with(|| {
            let n = text.chars().count();
            let x = renderer.render(text, px, f32::INFINITY, style).char_x;
            // a little too wide is made smaller
            let (wide, rows) = match fold(text, &x).filter(|_| x[n] * 0.8 > fits) {
                Some((from, to)) => (x[from].max(x[n] - x[to]), vec![0..from, to..n]),
                None => (x[n], std::iter::once(0..n).collect()),
            };
            (px * (fits / wide).min(1.0), rows)
        }).clone()
    }

    /// Dots before a line that follows a long instrumental gap; `place` of line number `.0`.
    fn count_in(&mut self, items: &mut Vec<Item>, clip: &Clip, cues: &[&Cue], t: f64, place: impl Fn(usize) -> (i32, i32)) {
        let cur = cues.iter().rposition(|c| c.start() <= t);
        let next = cur.map_or(0, |c| c + 1);
        let Some(cue) = cues.get(next) else { return };
        let gap = cue.start() - cur.map_or(0.0, |c| cues[c].end());
        let left = cue.start() - t;
        if (cur.is_none() || gap > 8.0 * clip.beat) && left <= 4.0 * clip.beat && left > 0.0 {
            let image = self.cache.entry("dot".into()).or_insert_with(|| Rc::new(dot())).clone();
            let (x, y) = place(next);
            for d in 0..(left / clip.beat).ceil().min(4.0) as i32 {
                items.push(Item { x: x + d * 48, y, wipe: 0, alpha: 255, scale: 1.0, image: image.clone() });
            }
        }
    }

    /// What is on screen at second `t`.
    pub fn scene(&mut self, clip: &Clip, t: f64) -> Vec<Item> {
        // the card takes the place of the words in half a second
        let card = (((t - self.credit) / 0.5).clamp(0.0, 1.0) * 255.0) as u32;
        let mut items = if card < 255 { self.words(clip, t) } else { Vec::new() };
        if card < 255 {
            items.insert(0, self.logo());
        }
        if card > 0 {
            for i in &mut items {
                i.alpha = (i.alpha as u32 * (255 - card) / 255) as u8;
            }
            items.extend(self.card().into_iter().map(|i| Item { alpha: (i.alpha as u32 * card / 255) as u8, ..i }));
        }
        items
    }

    /// The app's logo: in the corner, or in the middle above the title of a tall picture.
    fn logo(&mut self) -> Item {
        let (x, y) = if self.look.tall { ((TALL[0] as i32 - 400) / 2, 130) } else { (20, 20) };
        let image = self.cache.entry("logo".into()).or_insert_with(|| {
            let (logo, _) = crate::forest::logo();
            let [w, h] = logo.resolution();
            Rc::new(still(w, h, logo.pixels().iter().flat_map(|p| p.to_srgba_unmultiplied()).collect()))
        });
        Item { x, y, wipe: 0, alpha: 255, scale: 1.0, image: image.clone() }
    }

    /// The app's icon, name and address over a dimmed background.
    fn card(&mut self) -> Vec<Item> {
        const NIGHT: [u8; 3] = [10, 14, 44];
        let [w, h] = self.look.size();
        let mut keep = |key: &str, make: &dyn Fn() -> Rendered| self.cache.entry(key.into()).or_insert_with(|| Rc::new(make())).clone();
        let shade = keep("shade", &|| plate(w, h, 0.0, NIGHT));
        let icon = keep("icon", &|| {
            let icon = image::load_from_memory(include_bytes!("../../assets/app-icon.png")).unwrap_or_default().to_rgba8();
            still(icon.width() as usize, icon.height() as usize, icon.into_raw())
        });
        let pill = keep("pill", &|| plate(620, 116, 58.0, GOLD));
        // not in the colors or the font of the lyrics
        let ink = |fill, outline| Style { fill, outline, ..Style::default() };
        let ultra = self.text("card".into(), "Ultra", 120.0, Some(&ink([255; 3], NIGHT)));
        let karaoke = self.text("card".into(), "Karaoke", 120.0, Some(&ink(GOLD, NIGHT)));
        let line = self.text("card".into(), "โปรแกรมคาราโอเกะฟรี", 54.0, Some(&ink([255; 3], NIGHT)));
        let link = self.text("card".into(), "ultrakaraoke.app", 64.0, Some(&ink(NIGHT, GOLD)));
        let center = |w0: usize| (w as i32 - w0 as i32) / 2;
        // as a block in the middle
        let top = h as i32 / 2 - 370;
        let name = center(ultra.w + 30 + karaoke.w);
        let at = |x, y, alpha, image: Rc<Rendered>| Item { x, y, wipe: 0, alpha, scale: 1.0, image };
        vec![
            at(0, 0, 150, shade),
            at(center(icon.w), top, 255, icon),
            at(name, top + 268, 255, ultra.clone()),
            at(name + ultra.w as i32 + 30, top + 268, 255, karaoke),
            at(center(line.w), top + 452, 255, line),
            at(center(link.w), top + 580 + (116 - link.h as i32) / 2, 255, link),
        ]
        .into_iter()
        .flat_map(|i| if i.y > top + 560 { vec![at(center(pill.w), top + 580, 255, pill.clone()), i] } else { vec![i] })
        .collect()
    }

    /// The title and the lines at second `t`, as the player lays them out.
    fn words(&mut self, clip: &Clip, t: f64) -> Vec<Item> {
        let mut items = Vec::new();
        let cues: Vec<&Cue> = clip.cues.iter().filter(|c| !c.text.trim().is_empty() && c.start().is_finite() && c.start() < self.until).collect();
        let Some(first) = cues.first().map(|c| c.start()) else { return items };
        if self.look.tall {
            return self.tall_scene(clip, &cues, t);
        }

        // title card, until the singing is about to start
        if t < first - clip.beat {
            let title = self.text("title".into(), &clip.title, 100.0, None);
            let y = (H as f32 * 0.35) as i32 - title.h as i32 / 2;
            let below = y + title.h as i32;
            items.push(Item { x: (W as i32 - title.w as i32) / 2, y, wipe: 0, alpha: 255, scale: 1.0, image: title });
            if !clip.artist.is_empty() {
                let gold = Style { fill: GOLD, ..self.look.style.clone() };
                let artist = self.text("artist".into(), &clip.artist, 52.0, Some(&gold));
                items.push(Item { x: (W as i32 - artist.w as i32) / 2, y: below + 10, wipe: 0, alpha: 255, scale: 1.0, image: artist });
            }
        }

        let cur = cues.iter().rposition(|c| c.start() <= t);
        let base = cur.unwrap_or(0);
        let one = self.look.lines == 1;
        // alternate left/right only makes sense with two lines; one line alone is centered
        let align = if one && self.look.align == 0 { 2 } else { self.look.align };
        let px = (H as f32 * 0.1 * self.look.scale).clamp(24.0, 160.0);
        let slot_y = |i: usize| (H as f32 * if one { 0.70 } else if i.is_multiple_of(2) { 0.60 } else { 0.78 }) as i32;
        let slot_x = |i: usize, w: f32| match align {
            1 => MARGIN,
            2 => (W as f32 - w) / 2.0,
            3 => W as f32 - MARGIN - w,
            _ if i.is_multiple_of(2) => MARGIN,
            _ => W as f32 - MARGIN - w,
        } as i32;
        let shown = if one {
            // move on to the next line once this one is fully sung
            let done = cur.is_some_and(|c| cues[c].end() <= t);
            vec![if done && base + 1 < cues.len() { base + 1 } else { base }]
        } else {
            vec![base, base + 1]
        };
        for i in shown {
            let Some(cue) = cues.get(i) else { continue };
            let image = self.text(format!("line{i}"), &cue.text, px, None);
            let ticks: Vec<u32> = cue.times.iter().map(|&s| ms(s)).collect();
            let wipe = lyrics::wipe_x(&ticks, &image.char_x, ms(t)) as i32;
            items.push(Item { x: slot_x(i, image.w as f32), y: slot_y(i), wipe, alpha: 255, scale: 1.0, image });
        }

        self.count_in(&mut items, clip, &cues, t, |next| (slot_x(next, 4.0 * 48.0), slot_y(next) - 46));
        items
    }
}

impl Item {
    /// Size on the screen.
    fn size(&self) -> [usize; 2] {
        [self.image.w, self.image.h].map(|v| (v as f32 * self.scale).round() as usize)
    }

    /// The color at a pixel of it.
    fn pixel(&self, x: usize, y: usize) -> [u8; 4] {
        let image = &*self.image;
        let of = |x: usize, y: usize| {
            let from = if (x as i32) < self.wipe { &image.sung } else { &image.unsung };
            from[(y * image.w + x) * 4..].first_chunk().copied().unwrap_or_default()
        };
        if self.scale == 1.0 {
            return of(x, y);
        }
        // between the four nearest, by how much of them is there
        let near = |v: usize, n: usize| {
            let at = ((v as f32 + 0.5) / self.scale - 0.5).clamp(0.0, n as f32 - 1.0);
            (at as usize, (at as usize + 1).min(n - 1), at.fract())
        };
        let ((x0, x1, fx), (y0, y1, fy)) = (near(x, image.w), near(y, image.h));
        let mut sum = [0.0; 4];
        for (px, py, part) in [(x0, y0, (1.0 - fx) * (1.0 - fy)), (x1, y0, fx * (1.0 - fy)), (x0, y1, (1.0 - fx) * fy), (x1, y1, fx * fy)] {
            let c = of(px, py);
            let a = part * f32::from(c[3]);
            (0..3).for_each(|i| sum[i] += a * f32::from(c[i]));
            sum[3] += a;
        }
        let a = sum[3].max(0.001);
        [sum[0] / a, sum[1] / a, sum[2] / a, sum[3]].map(|v| v.round() as u8)
    }
}

/// Draw `items` onto a cleared RGBA picture with straight alpha.
pub fn paint(items: &[Item], [w, h]: Size, out: &mut [u8]) {
    out.fill(0);
    for item in items {
        let [iw, ih] = item.size();
        for y in 0..ih {
            let oy = item.y + y as i32;
            if !(0..h as i32).contains(&oy) {
                continue;
            }
            for x in 0..iw {
                let ox = item.x + x as i32;
                if !(0..w as i32).contains(&ox) {
                    continue;
                }
                let mut s = item.pixel(x, y);
                s[3] = (s[3] as u32 * item.alpha as u32 / 255) as u8;
                let d = &mut out[(oy as usize * w + ox as usize) * 4..][..4];
                let (sa, da) = (s[3] as u32, d[3] as u32);
                if sa == 255 || da == 0 {
                    d.copy_from_slice(&s);
                } else if sa > 0 {
                    let a = sa + da * (255 - sa) / 255;
                    for c in 0..3 {
                        d[c] = ((s[c] as u32 * sa + d[c] as u32 * da * (255 - sa) / 255) / a) as u8;
                    }
                    d[3] = a as u8;
                }
            }
        }
    }
}

/// The stage's background when no picture is chosen: dark blue at the top to plum at the bottom.
pub fn gradient(y: usize, h: usize) -> [u8; 3] {
    let mix = |a: f32, b: f32| (a + (b - a) * y as f32 / h as f32) as u8;
    [mix(10.0, 40.0), mix(14.0, 8.0), mix(48.0, 60.0)]
}

/// Stops ffmpeg and drops the unfinished file when the export is cancelled or fails.
struct Running(Child, PathBuf);

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
        let _ = std::fs::remove_file(&self.1);
    }
}

/// Draw `clip` over the background with the given sound (several files are mixed), which lasts `secs`.
#[allow(clippy::too_many_arguments)]
pub fn export(stage: &mut Stage, clip: &Clip, background: &Background, sound: &[PathBuf], secs: f64, cut: &Cut, work: &Path, out: &Path, progress: Progress) -> Result<(), String> {
    if !clip.cues.iter().any(|c| !c.text.trim().is_empty() && c.start().is_finite()) {
        return Err("เพลงนี้ไม่มีเนื้อเพลงที่จับจังหวะไว้".into());
    }
    let size = stage.look.size();
    let [w, h] = size;
    let sung = cut.part.clone().unwrap_or(0.0..secs);
    stage.until = if cut.part.is_some() { sung.end } else { f64::INFINITY };
    stage.credit = if cut.credit { sung.end } else { f64::INFINITY };
    // the song goes on under the card, or there is silence after it
    let span = sung.start..sung.end + if cut.credit { CREDIT } else { 0.0 };
    let secs = span.end - span.start;
    let skipped = (span.start * FPS) as usize; // frames
    std::fs::create_dir_all(work).map_err(|e| e.to_string())?;
    let absolute = |p: &Path| std::path::absolute(p).map_err(|e| e.to_string());
    let out = absolute(out)?;
    let part = out.with_extension("part.mp4");

    let mut c = Command::new("ffmpeg");
    c.args(["-hide_banner", "-loglevel", "error", "-y"]);
    // the player's scenes are drawn here, under the words; ffmpeg gets one picture
    let scene = match background {
        Background::Player(path) => Some(path.to_string()),
        Background::File(p) => Some(p.to_string_lossy().into_owned()),
        _ => None,
    };
    let mut moving = match &scene {
        Some(path) => {
            progress("กำลังอ่านเสียงเพลง", 0.0);
            let mut levels = if scenes::hears(path) { page::levels_of(sound, FPS as usize)? } else { Vec::new() };
            levels.drain(..skipped.min(levels.len()));
            Some((Motion::new(path, size)?, levels))
        }
        None => None,
    };
    let fit = match background {
        Background::Gradient => {
            let path = work.join("background.png");
            image::RgbImage::from_fn(w as u32, h as u32, |_, y| image::Rgb(gradient(y as usize, h))).save(&path).map_err(|e| e.to_string())?;
            c.args(["-loop", "1", "-framerate", "30", "-i"]).arg(path);
            "scale=out_color_matrix=bt709:out_range=tv,format=yuv420p,".to_string()
        }
        Background::Motion(scene) => {
            let path = work.join("backdrop.mkv");
            backdrop::render(*scene, &path, FPS as usize, &|done| progress("กำลังสร้างพื้นหลัง", done))?;
            c.args(["-stream_loop", "-1", "-i"]).arg(path);
            format!("fps=30,scale={w}:{h}:force_original_aspect_ratio=increase:flags=bicubic:out_color_matrix=bt709:out_range=tv,format=yuv420p,crop={w}:{h},")
        }
        Background::Player(_) | Background::File(_) => String::new(),
        Background::Image(p) => {
            c.args(["-loop", "1", "-framerate", "30", "-i"]).arg(absolute(p)?);
            // cover the screen, dimmed like the stage so the words stay readable; not with `drawbox`, which
            // on yuv420p fades the colors several times over
            format!("scale={w}:{h}:force_original_aspect_ratio=increase:out_color_matrix=bt709:out_range=tv,format=yuv420p,crop={w}:{h},lutyuv=y=16+(val-16)*0.57:u=128+(val-128)*0.57:v=128+(val-128)*0.57,")
        }
        Background::Html(files) => {
            let list = page::sequence(files, sound, span.clone(), size, work, FPS as usize, &|done| progress("กำลังบันทึกพื้นหลัง HTML", done))?;
            c.args(["-f", "concat", "-safe", "0", "-i"]).arg(list);
            "fps=30,".to_string()
        }
        Background::Video(p) => {
            c.arg("-i").arg(absolute(p)?);
            // a tall picture shows its middle
            let fit = if stage.look.tall { format!("increase,crop={w}:{h}") } else { format!("decrease,pad={w}:{h}:-1:-1") };
            // a picture that ends early holds its last frame to the end of the song
            format!("fps=30,tpad=stop=-1:stop_mode=clone,trim={:.3},setpts=PTS-STARTPTS,scale={w}:{h}:force_original_aspect_ratio={fit},", span.start)
        }
    };
    c.args(["-f", "rawvideo", "-pix_fmt", "rgba", "-s", &format!("{w}x{h}"), "-r", "30", "-i", "pipe:0"]);
    for s in sound {
        c.arg("-i").arg(absolute(s)?);
    }
    // say which colors these are, or YouTube has to guess; a video song keeps its own
    let tags = if matches!(background, Background::Video(_)) { "" } else { ",setparams=range=tv:colorspace=bt709:color_primaries=bt709:color_trc=bt709" };
    let mut graph = if moving.is_some() {
        format!("[0:v]scale=out_color_matrix=bt709:out_range=tv,format=yuv420p,setsar=1{tags}[v]")
    } else {
        format!("[0:v]{fit}setsar=1[bg];[1:v]scale=out_color_matrix=bt709:out_range=tv,format=yuva420p[words];[bg][words]overlay=eof_action=repeat{tags}[v]")
    };
    let first = if moving.is_some() { 1 } else { 2 }; // input with sound
    let mut audio = if sound.len() > 1 {
        let inputs: String = (0..sound.len()).map(|i| format!("[{}:a:0]", i + first)).collect();
        graph.push_str(&format!(";{inputs}amix=inputs={}:normalize=0[a]", sound.len()));
        "[a]".to_string()
    } else {
        format!("{first}:a:0")
    };
    if cut.part.is_some() || cut.fade || cut.credit {
        // at a cut at least so much that it does not click
        let (up, down) = if cut.fade { (0.5, if cut.credit { 3.0 } else { 1.5 }) } else { (0.05, 0.05) };
        let down_at = if cut.credit && cut.fade { sung.end - span.start } else { (secs - down).max(0.0) };
        // not `-ss`, which finds only about the right place in an MP3
        let from = audio.trim_matches(['[', ']']);
        graph.push_str(&format!(";[{from}]atrim={:.3}:{:.3},asetpts=PTS-STARTPTS,afade=d={up},afade=t=out:st={down_at:.3}:d={down},apad=whole_dur={secs:.3}[cut]", span.start, span.end));
        audio = "[cut]".into();
    }
    c.args(["-filter_complex", &graph, "-map", "[v]", "-map", &audio]);
    // aq-mode 3 spends more on the dark parts, where steps in a gradient show first
    c.args(["-c:v", "libx264", "-preset", "medium", "-crf", "20", "-aq-mode", "3", "-pix_fmt", "yuv420p", "-c:a", "aac", "-b:a", "192k"]);
    // the picture sources never end by themselves
    c.args(["-t", &format!("{secs:.2}"), "-movflags", "+faststart"]).arg(&part);

    let child = c.stdin(Stdio::piped()).stderr(Stdio::piped()).spawn().map_err(|e| format!("เรียก ffmpeg ไม่ได้ (ติดตั้ง ffmpeg ก่อน): {e}"))?;
    let mut running = Running(child, part.clone());
    let mut errors = running.0.stderr.take().ok_or("ffmpeg: no stderr")?;
    let errors = std::thread::spawn(move || {
        let mut s = String::new();
        let _ = errors.read_to_string(&mut s);
        s
    });
    let mut stdin = running.0.stdin.take().ok_or("ffmpeg: no stdin")?;
    let frames = (secs * FPS).ceil() as usize;
    let mut picture = vec![0u8; w * h * 4];
    let mut drawn = Vec::new();
    for n in 0..frames {
        if n % 15 == 0 {
            progress("กำลังสร้างวิดีโอ", n as f32 / frames as f32);
        }
        let items = stage.scene(clip, span.start + n as f64 / FPS);
        let state: Vec<_> = items.iter().map(|i| (Rc::as_ptr(&i.image), i.x, i.y, i.wipe, i.alpha, i.scale.to_bits())).collect();
        if n == 0 || state != drawn {
            paint(&items, size, &mut picture);
            drawn = state;
        }
        let sent = match &mut moving {
            Some((motion, levels)) => stdin.write_all(motion.frame(levels.get(n).unwrap_or(&[0.0; 128]), &picture)?),
            None => stdin.write_all(&picture),
        };
        if sent.is_err() {
            break; // ffmpeg stopped: its message says why
        }
    }
    drop(stdin);
    if !running.0.wait().map_err(|e| e.to_string())?.success() {
        return Err(format!("ffmpeg: {}", errors.join().unwrap_or_default().trim()));
    }
    std::fs::rename(&part, &out).map_err(|e| format!("{}: {e}", out.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clip() -> Clip {
        let cue = |text: &str, a: f64, b: f64| Cue { text: text.into(), times: (0..=text.chars().count()).map(|i| a + (b - a) * i as f64 / text.chars().count() as f64).collect() };
        Clip { title: "เพลง".into(), artist: "x".into(), beat: 0.5, cues: vec![cue("ที่ ab", 10.0, 12.0), cue("cd", 12.0, 14.0), cue("ef", 30.0, 31.0)] }
    }

    #[test]
    fn lays_out_like_the_stage() {
        let mut stage = Stage::new(Look::default());
        let clip = clip();
        // before singing: title, artist, the first two lines and four count-in dots
        assert_eq!(stage.words(&clip, 0.0).len(), 4);
        assert_eq!(stage.words(&clip, 9.0).len(), 4 + 2);
        let at = stage.words(&clip, 11.0);
        assert_eq!(at.len(), 2);
        assert!(at[0].wipe > 0 && at[1].wipe == 0 && at[0].x == 40 && at[1].x + at[1].image.w as i32 == 1880 && at[0].y < at[1].y);
        stage.set_look(Look { lines: 1, ..Look::default() });
        let one = stage.words(&clip, 11.0);
        assert!(one.len() == 1 && (one[0].x * 2 + one[0].image.w as i32 - W as i32).abs() <= 1);
        let mut picture = vec![0u8; W * H * 4];
        paint(&one, WIDE, &mut picture);
        assert!(picture.chunks(4).any(|p| p[3] == 255));
    }

    #[test]
    fn a_tall_picture_shows_the_phrase_big() {
        let mut stage = Stage::new(Look { tall: true, ..Look::default() });
        let line = "ลมหนาวพัดมาในคืนที่ดาวเต็มฟ้า";
        let n = line.chars().count();
        let sung = |text: &str, a: f64| Cue { text: text.into(), times: (0..=text.chars().count()).map(|i| a + i as f64 * 0.1).collect() };
        let clip = Clip { cues: vec![sung(line, 10.0), sung("ab", 20.0)], ..clip() };
        // title, artist, two rows and the next phrase
        let at = |stage: &mut Stage, t| stage.words(&clip, t).iter().map(|i| (i.x, i.y, i.wipe, i.size()[0] as i32)).collect::<Vec<_>>();
        let begun = at(&mut stage, 10.3);
        assert_eq!(begun.len(), 5);
        assert!(begun.iter().all(|i| i.0 >= 60 && i.0 + i.3 <= 1020 && (2 * i.0 + i.3 - 1080).abs() <= 2), "{begun:?}");
        assert!(begun[2].2 > 0 && begun[3].2 == 0 && begun[2].1 < begun[3].1 && begun[3].1 < begun[4].1);
        let ending = at(&mut stage, 10.0 + n as f64 * 0.1 - 0.05);
        assert!(ending[2].2 > ending[2].3 - 12 && ending[3].2 > 0, "{ending:?}");
        // the next comes up, unless the video ends before it
        assert_eq!(at(&mut stage, 15.0).len(), 3);
        stage.until = 16.0;
        assert_eq!(at(&mut stage, 15.0).len(), 4);
        // the next grows into the middle while this one rises and fades
        stage.until = f64::INFINITY;
        let end = 10.0 + n as f64 * 0.1;
        let moving = |stage: &mut Stage, t: f64| stage.words(&clip, t).iter().map(|i| (i.y, i.alpha, i.scale)).collect::<Vec<_>>();
        let (still, going, done) = (moving(&mut stage, end), moving(&mut stage, end + 0.25), moving(&mut stage, end + 0.6));
        assert!(still.len() == 5 && still[2].1 == 255 && still[4].2 == 0.5, "{still:?}");
        assert!(going.len() == 5 && going[2].0 < still[2].0 && going[2].1 < 255 && going[4].0 < still[4].0 && going[4].2 > 0.5 && going[4].2 < 1.0, "{going:?}");
        assert!(done.len() == 3 && done[2].1 == 255 && done[2].2 == 1.0, "{done:?}");
        // half as large: the same picture, softly
        let item = Item { x: 0, y: 0, wipe: 0, alpha: 255, scale: 0.5, image: Rc::new(plate(8, 8, 0.0, GOLD)) };
        assert!(item.size() == [4, 4] && item.pixel(3, 3) == [GOLD[0], GOLD[1], GOLD[2], 255]);
        // between words, and where there is a space rather there
        let even = |s: &str| (0..=s.chars().count()).map(|i| i as f32).collect::<Vec<_>>();
        let (from, to) = fold(line, &even(line)).unwrap();
        assert!(from == to && ["ลมหนาวพัดมา", "ลมหนาวพัดมาใน", "ลมหนาวพัดมาในคืน"].contains(&line.chars().take(from).collect::<String>().as_str()), "{from}");
        assert_eq!(fold("ฉันยังรอ เธออยู่ตรงนี้", &even("ฉันยังรอ เธออยู่ตรงนี้")), Some((8, 9)));
        assert_eq!(fold("a", &even("a")), None);
    }

    /// Real ffmpeg run; skipped where ffmpeg is missing.
    #[test]
    fn exports_a_video() {
        if Command::new("ffmpeg").arg("-version").output().is_err() {
            return;
        }
        let work = std::env::temp_dir().join(format!("uk-video-{}-{}", std::process::id(), env!("CARGO_PKG_NAME")));
        std::fs::create_dir_all(&work).unwrap();
        let tone = work.join("tone.wav");
        crate::audio::encode(&vec![0.0; 44100 * 2], &tone).unwrap();
        let out = work.join("out.mp4");
        let make = |background, out: &Path| {
            export(&mut Stage::new(Look::default()), &clip(), &background, &[tone.clone(), tone.clone()], 1.0, &Cut::default(), &work, out, &|_, _| {}).unwrap();
            assert!(out.metadata().unwrap().len() > 1000 && !out.with_extension("part.mp4").exists());
        };
        make(Background::Gradient, &out);
        make(Background::Player(":visualizer"), &work.join("over-scene.mp4"));
        make(Background::Video(out.clone()), &work.join("over-video.mp4"));
        let picture = work.join("picture.png");
        image::RgbImage::from_pixel(64, 64, image::Rgb([200, 40, 40])).save(&picture).unwrap();
        let red = work.join("over-picture.mp4");
        make(Background::Image(picture.clone()), &red);
        // the color comes back as it was, dimmed to 57 %, by the matrix the file names
        let pixel = Command::new("ffmpeg").args(["-loglevel", "error", "-i"]).arg(&red).args(["-vf", "crop=2:2:4:4,scale=in_color_matrix=bt709", "-frames:v", "1", "-f", "rawvideo", "-pix_fmt", "rgb24", "-"]).output().unwrap().stdout;
        assert!(pixel[0].abs_diff(114) < 6 && pixel[1].abs_diff(23) < 6 && pixel[2].abs_diff(23) < 6, "{:?}", &pixel[..3]);
        // a part of it, upright: as long as the part, with the sound that is there
        let beep: Vec<f32> = (0..44100 * 4).map(|i| if i >= 44100 * 2 { (i as f32 * 0.1).sin() * 0.5 } else { 0.0 }).collect();
        crate::audio::encode(&beep, &tone).unwrap();
        for (name, background) in [("tall", Background::Image(picture)), ("tall-video", Background::Video(out.clone()))] {
            let tall = work.join(format!("{name}.mp4"));
            let look = Look { tall: true, ..Look::default() };
            export(&mut Stage::new(look), &clip(), &background, &[tone.clone(), tone.clone()], 2.0, &Cut { part: Some(1.0..1.5), ..Cut::default() }, &work, &tall, &|_, _| {}).unwrap();
            let pixels = Command::new("ffmpeg").args(["-loglevel", "error", "-i"]).arg(&tall).args(["-f", "rawvideo", "-pix_fmt", "gray", "-"]).output().unwrap().stdout;
            assert_eq!(pixels.len(), 1080 * 1920 * 15, "{name}");
            let heard = crate::audio::decode(&tall, 44100, 1).unwrap();
            assert!(heard[4410..8820].iter().any(|v| v.abs() > 0.3) && (heard.len() as f32 / 44100.0 - 0.5).abs() < 0.1, "{name}: {}", heard.len());
        }
        // the card after a whole song: its sound comes up softly, then silence as long as the card
        let end = work.join("credit.mp4");
        crate::audio::encode(&(0..44100 * 2).map(|i| (i as f32 * 0.1).sin() * 0.5).collect::<Vec<f32>>(), &tone).unwrap();
        export(&mut Stage::new(Look::default()), &clip(), &Background::Gradient, &[tone.clone()], 1.0, &Cut { fade: true, credit: true, ..Cut::default() }, &work, &end, &|_, _| {}).unwrap();
        let heard = crate::audio::decode(&end, 44100, 1).unwrap();
        let loud = |a: f32, b: f32| heard[(a * 44100.0) as usize..(b * 44100.0) as usize].iter().fold(0.0, |m: f32, v| m.max(v.abs()));
        assert!((heard.len() as f32 / 44100.0 - 5.0).abs() < 0.1, "{}", heard.len());
        assert!(loud(0.0, 0.05) < 0.1 && loud(0.6, 0.9) > 0.4 && loud(1.2, 4.9) < 0.01, "{} {} {}", loud(0.0, 0.05), loud(0.6, 0.9), loud(1.2, 4.9));
        let _ = std::fs::remove_dir_all(work);
    }

    #[test]
    fn the_card_takes_the_place_of_the_words() {
        for tall in [false, true] {
            let mut stage = Stage::new(Look { tall, ..Look::default() });
            let words = stage.scene(&clip(), 11.0).len();
            let logo = stage.logo();
            let first = &stage.scene(&clip(), 11.0)[0];
            assert!(Rc::ptr_eq(&first.image, &logo.image) && words == stage.words(&clip(), 11.0).len() + 1);
            assert!(logo.image.unsung.chunks(4).any(|p| p[3] == 255) && logo.y + 120 < if tall { stage.words(&clip(), 11.0)[0].y + 10 } else { H as i32 });
            stage.credit = 11.0;
            assert_eq!(stage.scene(&clip(), 11.0).len(), words);
            assert_eq!(stage.scene(&clip(), 11.25).len(), words + 7);
            let card = stage.scene(&clip(), 12.0);
            let [w, h] = stage.look.size().map(|v| v as i32);
            assert!(card.len() == 7 && card.iter().all(|i| i.x >= 0 && i.y >= 0 && i.x + i.image.w as i32 <= w && i.y + i.image.h as i32 <= h));
        }
    }

    /// Look at the moving backgrounds: `UK_OUT=<folder> [UK_HTML=a.html:b.html] [UK_SECS=33] [UK_SOUND=a.mp3] [UK_TALL=1] cargo test … looks -- --ignored`
    #[test]
    #[ignore]
    fn looks() {
        let work = PathBuf::from(std::env::var("UK_OUT").unwrap());
        let tone = work.join("tone.wav");
        // past the loop of the moving lights
        let secs: f64 = std::env::var("UK_SECS").map_or(33.0, |s| s.parse().unwrap());
        let sound = std::env::var("UK_SOUND").map(|s| crate::audio::decode(Path::new(&s), 44100, 2).unwrap()).unwrap_or(vec![0.0; 44100 * 2 * secs as usize]);
        crate::audio::encode(&sound, &tone).unwrap();
        let text = |text: &str, a: f64| Cue { text: text.into(), times: (0..=text.chars().count()).map(|i| a + 3.0 * i as f64 / text.chars().count() as f64).collect() };
        let cues = vec![text("ลมหนาวพัดมาในคืนที่ดาวเต็มฟ้า", 5.0), text("ฉันยังรอเธออยู่ตรงนี้", 8.5), text("ให้เพลงนี้พาเธอกลับมา", 28.5)];
        let clip = Clip { title: "เพลงตัวอย่าง".into(), artist: "มะลิ".into(), beat: 0.5, cues };
        let html = std::env::var("UK_HTML").map(|v| std::env::split_paths(&v).collect::<Vec<_>>()).unwrap_or_default();
        let mut all: Vec<_> = backdrop::SCENES.map(|(scene, _)| (format!("{scene:?}"), Background::Motion(scene))).into();
        all.extend(scenes::ALL.map(|(path, _)| (path[1..].into(), Background::Player(path))));
        if !html.is_empty() {
            all = vec![("Html".into(), Background::Html(html))];
        }
        for (name, background) in all {
            let started = std::time::Instant::now();
            let out = work.join(format!("{name}.mp4"));
            export(&mut Stage::new(Look { tall: std::env::var_os("UK_TALL").is_some(), ..Look::default() }), &clip, &background, std::slice::from_ref(&tone), secs, &Cut::default(), &work, &out, &|_, _| {}).unwrap();
            println!("{name}: {:?}, {} kB", started.elapsed(), out.metadata().unwrap().len() / 1000);
        }
    }
}
