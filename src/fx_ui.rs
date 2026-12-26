//! Effects window (F3: master chain and bus groups) and the "sound & devices" section that
//! the settings window embeds (SoundFonts, SoundFont map, output device, MIDI out).

use crate::engine::{BusCfg, EngineCfg, FX_KINDS, FxSlot, Speaker};
use crate::i18n::t;
use crate::theme;
use crate::vst::{self, VstInfo};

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

/// What the FX chain editors need from the app, and what they ask it to do.
#[derive(Default)]
pub struct VstUi {
    pub plugins: Vec<VstInfo>,
    /// Open this plugin's editor: (instance, window title).
    pub open: Option<(u64, String)>,
    /// Open the settings page with the plugin list.
    pub manage: bool,
    /// The effect removed last, to put back: (its strip, place in the chain, effect, when).
    pub removed: Option<(Strip, usize, FxSlot, f64)>,
}

/// Whose effects: (is a bus, its index).
type Strip = (bool, usize);

impl VstUi {
    /// Take effect `i` out of a strip's chain; `undo_button` puts it back.
    pub fn remove(&mut self, ui: &egui::Ui, fx: &mut Vec<FxSlot>, strip: Strip, i: usize) {
        self.removed = Some((strip, i, fx.remove(i), ui.input(|i| i.time)));
    }

    /// Shown for a while after an effect was removed.
    pub fn undo_button(&mut self, ui: &mut egui::Ui, cfg: &mut EngineCfg) {
        let Some(((bus, s), i, slot, at)) = &self.removed else { return };
        let left = at + 10.0 - ui.input(|i| i.time);
        let fx = if *bus { cfg.buses.get_mut(*s).map(|b| &mut b.fx) } else { cfg.groups.get_mut(*s).map(|g| &mut g.fx) };
        let Some(fx) = fx.filter(|_| left > 0.0) else {
            self.removed = None;
            return;
        };
        ui.ctx().request_repaint_after(std::time::Duration::from_secs_f64(left));
        if ui.button(format!("{} {}", t("เลิกทำ: เอาออก"), slot_name(slot))).clicked() {
            fx.insert((*i).min(fx.len()), slot.clone());
            self.removed = None;
        }
    }
}

/// A plugin's own editor behind a button, or plain sliders when it has none.
/// `instrument`: it plays the strip's notes.
fn vst_params(ui: &mut egui::Ui, v: &mut vst::VstSlot, id: (Strip, usize), instrument: bool, vst: &mut VstUi) {
    let Some(p) = vst::get(v.id) else {
        let text = if instrument { t("เปิดปลั๊กอินนี้ไม่ได้ จึงเล่นด้วยซาวด์ฟ้อนท์แทน") } else { t("เปิดปลั๊กอินนี้ไม่ได้ เสียงจะผ่านไปโดยไม่มีเอฟเฟกต์นี้") };
        ui.colored_label(theme::DANGER, text);
        let why = if std::path::Path::new(&v.path).exists() { t("ไฟล์ยังอยู่ แต่ปลั๊กอินเปิดไม่สำเร็จ") } else { t("ไม่พบไฟล์") };
        theme::help(ui, &format!("{why}: {}", v.path));
        if let Some(p) = plugin_button(ui, t("ใช้ปลั๊กอินอื่นแทน…"), vst, instrument, None) {
            // the same plugin from another place keeps its settings
            let state = if p.uid == v.uid && p.name == v.name { std::mem::take(&mut v.state) } else { String::new() };
            *v = vst::VstSlot { state, ..p.slot() };
        }
        return;
    };
    if p.failing() {
        let text = if instrument { t("ปลั๊กอินคำนวณเสียงผิดพลาดกับค่าที่ตั้งอยู่ จึงไม่มีเสียง ลองปรับค่าอื่น") } else { t("ปลั๊กอินคำนวณเสียงผิดพลาดกับค่าที่ตั้งอยู่ เสียงจึงผ่านไปโดยไม่มีเอฟเฟกต์นี้ ลองปรับค่าอื่น") };
        ui.colored_label(theme::DANGER, text);
    }
    if p.has_editor() && ui.button(t("เปิดหน้าต่างปลั๊กอิน")).clicked() {
        vst.open = Some((v.id, v.name.clone()));
    }
    let sliders = |ui: &mut egui::Ui| {
        egui::Grid::new(("vstp", id)).num_columns(3).spacing([16.0, 6.0]).show(ui, |ui| {
            for i in 0..p.param_count() {
                let (name, mut value, shown) = p.param(i);
                ui.label(name);
                if ui.add(egui::Slider::new(&mut value, 0.0..=1.0).show_value(false)).changed() {
                    p.set_param(i, value);
                }
                ui.label(shown);
                ui.end_row();
            }
        });
    };
    if p.has_editor() {
        egui::CollapsingHeader::new(t("ปรับด้วยแถบเลื่อน")).id_salt(("vsts", id)).show(ui, sliders);
    } else {
        sliders(ui);
    }
}

pub fn slot_name(slot: &FxSlot) -> String {
    slot.vst.as_ref().map_or_else(|| t(slot.kind.name()).to_string(), |v| v.name.clone())
}

/// "+ effect" menu: built-in effects, and plugins by vendor.
pub fn add_menu(ui: &mut egui::Ui, label: &str, fx: &mut Vec<FxSlot>, vst: &mut VstUi) {
    ui.menu_button(label, |ui| {
        for k in FX_KINDS {
            if ui.button(t(k.name())).clicked() {
                fx.push(FxSlot::new(k));
                ui.close();
            }
        }
        if !crate::app::ANDROID {
            ui.separator();
        }
        if let Some(p) = plugin_button(ui, "VST", vst, false, None) {
            fx.push(FxSlot::plugin(&p));
        }
    });
}

/// A button that opens the listed effects, or instruments. Returns the one picked. `current`: marked in the list.
pub fn plugin_button(ui: &mut egui::Ui, label: &str, vst: &mut VstUi, instrument: bool, current: Option<&vst::VstSlot>) -> Option<VstInfo> {
    if cfg!(target_os = "android") {
        return None; // plugins are made for desktops
    }
    use egui::containers::menu::{MenuButton, MenuConfig, SubMenuButton, is_in_menu};
    // a click in the search box must not close it
    let config = MenuConfig::new().close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside);
    let list = |ui: &mut egui::Ui| plugin_list(ui, vst, instrument, current);
    let shown = if is_in_menu(ui) { SubMenuButton::new(label).config(config).ui(ui, list).1 } else { MenuButton::new(label).config(config).ui(ui, list).1 };
    shown.and_then(|r| r.inner)
}

fn plugin_list(ui: &mut egui::Ui, vst: &mut VstUi, instrument: bool, current: Option<&vst::VstSlot>) -> Option<VstInfo> {
    let mut pick = None;
    let mut list: Vec<&VstInfo> = vst.plugins.iter().filter(|p| p.instrument == instrument).collect();
    list.sort_by_cached_key(|p| p.name.to_lowercase());
    ui.set_min_width(260.0);
    if list.len() > 12 {
        // what was typed, and the last pass that showed it: a gap means the menu was opened anew
        let id = ui.scope_id().with("search");
        let pass = ui.ctx().cumulative_pass_nr();
        let (mut query, last) = ui.data(|d| d.get_temp::<(String, u64)>(id)).unwrap_or_default();
        if last + 1 < pass {
            query.clear();
        }
        let mut layout = theme::layouter(egui::TextStyle::Body.resolve(ui.style()), false);
        let edit = ui.add(theme::field(&mut query).hint_text(t("ค้นหา")).desired_width(260.0).layouter(&mut layout));
        if ui.memory(|m| m.focused().is_none()) {
            edit.request_focus(); // type right away
        }
        let q = query.trim().to_lowercase();
        list.retain(|p| p.name.to_lowercase().contains(&q) || p.vendor.to_lowercase().contains(&q));
        ui.data_mut(|d| d.insert_temp(id, (query, pass)));
    }
    egui::ScrollArea::vertical().max_height(380.0).show(ui, |ui| {
        for p in &list {
            // the same plugin may be listed in both formats
            let on = current.is_some_and(|c| c.path == p.path && c.uid == p.uid);
            let vendor = if p.vendor.is_empty() { t("ไม่ระบุผู้ผลิต") } else { &p.vendor };
            if ui.selectable_label(on, format!("{}  ({})", p.name, p.format())).on_hover_text(format!("{vendor}\n{}", p.path)).clicked() {
                pick = Some((*p).clone());
                ui.close();
            }
        }
    });
    if list.is_empty() {
        theme::help(ui, t("ไม่พบปลั๊กอิน"));
    }
    ui.separator();
    if ui.button(t("จัดการปลั๊กอิน…")).clicked() {
        vst.manage = true;
        ui.close();
    }
    pick
}

/// The plugin instrument of a group, above its effects.
pub fn vsti_panel(ui: &mut egui::Ui, v: &mut vst::VstSlot, strip: Strip, vst: &mut VstUi) {
    egui::Frame::new().fill(theme::NAVY_2).stroke(egui::Stroke::new(1.0, theme::ACCENT)).corner_radius(8).inner_margin(10).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new(&v.name).strong());
            theme::badge(ui, "VSTi", theme::ACCENT);
        });
        vst_params(ui, v, (strip, usize::MAX), true, vst);
    });
}

fn fx_params(ui: &mut egui::Ui, slot: &mut FxSlot, id: (Strip, usize)) {
    let params = slot.kind.params();
    if slot.kind.is_eq() {
        // 31 bands are wider than the window: scroll instead of widening it over the mixer
        egui::ScrollArea::horizontal().id_salt(("eq", id)).show(ui, |ui| {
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
pub fn chain(ui: &mut egui::Ui, fx: &mut Vec<FxSlot>, strip: Strip, can_edit_shape: bool, vst: &mut VstUi) {
    let (mut remove, mut up) = (None, None);
    let n = fx.len();
    for (i, slot) in fx.iter_mut().enumerate() {
        egui::Frame::new().fill(theme::NAVY_2).corner_radius(8).inner_margin(10).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                let name = slot_name(slot);
                ui.checkbox(&mut slot.on, egui::RichText::new(name).strong());
                if can_edit_shape {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button(t("เอาออก")).clicked() {
                            remove = Some(i);
                        }
                        // the sound runs through the effects from top to bottom
                        if ui.add_enabled(i + 1 < n, egui::Button::new(t("ลง"))).clicked() {
                            up = Some(i + 1);
                        }
                        if ui.add_enabled(i > 0, egui::Button::new(t("ขึ้น"))).clicked() {
                            up = Some(i);
                        }
                    });
                }
            });
            if let Some(v) = &mut slot.vst {
                vst_params(ui, v, (strip, i), false, vst);
            } else if slot.on {
                fx_params(ui, slot, (strip, i));
            }
        });
    }
    if let Some(i) = up {
        fx.swap(i - 1, i);
    }
    if let Some(i) = remove {
        vst.remove(ui, fx, strip, i);
    }
    if can_edit_shape {
        add_menu(ui, t("+ เพิ่มเอฟเฟกต์"), fx, vst);
    }
}

pub fn speaker_label(s: Speaker) -> &'static str {
    match s {
        Speaker::Stereo => t("สเตอริโอ"),
        Speaker::Mono => t("โมโน"),
        Speaker::Left => t("ลำโพงซ้าย"),
        Speaker::Right => t("ลำโพงขวา"),
    }
}

/// F3: effects only. `tab` 0 = master chain, 1 = bus groups. Returns true when `cfg` changed.
pub fn effects_window(ctx: &egui::Context, cfg: &mut EngineCfg, tab: &mut u8, open: &mut bool, vst: &mut VstUi) -> bool {
    let before = cfg.clone();
    let window = egui::Window::new(t("เอฟเฟกต์ (F3)"))
        .open(open)
        .collapsible(false)
        .default_size([880.0, 560.0])
        .pivot(egui::Align2::CENTER_CENTER)
        .default_pos(ctx.content_rect().center());
    theme::full(ctx, window)
        .show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.selectable_value(tab, 0, t("เสียงรวม"));
                ui.selectable_value(tab, 1, format!("{} ({})", t("บัสกรุ๊ป"), cfg.buses.len()));
                vst.undo_button(ui, cfg);
            });
            ui.separator();
            egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                if *tab == 0 {
                    theme::help(ui, t("เอฟเฟกต์สำหรับเสียงรวมก่อนส่งออกลำโพง"));
                    chain(ui, &mut cfg.master, (true, usize::MAX), false, vst);
                } else {
                    theme::help(ui, t("แต่ละบัสมีเอฟเฟกต์และลำโพงแยกกัน ช่องที่ไม่ได้อยู่ในบัสใดจะเล่นผ่านบัสหลัก"));
                    let mut remove = None;
                    for (bi, bus) in cfg.buses.iter_mut().enumerate() {
                        egui::Frame::new().stroke(egui::Stroke::new(1.0, theme::LINE)).corner_radius(10).inner_margin(12).show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.horizontal(|ui| {
                                let mut layout = crate::theme::layouter(egui::TextStyle::Body.resolve(ui.style()), false);
                                ui.add(theme::field(&mut bus.name).desired_width(150.0).layouter(&mut layout));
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
                                theme::help(ui, t("บัสหลัก: รับทุกช่องที่ไม่ได้อยู่ในบัสอื่น"));
                            }
                            chain(ui, &mut bus.fx, (true, bi), true, vst);
                        });
                        ui.add_space(6.0);
                    }
                    if let Some(i) = remove {
                        cfg.buses.remove(i);
                        vst.removed = None;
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

/// Settings › sound & devices: output device, MIDI out (SoundFonts have their own page).
pub fn sound_section(ui: &mut egui::Ui, cfg: &mut EngineCfg, device: &mut String, devices: &[String], ports: &[String]) -> Action {
    let before = cfg.clone();
    let before_dev = device.clone();
    let mut action = Action::None;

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
        theme::help(ui, t("ไม่พบอุปกรณ์ MIDI out เชื่อมต่อคีย์บอร์ดหรือซินธ์ แล้วกด \"ค้นหาอุปกรณ์ใหม่\""));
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
    } else if cfg.midi_out != before.midi_out {
        Action::MidiOuts
    } else if *cfg != before {
        Action::Tweak
    } else {
        Action::None
    }
}
