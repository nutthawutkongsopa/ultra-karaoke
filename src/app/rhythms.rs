//! Rhythm window: pick the drum loop to play with songs or alone, make one by choosing bars of a MIDI song or file.

use super::{App, Preview};
use crate::i18n::t;
use crate::library::{self, Mode, Song};
use crate::player::Midi;
use crate::rhythm::{self, Rhythm, FILLS, MAX_BARS};
use crate::theme;
use egui::{Align2, Event, FontId, Key, Pos2, Rect, RichText, Sense, Stroke, StrokeKind, Vec2};

/// GM drum kits by program number.
const KITS: [(u8, &str); 9] = [
    (0, "Standard"), (8, "Room"), (16, "Power"), (24, "Electronic"), (25, "TR-808"), (32, "Jazz"), (40, "Brush"), (48, "Orchestra"), (56, "SFX"),
];
const FILL_KEYS: [Key; FILLS] = [Key::Num1, Key::Num2, Key::Num3, Key::Num4];
/// Least size of a bar on the song map.
const BAR_SIZE: Vec2 = Vec2::new(66.0, 44.0);

#[derive(Default)]
pub(super) struct RhythmWin {
    /// Heard instead of the selected rhythm: a fill of it (1..), or the bars chosen from a song (0).
    audition: Option<(usize, Rhythm)>,
    query: String,
    found: Vec<Song>,
    /// Song to copy drums from: title, song, start bar, number of bars.
    source: Option<(String, Midi, u32, u32)>,
    source_sel: (u32, u32),
}

/// Take Ctrl+1 to Ctrl+4 out of the input and return which fill was pressed. Goes by the key's place,
/// not its character: on a Thai layout 3 types `-`, which egui would take for Ctrl+- (zoom out).
pub(super) fn take_fill_key(events: &mut Vec<Event>) -> Option<usize> {
    let mut fill = None;
    events.retain(|e| match e {
        Event::Key { physical_key: Some(k), pressed: true, repeat, modifiers, .. } if modifiers.command => {
            let n = FILL_KEYS.iter().position(|f| f == k);
            fill = n.filter(|_| !repeat).or(fill);
            n.is_none()
        }
        _ => true,
    });
    fill
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fill_keys_by_place() {
        let key = |key, physical| Event::Key { key, physical_key: Some(physical), pressed: true, repeat: false, modifiers: egui::Modifiers::COMMAND };
        // Thai layout: the 3 key types `-`
        let mut ev = vec![key(Key::Minus, Key::Num3)];
        assert_eq!((take_fill_key(&mut ev), ev.len()), (Some(2), 0));
        // the real minus key still zooms
        let mut ev = vec![key(Key::Minus, Key::Minus)];
        assert_eq!((take_fill_key(&mut ev), ev.len()), (None, 1));
    }
}

impl App {
    /// The rhythm's drums instead of the songs' own, on/off (Ctrl+R).
    pub(super) fn toggle_rhythm(&mut self, now: f64) {
        self.prefs.rhythm_on = !self.prefs.rhythm_on;
        self.prefs.save(&self.db);
        self.toast(now, format!("{}: {}", t("จังหวะ"), self.rhythm_label()));
    }

    pub(super) fn rhythm_label(&self) -> &str {
        if self.prefs.rhythm_on { &self.prefs.rhythms[self.prefs.rhythm].name } else { t("ตามเพลง") }
    }

    /// Ctrl+1 to Ctrl+4: a fill, back to the loop at the bar line.
    pub(super) fn play_fill(&mut self, n: usize, now: f64) {
        if self.with_player(|p| p.play_fill(n)).unwrap_or(false) {
            return;
        }
        let empty = self.prefs.rhythms[self.prefs.rhythm].fills.iter().all(Vec::is_empty);
        self.toast(now, if empty { t("จังหวะนี้ยังไม่มีท่อนส่ง เพิ่มได้ที่ จัดการจังหวะ") } else { t("ท่อนส่งใช้ได้ตอนจังหวะกำลังเล่น (Ctrl+R ใช้กับเพลง, Ctrl+Enter เล่นจังหวะเปล่า)") });
    }

    /// Start or stop the rhythm with no song (Ctrl+Enter).
    pub(super) fn toggle_solo(&mut self, now: f64) {
        if self.preview == Some(Preview::Rhythm) {
            self.stop_preview();
        } else if self.now.is_some() {
            self.toast(now, t("หยุดเพลงก่อน (F7) จึงจะเล่นจังหวะเปล่าได้"));
        } else {
            self.solo(self.prefs.rhythms[self.prefs.rhythm].bpm);
        }
    }

    fn solo(&mut self, bpm: f64) {
        self.preview = Some(Preview::Rhythm);
        self.with_player(|p| {
            p.load(Midi::silent(bpm));
            p.bpm_add = 0.0;
        });
    }

    /// Button to listen to a loop that is not the selected rhythm, or stop it.
    fn audition_button(&mut self, ui: &mut egui::Ui, w: &mut RhythmWin, id: usize, make: impl FnOnce(&Self) -> Rhythm) {
        let on = w.audition.as_ref().is_some_and(|a| a.0 == id);
        let free = self.now.is_none();
        let b = ui.add_enabled(free, egui::Button::new(if on { t("หยุด") } else { t("ลองฟัง") }));
        if b.on_disabled_hover_text(t("หยุดเพลงก่อน (F7) จึงจะลองฟังได้")).clicked() {
            if on {
                self.stop_preview();
                w.audition = None;
            } else {
                let r = make(self);
                self.solo(r.bpm);
                w.audition = Some((id, r));
            }
        }
    }

    /// Give the player the rhythm in use whenever it changes.
    pub(super) fn sync_rhythm(&mut self) {
        let on = self.prefs.rhythm_on || self.preview == Some(Preview::Rhythm);
        let audition = self.rhythm_win.as_ref().and_then(|w| w.audition.as_ref()).filter(|_| self.preview == Some(Preview::Rhythm));
        let want = audition.map(|a| &a.1).or(on.then(|| &self.prefs.rhythms[self.prefs.rhythm]));
        if self.rhythm_sent.as_ref() != want {
            self.with_player(|p| p.set_rhythm(want));
            self.rhythm_sent = want.cloned();
        }
    }

    /// Right-click menu entry: which drums songs play with, and the rhythm alone.
    pub(super) fn rhythm_menu(&mut self, ui: &mut egui::Ui) {
        let mut pick = None;
        if ui.radio(!self.prefs.rhythm_on, t("ตามเพลง")).clicked() {
            pick = Some(None);
        }
        for (i, r) in self.prefs.rhythms.iter().enumerate() {
            if ui.radio(self.prefs.rhythm_on && self.prefs.rhythm == i, &r.name).clicked() {
                pick = Some(Some(i));
            }
        }
        if let Some(p) = pick {
            self.prefs.rhythm_on = p.is_some();
            self.prefs.rhythm = p.unwrap_or(self.prefs.rhythm);
            self.prefs.save(&self.db);
            ui.close();
        }
        ui.separator();
        let label = if self.preview == Some(Preview::Rhythm) { t("หยุดจังหวะ") } else { t("เล่นจังหวะเปล่า ไม่มีเพลง") };
        if ui.button(format!("{label}  Ctrl+Enter")).clicked() {
            self.toggle_solo(ui.input(|i| i.time));
            ui.close();
        }
        if ui.button(t("จัดการจังหวะ…")).clicked() {
            self.rhythm_win = Some(RhythmWin::default());
            ui.close();
        }
    }

    pub(super) fn close_rhythms(&mut self) {
        self.rhythm_win = None;
        self.stop_preview();
    }

    pub(super) fn rhythms_ui(&mut self, ctx: &egui::Context) {
        let Some(mut w) = self.rhythm_win.take() else { return };
        if self.preview != Some(Preview::Rhythm) {
            w.audition = None;
        }
        let mut open = true;
        let before = (self.prefs.rhythm_on, self.prefs.rhythm, self.prefs.rhythms.clone());
        let room = ctx.content_rect();
        let window = egui::Window::new(t("จัดการจังหวะ"))
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .fixed_size([(room.width() - 80.0).clamp(860.0, 1200.0), (room.height() - 100.0).clamp(480.0, 820.0)])
            .pivot(Align2::CENTER_CENTER)
            .default_pos(room.center());
        theme::full(ctx, window)
            .show(ctx, |ui| {
                ui.checkbox(&mut self.prefs.rhythm_on, t("เพลง MIDI ใช้กลองจากจังหวะที่เลือก แทนกลองของเพลง (Ctrl+R)"));
                theme::help(ui, t("ใช้กับเพลง 4/4 เพลงจังหวะอื่น เช่น 3/4 จะเล่นกลองของเพลงเอง"));
                ui.separator();
                let h = ui.available_height();
                ui.horizontal_top(|ui| {
                    ui.vertical(|ui| {
                        ui.set_width(200.0);
                        if crate::app::touch() {
                            // no room to keep the buttons in view under the list
                            egui::ScrollArea::vertical().id_salt("rhythm-side").max_height(h).show(ui, |ui| self.rhythm_list(ui, &mut w, f32::INFINITY));
                        } else {
                            self.rhythm_list(ui, &mut w, h);
                        }
                    });
                    ui.separator();
                    ui.vertical(|ui| {
                        egui::ScrollArea::vertical().id_salt("rhythm").max_height(h).auto_shrink(false).show(ui, |ui| {
                            self.rhythm_editor(ui, &mut w);
                            ui.add_space(8.0);
                            self.rhythm_from_song(ui, &mut w);
                        });
                    });
                });
            });
        if before != (self.prefs.rhythm_on, self.prefs.rhythm, self.prefs.rhythms.clone()) {
            self.save_at = Some(ctx.input(|i| i.time) + 0.5);
        }
        if open {
            self.rhythm_win = Some(w);
        } else {
            self.close_rhythms();
        }
    }

    fn select_rhythm(&mut self, w: &mut RhythmWin, i: usize) {
        self.prefs.rhythm = i;
        w.audition = None;
    }

    /// Add a rhythm under a name not used yet, and select it.
    fn add_rhythm(&mut self, w: &mut RhythmWin, mut r: Rhythm) {
        let base = r.name.clone();
        let mut n = 2;
        while self.prefs.rhythms.iter().any(|x| x.name == r.name) {
            r.name = format!("{base} {n}");
            n += 1;
        }
        self.prefs.rhythms.push(r);
        self.select_rhythm(w, self.prefs.rhythms.len() - 1);
    }

    fn rhythm_list(&mut self, ui: &mut egui::Ui, w: &mut RhythmWin, h: f32) {
        let mut pick = None;
        egui::ScrollArea::vertical().id_salt("rhythms").max_height((h - 160.0).max(120.0)).auto_shrink([false, true]).show(ui, |ui| {
            for (i, r) in self.prefs.rhythms.iter().enumerate() {
                if ui.selectable_label(i == self.prefs.rhythm, &r.name).clicked() {
                    pick = Some(i);
                }
            }
        });
        if let Some(i) = pick {
            self.select_rhythm(w, i);
        }
        ui.separator();
        if ui.button(t("ทำสำเนา")).clicked() {
            self.add_rhythm(w, self.prefs.rhythms[self.prefs.rhythm].clone());
        }
        let several = self.prefs.rhythms.len() > 1;
        let del = egui::Button::new(RichText::new(t("ลบจังหวะนี้")).color(theme::DANGER));
        if ui.add_enabled(several, del).clicked() {
            self.prefs.rhythms.remove(self.prefs.rhythm);
            self.select_rhythm(w, self.prefs.rhythm.min(self.prefs.rhythms.len() - 1));
        }
        if ui.button(t("คืนค่าจังหวะมาตรฐาน")).on_hover_text(t("เพิ่มจังหวะมาตรฐานที่ลบไป และย้อนที่แก้ไว้กลับเป็นค่าเดิม จังหวะที่สร้างเองไม่เปลี่ยน")).clicked() {
            for b in rhythm::builtin() {
                match self.prefs.rhythms.iter_mut().find(|r| r.name == b.name) {
                    Some(r) => *r = b,
                    None => self.prefs.rhythms.push(b),
                }
            }
        }
    }

    fn rhythm_editor(&mut self, ui: &mut egui::Ui, w: &mut RhythmWin) {
        let playing = self.preview == Some(Preview::Rhythm) && w.audition.is_none();
        ui.horizontal(|ui| {
            let r = &mut self.prefs.rhythms[self.prefs.rhythm];
            ui.label(t("ชื่อ"));
            let mut layout = theme::layouter(FontId::proportional(16.0), false);
            ui.add(theme::field(&mut r.name).layouter(&mut layout).desired_width(200.0));
            ui.label(t("ชุดกลอง"));
            let name = KITS.iter().find(|k| k.0 == r.kit).map_or_else(|| r.kit.to_string(), |k| k.1.to_string());
            egui::ComboBox::from_id_salt("kit").selected_text(name).show_ui(ui, |ui| {
                for (n, name) in KITS {
                    ui.selectable_value(&mut r.kit, n, name);
                }
            });
        });
        ui.horizontal_wrapped(|ui| {
            let r = &mut self.prefs.rhythms[self.prefs.rhythm];
            ui.label(t("ระดับเสียง"));
            ui.add(egui::Slider::new(&mut r.vol, 0..=127));
            if crate::app::ANDROID {
                ui.end_row(); // both do not fit beside the list
            }
            ui.label(t("ความเร็วตอนเล่นจังหวะเปล่า"));
            let tempo = ui.add(egui::Slider::new(&mut r.bpm, 60.0..=200.0).integer().suffix(" BPM")).changed();
            let bpm = r.bpm;
            let label = if playing { t("หยุด") } else { t("ลองฟัง") };
            let free = playing || self.now.is_none();
            if ui.add_enabled(free, egui::Button::new(label)).on_disabled_hover_text(t("หยุดเพลงก่อน (F7) จึงจะลองฟังได้")).clicked() {
                if w.audition.take().is_some() {
                    self.stop_preview();
                }
                self.toggle_solo(0.0);
            }
            if playing && tempo {
                self.with_player(|p| p.bpm_add += bpm - p.bpm());
            }
        });

        ui.add_space(4.0);
        ui.label(format!("{}:  {} {}", t("จังหวะหลัก"), self.prefs.rhythms[self.prefs.rhythm].bars, t("ห้อง")));
        egui::Grid::new("fills").spacing([32.0, 6.0]).show(ui, |ui| {
            for i in 0..FILLS {
                ui.horizontal(|ui| self.fill_row(ui, w, i));
                if i % 2 == 1 {
                    ui.end_row();
                }
            }
        });
        theme::help(ui, t("ไม่ต้องมีท่อนส่งครบ 4 แบบ ปุ่มที่ว่างจะเล่นแบบแรกที่มี"));
    }

    fn fill_row(&mut self, ui: &mut egui::Ui, w: &mut RhythmWin, i: usize) {
        ui.label(if crate::app::ANDROID { format!("{} {}", t("ท่อนส่ง"), i + 1) } else { format!("{} {}  (Ctrl+{})", t("ท่อนส่ง"), i + 1, i + 1) });
        if self.prefs.rhythms[self.prefs.rhythm].fills[i].is_empty() {
            ui.label(RichText::new(t("ว่าง")).color(theme::MUTED));
            return;
        }
        // one bar of the main loop, then the fill
        self.audition_button(ui, w, i + 1, |app| app.prefs.rhythms[app.prefs.rhythm].with_fill(i));
        if ui.button(t("ลบ")).clicked() {
            self.prefs.rhythms[self.prefs.rhythm].fills[i].clear();
            if w.audition.take_if(|a| a.0 == i + 1).is_some() {
                self.stop_preview();
            }
        }
    }

    /// Copy the drums of a few bars of any MIDI song in the library.
    fn rhythm_from_song(&mut self, ui: &mut egui::Ui, w: &mut RhythmWin) {
        theme::section(ui, t("สร้างจากเพลงหรือไฟล์ MIDI"));
        let now = ui.input(|i| i.time);
        let mut pick = None;
        ui.horizontal(|ui| {
            if ui.button(t("นำเข้าไฟล์ MIDI…")).clicked()
                && let Some(f) = rfd::FileDialog::new().add_filter("MIDI", &["mid", "midi", "kar", "emk", "MID", "MIDI", "KAR", "EMK"]).pick_file()
            {
                let emk = f.extension().is_some_and(|e| e.eq_ignore_ascii_case("emk"));
                pick = Some(Song {
                    kind: if emk { "EMK" } else { "KAR" }.into(), // KAR = a plain MIDI file, no lyric files beside it
                    title: f.file_stem().unwrap_or_default().to_string_lossy().into_owned(),
                    path: f.to_string_lossy().into_owned(),
                    ..Default::default()
                });
            }
            let mut layout = theme::layouter(FontId::proportional(16.0), false);
            let find = theme::field(&mut w.query).hint_text(t("ค้นหาเพลงที่ชอบจังหวะ")).layouter(&mut layout).desired_width(360.0);
            if ui.add(find).changed() {
                w.found = if w.query.trim().is_empty() { Vec::new() } else { library::search(&self.db, &w.query, Mode::All, 50) };
                w.found.retain(|s| !library::is_media(s));
            }
        });
        if !w.found.is_empty() {
            egui::ScrollArea::vertical().id_salt("found").max_height(130.0).auto_shrink([false, true]).show(ui, |ui| {
                for s in &w.found {
                    if ui.selectable_label(false, format!("{}  {}  —  {}", s.code, s.title, s.artist)).clicked() {
                        pick = Some(s.clone());
                    }
                }
            });
        }
        if let Some(s) = pick {
            w.source = None;
            w.found.clear();
            if w.audition.take_if(|a| a.0 == 0).is_some() {
                self.stop_preview();
            }
            match library::load(&s) {
                Ok(l) if l.midi.drum_hits().is_empty() => self.toast(now, t("เพลงนี้ไม่มีกลอง")),
                Ok(l) if l.midi.bar_ticks() != l.midi.ppq * 4 => self.toast(now, t("ใช้ได้เฉพาะเพลง 4/4")),
                Ok(l) => {
                    let (start, bars) = Rhythm::main_part(&l.midi);
                    w.source = Some((s.title, l.midi, start, bars));
                }
                Err(e) => self.toast(now, format!("{}: {e}", s.title)),
            }
        }
        let Some((title, midi, mut start, mut bars)) = w.source.take() else { return };
        ui.horizontal(|ui| {
            ui.label(RichText::new(title.as_str()).color(theme::GOLD));
            let mut from = start + 1;
            ui.label(t("ห้องเริ่ม"));
            ui.add(egui::DragValue::new(&mut from).range(1..=midi.end_tick / midi.bar_ticks().max(1) + 1));
            start = from - 1;
            ui.label(t("จำนวนห้อง"));
            ui.add(egui::DragValue::new(&mut bars).range(1..=MAX_BARS));
            self.audition_button(ui, w, 0, |_| Rhythm::from_song(&midi, String::new(), start, bars));
        });
        let cur = self.prefs.rhythm;
        let has_drums = !Rhythm::from_song(&midi, String::new(), start, bars).hits.is_empty();
        if !has_drums {
            ui.label(RichText::new(t("ช่วงนี้ไม่มีกลอง ลองเลือกห้องอื่น")).color(theme::DANGER));
        }
        ui.add_enabled_ui(has_drums, |ui| {
            if ui.button(t("สร้างจังหวะใหม่จากห้องที่เลือก")).on_hover_text(t("ท่อนส่งที่เจอในเพลงจะใส่ให้ด้วย")).clicked() {
                self.add_rhythm(w, Rhythm::from_song(&midi, title.clone(), start, bars));
            }
            ui.horizontal(|ui| {
                ui.label(format!("{} “{}”:", t("ใส่ใน"), self.prefs.rhythms[cur].name));
                if ui.button(t("จังหวะหลัก")).clicked() {
                    let old = &mut self.prefs.rhythms[cur];
                    let new = Rhythm::from_song(&midi, old.name.clone(), start, bars);
                    *old = Rhythm { fills: std::mem::take(&mut old.fills), ..new };
                }
                for i in 0..FILLS {
                    let b = ui.add_enabled(bars == 1, egui::Button::new(format!("{} {}", t("ท่อนส่ง"), i + 1)));
                    if b.on_disabled_hover_text(t("ท่อนส่งยาว 1 ห้อง เลือกห้องเดียวก่อน")).clicked() {
                        self.prefs.rhythms[cur].fills[i] = Rhythm::fill_from_song(&midi, start);
                    }
                }
            });
        });
        bar_map(ui, &midi, &mut start, &mut bars);
        theme::help(ui, t("คลิกเลือก 1 ห้อง หรือลากเลือกหลายห้อง (ไม่เกิน 4) แล้วเลือกว่าเป็นจังหวะหลักหรือท่อนส่ง  ·  จุดในช่องคือกลองที่ตี"));
        let sel = (start, bars);
        if w.source_sel != sel {
            w.source_sel = sel;
            if let Some(a) = w.audition.as_mut().filter(|a| a.0 == 0) {
                a.1 = Rhythm::from_song(&midi, String::new(), start, bars);
            }
        }
        w.source = Some((title, midi, start, bars));
    }
}

/// Every bar of a song with its drum hits; click one, or drag over up to `MAX_BARS`.
fn bar_map(ui: &mut egui::Ui, midi: &Midi, start: &mut u32, bars: &mut u32) {
    let bar = midi.bar_ticks().max(1);
    let count = midi.end_tick / bar + 1;
    egui::ScrollArea::vertical().id_salt("bars").max_height(280.0).auto_shrink([false, true]).show(ui, |ui| {
        let cols = (ui.available_width() / BAR_SIZE.x).floor().max(1.0) as u32;
        let size = Vec2::new(ui.available_width() / cols as f32, BAR_SIZE.y);
        let (area, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), count.div_ceil(cols) as f32 * size.y), Sense::click_and_drag());
        let cell = |b: u32| Rect::from_min_size(area.min + Vec2::new((b % cols) as f32 * size.x, (b / cols) as f32 * size.y), size).shrink(1.5);
        let at = |p: Pos2| {
            let v = ((p - area.min) / size).max(Vec2::ZERO);
            ((v.y as u32).saturating_mul(cols) + (v.x as u32).min(cols - 1)).min(count - 1)
        };
        if let (Some(p), Some(from)) = (resp.interact_pointer_pos(), ui.input(|i| i.pointer.press_origin())) {
            let (a, b) = (at(from), at(p));
            *start = b.clamp(a.saturating_sub(MAX_BARS - 1), a);
            *bars = (b.max(a) - *start + 1).min(MAX_BARS);
        }
        let painter = ui.painter();
        for b in 0..count {
            let r = cell(b);
            let on = (*start..*start + *bars).contains(&b);
            painter.rect_filled(r, 3.0, if on { theme::NAVY_3 } else { theme::NAVY_2 });
            if on {
                painter.rect_stroke(r, 3.0, Stroke::new(1.5, theme::GOLD), StrokeKind::Inside);
            }
            let mark = midi.markers.iter().rfind(|m| m.0 / bar == b).map_or("", |m| m.1.as_str());
            painter.with_clip_rect(r.intersect(ui.clip_rect())).text(r.min + Vec2::new(4.0, 1.0), Align2::LEFT_TOP, format!("{} {mark}", b + 1), FontId::proportional(11.0), theme::MUTED);
        }
        for (tick, note, vel) in midi.drum_hits() {
            let r = cell(tick / bar).shrink2(Vec2::new(5.0, 0.0));
            let x = r.left() + (tick % bar) as f32 / bar as f32 * r.width();
            let y = r.bottom() - 4.0 - f32::from(note.clamp(35, 81) - 35) / 46.0 * (r.height() - 21.0);
            painter.circle_filled(Pos2::new(x, y), 1.6, theme::ACCENT.gamma_multiply(0.4 + 0.6 * f32::from(vel) / 127.0));
        }
    });
}
