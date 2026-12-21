//! Mixer window (F2): channel strips, instrument-family gains and patch locks, as tabs.

use crate::gm;
use crate::i18n::t;
use crate::player::{Locks, Player, Strip};
use crate::theme;
use egui::{Color32, Pos2, Rect, RichText, Sense, Vec2};
use std::sync::{Arc, Mutex};

const SEGMENTS: usize = 16;

/// 0..1 amplitude → 0..1 meter position on a -48..0 dB scale.
pub fn meter_pos(level: f32) -> f32 {
    if level <= 0.0 { 0.0 } else { ((20.0 * level.log10() + 48.0) / 48.0).clamp(0.0, 1.0) }
}

/// LED bar (green → yellow → red) with an optional peak-hold marker; vertical fills upwards.
pub fn led(painter: &egui::Painter, r: Rect, level: f32, hold: Option<f32>, vertical: bool) {
    let n = SEGMENTS;
    let lit = (meter_pos(level) * n as f32).round() as usize;
    let held = hold.map(|h| ((meter_pos(h) * n as f32).round() as usize).clamp(1, n) - 1);
    let gap = 2.0;
    for i in 0..n {
        let f = i as f32 / n as f32;
        let on = if f > 0.85 { Color32::from_rgb(255, 60, 50) } else if f > 0.65 { Color32::from_rgb(255, 205, 60) } else { Color32::from_rgb(60, 220, 110) };
        let c = if i < lit || held == Some(i) { on } else { on.gamma_multiply(0.15) };
        let seg = if vertical {
            let h = (r.height() - gap * (n - 1) as f32) / n as f32;
            let y = r.bottom() - (i as f32 + 1.0) * h - i as f32 * gap;
            Rect::from_min_size(Pos2::new(r.left(), y), Vec2::new(r.width(), h))
        } else {
            let w = (r.width() - gap * (n - 1) as f32) / n as f32;
            Rect::from_min_size(Pos2::new(r.left() + i as f32 * (w + gap), r.top()), Vec2::new(w, r.height()))
        };
        painter.rect_filled(seg, 1.0, c);
    }
}

pub fn patch_name(ch: u8, p: u8) -> String {
    if ch == 9 {
        gm::DRUM_KITS.iter().find(|k| k.0 == p).map_or(format!("Kit {p}"), |k| k.1.to_string())
    } else {
        gm::PROGRAMS[p as usize % 128].to_string()
    }
}

/// Patch picker. `None` = follow the song; `none_label` names that choice.
pub fn patch_combo(ui: &mut egui::Ui, id: impl std::hash::Hash + std::fmt::Debug, ch: u8, value: &mut Option<u8>, none_label: &str, width: f32) {
    let text = value.map_or_else(|| none_label.to_string(), |p| patch_name(ch, p));
    egui::ComboBox::from_id_salt(id)
        .width(width)
        .wrap_mode(egui::TextWrapMode::Truncate)
        .selected_text(text.clone())
        .height(360.0)
        .show_ui(ui, |ui| {
            ui.selectable_value(value, None, none_label);
            if ch == 9 {
                for (p, n) in gm::DRUM_KITS {
                    ui.selectable_value(value, Some(p), format!("{p} {n}"));
                }
            } else {
                for (p, n) in gm::PROGRAMS.iter().enumerate() {
                    ui.selectable_value(value, Some(p as u8), format!("{p} {n}"));
                }
            }
        })
        .response
        .on_hover_text(text);
}

fn knob(ui: &mut egui::Ui, label: &str, value: &mut Option<u8>, song: u8, tip: &str) {
    let mut v = value.unwrap_or(song);
    ui.horizontal(|ui| {
        ui.label(RichText::new(label).size(12.5).color(theme::MUTED));
        ui.spacing_mut().slider_width = 40.0;
        let r = ui.add(egui::Slider::new(&mut v, 0..=127).show_value(false)).on_hover_text(format!("{tip}: {v}"));
        if r.changed() {
            *value = Some(v);
        }
    });
}

fn channels(ui: &mut egui::Ui, player: &Arc<Mutex<Player>>) {
    let (mut strips, levels, progs, fx, used) = {
        let p = player.lock().unwrap();
        (p.strips, p.levels, (0..16).map(|c| p.program(c)).collect::<Vec<_>>(), (0..16).map(|c| p.song_fx(c)).collect::<Vec<_>>(), p.used)
    };
    let before = strips;
    theme::help(ui, t("ช่องที่เพลงนี้ไม่ได้ใช้จะจางลง ชี้เมาส์ที่ชื่อเพื่อดูเครื่องดนตรีเต็ม"));
    egui::ScrollArea::horizontal().show(ui, |ui| {
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            for ch in 0..16u8 {
                let c = ch as usize;
                let active = used & (1 << ch) != 0;
                let s = &mut strips[c];
                egui::Frame::new()
                    .fill(if active { theme::NAVY_2 } else { Color32::TRANSPARENT })
                    .stroke(egui::Stroke::new(1.0, if active { theme::LINE } else { theme::NAVY_3 }))
                    .corner_radius(8)
                    .inner_margin(6)
                    .show(ui, |ui| ui.vertical(|ui| {
                        ui.set_width(84.0);
                        if !active {
                            ui.multiply_opacity(0.45);
                        }
                        let title = if ch == 9 { format!("10 · {}", t("กลอง")) } else { format!("{}", ch + 1) };
                        ui.label(RichText::new(title).strong());
                        let family = if ch == 9 { t("กลอง").to_string() } else { gm::GROUPS[(progs[c] / 8) as usize].to_string() };
                        ui.label(RichText::new(family).color(theme::GOLD).size(13.0)).on_hover_text(patch_name(ch, progs[c]));
                        patch_combo(ui, ("ch", ch), ch, &mut s.program, t("ตามเพลง"), 72.0);
                        ui.horizontal(|ui| {
                            let (r, _) = ui.allocate_exact_size(Vec2::new(12.0, 120.0), Sense::hover());
                            led(ui.painter(), r, levels[c], None, true);
                            ui.spacing_mut().slider_width = 120.0;
                            ui.add(egui::Slider::new(&mut s.vol, 0.0..=1.5).vertical().show_value(false)).on_hover_text(t("ระดับเสียงของช่อง"));
                        });
                        ui.label(format!("{:.0}%", s.vol * 100.0));
                        ui.horizontal(|ui| {
                            ui.spacing_mut().button_padding.x = 6.0;
                            ui.toggle_value(&mut s.mute, t("ปิด")).on_hover_text(t("ปิดเสียงช่องนี้"));
                            ui.toggle_value(&mut s.solo, t("เดี่ยว")).on_hover_text(t("ฟังเฉพาะช่องนี้"));
                        });
                        let f = fx[c];
                        knob(ui, t("ซ้าย-ขวา"), &mut s.pan, f[0], "Pan");
                        knob(ui, t("ก้อง"), &mut s.reverb, f[1], "Reverb");
                        knob(ui, t("ประสาน"), &mut s.chorus, f[2], "Chorus");
                        if ui.small_button(t("คืนค่า")).on_hover_text(t("คืนค่าตามเพลง")).clicked() {
                            *s = Strip::default();
                        }
                    }));
            }
        });
    });
    if strips != before {
        let mut p = player.lock().unwrap();
        p.strips = strips;
        p.apply_all(); // mute/solo on one strip changes the others too
    }
}

fn groups_tab(ui: &mut egui::Ui, player: &Arc<Mutex<Player>>, groups: &mut [f32; 17]) {
    let mut level = [0f32; 17];
    {
        let p = player.lock().unwrap();
        for ch in 0..16u8 {
            let g = gm::group_of(ch, p.program(ch));
            level[g] = level[g].max(p.levels[ch as usize]);
        }
    }
    theme::help(ui, t("ปรับความดังตามชนิดเครื่องดนตรี ใช้กับทุกเพลงและจำค่าไว้"));
    egui::ScrollArea::horizontal().show(ui, |ui| {
        ui.horizontal_top(|ui| {
            for (i, name) in gm::GROUPS.iter().enumerate() {
                ui.vertical(|ui| {
                    ui.set_width(66.0);
                    ui.label(RichText::new(*name).size(13.0));
                    ui.horizontal(|ui| {
                        let (r, _) = ui.allocate_exact_size(Vec2::new(12.0, 140.0), Sense::hover());
                        led(ui.painter(), r, level[i], None, true);
                        ui.spacing_mut().slider_width = 140.0;
                        ui.add(egui::Slider::new(&mut groups[i], 0.0..=2.0).vertical().show_value(false));
                    });
                    ui.label(format!("{:.0}%", groups[i] * 100.0));
                });
            }
        });
    });
    if ui.button(t("ตั้งทุกกลุ่มเป็น 100%")).clicked() {
        *groups = [1.0; 17];
    }
}

fn locks_tab(ui: &mut egui::Ui, locks: &mut Locks) {
    theme::help(ui, t("บังคับใช้เสียงที่เลือกทุกเพลง ไม่ว่าไฟล์เพลงจะตั้งเครื่องดนตรีอะไรไว้"));
    egui::Grid::new("locks").num_columns(2).spacing([18.0, 10.0]).show(ui, |ui| {
        for (label, ch, lock) in [
            (t("เสียงเบส"), 1u8, &mut locks.bass),
            (t("ชุดกลอง"), 9u8, &mut locks.drums),
            (t("เสียงทำนอง (ช่องร้องนำ)"), 0u8, &mut locks.melody),
        ] {
            ui.label(label);
            patch_combo(ui, ("lock", ch), ch, lock, t("ไม่ล็อก (ตามเพลง)"), 260.0);
            ui.end_row();
        }
    });
}

/// F2. `tab`: 0 channels, 1 families, 2 locks. Returns (families changed, locks changed).
pub fn window(ctx: &egui::Context, player: &Arc<Mutex<Player>>, groups: &mut [f32; 17], locks: &mut Locks, tab: &mut u8, open: &mut bool) -> (bool, bool) {
    let (g0, l0) = (*groups, *locks);
    egui::Window::new(t("มิกเซอร์ (F2)"))
        .open(open)
        .collapsible(false)
        .default_width(1000.0)
        .pivot(egui::Align2::CENTER_TOP)
        .default_pos(Pos2::new(ctx.content_rect().center().x, 150.0))
        .show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.selectable_value(tab, 0, t("16 ช่อง"));
                ui.selectable_value(tab, 1, t("กลุ่มเครื่องดนตรี"));
                ui.selectable_value(tab, 2, t("ล็อกเสียง"));
            });
            ui.separator();
            match tab {
                0 => channels(ui, player),
                1 => groups_tab(ui, player, groups),
                _ => locks_tab(ui, locks),
            }
        });
    let (gc, lc) = (*groups != g0, *locks != l0);
    if gc || lc {
        let mut p = player.lock().unwrap();
        p.groups = *groups;
        p.locks = *locks;
        p.apply_all();
    }
    (gc, lc)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn meter_scale() {
        assert_eq!(meter_pos(0.0), 0.0);
        assert_eq!(meter_pos(1.0), 1.0);
        assert!((meter_pos(0.5) - (1.0 - 6.0206 / 48.0)).abs() < 1e-3);
        assert_eq!(meter_pos(1e-6), 0.0);
    }
}
