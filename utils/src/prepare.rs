//! The page where a song is made ready: listen, mark what does not belong (intro of the channel, talk, credits)
//! on the waveform, and leave it out.

use crate::cut::{self, Span};
use crate::media::{Media, PPQ};
use crate::theme;
use egui::{Align2, Color32, CornerRadius, CursorIcon, FontId, Key, Pos2, Rect, Sense, Stroke, TextureHandle, TextureOptions, Vec2};
use std::path::PathBuf;
use std::time::{Duration, Instant};

/// What the page was left with.
#[derive(PartialEq, Debug)]
pub enum Done {
    Cancel,
    /// Go on with the parts that are kept; all of the song if nothing was cut.
    Go,
}

/// What is dragged on the waveform.
#[derive(Clone, Copy)]
enum Drag {
    /// Marking a new part, from here.
    New(f64),
    /// One end of a cut (`None`: of the marked part); the other end stays here.
    Edge(Option<usize>, f64),
}

pub struct Prepare {
    pub path: PathBuf,
    /// The song that is open, its lyrics and all, and not a new one.
    pub current: bool,
    /// Title and channel on YouTube.
    pub clip: Option<(String, String)>,
    pub total: f64,
    pub cuts: Vec<Span>,
    undo: Vec<Vec<Span>>,
    marked: Option<Span>,
    drag: Option<Drag>,
    /// Loudest sample of every 10 ms.
    peaks: Vec<f32>,
    player: Media,
    picture: Option<TextureHandle>,
    /// Where the last seek went, when it was asked for and when last sent: mpv takes a moment to get there.
    sought: Option<(f64, Instant, Instant)>,
    /// When the picture last had a reason to change: opened, or moved to another place.
    moved: Instant,
    /// Playing jumps over the cuts.
    skip: bool,
    /// First second and length of what the waveform shows.
    from: f64,
    window: f64,
}

fn tick(secs: f64) -> u32 {
    (secs * PPQ as f64 * 2.0).ceil() as u32
}

/// Minutes, seconds and tenths.
fn clock(secs: f64) -> String {
    let tenths = (secs.max(0.0) * 10.0).round() as u64;
    format!("{}:{:02}.{}", tenths / 600, tenths / 10 % 60, tenths % 10)
}

impl Prepare {
    pub fn new(path: PathBuf, peaks: Vec<f32>, clip: Option<(String, String)>, current: bool) -> Result<Self, String> {
        let total = peaks.len() as f64 / 100.0;
        if total < 1.0 {
            return Err("ไฟล์นี้ไม่มีเสียงหรือสั้นเกินไป".into());
        }
        let player = Media::open(&path.to_string_lossy(), None, 1.0)?;
        player.set_playing(false);
        Ok(Prepare { path, current, clip, total, cuts: Vec::new(), undo: Vec::new(), marked: None, drag: None, peaks, player, picture: None, sought: None, moved: Instant::now(), skip: true, from: 0.0, window: total })
    }

    pub fn kept(&self) -> Vec<Span> {
        cut::kept(&self.cuts, self.total)
    }

    pub fn pause(&self) {
        self.player.set_playing(false);
    }

    pub fn playing(&mut self) -> bool {
        self.player.playing() && !self.player.done()
    }

    fn now(&mut self) -> f64 {
        let at = self.player.elapsed();
        let Some((to, asked, sent)) = self.sought else { return at };
        // there, or as near as this file gets
        if (at - to).abs() < 0.3 || asked.elapsed() > Duration::from_secs(5) {
            self.sought = None;
            return at;
        }
        // mpv drops a seek sent while the file is still opening, and stays at the start: say it again
        if at < 0.05 && sent.elapsed() > Duration::from_millis(300) {
            self.player.seek(tick(to));
            self.sought = Some((to, asked, Instant::now()));
        }
        to
    }

    fn seek(&mut self, secs: f64) {
        let secs = secs.clamp(0.0, self.total);
        self.player.seek(tick(secs));
        self.sought = Some((secs, Instant::now(), Instant::now()));
        self.moved = Instant::now();
    }

    fn toggle(&mut self) {
        let play = !self.playing();
        if play {
            // from the end, or from a cut that reaches it, start over
            let now = self.now();
            let last = self.kept().last().map_or(self.total, |k| k.1);
            if self.player.done() || self.skip && now >= last - 0.1 {
                self.seek(0.0);
            }
        }
        self.player.set_playing(play);
    }

    /// While playing: jump to the end of the cut the song is in.
    fn jump(&mut self) {
        let now = self.now(); // also finds out that a seek has arrived
        if !self.skip || self.sought.is_some() || !self.playing() {
            return;
        }
        let Some(&(_, end)) = self.cuts.iter().find(|c| c.0 <= now && now < c.1 - 0.05) else { return };
        if end >= self.total - 0.05 {
            self.player.set_playing(false);
        } else {
            self.seek(end);
        }
    }

    fn remember(&mut self) {
        self.undo.push(self.cuts.clone());
    }

    fn undo(&mut self) {
        if let Some(cuts) = self.undo.pop() {
            self.cuts = cuts;
        }
    }

    fn cut(&mut self, part: Span) {
        self.remember();
        cut::add(&mut self.cuts, part, self.total);
        if self.undo.last() == Some(&self.cuts) {
            self.undo.pop();
        }
    }

    fn cut_marked(&mut self) {
        if let Some(part) = self.marked.take() {
            self.cut(part);
        }
    }

    /// The song begins (or ends) at `now`. Said again, it replaces the first time.
    fn trim(&mut self, now: f64, end: bool) {
        self.remember();
        let total = self.total;
        self.cuts.retain(|c| if end { c.1 < total } else { c.0 > 0.0 });
        cut::add(&mut self.cuts, if end { (now, total) } else { (0.0, now) }, total);
        self.marked = None;
    }

    fn zoom(&mut self, by: f64, around: f64) {
        let window = (self.window * by).clamp(2.0_f64.min(self.total), self.total);
        self.from = around - (around - self.from) * window / self.window;
        self.window = window;
        self.from = self.from.clamp(0.0, self.total - window);
    }

    pub fn keys(&mut self, ctx: &egui::Context) {
        if ctx.egui_wants_keyboard_input() {
            return;
        }
        let pressed = |k| ctx.input(|i| i.key_pressed(k));
        let step = if ctx.input(|i| i.modifiers.shift) { 0.1 } else { 2.0 };
        if pressed(Key::Space) {
            self.toggle();
        }
        for (key, d) in [(Key::ArrowLeft, -step), (Key::ArrowRight, step)] {
            if pressed(key) {
                let now = self.now();
                self.seek(now + d);
            }
        }
        if pressed(Key::Delete) || pressed(Key::Backspace) {
            self.cut_marked();
        }
        if pressed(Key::Escape) {
            self.marked = None;
        }
        if ctx.input(|i| i.modifiers.command) && pressed(Key::Z) {
            self.undo();
        }
    }

    pub fn ui(&mut self, ui: &mut egui::Ui) -> Option<Done> {
        self.jump();
        let mut done = None;
        ui.horizontal(|ui| {
            ui.heading("1. ตัดส่วนที่ไม่ต้องการ");
            ui.weak(self.path.file_name().unwrap_or_default().to_string_lossy());
        });
        egui::Panel::bottom("prepare-go").frame(egui::Frame::NONE).show(ui, |ui| {
            let kept = self.kept();
            let left = cut::length(&kept);
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                let text = if self.cuts.is_empty() { "ไม่ตัด ไปแยกเสียงร้อง" } else { "ตัด แล้วไปแยกเสียงร้อง" };
                if ui.add_enabled(!kept.is_empty(), egui::Button::new(text).fill(theme::ACCENT)).clicked() {
                    done = Some(Done::Go);
                }
                if ui.button("ยกเลิก").clicked() {
                    done = Some(Done::Cancel);
                }
                if kept.is_empty() {
                    ui.colored_label(theme::DANGER, "ตัดออกหมดทั้งเพลงแล้ว");
                } else if self.cuts.is_empty() {
                    ui.weak(format!("ความยาว {}", clock(self.total)));
                } else {
                    ui.colored_label(theme::OK, format!("เหลือ {} จาก {}", clock(left), clock(self.total)));
                }
                if self.marked.is_some() {
                    ui.colored_label(theme::GOLD, "ช่วงสีเหลืองยังไม่ได้ตัด กด \"ตัดช่วงที่เลือก\" ก่อน");
                }
            });
            ui.add_space(4.0);
        });
        egui::CentralPanel::default().frame(egui::Frame::NONE).show(ui, |ui| {
            self.buttons(ui);
            self.waveform(ui);
            ui.horizontal(|ui| {
                theme::help(ui, "คลิกเพื่อย้ายเส้นขาว · ลากเพื่อเลือกช่วง · ลากขอบเพื่อปรับ");
                let keys = "Space เล่น/พัก\n← → เลื่อน 2 วิ (กด Shift = 0.1 วิ)\nDelete ตัดช่วงที่เลือก\nEsc เลิกเลือก\nCtrl+Z เลิกทำ\nล้อเมาส์บนคลื่นเสียง ซูม";
                ui.label(egui::RichText::new("คีย์ลัด ⓘ").color(theme::MUTED).size(13.5)).on_hover_text(keys);
            });
            ui.add_space(4.0);
            // the page may be too slow for the one new frame of a paused video: look at it anyway for a while
            let settling = self.moved.elapsed() < Duration::from_secs(5) && !self.playing();
            if let Some(([w, h], px)) = if settling { self.player.redraw() } else { self.player.frame() } {
                let image = egui::ColorImage::from_rgba_unmultiplied([w, h], &px);
                match &mut self.picture {
                    Some(t) => t.set(image, TextureOptions::LINEAR),
                    None => self.picture = Some(ui.ctx().load_texture("prepare", image, TextureOptions::LINEAR)),
                }
            }
            match self.picture.clone() {
                Some(t) => {
                    ui.horizontal_top(|ui| {
                        let room = Vec2::new(ui.available_width() - 440.0, ui.available_height());
                        let size = t.resolution_vec2() * (room.x / t.resolution_vec2().x).min(room.y / t.resolution_vec2().y).max(0.0);
                        ui.add(egui::Image::new((t.id(), size)));
                        ui.vertical(|ui| self.list(ui));
                    });
                }
                None => self.list(ui),
            }
        });
        done
    }

    fn buttons(&mut self, ui: &mut egui::Ui) {
        let now = self.now();
        ui.horizontal_wrapped(|ui| {
            let playing = self.playing();
            let button = egui::Button::new(if playing { "⏸" } else { "▶" }).min_size(Vec2::new(44.0, 0.0));
            if ui.add(button).on_hover_text("เล่น/พัก (Space)").clicked() {
                self.toggle();
            }
            ui.monospace(clock(now));
            ui.separator();
            if ui.button("ให้เพลงเริ่มตรงนี้").on_hover_text("ตัดทุกอย่างก่อนเส้นขาว").clicked() {
                self.trim(now, false);
            }
            if ui.button("ให้เพลงจบตรงนี้").on_hover_text("ตัดทุกอย่างหลังเส้นขาว").clicked() {
                self.trim(now, true);
            }
            if ui.add_enabled(self.marked.is_some(), egui::Button::new("ตัดช่วงที่เลือก")).on_hover_text("Delete").clicked() {
                self.cut_marked();
            }
            if ui.add_enabled(!self.undo.is_empty(), egui::Button::new("เลิกทำ")).on_hover_text("Ctrl+Z").clicked() {
                self.undo();
            }
            ui.separator();
            ui.checkbox(&mut self.skip, "ข้ามส่วนที่ตัดตอนฟัง");
            // wrap between groups, never inside one
            if ui.available_size_before_wrap().x < 150.0 {
                ui.end_row();
            } else {
                ui.separator();
            }
            ui.label("ซูม");
            if ui.add_enabled(self.window < self.total, egui::Button::new("−")).clicked() {
                self.zoom(2.0, now);
            }
            if ui.add_enabled(self.window > 2.0, egui::Button::new("+")).clicked() {
                self.zoom(0.5, now);
            }
        });
    }

    fn waveform(&mut self, ui: &mut egui::Ui) {
        // a song without a picture has the room to itself
        let height = if self.picture.is_some() { (ui.available_height() * 0.28).clamp(96.0, 150.0) } else { (ui.available_height() * 0.4).clamp(96.0, 240.0) };
        let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), height), Sense::click_and_drag());
        let now = self.now();
        // follow the song, page by page
        if self.drag.is_none() && self.playing() && !(self.from..self.from + self.window).contains(&now) {
            self.from = (now - self.window * 0.05).clamp(0.0, self.total - self.window);
        }
        if let Some(pos) = resp.hover_pos() {
            let (scroll, pinch) = ui.input(|i| (i.smooth_scroll_delta(), i.zoom_delta()));
            let at = self.from + ((pos.x - rect.left()) / rect.width()) as f64 * self.window;
            if scroll.y != 0.0 || pinch != 1.0 {
                self.zoom((-scroll.y as f64 / 200.0).exp() / pinch as f64, at);
            }
            if scroll.x != 0.0 {
                self.from = (self.from - (scroll.x / rect.width()) as f64 * self.window).clamp(0.0, self.total - self.window);
            }
        }
        let (from, window, total) = (self.from, self.window, self.total);
        let x = |t: f64| rect.left() + ((t - from) / window) as f32 * rect.width();
        let time = |px: f32| (from + ((px - rect.left()) / rect.width()) as f64 * window).clamp(0.0, total);

        // the edge under the pointer: those of the marked part lie on top
        let edge = |px: f32| {
            let ends = |i: Option<usize>, s: Span| [(i, s.0, s.1), (i, s.1, s.0)];
            let all = self.marked.iter().flat_map(|&s| ends(None, s)).chain(self.cuts.iter().enumerate().flat_map(|(i, &s)| ends(Some(i), s)));
            // the very start and end of the song are not for moving
            all.filter(|e| e.1 > 0.0 && e.1 < total && (x(e.1) - px).abs() < 6.0).map(|e| Drag::Edge(e.0, e.2)).next()
        };
        let over = resp.hover_pos().and_then(|p| edge(p.x));
        if over.is_some() || matches!(self.drag, Some(Drag::Edge(..))) {
            ui.set_cursor_icon(CursorIcon::ResizeHorizontal);
        }
        if resp.drag_started() {
            // the drag is noticed only some pixels on
            let press = ui.input(|i| i.pointer.press_origin()).or(resp.interact_pointer_pos()).map_or(0.0, |p| p.x);
            let drag = edge(press).unwrap_or(Drag::New(time(press)));
            if let Drag::Edge(Some(_), _) = drag {
                self.remember();
            }
            self.drag = Some(drag);
        }
        if let (Some(drag), Some(p)) = (self.drag, resp.interact_pointer_pos()) {
            let at = time(p.x);
            let span = |other: f64| (at.min(other), at.max(other));
            match drag {
                Drag::New(other) | Drag::Edge(None, other) => self.marked = Some(span(other)),
                Drag::Edge(Some(i), other) => {
                    if let Some(c) = self.cuts.get_mut(i) {
                        *c = span(other);
                    }
                }
            }
        }
        if resp.drag_stopped() {
            if let Some(Drag::Edge(Some(_), _)) = self.drag {
                self.tidy();
            }
            self.drag = None;
        } else if resp.clicked()
            && let Some(p) = resp.interact_pointer_pos()
        {
            self.marked = None;
            self.seek(time(p.x));
        }

        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, CornerRadius::same(6), theme::NAVY_2);
        let step = [0.5, 1.0, 5.0, 10.0, 30.0, 60.0, 300.0].into_iter().find(|s| s / window * rect.width() as f64 > 60.0).unwrap_or(900.0);
        for n in (from / step).ceil() as u64..=((from + window) / step) as u64 {
            let t = n as f64 * step;
            painter.line_segment([Pos2::new(x(t), rect.top()), Pos2::new(x(t), rect.top() + 8.0)], Stroke::new(1.0, theme::LINE));
            let text = if step < 1.0 { clock(t) } else { format!("{}:{:02}", t as u64 / 60, t as u64 % 60) };
            painter.text(Pos2::new(x(t) + 3.0, rect.top()), Align2::LEFT_TOP, text, FontId::monospace(10.0), theme::MUTED);
        }
        let (mid, half) = (rect.center().y + 6.0, rect.height() / 2.0 - 12.0);
        let mut px = rect.left();
        while px < rect.right() {
            let (a, b) = (time(px), time(px + 1.0));
            let peaks = self.peaks.get((a * 100.0) as usize..((b * 100.0) as usize + 1).min(self.peaks.len())).unwrap_or_default();
            let gone = self.cuts.iter().any(|c| c.0 <= a && a < c.1);
            let color = if gone { theme::LINE } else { theme::ACCENT };
            // the loudest and, brighter, the usual: songs are pressed so loud that the first alone is one solid bar
            let loudest = peaks.iter().fold(0.0, |m: f32, p| m.max(*p));
            let usual = peaks.iter().sum::<f32>() / peaks.len().max(1) as f32;
            for (level, color) in [(loudest, color.gamma_multiply(0.4)), (usual.powf(1.5), color)] {
                let h = level.clamp(0.01, 1.0) * half;
                painter.vline(px + 0.5, mid - h..=mid + h, Stroke::new(1.0, color));
            }
            px += 1.0;
        }
        let part = |s: Span| Rect::from_min_max(Pos2::new(x(s.0), rect.top()), Pos2::new(x(s.1), rect.bottom()));
        for (s, color) in self.cuts.iter().map(|&s| (s, theme::DANGER)).chain(self.marked.map(|s| (s, theme::GOLD))) {
            painter.rect_filled(part(s), 0, color.gamma_multiply(0.22));
            for t in [s.0, s.1] {
                painter.vline(x(t), rect.y_range(), Stroke::new(2.0, color));
            }
        }
        painter.vline(x(now), rect.y_range(), Stroke::new(2.0, Color32::WHITE));
    }

    /// Bring the cuts in order again after one was changed by hand.
    fn tidy(&mut self) {
        let mut cuts = Vec::new();
        for &c in &self.cuts {
            cut::add(&mut cuts, c, self.total);
        }
        self.cuts = cuts;
    }

    /// Every cut, with its ends to type.
    fn list(&mut self, ui: &mut egui::Ui) {
        if self.cuts.is_empty() {
            ui.label("ยังไม่ได้ตัดช่วงไหน");
            ui.weak("ตัดหัวท้าย: คลิกบนคลื่นเสียงให้เส้นขาวอยู่ตรงจุดนั้น แล้วกด \"ให้เพลงเริ่มตรงนี้\" หรือ \"ให้เพลงจบตรงนี้\"");
            ui.weak("ตัดช่วงกลาง: ลากคลุมช่วงนั้น แล้วกด \"ตัดช่วงที่เลือก\"");
            return;
        }
        ui.label("ส่วนที่จะตัดออก");
        let (mut remove, mut listen, mut begun, mut ended) = (None, None, false, false);
        let before = self.cuts.clone();
        egui::ScrollArea::vertical().id_salt("cuts").show(ui, |ui| egui::Grid::new("cut-rows").min_col_width(0.0).show(ui, |ui| {
            for (i, c) in self.cuts.iter_mut().enumerate() {
                {
                    let mut time = |ui: &mut egui::Ui, v: &mut f64, range: std::ops::RangeInclusive<f64>| {
                        let r = ui.add(egui::DragValue::new(v).range(range).speed(0.05).max_decimals(2).custom_formatter(|n, _| format!("{}:{:05.2}", n as u64 / 60, n % 60.0)).custom_parser(seconds));
                        begun |= r.drag_started() || r.gained_focus();
                        ended |= r.drag_stopped() || r.lost_focus();
                    };
                    let (a, b) = *c;
                    time(ui, &mut c.0, 0.0..=b);
                    ui.label("ถึง");
                    time(ui, &mut c.1, a..=self.total);
                    ui.weak(format!("{:.1} วิ", c.1 - c.0));
                    if ui.button("ฟังรอยต่อ").on_hover_text("เล่นจาก 3 วินาทีก่อนรอยตัด").clicked() {
                        listen = Some(c.0);
                    }
                    if ui.button("เอากลับ").on_hover_text("ไม่ตัดช่วงนี้").clicked() {
                        remove = Some(i);
                    }
                    ui.end_row();
                }
            }
        }));
        if begun || remove.is_some() {
            self.undo.push(before);
        }
        if let Some(i) = remove {
            self.cuts.remove(i);
        } else if ended {
            self.tidy();
            if self.undo.last() == Some(&self.cuts) {
                self.undo.pop();
            }
        }
        if let Some(at) = listen {
            self.skip = true;
            // the join is where the kept part before it ends; a cut at the start has none
            self.seek(if at > 0.0 { (at - 3.0).max(0.0) } else { 0.0 });
            self.player.set_playing(true);
        }
    }
}

/// `1:23.4` or `83.4`.
pub fn seconds(text: &str) -> Option<f64> {
    text.trim().split(':').try_fold(0.0, |sum, part| Some(sum * 60.0 + part.parse::<f64>().ok()?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times() {
        assert_eq!((clock(83.44), clock(59.96), clock(0.0)), ("1:23.4".into(), "1:00.0".into(), "0:00.0".into()));
        assert_eq!((seconds("1:23.5"), seconds(" 83.5 "), seconds("x")), (Some(83.5), Some(83.5), None));
    }

    /// Plays a real file over its cuts; skipped without libmpv or ffmpeg.
    #[test]
    fn trims_and_skips() {
        let dir = cut::Part(std::env::temp_dir().join(format!("uk-prepare-{}", std::process::id())));
        std::fs::create_dir_all(&dir.0).unwrap();
        // key pictures 10 s apart: a seek must not land on one of them
        let file = dir.0.join("a.mp4");
        let made = std::process::Command::new("ffmpeg")
            .args(["-v", "error", "-y", "-f", "lavfi", "-i", "testsrc=d=20:s=160x120:r=25", "-f", "lavfi", "-i", "sine=d=20", "-g", "250"])
            .arg(&file)
            .status()
            .is_ok_and(|s| s.success());
        if !made || crate::media::missing().is_some() {
            return;
        }
        let mut p = Prepare::new(file.clone(), cut::peaks(&file).unwrap(), None, false).unwrap();
        assert!((p.total - 20.0).abs() < 0.1);
        p.trim(3.0, false);
        p.trim(1.0, false); // changed my mind
        p.cut((2.0, 6.5));
        p.trim(8.0, true);
        assert_eq!((p.cuts.len(), p.cuts[0], p.cuts[1]), (3, (0.0, 1.0), (2.0, 6.5)));
        assert!((cut::length(&p.kept()) - 2.5).abs() < 0.01);
        let t0 = Instant::now();
        while p.player.duration() < 19.0 {
            assert!(t0.elapsed() < Duration::from_secs(10));
            std::thread::sleep(Duration::from_millis(20));
        }
        p.toggle();
        let (mut seen, mut ran) = (Vec::new(), false);
        while !ran || p.playing() {
            assert!(t0.elapsed() < Duration::from_secs(20), "still at {}", p.now());
            ran |= p.playing();
            p.jump();
            if p.sought.is_none() {
                seen.push(p.player.elapsed());
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let inside = seen.iter().filter(|t| (2.15..6.4).contains(*t)).count();
        assert!(inside == 0 && seen.iter().any(|t| (1.2..1.9).contains(t)) && seen.iter().any(|t| (6.6..7.9).contains(t)), "{seen:?}");
        assert!(*seen.last().unwrap() < 8.3, "stops where the song ends now");
        p.undo();
        assert_eq!(p.cuts.len(), 2);
    }

    /// A click right after the page opened counts too.
    #[test]
    fn seeks_while_opening() {
        let dir = cut::Part(std::env::temp_dir().join(format!("uk-seek-{}", std::process::id())));
        std::fs::create_dir_all(&dir.0).unwrap();
        let file = dir.0.join("a.mp3");
        let made = std::process::Command::new("ffmpeg").args(["-v", "error", "-y", "-f", "lavfi", "-i", "sine=d=20"]).arg(&file).status().is_ok_and(|s| s.success());
        if !made || crate::media::missing().is_some() {
            return;
        }
        let mut p = Prepare::new(file.clone(), cut::peaks(&file).unwrap(), None, false).unwrap();
        p.seek(12.0);
        let t0 = Instant::now();
        while p.sought.is_some() {
            assert_eq!(p.now().round(), 12.0);
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(t0.elapsed() < Duration::from_secs(4) && (p.player.elapsed() - 12.0).abs() < 0.3);
    }
}
