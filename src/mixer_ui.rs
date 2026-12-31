//! Mixer window (F2): channel strips, instrument-family gains and patch locks, as tabs.

use crate::gm;
use crate::i18n::t;
use crate::engine::{DEFAULT_PROFILE, EngineCfg, FxSlot, InstGroup, Patch, sf_name};
use crate::fx_ui::VstUi;
use crate::player::{Locks, Player, Strip};
use crate::theme;
use egui::{Color32, Pos2, Rect, RichText, Sense, Vec2};
use std::sync::{Arc, Mutex};

const SEGMENTS: usize = 16;

/// 0..1 amplitude → 0..1 meter position on a -48..0 dB scale.
pub fn meter_pos(level: f32) -> f32 {
    if level <= 0.0 { 0.0 } else { ((20.0 * level.log10() + 48.0) / 48.0).clamp(0.0, 1.0) }
}

/// How many of the `SEGMENTS` are lit.
pub fn lit(level: f32) -> usize {
    (meter_pos(level) * SEGMENTS as f32).round() as usize
}

/// LED bar (green → yellow → red) with an optional peak-hold marker; vertical fills upwards.
pub fn led(painter: &egui::Painter, r: Rect, level: f32, hold: Option<f32>, vertical: bool) {
    let n = SEGMENTS;
    let lit = lit(level);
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
    ui.scope(|ui| {
        // tight padding and a smaller label so "ตามเพลง" fits a mixer strip without "…"
        let narrow = width < 120.0;
        if narrow {
            ui.spacing_mut().button_padding.x = 6.0;
        }
        egui::ComboBox::from_id_salt(id)
            .width(width)
            .wrap_mode(egui::TextWrapMode::Truncate)
            .selected_text(if narrow { RichText::new(text.clone()).size(13.5) } else { RichText::new(text.clone()) })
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
    });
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

/// Inner width of a strip that is `desktop` wide for a mouse.
fn strip_w(desktop: f32) -> f32 {
    if crate::app::ANDROID { 108.0 } else { desktop }
}

/// A strip's picture and name on one line.
fn strip_head(ui: &mut egui::Ui, icon: Option<&egui::TextureHandle>, name: RichText) {
    ui.allocate_ui_with_layout(Vec2::new(ui.available_width(), 24.0), egui::Layout::left_to_right(egui::Align::Center), |ui| {
        ui.set_height(24.0);
        ui.spacing_mut().item_spacing.x = 4.0;
        if let Some(tex) = icon {
            ui.add(egui::Image::new(tex).fit_to_exact_size(Vec2::splat(24.0)));
        }
        ui.add(egui::Label::new(name).truncate());
    });
}

fn knob(ui: &mut egui::Ui, label: &str, value: &mut Option<u8>, song: u8, tip: &str) {
    let mut v = value.unwrap_or(song);
    // for a finger or a remote the slider is as wide as the strip, under its name
    let layout = if crate::app::ANDROID { egui::Layout::top_down(egui::Align::LEFT) } else { egui::Layout::left_to_right(egui::Align::Center) };
    ui.allocate_ui_with_layout(Vec2::new(ui.available_width(), ui.spacing().interact_size.y), layout, |ui| {
        ui.label(RichText::new(label).size(12.5).color(theme::MUTED));
        ui.spacing_mut().slider_width = if crate::app::ANDROID { strip_w(0.0) } else { 40.0 };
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
    if !crate::app::touch() {
        theme::help(ui, if crate::app::ANDROID { t("ช่องที่เพลงนี้ไม่ได้ใช้จะแสดงเป็นสีจาง") } else { t("ช่องที่เพลงนี้ไม่ได้ใช้จะแสดงเป็นสีจาง วางเมาส์บนชื่อกลุ่มเพื่อดูชื่อเครื่องดนตรี") });
    }
    egui::ScrollArea::new([true, crate::app::ANDROID]).show(ui, |ui| {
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
                        ui.set_width(strip_w(96.0));
                        if !active {
                            ui.multiply_opacity(0.45);
                        }
                        let title = if ch == 9 { format!("10 · {}", t("กลอง")) } else { format!("{}", ch + 1) };
                        ui.label(RichText::new(title).strong());
                        let family = if ch == 9 { t("กลอง").to_string() } else { gm::GROUPS[(progs[c] / 8) as usize].to_string() };
                        // the number of the instrument that sounds now, counted as in the list below
                        let sound = RichText::new(format!("{} {family}", progs[c])).color(theme::GOLD).size(13.0);
                        ui.add(egui::Label::new(sound).truncate().show_tooltip_when_elided(false)).on_hover_text(format!("{} {}", progs[c], patch_name(ch, progs[c])));
                        patch_combo(ui, ("ch", ch), ch, &mut s.program, t("ตามเพลง"), strip_w(96.0));
                        ui.horizontal(|ui| {
                            ui.spacing_mut().button_padding.x = 6.0;
                            theme::toggle(ui, &mut s.mute, "M").on_hover_text(t("ปิดเสียงช่องนี้"));
                            theme::toggle(ui, &mut s.solo, "S").on_hover_text(t("ฟังเฉพาะช่องนี้"));
                        });
                        ui.horizontal(|ui| {
                            let (r, _) = ui.allocate_exact_size(Vec2::new(12.0, 120.0), Sense::hover());
                            led(ui.painter(), r, levels[c], None, true);
                            ui.spacing_mut().slider_width = 120.0;
                            // the fader shows the song's own CC7 until it is moved
                            let mut v = s.vol.unwrap_or(fx[c][0]);
                            if ui.add(egui::Slider::new(&mut v, 0..=127).vertical().show_value(false)).on_hover_text(t("ระดับเสียงของช่อง")).changed() {
                                s.vol = Some(v);
                            }
                        });
                        let v = s.vol.unwrap_or(fx[c][0]);
                        // gold = set here; plain = the song's own level
                        ui.label(RichText::new(format!("{v}")).color(if s.vol.is_some() { theme::GOLD } else { theme::TEXT }))
                            .on_hover_text(if s.vol.is_some() { t("ตั้งเองในมิกเซอร์ กด คืนค่า เพื่อกลับไปใช้ระดับเสียงของเพลง") } else { t("ระดับเสียงตามเพลง") });
                        let f = fx[c];
                        knob(ui, t("ซ้าย-ขวา"), &mut s.pan, f[1], "Pan");
                        knob(ui, t("ก้อง"), &mut s.reverb, f[2], "Reverb");
                        knob(ui, t("ประสาน"), &mut s.chorus, f[3], "Chorus");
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

/// Synth mixer (F10, HandyKaraoke's "Handy Synth Mixer"): one strip per instrument group with
/// mute/solo, VU, fader and bus routing, bus strips last. `song_profile`: profile name tied to the playing song ("" = none),
/// None when nothing plays. Profiles are edited in Settings; here they are switched and their level set.
pub fn synth_tab(ui: &mut egui::Ui, player: &Arc<Mutex<Player>>, cfg: &mut EngineCfg, icons: &mut Icons, song_profile: Option<&mut String>, win: &mut SynthWin, vst: &mut VstUi) {
    let (levels, bus_peaks, peak) = {
        let p = player.lock().unwrap();
        (p.inst_levels.clone(), p.bus_peaks.clone(), p.peak)
    };
    let profile = cfg.profile;
    profile_switch(ui, cfg, song_profile, win, vst);
    if cfg.profile != profile {
        win.fx = None;
        vst.removed = None;
    }
    let mut fx_open = win.fx;
    let mut anchor = None; // the strip whose effects are shown
    let sf_paths: Vec<String> = std::iter::once(&win.main_sf).chain(&cfg.extra_soundfonts).cloned().collect();
    let fx_rows = cfg.groups.iter().map(|g| g.fx.len()).chain(cfg.buses.iter().map(|b| b.fx.len())).max().unwrap_or(0);
    let bus_names: Vec<String> = cfg.buses.iter().map(|b| b.name.clone()).collect();
    // keep strips the same height: reserve the picture slot on all of them once any has one
    let any_icon = !crate::app::touch() && cfg.groups.iter().any(|g| !g.icon.is_empty());
    let sounds: Vec<(String, bool)> = (0..cfg.groups.len()).map(|g| patch_label(cfg, g)).collect();
    let mut strip = |ui: &mut egui::Ui, i: usize, g: &mut crate::engine::InstGroup, level: f32, fx_open: &mut Option<(bool, usize)>, vst: &mut VstUi| {
        let drum = g.drum;
        let tip = format!("{}\n{}", g.name, group_tooltip(g));
        let icon = icons.get(ui.ctx(), &g.icon);
        let frame = egui::Frame::new()
            .fill(theme::NAVY_2)
            .stroke(egui::Stroke::new(1.0, if drum { theme::GOLD.gamma_multiply(0.35) } else { theme::LINE }))
            .corner_radius(8)
            .inner_margin(6)
            .show(ui, |ui| {
                ui.vertical(|ui| {
                    ui.set_width(strip_w(74.0));
                    let name = RichText::new(&g.name).strong().size(13.5).color(if drum { theme::GOLD } else { theme::TEXT });
                    if crate::app::touch() {
                        strip_head(ui, icon.as_ref(), name); // small, so that the fader is in view on a phone
                    } else {
                        ui.add(egui::Label::new(name).truncate().show_tooltip_when_elided(false)).on_hover_text(&tip); // the tip has the full name
                    }
                    if let Some(tex) = icon.as_ref().filter(|_| any_icon) {
                        ui.add(egui::Image::new(tex).fit_to_exact_size(Vec2::splat(56.0))).on_hover_text(&tip);
                    } else if any_icon {
                        ui.allocate_exact_size(Vec2::splat(56.0), Sense::hover());
                    }
                    let (sound, own) = &sounds[i];
                    let broken = g.vsti.as_ref().is_some_and(|v| crate::vst::get(v.id).is_none_or(|p| p.failing()));
                    let color = if broken { theme::DANGER } else if *own { theme::ACCENT } else { theme::MUTED };
                    ui.scope(|ui| {
                        ui.spacing_mut().button_padding.x = 6.0;
                        let button = egui::Button::new(RichText::new(sound).size(12.0).color(color)).truncate().min_size(Vec2::new(strip_w(74.0), 0.0));
                        sound_menu(ui, button, &sf_paths, g, vst).on_hover_text(format!("{sound}\n{}", t("คลิกเพื่อเลือกซาวด์ฟ้อนท์หรือ VSTi")));
                    });
                    let st = &mut g.strip;
                    ui.horizontal(|ui| {
                        ui.spacing_mut().button_padding.x = 5.0;
                        theme::toggle(ui, &mut st.mute, "M").on_hover_text(t("ปิดเสียง"));
                        theme::toggle(ui, &mut st.solo, "S").on_hover_text(t("ฟังเฉพาะเครื่องนี้"));
                    });
                    ui.horizontal(|ui| {
                        let (r, _) = ui.allocate_exact_size(Vec2::new(12.0, 120.0), Sense::hover());
                        led(ui.painter(), r, if st.mute { 0.0 } else { level }, None, true);
                        ui.spacing_mut().slider_width = 120.0;
                        ui.add(egui::Slider::new(&mut st.gain, 0.0..=1.5).vertical().show_value(false))
                            .on_hover_text(format!("{:.0}%", st.gain * 100.0));
                    });
                    ui.label(format!("{:.0}%", st.gain * 100.0));
                    // "ตามช่อง" = not routed by instrument (the channel's bus applies)
                    let shown = st.bus.map_or_else(|| t("ตามช่อง").to_string(), |b| bus_names.get(b as usize).cloned().unwrap_or_default());
                    let shown = RichText::new(shown).size(12.5);
                    ui.spacing_mut().button_padding.x = 6.0;
                    egui::ComboBox::from_id_salt(("ibus", i)).width(strip_w(70.0)).wrap_mode(egui::TextWrapMode::Truncate).selected_text(shown).show_ui(ui, |ui| {
                        ui.selectable_value(&mut st.bus, None, t("ตามช่อง"));
                        for (b, n) in bus_names.iter().enumerate() {
                            ui.selectable_value(&mut st.bus, Some(b as u8), n);
                        }
                    }).response.on_hover_text(t("ส่งเครื่องดนตรีนี้เข้าบัส"));
                    fx_list(ui, &mut g.fx, fx_rows, (false, i), fx_open, vst);
                });
            });
        if *fx_open == Some((false, i)) {
            anchor = Some(frame.response.rect);
        }
    };
    let mut bus_anchor = None;
    // instrument strips scroll; bus strips stay pinned at the right edge
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 5.0;
        let bus_w = (cfg.buses.len() + 1) as f32 * (strip_w(74.0) + 14.0 + 5.0) + 12.0;
        let (active, active_name) = (cfg.profile, profile_name(cfg, cfg.profile));
        let (groups, buses, profiles) = (&mut cfg.groups, &mut cfg.buses, &mut cfg.profiles);
        egui::ScrollArea::horizontal().max_width((ui.available_width() - bus_w).max(100.0)).show(ui, |ui| {
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 5.0;
                for (i, g) in groups.iter_mut().enumerate() {
                    let lv = levels.get(i).copied().unwrap_or(0.0);
                    strip(ui, i, g, lv, &mut fx_open, vst);
                }
            });
        });
        ui.add_space(7.0); // a separator here would stretch to the full available height
        {
            // same rows as an instrument strip so the faders line up and match in length.
            // `kind`: what it is, `foot`: the row of the bus picker
            let pinned = |ui: &mut egui::Ui, name: &str, kind: &str, level: f32, gain: &mut f32, foot: &str, fx: &mut dyn FnMut(&mut egui::Ui)| {
                egui::Frame::new()
                    .fill(theme::NAVY_2) // NAVY_3 would hide the fader rail
                    .stroke(egui::Stroke::new(1.0, theme::ACCENT.gamma_multiply(0.45)))
                    .corner_radius(8)
                    .inner_margin(6)
                    .show(ui, |ui| {
                        ui.vertical(|ui| {
                            ui.set_width(strip_w(74.0));
                            let title = RichText::new(name).strong().size(13.5).color(theme::ACCENT);
                            if crate::app::touch() {
                                strip_head(ui, None, title);
                            } else {
                                ui.add(egui::Label::new(title).truncate());
                            }
                            if any_icon {
                                ui.allocate_exact_size(Vec2::splat(56.0), Sense::hover());
                            }
                            // buttons that do nothing, as tall as the strips' sound button and M/S row
                            let flat = |text: RichText| egui::Button::new(text.color(theme::MUTED)).fill(Color32::TRANSPARENT).stroke(egui::Stroke::new(1.0, Color32::TRANSPARENT)).sense(Sense::hover());
                            ui.add(flat(RichText::new(kind).size(12.0)));
                            ui.add_visible(false, flat(RichText::new("M")));
                            ui.horizontal(|ui| {
                                let (r, _) = ui.allocate_exact_size(Vec2::new(12.0, 120.0), Sense::hover());
                                led(ui.painter(), r, level, None, true);
                                ui.spacing_mut().slider_width = 120.0;
                                ui.add(egui::Slider::new(gain, 0.0..=2.0).vertical().show_value(false)).on_hover_text(format!("{:.0}%", *gain * 100.0));
                            });
                            ui.label(format!("{:.0}%", *gain * 100.0));
                            ui.spacing_mut().button_padding.x = 6.0;
                            ui.add(flat(RichText::new(foot).size(12.5)));
                            fx(ui);
                        });
                    })
            };
            // everything the profile plays: evens out profiles that are louder than others
            pinned(ui, &active_name, t("โปรไฟล์"), peak, &mut profiles[active].gain, "", &mut |ui| {
                // no effects of its own, but as tall as the others
                ui.scope(|ui| {
                    ui.set_invisible();
                    fx_list(ui, &mut Vec::new(), fx_rows, (true, usize::MAX), &mut None, vst);
                });
            }).response.on_hover_text(t("ระดับเสียงของโปรไฟล์"));
            for (bi, bus) in buses.iter_mut().enumerate() {
                let level = bus_peaks.get(bi).copied().unwrap_or(0.0);
                let frame = pinned(ui, &bus.name, t("บัส"), level, &mut bus.gain, crate::fx_ui::speaker_label(bus.speaker), &mut |ui| fx_list(ui, &mut bus.fx, fx_rows, (true, bi), &mut fx_open, vst));
                if fx_open == Some((true, bi)) {
                    bus_anchor = Some(frame.response.rect);
                }
            }
        }
    });
    let chain = match fx_open {
        Some((false, i)) => cfg.groups.get_mut(i).map(|g| (g.name.clone(), &mut g.fx, g.vsti.as_mut())),
        Some((true, i)) => cfg.buses.get_mut(i).map(|b| (b.name.clone(), &mut b.fx, None)),
        None => None,
    };
    if let Some((name, fx, vsti)) = chain {
        let mut open = true;
        let id = egui::Id::unique("strip-fx");
        if ui.layer_id().order == egui::Order::Middle {
            // the mixer is a window itself: a click on it must not bury this one
            ui.ctx().set_sublayer(ui.layer_id(), egui::LayerId::new(egui::Order::Middle, id));
        }
        let mut window = egui::Window::new(format!("{} · {name}", t("เอฟเฟกต์")));
        if win.fx != fx_open
            && let Some(strip) = anchor.or(bus_anchor)
        {
            // next to its strip, so that the strip's meter and fader stay in view
            let screen = ui.ctx().content_rect();
            let w = ui.ctx().memory(|m| m.area_rect(id)).map_or(660.0, |r| r.width());
            let x = if strip.right() + 8.0 + w <= screen.right() { strip.right() + 8.0 } else { strip.left() - 8.0 - w };
            window = window.current_pos(Pos2::new(x, strip.top()));
        }
        let window = window.id(id).open(&mut open).collapsible(false).default_size([620.0, 420.0]);
        theme::full(ui.ctx(), window)
            .show(ui.ctx(), |ui| {
                egui::ScrollArea::vertical().auto_shrink(!crate::app::ANDROID).show(ui, |ui| {
                    let strip = fx_open.unwrap_or_default();
                    if let Some(v) = vsti {
                        crate::fx_ui::vsti_panel(ui, v, strip, vst);
                    }
                    crate::fx_ui::chain(ui, fx, strip, true, vst);
                });
            });
        if !open {
            fx_open = None;
        }
    }
    win.fx = fx_open;
}

/// The effects on a strip: a dot switches one on or off, its name opens the strip's effects,
/// right-click removes it. `rows`: the longest list, so that all strips end up equally tall.
fn fx_list(ui: &mut egui::Ui, fx: &mut Vec<FxSlot>, rows: usize, strip: (bool, usize), open: &mut Option<(bool, usize)>, vst: &mut VstUi) {
    let mut remove = None;
    ui.spacing_mut().item_spacing = Vec2::new(4.0, 3.0);
    let h = theme::row_h(18.0);
    for (i, slot) in fx.iter_mut().enumerate() {
        ui.allocate_ui_with_layout(Vec2::new(strip_w(74.0), h), egui::Layout::left_to_right(egui::Align::Center), |ui| {
            let (r, dot) = ui.allocate_exact_size(Vec2::new(if crate::app::ANDROID { 32.0 } else { h }, h), Sense::click());
            let name = crate::fx_ui::slot_name(slot);
            if dot.clicked() {
                slot.on = !slot.on;
            }
            dot.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, true, slot.on, &name));
            ui.painter().rect(Rect::from_center_size(r.center(), Vec2::splat(if crate::app::ANDROID { 20.0 } else { 10.0 })), 2.0, if slot.on { theme::ACCENT } else { Color32::TRANSPARENT }, egui::Stroke::new(1.0, theme::ACCENT), egui::StrokeKind::Inside);
            dot.on_hover_text(t("เปิด/ปิดเอฟเฟกต์นี้"));
            // not loaded, or giving garbage: the sound passes without it
            let broken = slot.vst.as_ref().is_some_and(|v| crate::vst::get(v.id).is_none_or(|p| slot.on && p.failing()));
            let color = if broken { theme::DANGER } else if slot.on { theme::TEXT } else { theme::MUTED };
            let short = match slot.kind {
                crate::engine::FxKind::Eq15 => "EQ15",
                crate::engine::FxKind::Eq31 => "EQ31",
                _ => &name,
            };
            let label = ui.add(egui::Label::new(RichText::new(short).size(12.0).color(color)).truncate().sense(Sense::click()));
            if label.clicked() {
                *open = Some(strip);
            }
            label.context_menu(|ui| {
                if ui.button(t("เอาออก")).clicked() {
                    remove = Some(i);
                    ui.close();
                }
            });
            label.on_hover_text(format!("{name}\n{}", t("คลิก = ปรับค่า, คลิกขวา = เอาออก")));
        });
    }
    if let Some(i) = remove {
        vst.remove(ui, fx, strip, i);
    }
    let n = fx.len();
    ui.push_id(("strip-addfx", strip), |ui| crate::fx_ui::add_menu(ui, "+ FX", fx, vst));
    if fx.len() > n {
        *open = Some(strip); // show the new effect's controls right away
    }
    for _ in n..rows {
        ui.allocate_exact_size(Vec2::new(strip_w(74.0), h), Sense::hover());
    }
}

/// A strip's sound and whether it is set (else the default SoundFont).
pub fn patch_label(cfg: &EngineCfg, g: usize) -> (String, bool) {
    if let Some(v) = &cfg.groups[g].vsti {
        return (v.name.clone(), true);
    }
    cfg.patch(Some(g)).map_or_else(|| (t("ค่าเริ่มต้น").to_string(), false), |p| (p.name.clone(), true))
}

pub fn profile_name(cfg: &EngineCfg, i: usize) -> String {
    if i == 0 { t(DEFAULT_PROFILE).to_string() } else { cfg.profiles[i].name.clone() }
}

/// Mixer: switch profile, tie the playing song to one.
/// How the synth mixer window is shown (its options menu).
pub struct SynthWin {
    /// Own OS window, else a window inside the stage.
    pub separate: bool,
    /// Keep the own window above other windows.
    pub on_top: bool,
    /// Keep the current profile when the song changes.
    pub keep: bool,
    /// Strip whose effects are shown: (is a bus, its index).
    pub fx: Option<(bool, usize)>,
    /// The default SoundFont's file.
    pub main_sf: String,
    /// Progress (0..1) of bringing the profiles to the same loudness, while it runs.
    pub matching: Option<f32>,
    /// Asked for here: true = start it, false = stop it.
    pub match_now: Option<bool>,
}

/// The button that brings all profiles to the same loudness. Returns true when pressed.
pub fn match_button(ui: &mut egui::Ui, on: bool) -> bool {
    ui.add_enabled(on, egui::Button::new(t("ปรับทุกโปรไฟล์ให้ดังเท่ากัน")))
        .on_hover_text(t("ลองเล่นเพลงในคลังชุดเดียวกันด้วยทุกโปรไฟล์แบบไม่ออกเสียง แล้วตั้งระดับเสียงให้ดังใกล้เคียงกับโปรไฟล์ทั่วไป"))
        .clicked()
}

/// Shown while that runs. Returns true when it is to stop.
pub fn matching(ui: &mut egui::Ui, progress: f32) -> bool {
    ui.ctx().request_repaint_after(std::time::Duration::from_millis(200));
    ui.add(egui::ProgressBar::new(progress).desired_width(120.0).show_percentage()).on_hover_text(t("กำลังปรับทุกโปรไฟล์ให้ดังเท่ากัน"));
    ui.button(t("หยุด")).clicked()
}

/// Mixer: switch profile (options menu on the right), tie the playing song to one.
fn profile_switch(ui: &mut egui::Ui, cfg: &mut EngineCfg, song_profile: Option<&mut String>, win: &mut SynthWin, vst: &mut VstUi) {
    ui.horizontal(|ui| {
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            vst.undo_button(ui, cfg);
            ui.menu_button(t("ตัวเลือก"), |ui| {
                if !crate::app::ANDROID {
                    ui.checkbox(&mut win.separate, t("เปิดเป็นหน้าต่างแยก"));
                    ui.add_enabled(win.separate, egui::Checkbox::new(&mut win.on_top, t("อยู่บนหน้าต่างอื่นเสมอ")))
                        .on_disabled_hover_text(t("ใช้ได้เฉพาะเมื่อเปิดเป็นหน้าต่างแยก"));
                    ui.separator();
                }
                ui.label(t("เมื่อเปลี่ยนเพลง"));
                ui.radio_value(&mut win.keep, false, t("เลือกโปรไฟล์ตามเพลง"));
                ui.radio_value(&mut win.keep, true, t("ค้างโปรไฟล์ปัจจุบันไว้"));
                ui.separator();
                if ui.button(t("ตั้งทุกเครื่องเป็น 100%")).clicked() {
                    cfg.reset_strips();
                    ui.close();
                }
                if match_button(ui, win.matching.is_none() && cfg.profiles.len() > 1 && !win.main_sf.is_empty()) {
                    win.match_now = Some(true);
                    ui.close();
                }
            });
            if let Some(p) = win.matching {
                // the row is laid out from the right
                let stop = ui.allocate_ui_with_layout(Vec2::new(190.0, ui.available_height()), egui::Layout::left_to_right(egui::Align::Center), |ui| matching(ui, p));
                if stop.inner {
                    win.match_now = Some(false);
                }
            }
            // tie the playing song to a profile (songs not tied go by their genre)
            let (on, mut tied) = (song_profile.is_some(), song_profile.as_ref().map(|s| s.to_string()).unwrap_or_default());
            let shown = if tied.is_empty() { t("อัตโนมัติ").into() } else if tied == DEFAULT_PROFILE { profile_name(cfg, 0) } else { tied.clone() };
            ui.add_enabled_ui(on, |ui| {
                egui::ComboBox::from_id_salt("song-profile").width(150.0).wrap_mode(egui::TextWrapMode::Truncate).selected_text(if on { shown } else { "-".into() }).show_ui(ui, |ui| {
                    ui.selectable_value(&mut tied, String::new(), t("อัตโนมัติ")).on_hover_text(t("เลือกตามแนวเพลง ตั้งได้ที่ ตั้งค่า (F12) › การเล่น"));
                    for i in 0..cfg.profiles.len() {
                        let name = cfg.profiles[i].name.clone();
                        if ui.selectable_value(&mut tied, name, profile_name(cfg, i)).clicked() {
                            cfg.set_profile(i);
                        }
                    }
                }).response.on_hover_text(if win.keep { t("จำไว้แล้ว แต่ยังไม่มีผล เพราะซินธ์มิกเซอร์ (F10) › ตัวเลือก ตั้งให้ค้างโปรไฟล์ปัจจุบันไว้") } else { t("เล่นเพลงนี้เมื่อไหร่ก็ใช้โปรไฟล์นี้") }).on_disabled_hover_text(t("เลือกได้เมื่อมีเพลง MIDI เล่นอยู่"));
            });
            if let Some(sp) = song_profile {
                *sp = tied;
            }
            ui.label(t("โปรไฟล์ของเพลงนี้"));
            // what is left of the row; more profiles than fit scroll
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                ui.label(t("โปรไฟล์"));
                egui::ScrollArea::horizontal().show(ui, |ui| {
                    for i in 0..cfg.profiles.len() {
                        let r = ui.selectable_label(cfg.profile == i, profile_name(cfg, i));
                        if r.clicked() {
                            cfg.set_profile(i);
                        }
                    }
                });
            });
        });
    });
}

/// Settings: profile tabs plus add / rename / delete. Returns (old, new) on a rename (new "" = deleted).
pub fn profiles_editor(ui: &mut egui::Ui, cfg: &mut EngineCfg, main_sf: &str) -> Option<(String, String)> {
    let mut renamed = None;
    ui.horizontal_wrapped(|ui| {
        ui.label(t("โปรไฟล์"));
        for i in 0..cfg.profiles.len() {
            if ui.selectable_label(cfg.profile == i, profile_name(cfg, i)).clicked() {
                cfg.set_profile(i);
            }
        }
        if ui.button(t("+ เพิ่มโปรไฟล์")).on_hover_text(t("สร้างโดยคัดลอกจากโปรไฟล์ที่เลือกอยู่")).clicked() {
            let name = (cfg.profiles.len()..).map(|n| format!("{} {n}", t("โปรไฟล์"))).find(|n| !cfg.profiles.iter().any(|p| p.name == *n)).unwrap_or_default();
            cfg.add_profile(name);
        }
    });
    let active = cfg.profile;
    // the profile's SoundFont: every group without its own sound plays from it
    ui.horizontal(|ui| {
        ui.label(t("ซาวด์ฟ้อนท์ของโปรไฟล์"));
        let default = format!("{}  ({})", theme::file_name(main_sf), t("ค่าเริ่มต้น"));
        let sf = &mut cfg.profiles[active].sf;
        if !sf.is_empty() && cfg.extra_soundfonts.iter().all(|p| sf_name(p) != sf) {
            sf.clear(); // a removed file: back to the default
        }
        let shown = if sf.is_empty() { default.clone() } else { sf.clone() };
        egui::ComboBox::from_id_salt("profile-sf").width(320.0).selected_text(shown).show_ui(ui, |ui| {
            ui.selectable_value(sf, String::new(), default);
            for p in &cfg.extra_soundfonts {
                ui.selectable_value(sf, sf_name(p).into(), sf_name(p)).on_hover_text(p);
            }
        });
        theme::help(ui, t("กลุ่มที่ตั้งเสียงเป็น ค่าเริ่มต้น จะเล่นจากซาวด์ฟ้อนท์นี้"));
    });
    if active > 0 {
        ui.horizontal(|ui| {
            ui.label(t("ชื่อโปรไฟล์"));
            let mut name = cfg.profiles[active].name.clone();
            let mut layout = crate::theme::layouter(egui::TextStyle::Body.resolve(ui.style()), false);
            ui.add(theme::field(&mut name).desired_width(180.0).layouter(&mut layout));
            // songs are tied by name: no empty or duplicate names
            if !name.trim().is_empty() && !cfg.profiles.iter().any(|p| p.name == name) && name != t(DEFAULT_PROFILE) {
                renamed = Some((std::mem::replace(&mut cfg.profiles[active].name, name.clone()), name));
            }
            // a remote cannot double-click, and nobody hovers over a phone: the button asks again instead
            let armed = egui::Id::unique("delete-profile");
            let sure = crate::app::ANDROID && ui.data(|d| d.get_temp::<usize>(armed)) == Some(active);
            let delete = ui.button(if sure { t("ยืนยันลบโปรไฟล์นี้") } else { t("ลบโปรไฟล์") }).on_hover_text(t("ดับเบิลคลิกเพื่อลบ"));
            if crate::app::ANDROID && delete.clicked() {
                ui.data_mut(|d| if sure { d.remove::<usize>(armed); } else { d.insert_temp(armed, active); });
            }
            if if crate::app::ANDROID { sure && delete.clicked() } else { delete.double_clicked() } {
                renamed = Some((cfg.profiles[active].name.clone(), String::new()));
                cfg.remove_profile(active);
            }
        });
    }
    renamed
}

type Presets = Arc<Vec<(u16, u8, String)>>;

/// A group's sound picker behind `button`: a SoundFont sound, or a plugin instrument.
pub fn sound_menu(ui: &mut egui::Ui, button: egui::Button, sf_paths: &[String], g: &mut InstGroup, vst: &mut VstUi) -> egui::Response {
    egui::containers::menu::MenuButton::from_button(button)
        .ui(ui, |ui| {
            if let Some(v) = &g.vsti {
                if crate::vst::get(v.id).is_some_and(|p| p.has_editor()) && ui.button(t("เปิดหน้าต่างปลั๊กอิน")).clicked() {
                    vst.open = Some((v.id, v.name.clone()));
                    ui.close();
                }
                if ui.button(t("กลับไปใช้ซาวด์ฟ้อนท์")).clicked() {
                    g.vsti = None;
                    ui.close();
                }
                ui.separator();
            }
            if let Some(Some(p)) = ui.menu_button(t("ซาวด์ฟ้อนท์"), |ui| patch_items(ui, sf_paths, g.drum, g.patch.as_ref())).inner {
                g.patch = p;
                g.vsti = None;
            }
            if let Some(p) = crate::fx_ui::plugin_button(ui, "VSTi", vst, true, g.vsti.as_ref()) {
                g.vsti = Some(p.slot());
            }
        })
        .0
}

/// Three levels: default (default SoundFont, song's program), a whole SoundFont (song's program),
/// or SoundFont + one of its instruments. `sf_paths[0]` is the default SoundFont. Returns the pick, if any.
fn patch_items(ui: &mut egui::Ui, sf_paths: &[String], drum: bool, current: Option<&Patch>) -> Option<Option<Patch>> {
    let mut pick = None;
    egui::ScrollArea::vertical().max_height(420.0).show(ui, |ui| {
        if ui.selectable_label(current.is_none(), t("ค่าเริ่มต้น (ซาวด์ฟ้อนท์ของโปรไฟล์ เสียงตามเพลง)")).clicked() {
            pick = Some(None);
        }
        ui.separator();
        for (i, path) in sf_paths.iter().enumerate() {
            let file = sf_name(path).to_string();
            let title = if i == 0 { format!("{file}  ({})", t("ค่าเริ่มต้น")) } else { file.clone() };
            ui.menu_button(title, |ui| {
                let whole = Patch { sf: file.clone(), preset: None, name: file.clone() };
                if ui.selectable_label(current == Some(&whole), t("ทั้งชุด (เสียงตามเพลง)")).clicked() {
                    pick = Some(Some(whole));
                }
                ui.separator();
                // read once per time the menu is open; most SoundFonts in the list are not loaded
                let key = egui::Id::unique(("presets", path));
                let presets: Presets = ui.data_mut(|d| d.get_temp_mut_or_insert_with(key, || Arc::new(crate::player::presets(path).unwrap_or_default())).clone());
                egui::ScrollArea::vertical().max_height(420.0).show(ui, |ui| {
                    for (bank, prog, name) in presets.iter().cloned().filter(|p| (p.0 >= 128) == drum) {
                        let line = format!("{bank:03}:{prog:03}  {name}");
                        let p = Patch { sf: file.clone(), preset: Some((bank, prog)), name };
                        if ui.selectable_label(current == Some(&p), line).clicked() {
                            pick = Some(Some(p));
                        }
                    }
                });
            });
        }
    });
    pick
}

fn locks_tab(ui: &mut egui::Ui, locks: &mut Locks) {
    theme::help(ui, t("ใช้เสียงที่เลือกกับทุกเพลง โดยไม่คำนึงถึงเครื่องดนตรีที่ไฟล์เพลงกำหนดไว้"));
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
    let window = egui::Window::new(t("มิกเซอร์ (F2)"))
        .open(open)
        .collapsible(false)
        .resizable([true, false]) // height follows the tab's content
        .default_width(1000.0)
        .pivot(egui::Align2::CENTER_TOP)
        .default_pos(Pos2::new(ctx.content_rect().center().x, 150.0));
    theme::full(ctx, window)
        .show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.selectable_value(tab, 0, t("16 ช่อง"));
                ui.selectable_value(tab, 1, t("ล็อกเสียง"));
                if !crate::app::ANDROID {
                    theme::help(ui, t("ซินธ์มิกเซอร์แยกอยู่อีกหน้าต่าง (F10)"));
                }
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
