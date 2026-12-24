//! Song list window: find songs, fix their details, delete them.

use super::{default_cut, App, Preview};
use crate::i18n::t;
use crate::library::{self, Mode, Song};
use crate::theme;
use egui::{Align2, Color32, CursorIcon, FontId, Pos2, Rect, RichText, Sense, Stroke, Vec2};
use std::collections::HashSet;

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
    cut: Option<Cut>,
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
            if da.min(db) <= 8.0 {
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
            theme::help(ui, &format!("{} {}  ·  {}  →  {}", self.b - self.a, t("ห้อง"), self.lyric(self.a), self.lyric(self.b - 1)));
        });
        let numbers = before != (self.a, self.b);
        let (dragged, play) = self.timeline(ui, (playing || previewing).then_some(tick));
        theme::help(ui, t("คลิก เล่นจากตรงนั้น  ·  ลากขอบหรือทั้งช่วงสีทอง  ·  Ctrl+คลิกซ้าย ปักจุดเริ่ม  ·  Ctrl+คลิกขวา ปักจุดจบ"));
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

impl App {
    pub(super) fn open_manage(&mut self) {
        self.manage = Some(Manage { rows: library::search(&self.db, "", Mode::All, LIMIT), ..Default::default() });
    }

    pub(super) fn close_manage(&mut self) {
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
        let Some(m) = &mut self.manage else { return };
        let mut act = None;
        let (mut open, mut refresh, mut delete, mut save) = (true, false, false, false);
        let room = ctx.content_rect();
        egui::Window::new(t("จัดการรายการเพลง"))
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .fixed_size([(room.width() - 80.0).clamp(760.0, 1100.0), (room.height() - 100.0).clamp(480.0, 820.0)])
            .pivot(egui::Align2::CENTER_CENTER)
            .default_pos(room.center())
            .show(ctx, |ui| {
                let font = FontId::proportional(16.0);
                ui.horizontal(|ui| {
                    let mut layout = theme::layouter(font.clone(), false);
                    let find = egui::TextEdit::singleline(&mut m.query)
                        .hint_text(t("ค้นหาด้วยรหัส ชื่อเพลง หรือศิลปิน"))
                        .layouter(&mut layout)
                        .desired_width(360.0);
                    refresh = ui.add(find).changed();
                    let more = if m.rows.len() == LIMIT { "+" } else { "" };
                    theme::help(ui, &format!("{}{more} {}", super::settings::thousands(m.rows.len()), t("เพลง")));
                });
                ui.add_space(6.0);
                let widths = |ui: &mut egui::Ui, cells: [RichText; 5]| {
                    let mut clicked = false;
                    for (text, (_, w)) in cells.into_iter().zip(COLS) {
                        ui.allocate_ui_with_layout(egui::vec2(w, 24.0), egui::Layout::left_to_right(egui::Align::Center), |ui| {
                            ui.set_min_width(w);
                            clicked |= ui.add(egui::Label::new(text).truncate().selectable(false).sense(egui::Sense::click())).clicked();
                        });
                    }
                    clicked
                };
                ui.horizontal(|ui| {
                    let mut all = !m.rows.is_empty() && m.selected.len() == m.rows.len();
                    if ui.checkbox(&mut all, "").on_hover_text(t("เลือกทั้งหมดในรายการ")).changed() {
                        m.selected = if all { m.rows.iter().map(|s| s.path.clone()).collect() } else { HashSet::new() };
                    }
                    widths(ui, COLS.map(|(name, _)| RichText::new(t(name)).color(theme::MUTED)));
                });
                ui.separator();
                let list_h = (ui.available_height() - 305.0).max(120.0);
                egui::ScrollArea::vertical().max_height(list_h).auto_shrink(false).show_rows(ui, 24.0, m.rows.len(), |ui, range| {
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
                            let cells = [&s.code, &s.title, &s.artist, &s.key, &s.kind].map(RichText::new);
                            // a click on the row itself picks that song alone
                            if widths(ui, cells) {
                                m.selected = HashSet::from([s.path.clone()]);
                            }
                        });
                    }
                });
                ui.separator();

                // details of a single ticked song
                let one = (m.selected.len() == 1).then(|| m.rows.iter().find(|s| m.selected.contains(&s.path))).flatten();
                match one {
                    Some(s) if m.edit.as_ref().is_none_or(|e| e.0 != s.path) => {
                        m.edit = Some((s.path.clone(), s.title.clone(), s.artist.clone(), s.key.clone()));
                        m.cut = if library::is_media(s) { None } else { Cut::open(&self.db, s) };
                    }
                    None => (m.edit, m.cut) = (None, None),
                    _ => {}
                }
                if let Some((path, title, artist, key)) = &mut m.edit {
                    ui.horizontal(|ui| {
                        for (name, value, w) in [("ชื่อเพลง", title, 300.0), ("ศิลปิน", artist, 200.0), ("คีย์", key, 50.0)] {
                            ui.label(t(name));
                            let mut layout = theme::layouter(font.clone(), false);
                            ui.add(egui::TextEdit::singleline(value).layouter(&mut layout).desired_width(w));
                        }
                        save = ui.button(t("บันทึก")).clicked();
                    });
                    ui.add(egui::Label::new(RichText::new(path.as_str()).size(13.0).color(theme::MUTED)).truncate()).on_hover_text(path.as_str());
                    if let Some(c) = &mut m.cut {
                        let playing = self.now.as_ref().is_some_and(|n| n.song.path == c.song.path);
                        act = c.ui(ui, self.preview == Some(Preview::Cut), playing, tick, self.now.is_none());
                    }
                } else {
                    theme::help(ui, t("คลิกที่เพลงเพื่อแก้ชื่อเพลง ศิลปิน คีย์ และช่วงเมดเลย์ หรือติ๊กหลายเพลงเพื่อลบพร้อมกัน"));
                }
                ui.add_space(4.0);
                let n = m.selected.len();
                let button = egui::Button::new(RichText::new(format!("{} ({n})", t("ลบเพลงที่เลือก"))).color(theme::DANGER));
                delete = ui.add_enabled(n > 0, button).clicked();
            });

        let edit = m.edit.clone();
        if let Some(a) = act {
            self.cut_action(a, ctx.input(|i| i.time));
        }
        if save && let Some((path, title, artist, key)) = edit {
            let now = ctx.input(|i| i.time);
            match library::edit_song(&self.db, &path, title.trim(), artist.trim(), key.trim()) {
                Ok(()) => self.toast(now, t("บันทึกแล้ว")),
                Err(e) => self.toast(now, format!("{}: {e}", t("บันทึกไม่สำเร็จ"))),
            }
            refresh = true;
            self.research();
        }
        let Some(m) = &self.manage else { return };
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
    use super::{pin, Grab};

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
