//! The stage on other screens over the local network (`crate::share` draws and sends it), and the window for the second screens.

use super::*;
use crate::direct::{Direct, State};
#[cfg(not(target_os = "android"))]
use crate::share::Scene;
use crate::share::{self, Images, Server};
use crate::theme;
use egui::RichText;

#[derive(Default)]
pub(super) struct Share {
    on: bool,
    server: Option<Server>,
    error: String,
    /// The pixels of the textures on the stage, which egui itself keeps no copy of. Only filled while sharing.
    images: Images,
    /// When the next picture is due.
    next: f64,
    qr: HashMap<String, TextureHandle>,
    /// Over this computer's own Wi-Fi. Not saved: starting it may ask for the computer's password, so only when chosen.
    go_direct: bool,
    /// This computer's own Wi-Fi.
    direct: Option<Direct>,
}

impl Share {
    /// Make a texture, keeping its pixels when they are needed.
    pub(super) fn texture(&mut self, ctx: &egui::Context, name: String, img: egui::ColorImage) -> TextureHandle {
        let img = Arc::new(img);
        let tex = ctx.load_texture(name, egui::ImageData::Color(img.clone()), TextureOptions::LINEAR);
        self.keep(&tex, img);
        tex
    }

    pub(super) fn keep(&mut self, tex: &TextureHandle, img: Arc<egui::ColorImage>) {
        if !ANDROID && self.server.is_some() {
            self.images.insert(tex.id(), img);
        }
    }
}

fn address() -> Option<String> {
    crate::remote::local_ip().map(|ip| format!("http://{ip}:{}", share::PORT))
}

fn qr(ctx: &egui::Context, text: &str) -> Option<TextureHandle> {
    let code = qrcode::QrCode::new(text).ok()?;
    let (n, dark) = (code.width(), code.to_colors());
    let side = n + 8; // the white edge scanners need
    let mut px = vec![Color32::WHITE; side * side];
    for (i, _) in dark.iter().enumerate().filter(|(_, c)| **c == qrcode::Color::Dark) {
        px[(i / n + 4) * side + i % n + 4] = Color32::BLACK;
    }
    let img = egui::ColorImage::new([side, side], px);
    Some(ctx.load_texture("share-qr", img, TextureOptions::NEAREST))
}

/// While egui paints this frame, paint the shared stage beside it: only then are the textures at hand.
#[cfg(target_os = "android")]
fn draw_on_chip(ctx: &egui::Context, shapes: Vec<egui::ClippedPrimitive>, origin: Pos2, to: std::sync::mpsc::SyncSender<share::Stage>) {
    use crate::stage_gl::Stage;
    static STAGE: Mutex<Option<Result<Stage, String>>> = Mutex::new(None);
    let paint = eframe::egui_glow::CallbackFn::new(move |_, painter| {
        let mut stage = STAGE.lock().unwrap();
        let stage = stage.get_or_insert_with(|| Stage::new(painter.gl(), share::SIZE).inspect_err(|e| eprintln!("shared stage: {e}")));
        if let Ok(s) = stage
            && let Some(img) = s.draw(painter, &shapes, origin)
        {
            let _ = to.try_send(share::Stage::Picture(img));
        }
    });
    let rect = Rect::from_min_size(ctx.content_rect().min, Vec2::splat(1.0)); // of the window it leaves nothing changed
    ctx.layer_painter(egui::LayerId::background()).add(egui::PaintCallback { rect, callback: Arc::new(paint) });
}

#[cfg(target_os = "android")]
impl Share {
    /// Another screen shows the stage right now.
    pub(super) fn watched(&self) -> bool {
        self.server.as_ref().is_some_and(|s| s.viewers() > 0)
    }
}

impl App {
    /// Every frame: start or stop as the saved settings say, and draw the stage for whoever watches.
    pub(super) fn share_stage(&mut self, ctx: &egui::Context, now: f64) {
        let want = self.settings_saved.as_ref().map_or(&self.prefs, |s| &s.0).share;
        if self.share.on != want {
            self.share = Share { on: want, ..Default::default() };
            if want {
                match Server::start(share::PORT) {
                    Ok(s) => self.share.server = Some(s),
                    Err(e) => {
                        self.share.error = format!("{}: {e}", t("ส่งภาพไปจออื่นไม่ได้"));
                        self.toast(now, self.share.error.clone());
                    }
                }
                // made again, this time with their pixels kept
                self.tex.clear();
                self.bg = Bg::default();
            }
        }
        self.share_wifi(now);
        let Some(server) = &self.share.server else { return };
        if now < self.share.next || server.viewers() == 0 {
            return;
        }
        self.share.next = (self.share.next + 1.0 / share::FPS).max(now);

        // the same stage as the second screen's, in a layer that is taken away again before it is shown;
        // far to the left, where the mouse never is
        let origin = Pos2::new(-16384.0, 0.0);
        let rect = Rect::from_min_size(origin, Vec2::new(share::SIZE[0] as f32, share::SIZE[1] as f32));
        let layer = egui::LayerId::new(egui::Order::Background, egui::Id::unique("share-stage"));
        let mut ui = egui::Ui::new(ctx.clone(), layer.id, egui::UiBuilder::new().layer_id(layer).max_rect(rect));
        self.draw_stage(&mut ui, false);
        drop(ui);
        let list = ctx.graphics_mut(|g| std::mem::take(g.entry(layer)));
        let shapes = ctx.tessellate(list.all_entries().cloned().collect(), ctx.pixels_per_point());
        #[cfg(target_os = "android")]
        if let Some(s) = &self.share.server {
            draw_on_chip(ctx, shapes, origin, s.pictures());
        }
        #[cfg(not(target_os = "android"))]
        self.show_scene(ctx, shapes, origin);
    }

    #[cfg(not(target_os = "android"))]
    fn show_scene(&mut self, ctx: &egui::Context, shapes: Vec<egui::ClippedPrimitive>, origin: Pos2) {
        {
            let alive = ctx.tex_manager();
            let alive = alive.read();
            self.share.images.retain(|id, _| alive.meta(*id).is_some());
        }
        let mut images = self.share.images.clone();
        images.insert(egui::TextureId::default(), Arc::new(ctx.fonts(|f| f.image())));
        if let Some(s) = &self.share.server {
            s.show(Scene { shapes, images, origin });
        }
    }

    /// Start or stop this computer's own Wi-Fi, as chosen.
    fn share_wifi(&mut self, now: f64) {
        let saved = self.settings_saved.as_ref().map_or(&self.prefs, |s| &s.0);
        if !(self.share.go_direct && self.share.server.is_some()) {
            self.share.direct = None;
            return;
        }
        if let Some(d) = &self.share.direct {
            if matches!(*d.state.lock().unwrap(), State::Refused) {
                self.share.go_direct = false; // the next frame takes it down
                let why = if ANDROID { t("ไม่ได้รับสิทธิ์ตำแหน่ง จึงกลับไปส่งผ่านระบบเครือข่าย") } else { t("ไม่ได้ใส่รหัสผ่าน จึงกลับไปส่งผ่านระบบเครือข่าย") };
                self.toast(now, why);
            }
            return;
        }
        let mut password = saved.share_password.clone();
        // eight is the least Wi-Fi takes, and enough to type on a TV
        if password.len() != 8 {
            password = crate::remote::new_pin() + &crate::remote::new_pin();
            password.truncate(8);
            library::set_setting(&self.db, "share_password", &password);
            self.prefs.share_password.clone_from(&password);
            if let Some(s) = &mut self.settings_saved {
                s.0.share_password.clone_from(&password);
            }
        }
        self.share.direct = Some(Direct::start(password));
    }

    fn share_qr(&mut self, ui: &mut egui::Ui, text: &str) {
        if !self.share.qr.contains_key(text)
            && let Some(tex) = qr(ui.ctx(), text)
        {
            self.share.qr.insert(text.into(), tex);
        }
        if let Some(tex) = self.share.qr.get(text) {
            ui.add(egui::Image::new(tex).fit_to_exact_size(Vec2::splat(180.0)));
        }
    }

    /// The window "จอ 2": the second window for a screen on this computer, and the screens on the network.
    pub(super) fn screens_ui(&mut self, ctx: &egui::Context) {
        if self.show_settings {
            self.screens_open = false; // `prefs` is a draft there
        }
        if !self.screens_open {
            return;
        }
        let before = self.prefs.clone();
        let mut open = true;
        let window = egui::Window::new(t("จอ 2"))
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .default_width(540.0)
            .pivot(egui::Align2::CENTER_CENTER)
            .default_pos(ctx.content_rect().center());
        theme::full(ctx, window).show(ctx, |ui| {
            // as tall as what it holds, while the stage has room
            let room = if ANDROID { 0.0 } else { ctx.content_rect().height() - 120.0 };
            egui::ScrollArea::vertical().min_scrolled_height(room).show(ui, |ui| {
                ui.set_width(ui.available_width());
                if !ANDROID {
                    theme::section(ui, t("จอที่ต่อกับเครื่องนี้"));
                    ui.checkbox(&mut self.prefs.second_screen, t("เปิดหน้าต่างเนื้อร้องอีกหนึ่งหน้าต่าง"));
                    theme::help(ui, t("ลากไปยังจอที่สองหรือโปรเจกเตอร์ แล้วดับเบิลคลิกเพื่อแสดงเต็มจอ"));
                    ui.add_space(6.0);
                    ui.separator();
                }
                self.network_screens(ui);
            });
        });
        self.screens_open = open;
        if self.prefs != before {
            self.prefs.save(&self.db);
        }
    }

    fn network_screens(&mut self, ui: &mut egui::Ui) {
        let watching = self.share.server.as_ref().map_or(0, Server::viewers);
        if !ANDROID {
            theme::section(ui, t("จอผ่านเครือข่าย")); // the only part there, and a phone has no room to spare
        }
        ui.horizontal(|ui| {
            ui.checkbox(&mut self.prefs.share, t("ส่งภาพไปมือถือ แท็บเล็ต หรือทีวี"));
            if watching > 0 {
                theme::badge(ui, &format!("{} {watching} {}", t("กำลังดูอยู่"), t("เครื่อง")), theme::OK);
            }
        });
        if !(ANDROID && self.prefs.share) {
            theme::help(ui, t("เปิดดูได้จากเบราว์เซอร์ ไม่ต้องลงแอป มีแต่ภาพ ไม่มีเสียง และสั่งงานเครื่องนี้ไม่ได้"));
        }
        if !self.share.error.is_empty() {
            ui.label(RichText::new(&self.share.error).color(theme::DANGER));
        }
        if !self.prefs.share || self.share.server.is_none() {
            return; // it starts in the next frame
        }
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            ui.radio_value(&mut self.share.go_direct, false, t("ผ่านระบบเครือข่าย"));
            ui.add_space(20.0);
            ui.radio_value(&mut self.share.go_direct, true, t("ต่อตรงกับเครื่องนี้"));
        });
        if self.share.go_direct {
            if !ANDROID {
                theme::help(ui, t("สำหรับที่ที่ router อยู่ไกล ไม่มี router หรือมีแต่ 2.4 GHz ระบบอาจถามรหัสผ่านของเครื่องทุกครั้งที่เริ่ม"));
            }
            ui.add_space(6.0);
            self.direct_codes(ui);
            return;
        }
        let help = t("อุปกรณ์ต้องต่อ Wi-Fi เดียวกับเครื่องนี้ ถ้าภาพกระตุกให้ใช้คลื่น 5 GHz");
        if !ANDROID {
            theme::help(ui, help);
        }
        ui.add_space(6.0);
        if let Some(address) = address() {
            ui.horizontal(|ui| {
                self.share_qr(ui, &address);
                ui.add_space(12.0);
                ui.vertical(|ui| {
                    if ANDROID {
                        theme::help(ui, help); // no room above the code
                    } else {
                        ui.add_space(28.0);
                    }
                    ui.label(t("สแกน QR หรือพิมพ์ในเบราว์เซอร์"));
                    ui.label(RichText::new(&address).size(20.0).strong().color(theme::GOLD));
                    theme::help(ui, t("แตะที่ภาพเพื่อแสดงเต็มจอ"));
                });
            });
        } else {
            ui.label(RichText::new(t("เครื่องนี้ยังไม่ได้ต่อเครือข่าย")).color(theme::DANGER));
        }
    }

    /// The codes for this computer's own Wi-Fi: join it, then open the picture.
    fn direct_codes(&mut self, ui: &mut egui::Ui) {
        let (mut on, mut again) = (None, false);
        match self.share.direct.as_ref().map(|d| d.state.lock().unwrap()).as_deref() {
            Some(State::On(w)) => on = Some((w.code(), w.ssid.clone(), w.password.clone(), format!("http://{}:{}", w.ip, share::PORT))),
            Some(State::Failed(e)) => {
                ui.label(RichText::new(format!("{}: {e}", t("เปิด Wi-Fi ไม่ได้"))).color(theme::DANGER));
                again = ui.button(t("ลองใหม่")).clicked();
            }
            _ => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(t("กำลังเปิด Wi-Fi…"));
                });
            }
        }
        if again {
            self.share.direct = None; // `share_wifi` starts it anew
        }
        let Some((code, ssid, password, address)) = on else { return };
        // a phone's low screen has room beside a code, not under it
        let first = |ui: &mut egui::Ui| {
            ui.label(RichText::new(&ssid).strong().color(theme::GOLD));
            ui.label(format!("{} {password}", t("รหัสผ่าน")));
        };
        let second = |ui: &mut egui::Ui| {
            ui.label(RichText::new(&address).strong().color(theme::GOLD));
            theme::help(ui, t("แตะที่ภาพเพื่อแสดงเต็มจอ"));
        };
        let steps: [(_, _, &dyn Fn(&mut egui::Ui)); 2] = [(t("1. สแกนเพื่อต่อ Wi-Fi"), &code, &first), (t("2. สแกนเพื่อเปิดภาพ"), &address, &second)];
        ui.horizontal_top(|ui| {
            for (i, (title, code, more)) in steps.into_iter().enumerate() {
                if i > 0 {
                    ui.add_space(if ANDROID { 16.0 } else { 32.0 });
                }
                if ANDROID {
                    self.share_qr(ui, code);
                }
                ui.vertical(|ui| {
                    ui.label(RichText::new(title).strong());
                    if !ANDROID {
                        self.share_qr(ui, code);
                    }
                    more(ui);
                });
            }
        });
    }
}
