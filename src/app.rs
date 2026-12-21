//! Full-screen, keyboard-driven karaoke stage (eXtreme Karaoke / HandyKaraoke workflow):
//! type anywhere to search, overlays pop up and hide themselves.

use crate::i18n::t;
use crate::library::{self, Mode, Song};
use crate::lyrics::{self, Renderer, Style};
use crate::ncn::Line;
use crate::engine::EngineCfg;
use crate::player::Player;
use crate::prefs::Prefs;
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use egui::{Align2, Color32, CornerRadius, Event, FontId, Key, Modifiers, Pos2, Rect, Stroke, TextureHandle, TextureOptions, Vec2};
use rusqlite::Connection;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

const TOAST_SECS: f64 = 2.5;
const PANEL: Color32 = Color32::from_rgba_premultiplied(6, 10, 32, 225);
const ACCENT: Color32 = Color32::from_rgb(70, 140, 255);
const GOLD: Color32 = Color32::from_rgb(255, 205, 70);
/// Medley default length when a song has no cut yet.
const MEDLEY_BARS: u32 = 16;

/// Keyboard drum pads (Ctrl + key), GM drum notes on channel 10 — HandyKaraoke's layout.
const DRUM_PADS: [(Key, u8); 9] = [
    (Key::M, 36), // bass drum
    (Key::K, 38), // snare
    (Key::J, 42), // hi-hat closed
    (Key::H, 46), // hi-hat open
    (Key::L, 56), // cowbell
    (Key::U, 54), // tambourine
    (Key::I, 50), // tom 1
    (Key::O, 48), // tom 2
    (Key::P, 49), // crash
];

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
    /// Editing the medley cut of `queue[pl_sel]`: (start bar, end bar, total bars).
    Medley(u32, u32, u32),
}

struct Now {
    song: Song,
    lines: Vec<Line>,
    vocal_ch: u8,
}

/// Background image / slideshow state.
#[derive(Default)]
struct Bg {
    source: String,
    files: Vec<PathBuf>,
    shown: Option<(PathBuf, TextureHandle)>,
}

pub struct App {
    db: Connection,
    db_path: PathBuf,
    prefs: Prefs,
    query: String,
    mode: Mode,
    results: Vec<Song>,
    sel: usize,
    pre_key: i32,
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
    medley: bool,
    renderer: Renderer,
    families: Vec<String>,
    tex: HashMap<String, Tex>,
    bg: Bg,
    scan: Option<Scan>,
    show_settings: bool,
    sf_path: String,
    dirs: String,
    on_top_applied: Option<bool>,
    /// 0 = hidden, 1 = channel mixer, 2 = instrument-family mixer (F2 cycles).
    mixer_view: u8,
    /// Master VU peak-hold: (level, time it was set).
    vu_hold: (f32, f64),
    fx_open: bool,
    devices: Vec<String>,
    ports: Vec<String>,
    /// Delete-song dialog: (song, also delete its files).
    delete_confirm: Option<(Song, bool)>,
    confirm_exit: bool,
    allow_close: bool,
    about_open: bool,
    update_rx: Option<std::sync::mpsc::Receiver<Result<crate::update::Check, String>>>,
    update_offer: Option<(String, String)>,
    /// The second-screen window was raised once since it opened.
    second_raised: bool,
}

fn load_sf(path: &str) -> Result<Arc<rustysynth::SoundFont>, String> {
    let mut f = std::io::BufReader::new(std::fs::File::open(path).map_err(|e| format!("SoundFont {path}: {e}"))?);
    Ok(Arc::new(rustysynth::SoundFont::new(&mut f).map_err(|e| format!("SoundFont {path}: {e}"))?))
}

/// Main SoundFont plus the engine's extras. A broken extra falls back to the main one so
/// the SoundFont map's indices stay valid; its error is returned alongside.
fn load_soundfonts(main: &str, cfg: &EngineCfg) -> Result<(Vec<Arc<rustysynth::SoundFont>>, Option<String>), String> {
    let main = load_sf(main)?;
    let mut err = None;
    let mut v = vec![main.clone()];
    for p in &cfg.extra_soundfonts {
        v.push(load_sf(p).unwrap_or_else(|e| {
            err = Some(e);
            main.clone()
        }));
    }
    Ok((v, err))
}

pub fn output_devices() -> Vec<String> {
    use cpal::traits::HostTrait;
    cpal::default_host().output_devices().map(|d| d.map(|d| d.to_string()).collect()).unwrap_or_default()
}

pub fn midi_ports() -> Vec<String> {
    midir::MidiOutput::new("Ultra Karaoke")
        .map(|m| m.ports().iter().filter_map(|p| m.port_name(p).ok()).collect())
        .unwrap_or_default()
}

/// Connect every MIDI out port the config names.
fn connect_midi(cfg: &EngineCfg) -> (Vec<(String, midir::MidiOutputConnection)>, Option<String>) {
    let mut names: Vec<&String> = cfg.midi_out.iter().flatten().collect();
    names.sort();
    names.dedup();
    let mut out = Vec::new();
    let mut err = None;
    for name in names {
        let r = midir::MidiOutput::new("Ultra Karaoke").map_err(|e| e.to_string()).and_then(|m| {
            let port = m.ports().into_iter().find(|p| m.port_name(p).ok().as_ref() == Some(name)).ok_or(format!("MIDI port {name} not found"))?;
            m.connect(&port, "ultra-karaoke").map_err(|e| e.to_string())
        });
        match r {
            Ok(c) => out.push((name.clone(), c)),
            Err(e) => err = Some(e),
        }
    }
    (out, err)
}

/// A running player, its output stream, and a non-fatal warning to show.
type Audio = (Arc<Mutex<Player>>, cpal::Stream, Option<String>);

fn start_audio(sf_path: &str, prefs: &Prefs) -> Result<Audio, String> {
    let (sfs, warn) = load_soundfonts(sf_path, &prefs.engine)?;
    let host = cpal::default_host();
    let device = host
        .output_devices()
        .ok()
        .and_then(|mut it| it.find(|d| !prefs.audio_device.is_empty() && d.to_string() == prefs.audio_device))
        .or_else(|| host.default_output_device())
        .ok_or("no audio output device")?;
    let supported = device.default_output_config().map_err(|e| e.to_string())?;
    let format = supported.sample_format();
    let config: cpal::StreamConfig = supported.into();
    let channels = config.channels as usize;
    let player = Arc::new(Mutex::new(Player::new(sfs, config.sample_rate, prefs.engine.clone())?));
    let (outs, midi_err) = connect_midi(&prefs.engine);
    player.lock().unwrap().set_midi_outs(outs);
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
    Ok((player, stream, warn.or(midi_err)))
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

fn is_image(p: &Path) -> bool {
    let e = p.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    matches!(e.as_str(), "jpg" | "jpeg" | "png")
}

fn load_image(ctx: &egui::Context, p: &Path) -> Option<TextureHandle> {
    let img = image::open(p).ok()?.thumbnail(1920, 1920).to_rgba8();
    let ci = egui::ColorImage::from_rgba_unmultiplied([img.width() as usize, img.height() as usize], img.as_raw());
    Some(ctx.load_texture("bg", ci, TextureOptions::LINEAR))
}

impl App {
    pub fn new(cc: &eframe::CreationContext) -> Self {
        let dir = library::data_dir();
        let _ = std::fs::create_dir_all(&dir);
        let db_path = dir.join("library.db");
        let db = library::open(&db_path).expect("open library db");
        let prefs = Prefs::load(&db);
        crate::i18n::set_english(prefs.english);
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
            let from_roots = dirs.lines().find_map(|d| library::root_soundfont(Path::new(d.trim())));
            sf_path = from_roots
                .map(|p| p.to_string_lossy().into_owned())
                .or_else(|| {
                    ["/usr/share/sounds/sf2/default-GM.sf2", "/usr/share/soundfonts/default.sf2"]
                        .into_iter()
                        .find(|p| Path::new(p).exists())
                        .map(str::to_string)
                })
                .unwrap_or_default();
        }
        let mut app = App {
            show_settings: library::count(&db) == 0,
            db,
            db_path,
            prefs,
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
            medley: false,
            renderer,
            families: Vec::new(),
            tex: HashMap::new(),
            bg: Bg::default(),
            scan: None,
            sf_path,
            dirs,
            on_top_applied: None,
            mixer_view: 0,
            vu_hold: (0.0, 0.0),
            fx_open: false,
            devices: Vec::new(),
            ports: Vec::new(),
            delete_confirm: None,
            confirm_exit: false,
            allow_close: false,
            about_open: false,
            update_rx: None,
            update_offer: None,
            second_raised: false,
        };
        app.restart_audio();
        // files given on the command line (or "open with") are queued straight away
        for a in std::env::args_os().skip(1) {
            let p = Path::new(&a);
            if p.extension().is_some_and(|e| e.eq_ignore_ascii_case("ukp")) {
                app.open_playlist(p, 0.0);
                continue;
            }
            match library::song_of(p) {
                Some(s) => app.enqueue(s),
                None => app.toast(0.0, format!("{}: {}", t("เปิดไม่ได้"), a.to_string_lossy())),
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
            self.toast(0.0, t("ยังไม่ได้เลือก SoundFont (.sf2) กด F12 เพื่อตั้งค่า"));
            return;
        }
        match start_audio(&self.sf_path, &self.prefs) {
            Ok((p, s, warn)) => {
                if let Some(w) = warn {
                    self.toast(0.0, w);
                }
                {
                    let mut pl = p.lock().unwrap();
                    pl.set_volume(self.volume);
                    pl.groups = self.prefs.groups;
                    pl.locks = self.prefs.locks;
                    pl.apply_all();
                }
                self.player = Some(p);
                self._stream = Some(s);
            }
            Err(e) => self.toast(0.0, e),
        }
    }

    fn with_player<R>(&self, f: impl FnOnce(&mut Player) -> R) -> Option<R> {
        self.player.as_ref().map(|p| f(&mut p.lock().unwrap()))
    }

    fn root(&self) -> PathBuf {
        self.dirs.lines().map(str::trim).find(|d| !d.is_empty()).map_or_else(library::data_dir, PathBuf::from)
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
                    let cut = self.medley.then(|| {
                        let bar = l.midi.bar_ticks().max(1);
                        let (a, b) = song.cut.unwrap_or_else(|| default_cut(&l.lines, &l.midi));
                        (a * bar, b * bar, (self.prefs.medley_bpm / l.midi.initial_bpm).clamp(0.5, 2.0))
                    });
                    let vocal_ch = l.vocal_ch;
                    self.with_player(|p| {
                        p.melody_ch = vocal_ch;
                        p.load(l.midi);
                        p.set_transpose(t);
                        p.set_mute(mute);
                        p.speed = 1.0;
                        if let Some((start, end, speed)) = cut {
                            p.seek(start);
                            p.stop_at = Some(end);
                            p.speed = speed;
                        }
                    });
                    self.now = Some(Now { song, lines: l.lines, vocal_ch: l.vocal_ch });
                    self.detail_until = if self.medley { 0.0 } else { f64::INFINITY }; // title card until the first lyric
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

    fn change_key(&mut self, d: i32, t_now: f64) {
        match self.overlay {
            Overlay::Search => self.pre_key = (self.pre_key + d).clamp(-12, 12),
            Overlay::Playlist => {
                if let Some(s) = self.queue.get_mut(self.pl_sel) {
                    s.transpose = (s.transpose + d).clamp(-12, 12);
                }
            }
            _ => {
                if let Some(k) = self.with_player(|p| {
                    let k = p.transpose + d;
                    p.set_transpose(k);
                    p.transpose
                }) {
                    self.toast(t_now, format!("{} {k:+}", t("คีย์เพลง")));
                }
            }
        }
    }

    fn save_playlist(&mut self, t_now: f64) {
        let dir = self.root().join("PlayLists");
        let Some(mut p) = rfd::FileDialog::new()
            .set_directory(&dir)
            .add_filter("Ultra Karaoke playlist", &["ukp"])
            .set_file_name("playlist.ukp")
            .save_file()
        else {
            return;
        };
        if p.extension().is_none() {
            p.set_extension("ukp");
        }
        let msg = match library::save_playlist(&p, &self.queue) {
            Ok(()) => format!("{}: {}", t("บันทึกรายการเล่นแล้ว"), p.display()),
            Err(e) => format!("{}: {e}", t("บันทึกรายการเล่นล้มเหลว")),
        };
        self.toast(t_now, msg);
    }

    fn open_playlist(&mut self, p: &Path, t_now: f64) {
        match library::load_playlist(p) {
            Ok(songs) => {
                let n = songs.len();
                self.queue.extend(songs);
                self.toast(t_now, format!("{} {n} {}", t("เพิ่มเข้าคิว"), t("เพลง")));
                if self.now.is_none() {
                    self.play_next();
                }
            }
            Err(e) => self.toast(t_now, format!("{}: {e}", t("เปิดรายการเล่นล้มเหลว"))),
        }
    }

    fn pick_playlist(&mut self, t_now: f64) {
        let dir = self.root().join("PlayLists");
        if let Some(p) = rfd::FileDialog::new().set_directory(&dir).add_filter("Ultra Karaoke playlist", &["ukp"]).pick_file() {
            self.open_playlist(&p, t_now);
        }
    }

    /// Start the medley cut editor for the selected queue entry.
    fn edit_medley(&mut self) {
        let Some(s) = self.queue.get(self.pl_sel) else { return };
        let Ok(l) = library::load(s) else { return };
        let bars = l.midi.end_tick / l.midi.bar_ticks().max(1) + 1;
        let (a, b) = s.cut.unwrap_or_else(|| default_cut(&l.lines, &l.midi));
        self.overlay = Overlay::Medley(a.min(bars - 1), b.min(bars), bars);
    }

    /// Keyboard map (HandyKaraoke / eXtreme Karaoke style).
    fn handle_input(&mut self, ctx: &egui::Context) {
        let (events, now) = ctx.input(|i| (i.events.clone(), i.time));
        for ev in events {
            let before = self.overlay_until;
            match ev {
                Event::Text(s) => {
                    if matches!(self.overlay, Overlay::Medley(..)) {
                        continue;
                    }
                    if s == "*" && self.overlay != Overlay::Search {
                        self.vocal_off = !self.vocal_off;
                        let ch = self.now.as_ref().map(|n| n.vocal_ch);
                        let off = self.vocal_off;
                        self.with_player(|p| p.set_mute(if off { ch } else { None }));
                        self.toast(now, if off { t("เสียงร้องนำ: ปิด") } else { t("เสียงร้องนำ: เปิด") });
                        continue;
                    }
                    if s.trim().is_empty() && self.overlay != Overlay::Search {
                        continue; // Space = song detail / medley cut (handled as key)
                    }
                    if self.overlay != Overlay::Search {
                        self.query.clear();
                    }
                    self.query.push_str(&s);
                    self.overlay = Overlay::Search;
                    self.research();
                    self.overlay_until = now + self.prefs.overlay_secs;
                }
                Event::Key { key, pressed, repeat, modifiers: m, .. } => {
                    if m.command && let Some(&(_, note)) = DRUM_PADS.iter().find(|d| d.0 == key) {
                        let playlist_cmd = self.overlay == Overlay::Playlist && matches!(key, Key::O);
                        if !playlist_cmd {
                            if !repeat {
                                self.with_player(|p| p.note(9, note, pressed));
                            }
                            continue;
                        }
                    }
                    if pressed {
                        self.on_key(key, m, now, ctx);
                    }
                }
                _ => {}
            }
            if self.overlay_until == before && self.overlay != Overlay::None {
                // any other key while an overlay is open keeps it alive
                self.overlay_until = self.overlay_until.max(now + self.prefs.overlay_secs);
            }
        }
        if matches!(self.overlay, Overlay::Search | Overlay::Playlist) && now > self.overlay_until {
            self.overlay = Overlay::None;
        }
    }

    fn on_key(&mut self, key: Key, m: Modifiers, now: f64, ctx: &egui::Context) {
        let ctrl = m.command;
        if let Overlay::Medley(a, b, bars) = self.overlay {
            let (a, b) = match (key, ctrl) {
                (Key::ArrowLeft, false) => (a.saturating_sub(1), b),
                (Key::ArrowRight, false) => ((a + 1).min(b - 1), b),
                (Key::ArrowLeft, true) => (a, (b - 1).max(a + 1)),
                (Key::ArrowRight, true) => (a, (b + 1).min(bars)),
                (Key::Enter, _) => {
                    if let Some(s) = self.queue.get_mut(self.pl_sel) {
                        s.cut = Some((a, b));
                    }
                    self.overlay = Overlay::Playlist;
                    return;
                }
                (Key::Escape | Key::Space, _) => {
                    self.overlay = Overlay::Playlist;
                    return;
                }
                _ => (a, b),
            };
            self.overlay = Overlay::Medley(a, b, bars);
            return;
        }
        match (key, &self.overlay) {
            (Key::Escape, _) => self.overlay = Overlay::None,
            (Key::F11, _) => {
                let fs = ctx.input(|i| i.viewport().fullscreen.unwrap_or(false));
                ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(!fs));
            }
            (Key::F12, _) => self.show_settings = !self.show_settings,
            (Key::F2, _) => self.mixer_view = (self.mixer_view + 1) % 3,
            (Key::F3, _) => {
                self.fx_open = !self.fx_open;
                if self.fx_open {
                    self.devices = output_devices();
                    self.ports = midi_ports();
                }
            }
            (Key::F4, _) => {
                self.medley = !self.medley;
                let msg = if self.medley {
                    format!("{}: {} (♩ {:.0})", t("เมดเลย์"), t("เปิด"), self.prefs.medley_bpm)
                } else {
                    format!("{}: {}", t("เมดเลย์"), t("ปิด"))
                };
                self.toast(now, msg);
            }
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
            (Key::Space, Overlay::None) => self.detail_until = now + 4.0,
            (Key::Space, Overlay::Playlist) if self.medley => self.edit_medley(),
            (Key::S, Overlay::Playlist) if ctrl => self.save_playlist(now),
            (Key::O, Overlay::Playlist) if ctrl => self.pick_playlist(now),
            (Key::ArrowUp | Key::ArrowDown, _) if ctrl => self.ctrl_updown(if key == Key::ArrowUp { 1 } else { -1 }, now),
            (Key::ArrowLeft | Key::ArrowRight, Overlay::None) if ctrl => {
                let d = if key == Key::ArrowRight { 0.05 } else { -0.05 };
                if let Some(s) = self.with_player(|p| {
                    p.speed = (p.speed + d).clamp(0.5, 1.5);
                    p.speed
                }) {
                    self.toast(now, format!("{} {:.0}%", t("เทมโป"), s * 100.0));
                }
            }
            (Key::Insert, _) => self.change_key(1, now),
            // ←/→ with nothing open: browse the whole library
            (Key::ArrowLeft | Key::ArrowRight, Overlay::None) => {
                self.query.clear();
                self.overlay = Overlay::Search;
                self.research();
                self.overlay_until = now + self.prefs.overlay_secs;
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
            (Key::Delete, Overlay::Search) => {
                if let Some(s) = self.results.get(self.sel).cloned() {
                    self.delete_confirm = Some((s, false));
                }
            }
            (Key::Delete, Overlay::None) => self.change_key(-1, now),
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
                    self.toast(now, format!("{}: {} {}", t("เพิ่มเข้าคิว"), s.code, s.title));
                    self.enqueue(s);
                }
                self.overlay = Overlay::None;
            }
            // playlist
            (Key::ArrowUp | Key::ArrowDown, Overlay::None | Overlay::Search) => {
                self.overlay = Overlay::Playlist;
                self.pl_sel = self.pl_sel.min(self.queue.len().saturating_sub(1));
                self.overlay_until = now + self.prefs.overlay_secs;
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

    fn toggle_fullscreen(ctx: &egui::Context) {
        let fs = ctx.input(|i| i.viewport().fullscreen.unwrap_or(false));
        ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(!fs));
    }

    fn check_updates(&mut self) {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(crate::update::check());
        });
        self.update_rx = Some(rx);
    }

    /// Right-click menu, mirroring HandyKaraoke's main menu.
    fn menu(&mut self, ui: &mut egui::Ui, now: f64) {
        let ctx = ui.ctx().clone();
        if ui.button(format!("{}  F12", t("ตั้งค่า…"))).clicked() {
            self.show_settings = true;
            ui.close();
        }
        if ui.button(format!("{}  F2", t("มิกเซอร์…"))).clicked() {
            self.mixer_view = 1;
            ui.close();
        }
        if ui.button(format!("{}  F3", t("เอฟเฟกต์และการต่อเสียง…"))).clicked() {
            self.fx_open = true;
            self.devices = output_devices();
            self.ports = midi_ports();
            ui.close();
        }
        ui.separator();
        if ui.button(t("เปิดรายการเล่น…")).clicked() {
            ui.close();
            self.pick_playlist(now);
        }
        if ui.button(t("บันทึกรายการเล่น…")).clicked() {
            ui.close();
            self.save_playlist(now);
        }
        ui.separator();
        let mut changed = ui.checkbox(&mut self.prefs.second_screen, t("ระบบ 2 หน้าจอ")).changed();
        if ui.button(format!("{}  F11", t("เต็มหน้าจอ (ย่อ/ขยาย)"))).clicked() {
            Self::toggle_fullscreen(&ctx);
            ui.close();
        }
        changed |= ui.checkbox(&mut self.prefs.on_top, t("อยู่บนสุดตลอดเวลา")).changed();
        ui.menu_button(t("ภาษา"), |ui| {
            changed |= ui.radio_value(&mut self.prefs.english, false, "ไทย").changed();
            changed |= ui.radio_value(&mut self.prefs.english, true, "English").changed();
        });
        if changed {
            crate::i18n::set_english(self.prefs.english);
            self.prefs.save(&self.db);
        }
        ui.separator();
        if ui.button(t("ตรวจสอบอัปเดต…")).clicked() {
            self.check_updates();
            self.toast(now, t("กำลังตรวจสอบอัปเดต…"));
            ui.close();
        }
        if ui.button(t("เกี่ยวกับ…")).clicked() {
            self.about_open = true;
            ui.close();
        }
        if ui.button(t("ออกจากโปรแกรม")).clicked() {
            ui.close();
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }

    /// Modal dialogs: delete song, exit, about, update available.
    fn dialogs(&mut self, ctx: &egui::Context, now: f64) {
        if let Some((song, files)) = &mut self.delete_confirm {
            let (mut go, mut cancel) = (false, false);
            egui::Modal::new(egui::Id::unique("delete")).show(ctx, |ui| {
                ui.heading(t("ลบเพลงออกจากคลัง?"));
                ui.label(format!("{}  {}  —  {}", song.code, song.title, song.artist));
                ui.checkbox(files, t("ลบไฟล์เพลงออกจากที่เก็บด้วย"));
                ui.horizontal(|ui| {
                    go = ui.button(t("ลบ")).clicked() || ui.input(|i| i.key_pressed(Key::Enter));
                    cancel = ui.button(t("ยกเลิก")).clicked() || ui.input(|i| i.key_pressed(Key::Escape));
                });
            });
            if go {
                let (song, files) = self.delete_confirm.take().unwrap();
                let msg = match library::delete_song(&self.db, &song, files) {
                    Ok(()) => format!("{}: {} {}", t("ลบแล้ว"), song.code, song.title),
                    Err(e) => format!("{}: {e}", t("ลบไม่สำเร็จ")),
                };
                self.toast(now, msg);
                self.research();
                self.overlay_until = now + self.prefs.overlay_secs;
            } else if cancel {
                self.delete_confirm = None;
            }
        }
        if self.confirm_exit {
            egui::Modal::new(egui::Id::unique("exit")).show(ctx, |ui| {
                ui.heading(t("ท่านต้องการออกจากโปรแกรม?"));
                ui.horizontal(|ui| {
                    if ui.button(t("ออก")).clicked() || ui.input(|i| i.key_pressed(Key::Enter)) {
                        self.allow_close = true;
                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    }
                    if ui.button(t("ยกเลิก")).clicked() || ui.input(|i| i.key_pressed(Key::Escape)) {
                        self.confirm_exit = false;
                    }
                });
            });
        }
        if self.about_open {
            let r = egui::Modal::new(egui::Id::unique("about")).show(ctx, |ui| {
                ui.heading(format!("Ultra Karaoke {}", crate::update::VERSION));
                ui.label(t("โปรแกรมคาราโอเกะ MIDI (EMK, NCN, KAR) สำหรับ Linux และ Windows"));
                ui.label("MIT License");
                ui.small("egui · rustysynth · cosmic-text · cpal · midir · rusqlite · EMK format notes: RustyKaraoke/karalib");
                ui.hyperlink(crate::update::releases_page());
                ui.button(t("ปิด")).clicked()
            });
            if r.inner || r.should_close() {
                self.about_open = false;
            }
        }
        if let Some(rx) = &self.update_rx
            && let Ok(r) = rx.try_recv()
        {
            self.update_rx = None;
            match r {
                Ok(crate::update::Check::UpToDate) => self.toast(now, format!("{} ({})", t("เป็นรุ่นล่าสุดแล้ว"), crate::update::VERSION)),
                Ok(crate::update::Check::Newer { tag, url }) => self.update_offer = Some((tag, url)),
                Err(e) => self.toast(now, format!("{}: {e}", t("ตรวจสอบอัปเดตไม่ได้"))),
            }
        }
        if let Some((tag, url)) = self.update_offer.clone() {
            egui::Modal::new(egui::Id::unique("update")).show(ctx, |ui| {
                ui.heading(format!("{} {tag}", t("มีรุ่นใหม่")));
                ui.label(format!("{} {}", t("รุ่นที่ใช้อยู่"), crate::update::VERSION));
                ui.horizontal(|ui| {
                    if ui.button(t("เปิดหน้าดาวน์โหลด")).clicked() {
                        crate::update::open_url(&url);
                        self.update_offer = None;
                    }
                    if ui.button(t("ภายหลัง")).clicked() {
                        self.update_offer = None;
                    }
                });
            });
        }
    }

    fn ctrl_updown(&mut self, d: i32, now: f64) {
        if self.overlay == Overlay::None {
            self.volume = (self.volume + d as f32 * 0.05).clamp(0.0, 1.5);
            let v = self.volume;
            self.with_player(|p| p.set_volume(v));
            self.toast(now, format!("{} {:.0}", t("ระดับเสียง"), v * 100.0));
        } else {
            self.change_key(d, now);
        }
    }

    // ---------- drawing ----------

    fn text_tex(&mut self, ctx: &egui::Context, id: String, text: &str, px: f32, max_w: f32) -> &Tex {
        let ppp = ctx.pixels_per_point();
        let key = format!("{id}|{}|{}", (px * ppp) as u32, (max_w * ppp) as u32);
        self.tex.entry(key).or_insert_with(|| {
            let r = self.renderer.render(text, px * ppp, max_w * ppp, &self.prefs.style);
            let img = |d: &[u8]| egui::ColorImage::from_rgba_unmultiplied([r.w, r.h], d);
            Tex {
                unsung: ctx.load_texture(format!("{id}u"), img(&r.unsung), TextureOptions::LINEAR),
                sung: ctx.load_texture(format!("{id}s"), img(&r.sung), TextureOptions::LINEAR),
                char_x: r.char_x,
                size: Vec2::new(r.w as f32, r.h as f32),
            }
        })
    }

    /// Background picture (single file, or a slideshow over a folder), cover-fit and dimmed.
    fn draw_background(&mut self, ctx: &egui::Context, painter: &egui::Painter, rect: Rect, now: f64) -> bool {
        if self.bg.source != self.prefs.bg_path {
            let p = Path::new(&self.prefs.bg_path);
            let mut files: Vec<PathBuf> = if p.is_dir() {
                std::fs::read_dir(p).map(|rd| rd.flatten().map(|e| e.path()).filter(|f| is_image(f)).collect()).unwrap_or_default()
            } else if is_image(p) {
                vec![p.to_path_buf()]
            } else {
                Vec::new()
            };
            files.sort();
            self.bg = Bg { source: self.prefs.bg_path.clone(), files, shown: None };
        }
        if self.bg.files.is_empty() {
            return false;
        }
        let want = &self.bg.files[(now / self.prefs.bg_secs) as usize % self.bg.files.len()];
        if self.bg.shown.as_ref().is_none_or(|s| &s.0 != want) {
            self.bg.shown = load_image(ctx, want).map(|t| (want.clone(), t));
        }
        let Some((_, tex)) = &self.bg.shown else { return false };
        let s = tex.resolution_vec2();
        let scale = (rect.width() / s.x).max(rect.height() / s.y);
        let r = Rect::from_center_size(rect.center(), s * scale);
        painter.image(tex.id(), r, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
        painter.rect_filled(rect, 0.0, Color32::from_black_alpha(110));
        true
    }

    /// The stage. `main` = the control window; the second screen shows the stage only.
    fn draw_stage(&mut self, ui: &mut egui::Ui, main: bool) {
        let rect = ui.max_rect();
        let ctx = ui.ctx().clone();
        let painter = ui.painter_at(rect);
        let now_t = ctx.input(|i| i.time);
        let ppp = ctx.pixels_per_point();
        if main {
            // right-click menu (HandyKaraoke's main menu); registered first so the seek bar stays on top
            ui.interact(rect, ui.scope_id().with("stage"), egui::Sense::click()).context_menu(|ui| self.menu(ui, now_t));
        }

        if !self.draw_background(&ctx, &painter, rect, now_t) {
            let mut mesh = egui::Mesh::default();
            let (top, bottom) = (Color32::from_rgb(10, 14, 48), Color32::from_rgb(40, 8, 60));
            mesh.colored_vertex(rect.left_top(), top);
            mesh.colored_vertex(rect.right_top(), top);
            mesh.colored_vertex(rect.right_bottom(), bottom);
            mesh.colored_vertex(rect.left_bottom(), bottom);
            mesh.add_triangle(0, 1, 2);
            mesh.add_triangle(0, 2, 3);
            painter.add(mesh);
        } else {
            // keep header/status/progress readable over bright pictures
            for (y0, y1, down) in [(rect.top(), rect.top() + 130.0, true), (rect.bottom() - 60.0, rect.bottom(), false)] {
                let (a, b) = (Color32::from_black_alpha(170), Color32::TRANSPARENT);
                let (ct, cb) = if down { (a, b) } else { (b, a) };
                let mut m = egui::Mesh::default();
                m.colored_vertex(Pos2::new(rect.left(), y0), ct);
                m.colored_vertex(Pos2::new(rect.right(), y0), ct);
                m.colored_vertex(Pos2::new(rect.right(), y1), cb);
                m.colored_vertex(Pos2::new(rect.left(), y1), cb);
                m.add_triangle(0, 1, 2);
                m.add_triangle(0, 2, 3);
                painter.add(m);
            }
        }

        let (tick, playing, transpose, speed, elapsed, duration, ppq, bpm, sig, (bar, beat), stop_at) = self
            .with_player(|p| {
                (p.tick(), p.playing, p.transpose, p.speed, p.elapsed, p.duration(), p.ppq(), p.bpm(), p.time_sig(), p.bar_beat(), p.stop_at)
            })
            .unwrap_or((0, false, 0, 1.0, 0.0, 0.0, 96, 120.0, (4, 4), (0, 0), None));

        // status strip (top-right): key / tempo / vocal / volume (+ medley, pause)
        if main {
        let mut status = format!(
            "{} {transpose:+}   {} {:.0}%   {} {}   {} {:.0}",
            t("คีย์"),
            t("เทมโป"),
            speed * 100.0,
            t("เสียงร้อง"),
            if self.vocal_off { t("ปิด") } else { t("เปิด") },
            t("ระดับเสียง"),
            self.volume * 100.0,
        );
        if self.medley {
            status += &format!("   {} ♩{:.0}", t("เมดเลย์"), self.prefs.medley_bpm);
        }
        if self.now.is_some() && !playing {
            status += &format!("   ⏸ {}", t("พัก"));
        }
        painter.text(rect.right_top() + Vec2::new(-20.0, 16.0), Align2::RIGHT_TOP, status, FontId::proportional(18.0), Color32::from_gray(190));
        if self.prefs.show_vu {
            let peak = self.with_player(|p| p.peak).unwrap_or(0.0);
            if peak >= self.vu_hold.0 || now_t - self.vu_hold.1 > self.prefs.vu_hold {
                self.vu_hold = (peak, now_t);
            }
            let r = Rect::from_min_size(rect.right_top() + Vec2::new(-280.0, 46.0), Vec2::new(260.0, 8.0));
            crate::mixer_ui::led(&painter, r, peak, (self.prefs.vu_hold > 0.0).then_some(self.vu_hold.0), false);
        }
        }

        let Some(now) = &self.now else {
            let n = library::count(&self.db);
            painter.text(rect.center() - Vec2::new(0.0, 170.0), Align2::CENTER_CENTER, "ULTRA KARAOKE", FontId::proportional(64.0), GOLD);
            painter.text(rect.center() - Vec2::new(0.0, 100.0), Align2::CENTER_CENTER,
                t("พิมพ์รหัสเพลง ชื่อเพลง หรือชื่อศิลปินได้เลย"), FontId::proportional(28.0), Color32::WHITE);
            if main {
                painter.text(rect.center() - Vec2::new(0.0, 55.0), Align2::CENTER_CENTER,
                    format!("{n} {}   ·   ←→ {}   ·   ↑↓ {}   ·   F4 {}   ·   F11 {}   ·   F12 {}   ·   {}",
                        t("เพลงในคลัง"), t("ดูรายชื่อเพลง"), t("คิวเพลง"), t("เมดเลย์"), t("เต็มจอ"), t("ตั้งค่า"), t("คลิกขวา = เมนู")),
                    FontId::proportional(18.0), Color32::from_gray(170));
                self.draw_overlays(ui, rect, now_t);
            }
            return;
        };
        let (song, lines, first) = (now.song.clone(), now.lines.clone(), now.lines.first().map_or(u32::MAX, Line::start));

        // song header (top-left) + rhythm (bpm, signature, bar, beat dots)
        painter.text(rect.left_top() + Vec2::new(24.0, 14.0), Align2::LEFT_TOP, format!("{}  {}", song.code, song.title),
            FontId::proportional(26.0), Color32::WHITE);
        painter.text(rect.left_top() + Vec2::new(24.0, 48.0), Align2::LEFT_TOP,
            format!("{}   ·   {} {}", if song.artist.is_empty() { "-" } else { &song.artist }, t("คีย์"), key_label(&song.key, transpose)),
            FontId::proportional(18.0), Color32::from_gray(190));
        let rhythm = format!("♩ {bpm:.0}   {}/{}   {} {}", sig.0, sig.1, t("ห้อง"), bar + 1);
        let rg = painter.text(rect.left_top() + Vec2::new(24.0, 76.0), Align2::LEFT_TOP, rhythm, FontId::proportional(16.0), Color32::from_gray(170));
        for i in 0..sig.0.min(12) {
            let c = if i == beat { if i == 0 { GOLD } else { ACCENT } } else { Color32::from_white_alpha(40) };
            painter.circle_filled(Pos2::new(rg.right() + 18.0 + i as f32 * 16.0, rg.center().y), 5.0, c);
        }

        // title card: before the first lyric, or on Space
        if tick < first.saturating_sub(ppq) || now_t < self.detail_until && self.detail_until.is_finite() {
            let w = rect.width() * 0.8;
            let c = rect.center() - Vec2::new(0.0, rect.height() * 0.15);
            let tt = self.text_tex(&ctx, "title".into(), &song.title, 72.0, w);
            let (id, size) = (tt.unsung.id(), tt.size / ppp);
            painter.image(id, Rect::from_center_size(c, size), Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
            painter.text(c + Vec2::new(0.0, size.y * 0.5 + 24.0), Align2::CENTER_CENTER,
                format!("{}   ·   {} {}", song.artist, t("คีย์"), key_label(&song.key, transpose)), FontId::proportional(28.0), GOLD);
            painter.text(c + Vec2::new(0.0, size.y * 0.5 + 62.0), Align2::CENTER_CENTER,
                format!("{} {}   ·   {}   ·   ♩ {bpm:.0}   ·   {}/{}   ·   {}", t("รหัส"), song.code, song.kind, sig.0, sig.1, mmss(duration)),
                FontId::proportional(18.0), Color32::from_gray(200));
        }
        if tick >= first && self.detail_until.is_infinite() {
            self.detail_until = 0.0;
        }

        // lyrics: two alternating slots
        let cur = lines.iter().rposition(|l| l.start() <= tick);
        let base = cur.unwrap_or(0);
        let px = (rect.height() * 0.1 * self.prefs.lyric_scale).clamp(24.0, 160.0);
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

        if !main {
            return;
        }
        // progress (click to seek) + time; in a medley the bar shows the cut
        let bar_r = Rect::from_min_max(Pos2::new(rect.left() + 24.0, rect.bottom() - 26.0), Pos2::new(rect.right() - 140.0, rect.bottom() - 20.0));
        let frac = if duration > 0.0 { (elapsed / duration).clamp(0.0, 1.0) as f32 } else { 0.0 };
        painter.rect_filled(bar_r, CornerRadius::same(3), Color32::from_white_alpha(40));
        painter.rect_filled(Rect::from_min_max(bar_r.min, Pos2::new(bar_r.left() + bar_r.width() * frac, bar_r.bottom())), CornerRadius::same(3), ACCENT);
        if let Some(e) = stop_at {
            let end = self.with_player(|p| p.end_tick()).unwrap_or(1).max(1);
            let x = bar_r.left() + bar_r.width() * (e as f32 / end as f32).min(1.0);
            painter.line_segment([Pos2::new(x, bar_r.top() - 4.0), Pos2::new(x, bar_r.bottom() + 4.0)], Stroke::new(2.0, GOLD));
        }
        painter.text(Pos2::new(rect.right() - 24.0, bar_r.center().y), Align2::RIGHT_CENTER,
            format!("{} / {}", mmss(elapsed), mmss(duration)), FontId::monospace(16.0), Color32::from_gray(200));
        let resp = ui.interact(bar_r.expand(8.0), ui.scope_id().with("seek"), egui::Sense::click_and_drag());
        if let Some(pos) = resp.interact_pointer_pos().filter(|_| resp.clicked() || resp.dragged()) {
            let f = ((pos.x - bar_r.left()) / bar_r.width()).clamp(0.0, 1.0);
            self.with_player(|p| {
                let target = (p.end_tick() as f32 * f) as u32;
                p.seek(target);
            });
        }

        self.draw_overlays(ui, rect, now_t);
    }

    fn draw_overlays(&mut self, ui: &mut egui::Ui, rect: Rect, now: f64) {
        let painter = ui.painter_at(rect);
        match self.overlay {
            Overlay::Search => {
                let w = (rect.width() * 0.7).min(900.0);
                let r = Rect::from_center_size(Pos2::new(rect.center().x, rect.bottom() - 190.0), Vec2::new(w, 200.0));
                painter.rect(r, CornerRadius::same(14), PANEL, Stroke::new(2.0, ACCENT), egui::StrokeKind::Inside);
                let p = r.left_top() + Vec2::new(24.0, 18.0);
                painter.text(p, Align2::LEFT_TOP, format!("{} [{}]  {}_", t("ค้นหา"), t(self.mode.label()), self.query), FontId::proportional(24.0), GOLD);
                painter.text(r.right_top() + Vec2::new(-24.0, 22.0), Align2::RIGHT_TOP,
                    if self.results.is_empty() { t("ไม่พบเพลง").into() } else { format!("{} / {}", self.sel + 1, self.results.len()) },
                    FontId::proportional(18.0), Color32::from_gray(180));
                if let Some(s) = self.results.get(self.sel) {
                    painter.text(p + Vec2::new(0.0, 46.0), Align2::LEFT_TOP, format!("{}   {}", s.code, s.title), FontId::proportional(34.0), Color32::WHITE);
                    painter.text(p + Vec2::new(0.0, 94.0), Align2::LEFT_TOP,
                        format!("{}   ·   {} {}   ·   {}", if s.artist.is_empty() { "-" } else { &s.artist }, t("คีย์"), key_label(&s.key, self.pre_key), s.kind),
                        FontId::proportional(20.0), Color32::from_gray(200));
                }
                painter.text(r.left_bottom() + Vec2::new(24.0, -14.0), Align2::LEFT_BOTTOM,
                    t("←/→ เลือก   Tab โหมดค้นหา   Ins/Del คีย์   Enter เพิ่มเข้าคิว   Esc ปิด"), FontId::proportional(15.0), Color32::from_gray(150));
            }
            Overlay::Playlist | Overlay::Medley(..) => {
                let row = 34.0;
                let h = (100.0 + row * self.queue.len().max(1) as f32).min(rect.height() - 160.0);
                let r = Rect::from_min_size(Pos2::new(rect.right() - 540.0, rect.top() + 110.0), Vec2::new(516.0, h));
                painter.rect(r, CornerRadius::same(14), PANEL, Stroke::new(2.0, ACCENT), egui::StrokeKind::Inside);
                painter.text(r.left_top() + Vec2::new(20.0, 14.0), Align2::LEFT_TOP,
                    format!("{} ({}){}", t("คิวเพลง"), self.queue.len(), if self.medley { format!("  ·  {}", t("เมดเลย์")) } else { String::new() }),
                    FontId::proportional(22.0), GOLD);
                if self.queue.is_empty() {
                    painter.text(r.left_top() + Vec2::new(20.0, 52.0), Align2::LEFT_TOP, t("ยังไม่มีเพลงในคิว"), FontId::proportional(18.0), Color32::from_gray(170));
                }
                let visible = ((h - 100.0) / row).max(1.0) as usize;
                let first = self.pl_sel.saturating_sub(visible.saturating_sub(1));
                for (i, s) in self.queue.iter().enumerate().skip(first).take(visible) {
                    let y = r.top() + 50.0 + (i - first) as f32 * row;
                    let rr = Rect::from_min_size(Pos2::new(r.left() + 10.0, y), Vec2::new(r.width() - 20.0, row - 4.0));
                    if i == self.pl_sel {
                        painter.rect_filled(rr, CornerRadius::same(6), ACCENT.gamma_multiply(0.6));
                    }
                    painter.text(rr.left_center() + Vec2::new(10.0, 0.0), Align2::LEFT_CENTER,
                        format!("{}. {}  {}", i + 1, s.code, s.title), FontId::proportional(18.0), Color32::WHITE);
                    let mut right = key_label(&s.key, s.transpose);
                    if let (true, Some((a, b))) = (self.medley, s.cut) {
                        right = format!("{} {}-{}   {right}", t("ห้อง"), a + 1, b);
                    }
                    painter.text(rr.right_center() - Vec2::new(10.0, 0.0), Align2::RIGHT_CENTER, right, FontId::proportional(16.0), GOLD);
                }
                let hint = if self.medley {
                    t("Enter เล่นทันที  Del ลบ  PgUp/PgDn ย้าย  Space ตัดช่วงเมดเลย์  Ctrl+S/O บันทึก/เปิด")
                } else {
                    t("Enter เล่นทันที  Del ลบ  PgUp/PgDn ย้าย  Ctrl+↑↓ คีย์  Ctrl+S/O บันทึก/เปิด")
                };
                painter.text(r.left_bottom() + Vec2::new(20.0, -12.0), Align2::LEFT_BOTTOM, hint, FontId::proportional(14.0), Color32::from_gray(150));

                if let Overlay::Medley(a, b, bars) = self.overlay {
                    let m = Rect::from_center_size(rect.center(), Vec2::new(620.0, 170.0));
                    painter.rect(m, CornerRadius::same(14), PANEL, Stroke::new(2.0, GOLD), egui::StrokeKind::Inside);
                    let title = self.queue.get(self.pl_sel).map_or(String::new(), |s| format!("{} {}", s.code, s.title));
                    painter.text(m.left_top() + Vec2::new(20.0, 14.0), Align2::LEFT_TOP, format!("{}: {title}", t("ตัดช่วงเมดเลย์")), FontId::proportional(20.0), GOLD);
                    let track = Rect::from_min_size(m.left_top() + Vec2::new(20.0, 64.0), Vec2::new(m.width() - 40.0, 18.0));
                    painter.rect_filled(track, CornerRadius::same(4), Color32::from_white_alpha(30));
                    let x = |bar: u32| track.left() + track.width() * bar as f32 / bars.max(1) as f32;
                    painter.rect_filled(Rect::from_min_max(Pos2::new(x(a), track.top()), Pos2::new(x(b), track.bottom())), CornerRadius::same(4), ACCENT);
                    painter.text(m.left_top() + Vec2::new(20.0, 96.0), Align2::LEFT_TOP,
                        format!("{} {} – {}   ({} / {bars} {})", t("ห้อง"), a + 1, b, b - a, t("ห้อง")),
                        FontId::proportional(18.0), Color32::WHITE);
                    painter.text(m.left_bottom() + Vec2::new(20.0, -12.0), Align2::LEFT_BOTTOM,
                        t("←/→ ห้องเริ่ม   Ctrl+←/→ ห้องจบ   Enter บันทึก   Esc ยกเลิก"), FontId::proportional(14.0), Color32::from_gray(160));
                }
            }
            Overlay::None => {}
        }
        if let Some((msg, until)) = &self.toast {
            if now < *until || *until <= TOAST_SECS {
                let g = painter.layout_no_wrap(msg.clone(), FontId::proportional(24.0), Color32::WHITE);
                let r = Rect::from_center_size(Pos2::new(rect.center().x, rect.top() + 120.0), g.size() + Vec2::new(40.0, 20.0));
                painter.rect_filled(r, CornerRadius::same(20), PANEL);
                painter.galley(r.min + Vec2::new(20.0, 10.0), g, Color32::WHITE);
            }
            if *until <= TOAST_SECS {
                // queued before the first frame: start its clock now
                self.toast = Some((msg.clone(), now + TOAST_SECS));
            } else if now >= *until {
                self.toast = None;
            }
        }
    }

    fn settings_ui(&mut self, ctx: &egui::Context) {
        let mut open = self.show_settings;
        let before = self.prefs.clone();
        egui::Window::new(t("ตั้งค่า (F12)")).open(&mut open).default_width(560.0).vscroll(true).show(ctx, |ui| {
            ui.heading(t("คลังเพลง"));
            ui.small(t("โฟลเดอร์หลักแบบ eXtreme (มี Data/SONG.DBF) อ่านรายชื่อจาก SONG.DBF ส่วนโฟลเดอร์อื่นจะสแกนหา EMK, NCN และ KAR ทีละไฟล์"));
            ui.add(egui::TextEdit::multiline(&mut self.dirs).desired_rows(3).desired_width(f32::INFINITY));
            ui.horizontal(|ui| {
                if ui.button(t("เพิ่มโฟลเดอร์…")).clicked()
                    && let Some(d) = rfd::FileDialog::new().pick_folder()
                {
                    if !self.dirs.trim().is_empty() {
                        self.dirs.push('\n');
                    }
                    self.dirs.push_str(&d.to_string_lossy());
                }
                if let Some(s) = &self.scan {
                    ui.label(format!("{} {} {}", t("กำลังสแกน..."), s.progress.load(Ordering::Relaxed), t("ไฟล์")));
                } else if ui.button(t("สแกนเพลง")).clicked() {
                    library::set_setting(&self.db, "song_dirs", &self.dirs);
                    self.start_scan();
                }
            });

            ui.separator();
            ui.heading(t("เสียง"));
            ui.horizontal(|ui| {
                ui.label("SoundFont");
                ui.add(egui::TextEdit::singleline(&mut self.sf_path).desired_width(300.0));
                if ui.button(t("เลือก…")).clicked()
                    && let Some(f) = rfd::FileDialog::new().add_filter("SoundFont", &["sf2", "SF2"]).pick_file()
                {
                    self.sf_path = f.to_string_lossy().into_owned();
                }
                if ui.button(t("ใช้")).clicked() {
                    library::set_setting(&self.db, "soundfont", &self.sf_path);
                    self.restart_audio();
                }
            });

            ui.separator();
            ui.heading(t("เนื้อร้อง"));
            ui.horizontal(|ui| {
                ui.label(t("ฟอนต์"));
                let shown = if self.prefs.style.family.is_empty() { t("ค่าเริ่มต้นของระบบ").to_string() } else { self.prefs.style.family.clone() };
                egui::ComboBox::from_id_salt("font").selected_text(shown).height(400.0).show_ui(ui, |ui| {
                    if self.families.is_empty() {
                        self.families = self.renderer.families();
                    }
                    ui.selectable_value(&mut self.prefs.style.family, String::new(), t("ค่าเริ่มต้นของระบบ"));
                    for f in &self.families {
                        ui.selectable_value(&mut self.prefs.style.family, f.clone(), f);
                    }
                });
            });
            ui.add(egui::Slider::new(&mut self.prefs.lyric_scale, 0.5..=2.0).text(t("ขนาดตัวอักษร")));
            ui.horizontal(|ui| {
                ui.label(t("ยังไม่ร้อง"));
                ui.color_edit_button_srgb(&mut self.prefs.style.fill);
                ui.label(t("ขอบ"));
                ui.color_edit_button_srgb(&mut self.prefs.style.outline);
                ui.separator();
                ui.label(t("ร้องแล้ว"));
                ui.color_edit_button_srgb(&mut self.prefs.style.sung_fill);
                ui.label(t("ขอบ"));
                ui.color_edit_button_srgb(&mut self.prefs.style.sung_outline);
                if ui.button(t("ค่าเริ่มต้น")).clicked() {
                    self.prefs.style = Style { family: self.prefs.style.family.clone(), ..Style::default() };
                }
            });

            ui.separator();
            ui.heading(t("หน้าจอ"));
            ui.horizontal(|ui| {
                ui.label(t("ภาพพื้นหลัง"));
                ui.add(egui::TextEdit::singleline(&mut self.prefs.bg_path).desired_width(260.0).hint_text(t("ไม่มี")));
                if ui.button(t("รูป…")).clicked()
                    && let Some(f) = rfd::FileDialog::new().add_filter("Image", &["jpg", "jpeg", "png", "JPG", "PNG"]).pick_file()
                {
                    self.prefs.bg_path = f.to_string_lossy().into_owned();
                }
                if ui.button(t("โฟลเดอร์ (สไลด์)…")).clicked()
                    && let Some(d) = rfd::FileDialog::new().pick_folder()
                {
                    self.prefs.bg_path = d.to_string_lossy().into_owned();
                }
                if ui.button(t("ล้าง")).clicked() {
                    self.prefs.bg_path.clear();
                }
            });
            ui.add(egui::Slider::new(&mut self.prefs.bg_secs, 3.0..=120.0).text(t("เปลี่ยนภาพทุก (วินาที)")));
            ui.checkbox(&mut self.prefs.on_top, t("อยู่บนสุดตลอดเวลา"));
            ui.checkbox(&mut self.prefs.second_screen, t("ระบบ 2 หน้าจอ (ลากหน้าต่างที่สองไปจอที่ต้องการ แล้วดับเบิลคลิกเพื่อเต็มจอ)"));
            ui.horizontal(|ui| {
                ui.label(t("ภาษา"));
                ui.radio_value(&mut self.prefs.english, false, "ไทย");
                ui.radio_value(&mut self.prefs.english, true, "English");
            });

            ui.separator();
            ui.heading(t("มิกเซอร์"));
            let melody_shown = self.now.as_ref().map_or(0, |n| self.with_player(|p| p.song_program(n.vocal_ch)).unwrap_or(0));
            for (label, ch, lock) in [
                (t("ล็อกเสียงเบส"), 1u8, &mut self.prefs.locks.bass),
                (t("ล็อกชุดกลอง"), 9u8, &mut self.prefs.locks.drums),
                (t("ล็อกเสียงทำนอง"), 0u8, &mut self.prefs.locks.melody),
            ] {
                ui.horizontal(|ui| {
                    ui.label(label);
                    let shown = lock.unwrap_or(if ch == 1 { 33 } else if ch == 0 { melody_shown } else { 0 });
                    crate::mixer_ui::patch_combo(ui, ("lock", ch), ch, lock, shown, 200.0);
                });
            }
            ui.checkbox(&mut self.prefs.show_vu, t("แสดง VU meter บนจอ"));
            ui.add(egui::Slider::new(&mut self.prefs.vu_hold, 0.0..=5.0).text(t("ค้างค่าสูงสุด (วินาที)")));
            if ui.button(t("เปิดมิกเซอร์ (F2)")).clicked() {
                self.mixer_view = 1;
            }

            ui.separator();
            ui.heading(t("การเล่น"));
            ui.checkbox(&mut self.prefs.auto_next, t("เล่นเพลงถัดไปในคิวอัตโนมัติ"));
            ui.add(egui::Slider::new(&mut self.prefs.overlay_secs, 2.0..=15.0).text(t("ซ่อนช่องค้นหา/คิวหลัง (วินาที)")));
            ui.add(egui::Slider::new(&mut self.prefs.medley_bpm, 60.0..=200.0).text(t("BPM ของเมดเลย์")));

            ui.separator();
            ui.label(t("ปุ่มลัด: พิมพ์เพื่อค้นหา · ←→ รายชื่อเพลง · ↑↓ คิวเพลง · Ins/Del คีย์ · Ctrl+↑↓ ระดับเสียง · Ctrl+←→ เทมโป · \
                      * เสียงร้องนำ · Space รายละเอียดเพลง · F2 มิกเซอร์ · F3 เอฟเฟกต์ · F4 เมดเลย์ · F5 เล่น · F6 พัก · F7 หยุด · F8 เพลงก่อน · F9 เพลงถัดไป · \
                      F11 เต็มจอ · Ctrl+M K J H L U I O P กลอง"));
        });
        self.show_settings = open;
        if self.prefs.locks != before.locks {
            let locks = self.prefs.locks;
            self.with_player(|p| {
                p.locks = locks;
                p.apply_all();
            });
        }
        if self.prefs != before {
            if self.prefs.style != before.style || self.prefs.lyric_scale != before.lyric_scale {
                self.tex.clear();
            }
            crate::i18n::set_english(self.prefs.english);
            self.prefs.save(&self.db);
        }
    }
}

/// Medley default: from the bar of the first lyric, `MEDLEY_BARS` long.
fn default_cut(lines: &[Line], midi: &crate::player::Midi) -> (u32, u32) {
    let bar = midi.bar_ticks().max(1);
    let total = midi.end_tick / bar + 1;
    let first = lines.iter().map(Line::start).find(|&s| s != u32::MAX).unwrap_or(0) / bar;
    let a = first.min(total.saturating_sub(1));
    (a, (a + MEDLEY_BARS).min(total))
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let now = ctx.input(|i| i.time);
        if self.on_top_applied != Some(self.prefs.on_top) {
            let level = if self.prefs.on_top { egui::WindowLevel::AlwaysOnTop } else { egui::WindowLevel::Normal };
            ctx.send_viewport_cmd(egui::ViewportCommand::WindowLevel(level));
            self.on_top_applied = Some(self.prefs.on_top);
        }
        if self.scan.as_ref().is_some_and(|s| s.job.is_finished()) {
            let s = self.scan.take().unwrap();
            let msg = match s.job.join() {
                Ok(Ok(n)) => format!(
                    "{} {n} {} ({} {} {}){}",
                    t("สแกนเสร็จ: ได้"),
                    t("เพลง"),
                    t("ตรวจ"),
                    s.progress.load(Ordering::Relaxed),
                    t("รายการ"),
                    if n == 0 { format!(" {}", t("ไม่มีไฟล์ไหนเป็นเพลงที่สมบูรณ์")) } else { String::new() }
                ),
                Ok(Err(e)) => format!("{}: {e}", t("สแกนไม่สำเร็จ")),
                Err(_) => t("สแกนไม่สำเร็จ").into(),
            };
            self.toast(now, msg);
        }
        let done = self.with_player(|p| p.done()).unwrap_or(false);
        if done && self.now.is_some() {
            if self.prefs.auto_next || self.medley {
                self.play_next();
            } else {
                self.stop();
            }
        }
        let modal = self.delete_confirm.is_some() || self.confirm_exit || self.about_open || self.update_offer.is_some();
        if ctx.input(|i| i.viewport().close_requested()) && !self.allow_close {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.confirm_exit = true;
        }
        if modal {
            // dialogs own the keyboard
        } else if !self.show_settings {
            self.handle_input(&ctx);
        } else if ctx.input(|i| i.key_pressed(Key::F12)) {
            self.show_settings = false;
        }

        egui::CentralPanel::default().frame(egui::Frame::NONE).show(ui, |ui| self.draw_stage(ui, true));
        self.dialogs(&ctx, now);
        if self.prefs.second_screen {
            let mut close = false;
            let id = egui::ViewportId::from_hash_of("second-screen");
            if !self.second_raised {
                // new windows may open behind the main one (focus-stealing prevention)
                ctx.send_viewport_cmd_to(id, egui::ViewportCommand::Focus);
                self.second_raised = true;
            }
            ctx.show_viewport_immediate(
                id,
                egui::ViewportBuilder::default().with_title("Ultra Karaoke — 2").with_inner_size([960.0, 540.0]),
                |ui, _| {
                    egui::CentralPanel::default().frame(egui::Frame::NONE).show(ui, |ui| {
                        self.draw_stage(ui, false);
                        // F11 or double-click: fullscreen on whatever monitor this window sits on
                        let dbl = ui.interact(ui.max_rect(), ui.scope_id().with("s2"), egui::Sense::click()).double_clicked();
                        if dbl || ui.input(|i| i.key_pressed(Key::F11)) {
                            Self::toggle_fullscreen(ui.ctx());
                        }
                    });
                    close = ui.input(|i| i.viewport().close_requested());
                },
            );
            if close {
                self.second_raised = false;
                self.prefs.second_screen = false;
                self.prefs.save(&self.db);
            }
        }
        self.settings_ui(&ctx);
        if let Some(p) = self.player.clone() {
            let mut open = self.mixer_view != 0;
            match self.mixer_view {
                1 => crate::mixer_ui::channel_window(&ctx, &p, &mut open),
                2 if crate::mixer_ui::group_window(&ctx, &p, &mut self.prefs.groups, &mut open) => self.prefs.save(&self.db),
                _ => {}
            }
            if !open {
                self.mixer_view = 0;
            }
        }
        if self.fx_open {
            let mut open = true;
            let mut cfg = self.prefs.engine.clone();
            let mut dev = self.prefs.audio_device.clone();
            let action = crate::fx_ui::window(&ctx, &mut cfg, &mut dev, &self.devices, &self.ports, &self.sf_path, &mut open);
            self.fx_open = open;
            let now = ctx.input(|i| i.time);
            match action {
                crate::fx_ui::Action::None => {}
                crate::fx_ui::Action::Rescan => {
                    self.devices = output_devices();
                    self.ports = midi_ports();
                }
                crate::fx_ui::Action::Device => {
                    self.prefs.audio_device = dev;
                    self.prefs.save(&self.db);
                    self.restart_audio();
                }
                crate::fx_ui::Action::ReloadSoundFonts => {
                    self.prefs.engine = cfg.clone();
                    self.prefs.save(&self.db);
                    match load_soundfonts(&self.sf_path, &cfg) {
                        Ok((sfs, warn)) => {
                            if let Some(Err(e)) = self.with_player(|p| p.configure(cfg, Some(sfs))) {
                                self.toast(now, e);
                            }
                            if let Some(w) = warn {
                                self.toast(now, w);
                            }
                        }
                        Err(e) => self.toast(now, e),
                    }
                }
                crate::fx_ui::Action::MidiOuts | crate::fx_ui::Action::Tweak => {
                    let reconnect = action == crate::fx_ui::Action::MidiOuts;
                    self.prefs.engine = cfg.clone();
                    self.prefs.save(&self.db);
                    let (outs, err) = if reconnect { connect_midi(&cfg) } else { (Vec::new(), None) };
                    let r = self.with_player(|p| {
                        if reconnect {
                            p.set_midi_outs(outs);
                        }
                        p.tweak(cfg)
                    });
                    if let Some(e) = err.or(r.and_then(Result::err)) {
                        self.toast(now, e);
                    }
                }
            }
        }
        if self.now.is_some() || self.scan.is_some() {
            ctx.request_repaint();
        } else {
            ctx.request_repaint_after(std::time::Duration::from_millis(250)); // overlay/toast/slideshow timers
        }
    }
}
