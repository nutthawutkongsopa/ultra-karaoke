//! Full-screen, keyboard-driven karaoke stage (eXtreme Karaoke-style workflow):
//! type anywhere to search, overlays pop up and hide themselves.

use crate::library::{self, Mode, Song};
use crate::lyrics::{self, Renderer};
use crate::ncn::Line;
use crate::player::Player;
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use egui::{Align2, Color32, CornerRadius, Event, FontId, Key, Modifiers, Pos2, Rect, Stroke, TextureHandle, TextureOptions, Vec2};
use rusqlite::Connection;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

const OVERLAY_SECS: f64 = 5.0;
const TOAST_SECS: f64 = 2.5;
const PANEL: Color32 = Color32::from_rgba_premultiplied(6, 10, 32, 225);
const ACCENT: Color32 = Color32::from_rgb(70, 140, 255);
const GOLD: Color32 = Color32::from_rgb(255, 205, 70);

struct Tex {
    unsung: TextureHandle,
    sung: TextureHandle,
    char_x: Vec<f32>,
    size: Vec2, // physical px
}

struct Scan {
    progress: Arc<AtomicUsize>,
    job: JoinHandle<Result<usize, String>>,
}

#[derive(PartialEq)]
enum Overlay {
    None,
    Search,
    Playlist,
}

struct Now {
    song: Song,
    lines: Vec<Line>,
    vocal_ch: u8,
}

pub struct App {
    db: Connection,
    db_path: PathBuf,
    // search overlay
    query: String,
    mode: Mode,
    results: Vec<Song>,
    sel: usize,
    pre_key: i32,
    // playlist
    queue: Vec<Song>,
    pl_sel: usize,
    history: Vec<Song>,
    overlay: Overlay,
    overlay_until: f64,
    toast: Option<(String, f64)>,
    detail_until: f64,
    now: Option<Now>,
    player: Option<Arc<Mutex<Player>>>,
    _stream: Option<cpal::Stream>,
    volume: f32,
    vocal_off: bool,
    renderer: Renderer,
    tex: HashMap<String, Tex>,
    scan: Option<Scan>,
    show_settings: bool,
    sf_path: String,
    dirs: String,
}

fn start_audio(sf_path: &str) -> Result<(Arc<Mutex<Player>>, cpal::Stream), String> {
    let mut f = std::io::BufReader::new(std::fs::File::open(sf_path).map_err(|e| format!("SoundFont {sf_path}: {e}"))?);
    let sf = Arc::new(rustysynth::SoundFont::new(&mut f).map_err(|e| format!("SoundFont: {e}"))?);
    let device = cpal::default_host().default_output_device().ok_or("no audio output device")?;
    let supported = device.default_output_config().map_err(|e| e.to_string())?;
    let format = supported.sample_format();
    let config: cpal::StreamConfig = supported.into();
    let channels = config.channels as usize;
    let player = Arc::new(Mutex::new(Player::new(&sf, config.sample_rate)?));
    let p = player.clone();
    let err = |e| eprintln!("audio: {e}");
    let stream = match format {
        cpal::SampleFormat::F32 => device.build_output_stream(
            config,
            move |out: &mut [f32], _: &cpal::OutputCallbackInfo| p.lock().unwrap().fill(out, channels),
            err,
            None,
        ),
        cpal::SampleFormat::I16 => {
            let mut buf = Vec::new();
            device.build_output_stream(
                config,
                move |out: &mut [i16], _: &cpal::OutputCallbackInfo| {
                    buf.resize(out.len(), 0.0);
                    p.lock().unwrap().fill(&mut buf, channels);
                    for (o, s) in out.iter_mut().zip(&buf) {
                        *o = (s.clamp(-1.0, 1.0) * i16::MAX as f32) as i16;
                    }
                },
                err,
                None,
            )
        }
        f => return Err(format!("unsupported audio sample format {f}")),
    }
    .map_err(|e| e.to_string())?;
    stream.play().map_err(|e| e.to_string())?;
    Ok((player, stream))
}

/// egui has no Thai glyphs; borrow a system Thai font for the UI text.
fn install_thai_font(ctx: &egui::Context, r: &mut Renderer) {
    const WANT: [&str; 7] =
        ["Noto Sans Thai", "Noto Sans Thai UI", "Leelawadee UI", "Leelawadee", "Tahoma", "IBM Plex Sans Thai", "Garuda"];
    let db = r.fonts.db_mut();
    let id = WANT.iter().find_map(|w| db.faces().find(|f| f.families.iter().any(|(n, _)| n == w)).map(|f| f.id));
    let Some((data, index)) = id.and_then(|id| db.with_face_data(id, |d, i| (d.to_vec(), i))) else { return };
    let mut fonts = egui::FontDefinitions::default();
    let mut fd = egui::FontData::from_owned(data);
    fd.index = index;
    fonts.font_data.insert("thai".into(), Arc::new(fd));
    for fam in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
        fonts.families.entry(fam).or_default().push("thai".into());
    }
    ctx.set_fonts(fonts);
}

fn mmss(s: f64) -> String {
    let s = s.max(0.0) as u64;
    format!("{}:{:02}", s / 60, s % 60)
}

fn key_label(key: &str, t: i32) -> String {
    match (key.is_empty(), t) {
        (true, 0) => "-".into(),
        (true, t) => format!("{t:+}"),
        (false, 0) => key.into(),
        (false, t) => format!("{key} ({t:+})"),
    }
}

impl App {
    pub fn new(cc: &eframe::CreationContext) -> Self {
        let dir = library::data_dir();
        let _ = std::fs::create_dir_all(&dir);
        let db_path = dir.join("library.db");
        let db = library::open(&db_path).expect("open library db");
        let mut renderer = Renderer::new();
        install_thai_font(&cc.egui_ctx, &mut renderer);
        // the app's own data dir doubles as an eXtreme-style root (Data/, Songs/MIDI/..., SoundFont/)
        library::make_layout(&dir);
        let mut dirs = library::get_setting(&db, "song_dirs");
        if dirs.is_empty() {
            dirs = dir.to_string_lossy().into_owned();
        }
        let mut sf_path = library::get_setting(&db, "soundfont");
        if sf_path.is_empty() {
            let from_roots = dirs.lines().find_map(|d| library::root_soundfont(std::path::Path::new(d.trim())));
            sf_path = from_roots
                .map(|p| p.to_string_lossy().into_owned())
                .or_else(|| {
                    ["/usr/share/sounds/sf2/default-GM.sf2", "/usr/share/soundfonts/default.sf2"]
                        .into_iter()
                        .find(|p| std::path::Path::new(p).exists())
                        .map(str::to_string)
                })
                .unwrap_or_default();
        }
        let mut app = App {
            show_settings: library::count(&db) == 0,
            db,
            db_path,
            query: String::new(),
            mode: Mode::All,
            results: Vec::new(),
            sel: 0,
            pre_key: 0,
            queue: Vec::new(),
            pl_sel: 0,
            history: Vec::new(),
            overlay: Overlay::None,
            overlay_until: 0.0,
            toast: None,
            detail_until: 0.0,
            now: None,
            player: None,
            _stream: None,
            volume: 0.8,
            vocal_off: false,
            renderer,
            tex: HashMap::new(),
            scan: None,
            sf_path,
            dirs,
        };
        app.restart_audio();
        // files given on the command line (or "open with") are queued straight away
        for a in std::env::args_os().skip(1) {
            match library::song_of(std::path::Path::new(&a)) {
                Some(s) => app.enqueue(s),
                None => app.toast(0.0, format!("เปิดไม่ได้: {}", a.to_string_lossy())),
            }
        }
        app
    }

    fn toast(&mut self, now: f64, msg: impl Into<String>) {
        self.toast = Some((msg.into(), now + TOAST_SECS));
    }

    fn restart_audio(&mut self) {
        self._stream = None;
        self.player = None;
        if self.sf_path.is_empty() {
            self.toast(0.0, "ยังไม่ได้เลือก SoundFont (.sf2) กด F12 เพื่อตั้งค่า");
            return;
        }
        match start_audio(&self.sf_path) {
            Ok((p, s)) => {
                p.lock().unwrap().set_volume(self.volume);
                self.player = Some(p);
                self._stream = Some(s);
            }
            Err(e) => self.toast(0.0, e),
        }
    }

    fn with_player<R>(&self, f: impl FnOnce(&mut Player) -> R) -> Option<R> {
        self.player.as_ref().map(|p| f(&mut p.lock().unwrap()))
    }

    fn play_next(&mut self) {
        if let Some(n) = self.now.take() {
            self.history.push(n.song);
        }
        self.tex.clear();
        while !self.queue.is_empty() {
            let song = self.queue.remove(0);
            match library::load(&song) {
                Ok(l) => {
                    let (t, mute) = (song.transpose, self.vocal_off.then_some(l.vocal_ch));
                    self.with_player(|p| {
                        p.load(l.midi);
                        p.set_transpose(t);
                        p.set_mute(mute);
                    });
                    self.now = Some(Now { song, lines: l.lines, vocal_ch: l.vocal_ch });
                    self.detail_until = f64::INFINITY; // title card until the first lyric
                    return;
                }
                Err(e) => self.toast(0.0, format!("{}: {e}", song.title)),
            }
        }
        self.with_player(|p| p.stop());
    }

    fn play_previous(&mut self) {
        let Some(prev) = self.history.pop() else { return };
        if let Some(n) = self.now.take() {
            self.queue.insert(0, n.song);
        }
        self.queue.insert(0, prev);
        self.play_next();
    }

    fn stop(&mut self) {
        if let Some(n) = self.now.take() {
            self.history.push(n.song);
        }
        self.with_player(|p| p.stop());
    }

    fn enqueue(&mut self, s: Song) {
        self.queue.push(s);
        if self.now.is_none() {
            self.play_next();
        }
    }

    fn start_scan(&mut self) {
        let dirs: Vec<PathBuf> = self.dirs.lines().map(str::trim).filter(|l| !l.is_empty()).map(PathBuf::from).collect();
        let progress = Arc::new(AtomicUsize::new(0));
        let (pr, path) = (progress.clone(), self.db_path.clone());
        let job = std::thread::spawn(move || {
            let mut db = library::open(&path).map_err(|e| e.to_string())?;
            library::scan(&mut db, &dirs, &pr).map_err(|e| e.to_string())
        });
        self.scan = Some(Scan { progress, job });
    }

    fn research(&mut self) {
        self.results = library::search(&self.db, &self.query, self.mode, 500);
        self.sel = 0;
        self.pre_key = 0;
    }

    fn change_key(&mut self, d: i32, t: f64) {
        match self.overlay {
            Overlay::Search => self.pre_key = (self.pre_key + d).clamp(-12, 12),
            Overlay::Playlist => {
                if let Some(s) = self.queue.get_mut(self.pl_sel) {
                    s.transpose = (s.transpose + d).clamp(-12, 12);
                }
            }
            Overlay::None => {
                if let Some(k) = self.with_player(|p| {
                    let k = p.transpose + d;
                    p.set_transpose(k);
                    p.transpose
                }) {
                    self.toast(t, format!("คีย์เพลง {k:+}"));
                }
            }
        }
    }

    /// Keyboard map (HandyKaraoke / eXtreme Karaoke style).
    fn handle_input(&mut self, ctx: &egui::Context) {
        let (events, t) = ctx.input(|i| (i.events.clone(), i.time));
        for ev in events {
            let before = self.overlay_until;
            match ev {
                Event::Text(s) => {
                    if s == "*" && self.overlay != Overlay::Search {
                        self.vocal_off = !self.vocal_off;
                        let ch = self.now.as_ref().map(|n| n.vocal_ch);
                        let off = self.vocal_off;
                        self.with_player(|p| p.set_mute(if off { ch } else { None }));
                        self.toast(t, if off { "เสียงร้องนำ: ปิด" } else { "เสียงร้องนำ: เปิด" });
                        continue;
                    }
                    if s.trim().is_empty() && self.overlay != Overlay::Search {
                        continue; // Space = song detail (handled as key)
                    }
                    if self.overlay != Overlay::Search {
                        self.query.clear();
                    }
                    self.query.push_str(&s);
                    self.overlay = Overlay::Search;
                    self.research();
                    self.overlay_until = t + OVERLAY_SECS;
                }
                Event::Key { key, pressed: true, modifiers: m, .. } => self.on_key(key, m, t, ctx),
                _ => {}
            }
            if self.overlay_until == before && self.overlay != Overlay::None {
                // any other key while an overlay is open keeps it alive
                self.overlay_until = self.overlay_until.max(t + OVERLAY_SECS);
            }
        }
        if self.overlay != Overlay::None && t > self.overlay_until {
            self.overlay = Overlay::None;
        }
    }

    fn on_key(&mut self, key: Key, m: Modifiers, t: f64, ctx: &egui::Context) {
        let ctrl = m.command;
        match (key, &self.overlay) {
            (Key::Escape, _) => self.overlay = Overlay::None,
            (Key::F11, _) => {
                let fs = ctx.input(|i| i.viewport().fullscreen.unwrap_or(false));
                ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(!fs));
            }
            (Key::F12, _) => self.show_settings = !self.show_settings,
            (Key::F5 | Key::Home, _) => {
                if self.now.is_none() {
                    self.play_next();
                } else {
                    self.with_player(|p| p.playing = true);
                }
            }
            (Key::F6, _) => {
                self.with_player(|p| p.playing = !p.playing);
            }
            (Key::F7 | Key::End, _) => self.stop(),
            (Key::F8, _) => self.play_previous(),
            (Key::F9, _) => self.play_next(),
            (Key::Space, Overlay::None) => self.detail_until = t + 4.0,
            (Key::ArrowUp | Key::ArrowDown, _) if ctrl => self.ctrl_updown(if key == Key::ArrowUp { 1 } else { -1 }, t),
            (Key::ArrowLeft | Key::ArrowRight, Overlay::None) if ctrl => {
                let d = if key == Key::ArrowRight { 0.05 } else { -0.05 };
                if let Some(s) = self.with_player(|p| {
                    p.speed = (p.speed + d).clamp(0.5, 1.5);
                    p.speed
                }) {
                    self.toast(t, format!("เทมโป {:.0}%", s * 100.0));
                }
            }
            (Key::Insert, _) => self.change_key(1, t),
            // ←/→ with nothing open: browse the whole library
            (Key::ArrowLeft | Key::ArrowRight, Overlay::None) => {
                self.query.clear();
                self.overlay = Overlay::Search;
                self.research();
                self.overlay_until = t + OVERLAY_SECS;
            }
            // search
            (Key::ArrowRight, Overlay::Search) => {
                self.sel = (self.sel + 1).min(self.results.len().saturating_sub(1));
                self.pre_key = 0;
            }
            (Key::ArrowLeft, Overlay::Search) => {
                self.sel = self.sel.saturating_sub(1);
                self.pre_key = 0;
            }
            (Key::Delete, Overlay::Search | Overlay::None) => self.change_key(-1, t),
            (Key::Tab, Overlay::Search) => {
                self.mode = self.mode.next();
                self.research();
            }
            (Key::Backspace, Overlay::Search) => {
                self.query.pop();
                self.research();
            }
            (Key::Enter, Overlay::Search) => {
                if let Some(mut s) = self.results.get(self.sel).cloned() {
                    s.transpose = self.pre_key;
                    self.toast(t, format!("เพิ่มเข้าคิว: {} {}", s.code, s.title));
                    self.enqueue(s);
                }
                self.overlay = Overlay::None;
            }
            // playlist
            (Key::ArrowUp | Key::ArrowDown, Overlay::None | Overlay::Search) => {
                self.overlay = Overlay::Playlist;
                self.pl_sel = self.pl_sel.min(self.queue.len().saturating_sub(1));
                self.overlay_until = t + OVERLAY_SECS;
            }
            (Key::ArrowUp, Overlay::Playlist) => self.pl_sel = self.pl_sel.saturating_sub(1),
            (Key::ArrowDown, Overlay::Playlist) => self.pl_sel = (self.pl_sel + 1).min(self.queue.len().saturating_sub(1)),
            (Key::Delete, Overlay::Playlist) => {
                if self.pl_sel < self.queue.len() {
                    self.queue.remove(self.pl_sel);
                    self.pl_sel = self.pl_sel.min(self.queue.len().saturating_sub(1));
                }
            }
            (Key::PageUp, Overlay::Playlist) if self.pl_sel > 0 && self.pl_sel < self.queue.len() => {
                self.queue.swap(self.pl_sel, self.pl_sel - 1);
                self.pl_sel -= 1;
            }
            (Key::PageDown, Overlay::Playlist) if self.pl_sel + 1 < self.queue.len() => {
                self.queue.swap(self.pl_sel, self.pl_sel + 1);
                self.pl_sel += 1;
            }
            (Key::Enter, Overlay::Playlist) if self.pl_sel < self.queue.len() => {
                let s = self.queue.remove(self.pl_sel);
                self.queue.insert(0, s);
                self.overlay = Overlay::None;
                self.play_next();
            }
            _ => {}
        }
    }

    fn ctrl_updown(&mut self, d: i32, t: f64) {
        if self.overlay == Overlay::None {
            self.volume = (self.volume + d as f32 * 0.05).clamp(0.0, 1.5);
            let v = self.volume;
            self.with_player(|p| p.set_volume(v));
            self.toast(t, format!("ระดับเสียง {:.0}", v * 100.0));
        } else {
            self.change_key(d, t);
        }
    }

    // ---------- drawing ----------

    fn text_tex(&mut self, ctx: &egui::Context, id: String, text: &str, px: f32, max_w: f32) -> &Tex {
        let ppp = ctx.pixels_per_point();
        let key = format!("{id}|{}|{}", (px * ppp) as u32, (max_w * ppp) as u32);
        self.tex.entry(key).or_insert_with(|| {
            let r = self.renderer.render(text, px * ppp, max_w * ppp);
            let img = |d: &[u8]| egui::ColorImage::from_rgba_unmultiplied([r.w, r.h], d);
            Tex {
                unsung: ctx.load_texture(format!("{id}u"), img(&r.unsung), TextureOptions::LINEAR),
                sung: ctx.load_texture(format!("{id}s"), img(&r.sung), TextureOptions::LINEAR),
                char_x: r.char_x,
                size: Vec2::new(r.w as f32, r.h as f32),
            }
        })
    }

    fn draw_stage(&mut self, ui: &mut egui::Ui) {
        let rect = ui.max_rect();
        let ctx = ui.ctx().clone();
        let painter = ui.painter_at(rect);
        let t = ctx.input(|i| i.time);
        let ppp = ctx.pixels_per_point();

        // background: vertical gradient
        let mut mesh = egui::Mesh::default();
        let (top, bottom) = (Color32::from_rgb(10, 14, 48), Color32::from_rgb(40, 8, 60));
        mesh.colored_vertex(rect.left_top(), top);
        mesh.colored_vertex(rect.right_top(), top);
        mesh.colored_vertex(rect.right_bottom(), bottom);
        mesh.colored_vertex(rect.left_bottom(), bottom);
        mesh.add_triangle(0, 1, 2);
        mesh.add_triangle(0, 2, 3);
        painter.add(mesh);

        let (tick, playing, transpose, speed, elapsed, duration, ppq) = self
            .with_player(|p| (p.tick(), p.playing, p.transpose, p.speed, p.elapsed, p.duration(), p.ppq()))
            .unwrap_or((0, false, 0, 1.0, 0.0, 0.0, 96));

        // status strip (top-right): key / tempo / vocal / volume
        let status = format!(
            "คีย์ {transpose:+}   เทมโป {:.0}%   เสียงร้อง {}   ระดับเสียง {:.0}{}",
            speed * 100.0,
            if self.vocal_off { "ปิด" } else { "เปิด" },
            self.volume * 100.0,
            if self.now.is_some() && !playing { "   ⏸ พัก" } else { "" }
        );
        painter.text(rect.right_top() + Vec2::new(-20.0, 16.0), Align2::RIGHT_TOP, status, FontId::proportional(18.0), Color32::from_gray(190));

        let Some(now) = &self.now else {
            let n = library::count(&self.db);
            painter.text(rect.center() - Vec2::new(0.0, 170.0), Align2::CENTER_CENTER, "ULTRA KARAOKE", FontId::proportional(64.0), GOLD);
            painter.text(rect.center() - Vec2::new(0.0, 100.0), Align2::CENTER_CENTER,
                "พิมพ์รหัสเพลง ชื่อเพลง หรือชื่อศิลปินได้เลย", FontId::proportional(28.0), Color32::WHITE);
            painter.text(rect.center() - Vec2::new(0.0, 55.0), Align2::CENTER_CENTER,
                format!("{n} เพลงในคลัง   ·   ←→ ดูรายชื่อเพลง   ·   ↑↓ คิวเพลง   ·   F11 เต็มจอ   ·   F12 ตั้งค่า"),
                FontId::proportional(18.0), Color32::from_gray(170));
            self.draw_overlays(ui, rect, t);
            return;
        };
        let (song, lines, first) = (now.song.clone(), now.lines.clone(), now.lines.first().map_or(u32::MAX, Line::start));

        // song header (top-left)
        painter.text(rect.left_top() + Vec2::new(24.0, 14.0), Align2::LEFT_TOP, format!("{}  {}", song.code, song.title),
            FontId::proportional(26.0), Color32::WHITE);
        painter.text(rect.left_top() + Vec2::new(24.0, 48.0), Align2::LEFT_TOP,
            format!("{}   ·   คีย์ {}", if song.artist.is_empty() { "-" } else { &song.artist }, key_label(&song.key, transpose)),
            FontId::proportional(18.0), Color32::from_gray(190));

        // title card: before the first lyric, or on Space
        if tick < first.saturating_sub(ppq) || t < self.detail_until && self.detail_until.is_finite() {
            let w = rect.width() * 0.8;
            let c = rect.center() - Vec2::new(0.0, rect.height() * 0.15);
            let tt = self.text_tex(&ctx, "title".into(), &song.title, 72.0, w);
            let (id, size) = (tt.unsung.id(), tt.size / ppp);
            painter.image(id, Rect::from_center_size(c, size), Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
            painter.text(c + Vec2::new(0.0, size.y * 0.5 + 24.0), Align2::CENTER_CENTER,
                format!("{}   ·   คีย์ {}", song.artist, key_label(&song.key, transpose)), FontId::proportional(28.0), GOLD);
        }
        if tick >= first && self.detail_until.is_infinite() {
            self.detail_until = 0.0;
        }

        // lyrics: two alternating slots
        let cur = lines.iter().rposition(|l| l.start() <= tick);
        let base = cur.unwrap_or(0);
        let px = (rect.height() * 0.1).clamp(28.0, 110.0);
        let margin = 40.0;
        let max_w = rect.width() - 2.0 * margin;
        let mut slot_y = [0.0f32; 2];
        for idx in [base, base + 1] {
            let Some(line) = lines.get(idx) else { continue };
            if line.text.trim().is_empty() {
                continue;
            }
            let tx = self.text_tex(&ctx, format!("l{idx}"), &line.text, px, max_w);
            let size = tx.size / ppp;
            let top = idx % 2 == 0;
            let y = rect.bottom() - if top { rect.height() * 0.40 } else { rect.height() * 0.22 };
            slot_y[idx % 2] = y;
            let x = if top { rect.left() + margin } else { rect.right() - margin - size.x };
            let r = Rect::from_min_size(Pos2::new(x, y), size);
            let uv = Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0));
            painter.image(tx.unsung.id(), r, uv, Color32::WHITE);
            let wx = lyrics::wipe_x(&line.ticks, &tx.char_x, tick) / ppp;
            if wx > 0.0 {
                let clip = Rect::from_min_max(r.min, Pos2::new(r.min.x + wx, r.max.y)).intersect(rect);
                painter.with_clip_rect(clip).image(tx.sung.id(), r, uv, Color32::WHITE);
            }
        }

        // count-in dots before a line that follows a long instrumental gap
        let next = cur.map_or(0, |c| c + 1);
        if let Some(nl) = lines.get(next) {
            let prev_end = cur.and_then(|c| lines[c].ticks.iter().rev().find(|&&x| x != u32::MAX).copied()).unwrap_or(0);
            let gap = nl.start().saturating_sub(prev_end);
            let left = nl.start().saturating_sub(tick);
            if nl.start() != u32::MAX && (cur.is_none() || gap > 8 * ppq) && left <= 4 * ppq && left > 0 {
                let dots = left.div_ceil(ppq).min(4);
                let x0 = if next % 2 == 0 { rect.left() + margin } else { rect.right() - margin - 4.0 * 34.0 };
                let y = slot_y[next % 2].max(rect.bottom() - rect.height() * 0.40) - 22.0;
                for d in 0..dots {
                    painter.circle_filled(Pos2::new(x0 + 14.0 + d as f32 * 34.0, y), 11.0, GOLD);
                }
            }
        }

        // progress (click to seek) + time
        let bar = Rect::from_min_max(Pos2::new(rect.left() + 24.0, rect.bottom() - 26.0), Pos2::new(rect.right() - 140.0, rect.bottom() - 20.0));
        let frac = if duration > 0.0 { (elapsed / duration).clamp(0.0, 1.0) as f32 } else { 0.0 };
        painter.rect_filled(bar, CornerRadius::same(3), Color32::from_white_alpha(40));
        painter.rect_filled(Rect::from_min_max(bar.min, Pos2::new(bar.left() + bar.width() * frac, bar.bottom())), CornerRadius::same(3), ACCENT);
        painter.text(Pos2::new(rect.right() - 24.0, bar.center().y), Align2::RIGHT_CENTER,
            format!("{} / {}", mmss(elapsed), mmss(duration)), FontId::monospace(16.0), Color32::from_gray(200));
        let resp = ui.interact(bar.expand(8.0), ui.scope_id().with("seek"), egui::Sense::click_and_drag());
        if let Some(pos) = resp.interact_pointer_pos().filter(|_| resp.clicked() || resp.dragged()) {
            let f = ((pos.x - bar.left()) / bar.width()).clamp(0.0, 1.0);
            self.with_player(|p| {
                let target = (p.end_tick() as f32 * f) as u32;
                p.seek(target);
            });
        }

        self.draw_overlays(ui, rect, t);
    }

    fn draw_overlays(&mut self, ui: &mut egui::Ui, rect: Rect, t: f64) {
        let painter = ui.painter_at(rect);
        match self.overlay {
            Overlay::Search => {
                let w = (rect.width() * 0.7).min(900.0);
                let r = Rect::from_center_size(Pos2::new(rect.center().x, rect.bottom() - 190.0), Vec2::new(w, 200.0));
                painter.rect(r, CornerRadius::same(14), PANEL, Stroke::new(2.0, ACCENT), egui::StrokeKind::Inside);
                let p = r.left_top() + Vec2::new(24.0, 18.0);
                painter.text(p, Align2::LEFT_TOP, format!("ค้นหา [{}]  {}_", self.mode.label(), self.query), FontId::proportional(24.0), GOLD);
                painter.text(r.right_top() + Vec2::new(-24.0, 22.0), Align2::RIGHT_TOP,
                    if self.results.is_empty() { "ไม่พบเพลง".into() } else { format!("{} / {}", self.sel + 1, self.results.len()) },
                    FontId::proportional(18.0), Color32::from_gray(180));
                if let Some(s) = self.results.get(self.sel) {
                    painter.text(p + Vec2::new(0.0, 46.0), Align2::LEFT_TOP, format!("{}   {}", s.code, s.title), FontId::proportional(34.0), Color32::WHITE);
                    painter.text(p + Vec2::new(0.0, 94.0), Align2::LEFT_TOP,
                        format!("{}   ·   คีย์ {}   ·   {}", if s.artist.is_empty() { "-" } else { &s.artist }, key_label(&s.key, self.pre_key), s.kind),
                        FontId::proportional(20.0), Color32::from_gray(200));
                }
                painter.text(r.left_bottom() + Vec2::new(24.0, -14.0), Align2::LEFT_BOTTOM,
                    "←/→ เลือก   Tab โหมดค้นหา   Ins/Del คีย์   Enter เพิ่มเข้าคิว   Esc ปิด", FontId::proportional(15.0), Color32::from_gray(150));
            }
            Overlay::Playlist => {
                let row = 34.0;
                let h = (90.0 + row * self.queue.len().max(1) as f32).min(rect.height() - 160.0);
                let r = Rect::from_min_size(Pos2::new(rect.right() - 520.0, rect.top() + 90.0), Vec2::new(496.0, h));
                painter.rect(r, CornerRadius::same(14), PANEL, Stroke::new(2.0, ACCENT), egui::StrokeKind::Inside);
                painter.text(r.left_top() + Vec2::new(20.0, 14.0), Align2::LEFT_TOP, format!("คิวเพลง ({})", self.queue.len()), FontId::proportional(22.0), GOLD);
                if self.queue.is_empty() {
                    painter.text(r.left_top() + Vec2::new(20.0, 52.0), Align2::LEFT_TOP, "ยังไม่มีเพลงในคิว", FontId::proportional(18.0), Color32::from_gray(170));
                }
                let visible = ((h - 90.0) / row) as usize;
                let first = self.pl_sel.saturating_sub(visible.saturating_sub(1));
                for (i, s) in self.queue.iter().enumerate().skip(first).take(visible) {
                    let y = r.top() + 50.0 + (i - first) as f32 * row;
                    let rr = Rect::from_min_size(Pos2::new(r.left() + 10.0, y), Vec2::new(r.width() - 20.0, row - 4.0));
                    if i == self.pl_sel {
                        painter.rect_filled(rr, CornerRadius::same(6), ACCENT.gamma_multiply(0.6));
                    }
                    painter.text(rr.left_center() + Vec2::new(10.0, 0.0), Align2::LEFT_CENTER,
                        format!("{}. {}  {}", i + 1, s.code, s.title), FontId::proportional(18.0), Color32::WHITE);
                    painter.text(rr.right_center() - Vec2::new(10.0, 0.0), Align2::RIGHT_CENTER,
                        key_label(&s.key, s.transpose), FontId::proportional(16.0), GOLD);
                }
                painter.text(r.left_bottom() + Vec2::new(20.0, -12.0), Align2::LEFT_BOTTOM,
                    "Enter เล่นทันที  Del ลบ  PgUp/PgDn ย้าย  Ctrl+↑↓ คีย์", FontId::proportional(14.0), Color32::from_gray(150));
            }
            Overlay::None => {}
        }
        if let Some((msg, until)) = &self.toast {
            if t < *until || *until <= TOAST_SECS {
                let g = painter.layout_no_wrap(msg.clone(), FontId::proportional(24.0), Color32::WHITE);
                let r = Rect::from_center_size(Pos2::new(rect.center().x, rect.top() + 110.0), g.size() + Vec2::new(40.0, 20.0));
                painter.rect_filled(r, CornerRadius::same(20), PANEL);
                painter.galley(r.min + Vec2::new(20.0, 10.0), g, Color32::WHITE);
            }
            if *until <= TOAST_SECS {
                // queued before the first frame: start its clock now
                self.toast = Some((msg.clone(), t + TOAST_SECS));
            } else if t >= *until {
                self.toast = None;
            }
        }
    }

    fn settings_ui(&mut self, ctx: &egui::Context) {
        let mut open = self.show_settings;
        egui::Window::new("ตั้งค่า (F12)").open(&mut open).default_width(520.0).show(ctx, |ui| {
            ui.label("โฟลเดอร์เพลง บรรทัดละโฟลเดอร์");
            ui.small("โฟลเดอร์หลักแบบ eXtreme (มี Data/SONG.DBF และ Songs/MIDI/NCN, Songs/MIDI/EMK) จะอ่านรายชื่อเพลงจาก SONG.DBF \
                      ส่วนโฟลเดอร์อื่นจะสแกนหา EMK, NCN และ KAR ทีละไฟล์");
            ui.add(egui::TextEdit::multiline(&mut self.dirs).desired_rows(4).desired_width(f32::INFINITY));
            if let Some(s) = &self.scan {
                ui.label(format!("กำลังสแกน... {} ไฟล์", s.progress.load(Ordering::Relaxed)));
            } else if ui.button("สแกนเพลง").clicked() {
                library::set_setting(&self.db, "song_dirs", &self.dirs);
                self.start_scan();
            }
            ui.separator();
            ui.label("SoundFont (.sf2)");
            ui.horizontal(|ui| {
                ui.add(egui::TextEdit::singleline(&mut self.sf_path).desired_width(380.0));
                if ui.button("ใช้").clicked() {
                    library::set_setting(&self.db, "soundfont", &self.sf_path);
                    self.restart_audio();
                }
            });
            ui.separator();
            ui.label("ปุ่มลัด: พิมพ์เพื่อค้นหา · ↑↓ คิวเพลง · Ins/Del คีย์ · Ctrl+↑↓ ระดับเสียง · Ctrl+←→ เทมโป · \
                      * เปิด/ปิดเสียงร้องนำ · Space รายละเอียดเพลง · F5 เล่น · F6 พัก · F7 หยุด · F8 เพลงก่อน · F9 เพลงถัดไป · F11 เต็มจอ");
        });
        self.show_settings = open;
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let t = ctx.input(|i| i.time);
        if self.scan.as_ref().is_some_and(|s| s.job.is_finished()) {
            let s = self.scan.take().unwrap();
            let msg = match s.job.join() {
                Ok(Ok(n)) => format!(
                    "สแกนเสร็จ: ได้ {n} เพลง จาก {} ไฟล์{}",
                    s.progress.load(Ordering::Relaxed),
                    if n == 0 { " (ไม่มีไฟล์ไหนเป็นเพลงที่สมบูรณ์)" } else { "" }
                ),
                Ok(Err(e)) => format!("สแกนไม่สำเร็จ: {e}"),
                Err(_) => "สแกนไม่สำเร็จ".into(),
            };
            self.toast(t, msg);
        }
        let done = self.with_player(|p| p.finished() && p.tick() > p.end_tick() + p.ppq() * 2).unwrap_or(false);
        if done && self.now.is_some() {
            self.play_next();
        }
        if !self.show_settings {
            self.handle_input(&ctx);
        } else if ctx.input(|i| i.key_pressed(Key::F12)) {
            self.show_settings = false;
        }

        egui::CentralPanel::default().frame(egui::Frame::NONE).show(ui, |ui| self.draw_stage(ui));
        self.settings_ui(&ctx);
        if self.now.is_some() || self.scan.is_some() {
            ctx.request_repaint();
        } else {
            ctx.request_repaint_after(std::time::Duration::from_millis(250)); // overlay/toast timeouts
        }
    }
}
