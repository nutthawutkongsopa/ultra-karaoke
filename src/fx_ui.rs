//! Effects & routing window (F3): master FX, bus groups with FX chains and speakers,
//! SoundFont map, audio device and hardware MIDI out.

use crate::engine::{BusCfg, EngineCfg, FX_KINDS, FxSlot, Speaker};
use crate::gm;
use crate::i18n::t;

/// What the caller must do after the window changed something.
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
            for (i, (name, lo, hi, _)) in params.iter().enumerate() {
                ui.vertical(|ui| {
                    ui.spacing_mut().slider_width = 90.0;
                    ui.add(egui::Slider::new(&mut slot.params[i], *lo..=*hi).vertical().show_value(false));
                    ui.small(*name);
                });
            }
        });
        if ui.small_button(t("รีเซ็ต")).clicked() {
            slot.params.iter_mut().for_each(|g| *g = 0.0);
        }
    } else {
        egui::Grid::new(("fxp", id)).num_columns(2).show(ui, |ui| {
            for (i, (name, lo, hi, _)) in params.iter().enumerate() {
                ui.label(*name);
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
        ui.horizontal(|ui| {
            ui.checkbox(&mut slot.on, slot.kind.name());
            if can_edit_shape && ui.small_button("✕").clicked() {
                remove = Some(i);
            }
        });
        if slot.on {
            ui.indent(("fx", bus, i), |ui| fx_params(ui, slot, (bus, i)));
        }
    }
    if let Some(i) = remove {
        fx.remove(i);
    }
    if can_edit_shape {
        egui::ComboBox::from_id_salt(("addfx", bus)).selected_text(t("+ เพิ่มเอฟเฟกต์")).show_ui(ui, |ui| {
            for k in FX_KINDS {
                if ui.selectable_label(false, k.name()).clicked() {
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

#[allow(clippy::too_many_arguments)]
pub fn window(
    ctx: &egui::Context,
    cfg: &mut EngineCfg,
    device: &mut String,
    devices: &[String],
    ports: &[String],
    main_sf: &str,
    open: &mut bool,
) -> Action {
    let before = cfg.clone();
    let before_dev = device.clone();
    let mut action = Action::None;
    egui::Window::new(t("เอฟเฟกต์และการต่อเสียง (F3)")).open(open).default_size([760.0, 620.0]).vscroll(true).show(ctx, |ui| {
        egui::CollapsingHeader::new(t("เสียงรวม (Master)")).default_open(true).show(ui, |ui| {
            chain(ui, &mut cfg.master, usize::MAX, false);
        });

        egui::CollapsingHeader::new(t("บัสกรุ๊ป")).default_open(true).show(ui, |ui| {
            ui.small(t("แต่ละบัสมีเอฟเฟกต์และลำโพงของตัวเอง ช่องที่ไม่ได้เลือกในบัสไหนจะเล่นผ่านบัสหลัก"));
            let mut remove = None;
            for (bi, bus) in cfg.buses.iter_mut().enumerate() {
                ui.separator();
                ui.horizontal(|ui| {
                    ui.add(egui::TextEdit::singleline(&mut bus.name).desired_width(140.0));
                    ui.add(egui::Slider::new(&mut bus.gain, 0.0..=2.0).text(t("ระดับ")));
                    egui::ComboBox::from_id_salt(("spk", bi)).selected_text(speaker_label(bus.speaker)).show_ui(ui, |ui| {
                        for s in [Speaker::Stereo, Speaker::Mono, Speaker::Left, Speaker::Right] {
                            ui.selectable_value(&mut bus.speaker, s, speaker_label(s));
                        }
                    });
                    if bi > 0 && ui.small_button(t("ลบบัส")).clicked() {
                        remove = Some(bi);
                    }
                });
                if bi > 0 {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(t("ช่อง"));
                        for ch in 0..16u16 {
                            let mut on = bus.channels & (1 << ch) != 0;
                            if ui.toggle_value(&mut on, (ch + 1).to_string()).changed() {
                                bus.channels ^= 1 << ch;
                            }
                        }
                    });
                } else {
                    ui.small(t("บัสหลัก: ทุกช่องที่บัสอื่นไม่ได้เลือก"));
                }
                chain(ui, &mut bus.fx, bi, true);
            }
            if let Some(i) = remove {
                cfg.buses.remove(i);
            }
            ui.separator();
            if ui.button(t("+ เพิ่มบัส")).clicked() {
                let n = cfg.buses.len();
                cfg.buses.push(BusCfg { name: format!("Bus {n}"), channels: 0, gain: 1.0, speaker: Speaker::Stereo, fx: Vec::new() });
            }
        });

        egui::CollapsingHeader::new(t("ซาวด์ฟ้อนท์")).show(ui, |ui| {
            ui.label(format!("0: {main_sf}"));
            let mut remove = None;
            for (i, p) in cfg.extra_soundfonts.iter().enumerate() {
                ui.horizontal(|ui| {
                    ui.label(format!("{}: {p}", i + 1));
                    if ui.small_button("✕").clicked() {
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
            ui.separator();
            ui.label(t("ตารางเลือกใช้ซาวด์ฟ้อนท์ตามเครื่องดนตรี"));
            let row = |ui: &mut egui::Ui, idx: usize, name: &str, map: &mut Vec<u8>| {
                ui.horizontal(|ui| {
                    ui.label(name);
                    let mut v = map[idx].min((n - 1) as u8);
                    egui::ComboBox::from_id_salt(("sfmap", idx)).width(60.0).selected_text(v.to_string()).show_ui(ui, |ui| {
                        for i in 0..n as u8 {
                            ui.selectable_value(&mut v, i, i.to_string());
                        }
                    });
                    map[idx] = v;
                });
            };
            row(ui, 128, t("กลอง (ช่อง 10)"), &mut cfg.sf_map);
            for (g, gname) in gm::GROUPS.iter().enumerate().take(16) {
                egui::CollapsingHeader::new(*gname).id_salt(("sfg", g)).show(ui, |ui| {
                    // set the whole family at once
                    ui.horizontal(|ui| {
                        ui.small(t("ทั้งกลุ่ม"));
                        for i in 0..n as u8 {
                            if ui.small_button(i.to_string()).clicked() {
                                cfg.sf_map[g * 8..g * 8 + 8].iter_mut().for_each(|m| *m = i);
                            }
                        }
                    });
                    for p in g * 8..g * 8 + 8 {
                        row(ui, p, &format!("{p} {}", gm::PROGRAMS[p]), &mut cfg.sf_map);
                    }
                });
            }
        });

        egui::CollapsingHeader::new(t("อุปกรณ์เสียงและ MIDI out")).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(t("อุปกรณ์เสียงออก"));
                let shown = if device.is_empty() { t("ค่าเริ่มต้นของระบบ").to_string() } else { device.clone() };
                egui::ComboBox::from_id_salt("dev").width(320.0).selected_text(shown).show_ui(ui, |ui| {
                    ui.selectable_value(device, String::new(), t("ค่าเริ่มต้นของระบบ"));
                    for d in devices {
                        ui.selectable_value(device, d.clone(), d);
                    }
                });
                if ui.small_button("⟳").on_hover_text(t("ค้นหาอุปกรณ์ใหม่")).clicked() {
                    action = Action::Rescan;
                }
            });
            ui.label(t("ส่งช่องสัญญาณออกไปเครื่องดนตรีภายนอก (MIDI out)"));
            if ports.is_empty() {
                ui.small(t("ไม่พบพอร์ต MIDI out"));
            }
            egui::Grid::new("midiout").num_columns(4).show(ui, |ui| {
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
        });
    });
    if action != Action::None {
        return action;
    }
    if *device != before_dev {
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
