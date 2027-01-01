//! Export the timed lyrics as a karaoke video. The picture is laid out and drawn with the player's
//! own lyric renderer, so it looks like the stage; ffmpeg lays it over the background and encodes.

use crate::backdrop::{self, Scene};
use crate::motion::Motion;
use crate::{page, scenes};
use crate::lyrics::{self, Rendered, Renderer, Style};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::rc::Rc;

pub const W: usize = 1920;
pub const H: usize = 1080;
const FPS: f64 = 30.0;
const MARGIN: f32 = 40.0;
const GOLD: [u8; 3] = [255, 205, 70];

/// Progress of a long job: a short label and, when known, 0..1.
pub type Progress<'a> = &'a dyn Fn(&str, f32);

/// A lyric line and the second each of its chars starts, plus one more for the line end.
pub struct Cue {
    pub text: String,
    pub times: Vec<f64>,
}

impl Cue {
    fn start(&self) -> f64 {
        self.times.first().copied().unwrap_or(f64::INFINITY)
    }

    fn end(&self) -> f64 {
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
}

impl Default for Look {
    fn default() -> Self {
        Look { style: Style::default(), scale: 1.0, lines: 2, align: 0 }
    }
}

#[derive(Clone, PartialEq)]
pub enum Background {
    /// The stage's own gradient.
    Gradient,
    Motion(Scene),
    /// One of the player's (`scenes::ALL`).
    Player(&'static str),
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
        if ui.radio(matches!(choice, Some(Background::Html(_))), "HTML…").on_hover_text("หน้าเว็บแอนิเมชัน รวมถึงวอลเปเปอร์ชนิดเว็บของ Wallpaper Engine ที่ขยับตามเสียงเพลง เลือกได้หลายไฟล์ (Ctrl/Shift+คลิก) จะสุ่มสลับวนจนจบเพลง ต้องมี Chrome หรือ Edge ในเครื่อง").clicked()
            && let Some(files) = rfd::FileDialog::new().add_filter("HTML", &["html", "htm"]).pick_files()
            && !files.is_empty()
        {
            *choice = Some(Background::Html(files));
        }
    });
    let name = |p: &Path| crate::theme::file_name(&p.to_string_lossy()).to_string();
    match choice {
        Some(Background::Image(p)) => _ = ui.weak(name(p)),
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
}

/// Lays out and draws frames; keeps the lines it has already rendered.
pub struct Stage {
    renderer: Renderer,
    pub look: Look,
    cache: HashMap<String, Rc<Rendered>>,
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
        Stage { renderer: Renderer::new(), look, cache: HashMap::new() }
    }

    pub fn set_look(&mut self, look: Look) {
        if self.look != look {
            self.look = look;
            self.cache.clear();
        }
    }

    pub fn families(&mut self) -> Vec<String> {
        self.renderer.families()
    }

    fn text(&mut self, key: String, text: &str, px: f32, style: Option<&Style>) -> Rc<Rendered> {
        let (renderer, look) = (&mut self.renderer, &self.look);
        self.cache.entry(format!("{key}|{text}")).or_insert_with(|| Rc::new(renderer.render(text, px, W as f32 - 2.0 * MARGIN, style.unwrap_or(&look.style)))).clone()
    }

    /// What is on screen at second `t`, as the player lays it out.
    pub fn scene(&mut self, clip: &Clip, t: f64) -> Vec<Item> {
        let mut items = Vec::new();
        let cues: Vec<&Cue> = clip.cues.iter().filter(|c| !c.text.trim().is_empty() && c.start().is_finite()).collect();
        let Some(first) = cues.first().map(|c| c.start()) else { return items };

        // title card, until the singing is about to start
        if t < first - clip.beat {
            let title = self.text("title".into(), &clip.title, 100.0, None);
            let y = (H as f32 * 0.35) as i32 - title.h as i32 / 2;
            let below = y + title.h as i32;
            items.push(Item { x: (W as i32 - title.w as i32) / 2, y, wipe: 0, image: title });
            if !clip.artist.is_empty() {
                let gold = Style { fill: GOLD, ..self.look.style.clone() };
                let artist = self.text("artist".into(), &clip.artist, 52.0, Some(&gold));
                items.push(Item { x: (W as i32 - artist.w as i32) / 2, y: below + 10, wipe: 0, image: artist });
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
        let ms = |s: f64| (s * 1000.0) as u32; // infinity saturates to "never"
        for i in shown {
            let Some(cue) = cues.get(i) else { continue };
            let image = self.text(format!("line{i}"), &cue.text, px, None);
            let ticks: Vec<u32> = cue.times.iter().map(|&s| ms(s)).collect();
            let wipe = lyrics::wipe_x(&ticks, &image.char_x, ms(t)) as i32;
            items.push(Item { x: slot_x(i, image.w as f32), y: slot_y(i), wipe, image });
        }

        // count-in dots before a line that follows a long instrumental gap
        let next = cur.map_or(0, |c| c + 1);
        if let Some(cue) = cues.get(next) {
            let gap = cue.start() - cur.map_or(0.0, |c| cues[c].end());
            let left = cue.start() - t;
            if (cur.is_none() || gap > 8.0 * clip.beat) && left <= 4.0 * clip.beat && left > 0.0 {
                let image = self.cache.entry("dot".into()).or_insert_with(|| Rc::new(dot())).clone();
                for d in 0..(left / clip.beat).ceil().min(4.0) as i32 {
                    items.push(Item { x: slot_x(next, 4.0 * 48.0) + d * 48, y: slot_y(next) - 46, wipe: 0, image: image.clone() });
                }
            }
        }
        items
    }
}

/// Draw `items` onto a cleared `W`×`H` RGBA picture with straight alpha.
pub fn paint(items: &[Item], out: &mut [u8]) {
    out.fill(0);
    for item in items {
        let image = &*item.image;
        for y in 0..image.h {
            let oy = item.y + y as i32;
            if !(0..H as i32).contains(&oy) {
                continue;
            }
            for x in 0..image.w {
                let ox = item.x + x as i32;
                if !(0..W as i32).contains(&ox) {
                    continue;
                }
                let from = if (x as i32) < item.wipe { &image.sung } else { &image.unsung };
                let s = &from[(y * image.w + x) * 4..][..4];
                let d = &mut out[(oy as usize * W + ox as usize) * 4..][..4];
                let (sa, da) = (s[3] as u32, d[3] as u32);
                if sa == 255 || da == 0 {
                    d.copy_from_slice(s);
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

/// Draw `secs` seconds of `clip` over the background with the given sound (several files are mixed).
#[allow(clippy::too_many_arguments)]
pub fn export(stage: &mut Stage, clip: &Clip, background: &Background, sound: &[PathBuf], secs: f64, work: &Path, out: &Path, progress: Progress) -> Result<(), String> {
    if !clip.cues.iter().any(|c| !c.text.trim().is_empty() && c.start().is_finite()) {
        return Err("เพลงนี้ไม่มีเนื้อเพลงที่จับจังหวะไว้".into());
    }
    std::fs::create_dir_all(work).map_err(|e| e.to_string())?;
    let absolute = |p: &Path| std::path::absolute(p).map_err(|e| e.to_string());
    let out = absolute(out)?;
    let part = out.with_extension("part.mp4");

    let mut c = Command::new("ffmpeg");
    c.args(["-hide_banner", "-loglevel", "error", "-y"]);
    // the player's scenes are drawn here, under the words; ffmpeg gets one picture
    let mut moving = match background {
        Background::Player(path) => {
            progress("กำลังอ่านเสียงเพลง", 0.0);
            let levels = if scenes::hears(path) { page::levels_of(sound, FPS as usize)? } else { Vec::new() };
            Some((Motion::new(path), levels))
        }
        _ => None,
    };
    let fit = match background {
        Background::Gradient => {
            let path = work.join("background.png");
            image::RgbImage::from_fn(W as u32, H as u32, |_, y| image::Rgb(gradient(y as usize, H))).save(&path).map_err(|e| e.to_string())?;
            c.args(["-loop", "1", "-framerate", "30", "-i"]).arg(path);
            "scale=out_color_matrix=bt709:out_range=tv,format=yuv420p,"
        }
        Background::Motion(scene) => {
            let path = work.join("backdrop.mkv");
            backdrop::render(*scene, &path, FPS as usize, &|done| progress("กำลังสร้างพื้นหลัง", done))?;
            c.args(["-stream_loop", "-1", "-i"]).arg(path);
            "fps=30,scale=1920:1080:flags=bicubic:out_color_matrix=bt709:out_range=tv,format=yuv420p,"
        }
        Background::Player(_) => "",
        Background::Image(p) => {
            c.args(["-loop", "1", "-framerate", "30", "-i"]).arg(absolute(p)?);
            // cover the screen, dimmed like the stage so the words stay readable; not with `drawbox`, which
            // on yuv420p fades the colors several times over
            "scale=1920:1080:force_original_aspect_ratio=increase:out_color_matrix=bt709:out_range=tv,format=yuv420p,crop=1920:1080,lutyuv=y=16+(val-16)*0.57:u=128+(val-128)*0.57:v=128+(val-128)*0.57,"
        }
        Background::Html(files) => {
            let list = page::sequence(files, sound, secs, work, FPS as usize, &|done| progress("กำลังบันทึกพื้นหลัง HTML", done))?;
            c.args(["-f", "concat", "-safe", "0", "-i"]).arg(list);
            "fps=30,"
        }
        Background::Video(p) => {
            c.arg("-i").arg(absolute(p)?);
            // a picture that ends early holds its last frame to the end of the song
            "scale=1920:1080:force_original_aspect_ratio=decrease,pad=1920:1080:-1:-1,fps=30,tpad=stop=-1:stop_mode=clone,"
        }
    };
    c.args(["-f", "rawvideo", "-pix_fmt", "rgba", "-s", "1920x1080", "-r", "30", "-i", "pipe:0"]);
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
    let audio = if sound.len() > 1 {
        let inputs: String = (0..sound.len()).map(|i| format!("[{}:a:0]", i + first)).collect();
        graph.push_str(&format!(";{inputs}amix=inputs={}:normalize=0[a]", sound.len()));
        "[a]".to_string()
    } else {
        format!("{first}:a:0")
    };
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
    let mut picture = vec![0u8; W * H * 4];
    let mut drawn = Vec::new();
    for n in 0..frames {
        if n % 15 == 0 {
            progress("กำลังสร้างวิดีโอ", n as f32 / frames as f32);
        }
        let items = stage.scene(clip, n as f64 / FPS);
        let state: Vec<_> = items.iter().map(|i| (Rc::as_ptr(&i.image), i.x, i.y, i.wipe)).collect();
        if n == 0 || state != drawn {
            paint(&items, &mut picture);
            drawn = state;
        }
        let sent = match &mut moving {
            Some((motion, levels)) => stdin.write_all(motion.frame(levels.get(n).unwrap_or(&[0.0; 128]), &picture)),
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
        assert_eq!(stage.scene(&clip, 0.0).len(), 4);
        assert_eq!(stage.scene(&clip, 9.0).len(), 4 + 2);
        let at = stage.scene(&clip, 11.0);
        assert_eq!(at.len(), 2);
        assert!(at[0].wipe > 0 && at[1].wipe == 0 && at[0].x == 40 && at[1].x + at[1].image.w as i32 == 1880 && at[0].y < at[1].y);
        stage.set_look(Look { lines: 1, ..Look::default() });
        let one = stage.scene(&clip, 11.0);
        assert!(one.len() == 1 && (one[0].x * 2 + one[0].image.w as i32 - W as i32).abs() <= 1);
        let mut picture = vec![0u8; W * H * 4];
        paint(&one, &mut picture);
        assert!(picture.chunks(4).any(|p| p[3] == 255));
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
            export(&mut Stage::new(Look::default()), &clip(), &background, &[tone.clone(), tone.clone()], 1.0, &work, out, &|_, _| {}).unwrap();
            assert!(out.metadata().unwrap().len() > 1000 && !out.with_extension("part.mp4").exists());
        };
        make(Background::Gradient, &out);
        make(Background::Player(":visualizer"), &work.join("over-scene.mp4"));
        make(Background::Video(out.clone()), &work.join("over-video.mp4"));
        let picture = work.join("picture.png");
        image::RgbImage::from_pixel(64, 64, image::Rgb([200, 40, 40])).save(&picture).unwrap();
        let red = work.join("over-picture.mp4");
        make(Background::Image(picture), &red);
        // the color comes back as it was, dimmed to 57 %, by the matrix the file names
        let pixel = Command::new("ffmpeg").args(["-loglevel", "error", "-i"]).arg(&red).args(["-vf", "crop=2:2:4:4,scale=in_color_matrix=bt709", "-frames:v", "1", "-f", "rawvideo", "-pix_fmt", "rgb24", "-"]).output().unwrap().stdout;
        assert!(pixel[0].abs_diff(114) < 6 && pixel[1].abs_diff(23) < 6 && pixel[2].abs_diff(23) < 6, "{:?}", &pixel[..3]);
        let _ = std::fs::remove_dir_all(work);
    }

    /// Look at the moving backgrounds: `UK_OUT=<folder> [UK_HTML=a.html:b.html] [UK_SECS=33] [UK_SOUND=a.mp3] cargo test … looks -- --ignored`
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
            export(&mut Stage::new(Look::default()), &clip, &background, std::slice::from_ref(&tone), secs, &work, &out, &|_, _| {}).unwrap();
            println!("{name}: {:?}, {} kB", started.elapsed(), out.metadata().unwrap().len() / 1000);
        }
    }
}
