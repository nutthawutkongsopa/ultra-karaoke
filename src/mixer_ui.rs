//! Channel mixer, instrument-family mixer and LED meters (HandyKaraoke round 2).

use crate::gm;
use crate::i18n::t;
use crate::player::{Player, Strip};
use egui::{Color32, Pos2, Rect, Sense, Vec2};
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

fn short(name: &str) -> String {
    name.chars().take(9).collect()
}

fn patch_name(ch: u8, p: u8) -> String {
    if ch == 9 {
        gm::DRUM_KITS.iter().find(|k| k.0 == p).map_or(format!("Kit {p}"), |k| k.1.to_string())
    } else {
        gm::PROGRAMS[p as usize % 128].to_string()
    }
}

/// Patch picker: `None` = follow the song.
pub fn patch_combo(ui: &mut egui::Ui, id: impl std::hash::Hash + std::fmt::Debug, ch: u8, value: &mut Option<u8>, shown: u8, width: f32) {
    let text = if value.is_some() { short(&patch_name(ch, shown)) } else { format!("·{}", short(&patch_name(ch, shown))) };
    egui::ComboBox::from_id_salt(id)
        .width(width)
        .wrap_mode(egui::TextWrapMode::Truncate)
        .selected_text(text)
        .height(360.0)
        .show_ui(ui, |ui| {
        ui.selectable_value(value, None, t("ตามเพลง"));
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
    .on_hover_text(patch_name(ch, shown));
}

fn fx_slider(ui: &mut egui::Ui, label: &str, value: &mut Option<u8>, song: u8) {
    let mut v = value.unwrap_or(song);
    ui.horizontal(|ui| {
        ui.small(label);
        ui.spacing_mut().slider_width = 38.0;
        if ui.add(egui::Slider::new(&mut v, 0..=127).show_value(false)).changed() {
            *value = Some(v);
        }
    });
}

/// 16-strip channel mixer. Edits are pushed to the synth immediately.
pub fn channel_window(ctx: &egui::Context, player: &Arc<Mutex<Player>>, open: &mut bool) {
    let (mut strips, levels, progs, fx) = {
        let p = player.lock().unwrap();
        (p.strips, p.levels, (0..16).map(|c| p.program(c)).collect::<Vec<_>>(), (0..16).map(|c| p.song_fx(c)).collect::<Vec<_>>())
    };
    let before = strips;
    egui::Window::new(t("มิกเซอร์ช่องสัญญาณ (F2)"))
        .open(open)
        .resizable(false)
        .default_pos(Pos2::new(20.0, 160.0))
        .show(ctx, |ui| {
            ui.horizontal(|ui| {
                for ch in 0..16u8 {
                    let s = &mut strips[ch as usize];
                    ui.vertical(|ui| {
                        ui.set_width(66.0);
                        ui.label(egui::RichText::new(if ch == 9 { format!("10 {}", t("กลอง")) } else { (ch + 1).to_string() }).strong());
                        patch_combo(ui, ("ch", ch), ch, &mut s.program, progs[ch as usize], 60.0);
                        ui.horizontal(|ui| {
                            let (r, _) = ui.allocate_exact_size(Vec2::new(12.0, 120.0), Sense::hover());
                            led(ui.painter(), r, levels[ch as usize], None, true);
                            ui.spacing_mut().slider_width = 120.0;
                            ui.add(egui::Slider::new(&mut s.vol, 0.0..=1.5).vertical().show_value(false));
                        });
                        ui.label(format!("{:.0}%", s.vol * 100.0));
                        ui.horizontal(|ui| {
                            ui.toggle_value(&mut s.mute, "M");
                            ui.toggle_value(&mut s.solo, "S");
                        });
                        let f = fx[ch as usize];
                        fx_slider(ui, "P", &mut s.pan, f[0]);
                        fx_slider(ui, "R", &mut s.reverb, f[1]);
                        fx_slider(ui, "C", &mut s.chorus, f[2]);
                        if ui.small_button("↺").on_hover_text(t("คืนค่าตามเพลง")).clicked() {
                            *s = Strip::default();
                        }
                    });
                }
            });
        });
    if strips != before {
        let mut p = player.lock().unwrap();
        p.strips = strips;
        p.apply_all(); // mute/solo on one strip changes the others too
    }
}

/// Instrument-family mixer ("Handy Synth Mixer"). Returns true when a gain changed.
pub fn group_window(ctx: &egui::Context, player: &Arc<Mutex<Player>>, groups: &mut [f32; 17], open: &mut bool) -> bool {
    let mut level = [0f32; 17];
    {
        let p = player.lock().unwrap();
        for ch in 0..16u8 {
            let g = gm::group_of(ch, p.program(ch));
            level[g] = level[g].max(p.levels[ch as usize]);
        }
    }
    let before = *groups;
    egui::Window::new(t("มิกเซอร์กลุ่มเครื่องดนตรี (F2)"))
        .open(open)
        .resizable(false)
        .default_pos(Pos2::new(20.0, 160.0))
        .show(ctx, |ui| {
            ui.horizontal(|ui| {
                for (i, name) in gm::GROUPS.iter().enumerate() {
                    ui.vertical(|ui| {
                        ui.set_width(58.0);
                        ui.small(*name);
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
            if ui.button(t("รีเซ็ต")).clicked() {
                *groups = [1.0; 17];
            }
        });
    if *groups != before {
        let mut p = player.lock().unwrap();
        p.groups = *groups;
        p.apply_all();
        return true;
    }
    false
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
