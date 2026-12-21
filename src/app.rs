use crate::library::{self, Song};
use crate::lyrics::{self, Renderer};
use crate::ncn::Line;
use crate::player::Player;
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use egui::{Color32, Key, Pos2, Rect, TextureHandle, TextureOptions, Vec2};
use rusqlite::Connection;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

struct LineTex {
    unsung: TextureHandle,
    sung: TextureHandle,
    char_x: Vec<f32>,
    size: Vec2, // physical px
}

struct Scan {
    progress: Arc<AtomicUsize>,
    job: JoinHandle<Result<usize, String>>,
}

pub struct App {
    db: Connection,
    db_path: PathBuf,
    query: String,
    results: Vec<Song>,
    selected: usize,
    queue: Vec<Song>,
    now: Option<(Song, Vec<Line>)>,
    player: Option<Arc<Mutex<Player>>>,
    _stream: Option<cpal::Stream>,
    volume: f32,
    renderer: Renderer,
    tex: HashMap<(usize, u32), LineTex>,
    status: String,
    scan: Option<Scan>,
    show_settings: bool,
    sf_path: String,
    dirs: String,
}

fn start_audio(sf_path: &str) -> Result<(Arc<Mutex<Player>>, cpal::Stream), String> {
    let mut f = std::fs::File::open(sf_path).map_err(|e| format!("SoundFont {sf_path}: {e}"))?;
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

impl App {
    pub fn new(cc: &eframe::CreationContext) -> Self {
        let dir = library::data_dir();
        let _ = std::fs::create_dir_all(&dir);
        let db_path = dir.join("library.db");
        let db = library::open(&db_path).expect("open library db");
        let mut renderer = Renderer::new();
        install_thai_font(&cc.egui_ctx, &mut renderer);
        let mut sf_path = library::get_setting(&db, "soundfont");
        if sf_path.is_empty() {
            sf_path = ["/usr/share/sounds/sf2/default-GM.sf2", "/usr/share/soundfonts/default.sf2"]
                .into_iter()
                .find(|p| std::path::Path::new(p).exists())
                .unwrap_or_default()
                .to_string();
        }
        let dirs = library::get_setting(&db, "song_dirs");
        let mut app = App {
            show_settings: dirs.is_empty(),
            status: format!("{} เพลงในคลัง", library::count(&db)),
            db,
            db_path,
            query: String::new(),
            results: Vec::new(),
            selected: 0,
            queue: Vec::new(),
            now: None,
            player: None,
            _stream: None,
            volume: 0.8,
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
                None => app.status = format!("เปิดไม่ได้: {}", a.to_string_lossy()),
            }
        }
        app
    }

    fn restart_audio(&mut self) {
        self._stream = None;
        self.player = None;
        if self.sf_path.is_empty() {
            self.status = "ยังไม่ได้เลือก SoundFont (.sf2) ในตั้งค่า".into();
            return;
        }
        match start_audio(&self.sf_path) {
            Ok((p, s)) => {
                p.lock().unwrap().set_volume(self.volume);
                self.player = Some(p);
                self._stream = Some(s);
            }
            Err(e) => self.status = e,
        }
    }

    fn play_next(&mut self) {
        self.tex.clear();
        let Some(p) = self.player.clone() else { return };
        while !self.queue.is_empty() {
            let song = self.queue.remove(0);
            match library::load(&song) {
                Ok(l) => {
                    p.lock().unwrap().load(l.midi);
                    self.status = format!("กำลังเล่น {} {}", song.code, song.title);
                    self.now = Some((song, l.lines));
                    return;
                }
                Err(e) => self.status = format!("{}: {e}", song.title),
            }
        }
        p.lock().unwrap().stop();
        self.now = None;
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

    fn settings_ui(&mut self, ctx: &egui::Context) {
        let mut open = self.show_settings;
        egui::Window::new("ตั้งค่า").open(&mut open).default_width(480.0).show(ctx, |ui| {
            ui.label("โฟลเดอร์เพลง (บรรทัดละโฟลเดอร์ รองรับ EMK, NCN และ KAR/MID)");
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
                ui.add(egui::TextEdit::singleline(&mut self.sf_path).desired_width(360.0));
                if ui.button("ใช้").clicked() {
                    library::set_setting(&self.db, "soundfont", &self.sf_path);
                    self.restart_audio();
                }
            });
        });
        self.show_settings = open;
    }

    fn controls_ui(&mut self, ui: &mut egui::Ui) {
        let Some(p) = self.player.clone() else { return };
        ui.horizontal(|ui| {
            let mut pl = p.lock().unwrap();
            if ui.button(if pl.playing { "⏸ พัก" } else { "▶ เล่น" }).clicked() {
                pl.playing = !pl.playing;
            }
            drop(pl);
            if ui.button("⏭ ถัดไป").clicked() {
                self.play_next();
            }
            let mut pl = p.lock().unwrap();
            ui.separator();
            ui.label(format!("คีย์ {:+}", pl.transpose));
            if ui.button("−").clicked() {
                let t = pl.transpose - 1;
                pl.set_transpose(t);
            }
            if ui.button("+").clicked() {
                let t = pl.transpose + 1;
                pl.set_transpose(t);
            }
            ui.separator();
            ui.label(format!("เทมโป {:.0}%", pl.speed * 100.0));
            if ui.button("−").clicked() {
                pl.speed = (pl.speed - 0.05).max(0.5);
            }
            if ui.button("+").clicked() {
                pl.speed = (pl.speed + 0.05).min(1.5);
            }
            ui.separator();
            ui.label("เสียง");
            if ui.add(egui::Slider::new(&mut self.volume, 0.0..=1.5).show_value(false)).changed() {
                pl.set_volume(self.volume);
            }
        });
        if self.now.is_some() {
            let mut pl = p.lock().unwrap();
            let end = pl.end_tick().max(1);
            let mut t = pl.tick().min(end);
            let w = ui.available_width();
            ui.spacing_mut().slider_width = w - 60.0;
            if ui.add(egui::Slider::new(&mut t, 0..=end).show_value(false)).changed() {
                pl.seek(t);
            }
        }
    }

    fn lyrics_ui(&mut self, ui: &mut egui::Ui) {
        let rect = ui.available_rect_before_wrap();
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 0.0, Color32::from_rgb(8, 12, 40));
        let Some((song, lines)) = &self.now else {
            painter.text(rect.center(), egui::Align2::CENTER_CENTER, "พิมพ์รหัส ชื่อเพลง หรือศิลปิน เพื่อค้นหา",
                egui::FontId::proportional(28.0), Color32::from_gray(160));
            return;
        };
        let code = if song.code == song.title { "" } else { song.code.as_str() };
        let key = if song.key.is_empty() { String::new() } else { format!("[{}]", song.key) };
        let head: Vec<&str> = [code, &song.title, &song.artist, &key].into_iter().filter(|s| !s.is_empty()).collect();
        painter.text(rect.left_top() + Vec2::new(16.0, 12.0), egui::Align2::LEFT_TOP, head.join("  ·  "),
            egui::FontId::proportional(20.0), Color32::from_gray(200));
        let tick = self.player.as_ref().map_or(0, |p| p.lock().unwrap().tick());
        let cur = lines.iter().rposition(|l| l.start() <= tick).unwrap_or(0);

        let ppp = ui.ctx().pixels_per_point();
        let px = (rect.height() * 0.11).clamp(28.0, 96.0);
        let margin = 32.0;
        let max_w = rect.width() - 2.0 * margin;
        for idx in [cur, cur + 1] {
            let Some(line) = lines.get(idx) else { continue };
            if line.text.trim().is_empty() {
                continue;
            }
            let key = (idx, (px * ppp) as u32 ^ ((max_w * ppp) as u32) << 12);
            let lt = self.tex.entry(key).or_insert_with(|| {
                let r = self.renderer.render(&line.text, px * ppp, max_w * ppp);
                let img = |d: &[u8]| egui::ColorImage::from_rgba_unmultiplied([r.w, r.h], d);
                let ctx = ui.ctx();
                LineTex {
                    unsung: ctx.load_texture(format!("l{idx}u"), img(&r.unsung), TextureOptions::LINEAR),
                    sung: ctx.load_texture(format!("l{idx}s"), img(&r.sung), TextureOptions::LINEAR),
                    char_x: r.char_x,
                    size: Vec2::new(r.w as f32, r.h as f32),
                }
            });
            let size = lt.size / ppp;
            let slot_top = idx % 2 == 0;
            let y = if slot_top { rect.top() + rect.height() * 0.55 } else { rect.top() + rect.height() * 0.75 };
            let x = if slot_top { rect.left() + margin } else { rect.right() - margin - size.x };
            let r = Rect::from_min_size(Pos2::new(x, y), size);
            let uv = Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0));
            painter.image(lt.unsung.id(), r, uv, Color32::WHITE);
            let wx = lyrics::wipe_x(&line.ticks, &lt.char_x, tick) / ppp;
            if wx > 0.0 {
                let clip = Rect::from_min_max(r.min, Pos2::new(r.min.x + wx, r.max.y)).intersect(rect);
                painter.with_clip_rect(clip).image(lt.sung.id(), r, uv, Color32::WHITE);
            }
        }
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        if self.scan.as_ref().is_some_and(|s| s.job.is_finished()) {
            let s = self.scan.take().unwrap();
            self.status = match s.job.join() {
                Ok(Ok(n)) => format!("สแกนเสร็จ: {n} เพลง"),
                Ok(Err(e)) => format!("สแกนไม่สำเร็จ: {e}"),
                Err(_) => "สแกนไม่สำเร็จ".into(),
            };
            self.results = library::search(&self.db, &self.query, 200);
        }
        let done = self.player.as_ref().is_some_and(|p| {
            let p = p.lock().unwrap();
            p.finished() && p.tick() > p.end_tick() + p.ppq() * 2
        });
        if done && self.now.is_some() {
            self.play_next();
        }

        egui::Panel::top("search").show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.heading("Ultra Karaoke");
                let resp = ui.add(
                    egui::TextEdit::singleline(&mut self.query).hint_text("ค้นหา: รหัส / ชื่อเพลง / ศิลปิน").desired_width(320.0),
                );
                if resp.changed() {
                    self.results = library::search(&self.db, &self.query, 200);
                    self.selected = 0;
                }
                if resp.has_focus() || resp.lost_focus() {
                    let (down, up, enter) =
                        ctx.input(|i| (i.key_pressed(Key::ArrowDown), i.key_pressed(Key::ArrowUp), i.key_pressed(Key::Enter)));
                    if down {
                        self.selected = (self.selected + 1).min(self.results.len().saturating_sub(1));
                    }
                    if up {
                        self.selected = self.selected.saturating_sub(1);
                    }
                    if enter && let Some(s) = self.results.get(self.selected).cloned() {
                        self.enqueue(s);
                        self.query.clear();
                        self.results.clear();
                        resp.request_focus();
                    }
                }
                if ui.button("⚙ ตั้งค่า").clicked() {
                    self.show_settings = true;
                }
                ui.label(&self.status);
            });
            let mut add = None;
            if !self.results.is_empty() {
                egui::ScrollArea::vertical().max_height(240.0).show(ui, |ui| {
                    for (i, s) in self.results.iter().enumerate() {
                        let t = format!("{}  {}  —  {}  [{}] {}", s.code, s.title, s.artist, s.key, s.kind);
                        if ui.selectable_label(i == self.selected, t).clicked() {
                            add = Some(s.clone());
                        }
                    }
                });
            }
            if let Some(s) = add {
                self.enqueue(s);
            }
        });

        egui::Panel::right("queue").default_size(260.0).show(ui, |ui| {
            ui.heading("คิวเพลง");
            let mut remove = None;
            for (i, s) in self.queue.iter().enumerate() {
                ui.horizontal(|ui| {
                    if ui.small_button("✕").clicked() {
                        remove = Some(i);
                    }
                    ui.label(format!("{} {}", s.code, s.title));
                });
            }
            if let Some(i) = remove {
                self.queue.remove(i);
            }
        });

        egui::Panel::bottom("controls").show(ui, |ui| self.controls_ui(ui));
        egui::CentralPanel::default().show(ui, |ui| self.lyrics_ui(ui));
        self.settings_ui(&ctx);
        if self.now.is_some() || self.scan.is_some() {
            ctx.request_repaint();
        }
    }
}
