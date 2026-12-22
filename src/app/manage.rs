//! Song list window: find songs, fix their details, delete them.

use super::App;
use crate::i18n::t;
use crate::library::{self, Mode, Song};
use crate::theme;
use egui::{FontId, RichText};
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
}

impl App {
    pub(super) fn open_manage(&mut self) {
        self.manage = Some(Manage { rows: library::search(&self.db, "", Mode::All, LIMIT), ..Default::default() });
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
        let Some(m) = &mut self.manage else { return };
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
                let list_h = (ui.available_height() - 130.0).max(120.0);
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
                    }
                    None => m.edit = None,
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
                } else {
                    theme::help(ui, t("คลิกที่เพลงเพื่อแก้ชื่อเพลง ศิลปิน และคีย์ หรือติ๊กหลายเพลงเพื่อลบพร้อมกัน"));
                }
                ui.add_space(4.0);
                let n = m.selected.len();
                let button = egui::Button::new(RichText::new(format!("{} ({n})", t("ลบเพลงที่เลือก"))).color(theme::DANGER));
                delete = ui.add_enabled(n > 0, button).clicked();
            });

        if save && let Some((path, title, artist, key)) = m.edit.clone() {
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
            self.manage = None;
        } else if refresh {
            self.refresh_manage();
        }
    }
}
