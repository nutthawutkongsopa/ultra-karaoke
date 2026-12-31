//! Song list window: find songs, add them, fix their details, delete them.

use super::{default_cut, App, Preview};
use crate::genre::{self, Artist};
use crate::i18n::t;
use crate::library::{self, CodeProblem, Mode, Place, Song};
use crate::theme;
use egui::{Align2, Color32, CursorIcon, FontId, Pos2, Rect, RichText, Sense, Stroke, Vec2};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;

// shortcut: the list stops at this many rows, search to reach the rest; page it if browsing everything matters
const LIMIT: usize = 5000;
const COLS: [(&str, f32); 5] = [("รหัสเพลง", 90.0), ("ชื่อเพลง", 300.0), ("ศิลปิน", 200.0), ("คีย์", 50.0), ("ชนิด", 60.0)];

#[derive(Default)]
pub(super) struct Manage {
    query: String,
    rows: Vec<Song>,
    /// Paths of the ticked songs.
    selected: HashSet<String>,
    /// The one ticked song being edited: its path, title, artist, key.
    edit: Option<(String, String, String, String)>,
    /// Its genre as chosen by hand (`None` = by the app), and whether a new one is for all songs of the artist.
    genre: (Option<String>, bool),
    cut: Option<Cut>,
    /// Android: the one song's details stand in for the list, which has no room beside them.
    details: bool,
    /// The question about songs picked to be added.
    add: Option<AddAsk>,
    /// The artists and their genres, in place of the songs.
    artists: Option<Artists>,
}

#[derive(Default)]
struct Artists {
    all: Vec<Artist>,
    query: String,
    /// Only artists of this genre, "" = not known.
    genre: Option<&'static str>,
    /// The ones listed, as places in `all`. A new genre does not take its row away while the list is worked through.
    shown: Vec<usize>,
}

impl Artists {
    fn filter(&mut self) {
        let q = self.query.trim().to_lowercase();
        let fits = |a: &Artist| self.genre.is_none_or(|g| a.chosen.as_ref().unwrap_or(&a.genre) == g) && a.name.to_lowercase().contains(&q);
        self.shown = (0..self.all.len()).filter(|&i| fits(&self.all[i])).collect();
    }

    /// Returns the artist given another genre, and whether to go back to the songs.
    fn ui(&mut self, ui: &mut egui::Ui) -> (Option<usize>, bool) {
        let (mut changed, mut back) = (None, false);
        ui.horizontal(|ui| {
            back = ui.button(t("กลับไปรายการเพลง")).clicked();
            let mut layout = theme::layouter(FontId::proportional(16.0), false);
            let mut again = ui.add(theme::field(&mut self.query).hint_text(t("ค้นหาศิลปิน")).layouter(&mut layout).desired_width(220.0)).changed();
            let shown = self.genre.map_or(t("ทุกแนวเพลง"), |g| t(genre::label(g)));
            egui::ComboBox::from_id_salt("artists-genre").width(180.0).height(400.0).selected_text(shown).show_ui(ui, |ui| {
                again |= ui.selectable_value(&mut self.genre, None, t("ทุกแนวเพลง")).changed();
                for id in genre::GENRES.iter().map(|g| g.0).chain([""]) {
                    again |= ui.selectable_value(&mut self.genre, Some(id), t(genre::label(id))).changed();
                }
            });
            if again {
                self.filter();
            }
            theme::help(ui, &format!("{} {}", super::settings::thousands(self.shown.len()), t("ศิลปิน")));
        });
        theme::help(ui, t("เลือกแล้วใช้กับทุกเพลงของศิลปินทันที ยกเว้นเพลงที่เลือกแนวไว้เอง"));
        ui.separator();
        let row = theme::row_h(34.0).max(ui.spacing().interact_size.y); // as tall as the list to pick from
        egui::ScrollArea::vertical().auto_shrink(false).show_rows(ui, row, self.shown.len(), |ui, range| {
            for &i in &self.shown[range] {
                let a = &mut self.all[i];
                ui.horizontal(|ui| {
                    let cell = |ui: &mut egui::Ui, w: f32, text: RichText| {
                        ui.allocate_ui_with_layout(egui::vec2(w, row), egui::Layout::left_to_right(egui::Align::Center), |ui| {
                            ui.set_min_width(w);
                            ui.add(egui::Label::new(text).truncate().selectable(false));
                        });
                    };
                    let w = (ui.available_width() - 400.0).clamp(120.0, 500.0);
                    cell(ui, w, RichText::new(&a.name));
                    cell(ui, 90.0, RichText::new(format!("{} {}", super::settings::thousands(a.songs), t("เพลง"))).color(theme::MUTED));
                    if genre_combo(ui, ("artist-genre", &a.name), &mut a.chosen, &a.genre) {
                        changed = Some(i);
                    }
                });
            }
        });
        (changed, back)
    }
}

/// Pick a genre by hand, or leave it to the app, which says `auto`. Returns whether it changed.
fn genre_combo(ui: &mut egui::Ui, id: impl egui::AsIdSalt, chosen: &mut Option<String>, auto: &str) -> bool {
    let before = chosen.clone();
    let shown = chosen.as_deref().map_or_else(|| format!("{} ({})", t("อัตโนมัติ"), t(genre::label(auto))), |g| t(genre::label(g)).into());
    egui::ComboBox::from_id_salt(id).width(230.0).height(400.0).selected_text(shown).show_ui(ui, |ui| {
        ui.selectable_value(chosen, None, t("อัตโนมัติ"));
        for id in genre::GENRES.iter().map(|g| g.0).chain([""]) {
            ui.selectable_value(chosen, Some(id.into()), t(genre::label(id)));
        }
    });
    *chosen != before
}

/// Medley cut of the song being edited (MIDI only), in bars, end exclusive.
struct Cut {
    song: Song,
    a: u32,
    b: u32,
    bars: u32,
    auto: (u32, u32),
    saved: Option<(u32, u32)>,
    /// First bar and text of each lyric line.
    lines: Vec<(u32, String)>,
    bar_ticks: u32,
    grab: Option<Grab>,
    /// Start of the cut being listened to; it plays again from the start when that moves.
    heard: u32,
}

/// What is being dragged on the cut's timeline.
#[derive(Clone, Copy)]
enum Grab {
    Start,
    End,
    /// The whole cut, held this many bars from its start.
    Move(f32),
    /// A new cut, drawn out from this bar.
    New(u32),
}

/// Pin the start (or the end) of a cut at `bar`; past the other end, the cut moves there whole.
fn pin((a, b): (u32, u32), bar: u32, end: bool, bars: u32) -> (u32, u32) {
    match end {
        false if bar < b => (bar, b),
        false => (bar, (bar + b - a).min(bars)),
        true if bar >= a => (a, bar + 1),
        true => ((bar + 1).saturating_sub(b - a), bar + 1),
    }
}

impl Grab {
    /// The cut (a, b) after dragging to `x`, in bars from the start of a song of `bars` bars.
    fn drag(self, x: f32, (a, b): (u32, u32), bars: u32) -> (u32, u32) {
        let x = x.clamp(0.0, bars as f32);
        match self {
            Grab::Start => ((x.round() as u32).min(b - 1), b),
            Grab::End => (a, (x.round() as u32).max(a + 1)),
            Grab::Move(off) => {
                let to = ((x - off).round().max(0.0) as u32).min(bars - (b - a));
                (to, to + b - a)
            }
            Grab::New(from) => {
                let to = (x as u32).min(bars - 1);
                (from.min(to), from.max(to) + 1)
            }
        }
    }
}

impl Cut {
    fn open(db: &rusqlite::Connection, song: &Song) -> Option<Self> {
        let l = library::load(song).ok()?;
        let bar = l.midi.bar_ticks().max(1);
        let bars = l.midi.end_tick / bar + 1;
        let auto = default_cut(&l.lines, &l.midi);
        let saved = library::song_cut(db, &song.path);
        let (a, b) = saved.unwrap_or(auto);
        let a = a.min(bars - 1);
        let sung = l.lines.iter().filter(|x| x.start() != u32::MAX && !x.text.trim().is_empty());
        let lines = sung.map(|x| (x.start() / bar, x.text.trim().to_string())).collect();
        Some(Cut { song: song.clone(), a, b: b.clamp(a + 1, bars), bars, auto, saved, lines, bar_ticks: bar, grab: None, heard: 0 })
    }

    /// The line being sung at `bar`.
    fn lyric(&self, bar: u32) -> &str {
        self.lines.iter().rev().find(|l| l.0 <= bar).map_or("-", |l| &l.1)
    }

    /// The song as a strip of bars with its lyrics; drag the cut's ends, the cut itself, or a new one.
    /// Returns whether a change is finished, and the bar clicked to play from.
    fn timeline(&mut self, ui: &mut egui::Ui, playhead: Option<u32>) -> (bool, Option<u32>) {
        let (area, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 64.0), Sense::click_and_drag());
        let w = area.width() / self.bars as f32;
        let x_of = |bar: u32| area.left() + bar as f32 * w;
        let bar_at = |p: Pos2| (p.x - area.left()) / w;
        let (a, b, bars) = (self.a, self.b, self.bars);
        let grab_at = |p: Pos2| {
            let (da, db) = ((p.x - x_of(a)).abs(), (p.x - x_of(b)).abs());
            if da.min(db) <= if crate::app::ANDROID { 24.0 } else { 8.0 } {
                if da < db { Grab::Start } else { Grab::End }
            } else if (x_of(a)..x_of(b)).contains(&p.x) {
                Grab::Move(bar_at(p) - a as f32)
            } else {
                Grab::New((bar_at(p).max(0.0) as u32).min(bars - 1))
            }
        };
        if let Some(p) = resp.hover_pos() {
            ui.set_cursor_icon(match self.grab.unwrap_or_else(|| grab_at(p)) {
                Grab::Start | Grab::End => CursorIcon::ResizeHorizontal,
                Grab::Move(_) => CursorIcon::Grab,
                Grab::New(_) => CursorIcon::Crosshair,
            });
        }
        let (ctrl, left, right) = ui.input(|i| (i.modifiers.command, i.pointer.primary_pressed(), i.pointer.secondary_pressed()));
        if resp.drag_started_by(egui::PointerButton::Primary) && !ctrl {
            self.grab = ui.input(|i| i.pointer.press_origin()).map(grab_at);
        }
        let mut done = false;
        // Ctrl+click pins the start, Ctrl+right-click the end, as in the lyric timing editor
        if ctrl && (left || right) && let Some(p) = resp.hover_pos() {
            let bar = (bar_at(p).max(0.0) as u32).min(bars - 1);
            (self.a, self.b) = pin((a, b), bar, right, bars);
            done = true;
        }
        if let (Some(g), Some(p)) = (self.grab, resp.interact_pointer_pos()) {
            (self.a, self.b) = g.drag(bar_at(p), (self.a, self.b), self.bars);
        }
        if resp.drag_stopped() {
            done |= self.grab.take().is_some();
        }
        let play = resp.interact_pointer_pos().filter(|_| resp.clicked() && !ctrl);
        let play = play.map(|p| (bar_at(p).max(0.0) as u32).min(bars - 1));

        let painter = ui.painter_at(area);
        painter.rect_filled(area, 4.0, theme::NAVY_2);
        let lyrics = Rect::from_min_max(Pos2::new(area.left(), area.top() + 18.0), Pos2::new(area.right(), area.bottom() - 4.0));
        for (i, (bar, text)) in self.lines.iter().enumerate() {
            let end = self.lines.get(i + 1).map_or(self.bars, |n| n.0);
            let r = Rect::from_x_y_ranges(x_of(*bar)..=x_of(end), lyrics.y_range());
            painter.rect_filled(r, 0.0, if i % 2 == 0 { theme::NAVY_3 } else { theme::NAVY_3.gamma_multiply(0.6) });
            if r.width() >= 36.0 {
                painter.with_clip_rect(r.shrink2(Vec2::new(2.0, 0.0)).intersect(ui.clip_rect())).text(r.left_center() + Vec2::new(3.0, 0.0), Align2::LEFT_CENTER, text, FontId::proportional(12.0), theme::MUTED);
            }
        }
        let step = [4, 8, 16, 32, 64].into_iter().find(|s| *s as f32 * w >= 34.0).unwrap_or(128);
        for bar in (0..self.bars).step_by(step) {
            painter.vline(x_of(bar), area.top()..=lyrics.top(), Stroke::new(1.0, theme::LINE));
            painter.text(Pos2::new(x_of(bar) + 3.0, area.top() + 2.0), Align2::LEFT_TOP, bar + 1, FontId::proportional(11.0), theme::MUTED);
        }
        let cut = Rect::from_x_y_ranges(x_of(self.a)..=x_of(self.b), area.y_range());
        painter.rect_filled(cut, 0.0, theme::GOLD.gamma_multiply(0.22));
        for x in [cut.left() + 2.0, cut.right() - 2.0] {
            painter.vline(x, area.y_range(), Stroke::new(4.0, theme::GOLD));
        }
        if let Some(tick) = playhead {
            painter.vline(area.left() + tick as f32 / self.bar_ticks as f32 * w, area.y_range(), Stroke::new(2.0, Color32::WHITE));
        }
        if self.grab.is_none() && let Some(p) = resp.hover_pos() {
            let bar = (bar_at(p).max(0.0) as u32).min(self.bars - 1);
            resp.on_hover_text_at_pointer(format!("{} {}  {}", t("ห้อง"), bar + 1, self.lyric(bar)));
        }
        (done, play)
    }

    fn ui(&mut self, ui: &mut egui::Ui, previewing: bool, playing: bool, tick: u32, idle: bool) -> Option<Act> {
        let mut act = None;
        let before = (self.a, self.b);
        ui.horizontal(|ui| {
            ui.label(RichText::new(t("ช่วงเมดเลย์")).color(theme::GOLD));
            // moving the start keeps the length
            let len = self.b - self.a;
            let mut from = self.a + 1;
            ui.label(t("ห้องเริ่ม"));
            let mut moved = ui.add(egui::DragValue::new(&mut from).range(1..=self.bars)).changed();
            let mut a = from - 1;
            if playing && ui.button(t("เริ่มที่ตำแหน่งที่เล่นอยู่")).clicked() {
                (a, moved) = (tick / self.bar_ticks, true);
            }
            if moved {
                self.a = a.min(self.bars - 1);
                self.b = (self.a + len).min(self.bars);
            }
            ui.label(t("ห้องจบ"));
            ui.add(egui::DragValue::new(&mut self.b).range(self.a + 1..=self.bars));
            theme::help(ui, &format!("{} {}  ·  {}  {}  {}", self.b - self.a, t("ห้อง"), self.lyric(self.a), if crate::app::ANDROID { "-" } else { "→" }, self.lyric(self.b - 1)));
        });
        let numbers = before != (self.a, self.b);
        let (dragged, play) = self.timeline(ui, (playing || previewing).then_some(tick));
        theme::help(ui, if crate::app::ANDROID { t("แตะแถบเพื่อเล่นจากตรงนั้น หรือลากขอบสีทองเพื่อปรับช่วง") } else { t("คลิก เล่นจากตรงนั้น  ·  ลากขอบหรือทั้งช่วงสีทอง  ·  Ctrl+คลิกซ้าย ปักจุดเริ่ม  ·  Ctrl+คลิกขวา ปักจุดจบ") });
        // what is being listened to follows the cut
        if previewing && (numbers || dragged) {
            act = Some(Act::Follow);
        }
        if let Some(bar) = play {
            act = Some(Act::PlayFrom(bar));
        }
        ui.horizontal(|ui| {
            if ui.add_enabled(self.saved != Some((self.a, self.b)), egui::Button::new(t("บันทึกช่วงเมดเลย์"))).clicked() {
                act = Some(Act::Save(Some((self.a, self.b))));
            }
            if ui.add_enabled(self.saved.is_some(), egui::Button::new(t("กลับไปใช้ช่วงอัตโนมัติ"))).clicked() {
                act = Some(Act::Save(None));
            }
            let label = if previewing { t("หยุด") } else { t("ลองฟัง") };
            if ui.add_enabled(previewing || idle, egui::Button::new(label)).on_disabled_hover_text(t("หยุดเพลงก่อน (F7) จึงจะลองฟังได้")).clicked() {
                act = Some(Act::Preview);
            }
            theme::help(ui, if self.saved.is_some() { t("บันทึกไว้แล้ว เมดเลย์จะเล่นช่วงนี้ทุกครั้ง") } else { t("ยังไม่ได้บันทึก เมดเลย์จะเล่น 16 ห้องจากเนื้อร้องแรก") });
        });
        act
    }
}

enum Act {
    Save(Option<(u32, u32)>),
    Preview,
    /// The cut changed while listening to it.
    Follow,
    /// Listen from this bar.
    PlayFrom(u32),
}

/// The code template last used for picked files, in the settings table.
const TEMPLATE_KEY: &str = "code_template";

/// Songs picked to be added, to be given free codes and a place.
struct AddAsk {
    songs: Vec<AddRow>,
    /// Files that are not songs, and why.
    refused: Vec<String>,
    /// The library folder to bring them into (`None`: they stay where they are).
    root: Option<String>,
    /// Codes to give the songs, such as `YT######`.
    template: String,
    /// Move them there instead of copying.
    moving: bool,
    /// Codes were changed or songs taken out: closing asks first.
    edited: bool,
    /// Asking whether to drop those edits.
    leaving: bool,
}

struct AddRow {
    song: Song,
    /// What the library has against its code.
    clash: Option<String>,
    /// An earlier row has the same code.
    twice: bool,
}

impl AddRow {
    fn problem(&self) -> Option<&str> {
        self.clash.as_deref().or_else(|| self.twice.then(|| t("ซ้ำกันเองในรายการนี้")))
    }
}

impl AddAsk {
    fn new(songs: Vec<Song>, refused: Vec<String>, db: &rusqlite::Connection) -> Self {
        let mut ask = AddAsk { songs: songs.into_iter().map(|song| AddRow { song, clash: None, twice: false }).collect(), refused, root: None, template: library::get_setting(db, TEMPLATE_KEY), moving: false, edited: false, leaving: false };
        ask.check_all(db);
        ask
    }

    fn place(&self) -> Place {
        match &self.root {
            None => Place::Keep,
            Some(root) if self.moving => Place::Move(root.into()),
            Some(root) => Place::Copy(root.into()),
        }
    }

    /// What the button does, with how many songs and to what end.
    fn action(&self, wrong: usize) -> String {
        let n = super::settings::thousands(self.songs.len() - wrong);
        let (verb, then) = match self.place() {
            Place::Keep => (t("เพิ่ม"), t("แล้วเพิ่ม")),
            Place::Copy(_) => (t("คัดลอก"), t("แล้วคัดลอก")),
            Place::Move(_) => (t("ย้าย"), t("แล้วย้าย")),
        };
        let songs = t("เพลง");
        if wrong == 0 { format!("{verb} {n} {songs}") } else { format!("{} {wrong} {songs} {then} {n} {songs}", t("ข้ามไป")) }
    }

    /// Check every song, and list those with a problem first.
    fn check_all(&mut self, db: &rusqlite::Connection) {
        for i in 0..self.songs.len() {
            self.check(db, i);
        }
        self.check_twice();
        self.songs.sort_by_key(|r| r.problem().is_none());
    }

    /// Check one song against the library: there may be thousands, too many for every key typed.
    fn check(&mut self, db: &rusqlite::Connection, i: usize) {
        let place = self.place();
        let row = &mut self.songs[i];
        row.clash = library::code_problem(db, &row.song, &place).map(|p| match p {
            CodeProblem::Invalid => t("รหัสว่างหรือมีอักขระที่ใช้ไม่ได้").to_string(),
            CodeProblem::Used(title) => format!("{}: {title}", t("ซ้ำกับเพลงในคลัง")),
            CodeProblem::FileExists => t("มีไฟล์ชื่อนี้ในคลังแล้ว").to_string(),
        });
    }

    /// Give every song a code from the template, or only those with a problem. False if it cannot be used.
    fn fill(&mut self, db: &rusqlite::Connection, all: bool) -> bool {
        let place = self.place();
        let (fill, keep): (Vec<_>, Vec<_>) = self.songs.iter_mut().partition(|r| all || r.problem().is_some());
        let avoid = keep.iter().map(|r| r.song.code.to_lowercase()).collect();
        let ok = library::fill_codes(db, &self.template, fill.into_iter().map(|r| &mut r.song), &place, &avoid);
        if ok {
            self.edited = true;
            self.check_all(db);
        }
        ok
    }

    fn check_twice(&mut self) {
        let mut seen = HashSet::new();
        for r in &mut self.songs {
            r.twice = !seen.insert(r.song.code.to_lowercase());
        }
    }
}

/// A dialog with the same margins as the windows.
pub(super) fn add_modal(id: &'static str) -> egui::Modal {
    egui::Modal::new(egui::Id::unique(id)).frame(egui::Frame::new().fill(theme::NAVY).stroke(Stroke::new(1.0, theme::LINE)).corner_radius(10).inner_margin(16))
}

fn file_name(path: &Path) -> String {
    path.file_name().unwrap_or_default().to_string_lossy().into_owned()
}

/// Download a video into the cache folder, where leftovers are cleaned up. It is not part of the cache.
/// `got`: megabytes on disk so far; the full size is not known before the end.
fn fetch(url: &str, id: &str, stop: &AtomicBool, got: &AtomicUsize) -> Result<PathBuf, String> {
    let dir = crate::ytcache::dir();
    let name = format!("{id}-adding");
    let mut child = crate::youtube::download(url, &dir, &name)?;
    let status = loop {
        if let Some(s) = child.try_wait().map_err(|e| e.to_string())? {
            break s;
        }
        if stop.load(Ordering::Relaxed) {
            crate::youtube::stop(&mut child);
            return Err(t("หยุดแล้ว").into());
        }
        // the joined .mkv would count everything twice
        let part = |f: &std::fs::DirEntry| f.file_name().to_str().is_some_and(|n| n.starts_with(&name) && !n.ends_with(".mkv"));
        let bytes: u64 = std::fs::read_dir(&dir).into_iter().flatten().flatten().filter(part).filter_map(|f| f.metadata().ok()).map(|m| m.len()).sum();
        got.fetch_max((bytes / 1_000_000) as usize, Ordering::Relaxed);
        std::thread::sleep(std::time::Duration::from_millis(200));
    };
    if status.success() { Ok(crate::ytcache::file(&dir, &name)) } else { Err(crate::youtube::error_of(&mut child)) }
}

/// Picked files being read, or songs being added, in the background.
pub(super) struct Adding {
    progress: Arc<AtomicUsize>,
    pub(super) stop: Arc<AtomicBool>,
    total: usize,
    /// Megabytes so far of a video on its way from YouTube.
    pub(super) online: Option<Arc<AtomicUsize>>,
    /// Only reading the files, to ask about them next.
    reading: bool,
    /// Songs left out because of their codes, and why.
    skipped: Vec<String>,
    /// The songs read or added, and why the others were not.
    pub(super) job: std::thread::JoinHandle<(Vec<Song>, Vec<String>)>,
}

impl Adding {
    fn start<T: Send + 'static>(items: Vec<T>, reading: bool, one: impl FnMut(&T) -> Result<Song, String> + Send + 'static) -> Self {
        Self::start_with(Arc::new(AtomicBool::new(false)), items, reading, one)
    }

    /// `start` for work that watches `stop` itself.
    fn start_with<T: Send + 'static>(stop: Arc<AtomicBool>, items: Vec<T>, reading: bool, mut one: impl FnMut(&T) -> Result<Song, String> + Send + 'static) -> Self {
        let progress = Arc::new(AtomicUsize::new(0));
        let (total, done, stopped) = (items.len(), progress.clone(), stop.clone());
        let job = std::thread::spawn(move || {
            let (mut songs, mut failed) = (Vec::new(), Vec::new());
            for i in &items {
                if stopped.load(Ordering::Relaxed) {
                    break;
                }
                match one(i) {
                    Ok(s) => songs.push(s),
                    Err(e) => failed.push(e),
                }
                done.fetch_add(1, Ordering::Relaxed);
            }
            (songs, failed)
        });
        Adding { progress, stop, total, online: None, reading, skipped: Vec::new(), job }
    }

    fn label(&self) -> String {
        if let Some(got) = &self.online {
            return format!("{} {} MB", t("กำลังโหลดจาก YouTube…"), got.load(Ordering::Relaxed));
        }
        let what = if self.reading { t("กำลังอ่านไฟล์") } else { t("กำลังเพิ่มเพลง") };
        format!("{what} {}/{}", super::settings::thousands(self.progress.load(Ordering::Relaxed)), super::settings::thousands(self.total))
    }
}

/// What an add left out; shown until it is closed.
pub(super) struct AddReport {
    added: usize,
    failed: Vec<String>,
    skipped: Vec<String>,
    /// Songs not reached before it was stopped.
    left: usize,
}

impl AddReport {
    /// One row each, the failed ones first, with whether it failed.
    fn row(&self, i: usize) -> (&str, bool) {
        self.failed.get(i).map_or_else(|| (self.skipped[i - self.failed.len()].as_str(), false), |f| (f, true))
    }

    fn text(&self) -> String {
        (0..self.failed.len() + self.skipped.len()).map(|i| {
            let (line, failed) = self.row(i);
            format!("{}\t{line}\n", if failed { t("ไม่สำเร็จ") } else { t("ข้าม") })
        }).collect()
    }
}

impl App {
    /// Keep the genre picked in the song's details, when it is a new one.
    fn save_genre(&mut self, path: &str, artist: &str, (genre, all): (Option<String>, bool)) -> rusqlite::Result<()> {
        let old = crate::genre::chosen(&self.db, path);
        if let (true, Some(g)) = (all, &genre) {
            crate::genre::choose_artist(&self.db, artist, Some(g))?;
            crate::genre::choose(&self.db, path, None)?; // it goes with its artist now
        } else if genre != old {
            crate::genre::choose(&self.db, path, genre.as_deref())?;
        }
        if all || (genre.is_none() && old.is_some()) {
            self.start_genres();
        }
        Ok(())
    }

    pub(super) fn open_manage(&mut self) {
        self.manage = Some(Manage { rows: library::search(&self.db, "", Mode::All, LIMIT), ..Default::default() });
    }

    /// Back from the artists or a song's details to the list. False when the list is up already.
    pub(super) fn leave_details(&mut self) -> bool {
        self.manage.as_mut().is_some_and(|m| m.artists.take().is_some() || std::mem::take(&mut m.details) && m.selected.len() == 1)
    }

    /// List the artists again with their genres as they are now, if they are up.
    pub(super) fn refresh_artists(&mut self) {
        if let Some(a) = self.manage.as_mut().and_then(|m| m.artists.as_mut()) {
            let all = genre::artists(&self.db).unwrap_or_default();
            let same = all.len() == a.all.len(); // the order does not go by genre: rows stay where they are
            a.all = all;
            if !same {
                a.filter();
            }
        }
    }

    pub(super) fn close_manage(&mut self) {
        // the question that follows reading has nowhere to be asked; adding goes on
        if let Some(a) = self.adding.as_ref().filter(|a| a.reading) {
            a.stop.store(true, Ordering::Relaxed);
        }
        self.manage = None;
        self.stop_preview();
    }

    fn cut_action(&mut self, act: Act, now: f64) {
        let Some(c) = self.manage.as_mut().and_then(|m| m.cut.as_mut()) else { return };
        match act {
            Act::Save(cut) => match library::set_song_cut(&self.db, &c.song.path, cut) {
                Ok(()) => {
                    c.saved = cut;
                    if cut.is_none() {
                        (c.a, c.b) = c.auto;
                    }
                    self.next = None; // it may be lined up with the old cut
                    self.toast(now, t("บันทึกแล้ว"));
                }
                Err(e) => self.toast(now, format!("{}: {e}", t("บันทึกไม่สำเร็จ"))),
            },
            Act::Follow => {
                let restart = std::mem::replace(&mut c.heard, c.a) != c.a;
                let (a, b) = (c.a * c.bar_ticks, c.b * c.bar_ticks);
                self.with_player(|p| {
                    if restart || p.tick() >= b {
                        p.seek(a);
                    }
                    p.stop_at = Some(b);
                });
            }
            Act::PlayFrom(bar) => {
                let (at, end) = (bar * c.bar_ticks, c.b * c.bar_ticks);
                if self.now.as_ref().is_some_and(|n| n.song.path == c.song.path) {
                    self.with_player(|p| p.seek(at)); // on stage: its own end stays
                } else if self.now.is_some() {
                    self.toast(now, t("หยุดเพลงก่อน (F7) จึงจะลองฟังได้"));
                } else {
                    if self.preview != Some(Preview::Cut) {
                        self.stop_preview();
                        self.cut_action(Act::Preview, now);
                    }
                    self.with_player(|p| {
                        p.seek(at);
                        p.stop_at = (at < end).then_some(end); // past the cut: on to the end of the song
                    });
                }
            }
            Act::Preview if self.preview.is_some() => self.stop_preview(),
            Act::Preview => {
                c.heard = c.a;
                let (song, a, b) = (c.song.clone(), c.a, c.b);
                match library::load(&song) {
                    Ok(l) => {
                        let bar = l.midi.bar_ticks().max(1);
                        self.preview = Some(Preview::Cut);
                        self.with_player(|p| {
                            p.melody_ch = l.vocal_ch;
                            p.load(l.midi);
                            p.set_transpose(0);
                            p.set_mute(None);
                            p.bpm_add = 0.0;
                            p.seek(a * bar);
                            p.stop_at = Some(b * bar);
                        });
                    }
                    Err(e) => self.toast(now, format!("{}: {e}", song.title)),
                }
            }
        }
    }

    /// Ask for song files and read them; `poll_add` then asks about their codes and place.
    fn pick_songs(&mut self) {
        let exts: Vec<String> = crate::media::AUDIO_EXTS.iter().chain(&crate::media::VIDEO_EXTS).chain(&["mid", "midi", "kar", "emk"]).flat_map(|e| [e.to_string(), e.to_uppercase()]).collect();
        if let Some(files) = rfd::FileDialog::new().add_filter(t("เพลง"), &exts).pick_files() {
            self.read_songs(files);
        }
    }

    fn read_songs(&mut self, files: Vec<PathBuf>) {
        self.adding = Some(Adding::start(files, true, |f| {
            library::song_of(f).ok_or_else(|| format!("{}: {}", file_name(f), t("ไม่ใช่เพลงคาราโอเกะที่รองรับ (MIDI ต้องมีเนื้อร้อง)")))
        }));
    }

    /// Esc in the dialogs of an add: close them, asking first if edits would be lost. False if none is open.
    pub(super) fn cancel_add(&mut self) -> bool {
        if self.manage.is_some() && self.add_report.take().is_some() {
            return true;
        }
        let Some(m) = &mut self.manage else { return false };
        match &mut m.add {
            None => return false,
            Some(ask) if ask.edited => ask.leaving = !ask.leaving,
            Some(_) => m.add = None,
        }
        true
    }

    /// Songs an add skipped or failed on.
    fn add_report_ui(&mut self, ctx: &egui::Context) {
        let Some(r) = &self.add_report else { return };
        let room = ctx.content_rect().size();
        let mut close = false;
        add_modal("add-report").show(ctx, |ui| {
            ui.set_width((room.x - 80.0).min(700.0));
            ui.heading(t("ผลการเพิ่มเพลง"));
            ui.add_space(6.0);
            let count = |ui: &mut egui::Ui, name: &str, n: usize, color: Color32| {
                if n > 0 {
                    ui.label(RichText::new(format!("{name} {} {}", super::settings::thousands(n), t("เพลง"))).color(color));
                }
            };
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 20.0;
                count(ui, t("เพิ่มแล้ว"), r.added, theme::OK);
                count(ui, t("ไม่สำเร็จ"), r.failed.len(), theme::DANGER);
                count(ui, t("ข้าม"), r.skipped.len(), theme::GOLD);
                count(ui, t("หยุดก่อนถึง"), r.left, theme::MUTED);
            });
            let n = r.failed.len() + r.skipped.len();
            if n > 0 {
                ui.separator();
                egui::ScrollArea::vertical().max_height((room.y - 260.0).clamp(60.0, 360.0)).auto_shrink([false, true]).show_rows(ui, 22.0, n, |ui, range| {
                    for i in range {
                        let (line, failed) = r.row(i);
                        let text = RichText::new(line).size(14.0).color(if failed { theme::DANGER } else { theme::TEXT });
                        ui.add(egui::Label::new(text).truncate()).on_hover_text(line);
                    }
                });
            }
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                close = ui.button(t("ปิดหน้าต่าง")).clicked();
                if n > 0 && ui.button(t("คัดลอกรายชื่อ")).clicked() {
                    ui.ctx().copy_text(r.text());
                }
            });
        });
        if close {
            self.add_report = None;
        }
    }

    /// The picked songs: a free code for each, and where to keep the files.
    fn add_ask_ui(&mut self, ctx: &egui::Context) {
        let roots = self.roots();
        let Some(ask) = self.manage.as_mut().and_then(|m| m.add.as_mut()) else { return };
        let (mut go, mut cancel, mut drop, mut moved, mut typed, mut remove, mut fill) = (false, false, false, false, None, None, None);
        let wrong = ask.songs.iter().filter(|r| r.problem().is_some()).count();
        let room = ctx.content_rect().size();
        add_modal("add-songs").show(ctx, |ui| {
            ui.set_width((room.x - 80.0).min(700.0));
            ui.heading(format!("{} ({} {})", t("เพิ่มเพลง"), super::settings::thousands(ask.songs.len()), t("เพลง")));
            ui.add_space(6.0);
            // the buttons stay on a small screen: all above them scrolls
            egui::ScrollArea::vertical().id_salt("add-body").max_height((room.y - 170.0).max(80.0)).auto_shrink([false, true]).show(ui, |ui| {
                ui.label(t("ตำแหน่งไฟล์"));
                moved |= ui.radio_value(&mut ask.root, None, t("ใช้ไฟล์จากที่อยู่ปัจจุบัน")).changed();
                for (moving, name) in [(false, t("คัดลอกเข้าคลังที่เก็บ")), (true, t("ย้ายเข้าคลังที่เก็บ"))] {
                    let on = ask.root.is_some() && ask.moving == moving;
                    if ui.add_enabled(!roots.is_empty(), egui::RadioButton::new(on, name)).clicked() && !on {
                        ask.moving = moving;
                        ask.root = ask.root.take().or_else(|| roots.first().cloned());
                        moved = true;
                    }
                }
                if roots.is_empty() {
                    theme::help(ui, t("ยังไม่มีโฟลเดอร์เพลง เพิ่มได้ที่ F12 › คลังเพลง"));
                }
                match &mut ask.root {
                    Some(root) => {
                        let shown = root.clone();
                        egui::ComboBox::from_id_salt("add-root").width(ui.available_width().min(480.0)).truncate().selected_text(&shown).show_ui(ui, |ui| {
                            for r in &roots {
                                moved |= ui.selectable_value(root, r.clone(), r).changed();
                            }
                        }).response.on_hover_text(shown);
                        if ask.moving {
                            ui.label(RichText::new(t("ย้ายเพลงพร้อม .lyr .cur และแทร็กเสียงร้อง ไฟล์จะไม่อยู่ที่เดิมแล้ว และไม่เขียนทับเพลงที่มีอยู่")).color(theme::GOLD).size(14.0));
                        } else {
                            theme::help(ui, t("คัดลอกเพลงพร้อม .lyr .cur และแทร็กเสียงร้อง ไฟล์ต้นฉบับยังอยู่ และไม่เขียนทับเพลงที่มีอยู่"));
                        }
                    }
                    None => theme::help(ui, t("ถ้าย้ายหรือลบไฟล์ เพลงจะเล่นไม่ได้")),
                }
                ui.separator();
                ui.horizontal(|ui| {
                    ui.label(t("รูปแบบรหัส"));
                    ui.add(theme::field(&mut ask.template).hint_text("YT######").desired_width(130.0));
                    let ready = !ask.template.trim().is_empty();
                    if ui.add_enabled(ready, egui::Button::new(t("ใส่รหัสให้ทุกเพลง"))).clicked() {
                        fill = Some(true);
                    }
                    if ui.add_enabled(ready && wrong > 0, egui::Button::new(t("เฉพาะเพลงที่รหัสมีปัญหา"))).clicked() {
                        fill = Some(false);
                    }
                });
                theme::help(ui, t("# คือเลขที่ระบบใส่ให้ เริ่มจาก 1 และข้ามรหัสที่มีแล้ว เช่น YT###### ได้ YT000001"));
                if wrong > 0 {
                    ui.label(RichText::new(format!("{} {} {}", t("แก้รหัสเพลง เอาออก หรือข้าม:"), super::settings::thousands(wrong), t("เพลง"))).color(theme::GOLD));
                }
                egui::ScrollArea::vertical().id_salt("add-list").max_height((room.y - 550.0).clamp(100.0, 300.0)).auto_shrink([false, true]).show_rows(ui, 46.0, ask.songs.len(), |ui, range| {
                    for i in range {
                        let row = &mut ask.songs[i];
                        let problem = row.problem().map(str::to_string);
                        let s = &mut row.song;
                        ui.push_id(s.path.clone(), |ui| ui.horizontal(|ui| {
                            ui.set_height(46.0);
                            let mut layout = theme::layouter(FontId::proportional(16.0), false);
                            let code = theme::field(&mut s.code).layouter(&mut layout).desired_width(130.0);
                            if ui.add(code).changed() {
                                typed = Some(i);
                            }
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if ui.button(t("เอาออก")).clicked() {
                                    remove = Some(i);
                                }
                                // the title, and under it what is wrong or the file it comes from
                                ui.allocate_ui_with_layout(Vec2::new(ui.available_width(), 46.0), egui::Layout::top_down(egui::Align::LEFT), |ui| {
                                    ui.spacing_mut().item_spacing.y = 0.0;
                                    ui.add(egui::Label::new(format!("{}  {}", s.title, s.artist)).truncate()).on_hover_text(&s.path);
                                    let (text, color) = problem.map_or_else(|| (file_name(Path::new(&s.path)), theme::MUTED), |p| (p, theme::DANGER));
                                    ui.add(egui::Label::new(RichText::new(&text).size(13.5).color(color)).truncate()).on_hover_text(format!("{text}\n{}", s.path));
                                });
                            });
                        }));
                    }
                });
                if !ask.refused.is_empty() {
                    let label = format!("{} {} {}", t("เพิ่มไม่ได้"), super::settings::thousands(ask.refused.len()), t("ไฟล์"));
                    egui::CollapsingHeader::new(RichText::new(label).color(theme::DANGER)).id_salt("add-refused").show(ui, |ui| {
                        egui::ScrollArea::vertical().id_salt("add-refused-list").max_height(110.0).auto_shrink([false, true]).show_rows(ui, 20.0, ask.refused.len(), |ui, range| {
                            for f in &ask.refused[range] {
                                ui.add(egui::Label::new(RichText::new(f).size(13.5)).truncate()).on_hover_text(f);
                            }
                        });
                    });
                }
            });
            ui.add_space(10.0);
            // no Enter shortcut: it would also fire on Cancel, and moving files cannot be undone
            ui.horizontal(|ui| {
                if ask.leaving {
                    ui.label(RichText::new(t("ทิ้งรหัสและรายการที่แก้ไว้หรือไม่")).color(theme::GOLD));
                    drop = ui.button(RichText::new(t("ทิ้ง")).color(theme::DANGER)).clicked();
                    cancel = ui.button(t("กลับไปแก้ต่อ")).clicked();
                } else {
                    let button = egui::Button::new(RichText::new(ask.action(wrong)).color(Color32::WHITE).strong()).fill(theme::ACCENT);
                    go = ui.add_enabled(ask.songs.len() > wrong, button).clicked();
                    cancel = ui.button(t("ยกเลิก")).clicked();
                }
            });
        });
        if let Some(i) = typed {
            ask.check(&self.db, i);
        }
        if let Some(i) = remove {
            ask.songs.remove(i);
        }
        if moved {
            ask.check_all(&self.db);
        } else if typed.is_some() || remove.is_some() {
            ask.edited = true;
            ask.check_twice();
        }
        let mut bad_template = false;
        if let Some(all) = fill {
            if ask.fill(&self.db, all) {
                library::set_setting(&self.db, TEMPLATE_KEY, ask.template.trim());
            } else {
                bad_template = true;
            }
        }
        go &= !moved && typed.is_none(); // what was just changed is shown before it is added
        if go && let Some(ask) = self.manage.as_mut().and_then(|m| m.add.take()) {
            let place = ask.place();
            let (wrong, fine): (Vec<AddRow>, Vec<AddRow>) = ask.songs.into_iter().partition(|r| r.problem().is_some());
            let skipped = wrong.iter().map(|r| format!("{}: {} ({})", file_name(Path::new(&r.song.path)), r.problem().unwrap_or_default(), r.song.code)).collect();
            self.add_songs(fine.into_iter().map(|r| r.song).collect(), place, skipped);
        } else if drop && let Some(m) = &mut self.manage {
            m.add = None;
        } else if cancel {
            self.cancel_add();
        }
        if bad_template {
            let now = ctx.input(|i| i.time);
            self.toast(now, t("รูปแบบรหัสต้องมี # ติดกันชุดเดียว ไม่เกิน 9 ตัว เช่น YT######"));
        }
    }

    /// Add songs to the library in the background: videos are big to copy.
    fn add_songs(&mut self, songs: Vec<Song>, place: Place, skipped: Vec<String>) {
        let db = library::open(&self.db_path).map_err(|e| e.to_string());
        let job = Adding::start(songs, false, move |s| {
            let added = db.as_ref().map_err(Clone::clone).and_then(|db| library::add_song(db, s, &place));
            added.and_then(|a| a.ok_or_else(|| t("มีไฟล์ชื่อนี้ในคลังแล้ว").to_string())).map_err(|e| format!("{}: {e}", file_name(Path::new(&s.path))))
        });
        self.adding = Some(Adding { skipped, ..job });
    }

    /// Add a video under the names given, not those in its file: a copy of `song.path` from the YouTube
    /// cache, or with `url` (and its video id) downloaded first.
    pub(super) fn add_video(&mut self, song: Song, root: PathBuf, url: Option<(String, String)>) {
        let db = library::open(&self.db_path).map_err(|e| e.to_string());
        let stop = Arc::new(AtomicBool::new(false));
        let got = Arc::new(AtomicUsize::new(0));
        let (stopped, online) = (stop.clone(), url.is_some().then(|| got.clone()));
        let job = Adding::start_with(stop, vec![song], false, move |s| {
            let db = db.as_ref().map_err(Clone::clone)?;
            let mut song = s.clone();
            let place = match &url {
                Some((url, id)) => {
                    song.path = fetch(url, id, &stopped, &got)?.to_string_lossy().into_owned();
                    Place::Move(root.clone())
                }
                None => Place::Copy(root.clone()),
            };
            let mut added = library::add_song(db, &song, &place)?.ok_or(t("มีไฟล์ชื่อนี้ในคลังแล้ว"))?;
            library::edit_song(db, &added.path, &s.title, &s.artist, &s.key).map_err(|e| e.to_string())?;
            (added.title, added.artist) = (s.title.clone(), s.artist.clone());
            crate::tags::write(Path::new(&added.path), &s.title, &s.artist).map_err(|e| format!("{}: {e}", t("บันทึกในคลังแล้ว แต่เขียนลงไฟล์เพลงไม่ได้")))?;
            Ok(added)
        });
        self.adding = Some(Adding { online, ..job });
    }

    /// Tell how writing the names into a song's file went.
    pub(super) fn poll_tagging(&mut self, now: f64) {
        let Some(job) = self.tagging.take_if(|j| j.is_finished()) else { return };
        match job.join().unwrap_or_else(|_| Err("panic".into())) {
            Ok(()) => self.toast(now, t("บันทึกแล้ว")),
            Err(e) => self.toast(now, format!("{}: {e}", t("บันทึกในคลังแล้ว แต่เขียนลงไฟล์เพลงไม่ได้"))),
        }
    }

    /// Ask about songs just read, or show what a finished add brought in.
    pub(super) fn poll_add(&mut self, now: f64) {
        let Some(a) = self.adding.take_if(|a| a.job.is_finished()) else { return };
        let (added, failed) = a.job.join().unwrap_or_else(|_| (Vec::new(), vec![t("เพิ่มไม่สำเร็จ").into()]));
        let left = a.total - (added.len() + failed.len()).min(a.total);
        if a.reading {
            if a.stop.load(Ordering::Relaxed) {
                // stopped before the question: nothing was added
            } else if added.is_empty() {
                self.add_report = Some(AddReport { added: 0, failed, skipped: Vec::new(), left });
            } else if let Some(m) = &mut self.manage {
                m.add = Some(AddAsk::new(added, failed, &self.db));
            }
            return;
        }
        let mut msg = match added.as_slice() {
            [s] => format!("{}: {} {}", t("เพิ่มแล้ว"), s.code, s.title),
            _ => format!("{}: {} {}", t("เพิ่มแล้ว"), super::settings::thousands(added.len()), t("เพลง")),
        };
        if let (Some(e), None) = (failed.first(), &self.manage) {
            msg = format!("{}: {e}", t("เพิ่มไม่สำเร็จ")); // the report belongs to the song list window
        } else if !failed.is_empty() || !a.skipped.is_empty() || left > 0 {
            if !failed.is_empty() {
                msg += &format!("  ·  {} {} {}", t("ไม่สำเร็จ"), super::settings::thousands(failed.len()), t("เพลง"));
            }
            self.add_report = Some(AddReport { added: added.len(), failed, skipped: a.skipped, left });
        }
        self.toast(now, msg);
        self.research();
        // one song is found and opened for editing, several are listed
        if let [s] = added.as_slice() && let Some(m) = &mut self.manage {
            m.query = s.code.clone();
            m.selected = HashSet::from([s.path.clone()]);
        }
        self.refresh_manage();
        if added.len() > 1 && let Some(m) = &mut self.manage {
            m.query.clear();
            m.selected.clear();
            m.rows = added;
        }
    }

    /// Re-read the list after the library changed.
    pub(super) fn refresh_manage(&mut self) {
        if let Some(m) = &mut self.manage {
            m.rows = library::search(&self.db, &m.query, Mode::All, LIMIT);
            m.selected.retain(|p| m.rows.iter().any(|s| &s.path == p));
            m.edit = None;
        }
    }

    pub(super) fn manage_ui(&mut self, ctx: &egui::Context) {
        let tick = self.with_player(|p| p.tick()).unwrap_or(0);
        if self.manage.is_none() && let Some(a) = &self.adding && !a.reading {
            egui::Area::new(egui::Id::unique("adding")).anchor(Align2::LEFT_TOP, [16.0, 16.0]).interactable(false).show(ctx, |ui| {
                ui.label(RichText::new(a.label()).color(theme::MUTED));
            });
        }
        let can_pack = self.can_pack();
        let Some(m) = &mut self.manage else { return };
        let mut act = None;
        let (mut open, mut refresh, mut delete, mut save, mut add, mut online) = (true, false, false, false, false, false);
        let (mut artists, mut artist, mut back, mut pack) = (false, None, false, false);
        let (scanning, yt) = (self.scan.is_some(), self.prefs.yt_enabled);
        let adding = self.adding.as_ref();
        let room = ctx.content_rect();
        let window = egui::Window::new(t("จัดการรายการเพลง"))
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .fixed_size([(room.width() - 80.0).clamp(760.0, 1100.0), (room.height() - 100.0).clamp(480.0, 820.0)])
            .pivot(egui::Align2::CENTER_CENTER)
            .default_pos(room.center());
        theme::full(ctx, window)
            .show(ctx, |ui| {
                if let Some(a) = &mut m.artists {
                    (artist, back) = a.ui(ui);
                    return;
                }
                let font = FontId::proportional(16.0);
                ui.horizontal(|ui| {
                    let mut layout = theme::layouter(font.clone(), false);
                    let find = theme::field(&mut m.query)
                        .hint_text(t("ค้นหาด้วยรหัส ชื่อเพลง หรือศิลปิน"))
                        .layouter(&mut layout)
                        .desired_width(300.0);
                    refresh = ui.add(find).changed();
                    let more = if m.rows.len() == LIMIT { "+" } else { "" };
                    theme::help(ui, &format!("{}{more} {}", super::settings::thousands(m.rows.len()), t("เพลง")));
                    // a running scan replaces the list, without what is added meanwhile
                    add = ui
                        .add_enabled(!scanning && adding.is_none(), egui::Button::new(t("เพิ่มเพลง…")))
                        .on_hover_text(t("เลือกไฟล์เพลงได้หลายไฟล์ ถ้ามี .lyr และ .cur ชื่อเดียวกันครบ จะใช้ชื่อเพลงและศิลปินจาก .lyr ถ้าไม่ครบจะอ่านจาก tag"))
                        .on_disabled_hover_text(if scanning { t("กำลังสแกนเพลง รอให้เสร็จก่อน") } else { t("กำลังเพิ่มเพลง รอให้เสร็จก่อน") })
                        .clicked();
                    online = !crate::app::ANDROID && ui // it is kept in a file, and Android only streams
                        .add_enabled(yt && !scanning && adding.is_none(), egui::Button::new(t("เพิ่มจาก YouTube…")))
                        .on_hover_text(t("ค้นหาคลิปแล้วเก็บเป็นเพลงในคลัง ถ้ามีในแคชจะใช้ไฟล์นั้น ไม่ต้องโหลดใหม่"))
                        .on_disabled_hover_text(if !yt { t("ปิดการค้นหา YouTube อยู่ เปิดได้ที่ F12 › การค้นหา") } else if scanning { t("กำลังสแกนเพลง รอให้เสร็จก่อน") } else { t("กำลังเพิ่มเพลง รอให้เสร็จก่อน") })
                        .clicked();
                    artists = ui.button(t("แนวเพลงของศิลปิน…")).on_hover_text(t("ดูและแก้แนวเพลงทีละศิลปิน")).clicked();
                    if crate::app::ANDROID {
                        // in this row rather than in rows of their own: every song in view counts
                        let mut all = !m.rows.is_empty() && m.selected.len() == m.rows.len();
                        if !m.details && ui.checkbox(&mut all, t("เลือกทั้งหมด")).changed() {
                            m.selected = if all { m.rows.iter().map(|s| s.path.clone()).collect() } else { HashSet::new() };
                        }
                        delete = !m.selected.is_empty() && ui.button(RichText::new(format!("{} ({})", t("ลบเพลงที่เลือก"), m.selected.len())).color(theme::DANGER)).clicked();
                        pack = !m.selected.is_empty() && ui.add_enabled(can_pack, egui::Button::new(t("ส่งออกแพ็กเกจ…"))).clicked();
                    }
                    if let Some(a) = adding {
                        ui.spinner();
                        ui.label(a.label());
                        let stopping = a.stop.load(Ordering::Relaxed);
                        if ui.add_enabled(!stopping, egui::Button::new(if stopping { t("กำลังหยุด…") } else { t("หยุด") })).on_hover_text(t("หยุดหลังไฟล์ที่กำลังทำอยู่ เพลงที่เพิ่มไปแล้วยังอยู่")).clicked() {
                            a.stop.store(true, Ordering::Relaxed);
                        }
                    }
                });
                ui.add_space(6.0);
                let details = m.details && m.selected.len() == 1;
                let row = theme::row_h(24.0);
                let list_h = if crate::app::ANDROID { ui.available_height() } else { (ui.available_height() - 305.0).max(120.0) };
                // the columns share a narrow screen
                let fit = ((ui.available_width() - 100.0) / COLS.iter().map(|c| c.1).sum::<f32>()).min(1.0);
                let widths = |ui: &mut egui::Ui, cells: [RichText; 5]| {
                    for (text, (_, w)) in cells.into_iter().zip(COLS) {
                        ui.allocate_ui_with_layout(egui::vec2(w * fit, row), egui::Layout::left_to_right(egui::Align::Center), |ui| {
                            ui.set_min_width(w * fit);
                            ui.add(egui::Label::new(text).truncate().selectable(false));
                        });
                    }
                };
                if !details {
                    if crate::app::ANDROID {
                        ui.spacing_mut().item_spacing.y = 0.0;
                    } else {
                        ui.horizontal(|ui| {
                            let mut all = !m.rows.is_empty() && m.selected.len() == m.rows.len();
                            if ui.checkbox(&mut all, "").on_hover_text(t("เลือกทั้งหมดในรายการ")).changed() {
                                m.selected = if all { m.rows.iter().map(|s| s.path.clone()).collect() } else { HashSet::new() };
                            }
                            widths(ui, COLS.map(|(name, _)| RichText::new(t(name)).color(theme::MUTED)));
                        });
                        ui.separator();
                    }
                    egui::ScrollArea::vertical().max_height(list_h).auto_shrink(false).show_rows(ui, row, m.rows.len(), |ui, range| {
                        for s in &m.rows[range] {
                            ui.horizontal(|ui| {
                                let mut on = m.selected.contains(&s.path);
                                if ui.checkbox(&mut on, "").changed() {
                                    if on {
                                        m.selected.insert(s.path.clone());
                                    } else {
                                        m.selected.remove(&s.path);
                                    }
                                }
                                // a click anywhere else on the row picks that song alone
                                let r = Rect::from_min_size(ui.cursor().min, Vec2::new(ui.available_width(), row));
                                let resp = ui.interact(r, ui.scope_id().with(&s.path), Sense::click());
                                if on || resp.hovered() {
                                    ui.painter().rect_filled(r, 4.0, if on { theme::ACCENT.gamma_multiply(0.25) } else { theme::NAVY_2 });
                                }
                                if resp.clicked() {
                                    m.selected = HashSet::from([s.path.clone()]);
                                    m.details = crate::app::ANDROID;
                                }
                                widths(ui, [&s.code, &s.title, &s.artist, &s.key, &s.kind].map(RichText::new));
                            });
                        }
                    });
                }
                if !crate::app::ANDROID {
                    ui.separator();
                }

                // details of a single ticked song
                let one = (m.selected.len() == 1).then(|| m.rows.iter().find(|s| m.selected.contains(&s.path))).flatten();
                match one {
                    Some(s) if m.edit.as_ref().is_none_or(|e| e.0 != s.path) => {
                        m.edit = Some((s.path.clone(), s.title.clone(), s.artist.clone(), s.key.clone()));
                        m.genre = (crate::genre::chosen(&self.db, &s.path), false);
                        m.cut = if library::is_media(s) { None } else { Cut::open(&self.db, s) };
                    }
                    None => (m.edit, m.cut) = (None, None),
                    _ => {}
                }
                if crate::app::ANDROID && !details {
                    // the details have a page of their own
                } else if let Some((path, title, artist, key)) = &mut m.edit {
                    let artist_name = &artist.clone();
                    let body = |ui: &mut egui::Ui| {
                        if details && ui.button(t("กลับไปรายการเพลง")).clicked() {
                            m.details = false;
                        }
                        ui.horizontal_wrapped(|ui| {
                            for (name, value, w) in [("ชื่อเพลง", title, 300.0), ("ศิลปิน", artist, 200.0), ("คีย์", key, if crate::app::ANDROID { 64.0 } else { 50.0 })] {
                                ui.label(t(name));
                                let mut layout = theme::layouter(font.clone(), false);
                                ui.add(theme::field(value).layouter(&mut layout).desired_width(w));
                            }
                            save = ui.add_enabled(self.tagging.is_none(), egui::Button::new(t("บันทึก"))).on_disabled_hover_text(t("กำลังบันทึกลงไฟล์เพลง")).clicked();
                        });
                        ui.horizontal_wrapped(|ui| {
                            ui.label(t("แนวเพลง"));
                            let (genre, all) = &mut m.genre;
                            genre_combo(ui, "song-genre", genre, &crate::genre::of_song(&self.db, path));
                            let one = genre.is_some() && !crate::genre::key(artist_name).is_empty();
                            ui.add_enabled(one, egui::Checkbox::new(all, t("ใช้กับทุกเพลงของศิลปินนี้")));
                            *all &= one;
                        });
                        ui.add(egui::Label::new(RichText::new(path.as_str()).size(13.0).color(theme::MUTED)).truncate()).on_hover_text(path.as_str());
                        if let Some(c) = &mut m.cut {
                            let playing = self.now.as_ref().is_some_and(|n| n.song.path == c.song.path);
                            act = c.ui(ui, self.preview == Some(Preview::Cut), playing, tick, self.now.is_none());
                        }
                    };
                    if details {
                        egui::ScrollArea::vertical().id_salt("details").auto_shrink(false).show(ui, body); // longer than a phone's screen
                    } else {
                        body(ui);
                    }
                } else {
                    theme::help(ui, t("คลิกที่เพลงเพื่อแก้ชื่อเพลง ศิลปิน คีย์ และช่วงเมดเลย์ หรือติ๊กหลายเพลงเพื่อลบหรือส่งออกพร้อมกัน"));
                }
                if !crate::app::ANDROID {
                    ui.add_space(4.0);
                    let n = m.selected.len();
                    let button = egui::Button::new(RichText::new(format!("{} ({n})", t("ลบเพลงที่เลือก"))).color(theme::DANGER));
                    ui.horizontal(|ui| {
                        delete = ui.add_enabled(n > 0, button).clicked();
                        pack = ui.add_enabled(n > 0 && can_pack, egui::Button::new(format!("{} ({n})", t("ส่งออกแพ็กเกจ…")))).on_hover_text(t("รวมเพลงที่เลือก กับโปรไฟล์มิกเซอร์ถ้าต้องการ เป็นไฟล์เดียวไว้ติดตั้งในเครื่องอื่น")).on_disabled_hover_text(if can_pack { t("ติ๊กเพลงที่ต้องการก่อน") } else { t("กำลังเพิ่มเพลง รอให้เสร็จก่อน") }).clicked();
                    });
                }
            });

        if back {
            m.artists = None;
        }
        if let Some(a) = artist.and_then(|i| m.artists.as_ref()?.all.get(i)) {
            match genre::choose_artist(&self.db, &a.name, a.chosen.as_deref()) {
                Ok(()) => self.start_genres(),
                Err(e) => self.toast(ctx.input(|i| i.time), format!("{}: {e}", t("บันทึกไม่สำเร็จ"))),
            }
        }
        if artists && let Some(m) = &mut self.manage {
            m.artists = Some(Artists::default());
            self.refresh_artists();
        }
        let Some(m) = &mut self.manage else { return };
        let (edit, genre) = (m.edit.clone(), m.genre.clone());
        if let Some(a) = act {
            self.cut_action(a, ctx.input(|i| i.time));
        }
        if save && let Some((path, title, artist, key)) = edit {
            let now = ctx.input(|i| i.time);
            let saved = library::edit_song(&self.db, &path, title.trim(), artist.trim(), key.trim()).and_then(|()| self.save_genre(&path, artist.trim(), genre));
            match saved {
                Ok(()) if library::media_kind(Path::new(&path)).is_some() => {
                    self.toast(now, t("กำลังบันทึกลงไฟล์เพลง"));
                    // in the background: the whole file is copied, and videos are big
                    self.tagging = Some(std::thread::spawn(move || crate::tags::write(Path::new(&path), title.trim(), artist.trim())));
                }
                Ok(()) => self.toast(now, t("บันทึกแล้ว")),
                Err(e) => self.toast(now, format!("{}: {e}", t("บันทึกไม่สำเร็จ"))),
            }
            refresh = true;
            self.research();
        }
        if add {
            self.pick_songs();
        }
        if online {
            self.open_finder();
        }
        self.add_ask_ui(ctx);
        self.add_report_ui(ctx);
        let Some(m) = &self.manage else { return };
        if pack {
            let songs = m.rows.iter().filter(|s| m.selected.contains(&s.path)).cloned().collect();
            return self.ask_package(songs);
        }
        if delete {
            let songs = m.rows.iter().filter(|s| m.selected.contains(&s.path)).cloned().collect();
            self.delete_confirm = Some((songs, false));
        }
        if !open {
            self.close_manage();
        } else if refresh {
            self.refresh_manage();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{pin, AddAsk, AddReport, Adding, Grab};
    use crate::library::{self, Song};

    #[test]
    fn add_checks() {
        let db = library::open(std::path::Path::new(":memory:")).unwrap();
        let song = |code: &str, path: &str| Song { kind: "MP3".into(), code: code.into(), title: path.into(), path: path.into(), ..Default::default() };
        library::add_song(&db, &song("1", "/in-library"), &library::Place::Keep).unwrap();
        let mut ask = AddAsk::new(vec![song("a", "/a"), song("1", "/b"), song("A", "/c"), song("2", "/d")], Vec::new(), &db);
        let state = |ask: &AddAsk| ask.songs.iter().map(|r| (r.song.path.clone(), r.problem().is_some())).collect::<Vec<_>>();
        // problems first; of two with one code, the first is fine
        assert_eq!(state(&ask), [("/b".into(), true), ("/c".into(), true), ("/a".into(), false), ("/d".into(), false)]);
        ask.songs[0].song.code = "3".into();
        ask.check(&db, 0);
        assert_eq!(ask.songs.iter().filter(|r| r.problem().is_some()).count(), 1);
        // only the song with a problem gets a code, and none that another row has
        (ask.template, ask.songs[1].song.code) = ("##".into(), "01".into());
        assert!(ask.fill(&db, false));
        assert!(ask.songs.iter().all(|r| r.problem().is_none()));
        assert_eq!(ask.songs.iter().filter(|r| r.song.code == "01").count(), 1);
        assert!(ask.fill(&db, true));
        assert_eq!(ask.songs.iter().map(|r| r.song.code.as_str()).collect::<Vec<_>>(), ["01", "02", "03", "04"]);
        // the button says what will happen to the files
        (ask.root, ask.moving) = (Some("/lib".into()), true);
        // (in either language: another test switches it)
        assert!(ask.action(1).contains(" 1 ") && ask.action(1).contains(" 3 ") && ask.action(0).contains(" 4 "));
        let moving = ask.action(0);
        ask.moving = false;
        assert_ne!(ask.action(0), moving);
    }

    #[test]
    fn add_stop_and_report() {
        let stop = std::sync::Arc::new(std::sync::OnceLock::<std::sync::Arc<std::sync::atomic::AtomicBool>>::new());
        let flag = stop.clone();
        let a = Adding::start(vec![1, 2, 3], false, move |i| {
            flag.wait().store(*i == 2, std::sync::atomic::Ordering::Relaxed);
            Err(format!("{i}"))
        });
        stop.set(a.stop.clone()).unwrap();
        assert_eq!(a.job.join().unwrap().1, ["1", "2"]); // stopped after the second
        let r = AddReport { added: 0, failed: vec!["a".into()], skipped: vec!["b".into()], left: 1 };
        assert_eq!((r.row(0), r.row(1)), (("a", true), ("b", false)));
        assert_eq!(r.text().lines().count(), 2);
    }

    #[test]
    fn drag_cut() {
        let cut = (10, 26);
        assert_eq!(Grab::Start.drag(12.4, cut, 80), (12, 26));
        assert_eq!(Grab::Start.drag(50.0, cut, 80), (25, 26)); // never past the end
        assert_eq!(Grab::End.drag(2.0, cut, 80), (10, 11));
        assert_eq!(Grab::End.drag(500.0, cut, 80), (10, 80));
        assert_eq!(Grab::Move(3.0).drag(20.0, cut, 80), (17, 33)); // keeps its length
        assert_eq!(Grab::Move(3.0).drag(-9.0, cut, 80), (0, 16));
        assert_eq!(Grab::Move(3.0).drag(79.0, cut, 80), (64, 80));
        assert_eq!(Grab::New(40).drag(43.5, cut, 80), (40, 44));
        assert_eq!(Grab::New(40).drag(37.2, cut, 80), (37, 41)); // drawn backwards
        assert_eq!((pin(cut, 15, false, 80), pin(cut, 15, true, 80)), ((15, 26), (10, 16)));
        assert_eq!((pin(cut, 70, false, 80), pin(cut, 5, true, 80)), ((70, 80), (0, 6))); // past the other end
    }
}
