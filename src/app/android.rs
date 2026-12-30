//! What a TV remote and a touch screen need that the desktop player does not: a menu for what sits
//! on function keys, Android's own text box, and the back and media keys.

use super::*;
use crate::theme::{MUTED, NAVY_2, TEXT};
use egui::RawInput;
use std::cell::RefCell;
use std::rc::Rc;

#[derive(Default, PartialEq)]
enum Menu {
    #[default]
    None,
    Main,
    /// Of the song selected in the queue.
    Song,
}

/// What a menu button does; most stand for a key of the desktop player.
enum Do {
    Key(Key, Modifiers),
    /// In the library, or on YouTube.
    Search(bool),
    /// The next genre to search in.
    Genre,
    Manage,
    Rhythms,
    Screens,
    /// Steps of 10 %.
    Zoom(f32),
    Donate,
    Exit,
}

#[derive(Default)]
pub(super) struct Tv {
    menu: Menu,
    /// The menu has just opened: its first button takes the focus.
    fresh: bool,
    /// A text field had the focus in the last frame.
    typing: bool,
    /// The screen was tapped in the last frame.
    tapped: bool,
    /// Waiting for a text field's content, which egui only gives away as a copy.
    copying: bool,
    /// Android's text box is open, for the search (true) or a text field. The song goes on behind it.
    asking: Option<(bool, std::thread::JoinHandle<Option<String>>)>,
    /// When the text box closed. The Enter that closed it can reach the player as well.
    answered: Option<std::time::Instant>,
    /// The focus moved out of view, so the wheel was turned for it.
    wheeled: bool,
    /// The slider that OK took hold of: the arrows change it.
    grabbed: Option<egui::Id>,
    /// What OK was pressed on while no popup was open: the button of the one that is open now.
    opener: Option<egui::Id>,
    /// The open popup closes in this frame, and its button gets the focus back.
    closing: bool,
    /// Where the open list is on the stage.
    panel: Option<Rect>,
    /// Events for the next frame.
    later: Vec<Event>,
    /// The song and whether it plays, as Java last heard: (title, artist, "1" or "0"); empty = nothing on.
    /// Last: whether there is something to see, on this screen or a second one.
    told: [String; 4],
    /// Of the small window above other apps: how much smaller the stage is drawn there.
    shrink: f32,
}

/// What `pause_all` stops.
static PLAYER: Mutex<Weak<Mutex<Player>>> = Mutex::new(Weak::new());

pub(super) fn playing(p: &Arc<Mutex<Player>>) {
    *PLAYER.lock().unwrap() = Arc::downgrade(p);
}

/// The song goes on behind another app: `MainActivity` keeps a service for it.
static KEEP: AtomicBool = AtomicBool::new(false);
/// The window is a small one above other apps.
pub static PIP: AtomicBool = AtomicBool::new(false);
/// What the buttons outside the window asked for (`command`).
static ASKED: Mutex<Vec<i32>> = Mutex::new(Vec::new());

/// The app itself, which has to be reached without eframe too: that rests while there is no window.
#[derive(Clone, Default)]
pub struct Hosted(Rc<RefCell<Option<(App, egui::Context)>>>);

impl Hosted {
    pub fn set(&self, app: App, ctx: egui::Context) {
        *self.0.borrow_mut() = Some((app, ctx));
    }

    /// The window is about to go.
    pub fn hide(&self) {
        media::HIDDEN.store(true, Ordering::Relaxed);
        if let Some((App { media: Some(m), .. }, _)) = &mut *self.0.borrow_mut() {
            m.hide();
        }
    }

    pub fn show(&self) {
        media::HIDDEN.store(false, Ordering::Relaxed);
        KEEP.store(false, Ordering::Relaxed);
    }

    /// One round without the window.
    pub fn run_hidden(&self) {
        if let Some((app, ctx)) = &mut *self.0.borrow_mut() {
            app.run(ctx);
        }
    }

    fn with(&self, f: impl FnOnce(&mut App)) {
        if let Some((app, _)) = &mut *self.0.borrow_mut() {
            f(app);
        }
    }
}

impl eframe::App for Hosted {
    fn on_exit(&mut self, gl: Option<&eframe::glow::Context>) {
        self.with(|a| a.on_exit(gl));
    }
    fn raw_input_hook(&mut self, ctx: &egui::Context, raw: &mut RawInput) {
        self.with(|a| a.raw_input_hook(ctx, raw));
    }
    fn logic(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        self.with(|a| a.logic(ctx, frame));
    }
    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        self.with(|a| a.ui(ui, frame));
    }
}

/// The song goes on without the window.
pub fn kept() -> bool {
    KEEP.load(Ordering::Relaxed)
}

/// Another app came to the front, or the service behind it ended. Without `keep`, stop singing there.
pub fn left(keep: bool) {
    KEEP.store(keep, Ordering::Relaxed);
    if !keep {
        pause_all();
    }
}

/// From the notification, a headset, or a TV remote: see `MainActivity`'s constants.
pub fn command(what: i32) {
    ASKED.lock().unwrap().push(what);
}

impl App {
    /// All there is in the small window above other apps: the stage, without what needs a touch.
    pub(super) fn draw_small(&mut self, ctx: &egui::Context) {
        let k = if self.tv.shrink > 0.0 { self.tv.shrink } else { 1.0 };
        let rect = Rect::from_min_size(Pos2::ZERO, ctx.content_rect().size() / k);
        let layer = egui::LayerId::new(egui::Order::Background, egui::Id::unique("small-stage"));
        ctx.set_transform_layer(layer, egui::emath::TSTransform::from_scaling(k));
        let mut ui = egui::Ui::new(ctx.clone(), layer.id, egui::UiBuilder::new().layer_id(layer).max_rect(rect));
        self.draw_stage(&mut ui, false);
    }

    /// The buttons outside the window, and what they show.
    pub(super) fn outside(&mut self) {
        let asked = std::mem::take(&mut *ASKED.lock().unwrap());
        for what in asked {
            match what {
                0 => self.set_playing(false),
                1 => self.set_playing(true),
                2 => self.skip(),
                _ => self.play_previous(),
            }
        }
        let tell = match &self.now {
            Some(n) => {
                let playing = self.media.as_ref().map(Media::playing).or_else(|| self.with_player(|p| p.playing));
                let seen = self.video.is_some() || self.share.watched();
                let flag = |on| String::from(if on { "1" } else { "0" });
                [n.song.title.clone(), n.song.artist.clone(), flag(playing == Some(true)), flag(seen)]
            }
            None => Default::default(),
        };
        if tell != self.tv.told {
            rfd::activity("song", &[&tell[0], &tell[1], &tell[2], &tell[3]]);
            self.tv.told = tell;
        }
    }
}

fn pause_all() {
    if let Some(p) = PLAYER.lock().unwrap().upgrade() {
        p.lock().unwrap().set_playing(false);
    }
    Media::pause_any();
}

/// Up to this size a SoundFont is read ahead, so that no note waits for the drive.
const READ_AHEAD: usize = 300 << 20;

/// Leave the samples in the file: SoundFonts are as big as a third of a TV's memory.
// shortcut: pulling out the USB drive that holds the SoundFont ends the app; copy it to the device if that matters
pub(super) fn map_sf(f: &std::fs::File) -> Result<rustysynth::SoundFont, String> {
    // SAFETY: nobody rewrites a SoundFont while it plays.
    let map = unsafe { memmap2::Mmap::map(f) }.map_err(|e| e.to_string())?;
    if map.len() <= READ_AHEAD && let Ok(mut f) = f.try_clone() {
        // reading it through fills the system's cache, which the map shares
        std::thread::spawn(move || std::io::copy(&mut f, &mut std::io::sink()));
    }
    rustysynth::SoundFont::mapped(map).map_err(|e| e.to_string())
}

/// Points along the screen's height: a TV is seen from across the room.
const TV_POINTS: f32 = 600.0;
/// Fewer than this do not hold the windows. A phone or tablet with more keeps Android's own size.
const PHONE_POINTS: f32 = 400.0;

fn press(key: Key, modifiers: Modifiers) -> Event {
    Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers }
}

/// Move the focus to the nearest widget that way, in the topmost window only; egui's own search also
/// looks behind it and misses what is not straight ahead.
fn move_focus(ctx: &egui::Context, key: Key, events: &mut Vec<Event>) {
    // (what is both clicked and dragged is a text or number field when it is one line high, else a timeline)
    let layers: Vec<_> = ctx.memory(|m| m.layer_ids().collect());
    let widgets: Vec<egui::WidgetRect> = ctx.viewport(|v| {
        let of = |l: &egui::LayerId| v.prev_pass.widgets.get_layer(*l).filter(|w| w.enabled && w.sense.is_focusable() && (!(w.sense.senses_click() && w.sense.senses_drag()) || w.rect.height() < 60.0)).copied().collect::<Vec<_>>();
        layers.iter().rev().filter(|l| l.order != egui::Order::Background).map(of).find(|v| !v.is_empty()).unwrap_or_default()
    });
    // not what holds others: a window's own frame
    let holds = |a: &egui::WidgetRect| widgets.iter().any(|b| b.id != a.id && a.rect.contains_rect(b.rect) && a.rect != b.rect);
    let widgets: Vec<_> = widgets.iter().filter(|w| !holds(w)).copied().collect();
    let focused = ctx.memory(|m| m.focused());
    let last = egui::Id::unique("tv-last-focus");
    let layer = widgets.first().map(|w| w.layer_id);
    let Some(cur) = widgets.iter().find(|w| Some(w.id) == focused) else {
        // the page changed under it: go on from the same place
        let was = ctx.data(|d| d.get_temp::<(egui::LayerId, Pos2)>(last)).filter(|l| Some(l.0) == layer).map(|l| l.1);
        let near = |w: &&egui::WidgetRect| was.map_or(f32::MAX, |p| w.rect.center().distance(p));
        if let Some(w) = widgets.iter().filter(|w| w.interact_rect.is_positive() && was.is_some()).min_by(|a, b| near(a).total_cmp(&near(b))) {
            ctx.memory_mut(|m| m.request_focus(w.id));
            return;
        }
        // the one nearest the window's corner: the tabs, a menu's first line
        let first = widgets.iter().filter(|w| w.interact_rect.is_positive()).min_by(|a, b| a.rect.min.to_vec2().length().total_cmp(&b.rect.min.to_vec2().length()));
        if let Some(w) = first {
            ctx.memory_mut(|m| m.request_focus(w.id));
        }
        return;
    };
    let upright = matches!(key, Key::ArrowUp | Key::ArrowDown);
    let forward = matches!(key, Key::ArrowDown | Key::ArrowRight);
    // along the arrow, then across it
    let span = |r: Rect| if upright { (r.y_range(), r.x_range()) } else { (r.x_range(), r.y_range()) };
    let (along, across) = span(cur.rect);
    let score = |w: &egui::WidgetRect| {
        let (a, c) = span(w.rect);
        let ahead = if forward { a.center() - along.center() } else { along.center() - a.center() };
        let gap = if forward { a.min - along.max } else { along.min - a.max };
        let aside = (c.min - across.max).max(across.min - c.max).max(0.0);
        let shown = !upright || w.interact_rect.width() > 0.0; // up and down stay among the columns in view
        (w.id != cur.id && shown && ahead > 1.0 && gap > -0.5 * along.span().min(a.span())).then_some(gap.max(0.0) + 3.0 * aside + if !upright && aside > 0.0 { 200.0 } else { 0.0 }) // sideways: from fader to fader
    };
    let next = widgets.iter().filter_map(|w| Some((score(w)?, w))).min_by(|a, b| a.0.total_cmp(&b.0)).map(|n| n.1);
    if let Some(w) = next {
        ctx.memory_mut(|m| m.request_focus(w.id));
        ctx.data_mut(|d| d.insert_temp(last, (w.layer_id, w.rect.center())));
    }
    let mut wheel = |at: Pos2, by: Vec2| {
        // presses in the same frame all count from where things were drawn last: the latest one holds
        events.retain(|e| !matches!(e, Event::MouseWheel { .. }));
        events.push(Event::PointerMoved(at));
        // `Start` makes it scroll at once: smoothed, the pointer is gone before it gets there
        events.extend([(egui::TouchPhase::Start, Vec2::ZERO), (egui::TouchPhase::Move, by)].map(|(phase, delta)| {
            Event::MouseWheel { unit: egui::MouseWheelUnit::Point, delta, phase, source: egui::MouseWheelSource::Unknown, modifiers: Modifiers::NONE }
        }));
    };
    let in_view = |w: &egui::WidgetRect| w.interact_rect.height() >= w.rect.height() - 1.0;
    // cut off at a side: turn the wheel just inside the edge that cuts it, until it is clear of it
    if let Some(w) = next.filter(|w| (!upright || in_view(w)) && w.interact_rect.width() < w.rect.width() - 1.0) {
        let (seen, y) = (w.interact_rect, w.rect.center().y);
        if seen.right() < w.rect.right() {
            wheel(Pos2::new(seen.right() - 4.0, y), Vec2::new(seen.right() - w.rect.right() - 40.0, 0.0));
        } else {
            wheel(Pos2::new(seen.left() + 4.0, y), Vec2::new(seen.left() - w.rect.left() + 40.0, 0.0));
        }
    }
    // out of view: turn the wheel, over a widget that is in view, until the next one is where that is
    if upright && next.is_none_or(|w| !in_view(w)) {
        let to = next.unwrap_or(cur).rect;
        let beside = |w: &&egui::WidgetRect| in_view(w) && w.rect.x_range().intersects(to.x_range());
        let far = |w: &egui::WidgetRect| (w.rect.center().y - to.center().y).abs();
        let near = widgets.iter().filter(beside).min_by(|a, b| far(a).total_cmp(&far(b)));
        let Some(seen) = Some(cur).filter(|w| in_view(w)).or(near) else { return };
        let by = next.map_or(if forward { -120.0 } else { 120.0 }, |w| seen.rect.center().y - w.rect.center().y);
        wheel(seen.interact_rect.center(), Vec2::new(0.0, by));
    }
}

/// OK was pressed on a line that opens a submenu of `opener`'s menu, instead of one that picks something.
fn submenu_opened(ctx: &egui::Context, opener: Option<egui::Id>) -> bool {
    use egui::containers::menu::{MenuState, SubMenu};
    let sub = ctx.memory(|m| m.focused()).map(SubMenu::id_from_widget_id);
    let below = |id: &egui::Id| MenuState::from_id(ctx, *id, |m| m.open_item);
    sub.is_some() && std::iter::successors(opener.map(|id| id.with("popup")), below).skip(1).any(|id| Some(id) == sub)
}

/// The focused slider, if the focus is on one.
fn slider(ctx: &egui::Context) -> Option<egui::Response> {
    let r = ctx.memory(|m| m.focused()).and_then(|id| ctx.read_response(id))?;
    (r.sense.senses_drag() && !r.sense.senses_click()).then_some(r)
}

/// A list over the stage, to be scrolled by finger; with a remote it follows the selected row. Returns the row tapped.
pub(super) fn stage_list(ui: &mut egui::Ui, id: &str, area: Rect, row: f32, n: usize, sel: usize, mut draw: impl FnMut(&egui::Painter, usize, Rect)) -> Option<usize> {
    let mut tapped = None;
    ui.scope_builder(egui::UiBuilder::new().max_rect(area).id_salt(id), |ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        let key = ui.scope_id().with("seen");
        let (seen, at) = ui.data(|d| d.get_temp::<(usize, f32)>(key)).unwrap_or((usize::MAX, 0.0));
        let mut list = egui::ScrollArea::vertical().max_height(area.height()).auto_shrink(false);
        if seen != sel {
            let top = sel as f32 * row;
            list = list.vertical_scroll_offset(at.min(top).max(top + row - area.height()).max(0.0));
        }
        let shown = list.show_rows(ui, row, n, |ui, range| {
            for i in range {
                let (r, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), row), STAGE_CLICK);
                let r = r.shrink2(Vec2::new(0.0, 2.0));
                if if touch() { resp.is_pointer_button_down_on() } else { i == sel } {
                    ui.painter().rect_filled(r, CornerRadius::same(6), ACCENT.gamma_multiply(0.6));
                }
                draw(ui.painter(), i, r);
                if resp.clicked() {
                    tapped = Some(i);
                }
            }
        });
        ui.data_mut(|d| d.insert_temp(key, (sel, shown.state.clamped_offset().y)));
    });
    tapped
}

impl App {
    pub(super) fn android_start(&mut self) {
        rfd::activity("setEnglish", &[if self.prefs.english { "1" } else { "0" }]);
    }

    /// Touch: the stage opens the menu; beside an open list it closes that.
    pub(super) fn android_tap(&mut self, ui: &egui::Ui) {
        let Some(p) = ui.ctx().read_response(ui.scope_id().with("stage")).filter(|r| r.clicked()).and_then(|r| r.interact_pointer_pos()) else { return };
        if self.overlay == Overlay::None {
            (self.tv.menu, self.tv.fresh) = (Menu::Main, true);
        } else if !self.tv.panel.is_some_and(|r| r.contains(p)) {
            self.tv.later.push(press(Key::Escape, Modifiers::NONE));
        } else if self.overlay == Overlay::Search {
            self.ask_search(); // its rows take their own taps: this is the heading
        }
    }

    pub(super) fn tap_queue(&mut self, tapped: Option<usize>, panel: Rect) {
        self.tv.panel = Some(panel);
        if let Some(i) = tapped {
            self.pl_sel = i;
            (self.tv.menu, self.tv.fresh) = (Menu::Song, true);
        }
    }

    /// The medley cut of a queued song, by finger: the nearer end goes where the bar is touched.
    pub(super) fn touch_medley(&mut self, ui: &mut egui::Ui, panel: Rect, track: Rect, (a, b, bars): (u32, u32, u32)) {
        self.tv.panel = Some(panel);
        let drag = ui.interact(track.expand2(Vec2::new(12.0, 22.0)), ui.scope_id().with("medley-track"), egui::Sense::click_and_drag());
        if let Some(p) = drag.interact_pointer_pos() {
            let bar = ((p.x - track.left()) / track.width() * bars as f32).round().clamp(0.0, bars as f32) as u32;
            self.overlay = if bar.abs_diff(a) <= bar.abs_diff(b) { Overlay::Medley(bar.min(b - 1), b, bars) } else { Overlay::Medley(a, bar.max(a + 1), bars) };
        }
        for (i, (label, key)) in [(t("บันทึก"), Key::Enter), (t("ยกเลิก"), Key::Escape)].into_iter().enumerate() {
            let at = Rect::from_min_size(Pos2::new(panel.left() + 20.0 + i as f32 * 128.0, panel.bottom() - 60.0), Vec2::new(120.0, 48.0));
            if ui.put(at, egui::Button::new(label)).clicked() {
                self.tv.later.push(press(key, Modifiers::NONE));
            }
        }
    }

    /// The songs found, as a list: the desktop shows one at a time, to be stepped through on a keyboard.
    pub(super) fn android_results(&mut self, ui: &mut egui::Ui, rect: Rect) {
        let (phone, row) = (touch(), 56.0);
        let top = rect.top() + if phone { 12.0 } else { 56.0 };
        // on a TV others go on singing from the lower half
        let bottom = if phone { rect.bottom() - 12.0 } else if self.now.is_some() { rect.top() + rect.height() * 0.58 } else { rect.bottom() - 40.0 };
        let w = (rect.width() - 48.0).min(900.0);
        let r = Rect::from_min_max(Pos2::new(rect.center().x - w / 2.0, top), Pos2::new(rect.center().x + w / 2.0, bottom));
        self.tv.panel = Some(r);
        let painter = ui.painter_at(rect);
        painter.rect(r, CornerRadius::same(14), PANEL, Stroke::new(2.0, ACCENT), egui::StrokeKind::Inside);
        let picking = self.picking_channel();
        let count = match self.results.len() {
            0 if self.mode == Mode::YouTube => String::new(),
            0 => t("ไม่พบเพลง").into(),
            n if phone => format!("{} {}", settings::thousands(n), if picking { t("ช่อง") } else { t("เพลง") }),
            n => format!("{} / {}", settings::thousands(self.sel + 1), settings::thousands(n)),
        };
        let head = r.top() + 28.0;
        let count = painter.text(Pos2::new(r.right() - 20.0, head), Align2::RIGHT_CENTER, count, FontId::proportional(16.0), Color32::from_gray(190));
        let line = |text: String, size: f32, color: Color32, width: f32| {
            let mut job = egui::text::LayoutJob::simple_singleline(text, FontId::proportional(size), color);
            job.wrap = egui::text::TextWrapping::truncate_at_width(width);
            painter.layout_job(job)
        };
        let asked = if self.query.trim().is_empty() { t("เพลงทั้งหมด").to_string() } else { self.query.clone() };
        let title = line(format!("{} [{}]  {asked}", t("ค้นหา"), self.search_label()), 21.0, GOLD, count.left() - r.left() - 40.0);
        painter.galley(Pos2::new(r.left() + 20.0, head - title.size().y / 2.0), title, GOLD);
        let hint = if picking { t("เลือกช่องที่จะค้นหา") } else if phone { t("แตะที่เพลง: เพิ่มเข้าคิว   ·   แตะแถบด้านบน: ค้นหาใหม่") } else { t("ขึ้น/ลง: เลือกเพลง   ·   OK: เพิ่มเข้าคิว   ·   ย้อนกลับ: ปิด") };
        painter.text(Pos2::new(r.left() + 20.0, r.bottom() - 18.0), Align2::LEFT_CENTER, hint, FontId::proportional(14.0), Color32::from_gray(170));
        let area = Rect::from_min_max(Pos2::new(r.left() + 10.0, r.top() + 54.0), Pos2::new(r.right() - 10.0, r.bottom() - 36.0));
        if self.results.is_empty() {
            let note = match self.yt_note.as_str() {
                _ if self.yt_rx.is_some() => t("กำลังค้นใน YouTube…"),
                "" if !self.prefs.yt_enabled || self.query.trim().is_empty() => "",
                "" if phone => t("แตะที่นี่เพื่อค้นคาราโอเกะ official ใน YouTube"),
                "" => t("กด OK เพื่อค้นคาราโอเกะ official ใน YouTube"),
                e => e,
            };
            painter.galley(area.min + Vec2::new(10.0, 10.0), painter.layout(note.into(), FontId::proportional(20.0), Color32::WHITE, area.width() - 60.0), Color32::WHITE);
            if self.yt_rx.is_some() {
                egui::Spinner::new().paint_at(ui, Rect::from_center_size(area.center(), Vec2::splat(32.0)));
            }
            if ui.interact(area, ui.scope_id().with("no-results"), STAGE_CLICK).clicked() {
                self.tv.later.push(press(Key::Enter, Modifiers::NONE));
            }
            return;
        }
        let tapped = stage_list(ui, "results", area, row, self.results.len(), self.sel, |p, i, rr| {
            let s = &self.results[i];
            let kind = if picking || s.kind == "YOUTUBE" { String::new() } else { s.kind.clone() };
            let kind = p.text(rr.right_center() - Vec2::new(12.0, 0.0), Align2::RIGHT_CENTER, kind, FontId::proportional(14.0), Color32::from_gray(190));
            let width = kind.left() - rr.left() - 28.0;
            let (title, by) = (line(named(s), 20.0, Color32::WHITE, width), line([s.artist.clone(), if s.key.is_empty() { String::new() } else { format!("{} {}", t("คีย์"), s.key) }].into_iter().filter(|x| !x.is_empty()).collect::<Vec<_>>().join("   ·   "), 15.0, Color32::from_gray(200), width));
            let y = rr.center().y - (title.size().y + by.size().y) / 2.0;
            let next = y + title.size().y;
            p.galley(Pos2::new(rr.left() + 12.0, y), title, Color32::WHITE);
            p.galley(Pos2::new(rr.left() + 12.0, next), by, Color32::WHITE);
        });
        if let Some(i) = tapped {
            self.sel = i;
            self.tv.later.push(press(Key::Enter, Modifiers::NONE));
        }
        if ui.input(|i| i.pointer.any_down()) {
            self.overlay_until = ui.input(|i| i.time) + self.overlay_secs(); // being scrolled
        }
    }

    pub(super) fn tv_menu_open(&self) -> bool {
        self.tv.menu != Menu::None
    }

    /// Nothing over the stage that takes keys.
    fn on_stage(&self) -> bool {
        !(self.tv_menu_open() || self.show_settings || self.manage.is_some() || self.rhythm_win.is_some() || self.screens_open || self.fx_open || self.mixer_open || self.synth_open || self.modal())
    }

    fn ask(&mut self, search: bool, old: String) {
        if self.tv.asking.is_none() {
            let title = if search { t("ค้นหาเพลง") } else { "" };
            self.tv.asking = Some((search, std::thread::spawn(move || rfd::ask_text(title, &old))));
        }
    }

    pub(super) fn ask_search(&mut self) {
        let old = if self.overlay == Overlay::Search { self.query.clone() } else { String::new() };
        self.ask(true, old);
    }

    /// What was typed in Android's text box arrives as if from a keyboard.
    fn poll_asking(&mut self, ctx: &egui::Context) {
        if self.tv.asking.is_some() {
            ctx.request_repaint_after(std::time::Duration::from_millis(50));
        }
        let Some((search, job)) = self.tv.asking.take_if(|a| a.1.is_finished()) else { return };
        self.tv.answered = Some(std::time::Instant::now());
        let Ok(Some(text)) = job.join() else { return };
        if search {
            self.overlay = Overlay::None;
            let online = self.mode == Mode::YouTube && !text.trim().is_empty() && !text.trim().starts_with('@');
            self.tv.later.push(Event::Paste(text));
            self.tv.later.extend(online.then(|| press(Key::Enter, Modifiers::NONE))); // the library is searched as one types
        } else {
            self.tv.later.extend([
                press(Key::A, Modifiers::COMMAND),
                if text.is_empty() { press(Key::Delete, Modifiers::NONE) } else { Event::Text(text) },
                press(Key::Enter, Modifiers::NONE),
            ]);
        }
    }

    pub(super) fn android_input(&mut self, ctx: &egui::Context, raw: &mut RawInput) {
        if let Some(h) = raw.screen_rect.map(|r| r.height() * ctx.zoom_factor()).filter(|h| *h > 0.0) {
            let fit = if touch() { (h / PHONE_POINTS).min(1.0) } else { h / TV_POINTS };
            let mut zoom = fit * self.prefs.ui_scale;
            if PIP.load(Ordering::Relaxed) {
                // the second screens' text is made at this size too, so it stays; the stage is shrunk instead (`draw_small`)
                let full = zoom.max(1.0 / ctx.native_pixels_per_point().unwrap_or(1.0));
                self.tv.shrink = zoom / full;
                zoom = full;
            }
            if (ctx.zoom_factor() - zoom).abs() > 0.01 {
                ctx.set_zoom_factor(zoom);
            }
        }
        self.poll_asking(ctx);
        let typing = std::mem::take(&mut self.tv.typing);
        let mut events = std::mem::take(&mut self.tv.later);
        if std::mem::take(&mut self.tv.wheeled) {
            events.push(Event::PointerGone); // or what it stopped over shows its tooltip
        }
        for ev in raw.events.drain(..) {
            let Event::Key { key, pressed, repeat, .. } = ev else {
                events.push(ev);
                continue;
            };
            if pressed && !repeat && matches!(key, Key::Enter | Key::BrowserBack) {
                if !egui::Popup::is_any_open(ctx) {
                    self.tv.opener = ctx.memory(|m| m.focused());
                } else {
                    // egui closes a combo box on a click, but not on a key; menus see to it themselves
                    self.tv.closing = key == Key::BrowserBack || self.tv.opener.is_some_and(|id| egui::ComboBox::is_open(ctx, id));
                }
            }
            let to = match key {
                Key::Enter if self.tv.asking.is_some() || self.tv.answered.is_some_and(|t| t.elapsed().as_millis() < 400) => continue,
                Key::BrowserBack if self.on_stage() && self.overlay == Overlay::None => {
                    if pressed {
                        (self.tv.menu, self.tv.fresh) = (Menu::Main, true);
                    }
                    continue;
                }
                Key::BrowserBack if self.tv.grabbed.is_some() => {
                    self.tv.grabbed = None;
                    continue;
                }
                Key::BrowserBack => Key::Escape,
                // the arrows walk past a slider until OK takes hold of it
                Key::Enter if !self.on_stage() && slider(ctx).is_some() => {
                    if pressed && !repeat {
                        self.tv.grabbed = if self.tv.grabbed.is_some() { None } else { ctx.memory(|m| m.focused()) };
                    }
                    continue;
                }
                Key::MediaPlayPause if self.now.is_some() => Key::F6,
                Key::MediaPlayPause => Key::F5,
                Key::MediaTrackNext => Key::F9,
                Key::MediaTrackPrevious => Key::F8,
                Key::MediaStop => Key::F7,
                Key::Enter if pressed && !repeat && typing => {
                    // the field answers in `android_text`
                    self.tv.copying = true;
                    events.extend([press(Key::A, Modifiers::COMMAND), Event::Copy]);
                    continue;
                }
                Key::Enter if pressed && !repeat && self.on_stage() && self.overlay == Overlay::None => {
                    self.ask_search();
                    continue;
                }
                Key::Enter if pressed && !repeat && self.on_stage() && self.overlay == Overlay::Playlist && self.pl_sel < self.pl_total() => {
                    (self.tv.menu, self.tv.fresh) = (Menu::Song, true);
                    continue;
                }
                // the end of a medley cut has Ctrl on the desktop
                Key::ArrowUp | Key::ArrowDown if self.on_stage() && matches!(self.overlay, Overlay::Medley(..)) => {
                    if pressed {
                        events.push(press(if key == Key::ArrowUp { Key::ArrowRight } else { Key::ArrowLeft }, Modifiers::COMMAND));
                    }
                    continue;
                }
                // a list goes up and down, and a page at a time sideways
                Key::ArrowUp | Key::ArrowDown | Key::ArrowLeft | Key::ArrowRight if self.on_stage() && self.overlay == Overlay::Search => {
                    if pressed {
                        let to = if matches!(key, Key::ArrowUp | Key::ArrowLeft) { Key::ArrowLeft } else { Key::ArrowRight };
                        let by = if matches!(key, Key::ArrowUp | Key::ArrowDown) { 1 } else { 5 };
                        events.extend(std::iter::repeat_n(press(to, Modifiers::NONE), by));
                    }
                    continue;
                }
                Key::ArrowUp | Key::ArrowDown | Key::ArrowLeft | Key::ArrowRight if !self.on_stage() => {
                    if pressed && self.tv.grabbed.is_some() {
                        events.push(ev);
                    } else if pressed {
                        move_focus(ctx, key, &mut events);
                        self.tv.wheeled = events.iter().any(|e| matches!(e, Event::MouseWheel { .. }));
                    }
                    continue;
                }
                k => k,
            };
            events.push(match ev {
                Event::Key { physical_key, pressed, repeat, modifiers, .. } => Event::Key { key: to, physical_key, pressed, repeat, modifiers },
                ev => ev,
            });
        }
        raw.events = events;
    }

    /// End of the frame: a focused text field opens Android's text box when it is tapped or OK is pressed.
    pub(super) fn android_text(&mut self, ctx: &egui::Context) {
        if std::mem::take(&mut self.tv.closing) && !submenu_opened(ctx, self.tv.opener) {
            egui::Popup::close_all(ctx);
            if let Some(id) = self.tv.opener.take() {
                ctx.memory_mut(|m| m.request_focus(id));
            }
        }
        self.tv.grabbed = self.tv.grabbed.filter(|id| ctx.memory(|m| m.has_focus(*id)));
        // with a remote something always has the focus, from the moment a window opens
        if !touch() && !self.on_stage() && ctx.memory(|m| m.focused()).is_none() {
            move_focus(ctx, Key::ArrowDown, &mut Vec::new());
        }
        // what the remote would press, clear from across the room; drawn over everything
        if let Some(r) = ctx.memory(|m| m.focused()).and_then(|id| ctx.read_response(id)).filter(|_| !self.on_stage()) {
            let p = ctx.layer_painter(egui::LayerId::new(egui::Order::Foreground, egui::Id::unique("tv-focus")));
            let held = self.tv.grabbed.is_some();
            p.rect_stroke(r.rect.expand(2.0), CornerRadius::same(8), Stroke::new(3.0, if held { ACCENT } else { GOLD }), egui::StrokeKind::Outside);
            if slider(ctx).is_some() {
                let tip = p.layout_no_wrap(if held { t("ลูกศร: ปรับค่า   ·   OK: เสร็จสิ้น") } else { t("กด OK เพื่อปรับค่า") }.into(), FontId::proportional(14.0), Color32::WHITE);
                let at = Rect::from_min_size(Pos2::new(r.rect.left(), r.rect.top() - tip.size().y - 16.0), tip.size() + Vec2::new(16.0, 8.0));
                p.rect_filled(at, CornerRadius::same(6), if held { ACCENT.gamma_multiply(0.95) } else { Color32::from_rgb(56, 48, 12) });
                p.galley(at.min + Vec2::new(8.0, 4.0), tip, Color32::WHITE);
            }
        }
        // taken away: Android would put up its keyboard at once, over the page and in the way of the arrows
        self.tv.typing = ctx.output_mut(|o| o.ime.take().is_some());
        // a frame after the tap, when a tap beside the field has taken its focus away
        let clicked = ctx.input(|i| i.pointer.any_click());
        if clicked {
            ctx.request_repaint();
        }
        if std::mem::replace(&mut self.tv.tapped, clicked) && self.tv.typing {
            self.tv.copying = true;
            self.tv.later.extend([press(Key::A, Modifiers::COMMAND), Event::Copy]);
            ctx.request_repaint();
            return;
        }
        if !self.tv.copying || !self.tv.later.is_empty() {
            return;
        }
        self.tv.copying = false;
        let old = ctx.output_mut(|o| {
            let i = o.commands.iter().position(|c| matches!(c, egui::OutputCommand::CopyText(_)))?;
            match o.commands.remove(i) {
                egui::OutputCommand::CopyText(s) => Some(s),
                _ => None,
            }
        });
        self.ask(false, old.unwrap_or_default());
        ctx.request_repaint();
    }

    /// The menu behind the back button (everything that sits on a function key), or of a queued song.
    pub(super) fn android_menu(&mut self, ctx: &egui::Context, now: f64) {
        if self.tv.menu == Menu::None {
            return;
        }
        if ctx.input(|i| i.key_pressed(Key::Escape)) && !self.tv.fresh {
            self.tv.menu = Menu::None;
            return;
        }
        let (ctrl, none) = (Modifiers::COMMAND, Modifiers::NONE);
        let queued = self.sel_queue().and_then(|i| self.queue.get(i));
        // (label, what it does, the menu stays open)
        let items: Vec<(String, Do, bool)> = if self.tv.menu == Menu::Song {
            let mut v = vec![(t("เล่นทันที").to_string(), Do::Key(Key::Enter, none), false), (t("ลบออกจากคิว").into(), Do::Key(Key::Delete, none), false)];
            if queued.is_some() {
                let key = queued.map_or(0, |s| s.transpose);
                v.extend([
                    (t("เลื่อนขึ้น").into(), Do::Key(Key::PageUp, none), true),
                    (t("เลื่อนลง").into(), Do::Key(Key::PageDown, none), true),
                    (format!("{} −1 ({key:+})", t("คีย์")), Do::Key(Key::ArrowDown, ctrl), true),
                    (format!("{} +1 ({key:+})", t("คีย์")), Do::Key(Key::ArrowUp, ctrl), true),
                ]);
                if self.medley {
                    v.push((t("ตัดช่วงเมดเลย์").into(), Do::Key(Key::Space, none), false));
                }
            }
            v
        } else {
            Vec::new()
        };
        let fresh = std::mem::take(&mut self.tv.fresh) && !touch();
        let mut picked = None;
        // the song's menu goes in pairs (up and down, −1 and +1)
        let w = ((ctx.content_rect().width() - 80.0) / 2.0 - 8.0).min(220.0);
        let main = if items.is_empty() { self.main_menu() } else { Vec::new() };
        let shown = egui::Modal::new(egui::Id::unique("tv-menu")).show(ctx, |ui| {
            ui.spacing_mut().item_spacing = Vec2::splat(8.0);
            if !main.is_empty() {
                picked = egui::Frame::new().inner_margin(6.0).show(ui, |ui| draw_main(ui, main, fresh)).inner;
                return;
            }
            let mut left = items.into_iter().enumerate().peekable();
            while left.peek().is_some() {
                ui.horizontal(|ui| {
                    for (i, (text, what, keep)) in left.by_ref().take(2) {
                        let b = ui.add_sized([w, 52.0], egui::Button::new(egui::RichText::new(text).size(18.0)));
                        if fresh && i == 0 {
                            b.request_focus();
                        }
                        if b.clicked() {
                            picked = Some((what, keep));
                        }
                    }
                });
            }
        });
        if shown.should_close() {
            self.tv.menu = Menu::None;
        }
        let Some((what, keep)) = picked else { return };
        if !keep {
            self.tv.menu = Menu::None;
        }
        match what {
            Do::Key(Key::F2 | Key::F10, _) if self.player.is_none() => self.toast(now, t(NO_SOUNDFONT)),
            Do::Key(k, m) => self.on_key(k, m, now, ctx),
            Do::Search(online) => {
                if (self.mode == Mode::YouTube) != online {
                    self.toggle_youtube(now);
                }
                self.ask_search();
            }
            Do::Genre => {
                self.genre = crate::genre::step(self.genre, 1);
                self.refresh_search();
            }
            Do::Manage => self.open_manage(),
            Do::Screens => self.screens_open = true,
            Do::Rhythms => self.rhythm_win = Some(Default::default()),
            Do::Zoom(by) => {
                self.prefs.ui_scale = ((self.prefs.ui_scale * 10.0 + by).round() / 10.0).clamp(0.6, 1.0);
                self.save_at = Some(now + 0.5);
                self.toast(now, format!("{} {:.0}%", t("ขนาดหน้าจอ"), self.prefs.ui_scale * 100.0));
            }
            Do::Donate => self.donate = qr_texture(ctx),
            Do::Exit => self.confirm_exit = true,
        }
        self.overlay_until = now + self.overlay_secs();
    }

    /// The main menu: a column for each kind of thing, five rows at most so that a phone shows it all.
    fn main_menu(&self) -> Vec<(&'static str, Vec<Row>)> {
        let (ctrl, none) = (Modifiers::COMMAND, Modifiers::NONE);
        let state = |on: bool| if on { t("เปิด") } else { t("ปิด") }.to_string();
        let playing = self.media.as_ref().map(Media::playing).or_else(|| self.with_player(|p| p.playing)).unwrap_or(false) && self.now.is_some();
        let key = self.media.as_ref().map(|m| m.transpose).or_else(|| self.with_player(|p| p.transpose)).unwrap_or(0);
        // shorter than on the stage: it goes between two buttons
        let tempo = match &self.media {
            Some(m) => format!("{:.0}%", m.speed * 100.0),
            None if self.now.is_none() => "-".into(),
            None => self.with_player(|p| p.bpm()).map_or("-".into(), |bpm| format!("{bpm:.0}")),
        };
        let vocal = match &self.media {
            Some(Media { vocal: Some(level), .. }) => format!("{level}%"),
            Some(m) if m.tracks.len() > 1 => format!("{}/{}", m.track, m.tracks.len()),
            _ => state(!self.vocal_off),
        };
        let go = |icon, text: &'static str, what| Row::One(Cell { icon, text: text.into(), value: String::new(), on: false }, what, false);
        let set = |icon, text: &'static str, value: String, on, what| Row::One(Cell { icon, text: text.into(), value, on }, what, true);

        let mut songs = vec![go("search", t("ค้นหาเพลง"), Do::Search(false))];
        if self.prefs.yt_enabled {
            songs.push(go("youtube", t("ค้นหาใน YouTube"), Do::Search(true)));
        }
        let genre = if self.genre.is_empty() { t("ทั้งหมด") } else { t(crate::genre::label(self.genre)) };
        let waiting = if self.queue.is_empty() { String::new() } else { self.queue.len().to_string() };
        songs.extend([
            Row::One(Cell { icon: "queue", text: t("คิวเพลง").into(), value: waiting, on: false }, Do::Key(Key::ArrowDown, none), false),
            set("filter", t("แนวเพลง"), genre.into(), !self.genre.is_empty(), Do::Genre),
            go("folder", t("จัดการรายการเพลง"), Do::Manage),
        ]);
        vec![
            (t("เลือกเพลง"), songs),
            (
                t("เพลงที่เล่น"),
                vec![
                    go(if playing { "pause" } else { "play" }, if playing { t("พักเพลง") } else { t("เล่นเพลง") }, Do::Key(if self.now.is_some() { Key::F6 } else { Key::F5 }, none)),
                    Row::Pair((t("เริ่มใหม่"), Do::Key(Key::Home, none)), (t("ถัดไป"), Do::Key(Key::F9, none))),
                    set("mic", t("เสียงร้อง"), vocal, false, Do::Key(Key::F1, none)),
                    Row::Step(format!("{} {key:+}", t("คีย์")), Do::Key(Key::Delete, none), Do::Key(Key::Insert, none)),
                    Row::Step(format!("{} {tempo}", t("เทมโป")), Do::Key(Key::ArrowLeft, ctrl), Do::Key(Key::ArrowRight, ctrl)),
                ],
            ),
            (
                t("เสียงและจังหวะ"),
                vec![
                    go("keys", t("ซินธ์มิกเซอร์"), Do::Key(Key::F10, none)),
                    go("faders", t("มิกเซอร์"), Do::Key(Key::F2, none)),
                    go("sparkle", t("เอฟเฟกต์"), Do::Key(Key::F3, none)),
                    Row::More(Cell { icon: "note", text: t("จังหวะ").into(), value: state(self.prefs.rhythm_on), on: self.prefs.rhythm_on }, Do::Key(Key::R, ctrl), Do::Rhythms),
                    set("loop", t("เมดเลย์"), state(self.medley), self.medley, Do::Key(Key::F4, none)),
                ],
            ),
            (
                t("เครื่องนี้"),
                vec![
                    go("screen", t("จอ 2"), Do::Screens),
                    go("gear", t("ตั้งค่า"), Do::Key(Key::F12, none)),
                    Row::Step(format!("{} {:.0}%", t("ขนาด"), self.prefs.ui_scale * 100.0), Do::Zoom(-1.0), Do::Zoom(1.0)),
                    go("heart", t("สนับสนุนโปรเจกต์"), Do::Donate),
                    go("exit", t("ออกจากโปรแกรม"), Do::Exit),
                ],
            ),
        ]
    }
}

struct Cell {
    icon: &'static str,
    text: String,
    /// What it is set to, at the right.
    value: String,
    on: bool,
}

/// One row of the main menu. The flag: the menu stays open.
enum Row {
    One(Cell, Do, bool),
    Pair((&'static str, Do), (&'static str, Do)),
    /// Less and more, around what is set.
    Step(String, Do, Do),
    /// A switch, and the window that has more of it.
    More(Cell, Do, Do),
}

fn draw_main(ui: &mut egui::Ui, columns: Vec<(&'static str, Vec<Row>)>, fresh: bool) -> Option<(Do, bool)> {
    const GAP: f32 = 8.0;
    let screen = ui.ctx().content_rect();
    let w = ((screen.width() - 64.0 - 3.0 * 14.0) / 4.0).min(230.0);
    let h = ((screen.height() - 64.0 - 5.0 * GAP) / 5.0).clamp(40.0, 52.0);
    let mut picked = None;
    let mut first = fresh;
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 14.0;
        for (title, rows) in columns {
            ui.vertical(|ui| {
                ui.set_width(w);
                ui.spacing_mut().item_spacing = Vec2::splat(GAP);
                ui.label(egui::RichText::new(title).size(14.0).strong().color(GOLD));
                for row in rows {
                    ui.horizontal(|ui| match row {
                        Row::One(cell, what, keep) => {
                            let b = draw_cell(ui, Vec2::new(w, h), &cell);
                            if std::mem::take(&mut first) {
                                b.request_focus();
                            }
                            if b.clicked() {
                                picked = Some((what, keep));
                            }
                        }
                        Row::Pair(a, b) => {
                            for (text, what) in [a, b] {
                                if ui.add_sized([(w - GAP) / 2.0, h], egui::Button::new(text)).clicked() {
                                    picked = Some((what, false));
                                }
                            }
                        }
                        Row::Step(text, less, more) => {
                            let all = Rect::from_min_size(ui.cursor().min, Vec2::new(w, h));
                            ui.painter().rect_filled(all, CornerRadius::same(6), NAVY_2);
                            ui.spacing_mut().item_spacing.x = 0.0;
                            if ui.add_sized([h, h], egui::Button::new(egui::RichText::new("−").size(22.0))).clicked() {
                                picked = Some((less, true));
                            }
                            ui.add_sized([w - 2.0 * h, h], egui::Label::new(egui::RichText::new(text).size(15.0)).truncate());
                            if ui.add_sized([h, h], egui::Button::new(egui::RichText::new("+").size(22.0))).clicked() {
                                picked = Some((more, true));
                            }
                        }
                        Row::More(cell, what, more) => {
                            if draw_cell(ui, Vec2::new(w - h - GAP, h), &cell).clicked() {
                                picked = Some((what, true));
                            }
                            if ui.add_sized([h, h], egui::Button::new(egui::RichText::new("…").size(22.0))).clicked() {
                                picked = Some((more, false));
                            }
                        }
                    });
                }
            });
        }
    });
    picked
}

/// A button with its icon in a column of its own and what it is set to at the right.
fn draw_cell(ui: &mut egui::Ui, size: Vec2, cell: &Cell) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(size, egui::Sense::click());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, format!("{} {}", cell.text, cell.value)));
    let look = *ui.style().interact(&resp);
    let p = ui.painter();
    // what most people open the menu for
    let fill = if cell.icon == "search" { ACCENT.gamma_multiply(0.75) } else { look.weak_bg_fill };
    p.rect(rect, look.corner_radius, fill, if cell.on { Stroke::new(1.5, ACCENT) } else { look.bg_stroke }, egui::StrokeKind::Inside);
    draw_sign(p, Pos2::new(rect.left() + 21.0, rect.center().y), cell.icon, if cell.icon == "search" { Color32::WHITE } else { MUTED });
    let line = |text: &str, color: Color32, max: f32| {
        let mut job = egui::text::LayoutJob::simple_singleline(text.into(), FontId::proportional(16.0), color);
        job.wrap = egui::text::TextWrapping::truncate_at_width(max);
        p.layout_job(job)
    };
    let text = line(&cell.text, TEXT, rect.width() - 48.0);
    let (left, width) = (rect.left() + 40.0, text.size().x);
    p.galley(Pos2::new(left, rect.center().y - text.size().y / 2.0), text, TEXT);
    if !cell.value.is_empty() {
        let value = line(&cell.value, if cell.on { ACCENT } else { MUTED }, (rect.right() - 10.0 - left - width - 8.0).max(0.0));
        p.galley(Pos2::new(rect.right() - 10.0 - value.size().x, rect.center().y - value.size().y / 2.0), value, MUTED);
    }
    resp
}

/// The menu's icons, drawn: the fonts on Android have none. In units of about a dp around `c`.
fn draw_sign(p: &egui::Painter, c: Pos2, name: &str, color: Color32) {
    let pen = Stroke::new(1.6, color);
    let at = |x: f32, y: f32| c + Vec2::new(x, y);
    let line = |points: &[(f32, f32)]| {
        p.add(egui::Shape::line(points.iter().map(|&(x, y)| at(x, y)).collect(), pen));
    };
    let closed = |points: &[(f32, f32)]| {
        p.add(egui::Shape::closed_line(points.iter().map(|&(x, y)| at(x, y)).collect(), pen));
    };
    let solid = |points: &[(f32, f32)]| {
        p.add(egui::Shape::convex_polygon(points.iter().map(|&(x, y)| at(x, y)).collect(), color, Stroke::NONE));
    };
    let frame = |x: f32, y: f32, x2: f32, y2: f32, round: u8| {
        p.rect_stroke(Rect::from_min_max(at(x, y), at(x2, y2)), CornerRadius::same(round), pen, egui::StrokeKind::Middle);
    };
    let turn = |n: usize, r: f32, i: usize| {
        let a = i as f32 / n as f32 * std::f32::consts::TAU;
        (r * a.cos(), r * a.sin())
    };
    match name {
        "search" => {
            p.circle_stroke(at(-1.5, -1.5), 5.5, pen);
            line(&[(2.5, 2.5), (7.5, 7.5)]);
        }
        "youtube" => {
            frame(-8.0, -6.0, 8.0, 6.0, 3);
            solid(&[(-2.0, -3.0), (3.5, 0.0), (-2.0, 3.0)]);
        }
        "queue" => {
            for y in [-5.0, 0.0, 5.0] {
                p.circle_filled(at(-7.0, y), 1.2, color);
                line(&[(-3.5, y), (8.0, y)]);
            }
        }
        "filter" => closed(&[(-7.5, -6.5), (7.5, -6.5), (2.0, 0.5), (2.0, 7.0), (-2.0, 4.5), (-2.0, 0.5)]),
        "folder" => closed(&[(-8.0, -6.0), (-2.5, -6.0), (-0.5, -3.5), (8.0, -3.5), (8.0, 6.0), (-8.0, 6.0)]),
        "play" => solid(&[(-5.0, -7.0), (7.0, 0.0), (-5.0, 7.0)]),
        "pause" => {
            solid(&[(-5.5, -6.5), (-1.5, -6.5), (-1.5, 6.5), (-5.5, 6.5)]);
            solid(&[(1.5, -6.5), (5.5, -6.5), (5.5, 6.5), (1.5, 6.5)]);
        }
        "mic" => {
            frame(-3.0, -8.0, 3.0, 2.0, 3);
            line(&(0..=8).map(|i| turn(16, 6.0, i)).collect::<Vec<_>>());
            line(&[(0.0, 6.0), (0.0, 8.5)]);
            line(&[(-3.5, 8.5), (3.5, 8.5)]);
        }
        "keys" => {
            frame(-8.0, -6.0, 8.0, 6.0, 1);
            for x in [-2.7, 2.7] {
                line(&[(x, 1.0), (x, 6.0)]);
                solid(&[(x - 1.6, -6.0), (x + 1.6, -6.0), (x + 1.6, 1.5), (x - 1.6, 1.5)]);
            }
        }
        "faders" => {
            for (x, y) in [(-6.0, 2.5), (0.0, -3.5), (6.0, 0.5)] {
                line(&[(x, -7.5), (x, 7.5)]);
                solid(&[(x - 2.6, y - 1.7), (x + 2.6, y - 1.7), (x + 2.6, y + 1.7), (x - 2.6, y + 1.7)]);
            }
        }
        "sparkle" => {
            let star = |x: f32, y: f32, r: f32| {
                let (s, n) = (r * 0.28, [(0.0, -1.0), (1.0, 0.0), (0.0, 1.0), (-1.0, 0.0)]);
                closed(&(0..4).flat_map(|i| [(x + n[i].0 * r, y + n[i].1 * r), (x + (n[i].0 + n[(i + 1) % 4].0) * s, y + (n[i].1 + n[(i + 1) % 4].1) * s)]).collect::<Vec<_>>());
            };
            star(-1.5, 1.5, 7.0);
            star(6.0, -5.5, 3.0);
        }
        "note" => {
            p.circle_filled(at(-5.0, 5.0), 2.6, color);
            p.circle_filled(at(4.5, 3.5), 2.6, color);
            line(&[(-2.9, 5.0), (-2.9, -6.0), (6.6, -7.5), (6.6, 3.5)]);
        }
        "loop" => {
            line(&[(-7.5, -0.5), (-7.5, -4.5), (7.0, -4.5)]);
            line(&[(4.0, -7.5), (7.5, -4.5), (4.0, -1.5)]);
            line(&[(7.5, 0.5), (7.5, 4.5), (-7.0, 4.5)]);
            line(&[(-4.0, 1.5), (-7.5, 4.5), (-4.0, 7.5)]);
        }
        "screen" => {
            frame(-8.0, -7.0, 8.0, 4.0, 2);
            line(&[(-4.0, 7.5), (4.0, 7.5)]);
        }
        "gear" => {
            p.circle_stroke(c, 2.6, pen);
            p.circle_stroke(c, 5.8, pen);
            for i in 0..8 {
                let (from, to) = (turn(8, 6.0, i), turn(8, 8.4, i));
                p.line_segment([at(from.0, from.1), at(to.0, to.1)], Stroke::new(2.6, color));
            }
        }
        "heart" => {
            // each half on its own: joined, the lines would stick out at both tips
            for side in [-1.0, 1.0] {
                let half = (0..=14).map(|i| {
                    let a = i as f32 / 14.0 * std::f32::consts::PI;
                    (side * 8.0 * a.sin().powi(3), -(6.5 * a.cos() - 2.5 * (2.0 * a).cos() - (3.0 * a).cos() - 0.5 * (4.0 * a).cos()))
                });
                line(&half.collect::<Vec<_>>());
            }
        }
        _ => {
            line(&[(1.0, -7.5), (-7.0, -7.5), (-7.0, 7.5), (1.0, 7.5)]);
            line(&[(-2.0, 0.0), (8.0, 0.0)]);
            line(&[(4.5, -3.5), (8.0, 0.0), (4.5, 3.5)]);
        }
    }
}
