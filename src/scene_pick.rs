//! The window to choose a moving background in, with a picture of each: the player's, and that of the video exports.

use crate::i18n::t;
use crate::scenes;
use crate::theme::{self, ANDROID};
use egui::{ColorImage, RichText, TextureHandle};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender, channel};

pub enum Picked {
    /// As `scenes` has it: one of the repository, or a file.
    Scene(String),
    /// At least one.
    Html(Vec<PathBuf>),
}

/// The window while it is open: the pictures by their checksum, asked for once each, there when they have come.
pub struct ScenePick {
    line: (Sender<(String, ColorImage)>, Receiver<(String, ColorImage)>),
    pictures: HashMap<String, Option<TextureHandle>>,
    /// The one in use has been brought into view.
    found: bool,
}

impl Default for ScenePick {
    fn default() -> Self {
        ScenePick { line: channel(), pictures: HashMap::new(), found: false }
    }
}

/// Over everything, while `open` is there; it takes that away itself. `used`: the scene used now. `many`: several HTML
/// files may be chosen.
pub fn dialog(ctx: &egui::Context, open: &mut Option<ScenePick>, used: &str, many: bool) -> Option<Picked> {
    let pick = open.as_mut()?;
    let all = scenes::all(ctx);
    for s in &all {
        if let Some(sum) = &s.picture && !pick.pictures.contains_key(sum) {
            pick.pictures.insert(sum.clone(), None);
            scenes::send_picture(ctx, &s.bg, sum, pick.line.0.clone());
        }
    }
    for (sum, img) in pick.line.1.try_iter() {
        let tex = ctx.load_texture(&sum, img, egui::TextureOptions::LINEAR);
        pick.pictures.insert(sum, Some(tex));
    }
    let room = ctx.content_rect().size();
    let mut chosen = None;
    let frame = egui::Frame::new().fill(theme::NAVY).stroke(egui::Stroke::new(1.0, theme::LINE)).corner_radius(10).inner_margin(16);
    let r = egui::Modal::new(egui::Id::unique("scenes")).frame(frame).show(ctx, |ui| {
        let width = (room.x - 64.0).min(840.0);
        ui.set_width(width);
        ui.horizontal(|ui| {
            ui.label(RichText::new(t("เลือกแอนิเมชัน")).size(18.0).strong());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| ui.hyperlink_to(t("คลังฉาก"), scenes::PAGE));
        });
        ui.add_space(8.0);
        if all.is_empty() {
            ui.horizontal(|ui| {
                if scenes::unreachable() {
                    ui.colored_label(theme::GOLD, t("โหลดรายการฉากไม่ได้ ต่ออินเทอร์เน็ตแล้วรอสักครู่ โปรแกรมจะลองใหม่เอง"));
                    ctx.request_repaint_after(std::time::Duration::from_secs(1)); // `all` tries again
                } else {
                    ui.spinner();
                    ui.weak(t("กำลังโหลดรายการฉาก…"));
                }
            });
        }
        egui::ScrollArea::vertical().max_height((room.y - 190.0).max(120.0)).auto_shrink([false, true]).show(ui, |ui| {
            let gap = 12.0;
            let columns = ((width / 250.0) as usize).max(2);
            let w = ((width - 16.0 - gap * (columns - 1) as f32) / columns as f32).floor();
            ui.spacing_mut().item_spacing = egui::vec2(gap, gap);
            for row in all.chunks(columns) {
                ui.horizontal(|ui| {
                    for s in row {
                        let picture = s.picture.as_ref().and_then(|sum| pick.pictures.get(sum)?.as_ref());
                        let hit = card(ui, w, s, picture, used == s.bg);
                        if used == s.bg && !std::mem::replace(&mut pick.found, true) {
                            hit.scroll_to_me(Some(egui::Align::Center));
                        }
                        if hit.clicked() {
                            chosen = Some(Picked::Scene(s.bg.clone()));
                        }
                    }
                });
            }
        });
        ui.add_space(8.0);
        let button = |ui: &mut egui::Ui, text, hint| {
            let b = ui.button(t(text));
            if ANDROID { b } else { b.on_hover_text(t(hint)) }.clicked()
        };
        ui.horizontal(|ui| {
            if button(ui, "เลือกไฟล์ HTML…", "หน้าเว็บแอนิเมชัน หรือวอลเปเปอร์ชนิดเว็บของ Wallpaper Engine ที่ขยับตามเสียงเพลง ต้องมี Google Chrome, Chromium หรือ Microsoft Edge ในเครื่อง") {
                let d = rfd::FileDialog::new().add_filter("HTML", &["html", "htm"]);
                let files = if many { d.pick_files() } else { d.pick_file().map(|f| vec![f]) };
                chosen = files.filter(|f| !f.is_empty()).map(Picked::Html);
            }
            if button(ui, "เลือกไฟล์ฉาก…", "ไฟล์ .ukbg ที่ทำเองหรือได้มาจากที่อื่น")
                && let Some(f) = rfd::FileDialog::new().add_filter("Ultra Karaoke", &["ukbg"]).pick_file()
            {
                chosen = Some(Picked::Scene(f.to_string_lossy().into_owned()));
            }
            if many {
                ui.weak(t("เลือก HTML ได้หลายไฟล์ จะสุ่มสลับวนจนจบเพลง"));
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| ui.button(t("ปิดหน้าต่าง")).clicked()).inner
        })
        .inner
    });
    if r.inner || r.should_close() || chosen.is_some() {
        *open = None;
    }
    chosen
}

/// A scene to choose: its picture, its name, and whether it is in use or still to be downloaded.
fn card(ui: &mut egui::Ui, width: f32, s: &scenes::Entry, picture: Option<&egui::TextureHandle>, used: bool) -> egui::Response {
    let top = (width * 9.0 / 16.0).round();
    let (rect, r) = ui.allocate_exact_size(egui::vec2(width, top + 34.0), egui::Sense::click());
    r.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, used, &s.name));
    let p = ui.painter();
    let (image, bar) = rect.split_top_bottom_at_y(rect.top() + top);
    let hot = r.hovered() || r.has_focus();
    p.rect_filled(rect, 8, if hot { theme::NAVY_3 } else { theme::NAVY_2 });
    if let Some(tex) = picture {
        egui::Image::new(tex).corner_radius(egui::CornerRadius { nw: 8, ne: 8, sw: 0, se: 0 }).paint_at(ui, image);
    }
    if s.hears {
        let text = p.layout_no_wrap(t("ขยับตามเพลง").into(), egui::FontId::proportional(11.5), theme::TEXT);
        let tag = egui::Rect::from_min_size(image.min + egui::vec2(7.0, 7.0), text.size() + egui::vec2(14.0, 4.0));
        p.rect_filled(tag, 6, egui::Color32::from_black_alpha(170));
        p.galley(tag.min + egui::vec2(7.0, 2.0), text, theme::TEXT);
    }
    let (note, color) = match s.kb {
        _ if used => (t("ใช้อยู่").to_string(), theme::GOLD),
        Some(kb) => (format!("{} {kb} KB", t("โหลด")), theme::MUTED),
        None => Default::default(),
    };
    let note = p.text(bar.right_center() - egui::vec2(10.0, 0.0), egui::Align2::RIGHT_CENTER, note, egui::FontId::proportional(12.0), color);
    p.with_clip_rect(bar.with_max_x(note.left() - 6.0).intersect(ui.clip_rect())).text(bar.left_center() + egui::vec2(10.0, 0.0), egui::Align2::LEFT_CENTER, &s.name, egui::FontId::proportional(14.0), theme::TEXT);
    let line = if used { egui::Stroke::new(2.0, theme::GOLD) } else { egui::Stroke::new(1.0, if hot { theme::ACCENT } else { theme::LINE }) };
    p.rect_stroke(rect, 8, line, egui::StrokeKind::Inside);
    if s.kb.is_some() { r.on_hover_text(t("ดาวน์โหลดแล้วใช้เลย")) } else { r }
}
