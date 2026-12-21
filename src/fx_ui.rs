//! Effects window (F3: master chain and bus groups) and the "sound & devices" section that
//! the settings window embeds (SoundFonts, SoundFont map, output device, MIDI out).

use crate::engine::{BusCfg, EngineCfg, FX_KINDS, FxSlot, Speaker};
use crate::gm;
use crate::i18n::t;
use crate::theme;

/// What the caller must do after the sound section changed something.
#[derive(PartialEq)]
pub enum Action {
    None,
    /// Routing/FX edited: push the config to the player.
    Tweak,
    /// SoundFont list edited: reload SoundFonts, then configure.
    ReloadSoundFonts,
    /// Output device changed: restart audio.
    Device,
    /// MIDI out assignment changed: reconnect ports.
    MidiOuts,
    /// Refresh the device / port lists.
    Rescan,
}

fn fx_params(ui: &mut egui::Ui, slot: &mut FxSlot, id: (usize, usize)) {
    let params = slot.kind.params();
    if slot.kind.is_eq() {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            for (i, (name, lo, hi, _)) in params.iter().enumerate() {
                ui.vertical(|ui| {
                    ui.spacing_mut().slider_width = 110.0;
                    ui.add(egui::Slider::new(&mut slot.params[i], *lo..=*hi).vertical().show_value(false))
                        .on_hover_text(format!("{name} Hz: {:+.1} dB", slot.params[i]));
                    ui.small(*name);
                });
            }
        });
        if ui.button(t("ตั้ง EQ เป็น 0 ทั้งหมด")).clicked() {
            slot.params.iter_mut().for_each(|g| *g = 0.0);
        }
    } else {
        egui::Grid::new(("fxp", id)).num_columns(2).spacing([16.0, 6.0]).show(ui, |ui| {
            for (i, (name, lo, hi, _)) in params.iter().enumerate() {
                ui.label(t(name));
                ui.add(egui::Slider::new(&mut slot.params[i], *lo..=*hi));
                ui.end_row();
            }
        });
    }
}

/// An FX chain editor (add/remove only when `can_edit_shape`).
fn chain(ui: &mut egui::Ui, fx: &mut Vec<FxSlot>, bus: usize, can_edit_shape: bool) {
    let mut remove = None;
    for (i, slot) in fx.iter_mut().enumerate() {
        egui::Frame::new().fill(theme::NAVY_2).corner_radius(8).inner_margin(10).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.checkbox(&mut slot.on, egui::RichText::new(t(slot.kind.name())).strong());
                if can_edit_shape {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button(t("เอาออก")).clicked() {
                            remove = Some(i);
                        }
                    });
                }
            });
            if slot.on {
                fx_params(ui, slot, (bus, i));
            }
        });
    }
    if let Some(i) = remove {
        fx.remove(i);
    }
    if can_edit_shape {
        egui::ComboBox::from_id_salt(("addfx", bus)).selected_text(t("+ เพิ่มเอฟเฟกต์")).show_ui(ui, |ui| {
            for k in FX_KINDS {
                if ui.selectable_label(false, t(k.name())).clicked() {
                    fx.push(FxSlot::new(k));
                }
            }
        });
    }
}

fn speaker_label(s: Speaker) -> &'static str {
    match s {
        Speaker::Stereo => t("สเตอริโอ"),
        Speaker::Mono => t("โมโน"),
        Speaker::Left => t("ลำโพงซ้าย"),
        Speaker::Right => t("ลำโพงขวา"),
    }
}

/// F3: effects only. `tab` 0 = master chain, 1 = bus groups. Returns true when `cfg` changed.
pub fn effects_window(ctx: &egui::Context, cfg: &mut EngineCfg, tab: &mut u8, open: &mut bool) -> bool {
    let before = cfg.clone();
    egui::Window::new(t("เอฟเฟกต์ (F3)"))
        .open(open)
        .collapsible(false)
        .default_size([880.0, 560.0])
        .pivot(egui::Align2::CENTER_CENTER)
        .default_pos(ctx.content_rect().center())
        .show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.selectable_value(tab, 0, t("เสียงรวม"));
                ui.selectable_value(tab, 1, format!("{} ({})", t("บัสกรุ๊ป"), cfg.buses.len()));
            });
            ui.separator();
            egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                if *tab == 0 {
                    theme::help(ui, t("เอฟเฟกต์ที่ใส่กับเสียงทั้งหมดก่อนออกลำโพง"));
                    chain(ui, &mut cfg.master, usize::MAX, false);
                } else {
                    theme::help(ui, t("แต่ละบัสมีเอฟเฟกต์และลำโพงของตัวเอง ช่องที่ไม่ได้เลือกในบัสไหนจะเล่นผ่านบัสหลัก"));
                    let mut remove = None;
                    for (bi, bus) in cfg.buses.iter_mut().enumerate() {
                        egui::Frame::new().stroke(egui::Stroke::new(1.0, theme::LINE)).corner_radius(10).inner_margin(12).show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.horizontal(|ui| {
                                ui.add(egui::TextEdit::singleline(&mut bus.name).desired_width(150.0));
                                ui.label(t("ระดับ"));
                                ui.add(egui::Slider::new(&mut bus.gain, 0.0..=2.0));
                                ui.label(t("ออกลำโพง"));
                                egui::ComboBox::from_id_salt(("spk", bi)).selected_text(speaker_label(bus.speaker)).show_ui(ui, |ui| {
                                    for s in [Speaker::Stereo, Speaker::Mono, Speaker::Left, Speaker::Right] {
                                        ui.selectable_value(&mut bus.speaker, s, speaker_label(s));
                                    }
                                });
                                if bi > 0 {
                                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                        if ui.button(t("ลบบัส")).clicked() {
                                            remove = Some(bi);
                                        }
                                    });
                                }
                            });
                            if bi > 0 {
                                ui.horizontal_wrapped(|ui| {
                                    ui.label(t("ช่องที่เล่นผ่านบัสนี้"));
                                    for ch in 0..16u16 {
                                        let mut on = bus.channels & (1 << ch) != 0;
                                        if ui.toggle_value(&mut on, format!("{:>2}", ch + 1)).changed() {
                                            bus.channels ^= 1 << ch;
                                        }
                                    }
                                });
                            } else {
                                theme::help(ui, t("บัสหลัก: ทุกช่องที่บัสอื่นไม่ได้เลือก"));
                            }
                            chain(ui, &mut bus.fx, bi, true);
                        });
                        ui.add_space(6.0);
                    }
                    if let Some(i) = remove {
                        cfg.buses.remove(i);
                    }
                    if ui.button(t("+ เพิ่มบัส")).clicked() {
                        let n = cfg.buses.len();
                        cfg.buses.push(BusCfg { name: format!("Bus {n}"), channels: 0, gain: 1.0, speaker: Speaker::Stereo, fx: Vec::new() });
                    }
                }
            });
        });
    *cfg != before
}

/// Settings › sound & devices: extra SoundFonts, the instrument map, output device, MIDI out.
/// The main SoundFont row is drawn by the caller.
pub fn sound_section(ui: &mut egui::Ui, cfg: &mut EngineCfg, device: &mut String, devices: &[String], ports: &[String]) -> Action {
    let before = cfg.clone();
    let before_dev = device.clone();
    let mut action = Action::None;

    theme::section(ui, t("ซาวด์ฟ้อนท์เพิ่มเติม"));
    theme::help(ui, t("ใช้ซาวด์ฟ้อนท์อื่นกับเครื่องดนตรีบางชนิด เช่น กลองหรือเบสจากอีกไฟล์"));
    let mut remove = None;
    for (i, p) in cfg.extra_soundfonts.iter().enumerate() {
        ui.horizontal(|ui| {
            ui.label(format!("{}.", i + 1));
            ui.label(theme::file_name(p)).on_hover_text(p);
            if ui.button(t("เอาออก")).clicked() {
                remove = Some(i);
            }
        });
    }
    if let Some(i) = remove {
        cfg.extra_soundfonts.remove(i);
        let removed = (i + 1) as u8;
        for m in &mut cfg.sf_map {
            if *m == removed {
                *m = 0;
            } else if *m > removed {
                *m -= 1;
            }
        }
    }
    if ui.button(t("+ เพิ่มซาวด์ฟ้อนท์…")).clicked()
        && let Some(f) = rfd::FileDialog::new().add_filter("SoundFont", &["sf2", "SF2"]).pick_file()
    {
        cfg.extra_soundfonts.push(f.to_string_lossy().into_owned());
    }

    let n = cfg.extra_soundfonts.len() + 1;
    if n > 1 {
        let name = |i: u8| if i == 0 { t("หลัก").to_string() } else { format!("{} {i}", t("เพิ่มเติม")) };
        // `mixed`: the family's instruments currently use different SoundFonts
        let combo = |ui: &mut egui::Ui, id: (u8, usize), v: &mut u8, mixed: bool| {
            let shown = if mixed { t("ผสมกัน").to_string() } else { name(*v) };
            egui::ComboBox::from_id_salt(id).width(120.0).selected_text(shown).show_ui(ui, |ui| {
                for i in 0..n as u8 {
                    ui.selectable_value(v, i, name(i));
                }
            });
        };
        theme::section(ui, t("เครื่องดนตรีไหนใช้ซาวด์ฟ้อนท์ไหน"));
        ui.horizontal(|ui| {
            ui.label(t("กำลังแก้ชุด"));
            let mut p = cfg.sf_preset;
            egui::ComboBox::from_id_salt("sfpreset").selected_text(format!("{p}. {}", t(gm::SF_PRESETS[p]))).show_ui(ui, |ui| {
                for (i, n) in gm::SF_PRESETS.iter().enumerate() {
                    ui.selectable_value(&mut p, i, format!("{i}. {}", t(n)));
                }
            });
            cfg.set_sf_preset(p);
        });
        theme::help(ui, t("ชุดนี้คือชุดที่เลือกไว้ในซินธ์มิกเซอร์ (F2) ด้วย"));
        egui::Grid::new("sfmap").num_columns(4).spacing([18.0, 6.0]).show(ui, |ui| {
            ui.label(t("กลอง (ช่อง 10)"));
            let mut v = cfg.sf_map[128].min((n - 1) as u8);
            combo(ui, (0, 128), &mut v, false);
            cfg.sf_map[128] = v;
            for (g, gname) in gm::GROUPS.iter().enumerate().take(16) {
                if (g + 1) % 2 == 0 {
                    ui.end_row();
                }
                ui.label(*gname);
                let fam = &cfg.sf_map[g * 8..g * 8 + 8];
                let mixed = fam.iter().any(|&x| x != fam[0]);
                // when mixed, no option is "current", so any pick applies to the whole family
                let mut v = if mixed { u8::MAX } else { fam[0].min((n - 1) as u8) };
                let before = v;
                combo(ui, (1, g), &mut v, mixed);
                if v != before {
                    cfg.sf_map[g * 8..g * 8 + 8].iter_mut().for_each(|m| *m = v);
                }
            }
        });
    }

    theme::section(ui, t("อุปกรณ์เสียงออก"));
    ui.horizontal(|ui| {
        let shown = if device.is_empty() { t("ค่าเริ่มต้นของระบบ").to_string() } else { device.clone() };
        egui::ComboBox::from_id_salt("dev").width(360.0).selected_text(shown).show_ui(ui, |ui| {
            ui.selectable_value(device, String::new(), t("ค่าเริ่มต้นของระบบ"));
            for d in devices {
                ui.selectable_value(device, d.clone(), d);
            }
        });
        if ui.button(t("ค้นหาอุปกรณ์ใหม่")).clicked() {
            action = Action::Rescan;
        }
    });

    theme::section(ui, t("ส่งออกไปเครื่องดนตรีภายนอก (MIDI out)"));
    if ports.is_empty() {
        theme::help(ui, t("ไม่พบอุปกรณ์ MIDI out ต่อคีย์บอร์ดหรือซินธ์แล้วกด \"ค้นหาอุปกรณ์ใหม่\""));
    } else {
        egui::Grid::new("midiout").num_columns(4).spacing([12.0, 6.0]).show(ui, |ui| {
            for ch in 0..16usize {
                ui.label(format!("{} {}", t("ช่อง"), ch + 1));
                let shown = cfg.midi_out[ch].clone().unwrap_or_else(|| t("ซินธ์ภายใน").to_string());
                egui::ComboBox::from_id_salt(("mo", ch)).width(220.0).selected_text(shown).show_ui(ui, |ui| {
                    ui.selectable_value(&mut cfg.midi_out[ch], None, t("ซินธ์ภายใน"));
                    for p in ports {
                        ui.selectable_value(&mut cfg.midi_out[ch], Some(p.clone()), p);
                    }
                });
                if ch % 2 == 1 {
                    ui.end_row();
                }
            }
        });
    }

    if action != Action::None {
        action
    } else if *device != before_dev {
        Action::Device
    } else if cfg.extra_soundfonts != before.extra_soundfonts {
        Action::ReloadSoundFonts
    } else if cfg.midi_out != before.midi_out {
        Action::MidiOuts
    } else if *cfg != before {
        Action::Tweak
    } else {
        Action::None
    }
}
