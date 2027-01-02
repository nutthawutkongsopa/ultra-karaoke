//! Settings window (F12): one centered window with a sidebar of task-based pages.
//! Everything saves as soon as it changes; the only explicit action is rescanning the library.

use super::*;
use crate::engine::sf_name;
use crate::fx_ui::Action;
use crate::theme;
use egui::RichText;

pub(super) const TABS: [&str; 13] = ["ทั่วไป", "คลังเพลง", "ซาวด์ฟ้อนท์", "เสียงและอุปกรณ์", "ปลั๊กอิน VST", "โปรไฟล์มิกเซอร์", "เนื้อร้อง", "หน้าจอ", "การเล่น", "การค้นหา", "นำเข้า/ส่งออก", "รีโมต", "ปุ่มลัด"];

const SHORTCUTS: [(&str, &str); 32] = [
    ("พิมพ์อะไรก็ได้", "ค้นหาเพลง (รหัส / ชื่อเพลง / ศิลปิน)"),
    ("← →", "เปิดผลการค้นหาล่าสุด (หรือรายชื่อเพลงทั้งหมด) และเลื่อนผลค้นหา"),
    ("Tab", "เปลี่ยนโหมดค้นหา"),
    ("Ctrl + ← → ตอนค้นหา", "เลือกแนวเพลงที่ค้นหา"),
    ("Shift + Tab", "สลับค้นหาในคลังเพลง / YouTube"),
    ("Enter", "เพิ่มเพลงเข้าคิว"),
    ("↑ ↓", "เปิดคิวเพลง"),
    ("← → ในคิว", "เลือกโปรไฟล์มิกเซอร์ให้เพลงที่เลือก"),
    ("Ctrl + Delete ตอนค้นหา", "ลบเพลงออกจากคลัง"),
    ("Home", "เริ่มเพลงใหม่ (ไม่มีเพลงเล่นอยู่ = เล่นเพลงล่าสุด)"),
    ("Insert / Delete", "ขึ้นคีย์ / ลงคีย์"),
    ("Ctrl + ↑ ↓", "ระดับเสียง"),
    ("Ctrl + ← →", "เทมโป"),
    ("* / F1", "เปิด/ปิดเสียงร้องนำ"),
    ("+ / -  ·  Shift+↑ ↓", "เสียงร้อง % (เพลง 2 แทร็ก)"),
    ("Space", "รายละเอียดเพลง + ปุ่มควบคุม (ในคิวตอนเมดเลย์ = ตัดช่วง)"),
    ("F2", "มิกเซอร์ (16 ช่อง, ล็อกเสียง)"),
    ("F10", "ซินธ์มิกเซอร์"),
    ("F3", "เอฟเฟกต์"),
    ("F4", "โหมดเมดเลย์"),
    ("Ctrl + R", "ใช้กลองจากจังหวะ / จากเพลง"),
    ("Ctrl + Enter", "เล่น/หยุดจังหวะเปล่า ไม่มีเพลง"),
    ("Ctrl + 1 2 3 4", "ท่อนส่งของจังหวะ แบบที่ 1-4"),
    ("Ctrl + B", "แสดง/ซ่อนแถบความคืบหน้า"),
    ("F5 / F6 / F7", "เล่น / พัก / หยุด"),
    ("F8 / F9 · End", "เพลงก่อนหน้า / เพลงถัดไป"),
    ("F11", "เต็มจอ"),
    ("F12", "ตั้งค่า"),
    ("Esc", "ปิดหน้าต่างที่เปิดอยู่"),
    ("Ctrl + S / O ในคิว", "บันทึก / เปิดรายการเล่น"),
    ("Ctrl + M K J H L U I O P", "กลอง: กระเดื่อง สแนร์ ไฮแฮต… แครช"),
    ("คลิกขวา", "เมนูหลัก"),
];

/// 217762 → "217,762".
pub(super) fn thousands(n: usize) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// Put a song type at place `i` of the search order. A type already placed swaps with what was there;
/// `None` takes the type at `i` out.
fn set_rank(order: &mut Vec<&'static str>, i: usize, pick: Option<&'static str>) {
    let Some(k) = pick else {
        order.remove(i);
        return;
    };
    match order.iter().position(|x| *x == k) {
        Some(j) if i < order.len() => order.swap(i, j),
        Some(j) => {
            order.remove(j);
            order.push(k);
        }
        None if i < order.len() => order[i] = k,
        None => order.push(k),
    }
}

fn row(ui: &mut egui::Ui, label: &str, add: impl FnOnce(&mut egui::Ui)) {
    ui.label(label);
    add(ui);
    ui.end_row();
}

#[cfg(test)]
mod tests {
    #[test]
    fn search_ranks() {
        let mut o = Vec::new();
        super::set_rank(&mut o, 0, Some("MP3"));
        super::set_rank(&mut o, 1, Some("MIDI"));
        super::set_rank(&mut o, 0, Some("MIDI"));
        assert_eq!(o, ["MIDI", "MP3"]);
        super::set_rank(&mut o, 2, Some("MIDI"));
        assert_eq!(o, ["MP3", "MIDI"]);
        super::set_rank(&mut o, 0, Some("VIDEO"));
        assert_eq!(o, ["VIDEO", "MIDI"]);
        super::set_rank(&mut o, 0, None);
        assert_eq!(o, ["MIDI"]);
    }

    #[test]
    fn row_clicks() {
        let mut r = super::Rows::default();
        r.click(4, false);
        r.click(2, true);
        r.click(3, false);
        assert_eq!(r.picked, [2, 4].into());
    }

    #[test]
    fn instrument_lines() {
        use super::Line::{Family, Sound};
        let got = super::instrument_lines(vec![(0, 0, "Grand".into()), (0, 33, "Finger".into()), (8, 4, "EP".into()), (128, 0, "Kit".into())]);
        let s = |x: &str| Sound(x.into());
        assert_eq!(got, [Family(0, 2), s("000:000  Grand"), s("008:004  EP"), Family(5, 1), s("000:033  Finger"), Family(26, 1), s("128:000  Kit")]);
    }

    #[test]
    fn thousands() {
        assert_eq!((super::thousands(0), super::thousands(999), super::thousands(1000), super::thousands(217762)), ("0".into(), "999".into(), "1,000".into(), "217,762".into()));
    }
}

/// Ticked rows of a list on a settings page.
#[derive(Default)]
pub(super) struct Rows {
    /// The list and its length: the ticks belong to that.
    of: (Option<Pick>, usize),
    pub(super) picked: std::collections::BTreeSet<usize>,
    /// Last row clicked: a Shift + click ticks everything from there.
    last: Option<usize>,
    /// Asking whether to remove SoundFonts that are in use.
    pub(super) ask: bool,
    /// The SoundFont whose instruments are shown: file name and list lines (`None` = could not be read).
    pub(super) info: Option<(String, Option<Vec<Line>>)>,
}

/// A line of the instrument list: a family's heading (with its number of sounds) or a sound.
#[derive(Debug, PartialEq)]
pub(super) enum Line {
    Family(usize, usize),
    Sound(String),
}

/// A SoundFont's presets by instrument family, drum kits last.
fn instrument_lines(presets: Vec<(u16, u8, String)>) -> Vec<Line> {
    let mut by_family = std::collections::BTreeMap::<usize, Vec<Line>>::new();
    for (bank, prog, name) in presets {
        let family = if bank >= 128 { crate::gm::DRUM_INST } else { crate::gm::inst_of_program(prog) };
        by_family.entry(family).or_default().push(Line::Sound(format!("{bank:03}:{prog:03}  {name}")));
    }
    by_family.into_iter().flat_map(|(f, sounds)| std::iter::once(Line::Family(f, sounds.len())).chain(sounds)).collect()
}

impl Rows {
    fn click(&mut self, i: usize, shift: bool) {
        match self.last.filter(|_| shift) {
            Some(l) => self.picked.extend(l.min(i)..=l.max(i)),
            None if !self.picked.remove(&i) => {
                self.picked.insert(i);
            }
            None => {}
        }
        self.last = Some(i);
    }

    /// A table of `n` rows with a tick box in front; a click anywhere on a row ticks it. `cell(row, column, ui)`.
    pub(super) fn table(&mut self, ui: &mut egui::Ui, n: usize, titles: &[&str], mut cell: impl FnMut(usize, usize, &mut egui::Ui)) {
        use egui_extras::{Column, TableBuilder};
        let shift = ui.input(|i| i.modifiers.shift);
        ui.style_mut().interaction.selectable_labels = false; // they would take the row's clicks
        ui.visuals_mut().selection.bg_fill = theme::ACCENT.gamma_multiply(0.35); // muted text stays readable
        let mut all = n > 0 && self.picked.len() == n;
        let mut table = TableBuilder::new(ui).id_salt("list").striped(true).sense(egui::Sense::click()).auto_shrink([false, false]).min_scrolled_height(60.0).cell_layout(egui::Layout::left_to_right(egui::Align::Center)).column(Column::exact(theme::row_h(28.0))).column(Column::remainder().clip(true));
        for _ in 1..titles.len() {
            table = table.column(Column::auto().at_least(150.0));
        }
        table
            .header(theme::row_h(30.0), |mut h| {
                h.col(|ui| {
                    if ui.checkbox(&mut all, "").on_hover_text(t("เลือกทั้งหมด")).changed() {
                        self.picked = if all { (0..n).collect() } else { Default::default() };
                    }
                });
                for title in titles {
                    h.col(|ui| {
                        ui.label(RichText::new(*title).color(theme::GOLD));
                    });
                }
            })
            .body(|body| {
                body.rows(theme::row_h(38.0), n, |mut r| {
                    let i = r.index();
                    let mut on = self.picked.contains(&i);
                    r.set_selected(on);
                    let mut hit = false;
                    r.col(|ui| hit = ui.checkbox(&mut on, "").clicked());
                    for c in 0..titles.len() {
                        r.col(|ui| cell(i, c, ui));
                    }
                    if hit || r.response().clicked() {
                        self.click(i, shift);
                    }
                });
            });
    }
}

/// Tick boxes for the parts of a settings file; only those it `has`.
fn pick_parts(ui: &mut egui::Ui, has: &library::Parts, chosen: &mut library::Parts) {
    let mut all = chosen == has;
    if ui.checkbox(&mut all, RichText::new(t("เลือกทั้งหมด")).strong()).changed() {
        *chosen = if all { *has } else { Default::default() };
    }
    ui.indent("parts", |ui| {
        for (i, name) in library::PARTS.iter().enumerate().filter(|(i, _)| has[*i]) {
            ui.checkbox(&mut chosen[i], t(name));
        }
    });
}

impl App {
    pub(super) fn dirs_vec(&self) -> Vec<String> {
        self.dirs.lines().map(str::trim).filter(|l| !l.is_empty()).map(str::to_string).collect()
    }

    /// Set the song folders; the one in the main folder is always among them.
    pub(super) fn set_dirs(&mut self, mut v: Vec<String>) {
        let home = library::home_songs(&library::home(&self.db));
        if !library::covers(&v, &home) {
            v.push(home.to_string_lossy().into_owned());
        }
        let v = v.join("\n");
        if v == self.dirs {
            return;
        }
        // one more that is empty needs no scan
        let more: Vec<&str> = v.lines().filter(|d| !self.dirs.lines().any(|x| x.trim() == *d)).collect();
        let fewer = self.dirs_vec().iter().any(|d| !v.lines().any(|x| x == d) && library::has_songs_in(&self.db, Path::new(d)));
        if !fewer && !self.scanned_dirs.is_empty() && self.dirs.trim() == self.scanned_dirs.trim() && more.iter().all(|d| Path::new(d).is_dir() && !library::has_files(Path::new(d))) {
            self.scanned_dirs.clone_from(&v);
            library::set_setting(&self.db, "scanned_dirs", &v);
        }
        self.dirs = v;
        library::set_setting(&self.db, "song_dirs", &self.dirs);
    }

    /// Tell that the song folders have changed since the last scan.
    fn scan_notice(&mut self, ui: &mut egui::Ui) {
        if self.scan.is_some() || self.dirs.trim() == self.scanned_dirs.trim() {
            return;
        }
        egui::Frame::new()
            .fill(theme::GOLD.gamma_multiply(0.12))
            .stroke(egui::Stroke::new(1.0, theme::GOLD.gamma_multiply(0.6)))
            .corner_radius(8)
            .inner_margin(10)
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    let why = if self.scanned_dirs.is_empty() { t("ยังไม่ได้สแกนเพลงในโฟลเดอร์เพลง") } else { t("เปลี่ยนโฟลเดอร์แล้ว รายชื่อเพลงยังไม่อัปเดต") };
                    ui.label(RichText::new(why).color(theme::GOLD));
                    if ui.add_enabled(self.adding.is_none(), egui::Button::new(t("สแกนเพลงตอนนี้"))).clicked() {
                        self.start_scan();
                    }
                });
            });
    }

    fn page_library(&mut self, ui: &mut egui::Ui) {
        let count = library::count(&self.db);
        ui.label(RichText::new(format!("{} {} {}", t("ในคลังมี"), thousands(count), t("เพลง"))).size(18.0));
        self.scan_notice(ui);

        theme::section(ui, t("โฟลเดอร์เพลง"));
        let home = library::home_songs(&library::home(&self.db));
        let dirs = self.dirs_vec();
        let mut remove = None;
        for (i, d) in dirs.iter().enumerate() {
            let p = Path::new(d);
            egui::Frame::new().fill(theme::NAVY_2).corner_radius(8).inner_margin(10).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.label(RichText::new(theme::file_name(d)).strong());
                    if p == home {
                        theme::badge(ui, t("โฟลเดอร์หลัก"), theme::GOLD);
                    }
                    if !p.is_dir() {
                        theme::badge(ui, t("ไม่พบโฟลเดอร์"), theme::DANGER);
                    } else if library::has_dbf(p) {
                        theme::badge(ui, t("แบบ eXtreme · อ่านจาก SONG.DBF"), theme::OK);
                    } else {
                        theme::badge(ui, t("สแกนทีละไฟล์"), theme::ACCENT);
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let button = ui.add_enabled(p != home, egui::Button::new(t("เอาออก"))).on_disabled_hover_text(t("โฟลเดอร์หลักอยู่ในคลังเพลงเสมอ เปลี่ยนได้ที่หน้าทั่วไป"));
                        if button.clicked() {
                            remove = Some(i);
                        }
                    });
                });
                ui.add(egui::Label::new(RichText::new(d).size(13.0).color(theme::MUTED)).truncate()).on_hover_text(d);
            });
        }
        if dirs.is_empty() {
            theme::help(ui, t("ยังไม่มีโฟลเดอร์เพลง กด \"เพิ่มโฟลเดอร์\" แล้วเลือกโฟลเดอร์ที่เก็บเพลงไว้"));
        }
        if let Some(i) = remove {
            let mut v = dirs.clone();
            v.remove(i);
            self.set_dirs(v);
        }
        ui.horizontal(|ui| {
            if ui.button(t("+ เพิ่มโฟลเดอร์…")).clicked()
                && let Some(d) = rfd::FileDialog::new().pick_folder()
            {
                let mut v = self.dirs_vec();
                v.push(d.to_string_lossy().into_owned());
                self.set_dirs(v);
            }
            if let Some(s) = &self.scan {
                ui.spinner();
                ui.label(format!("{} {} {}", t("กำลังสแกน..."), s.progress.load(Ordering::Relaxed), t("รายการ")));
            } else if ui.add_enabled(self.adding.is_none(), egui::Button::new(t("สแกนเพลง"))).on_disabled_hover_text(t("กำลังเพิ่มเพลง รอให้เสร็จก่อน")).clicked() {
                self.start_scan();
            }
        });
        theme::help(ui, t("เพิ่มโฟลเดอร์หลักของ eXtreme Karaoke (โฟลเดอร์ที่มี Data/SONG.DBF) โปรแกรมจะอ่านรายชื่อเพลงทั้งหมดภายในไม่กี่วินาที"));
        theme::help(ui, t("สำหรับโฟลเดอร์อื่น โปรแกรมจะสแกนหาไฟล์ EMK, NCN (Song/Lyrics/Cursor), KAR, MP3 และวิดีโอ ทีละไฟล์"));
        theme::help(ui, t("เพลง EMK, NCN และ KAR เก็บเป็นไฟล์ .zip ในโฟลเดอร์เพลงได้เลย ไม่ต้องแตกไฟล์"));
    }

    /// Settings › SoundFonts: the files groups can play from; the first is the default.
    fn page_soundfonts(&mut self, ui: &mut egui::Ui) {
        theme::help(ui, t("ไฟล์เสียงเครื่องดนตรี (.sf2) ที่โปรไฟล์มิกเซอร์เลือกใช้ได้ แต่ละโปรไฟล์เลือกซาวด์ฟ้อนท์ของตัวเองได้ที่หน้าโปรไฟล์มิกเซอร์ ถ้าไม่ได้เลือกจะใช้ไฟล์ที่ตั้งเป็นค่าเริ่มต้น"));
        // the default one first, then the others
        let files = |app: &Self| -> Vec<String> { std::iter::once(&app.sf_path).filter(|p| !p.is_empty()).chain(&app.prefs.engine.extra_soundfonts).cloned().collect() };
        let n = files(self).len();
        let (remove, make_default) = self.list_bar(ui, Pick::SoundFonts, n);
        let list = files(self); // with what was just added
        if list.is_empty() {
            theme::help(ui, t("ยังไม่มีซาวด์ฟ้อนท์ เพลง MIDI จะไม่มีเสียง กดปุ่มด้านบนเพื่อเพิ่ม"));
            return;
        }
        let mut info = None;
        self.rows.table(ui, list.len(), &[t("ไฟล์"), t("เครื่องดนตรี")], |i, col, ui| {
            if col == 1 {
                if ui.button(t("ดูรายการ")).on_hover_text(t("ดูว่าไฟล์นี้มีเครื่องดนตรีอะไรบ้าง")).clicked() {
                    info = Some(i);
                }
                return;
            }
            ui.label(RichText::new(sf_name(&list[i])).strong()).on_hover_text(&list[i]);
            if list[i] == self.sf_path {
                theme::badge(ui, t("ค่าเริ่มต้น"), theme::GOLD);
            }
            if self.prefs.engine.soundfont_uses(&list[i]) > 0 {
                theme::badge(ui, t("ใช้อยู่"), theme::ACCENT);
            }
            if !Path::new(&list[i]).is_file() {
                theme::badge(ui, t("ไม่พบไฟล์"), theme::DANGER);
            }
        });
        if let Some(i) = info {
            self.rows.info = Some((theme::file_name(&list[i]), crate::player::presets(&list[i]).ok().map(instrument_lines)));
        }
        self.instruments_dialog(ui.ctx());
        // all in the settings draft; loaded when the settings are saved
        if make_default && let Some(&i) = self.rows.picked.first() {
            self.set_default_soundfont(list[i].clone());
        }
        let uses: usize = self.rows.picked.iter().map(|&i| self.prefs.engine.soundfont_uses(&list[i])).sum();
        let mut sure = remove && uses == 0;
        self.rows.ask |= remove && uses > 0;
        if self.rows.ask {
            egui::Modal::new(egui::Id::unique("sf-remove")).show(ui.ctx(), |ui| {
                ui.set_width(420.0);
                ui.label(RichText::new(t("เอาซาวด์ฟ้อนท์ที่ใช้อยู่ออกหรือไม่")).size(18.0).strong());
                theme::help(ui, &format!("{uses} {}", t("เสียงในโปรไฟล์มิกเซอร์ใช้ไฟล์ที่เลือก เสียงเหล่านั้นจะกลับไปใช้ค่าเริ่มต้น")));
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    sure = ui.button(t("เอาออก")).clicked();
                    let cancel = ui.button(t("ยกเลิก")).clicked() || ui.input(|i| i.key_pressed(egui::Key::Escape));
                    self.rows.ask = !sure && !cancel;
                });
            });
        }
        if sure {
            for i in std::mem::take(&mut self.rows.picked) {
                self.prefs.engine.remove_soundfont(&list[i]);
                if list[i] == self.sf_path {
                    self.sf_path.clear();
                }
            }
            // the default was removed: the next one takes its place
            if let Some(p) = self.prefs.engine.extra_soundfonts.first().filter(|_| self.sf_path.is_empty()) {
                self.set_default_soundfont(p.clone());
            }
        }
    }

    /// What a SoundFont contains, over the settings window.
    fn instruments_dialog(&mut self, ctx: &egui::Context) {
        let Some((file, lines)) = &self.rows.info else { return };
        let r = egui::Modal::new(egui::Id::unique("sf-info")).show(ctx, |ui| {
            ui.set_width(460.0);
            ui.label(RichText::new(file).size(18.0).strong());
            match lines {
                None => _ = ui.label(RichText::new(t("เปิดไฟล์ไม่ได้")).color(theme::DANGER)),
                Some(l) if l.is_empty() => theme::help(ui, t("ไม่พบเครื่องดนตรีในไฟล์นี้")),
                Some(l) => {
                    let sounds = l.iter().filter(|x| matches!(x, Line::Sound(_))).count();
                    theme::help(ui, &format!("{} {} {}", t("ทั้งหมด"), thousands(sounds), t("รายการ")));
                    let height = (ctx.content_rect().height() - 220.0).clamp(200.0, 520.0);
                    egui::ScrollArea::vertical().max_height(height).auto_shrink([false, true]).show_rows(ui, 24.0, l.len(), |ui, rows| {
                        for line in &l[rows] {
                            let text = match line {
                                Line::Family(f, n) => {
                                    let (en, th) = crate::gm::INST[*f];
                                    let name = if *f == crate::gm::DRUM_INST { t("ชุดกลอง") } else if self.prefs.english { en } else { th };
                                    RichText::new(format!("{name} ({n})")).color(theme::GOLD).strong()
                                }
                                Line::Sound(s) => RichText::new(s),
                            };
                            ui.allocate_ui_with_layout(egui::vec2(ui.available_width(), 24.0), egui::Layout::left_to_right(egui::Align::Center), |ui| ui.add(egui::Label::new(text).truncate()));
                        }
                    });
                }
            }
            ui.add_space(8.0);
            ui.button(t("ปิดหน้าต่าง")).clicked()
        });
        if r.inner || r.should_close() {
            self.rows.info = None;
        }
    }

    /// Make a listed SoundFont the default; the old default stays in the list.
    fn set_default_soundfont(&mut self, path: String) {
        let extras = &mut self.prefs.engine.extra_soundfonts;
        extras.retain(|p| *p != path);
        let old = std::mem::replace(&mut self.sf_path, path);
        if !old.is_empty() {
            extras.insert(0, old);
        }
        self.rows = Default::default(); // the rows moved
    }

    fn page_sound(&mut self, ui: &mut egui::Ui) -> (Action, EngineCfg, String) {
        if self.devices.is_empty() && self.ports.is_empty() {
            self.devices = output_devices();
            self.ports = midi_ports();
            self.in_ports = midi_in_ports();
        }
        theme::section(ui, t("รับเสียงจากคีย์บอร์ด (MIDI in)"));
        theme::help(ui, t("เล่นคีย์บอร์ดหรือกลองไฟฟ้าผ่านเสียงและเอฟเฟกต์ของโปรแกรม"));
        ui.horizontal(|ui| {
            let shown = if self.prefs.midi_in.is_empty() { t("ไม่ใช้").to_string() } else { self.prefs.midi_in.clone() };
            egui::ComboBox::from_id_salt("midiin").width(360.0).selected_text(shown).show_ui(ui, |ui| {
                ui.selectable_value(&mut self.prefs.midi_in, String::new(), t("ไม่ใช้"));
                for p in &self.in_ports {
                    ui.selectable_value(&mut self.prefs.midi_in, p.clone(), p);
                }
            });
            if self.in_ports.is_empty() {
                theme::help(ui, t("ไม่พบอุปกรณ์"));
            }
        });
        theme::section(ui, t("ค่าความหน่วงเสียง"));
        theme::help(ui, t("ค่าต่ำตอบสนองได้เร็วกว่า เหมาะกับการเล่นคีย์บอร์ด หากเสียงกระตุกให้เพิ่มค่า"));
        ui.add(egui::Slider::new(&mut self.prefs.latency_ms, 0..=200).custom_formatter(|v, _| if v == 0.0 { t("อัตโนมัติ").to_string() } else { format!("{v:.0} ms") }));
        let mut cfg = self.prefs.engine.clone();
        let mut dev = self.prefs.audio_device.clone();
        let a = crate::fx_ui::sound_section(ui, &mut cfg, &mut dev, &self.devices, &self.ports);
        (a, cfg, dev)
    }

    /// The plugins offered in the "+ FX" menus. Like the song folders, not part of the settings draft.
    fn page_vst(&mut self, ui: &mut egui::Ui) {
        theme::help(ui, t("ใช้ได้ทั้ง VST2 และ VST3 แบบ 64 บิต ในซินธ์มิกเซอร์ (F10) เพิ่มเอฟเฟกต์ที่ปุ่ม + FX และเลือกเครื่องดนตรี (VSTi) โดยคลิกชื่อเสียงใต้รูป"));
        if let Some((done, _)) = &self.vst_scan {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(format!("{} {}", t("กำลังตรวจสอบปลั๊กอิน…"), done.load(Ordering::Relaxed)));
            });
            return;
        }
        let n = self.vst.plugins.len();
        let (remove, _) = self.list_bar(ui, Pick::Vst, n);
        let (result, bad) = &self.vst_result;
        if !result.is_empty() {
            ui.label(RichText::new(result).color(if *bad { theme::DANGER } else { theme::GOLD }));
        }
        if n == 0 {
            theme::help(ui, t("ยังไม่มีปลั๊กอิน กดปุ่มด้านบนเพื่อเพิ่ม"));
            return;
        }
        theme::help(ui, t("เอาออกจากรายการแล้ว ช่องที่ใส่ปลั๊กอินนั้นไว้ยังใช้งานได้ตามเดิม และไฟล์ไม่ถูกลบ"));
        let plugins = &self.vst.plugins;
        self.rows.table(ui, n, &[t("ปลั๊กอิน"), t("ผู้ผลิต"), t("ชนิด")], |i, col, ui| {
            let p = &plugins[i];
            match col {
                0 => {
                    ui.label(RichText::new(&p.name).strong()).on_hover_text(&p.path);
                    if !Path::new(&p.path).exists() {
                        theme::badge(ui, t("ไม่พบไฟล์"), theme::DANGER);
                    }
                }
                1 => {
                    ui.label(RichText::new(&p.vendor).color(theme::MUTED));
                }
                _ => {
                    let kind = if p.instrument { t("เครื่องดนตรี") } else { t("เอฟเฟกต์") };
                    ui.label(RichText::new(format!("{} · {kind}", p.format())).color(if p.instrument { theme::ACCENT } else { theme::MUTED }));
                }
            }
        });
        if remove {
            for i in std::mem::take(&mut self.rows.picked).into_iter().rev() {
                self.vst.plugins.remove(i);
            }
            self.vst_result = Default::default();
        }
    }

    /// Settings › Search: which song types come first, and YouTube with its channels and cache.
    fn page_search(&mut self, ui: &mut egui::Ui) {
        ui.label(RichText::new(t("ลำดับความสำคัญ")).size(18.0).strong());
        let name = |k: &str| match k {
            "VIDEO" => t("วิดีโอ"),
            "MP3" => "MP3",
            _ => "MIDI",
        };
        ui.horizontal(|ui| {
            let order = &mut self.prefs.search_order;
            for i in 0..library::TYPES.len().min(order.len() + 1) {
                let mut pick = order.get(i).copied();
                ui.label(format!("{}.", i + 1));
                egui::ComboBox::from_id_salt(("search-order", i)).width(130.0).selected_text(pick.map_or(t("ไม่กำหนด"), name)).show_ui(ui, |ui| {
                    ui.selectable_value(&mut pick, None, t("ไม่กำหนด"));
                    for k in library::TYPES {
                        ui.selectable_value(&mut pick, Some(k), name(k));
                    }
                });
                if pick != order.get(i).copied() {
                    set_rank(order, i, pick);
                }
            }
        });
        theme::help(ui, t("ผลค้นหาจะแสดงชนิดที่กำหนดก่อน ชนิดที่ไม่ได้กำหนดเรียงตามรหัสเพลง ถ้าพิมพ์รหัสตรงกับเพลงไหน เพลงนั้นอยู่บนสุดเสมอ"));
        ui.add_space(8.0);
        ui.label(RichText::new("YouTube").size(18.0).strong());
        ui.checkbox(&mut self.prefs.yt_enabled, t("เปิดใช้งานการค้นหาใน YouTube"));
        ui.horizontal(|ui| {
            for (cache, label) in [(false, t("รายการช่อง")), (true, t("แคช"))].into_iter().take(if ANDROID { 0 } else { 2 }) { // Android only streams
                ui.selectable_value(&mut self.search_cache, cache, label);
            }
        });
        ui.separator();
        if self.search_cache { self.page_cache(ui) } else { self.page_youtube(ui) }
    }

    /// Put a channel that was looked up in the list. Returns what to say, and whether it went wrong.
    pub(super) fn add_channel(&mut self, found: Result<crate::prefs::Channel, String>) -> (String, bool) {
        match found {
            Ok(c) if self.prefs.yt_channels.iter().any(|x| x.id == c.id) => (format!("{}: {}", t("มีช่องนี้ในรายการแล้ว"), c.name), false),
            Ok(c) => {
                let note = (format!("{}: {}", t("เพิ่มช่องแล้ว"), c.name), false);
                self.prefs.yt_channels.insert(0, c); // on top, where it is seen
                note
            }
            Err(e) => (e, true),
        }
    }

    /// The channels part of Settings › Search: whose karaoke videos the search shows.
    fn page_youtube(&mut self, ui: &mut egui::Ui) {
        if let Some(r) = self.yt_add_rx.as_ref().and_then(|rx| rx.try_recv().ok()) {
            self.yt_add_rx = None;
            let n = self.prefs.yt_channels.len();
            self.yt_add_note = self.add_channel(r);
            if self.prefs.yt_channels.len() > n {
                self.yt_link.clear();
            }
        }
        theme::help(ui, t("ค้นใน YouTube (Shift+Tab) จะแสดงคลิปคาราโอเกะจากช่องในรายการนี้"));
        ui.checkbox(&mut self.prefs.yt_verified, t("แสดงช่อง official นอกรายการด้วย"));
        theme::help(ui, t("เฉพาะช่องที่ YouTube ยืนยันแล้ว และชื่อช่องหรือชื่อคลิประบุว่า official"));
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            let busy = self.yt_add_rx.is_some();
            let field = ui.add_enabled(!busy, theme::field(&mut self.yt_link).desired_width(380.0).hint_text(t("ลิงก์ช่อง ลิงก์คลิป หรือ @ชื่อช่อง")));
            let enter = field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
            let ready = !busy && !self.yt_link.trim().is_empty();
            let add = ui.add_enabled(ready, egui::Button::new(t("+ เพิ่มช่อง"))).clicked();
            if ready && (add || enter) {
                self.yt_add_note = Default::default();
                let (tx, rx) = std::sync::mpsc::channel();
                let link = self.yt_link.clone();
                std::thread::spawn(move || {
                    let _ = tx.send(crate::youtube::channel(&link));
                });
                self.yt_add_rx = Some(rx);
            }
            if busy {
                ui.spinner();
            }
        });
        let (note, bad) = &self.yt_add_note;
        if !note.is_empty() {
            ui.label(RichText::new(note).color(if *bad { theme::DANGER } else { theme::GOLD }));
        }
        let missing: Vec<_> = crate::prefs::default_channels().into_iter().filter(|d| self.prefs.yt_channels.iter().all(|c| c.id != d.id)).collect();
        if !missing.is_empty() && ui.button(format!("{} ({})", t("คืนช่องเริ่มต้นที่เอาออกไป"), missing.len())).clicked() {
            self.prefs.yt_channels.extend(missing);
        }
        let n = self.prefs.yt_channels.len();
        let (remove, _) = self.list_bar(ui, Pick::Channels, n);
        if n == 0 {
            theme::help(ui, t("ยังไม่มีช่องในรายการ"));
            return;
        }
        let channels = &self.prefs.yt_channels;
        self.rows.table(ui, n, &[t("ชื่อช่อง"), t("ลิงก์")], |i, col, ui| {
            let c = &channels[i];
            if col == 0 {
                ui.label(RichText::new(&c.name).strong());
            } else {
                ui.hyperlink_to(t("เปิดใน YouTube"), format!("https://www.youtube.com/channel/{}", c.id));
            }
        });
        if remove {
            for i in std::mem::take(&mut self.rows.picked).into_iter().rev() {
                self.prefs.yt_channels.remove(i);
            }
            self.yt_add_note = Default::default();
        }
    }

    fn add_files(&mut self, what: Pick) {
        let d = rfd::FileDialog::new();
        let fonts = library::home(&self.db).join("SoundFont");
        match what {
            Pick::Channels | Pick::Cache => {} // no file dialog for these
            Pick::Vst => {
                let d = match crate::vst::default_dirs().iter().find(|d| Path::new(d).is_dir()) {
                    Some(dir) => d.set_directory(dir),
                    None => d,
                };
                if let Some(files) = d.add_filter("VST", crate::vst::FILE_EXTS).pick_files() {
                    self.add_vst(files);
                }
            }
            // into the settings draft, like everything else on the page
            Pick::SoundFonts => {
                let d = if fonts.is_dir() { d.set_directory(fonts) } else { d };
                for f in d.add_filter("SoundFont", &["sf2", "SF2"]).pick_files().unwrap_or_default() {
                    let f = f.to_string_lossy().into_owned();
                    // profiles know a file by its name: another file of that name takes its place
                    if self.sf_path.is_empty() || sf_name(&f) == sf_name(&self.sf_path) {
                        self.sf_path = f;
                    } else {
                        self.prefs.engine.add_soundfont(f);
                    }
                }
            }
        }
    }

    /// Buttons above a list of `n` files: add, and remove the ticked rows or (SoundFonts) make one the
    /// default. Returns (remove, make default).
    pub(super) fn list_bar(&mut self, ui: &mut egui::Ui, what: Pick, n: usize) -> (bool, bool) {
        if self.rows.of != (Some(what), n) {
            self.rows = Rows { of: (Some(what), n), ..Default::default() }; // another list, or it changed
        }
        let picked = self.rows.picked.len();
        let (mut remove, mut make_default) = (false, false);
        ui.horizontal(|ui| {
            if matches!(what, Pick::SoundFonts | Pick::Vst) {
                let add = if what == Pick::Vst { t("+ เพิ่มปลั๊กอิน…") } else { t("+ เพิ่มซาวด์ฟ้อนท์…") };
                if ui.button(add).on_hover_text(t("เลือกได้หลายไฟล์พร้อมกัน")).clicked() {
                    self.add_files(what);
                }
            }
            // the cache is not part of the settings draft: its files go at once
            let (label, hint) = if what == Pick::Cache { (t("ลบไฟล์ที่เลือก"), t("ลบออกจากเครื่องทันที เพลงที่บันทึกลงคลังแล้วไม่ถูกลบ")) } else { (t("เอาออกที่เลือก"), "") };
            let button = ui.add_enabled(picked > 0, egui::Button::new(format!("{label} ({picked})")));
            remove = if hint.is_empty() { button } else { button.on_hover_text(hint) }.clicked();
            if what == Pick::SoundFonts {
                // row 0 is the default already
                let one = picked == 1 && !self.rows.picked.contains(&0);
                make_default = ui.add_enabled(one, egui::Button::new(t("ตั้งเป็นค่าเริ่มต้น"))).on_disabled_hover_text(t("เลือก 1 ไฟล์ที่ไม่ใช่ค่าเริ่มต้น")).clicked();
            }
            theme::help(ui, &format!("{} {n} {}", t("ทั้งหมด"), t("รายการ")));
        });
        (remove, make_default)
    }

    /// Copy a picture into the app's icons folder so the group keeps it if the original moves.
    fn import_icon(src: &Path, group: usize) -> Result<String, String> {
        let dir = library::data_dir().join("icons");
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let ext = src.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_else(|| "png".into());
        let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis());
        let dst = dir.join(format!("group{group}-{stamp}.{ext}"));
        std::fs::copy(src, &dst).map_err(|e| format!("{}: {e}", src.display()))?;
        Ok(dst.to_string_lossy().into_owned())
    }

    /// The active profile's groups: which GM programs / drum notes each synth-mixer strip
    /// controls, its name, picture and sound.
    fn groups_editor(&mut self, ui: &mut egui::Ui, cfg: &mut EngineCfg) {
        theme::help(ui, t("แต่ละกลุ่มแสดงเป็นหนึ่งแถบในซินธ์มิกเซอร์ (F10) กำหนดได้ว่ากลุ่มใดควบคุมเครื่องดนตรีหมายเลขใด (1–128) หรือชิ้นกลองใด"));
        ui.horizontal(|ui| {
            if ui.button(t("+ กลุ่มเครื่องดนตรี")).clicked() {
                cfg.groups.push(crate::engine::InstGroup { name: t("กลุ่มใหม่").into(), ..Default::default() });
                self.group_sel = cfg.groups.len() - 1;
            }
            if ui.button(t("+ กลุ่มกลอง")).clicked() {
                cfg.groups.push(crate::engine::InstGroup { name: t("กลองใหม่").into(), drum: true, ..Default::default() });
                self.group_sel = cfg.groups.len() - 1;
            }
            let reset = ui.button(t("ใช้ 42 กลุ่มมาตรฐาน")).on_hover_text(t("แทนกลุ่ม รูป และเสียงที่กำหนดเองในโปรไฟล์นี้ด้วย 42 กลุ่มมาตรฐาน กด ยกเลิก เพื่อย้อนกลับก่อนบันทึก"));
            if reset.clicked() {
                cfg.groups = crate::engine::default_groups();
                self.group_sel = 0;
            }
        });
        if cfg.groups.is_empty() {
            return;
        }
        self.group_sel = self.group_sel.min(cfg.groups.len() - 1);
        let owner = |cfg: &EngineCfg, drum: bool, m: u8| cfg.groups.iter().position(|g| g.drum == drum && g.members.contains(&m));

        ui.horizontal_top(|ui| {
            // group list
            ui.vertical(|ui| {
                ui.set_width(190.0);
                egui::ScrollArea::vertical().id_salt("glist").max_height(380.0).show(ui, |ui| {
                    for (i, g) in cfg.groups.iter().enumerate() {
                        let text = RichText::new(format!("{}  ({})", g.name, g.members.len())).color(if g.drum { theme::GOLD } else { theme::TEXT });
                        if ui.add_sized([180.0, 26.0], egui::Button::selectable(i == self.group_sel, text)).clicked() {
                            self.group_sel = i;
                        }
                    }
                });
                ui.horizontal(|ui| {
                    let i = self.group_sel;
                    if ui.button(t("ขึ้น")).clicked() && i > 0 {
                        cfg.groups.swap(i, i - 1);
                        self.group_sel -= 1;
                    }
                    if ui.button(t("ลง")).clicked() && i + 1 < cfg.groups.len() {
                        cfg.groups.swap(i, i + 1);
                        self.group_sel += 1;
                    }
                    if ui.button(t("ลบ")).on_hover_text(t("ลบกลุ่มนี้ กด ยกเลิก เพื่อย้อนกลับก่อนบันทึก")).clicked() {
                        cfg.groups.remove(i);
                        self.group_sel = i.saturating_sub(1);
                    }
                });
            });
            ui.separator();
            if cfg.groups.is_empty() {
                return;
            }
            let gi = self.group_sel;
            // group editor
            ui.vertical(|ui| {
                ui.horizontal(|ui| {
                    ui.label(t("ชื่อ"));
                    let mut layout = crate::theme::layouter(egui::TextStyle::Body.resolve(ui.style()), false);
                    ui.add(theme::field(&mut cfg.groups[gi].name).desired_width(200.0).layouter(&mut layout));
                    theme::badge(ui, if cfg.groups[gi].drum { t("ชิ้นกลอง (ช่อง 10)") } else { t("เครื่องดนตรี") }, if cfg.groups[gi].drum { theme::GOLD } else { theme::ACCENT });
                });
                ui.horizontal(|ui| {
                    ui.label(t("เสียง"));
                    let sf_paths: Vec<String> = std::iter::once(self.sf_path.clone()).chain(cfg.extra_soundfonts.iter().cloned()).collect();
                    let (sound, own) = crate::mixer_ui::patch_label(cfg, gi);
                    let button = egui::Button::new(RichText::new(sound).color(if own { theme::ACCENT } else { theme::MUTED }));
                    crate::mixer_ui::sound_menu(ui, button, &sf_paths, &mut cfg.groups[gi], &mut self.vst);
                });
                ui.horizontal(|ui| {
                    // the current picture is the button that opens the built-in gallery
                    let icon = cfg.groups[gi].icon.clone();
                    let button = match self.icons.get(ui.ctx(), &icon) {
                        Some(tex) => egui::Button::image_and_text(egui::Image::new(&tex).fit_to_exact_size(egui::vec2(48.0, 48.0)), t("เลือกรูป…")),
                        None => egui::Button::new(t("เลือกรูป…")).min_size(egui::vec2(0.0, 56.0)),
                    };
                    let config = egui::containers::menu::MenuConfig::new().close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside);
                    egui::containers::menu::MenuButton::from_button(button).config(config).ui(ui, |ui| {
                        ui.set_width(560.0);
                        ui.label(RichText::new(t("รูปเครื่องดนตรี")).strong());
                        egui::ScrollArea::vertical().max_height(380.0).show(ui, |ui| {
                            ui.horizontal_wrapped(|ui| {
                                ui.spacing_mut().item_spacing = egui::vec2(4.0, 4.0);
                                for (name, _) in crate::icons::BUILTIN {
                                    let key = format!("{}{name}", crate::icons::PREFIX);
                                    if let Some(tex) = self.icons.get(ui.ctx(), &key) {
                                        let sel = cfg.groups[gi].icon == key;
                                        let b = egui::Button::image(egui::Image::new(&tex).fit_to_exact_size(egui::vec2(40.0, 40.0))).selected(sel);
                                        if ui.add(b).on_hover_text(name.replace('_', " ")).clicked() {
                                            cfg.groups[gi].icon = key;
                                            ui.close();
                                        }
                                    }
                                }
                            });
                        });
                    });
                    if ui.button(t("เลือกรูปจากไฟล์…")).clicked()
                        && let Some(f) = rfd::FileDialog::new().add_filter("Image", &["png", "jpg", "jpeg", "PNG", "JPG"]).pick_file()
                    {
                        match Self::import_icon(&f, gi) {
                            Ok(p) => cfg.groups[gi].icon = p,
                            Err(e) => self.toast(0.0, e),
                        }
                    }
                    if !cfg.groups[gi].icon.is_empty() && ui.button(t("เอารูปออก")).clicked() {
                        cfg.groups[gi].icon.clear();
                    }
                });
                ui.add_space(4.0);
                let drum = cfg.groups[gi].drum;
                let summary = crate::mixer_ui::group_tooltip(&cfg.groups[gi]).replace('\n', "  ·  ");
                ui.label(RichText::new(format!("{}: {}", t("ในกลุ่มนี้"), if summary.is_empty() { t("ยังไม่มี").to_string() } else { summary })).size(13.5));
                egui::ScrollArea::vertical().id_salt("gmembers").max_height(300.0).show(ui, |ui| {
                    let toggle = |cfg: &mut EngineCfg, ui: &mut egui::Ui, m: u8, label: String| {
                        let mine = cfg.groups[gi].members.contains(&m);
                        let other = owner(cfg, drum, m).filter(|&o| o != gi).map(|o| cfg.groups[o].name.clone());
                        ui.horizontal(|ui| {
                            let mut on = mine;
                            if ui.checkbox(&mut on, label).changed() {
                                if on {
                                    cfg.assign(gi, m);
                                } else {
                                    cfg.groups[gi].members.retain(|&x| x != m);
                                }
                            }
                            if let Some(o) = other {
                                ui.label(RichText::new(format!("· {o}")).size(12.5).color(theme::MUTED));
                            }
                        });
                    };
                    if drum {
                        for m in 27..=87u8 {
                            toggle(cfg, ui, m, format!("{m}  {}", crate::gm::drum_note_name(m)));
                        }
                        theme::help(ui, t("โน้ตกลองอื่นนอกช่วงนี้อยู่ในกลุ่ม Perc โดยค่าเริ่มต้น"));
                    } else {
                        for (fam, name) in crate::gm::GROUPS.iter().enumerate().take(16) {
                            ui.label(RichText::new(*name).color(theme::GOLD).size(14.0));
                            for m in (fam * 8) as u8..(fam * 8 + 8) as u8 {
                                toggle(cfg, ui, m, format!("{}  {}", m + 1, crate::gm::PROGRAMS[m as usize]));
                            }
                        }
                    }
                });
            });
        });
    }

    /// Settings › mixer profiles: each profile's own instrument groups and their sounds.
    fn page_profiles(&mut self, ui: &mut egui::Ui) -> Option<EngineCfg> {
        let mut cfg = self.prefs.engine.clone();
        let before = cfg.clone();
        theme::help(ui, t("แต่ละโปรไฟล์มีกลุ่มเครื่องดนตรี เสียง และค่ามิกเซอร์แยกกัน สลับโปรไฟล์หรือกำหนดโปรไฟล์ให้เพลงได้ที่ซินธ์มิกเซอร์ (F10) เพลงที่ไม่ได้กำหนดจะใช้โปรไฟล์ตามแนวเพลงที่ตั้งไว้ในแท็บ การเล่น หรือโปรไฟล์ทั่วไป"));
        if let Some((from, to)) = crate::mixer_ui::profiles_editor(ui, &mut cfg, &self.sf_path.clone()) {
            library::rename_song_profile(&self.db, &from, &to);
            self.prefs.genre_profiles.retain(|_, p| *p != from || !to.is_empty());
            self.prefs.genre_profiles.values_mut().filter(|p| **p == from).for_each(|p| *p = to.clone());
        }
        self.profile_level(ui, &mut cfg);
        ui.separator();
        self.groups_editor(ui, &mut cfg);
        (cfg != before).then_some(cfg)
    }

    /// The profile's level, and the button that brings all profiles to the same loudness.
    fn profile_level(&mut self, ui: &mut egui::Ui, cfg: &mut EngineCfg) {
        ui.horizontal(|ui| {
            ui.label(t("ระดับเสียงของโปรไฟล์"));
            let gain = &mut cfg.profiles[cfg.profile].gain;
            let mut percent = (*gain * 100.0).round();
            if ui.add(egui::Slider::new(&mut percent, 0.0..=crate::level::MAX_GAIN * 100.0).suffix("%")).changed() {
                *gain = percent / 100.0;
            }
            let stop = self.matching.as_ref().is_some_and(|m| crate::mixer_ui::matching(ui, m.progress()));
            if stop {
                self.matching = None;
            } else if self.matching.is_none() && crate::mixer_ui::match_button(ui, cfg.profiles.len() > 1 && !self.sf_path.is_empty()) {
                self.start_matching(cfg.clone(), false);
            }
        });
    }

    /// The profile that songs of each genre play with.
    fn genre_profiles_ui(&mut self, ui: &mut egui::Ui) {
        let cfg = &self.prefs.engine;
        theme::help(ui, t("เพลงที่กำหนดโปรไฟล์ไว้เองจะใช้โปรไฟล์นั้นก่อนเสมอ แนวเพลงดูจากชื่อศิลปินและชื่อเพลง ถ้าไม่ตรงแก้ได้ที่ จัดการรายการเพลง"));
        if self.prefs.synth_keep {
            theme::help(ui, t("ยังไม่มีผล เพราะซินธ์มิกเซอร์ (F10) › ตัวเลือก ตั้งให้ค้างโปรไฟล์ปัจจุบันไว้"));
        }
        egui::Grid::new("genre-profiles").num_columns(2).spacing([20.0, 8.0]).show(ui, |ui| {
            for (id, label) in crate::genre::GENRES {
                row(ui, t(label), |ui| {
                    let mut at = self.prefs.genre_profiles.get(id).and_then(|p| cfg.profiles.iter().position(|x| x.name == *p)).unwrap_or(0);
                    let before = at;
                    egui::ComboBox::from_id_salt(("genre-profile", id)).width(220.0).selected_text(crate::mixer_ui::profile_name(cfg, at)).show_ui(ui, |ui| {
                        for i in 0..cfg.profiles.len() {
                            ui.selectable_value(&mut at, i, crate::mixer_ui::profile_name(cfg, i));
                        }
                    });
                    if at != before {
                        if at == 0 {
                            self.prefs.genre_profiles.remove(id);
                        } else {
                            self.prefs.genre_profiles.insert(id.into(), cfg.profiles[at].name.clone());
                        }
                    }
                });
            }
        });
    }

    fn page_lyrics(&mut self, ui: &mut egui::Ui) {
        // live sample, drawn the way the stage draws a half-sung line
        let ctx = ui.ctx().clone();
        let w = ui.available_width();
        let (rect, _) = ui.allocate_exact_size(egui::vec2(w, 96.0), egui::Sense::hover());
        ui.painter().rect_filled(rect, 10.0, theme::NAVY_2);
        let ppp = ctx.pixels_per_point();
        let align = self.prefs.lyric_align;
        let tx = self.text_tex(&ctx, "preview".into(), t("ตัวอย่างการแสดงเนื้อร้อง"), 44.0, w - 40.0);
        let size = tx.size / ppp;
        // place the sample like the stage would: left, center or right
        let x = match align {
            1 => rect.left() + 20.0,
            3 => rect.right() - 20.0 - size.x,
            _ => rect.center().x - size.x / 2.0,
        };
        let r = Rect::from_min_size(Pos2::new(x, rect.center().y - size.y / 2.0), size);
        let uv = Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0));
        ui.painter().image(tx.unsung.id(), r, uv, Color32::WHITE);
        // the wipe moves like it does on stage; a frozen half-glyph looked like a rendering bug
        let phase = (ctx.input(|i| i.time) % 5.0 / 4.0).min(1.0) as f32;
        let clip = Rect::from_min_max(r.min, Pos2::new(r.left() + r.width() * phase, r.bottom()));
        ctx.request_repaint();
        ui.painter().with_clip_rect(clip).image(tx.sung.id(), r, uv, Color32::WHITE);
        ui.add_space(8.0);

        if self.families.is_empty() {
            self.families = self.renderer.families();
        }
        egui::Grid::new("lyrics").num_columns(2).spacing([20.0, 10.0]).show(ui, |ui| {
            row(ui, t("ฟอนต์"), |ui| {
                let shown = if self.prefs.style.family.is_empty() { t("ค่าเริ่มต้นของแอป").to_string() } else { self.prefs.style.family.clone() };
                egui::ComboBox::from_id_salt("font").width(280.0).selected_text(shown).height(400.0).show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.prefs.style.family, String::new(), t("ค่าเริ่มต้นของแอป"));
                    for f in &self.families {
                        ui.selectable_value(&mut self.prefs.style.family, f.clone(), f);
                    }
                });
            });
            row(ui, t("ขนาดตัวอักษร"), |ui| {
                ui.add(egui::Slider::new(&mut self.prefs.lyric_scale, 0.5..=2.0).custom_formatter(|v, _| format!("{:.0}%", v * 100.0)));
            });
            row(ui, t("จำนวนบรรทัด"), |ui| {
                ui.horizontal(|ui| {
                    ui.radio_value(&mut self.prefs.lyric_lines, 2, t("2 บรรทัด"));
                    ui.radio_value(&mut self.prefs.lyric_lines, 1, t("1 บรรทัด"));
                });
            });
            row(ui, t("การจัดวาง"), |ui| {
                ui.horizontal(|ui| {
                    let two = self.prefs.lyric_lines == 2;
                    ui.add_enabled_ui(two, |ui| ui.selectable_value(&mut self.prefs.lyric_align, 0, t("สลับซ้าย-ขวา")))
                        .response
                        .on_disabled_hover_text(t("ใช้ได้เฉพาะแบบ 2 บรรทัด"));
                    if !two && self.prefs.lyric_align == 0 {
                        self.prefs.lyric_align = 2; // one line alone is centered
                    }
                    ui.selectable_value(&mut self.prefs.lyric_align, 1, t("ชิดซ้าย"));
                    ui.selectable_value(&mut self.prefs.lyric_align, 2, t("กึ่งกลาง"));
                    ui.selectable_value(&mut self.prefs.lyric_align, 3, t("ชิดขวา"));
                });
            });
            // one grid cell per row: a Grid makes every widget its own column
            row(ui, t("ตัวอักษรตอนยังไม่ร้อง"), |ui| {
                ui.horizontal(|ui| {
                    ui.color_edit_button_srgb(&mut self.prefs.style.fill);
                    ui.label(t("ขอบ"));
                    ui.color_edit_button_srgb(&mut self.prefs.style.outline);
                });
            });
            row(ui, t("ตัวอักษรตอนร้องแล้ว"), |ui| {
                ui.horizontal(|ui| {
                    ui.color_edit_button_srgb(&mut self.prefs.style.sung_fill);
                    ui.label(t("ขอบ"));
                    ui.color_edit_button_srgb(&mut self.prefs.style.sung_outline);
                });
            });
        });
        if ui.button(t("กลับเป็นสีเริ่มต้น")).clicked() {
            self.prefs.style = Style { family: self.prefs.style.family.clone(), ..Style::default() };
        }
    }

    /// Settings › General: what is about the program itself, not the stage or the songs.
    fn page_general(&mut self, ui: &mut egui::Ui) {
        theme::section(ui, t("ภาษา"));
        ui.horizontal(|ui| {
            ui.radio_value(&mut self.prefs.english, false, "ไทย");
            ui.radio_value(&mut self.prefs.english, true, "English");
        });

        let now = ui.input(|i| i.time);
        theme::section(ui, t("โฟลเดอร์หลัก"));
        let home = library::home(&self.db);
        ui.horizontal(|ui| {
            if ui.button(t("เปลี่ยน…")).clicked() {
                self.pick_home(now);
            }
            if library::chosen_home(&self.db).is_some() && ui.button(t("กลับเป็นค่าเริ่มต้น")).clicked() {
                self.set_home(None, now);
            }
            if !home.is_dir() {
                theme::badge(ui, t("ไม่พบโฟลเดอร์"), theme::DANGER);
            }
            theme::path(ui, &home.to_string_lossy());
        });
        theme::help(ui, t("ใช้ติดตั้งแพ็กเกจ และเก็บเพลง ซาวด์ฟ้อนท์ กับรายการเล่น เพลงในโฟลเดอร์ Songs ข้างในจะอยู่ในคลังเพลง"));
        theme::help(ui, t("เมื่อเปลี่ยนโฟลเดอร์ ไฟล์ในโฟลเดอร์เดิมจะไม่ถูกย้าย"));
        self.scan_notice(ui);

        if !ANDROID {
            theme::section(ui, t("หน้าต่าง"));
            ui.checkbox(&mut self.prefs.on_top, t("อยู่บนสุดตลอดเวลา"));
            ui.checkbox(&mut self.prefs.synth_separate, t("ซินธ์มิกเซอร์เป็นหน้าต่างแยก"));
            theme::help(ui, t("แสดงซินธ์มิกเซอร์ (F10) ในหน้าต่างแยก ซึ่งขยายหรือย้ายไปจออื่นได้ หากไม่เลือก ซินธ์มิกเซอร์จะแสดงภายในหน้าต่างหลัก"));
        }

        theme::section(ui, t("อัปเดต"));
        ui.horizontal(|ui| {
            ui.checkbox(&mut self.prefs.update_on_start, t("ตรวจสอบรุ่นใหม่ทุกครั้งที่เปิดโปรแกรม"));
            if ui.button(t("ตรวจสอบทันที")).clicked() {
                self.update_silent = false;
                self.check_updates();
            }
        });
        theme::help(ui, format!("{} {}", t("รุ่นที่ใช้อยู่"), crate::update::VERSION).as_str());
        if ANDROID {
            // on the desktop these are in the right-click menu
            ui.horizontal(|ui| {
                if ui.button(t("สนับสนุนโปรเจกต์")).clicked() {
                    self.donate = qr_texture(ui.ctx());
                }
                if ui.button(t("เกี่ยวกับ…")).clicked() {
                    self.about_open = true;
                }
            });
        }
    }

    fn page_display(&mut self, ui: &mut egui::Ui) {
        theme::section(ui, t("ภาพพื้นหลัง"));
        ui.horizontal(|ui| {
            let p = &self.prefs.bg_path;
            let shown = if p.is_empty() {
                t("ไม่มี (ใช้สีไล่ระดับ)").to_string()
            } else if let Some(name) = crate::scenes::name(p) {
                t(name).to_string()
            } else if Path::new(p).is_dir() {
                format!("{} {}", t("สไลด์จากโฟลเดอร์"), theme::file_name(p))
            } else {
                theme::file_name(p)
            };
            ui.label(RichText::new(shown).strong()).on_hover_text(p.as_str());
        });
        ui.horizontal(|ui| {
            if ui.button(t("เลือกรูป…")).clicked()
                && let Some(f) = rfd::FileDialog::new().add_filter("Image", &["jpg", "jpeg", "png", "JPG", "PNG"]).pick_file()
            {
                self.prefs.bg_path = f.to_string_lossy().into_owned();
            }
            let menu = ui.menu_button(t("แอนิเมชัน"), |ui| {
                for (path, name) in crate::scenes::ALL {
                    if ui.button(t(name)).clicked() {
                        self.prefs.bg_path = path.into();
                    }
                }
                ui.separator();
                if ui.button(t("เลือกไฟล์ HTML…")).clicked()
                    && let Some(f) = rfd::FileDialog::new().add_filter("HTML", &["html", "htm"]).pick_file()
                {
                    self.prefs.bg_path = f.to_string_lossy().into_owned();
                }
                if ui.button(t("เลือกไฟล์ฉาก…")).on_hover_text(t("ฉากสำเร็จรูป .ukbg ไฟล์เดียวใช้ได้ทุกเครื่อง ไม่ต้องมีเบราว์เซอร์")).clicked()
                    && let Some(f) = rfd::FileDialog::new().add_filter("Ultra Karaoke", &["ukbg"]).pick_file()
                {
                    self.prefs.bg_path = f.to_string_lossy().into_owned();
                }
            });
            if !ANDROID {
                menu.response.on_hover_text(t("หน้าเว็บแอนิเมชัน หรือวอลเปเปอร์ชนิดเว็บของ Wallpaper Engine ที่ขยับตามเสียงเพลง ต้องมี Google Chrome, Chromium หรือ Microsoft Edge ในเครื่อง"));
            }
            if ui.button(t("เลือกโฟลเดอร์ (สไลด์)…")).clicked()
                && let Some(d) = rfd::FileDialog::new().pick_folder()
            {
                self.prefs.bg_path = d.to_string_lossy().into_owned();
            }
            if !self.prefs.bg_path.is_empty() && ui.button(t("เอาออก")).clicked() {
                self.prefs.bg_path.clear();
            }
        });
        if Path::new(&self.prefs.bg_path).is_dir() {
            ui.horizontal(|ui| {
                ui.label(t("เปลี่ยนภาพทุก"));
                ui.add(egui::Slider::new(&mut self.prefs.bg_secs, 3.0..=120.0).suffix(t(" วินาที")));
            });
        }

        theme::section(ui, t("หน้าจอ"));
        ui.checkbox(&mut self.prefs.show_clock, t("แสดงนาฬิกาบนจอ"));
        ui.checkbox(&mut self.prefs.show_welcome, t("แสดงข้อความบนหน้าจอรอเพลง"));
        ui.checkbox(&mut self.prefs.show_info, t("แสดงข้อมูลเพลงมุมซ้ายบนตอนเริ่มเพลง"));
        // also the length of the title card in the middle, so it stays when the top-left info is off
        ui.horizontal(|ui| {
            ui.label(t("เวลาที่ใช้แสดงข้อมูลเพลง"));
            ui.add(egui::Slider::new(&mut self.prefs.info_secs, 3.0..=60.0).integer().suffix(t(" วินาที")));
        });
        ui.checkbox(&mut self.prefs.show_progress, t("แสดงแถบความคืบหน้าด้านล่าง (Ctrl+B)"));
        ui.checkbox(&mut self.prefs.show_vu, t("แสดง VU meter บนจอ"));
        if self.prefs.show_vu {
            ui.horizontal(|ui| {
                ui.label(t("ค้างค่าสูงสุด"));
                ui.add(egui::Slider::new(&mut self.prefs.vu_hold, 0.0..=5.0).suffix(t(" วินาที")));
            });
        }
    }

    fn page_playback(&mut self, ui: &mut egui::Ui) {
        ui.checkbox(&mut self.prefs.auto_next, t("เล่นเพลงถัดไปในคิวอัตโนมัติ"));
        theme::help(ui, t("หากปิดตัวเลือกนี้ โปรแกรมจะหยุดเมื่อจบแต่ละเพลง กด F5 เพื่อเล่นเพลงถัดไป"));
        ui.checkbox(&mut self.prefs.keep_played, t("เก็บเพลงที่เล่นแล้วไว้ในคิว"));
        theme::help(ui, t("เพลงที่เล่นแล้วจะแสดงเป็นสีจางเหนือรายการคิว เลือกเพลงแล้วกด Enter เพื่อเล่นซ้ำ"));
        ui.add_space(6.0);
        egui::Grid::new("playback").num_columns(2).spacing([20.0, 10.0]).show(ui, |ui| {
            if !ANDROID {
                row(ui, t("ซ่อนช่องค้นหาและคิวหลัง"), |ui| {
                    ui.add(egui::Slider::new(&mut self.prefs.overlay_secs, 2.0..=15.0).suffix(t(" วินาที")));
                });
            }
            row(ui, t("ความเร็วของเมดเลย์"), |ui| {
                ui.add(egui::Slider::new(&mut self.prefs.medley_bpm, 60.0..=200.0).suffix(" BPM"));
            });
        });
        theme::help(ui, t("ในโหมดเมดเลย์ (F4) ทุกเพลงจะเล่นที่ความเร็วนี้ และเล่นต่อกันเฉพาะช่วงที่ตัดไว้"));

        theme::section(ui, t("เลือกโปรไฟล์อัตโนมัติตามแนวเพลง"));
        self.genre_profiles_ui(ui);
    }

    fn page_backup(&mut self, ui: &mut egui::Ui) {
        let now = 0.0; // the file dialogs take longer than a toast stays: its clock starts at the next frame
        let dirty = self.settings_dirty();
        self.packages_section(ui, dirty);
        ui.add_space(8.0);
        theme::section(ui, t("ไฟล์ตั้งค่า"));
        theme::help(ui, t("บันทึกการตั้งค่าเป็นไฟล์เพื่อสำรองไว้หรือย้ายไปเครื่องอื่น เลือกเฉพาะส่วนที่ต้องการได้"));
        theme::help(ui, t("ตำแหน่งไฟล์ (โฟลเดอร์เพลง ซาวด์ฟ้อนท์ รูปพื้นหลัง) ใช้ตามเดิม ถ้าเครื่องใหม่เก็บไว้ที่อื่นต้องเลือกใหม่"));
        ui.add_space(8.0);
        theme::section(ui, t("ส่งออก"));
        if self.settings_dirty() {
            theme::badge(ui, t("จะส่งออกเฉพาะค่าที่บันทึกแล้ว"), theme::GOLD);
        }
        pick_parts(ui, &library::ALL_PARTS, &mut self.export_parts);
        if ui.add_enabled(self.export_parts.contains(&true), egui::Button::new(t("ส่งออกส่วนที่เลือก…"))).clicked()
            && let Some(mut f) = rfd::FileDialog::new().add_filter("JSON", &["json"]).set_file_name("ultra-karaoke-settings.json").save_file()
        {
            if f.extension().is_none() {
                f.set_extension("json");
            }
            Prefs::load(&self.db).save(&self.db); // settings never saved so far are exported as they are now: the defaults
            let res = library::export_settings(&self.db, &self.export_parts).map_err(|e| e.to_string()).and_then(|j| std::fs::write(&f, j).map_err(|e| e.to_string()));
            match res {
                Ok(()) => self.toast(now, t("ส่งออกการตั้งค่าแล้ว")),
                Err(e) => self.toast(now, format!("{}: {e}", t("ส่งออกไม่สำเร็จ"))),
            }
        }
        ui.add_space(8.0);
        theme::section(ui, t("นำเข้า"));
        let mut opened = false;
        if ui.button(t("เลือกไฟล์ตั้งค่า…")).clicked()
            && let Some(f) = rfd::FileDialog::new().add_filter("JSON", &["json"]).pick_file()
        {
            self.import_file = None;
            match std::fs::read_to_string(&f).map_err(|e| e.to_string()).and_then(|j| library::parts_in(&j).map(|p| (j, p))) {
                Ok((_, p)) if !p.contains(&true) => self.toast(now, t("ไฟล์นี้ไม่มีการตั้งค่า")),
                Ok((j, p)) => {
                    self.import_file = Some((f, j, p, p));
                    opened = true;
                }
                Err(e) => self.toast(now, format!("{}: {e}", t("นำเข้าไม่สำเร็จ"))),
            }
        }
        let Some((file, json, has, chosen)) = &mut self.import_file else { return };
        ui.label(RichText::new(theme::file_name(&file.to_string_lossy())).strong());
        pick_parts(ui, has, chosen);
        theme::help(ui, t("ส่วนที่เลือกจะแทนที่ค่าปัจจุบันทันที ส่วนอื่นคงเดิม ค่าที่แก้ไว้แต่ยังไม่บันทึกจะหายไป"));
        let (mut go, mut cancel) = (false, false);
        let row = ui.horizontal(|ui| {
            go = ui.add_enabled(chosen.contains(&true), egui::Button::new(t("นำเข้าส่วนที่เลือก"))).clicked();
            cancel = ui.button(t("ยกเลิก")).clicked();
        });
        if opened {
            row.response.scroll_to_me(None); // it opens below the edge of a small screen
        }
        if go {
            match library::import_settings(&mut self.db, json, chosen) {
                Ok(missing) => {
                    self.reload_settings();
                    let done = t("นำเข้าการตั้งค่าแล้ว");
                    self.toast(now, if missing.is_empty() { done.into() } else { format!("{done}  {}: {}", t("ไม่พบซาวด์ฟ้อนท์"), missing.join(", ")) });
                }
                Err(e) => self.toast(now, format!("{}: {e}", t("นำเข้าไม่สำเร็จ"))),
            }
        }
        if go || cancel {
            self.import_file = None;
        }
    }

    /// Re-read everything from the database (after an import); restarting audio also reconnects MIDI in.
    pub(super) fn reload_settings(&mut self) {
        self.prefs = Prefs::load(&self.db);
        self.refresh_search();
        crate::i18n::set_english(self.prefs.english);
        self.tex.clear();
        self.load_vst_list();
        for (k, field) in [("song_dirs", &mut self.dirs), ("soundfont", &mut self.sf_path)] {
            let v = library::get_setting(&self.db, k);
            if !v.is_empty() {
                *field = v;
            }
        }
        self.set_dirs(self.dirs_vec());
        self.settings_saved = Some((self.prefs.clone(), self.sf_path.clone(), self.vst.plugins.clone()));
        self.settings_rev = library::get_setting(&self.db, "settings_rev");
        self.restart_audio();
    }

    fn page_shortcuts(&mut self, ui: &mut egui::Ui) {
        egui::Grid::new("keys").num_columns(2).striped(true).spacing([24.0, 8.0]).show(ui, |ui| {
            for (k, what) in SHORTCUTS {
                ui.label(RichText::new(t(k)).strong().color(theme::GOLD));
                ui.label(t(what));
                ui.end_row();
            }
        });
    }

    /// Close the settings window; with unsaved changes ask first.
    pub(super) fn close_settings(&mut self) {
        if self.settings_dirty() {
            self.settings_ask = true;
        } else {
            self.show_settings = false;
            self.settings_saved = None;
            self.matching.take_if(|m| !m.live);
        }
    }

    fn settings_dirty(&self) -> bool {
        self.settings_saved.as_ref().is_some_and(|(p, sf, vst)| *p != self.prefs || *sf != self.sf_path || *vst != self.vst.plugins)
    }

    /// Write the draft to the database and apply it to the audio engine, once.
    fn save_settings(&mut self, now: f64) {
        let Some((old, old_sf, _)) = self.settings_saved.take() else { return };
        let p = self.prefs.clone();
        library::set_setting(&self.db, "soundfont", &self.sf_path);
        self.prefs.save(&self.db);
        self.trim_cache();
        if p.search_order != old.search_order || p.yt_enabled != old.yt_enabled {
            self.refresh_search();
        }
        self.save_vst_list();
        if p.audio_device != old.audio_device || p.latency_ms != old.latency_ms || self.player.is_none() {
            self.restart_audio(); // rebuilds everything from the saved prefs
        } else {
            let dev = p.audio_device.clone();
            if self.sf_path != old_sf || p.engine.extra_soundfonts != old.engine.extra_soundfonts {
                self.apply_sound(Action::ReloadSoundFonts, p.engine.clone(), dev, now);
            } else if p.engine.midi_out != old.engine.midi_out {
                self.apply_sound(Action::MidiOuts, p.engine.clone(), dev, now);
            } else if p.engine != old.engine {
                self.apply_sound(Action::Tweak, p.engine.clone(), dev, now);
            }
            if p.midi_in != old.midi_in {
                self.reconnect_midi_in();
            }
        }
        if let Some(pl) = &self.player {
            pl.lock().unwrap().locks = self.prefs.locks;
        }
        self.settings_saved = Some((self.prefs.clone(), self.sf_path.clone(), self.vst.plugins.clone()));
        self.toast(now, t("บันทึกการตั้งค่าแล้ว"));
    }

    /// Throw the draft away: back to the last saved settings.
    fn discard_settings(&mut self) {
        if let Some((p, sf, vst)) = self.settings_saved.clone() {
            if p.style != self.prefs.style || p.lyric_scale != self.prefs.lyric_scale {
                self.tex.clear();
            }
            self.prefs = p;
            self.sf_path = sf;
            self.vst.plugins = vst;
            self.vst_result = Default::default();
            crate::i18n::set_english(self.prefs.english);
        }
    }

    pub(super) fn settings_ui(&mut self, ctx: &egui::Context) {
        if !self.show_settings {
            return;
        }
        // the window edits a draft; nothing is written or applied to the engine until "บันทึก"
        if self.settings_saved.is_none() {
            self.settings_saved = Some((self.prefs.clone(), self.sf_path.clone(), self.vst.plugins.clone()));
        }
        let now = ctx.input(|i| i.time);
        let mut open = true;
        let before = self.prefs.clone();
        let mut sound = None;
        let mut groups = None;
        let dirty = self.settings_dirty();
        let (mut save, mut cancel) = (false, false);
        let window = egui::Window::new(t("ตั้งค่า (F12)"))
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .fixed_size({
                // use the stage's room (up to 1200×860) instead of a fixed small box
                let r = ctx.content_rect();
                [(r.width() - 80.0).clamp(860.0, 1200.0), (r.height() - 80.0).clamp(560.0, 860.0)]
            })
            .pivot(egui::Align2::CENTER_CENTER)
            .default_pos(ctx.content_rect().center());
        theme::full(ctx, window)
            .show(ctx, |ui| {
                // save bar at the bottom, the pages fill the rest
                // (on Android only once there is something to save: the pages need the room)
                if dirty || !ANDROID {
                    egui::Panel::bottom("settings-save").frame(egui::Frame::new().inner_margin(egui::Margin { top: 10, ..Default::default() })).show(ui, |ui| {
                        ui.horizontal(|ui| {
                            if dirty {
                                theme::badge(ui, t("มีการเปลี่ยนแปลงที่ยังไม่บันทึก"), theme::GOLD);
                            } else {
                                theme::help(ui, t("บันทึกแล้วทั้งหมด"));
                            }
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                let b = egui::Button::new(RichText::new(t("บันทึก")).color(Color32::WHITE).strong()).fill(if dirty { theme::ACCENT } else { theme::NAVY_3 });
                                save = ui.add_enabled(dirty, b).clicked();
                                cancel = ui.add_enabled(dirty, egui::Button::new(t("ยกเลิก"))).on_hover_text(t("กลับไปใช้ค่าที่บันทึกไว้ล่าสุด")).clicked();
                            });
                        });
                    });
                }
                ui.horizontal_top(|ui| {
                    ui.vertical(|ui| {
                        ui.set_width(180.0);
                        ui.spacing_mut().item_spacing.y = 4.0;
                        egui::ScrollArea::vertical().id_salt("settings-tabs").auto_shrink([false, true]).show(ui, |ui| {
                            for (i, name) in TABS.iter().enumerate() {
                                if cfg!(target_os = "android") && matches!(i, 4 | 12) {
                                    continue; // no VST plugins and no function keys there
                                }
                                let sel = self.settings_tab == i;
                                let text = RichText::new(t(name)).size(17.0).color(if sel { Color32::WHITE } else { theme::MUTED });
                                if ui.add_sized([180.0, theme::row_h(36.0)], egui::Button::selectable(sel, text)).clicked() {
                                    self.settings_tab = i;
                                }
                            }
                        });
                    });
                    ui.separator();
                    ui.vertical(|ui| {
                        if !touch() {
                            ui.label(RichText::new(t(TABS[self.settings_tab])).size(24.0).strong());
                            ui.add_space(4.0);
                        }
                        // these scroll their table, so that its buttons stay in view
                        match self.settings_tab {
                            2 => return self.page_soundfonts(ui),
                            4 => return self.page_vst(ui),
                            9 => {
                                // much above its table: in a small window the page scrolls too, to leave the table some rows
                                let h = ui.available_height().max(620.0);
                                egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                                    ui.set_max_height(h);
                                    self.page_search(ui);
                                });
                                return;
                            }
                            _ => {}
                        }
                        egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| match self.settings_tab {
                            0 => self.page_general(ui),
                            1 => self.page_library(ui),
                            3 => sound = Some(self.page_sound(ui)),
                            5 => groups = self.page_profiles(ui),
                            6 => self.page_lyrics(ui),
                            7 => self.page_display(ui),
                            8 => self.page_playback(ui),
                            10 => self.page_backup(ui),
                            11 => self.page_remote(ui),
                            _ => self.page_shortcuts(ui),
                        });
                    });
                });
            });
        if let Some(cfg) = groups {
            self.prefs.engine = cfg;
        }
        if let Some((action, cfg, dev)) = sound {
            if action == Action::Rescan {
                self.apply_sound(action, cfg, dev, now); // only refreshes the device lists
            } else {
                self.prefs.engine = cfg;
                self.prefs.audio_device = dev;
            }
        }
        if self.prefs != before {
            if self.prefs.style != before.style || self.prefs.lyric_scale != before.lyric_scale {
                self.tex.clear();
            }
            crate::i18n::set_english(self.prefs.english);
        }
        if save {
            self.save_settings(now);
        }
        if cancel {
            self.discard_settings();
        }
        if !open {
            self.close_settings();
        }
        if self.settings_ask {
            let mut choice = None;
            egui::Modal::new(egui::Id::unique("settings-unsaved")).show(ctx, |ui| {
                ui.set_width(380.0);
                ui.label(RichText::new(t("บันทึกการเปลี่ยนแปลงหรือไม่")).size(18.0).strong());
                theme::help(ui, t("การตั้งค่าที่แก้ไขไว้ยังไม่ได้บันทึก"));
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if ui.add(egui::Button::new(RichText::new(t("บันทึก")).color(Color32::WHITE).strong()).fill(theme::ACCENT)).clicked() {
                        choice = Some(0);
                    }
                    if ui.button(t("ไม่บันทึก")).clicked() {
                        choice = Some(1);
                    }
                    if ui.button(t("ยกเลิก")).clicked() || ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                        choice = Some(2);
                    }
                });
            });
            match choice {
                Some(0) => self.save_settings(now),
                Some(1) => self.discard_settings(),
                _ => {}
            }
            if let Some(c) = choice {
                self.settings_ask = false;
                if c < 2 {
                    self.show_settings = false;
                    self.settings_saved = None;
                    self.matching.take_if(|m| !m.live);
                }
            }
        }
    }
}
