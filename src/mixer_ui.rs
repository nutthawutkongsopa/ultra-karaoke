//! Mixer window (F2): channel strips, instrument-family gains and patch locks, as tabs.

use crate::gm;
use crate::i18n::t;
use crate::engine::{DEFAULT_PROFILE, EngineCfg, Patch};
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

/// Group pictures, loaded once per file (None = missing/unreadable).
#[derive(Default)]
pub struct Icons(std::collections::HashMap<String, Option<egui::TextureHandle>>);

impl Icons {
    pub fn get(&mut self, ctx: &egui::Context, path: &str) -> Option<egui::TextureHandle> {
        if path.is_empty() {
            return None;
        }
        self.0
            .entry(path.to_string())
            .or_insert_with(|| {
                let img = match crate::icons::bytes(path) {
                    Some(b) => image::load_from_memory(b).ok()?,
                    None => image::open(path).ok()?,
                };
                let img = img.thumbnail(128, 128).to_rgba8();
                let ci = egui::ColorImage::from_rgba_unmultiplied([img.width() as usize, img.height() as usize], img.as_raw());
                Some(ctx.load_texture(format!("icon:{path}"), ci, egui::TextureOptions::LINEAR))
            })
            .clone()
    }
}

/// What a group plays, for tooltips: the first few member names.
pub fn group_tooltip(g: &crate::engine::InstGroup) -> String {
    let names: Vec<String> = g
        .members
        .iter()
        .take(6)
        .map(|&m| if g.drum { format!("{m} {}", gm::drum_note_name(m)) } else { format!("{} {}", m + 1, gm::PROGRAMS[m as usize]) })
        .collect();
    let more = g.members.len().saturating_sub(6);
    let mut s = names.join("\n");
    if more > 0 {
        s += &format!("\n+{more}");
    }
    s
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

/// Synth mixer (HandyKaraoke's "Handy Synth Mixer"): one strip per instrument type with
/// mute/solo, VU, fader and bus routing, the 11 genre SoundFont presets on top, bus strips last.
/// Synth mixer (F10). `song_profile`: profile name tied to the playing song ("" = none),
/// None when nothing plays. Returns (old, new) when a profile was renamed (new "" = deleted).
pub fn synth_tab(
    ui: &mut egui::Ui,
    player: &Arc<Mutex<Player>>,
    cfg: &mut EngineCfg,
    icons: &mut Icons,
    song_profile: Option<&mut String>,
) -> Option<(String, String)> {
    let (levels, bus_peaks) = {
        let p = player.lock().unwrap();
        (p.inst_levels.clone(), p.bus_peaks.clone())
    };
    let renamed = profiles_bar(ui, cfg, song_profile);
    let bus_names: Vec<String> = cfg.buses.iter().map(|b| b.name.clone()).collect();
    // keep strips the same height: reserve the picture slot on all of them once any has one
    let any_icon = cfg.groups.iter().any(|g| !g.icon.is_empty());
    let sf_names: Vec<String> =
        std::iter::once(t("ซาวด์ฟ้อนท์หลัก").to_string()).chain(cfg.extra_soundfonts.iter().map(|p| theme::file_name(p))).collect();
    let mut picks: Vec<(usize, Option<Patch>)> = Vec::new();
    let shown_patch: Vec<(Option<Patch>, bool)> = (0..cfg.groups.len())
        .map(|g| {
            let own = cfg.groups[g].patches.get(cfg.profile).cloned().flatten();
            let inherited = own.is_none().then(|| cfg.patch(Some(g)).cloned()).flatten();
            (own.clone().or(inherited), own.is_some())
        })
        .collect();
    let default_profile = cfg.profile == 0;
    let mut strip = |ui: &mut egui::Ui, i: usize, g: &mut crate::engine::InstGroup, level: f32| {
        let drum = g.drum;
        let tip = group_tooltip(g);
        let icon = icons.get(ui.ctx(), &g.icon);
        let st = &mut g.strip;
        egui::Frame::new()
            .fill(theme::NAVY_2)
            .stroke(egui::Stroke::new(1.0, if drum { theme::GOLD.gamma_multiply(0.35) } else { theme::LINE }))
            .corner_radius(8)
            .inner_margin(6)
            .show(ui, |ui| {
                ui.vertical(|ui| {
                    ui.set_width(74.0);
                    ui.label(RichText::new(&g.name).strong().size(13.5).color(if drum { theme::GOLD } else { theme::TEXT })).on_hover_text(&tip);
                    if let Some(tex) = &icon {
                        ui.add(egui::Image::new(tex).fit_to_exact_size(Vec2::splat(56.0))).on_hover_text(&tip);
                    } else if any_icon {
                        ui.allocate_exact_size(Vec2::splat(56.0), Sense::hover());
                    }
                    if let Some(p) = patch_menu(ui, player, &sf_names, drum, &shown_patch[i], default_profile) {
                        picks.push((i, p));
                    }
                    ui.horizontal(|ui| {
                        ui.spacing_mut().button_padding.x = 5.0;
                        ui.toggle_value(&mut st.mute, "M").on_hover_text(t("ปิดเสียง"));
                        ui.toggle_value(&mut st.solo, "S").on_hover_text(t("ฟังเฉพาะเครื่องนี้"));
                    });
                    ui.horizontal(|ui| {
                        let (r, _) = ui.allocate_exact_size(Vec2::new(12.0, 120.0), Sense::hover());
                        led(ui.painter(), r, if st.mute { 0.0 } else { level }, None, true);
                        ui.spacing_mut().slider_width = 120.0;
                        ui.add(egui::Slider::new(&mut st.gain, 0.0..=1.5).vertical().show_value(false))
                            .on_hover_text(format!("{:.0}%", st.gain * 100.0));
                    });
                    ui.label(format!("{:.0}%", st.gain * 100.0));
                    // "–" = not routed by instrument (the channel's bus applies)
                    let shown = st.bus.map_or("–".to_string(), |b| bus_names.get(b as usize).cloned().unwrap_or_default());
                    let shown = RichText::new(shown).size(12.5);
                    egui::ComboBox::from_id_salt(("ibus", i)).width(70.0).wrap_mode(egui::TextWrapMode::Truncate).selected_text(shown).show_ui(ui, |ui| {
                        ui.selectable_value(&mut st.bus, None, t("ตามช่อง"));
                        for (b, n) in bus_names.iter().enumerate() {
                            ui.selectable_value(&mut st.bus, Some(b as u8), n);
                        }
                    }).response.on_hover_text(t("ส่งเครื่องดนตรีนี้เข้าบัส"));
                });
            });
    };
    egui::ScrollArea::horizontal().show(ui, |ui| {
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 5.0;
            for (i, g) in cfg.groups.iter_mut().enumerate() {
                let lv = levels.get(i).copied().unwrap_or(0.0);
                strip(ui, i, g, lv);
            }
            ui.add_space(12.0); // a separator here would stretch to the full available height
            for (bi, bus) in cfg.buses.iter_mut().enumerate() {
                egui::Frame::new().fill(theme::NAVY_3).corner_radius(8).inner_margin(6).show(ui, |ui| {
                    ui.vertical(|ui| {
                        ui.set_width(70.0);
                        ui.label(RichText::new(&bus.name).strong().size(13.5).color(theme::ACCENT));
                        ui.add_space(if any_icon { 94.0 } else { 30.0 });
                        ui.horizontal(|ui| {
                            let (r, _) = ui.allocate_exact_size(Vec2::new(12.0, 120.0), Sense::hover());
                            led(ui.painter(), r, bus_peaks.get(bi).copied().unwrap_or(0.0), None, true);
                            ui.spacing_mut().slider_width = 120.0;
                            ui.add(egui::Slider::new(&mut bus.gain, 0.0..=2.0).vertical().show_value(false));
                        });
                        ui.label(format!("{:.0}%", bus.gain * 100.0));
                    });
                });
            }
        });
    });
    for (g, p) in picks {
        cfg.set_patch(g, p);
    }
    ui.horizontal(|ui| {
        if ui.button(t("ตั้งทุกเครื่องเป็น 100%")).clicked() {
            for g in &mut cfg.groups {
                g.strip = crate::engine::InstStrip { bus: g.strip.bus, ..Default::default() };
            }
        }
        theme::help(ui, t("เพิ่มบัสและใส่เอฟเฟกต์ให้บัสได้ที่ เอฟเฟกต์ (F3)  ·  จัดกลุ่มและใส่รูปได้ที่ ตั้งค่า › กลุ่มเครื่องดนตรี"));
    });
    renamed
}

/// Profile tabs, add / rename / delete, and tying the playing song to a profile.
fn profiles_bar(ui: &mut egui::Ui, cfg: &mut EngineCfg, song_profile: Option<&mut String>) -> Option<(String, String)> {
    let mut renamed = None;
    ui.horizontal_wrapped(|ui| {
        ui.label(t("โปรไฟล์"));
        for i in 0..cfg.profiles.len() {
            let name = if i == 0 { t(DEFAULT_PROFILE).to_string() } else { cfg.profiles[i].clone() };
            if ui.selectable_label(cfg.profile == i, name).clicked() {
                cfg.profile = i;
            }
        }
        if ui.button(t("+ เพิ่มโปรไฟล์")).clicked() {
            let name = (cfg.profiles.len()..).map(|n| format!("{} {n}", t("โปรไฟล์"))).find(|n| !cfg.profiles.contains(n)).unwrap_or_default();
            cfg.add_profile(name);
        }
    });
    let active = cfg.profile;
    if active > 0 {
        ui.horizontal(|ui| {
            ui.label(t("ชื่อ"));
            let mut name = cfg.profiles[active].clone();
            ui.add(egui::TextEdit::singleline(&mut name).desired_width(180.0));
            let name = name.trim().to_string();
            // songs are tied by name: no empty or duplicate names
            if !name.is_empty() && name != cfg.profiles[active] && !cfg.profiles.contains(&name) && name != t(DEFAULT_PROFILE) {
                renamed = Some((std::mem::replace(&mut cfg.profiles[active], name.clone()), name));
            }
            if ui.button(t("ลบโปรไฟล์")).on_hover_text(t("ดับเบิลคลิกเพื่อลบ")).double_clicked() {
                renamed = Some((cfg.profiles[active].clone(), String::new()));
                cfg.remove_profile(active);
            }
        });
    }
    if let Some(sp) = song_profile {
        ui.horizontal(|ui| {
            let current = if sp.is_empty() { t(DEFAULT_PROFILE).to_string() } else { sp.clone() };
            ui.label(format!("{} {current}", t("เพลงนี้เล่นด้วยโปรไฟล์:")));
            if cfg.profile > 0 {
                let mut tied = *sp == cfg.profiles[cfg.profile];
                if ui.checkbox(&mut tied, t("ใช้โปรไฟล์นี้กับเพลงนี้ทุกครั้ง")).changed() {
                    *sp = if tied { cfg.profiles[cfg.profile].clone() } else { String::new() };
                }
            } else if !sp.is_empty() && ui.button(t("กลับไปใช้ค่าเริ่มต้น")).clicked() {
                sp.clear();
            }
        });
    }
    theme::help(ui, t("เลือกเสียงให้แต่ละช่องจากปุ่มใต้ชื่อ ช่องที่โปรไฟล์นี้ไม่ได้ตั้งจะใช้เสียงของโปรไฟล์ค่าเริ่มต้น  ·  เพลงที่ไม่ได้ผูกโปรไฟล์จะเล่นด้วยค่าเริ่มต้น"));
    renamed
}

/// The strip's sound button: pick a SoundFont and one of its presets, or fall back.
/// `shown` = (patch in effect, set in this profile itself). Returns the pick, if any.
fn patch_menu(
    ui: &mut egui::Ui,
    player: &Arc<Mutex<Player>>,
    sf_names: &[String],
    drum: bool,
    shown: &(Option<Patch>, bool),
    default_profile: bool,
) -> Option<Option<Patch>> {
    let (patch, own) = shown;
    let label = patch.as_ref().map_or_else(|| t("ตามเพลง").to_string(), |p| p.name.clone());
    let text = RichText::new(&label).size(12.0).color(if *own { theme::ACCENT } else { theme::MUTED });
    let mut pick = None;
    ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate); // one line, whatever the preset's name
    ui.menu_button(text, |ui| {
        let none = if default_profile { t("ตามเพลง (ซาวด์ฟ้อนท์หลัก)") } else { t("ใช้ของโปรไฟล์ค่าเริ่มต้น") };
        if ui.selectable_label(!own, none).clicked() {
            pick = Some(None);
        }
        ui.separator();
        for (sf, sf_name) in sf_names.iter().enumerate() {
            ui.menu_button(sf_name, |ui| {
                let follow = Patch { sf: sf as u8, preset: None, name: sf_name.clone() };
                if ui.selectable_label(*own && patch.as_ref() == Some(&follow), t("ตามเพลง")).clicked() {
                    pick = Some(Some(follow));
                }
                ui.separator();
                let presets = player.lock().unwrap().presets(sf);
                egui::ScrollArea::vertical().max_height(420.0).show(ui, |ui| {
                    for (bank, prog, name) in presets.into_iter().filter(|p| (p.0 >= 128) == drum) {
                        let p = Patch { sf: sf as u8, preset: Some((bank, prog)), name };
                        let line = format!("{bank:03}:{prog:03}  {}", p.name);
                        if ui.selectable_label(*own && patch.as_ref() == Some(&p), line).clicked() {
                            pick = Some(Some(p));
                        }
                    }
                });
            });
        }
    })
    .response
    .on_hover_text(format!("{label}\n{}", if *own { t("ตั้งในโปรไฟล์นี้") } else { t("ตามโปรไฟล์ค่าเริ่มต้น / ตามเพลง") }));
    pick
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
        // snare lock: every GM snare hit (38/40) plays this drum note instead
        const SNARES: [(u8, &str); 5] = [(38, "Acoustic Snare"), (40, "Electric Snare"), (37, "Side Stick"), (39, "Hand Clap"), (31, "Sticks")];
        ui.label(t("เสียงสแนร์"));
        let shown = locks.snare.map_or(t("ไม่ล็อก (ตามเพลง)").to_string(), |n| SNARES.iter().find(|s| s.0 == n).map_or(format!("{n}"), |s| s.1.to_string()));
        egui::ComboBox::from_id_salt("lock-snare").width(260.0).selected_text(shown).show_ui(ui, |ui| {
            ui.selectable_value(&mut locks.snare, None, t("ไม่ล็อก (ตามเพลง)"));
            for (n, name) in SNARES {
                ui.selectable_value(&mut locks.snare, Some(n), format!("{n} {name}"));
            }
        });
        ui.end_row();
    });
}

/// F2. `tab`: 0 channels, 1 locks. Returns true when the locks changed.
pub fn window(ctx: &egui::Context, player: &Arc<Mutex<Player>>, locks: &mut Locks, tab: &mut u8, open: &mut bool) -> bool {
    let l0 = *locks;
    egui::Window::new(t("มิกเซอร์ (F2)"))
        .open(open)
        .collapsible(false)
        .resizable([true, false]) // height follows the tab's content
        .default_width(1000.0)
        .pivot(egui::Align2::CENTER_TOP)
        .default_pos(Pos2::new(ctx.content_rect().center().x, 150.0))
        .show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.selectable_value(tab, 0, t("16 ช่อง"));
                ui.selectable_value(tab, 1, t("ล็อกเสียง"));
                theme::help(ui, t("ซินธ์มิกเซอร์อยู่หน้าต่างแยก (F10)"));
            });
            ui.separator();
            match tab {
                0 => channels(ui, player),
                _ => locks_tab(ui, locks),
            }
        });
    let lc = *locks != l0;
    if lc {
        let mut p = player.lock().unwrap();
        p.locks = *locks;
        p.apply_all();
    }
    lc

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
