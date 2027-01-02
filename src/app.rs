//! Full-screen, keyboard-driven karaoke stage (eXtreme Karaoke / HandyKaraoke workflow):
//! type anywhere to search, overlays pop up and hide themselves.

#[cfg(target_os = "android")]
mod android;
#[cfg(target_os = "android")]
pub use android::{Hosted, PIP, command, kept, left};
mod cache;
mod manage;
mod package;
mod remote;
mod share;
mod rhythms;
mod settings;

use crate::i18n::t;
use crate::library::{self, Mode, Song};
use crate::lyrics::{self, Renderer, Style};
use crate::media::{self, Media, Side};
use crate::ncn::Line;
use crate::engine::EngineCfg;
use crate::player::{Midi, Next, Player};
use crate::prefs::Prefs;
use crate::rhythm::Rhythm;
use crate::module::is_module;
use crate::scenes::{self, Scene};
use crate::{spectrum, wallpaper::{Heard, Wallpaper, is_html, page_of}};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use egui::{Align2, Color32, CornerRadius, Event, FontId, Key, Modifiers, Pos2, Rect, Stroke, TextureHandle, TextureOptions, Vec2};
use rusqlite::Connection;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::thread::JoinHandle;

const TOAST_SECS: f64 = 2.5;
const PANEL: Color32 = Color32::from_rgba_premultiplied(6, 10, 32, 225);
const ACCENT: Color32 = Color32::from_rgb(70, 140, 255);
const GOLD: Color32 = Color32::from_rgb(255, 205, 70);
pub(crate) use crate::theme::{ANDROID, touch};

/// Android's fonts have no note.
const NOTE: &str = if ANDROID { "BPM" } else { "♩" };
const NO_SOUNDFONT: &str = "ยังไม่มีซาวด์ฟ้อนท์ (.sf2) เพิ่มได้ที่ ตั้งค่า › ซาวด์ฟ้อนท์";
/// Where songs go on Android until another folder is chosen.
const HOME_ROOT: &str = library::HOME_ROOT;
/// On a TV the stage must not take the focus from the windows over it.
const STAGE_CLICK: egui::Sense = if ANDROID { egui::Sense::CLICK } else { egui::Sense::CLICK.union(egui::Sense::FOCUSABLE) };
/// Medley default length when a song has no cut yet.
const MEDLEY_BARS: u32 = 16;

const YT_OFF: &str = "ปิดการค้นหา YouTube อยู่ เปิดได้ที่ F12 › การค้นหา";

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

/// Enter as a dialog's "yes". With Tab on a button or a checkbox, Enter belongs to that one: on Cancel it cancels.
fn plain_enter(ui: &egui::Ui) -> bool {
    ui.memory(|m| m.focused().is_none()) && ui.input(|i| i.key_pressed(Key::Enter))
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
    /// Where a MIDI song started: the cut's first tick in a medley, else 0.
    start: u32,
}

/// Something played while no song is.
#[derive(Clone, Copy, PartialEq)]
enum Preview {
    /// The rhythm alone, from the stage or its window.
    Rhythm,
    /// The medley cut being set in the song list.
    Cut,
}

/// What a lined-up medley song was prepared from; a change means preparing it again.
type NextKey = (String, Option<(u32, u32)>, i32, f64);

/// Background image / slideshow state.
#[derive(Default)]
struct Bg {
    source: String,
    files: Vec<PathBuf>,
    shown: Option<(PathBuf, TextureHandle)>,
    live: Option<Live>,
    scene: Option<Scene>,
    /// Its file is no good, which has been said.
    failed: bool,
    sound: Option<Sound>,
}

/// The browser behind HTML backgrounds.
struct Live {
    page: Wallpaper,
    failed: bool,
}

/// What moving backgrounds get to hear.
struct Sound {
    midi: (f64, spectrum::Live),
    /// The MP3 playing now, as read for its levels.
    song: Option<(String, Heard)>,
    next: std::time::Instant,
    levels: spectrum::Levels,
}

pub struct App {
    db: Connection,
    db_path: PathBuf,
    prefs: Prefs,
    query: String,
    mode: Mode,
    /// Only songs of this genre are searched (`genre::GENRES`, "" = all).
    genre: &'static str,
    results: Vec<Song>,
    /// A YouTube search on its way; its songs become `results`.
    yt_rx: Option<std::sync::mpsc::Receiver<Result<Vec<Song>, String>>>,
    /// Search only this channel, picked from the list that `@` brings up.
    yt_in: Option<crate::prefs::Channel>,
    /// How the last YouTube search ended when it gave no songs.
    yt_note: String,
    /// Settings › YouTube channels: the link typed, its lookup on the way, and how the last one ended (text, failed).
    yt_link: String,
    /// Settings › Import / export: what to write, and the file being read with the parts it has and those chosen.
    export_parts: library::Parts,
    import_file: Option<(PathBuf, String, library::Parts, library::Parts)>,
    yt_add_rx: Option<std::sync::mpsc::Receiver<Result<crate::prefs::Channel, String>>>,
    yt_add_note: (String, bool),
    /// The YouTube song being saved to the cache, and the ids that failed since the start.
    cache_job: Option<cache::Job>,
    cache_failed: std::collections::HashSet<String>,
    cache_save: Option<cache::Save>,
    finder: Option<cache::Finder>,
    sel: usize,
    pre_key: i32,
    queue: Vec<Song>,
    pl_sel: usize,
    history: Vec<Song>,
    overlay: Overlay,
    overlay_until: f64,
    toast: Option<(String, f64)>,
    detail_until: f64,
    /// Transport buttons are on screen (they stay while the mouse rests on them).
    controls_up: bool,
    now: Option<Now>,
    player: Option<Arc<Mutex<Player>>>,
    /// The playing MP3 / video song; `None` while a MIDI song (or nothing) is on.
    media: Option<Media>,
    #[cfg(not(target_os = "android"))]
    video: Option<TextureHandle>,
    /// The size of the video now in `picture`.
    #[cfg(target_os = "android")]
    video: Option<[usize; 2]>,
    #[cfg(target_os = "android")]
    picture: Option<(egui::TextureId, crate::media::Picture)>,
    /// Side `*` goes back to when it turns the guide vocal off again.
    vocal_side: Side,
    /// Audio track last chosen on a file that has several.
    audio_track: usize,
    /// Guide vocal percentage of two-track songs while it is on.
    vocal_level: u8,
    _stream: Option<cpal::Stream>,
    /// When to try again to open the lost stream.
    audio_retry: f64,
    volume: f32,
    vocal_off: bool,
    medley: bool,
    /// The queue's first song, already handed to the player (None inside: it can't be).
    next: Option<(NextKey, Option<Now>)>,
    preview: Option<Preview>,
    /// What the player's drum loop was last set to.
    rhythm_sent: Option<Rhythm>,
    rhythm_win: Option<rhythms::RhythmWin>,
    renderer: Renderer,
    families: Vec<String>,
    tex: HashMap<String, Tex>,
    bg: Bg,
    scan: Option<Scan>,
    /// Profiles being brought to the same loudness (Settings › mixer profiles).
    matching: Option<crate::level::Matching>,
    genres_checked: bool,
    genre_job: Option<std::thread::JoinHandle<Result<(), String>>>,
    /// Genres were chosen while they were being worked out: do it once more.
    genres_again: bool,
    adding: Option<manage::Adding>,
    /// A title and artist being written into the song's file.
    tagging: Option<std::thread::JoinHandle<Result<(), String>>>,
    add_report: Option<manage::AddReport>,
    show_settings: bool,
    /// The song list window, while open.
    manage: Option<manage::Manage>,
    /// The dialog of a package being made or installed.
    pack: Option<package::Pack>,
    sf_path: String,
    dirs: String,
    on_top_applied: Option<bool>,
    /// Told whether the window is the active one, and what it was told last.
    #[cfg(not(target_os = "android"))]
    awake: (std::sync::mpsc::Sender<bool>, bool),
    mixer_open: bool,
    synth_open: bool,
    /// Mixer tab: 0 channels, 1 instrument families, 2 patch locks.
    mixer_tab: u8,
    /// Effects tab: 0 master, 1 buses.
    fx_tab: u8,
    settings_tab: usize,
    /// Settings › Search: the cache list instead of the channels.
    search_cache: bool,
    /// last `settings_rev` seen; the CLI bumps it, and the app then reloads its settings
    settings_rev: String,
    settings_rev_checked: f64,
    /// when to write `prefs`: a fader changes them on every frame, the disk gets them once it rests
    save_at: Option<f64>,
    /// egui's time at the last drawn frame, and when that was (see `App::now`).
    clock: (std::time::Instant, f64),
    /// Song folders as of the last scan (to flag an out-of-date library).
    scanned_dirs: String,
    /// Master VU peak-hold: (level, time it was set).
    vu_hold: (f32, f64),
    fx_open: bool,
    devices: Vec<String>,
    ports: Vec<String>,
    /// Delete-song dialog: (song, also delete its files).
    delete_confirm: Option<(Vec<Song>, bool)>,
    confirm_exit: bool,
    /// A program or library that has to be installed first, told in a window.
    missing: Option<String>,
    allow_close: bool,
    about_open: bool,
    /// The window "จอ 2".
    screens_open: bool,
    /// The donation QR code, while its window is open.
    donate: Option<TextureHandle>,
    update_rx: Option<std::sync::mpsc::Receiver<Result<Option<crate::update::Release>, String>>>,
    update_offer: Option<crate::update::Release>,
    /// An update is being downloaded; gives the program to start afterwards.
    install_rx: Option<std::sync::mpsc::Receiver<Result<PathBuf, String>>>,
    /// Asking whether to restart into the update just installed.
    restart_ask: Option<PathBuf>,
    /// Program to start once this one has closed.
    relaunch: Option<PathBuf>,
    /// The second-screen window was raised once since it opened.
    second_raised: bool,
    midi_in_conn: Option<midir::MidiInputConnection<()>>,
    in_ports: Vec<String>,
    /// The pending update check was started automatically: stay quiet unless there is news.
    update_silent: bool,
    /// Settings as they were last saved (the window edits a draft): (prefs, main SoundFont).
    settings_saved: Option<(Prefs, String, Vec<crate::vst::VstInfo>)>,
    /// Asking whether to save before closing the settings window.
    settings_ask: bool,
    icons: crate::mixer_ui::Icons,
    /// Group selected in Settings › instrument groups.
    group_sel: usize,
    /// Synth-mixer strip whose effects are open: (is a bus, its index).
    strip_fx: Option<(bool, usize)>,
    vst: crate::fx_ui::VstUi,
    vst_scan: Option<(Arc<AtomicUsize>, std::thread::JoinHandle<(Vec<crate::vst::VstInfo>, Vec<(PathBuf, &'static str)>)>)>,
    /// How the last plugin adding went, shown on its settings page.
    vst_result: (String, bool),
    /// Ticked rows of the list on the open settings page.
    rows: settings::Rows,
    editors: Vec<crate::vst::Editor>,
    remote: remote::Remote,
    share: share::Share,
    #[cfg(target_os = "android")]
    tv: android::Tv,
}

/// SoundFonts read so far, while something still plays them. None = could not be read.
static LOADED_SF: Mutex<Option<HashMap<String, Option<Weak<rustysynth::SoundFont>>>>> = Mutex::new(None);

fn load_sf(path: &str) -> Result<Arc<rustysynth::SoundFont>, String> {
    let mut loaded = LOADED_SF.lock().unwrap();
    let loaded = loaded.get_or_insert_default();
    if let Some(sf) = loaded.get(path).and_then(|w| w.as_ref()?.upgrade()) {
        return Ok(sf);
    }
    let read = || {
        let f = std::fs::File::open(path).map_err(|e| format!("SoundFont {path}: {e}"))?;
        #[cfg(target_os = "android")]
        return android::map_sf(&f).map(Arc::new).map_err(|e| format!("SoundFont {path}: {e}"));
        #[cfg(not(target_os = "android"))]
        let mut f = std::io::BufReader::new(f);
        #[cfg(not(target_os = "android"))]
        Ok(Arc::new(rustysynth::SoundFont::new(&mut f).map_err(|e| format!("SoundFont {path}: {e}"))?))
    };
    let sf = read();
    loaded.insert(path.into(), sf.as_ref().ok().map(Arc::downgrade));
    sf
}

/// A profile now plays from a listed SoundFont that is not loaded yet.
fn needs_soundfonts(cfg: &EngineCfg) -> bool {
    let loaded = LOADED_SF.lock().unwrap();
    let ready = |p: &String| loaded.as_ref().and_then(|l| l.get(p)).is_some_and(|w| w.as_ref().is_none_or(|w| w.strong_count() > 0));
    cfg.extra_soundfonts.iter().any(|p| cfg.soundfont_uses(p) > 0 && !ready(p))
}

/// Main SoundFont plus the engine's extras. The main one stands in for extras no profile plays (a
/// listed folder can hold gigabytes) and for broken ones, so that the SoundFont map's indices stay
/// valid; the error is returned alongside.
fn load_soundfonts(main: &str, cfg: &EngineCfg) -> Result<(Vec<Arc<rustysynth::SoundFont>>, Option<String>), String> {
    let main = load_sf(main)?;
    let mut err = None;
    let mut v = vec![main.clone()];
    for p in &cfg.extra_soundfonts {
        v.push(if cfg.soundfont_uses(p) > 0 {
            load_sf(p).unwrap_or_else(|e| {
                err = Some(e);
                main.clone()
            })
        } else {
            main.clone()
        });
    }
    Ok((v, err))
}

/// A list on a settings page.
#[derive(Clone, Copy, PartialEq)]
enum Pick {
    SoundFonts,
    Vst,
    Channels,
    Cache,
}

pub fn output_devices() -> Vec<String> {
    use cpal::traits::HostTrait;
    cpal::default_host().output_devices().map(|d| d.map(|d| d.to_string()).collect()).unwrap_or_default()
}

pub fn midi_in_ports() -> Vec<String> {
    midir::MidiInput::new("Ultra Karaoke in")
        .map(|m| m.ports().iter().filter_map(|p| m.port_name(p).ok()).collect())
        .unwrap_or_default()
}

/// Play a MIDI keyboard live through the player (synths, buses, FX).
fn connect_midi_in(name: &str, player: &Arc<Mutex<Player>>) -> Result<midir::MidiInputConnection<()>, String> {
    let m = midir::MidiInput::new("Ultra Karaoke in").map_err(|e| e.to_string())?;
    let port = m.ports().into_iter().find(|p| m.port_name(p).ok().as_deref() == Some(name)).ok_or(format!("MIDI in {name} not found"))?;
    let p = player.clone();
    m.connect(&port, "ultra-karaoke-in", move |_, msg, _| p.lock().unwrap().live(msg), ()).map_err(|e| e.to_string())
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

/// The output stream ended by itself: headphones were plugged in or pulled out, or the device is gone.
static AUDIO_LOST: AtomicBool = AtomicBool::new(false);

fn build_stream(device: &cpal::Device, config: cpal::StreamConfig, format: cpal::SampleFormat, channels: usize, player: &Arc<Mutex<Player>>) -> Result<cpal::Stream, String> {
    let p = player.clone();
    let err = |e: cpal::Error| {
        eprintln!("audio: {e}");
        if matches!(e.kind(), cpal::ErrorKind::DeviceNotAvailable | cpal::ErrorKind::StreamInvalidated) {
            AUDIO_LOST.store(true, Ordering::Relaxed);
        }
    };
    match format {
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
    .map_err(|e| e.to_string())
}

/// The chosen output device, or the system's when that one is not there.
fn output(prefs: &Prefs) -> Result<(cpal::Device, cpal::SupportedStreamConfig), String> {
    let host = cpal::default_host();
    let device = host
        .output_devices()
        .ok()
        .and_then(|mut it| it.find(|d| !prefs.audio_device.is_empty() && d.to_string() == prefs.audio_device))
        .or_else(|| host.default_output_device())
        .ok_or("no audio output device")?;
    let supported = device.default_output_config();
    // Windows 7 cannot open "whatever the default is", only the device that is it now
    #[cfg(windows)]
    if supported.is_err()
        && let Ok(id) = device.id()
        && let Some(d) = host.output_devices().ok().and_then(|mut it| it.find(|d| d.id().is_ok_and(|i| i == id)))
    {
        let supported = d.default_output_config().map_err(|e| e.to_string())?;
        return Ok((d, supported));
    }
    Ok((device, supported.map_err(|e| e.to_string())?))
}

/// Play `player` on the device, at the rate the player was made for.
fn open_stream(device: &cpal::Device, supported: cpal::SupportedStreamConfig, prefs: &Prefs, player: &Arc<Mutex<Player>>) -> Result<cpal::Stream, String> {
    AUDIO_LOST.store(false, Ordering::Relaxed);
    let format = supported.sample_format();
    let mut config: cpal::StreamConfig = supported.into();
    config.sample_rate = player.lock().unwrap().sample_rate as u32;
    let channels = config.channels as usize;
    let mut cfg = config;
    // a TV's slow processor needs some reserve, and nothing is played live there
    let latency_ms = if ANDROID && prefs.latency_ms == 0 { 40 } else { prefs.latency_ms };
    if latency_ms > 0 {
        cfg.buffer_size = cpal::BufferSize::Fixed(config.sample_rate * latency_ms / 1000);
    }
    let stream = match build_stream(device, cfg, format, channels, player) {
        Ok(s) => s,
        Err(_) if latency_ms > 0 => build_stream(device, config, format, channels, player)?, // device refused that buffer size
        Err(e) => return Err(e),
    };
    stream.play().map_err(|e| e.to_string())?;
    Ok(stream)
}

fn start_audio(sf_path: &str, prefs: &Prefs) -> Result<Audio, String> {
    let (sfs, warn) = load_soundfonts(sf_path, &prefs.engine)?;
    let (device, supported) = output(prefs)?;
    let rate = supported.sample_rate();
    let warn = warn.or(crate::vst::sync(&prefs.engine, Some(rate as f32)));
    let player = Arc::new(Mutex::new(Player::new(sfs, rate, prefs.engine.clone())?));
    let (outs, midi_err) = connect_midi(&prefs.engine);
    player.lock().unwrap().set_midi_outs(outs);
    let stream = open_stream(&device, supported, prefs, &player)?;
    #[cfg(target_os = "android")]
    android::playing(&player);
    Ok((player, stream, warn.or(midi_err)))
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

fn side_label(side: Side) -> &'static str {
    match side {
        Side::Both => t("เสียง: สองข้าง"),
        Side::Left => t("เสียง: ข้างซ้าย"),
        Side::Right => t("เสียง: ข้างขวา"),
    }
}

fn is_image(p: &Path) -> bool {
    let e = p.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    matches!(e.as_str(), "jpg" | "jpeg" | "png")
}

fn qr_texture(ctx: &egui::Context) -> Option<TextureHandle> {
    let img = image::load_from_memory(include_bytes!("../assets/donate-promptpay.png")).ok()?.to_rgba8();
    let ci = egui::ColorImage::from_rgba_unmultiplied([img.width() as usize, img.height() as usize], img.as_raw());
    Some(ctx.load_texture("donate", ci, TextureOptions::LINEAR))
}

fn load_image(p: &Path) -> Option<egui::ColorImage> {
    let img = image::open(p).ok()?.thumbnail(1920, 1920).to_rgba8();
    Some(egui::ColorImage::from_rgba_unmultiplied([img.width() as usize, img.height() as usize], img.as_raw()))
}

impl App {
    pub fn new(cc: &eframe::CreationContext) -> Self {
        let dir = library::data_dir();
        let _ = std::fs::create_dir_all(&dir);
        let db_path = dir.join("library.db");
        let db = library::open(&db_path).expect("open library db");
        let prefs = Prefs::load(&db);
        crate::i18n::set_english(prefs.english);
        let renderer = Renderer::new();
        lyrics::ui_font(&cc.egui_ctx);
        crate::theme::apply(&cc.egui_ctx);
        // the app's own data dir doubles as an eXtreme-style root (Data/, Songs/MIDI/..., SoundFont/)
        // unless another main folder is chosen; on Android it is one that other apps and a computer can put songs in
        let dir = library::home(&db);
        // a chosen one that is missing is on a drive that is not there now
        if library::chosen_home(&db).is_none() || dir.is_dir() {
            library::make_layout(&dir);
        }
        let mut dirs = library::get_setting(&db, "song_dirs");
        if dirs.is_empty() {
            dirs = library::home_songs(&dir).to_string_lossy().into_owned();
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
            manage: None,
            pack: None,
            db,
            db_path,
            prefs,
            query: String::new(),
            mode: Mode::All,
            genre: "",
            results: Vec::new(),
            yt_rx: None,
            yt_in: None,
            yt_note: String::new(),
            yt_link: String::new(),
            export_parts: library::ALL_PARTS,
            import_file: None,
            yt_add_rx: None,
            yt_add_note: Default::default(),
            cache_job: None,
            cache_failed: Default::default(),
            cache_save: None,
            finder: None,
            sel: 0,
            pre_key: 0,
            queue: Vec::new(),
            pl_sel: 0,
            history: Vec::new(),
            overlay: Overlay::None,
            overlay_until: 0.0,
            toast: None,
            detail_until: 0.0,
            controls_up: false,
            now: None,
            player: None,
            media: None,
            video: None,
            #[cfg(target_os = "android")]
            picture: None,
            vocal_side: Side::Left,
            audio_track: 1,
            vocal_level: 100,
            _stream: None,
            audio_retry: 0.0,
            volume: 0.8,
            vocal_off: false,
            medley: false,
            next: None,
            preview: None,
            rhythm_sent: None,
            rhythm_win: None,
            renderer,
            families: Vec::new(),
            tex: HashMap::new(),
            bg: Bg::default(),
            scan: None,
            matching: None,
            genres_checked: false,
            genre_job: None,
            genres_again: false,
            adding: None,
            tagging: None,
            add_report: None,
            sf_path,
            dirs,
            on_top_applied: None,
            #[cfg(not(target_os = "android"))]
            awake: (crate::awake::start(), false),
            mixer_open: false,
            synth_open: false,
            mixer_tab: 0,
            fx_tab: 0,
            settings_tab: 1, // the library: the first thing to set up
            search_cache: false,
            settings_rev: String::new(),
            settings_rev_checked: 0.0,
            save_at: None,
            clock: (std::time::Instant::now(), 0.0),
            scanned_dirs: String::new(),
            vu_hold: (0.0, 0.0),
            fx_open: false,
            devices: Vec::new(),
            ports: Vec::new(),
            delete_confirm: None,
            confirm_exit: false,
            missing: None,
            allow_close: false,
            about_open: false,
            screens_open: false,
            donate: None,
            update_rx: None,
            update_offer: None,
            install_rx: None,
            restart_ask: None,
            relaunch: None,
            second_raised: false,
            midi_in_conn: None,
            in_ports: Vec::new(),
            update_silent: false,
            settings_saved: None,
            settings_ask: false,
            icons: Default::default(),
            group_sel: 0,
            strip_fx: None,
            vst: Default::default(),
            vst_scan: None,
            vst_result: Default::default(),
            rows: Default::default(),
            editors: Vec::new(),
            remote: Default::default(),
            share: Default::default(),
            #[cfg(target_os = "android")]
            tv: Default::default(),
        };
        #[cfg(target_os = "android")]
        app.android_start();
        app.load_vst_list();
        app.settings_rev = library::get_setting(&app.db, "settings_rev");
        app.scanned_dirs = library::get_setting(&app.db, "scanned_dirs");
        if app.scanned_dirs.is_empty() && library::count(&app.db) > 0 {
            app.scanned_dirs = app.dirs.clone(); // libraries scanned before this setting existed
        }
        app.set_dirs(app.dirs_vec());
        app.restart_audio();
        crate::update::clean_up();
        crate::ytcache::clean_up(&app.db, &crate::ytcache::dir());
        if app.prefs.update_on_start {
            app.update_silent = true;
            app.check_updates();
        }
        // files given on the command line (or "open with") are queued straight away
        for a in std::env::args_os().skip(1).filter(|a| a != "--debug") {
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

    /// A dialog that owns the keyboard is open.
    fn modal(&self) -> bool {
        self.delete_confirm.is_some() || self.confirm_exit || self.pack.is_some() || self.missing.is_some() || self.donate.is_some() || self.about_open || self.update_offer.is_some() || self.restart_ask.is_some()
    }

    fn toast(&mut self, now: f64, msg: impl Into<String>) {
        self.toast = Some((msg.into(), now + TOAST_SECS));
    }

    fn restart_audio(&mut self) {
        self._stream = None;
        self.player = None;
        self.next = None;
        self.preview = None;
        self.rhythm_sent = None;
        if self.sf_path.is_empty() {
            self.toast(0.0, if ANDROID { t(NO_SOUNDFONT) } else { t("ยังไม่ได้เลือกซาวด์ฟ้อนท์ (.sf2) กด F12 เพื่อตั้งค่า") });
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
                    pl.locks = self.prefs.locks;
                    pl.apply_all();
                }
                self.player = Some(p);
                self._stream = Some(s);
                self.reconnect_midi_in();
            }
            Err(e) => self.toast(0.0, e),
        }
    }

    /// Go on playing where the lost stream stopped, on the device that is there now.
    fn reopen_audio(&mut self, now: f64) {
        if now < self.audio_retry || !AUDIO_LOST.load(Ordering::Relaxed) {
            return;
        }
        let Some(p) = self.player.clone() else { return };
        self._stream = None;
        match output(&self.prefs).and_then(|(device, supported)| open_stream(&device, supported, &self.prefs, &p)) {
            Ok(s) => self._stream = Some(s),
            Err(e) => {
                eprintln!("audio: {e}");
                AUDIO_LOST.store(true, Ordering::Relaxed);
                self.audio_retry = now + 1.0; // the new device may not be ready yet
            }
        }
    }

    fn reconnect_midi_in(&mut self) {
        self.midi_in_conn = None; // closes the old port
        if self.prefs.midi_in.is_empty() {
            return;
        }
        let Some(p) = self.player.clone() else { return };
        match connect_midi_in(&self.prefs.midi_in, &p) {
            Ok(c) => self.midi_in_conn = Some(c),
            Err(e) => self.toast(0.0, e),
        }
    }

    fn with_player<R>(&self, f: impl FnOnce(&mut Player) -> R) -> Option<R> {
        self.player.as_ref().map(|p| f(&mut p.lock().unwrap()))
    }

    fn root(&self) -> PathBuf {
        self.roots().first().map_or_else(|| library::home(&self.db), PathBuf::from)
    }

    /// Move the current song to the history.
    fn retire_now(&mut self) {
        if let Some(n) = self.now.take() {
            self.history.push(n.song);
            if self.history.len() > 200 {
                self.history.remove(0);
            }
        }
    }

    /// Medley cut in bars: set in the queue, else saved for the song, else worked out.
    fn cut_of(&self, song: &Song, l: &library::Loaded) -> (u32, u32) {
        song.cut.or_else(|| library::song_cut(&self.db, &song.path)).unwrap_or_else(|| default_cut(&l.lines, &l.midi))
    }

    /// Tempo as `147 BPM (+7)`. `change`: BPM added, or the speed of MP3/video, whose BPM is not known.
    fn tempo_label(&self, change: f64, bpm: f64) -> String {
        let midi = self.now.is_some() || self.preview.is_some();
        let tempo = t("เทมโป");
        match &self.media {
            Some(_) => format!("{tempo} {:.0}%", change * 100.0),
            None if !midi => format!("{tempo} -"),
            None if change.round() == 0.0 => format!("{tempo} {bpm:.0} BPM"),
            None => format!("{tempo} {bpm:.0} BPM ({change:+.0})"),
        }
    }

    fn stop_preview(&mut self) {
        if self.preview.take().is_some() && self.now.is_none() {
            self.with_player(|p| p.stop());
        }
    }

    /// Read a MIDI song; in a medley at the common tempo, with its cut as (start, end) ticks.
    fn prepare(&self, song: Song) -> Result<(Midi, Now, Option<(u32, u32)>), String> {
        let mut l = library::load(&song)?;
        let cut = self.medley.then(|| {
            l.midi.single_tempo(self.prefs.medley_bpm);
            let bar = l.midi.bar_ticks().max(1);
            let (a, b) = self.cut_of(&song, &l);
            (a * bar, b * bar)
        });
        Ok((l.midi, Now { song, lines: l.lines, vocal_ch: l.vocal_ch, start: cut.map_or(0, |c| c.0) }, cut))
    }

    /// The mixer profile a song plays with: the one it is tied to, else the one for its genre ("" = the default one).
    fn profile_for(&self, path: &str) -> String {
        self.prefs.profile_for(&self.db, path)
    }

    /// Switch to the song's own mixer profile, else the default one; synth_keep and a medley leave the current one.
    fn use_profile(&mut self, profile: &str) {
        let want = self.prefs.engine.profiles.iter().position(|p| p.name == profile).unwrap_or(0);
        if !self.prefs.synth_keep && !self.medley && want != self.prefs.engine.profile {
            let mut cfg = self.prefs.engine.clone();
            cfg.set_profile(want);
            let dev = self.prefs.audio_device.clone();
            self.apply_sound(crate::fx_ui::Action::Tweak, cfg, dev, 0.0);
        }
    }

    /// Medley: keep the queue's first song lined up in the player, so it can start on the beat.
    fn sync_next(&mut self) {
        let song = self.queue.first().filter(|s| self.medley && self.now.is_some() && self.media.is_none() && !library::is_media(s));
        let Some(song) = song else {
            if self.next.is_some() && self.with_player(|p| p.set_next(None)).unwrap_or(true) {
                self.next = None;
            }
            return;
        };
        let key: NextKey = (song.path.clone(), song.cut, song.transpose, self.prefs.medley_bpm);
        if self.next.as_ref().is_some_and(|n| n.0 == key) {
            return;
        }
        // an unreadable song is reported by play_next when its turn comes
        let (next, now) = match self.prepare(song.clone()) {
            Ok((midi, now, Some((start, end)))) => (Some(Next { midi, start, end, transpose: now.song.transpose, vocal_ch: now.vocal_ch }), Some(now)),
            _ => (None, None),
        };
        if self.with_player(|p| p.set_next(next)).unwrap_or(false) {
            self.next = Some((key, now));
        }
    }

    /// The player went on to the lined-up song by itself: catch up with it.
    fn adopt_next(&mut self) {
        let Some((_, Some(now))) = self.next.take() else { return };
        self.retire_now();
        self.tex.clear();
        if self.queue.first().is_some_and(|s| s.path == now.song.path) {
            self.queue.remove(0);
        }
        self.now = Some(now);
        self.detail_until = 0.0;
    }

    /// Go to the next queued song; in a medley, at the next bar line.
    fn skip(&mut self) {
        self.sync_next();
        if !self.with_player(Player::next_at_bar).unwrap_or(false) {
            self.play_next();
        }
    }

    fn play_next(&mut self) {
        self.next = None;
        self.preview = None;
        self.retire_now();
        self.tex.clear();
        self.close_media();
        while !self.queue.is_empty() {
            let song = self.queue.remove(0);
            if library::is_media(&song) {
                let track = library::vocal_track(&song.path).map(|p| p.to_string_lossy().into_owned());
                let level = if self.vocal_off { 0 } else { self.vocal_level };
                match Media::open(&self.media_path(&song), track.as_deref().map(|t| (t, level)), self.volume) {
                    Ok(mut m) => {
                        m.set_transpose(song.transpose);
                        m.prefer(if self.vocal_off { self.vocal_side } else { Side::Both }, self.audio_track);
                        self.with_player(|p| p.stop());
                        self.media = Some(m);
                        self.now = Some(Now { lines: library::media_lines(&song), song, vocal_ch: 8, start: 0 });
                        self.detail_until = f64::INFINITY;
                        return;
                    }
                    Err(e) if media::missing().is_some() => {
                        let how = t(if cfg!(windows) { "ไม่พบ libmpv-2.dll จึงเล่น MP3 วิดีโอ และ YouTube ไม่ได้\nกรุณาติดตั้ง Ultra Karaoke ใหม่" } else { "ไม่พบ libmpv จึงเล่น MP3 วิดีโอ และ YouTube ไม่ได้\nกรุณาติดตั้ง libmpv แล้วเปิดโปรแกรมใหม่" });
                        self.missing = Some(format!("{how}\n\n{e}"));
                    }
                    Err(e) => self.toast(0.0, format!("{}: {e}", song.title)),
                }
                continue;
            }
            let title = song.title.clone();
            match self.prepare(song) {
                Ok((midi, now, cut)) => {
                    self.use_profile(&self.profile_for(&now.song.path)); // before load, so it seeks with it
                    let mute = self.vocal_off.then_some(now.vocal_ch);
                    self.with_player(|p| {
                        p.melody_ch = now.vocal_ch;
                        p.load(midi);
                        p.set_transpose(now.song.transpose);
                        p.set_mute(mute);
                        p.bpm_add = 0.0;
                        if let Some((start, end)) = cut {
                            p.seek(start);
                            p.stop_at = Some(end);
                            p.rhythm_from(start);
                        }
                    });
                    self.now = Some(now);
                    self.detail_until = if self.medley { 0.0 } else { f64::INFINITY }; // title card until the first lyric
                    return;
                }
                Err(e) => self.toast(0.0, format!("{title}: {e}")),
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
        self.close_media();
        self.preview = None;
        self.with_player(|p| p.stop());
    }

    /// Home: the current song again from its start (of the cut, in a medley), or the last one played when none is on.
    fn restart(&mut self) {
        let Some(start) = self.now.as_ref().map(|n| n.start) else { return self.play_previous() };
        match &mut self.media {
            Some(m) => m.seek(0),
            None => {
                self.with_player(|p| p.seek(start));
            }
        }
        self.set_playing(true);
        self.detail_until = f64::INFINITY;
    }

    fn close_media(&mut self) {
        self.media = None;
        self.video = None;
    }

    fn set_playing(&self, on: bool) {
        match &self.media {
            Some(m) => m.set_playing(on),
            None => {
                self.with_player(|p| p.set_playing(on));
            }
        }
    }

    fn toggle_pause(&self) {
        let playing = self.media.as_ref().map(Media::playing).or_else(|| self.with_player(|p| p.playing));
        self.set_playing(!playing.unwrap_or(false));
    }

    fn apply_volume(&self) {
        let v = self.volume;
        if let Some(m) = &self.media {
            m.set_volume(v);
        }
        self.with_player(|p| p.set_volume(v));
    }

    /// Guide vocal percentage of a two-track song (0 = off, keeping the level to come back to).
    fn set_vocal(&mut self, level: u8, now: f64) {
        let Some(m) = &mut self.media else { return };
        m.set_vocal(level);
        self.vocal_off = level == 0;
        if level > 0 {
            self.vocal_level = level;
        }
        self.toast(now, format!("{} {level}%", t("เสียงร้อง")));
    }

    /// Which stereo side of a single-track MP3 / video is heard.
    fn set_side(&mut self, side: Side, now: f64) {
        let Some(m) = &mut self.media else { return };
        m.set_side(side);
        self.vocal_off = side != Side::Both;
        if self.vocal_off {
            self.vocal_side = side;
        }
        self.toast(now, side_label(side));
    }

    /// Switch between the audio tracks of a file that has several (one of them without the vocal).
    fn set_track(&mut self, n: usize, now: f64) {
        let Some(m) = &mut self.media else { return };
        m.set_track(n);
        self.audio_track = n;
        self.toast(now, format!("{} {n}", t("แทร็กเสียง")));
    }

    /// The same choices as `*` and `+` / `-`, for people using the mouse or a touch screen.
    fn vocal_menu(&mut self, ui: &mut egui::Ui, now: f64) {
        if let Some(level) = self.media.as_ref().and_then(|m| m.vocal) {
            for v in [0u8, 25, 50, 75, 100] {
                let label = if v == 0 { t("ปิด").to_string() } else { format!("{v}%") };
                if ui.radio(level == v, label).clicked() {
                    self.set_vocal(v, now);
                    ui.close();
                }
            }
        } else if let Some((side, track, tracks)) = self.media.as_ref().map(|m| (m.side, m.track, m.tracks.clone())) {
            if tracks.len() > 1 {
                for (i, name) in tracks.iter().enumerate() {
                    let label = format!("{} {}  {name}", t("แทร็กเสียง"), i + 1);
                    if ui.radio(track == i + 1, label.trim_end()).clicked() {
                        self.set_track(i + 1, now);
                        ui.close();
                    }
                }
                ui.separator();
            }
            for s in [Side::Both, Side::Left, Side::Right] {
                if ui.radio(side == s, side_label(s)).clicked() {
                    self.set_side(s, now);
                    ui.close();
                }
            }
        } else {
            for (off, label) in [(false, t("เปิด")), (true, t("ปิด"))] {
                if ui.radio(self.vocal_off == off, label).clicked() {
                    if self.vocal_off != off {
                        self.toggle_vocal(now);
                    }
                    ui.close();
                }
            }
        }
    }

    /// `*`: the guide vocal channel of a MIDI song; for MP3 / video, which stereo side is heard.
    fn toggle_vocal(&mut self, now: f64) {
        if let Some(level) = self.media.as_ref().and_then(|m| m.vocal) {
            let to = if level == 0 { self.vocal_level } else { 0 };
            self.set_vocal(to, now);
            return;
        }
        if let Some(n) = self.media.as_ref().filter(|m| m.tracks.len() > 1).map(|m| m.track % m.tracks.len() + 1) {
            self.set_track(n, now);
            return;
        }
        if let Some(side) = self.media.as_ref().map(|m| m.side.next()) {
            self.set_side(side, now);
            return;
        }
        let msg = {
            self.vocal_off = !self.vocal_off;
            let ch = self.now.as_ref().map(|n| n.vocal_ch);
            let off = self.vocal_off;
            self.with_player(|p| p.set_mute(if off { ch } else { None }));
            if off { t("เสียงร้องนำ: ปิด") } else { t("เสียงร้องนำ: เปิด") }
        };
        self.toast(now, msg);
    }

    fn enqueue(&mut self, s: Song) {
        self.queue.push(s);
        if self.now.is_none() {
            self.play_next();
        }
    }

    fn start_scan(&mut self) {
        if self.adding.is_some() {
            return; // the scan would replace the list without the songs still being added
        }
        library::set_setting(&self.db, "song_dirs", &self.dirs);
        library::set_setting(&self.db, "scanned_dirs", &self.dirs);
        self.scanned_dirs = self.dirs.clone();
        let dirs: Vec<PathBuf> = self.dirs.lines().map(str::trim).filter(|l| !l.is_empty()).map(PathBuf::from).collect();
        let progress = Arc::new(AtomicUsize::new(0));
        let (pr, path) = (progress.clone(), self.db_path.clone());
        let job = std::thread::spawn(move || {
            let mut db = library::open(&path).map_err(|e| e.to_string())?;
            library::scan(&mut db, &dirs, &pr).map_err(|e| e.to_string())
        });
        self.scan = Some(Scan { progress, job });
    }

    /// Bring all profiles to the same loudness in the background; `poll_matching` takes the result.
    fn start_matching(&mut self, cfg: EngineCfg, live: bool) {
        let (main, c) = (self.sf_path.clone(), cfg.clone());
        self.matching = Some(crate::level::start(move || load_soundfonts(&main, &c).map(|(sfs, _)| sfs), cfg, self.db_path.clone(), live));
    }

    fn poll_matching(&mut self, now: f64) {
        let Some((live, r)) = self.matching.as_mut().and_then(|m| Some((m.live, m.result()?))) else { return };
        self.matching = None;
        let levels = match r {
            Ok(levels) if levels.is_empty() => return self.toast(now, t("วัดไม่ได้ ต้องมีเพลง MIDI ในคลังเพลงก่อน")),
            Ok(levels) => levels,
            Err(e) => return self.toast(now, e),
        };
        let mut cfg = self.prefs.engine.clone();
        for p in &mut cfg.profiles {
            if let Some((_, gain)) = levels.iter().find(|(name, _)| *name == p.name) {
                p.gain = *gain;
            }
        }
        let left = (0..cfg.profiles.len()).filter(|&i| crate::level::has_plugins(&cfg, i)).map(|i| crate::mixer_ui::profile_name(&cfg, i)).collect::<Vec<_>>();
        if live {
            let dev = self.prefs.audio_device.clone();
            self.apply_sound(crate::fx_ui::Action::Tweak, cfg, dev, now);
        } else {
            self.prefs.engine = cfg; // the settings' draft
        }
        let done = if live { t("ปรับทุกโปรไฟล์ให้ดังใกล้เคียงกันแล้ว") } else { t("ปรับทุกโปรไฟล์ให้ดังใกล้เคียงกันแล้ว กด บันทึก เพื่อใช้") };
        self.toast(now, if left.is_empty() { done.into() } else { format!("{done} ({}: {})", t("ต้องปรับเอง เพราะใช้ปลั๊กอิน"), left.join(", ")) });
    }

    /// Work out the songs' genres again in the background; `poll` lists the results anew.
    fn start_genres(&mut self) {
        if self.genre_job.is_some() {
            self.genres_again = true;
            return;
        }
        let path = self.db_path.clone();
        self.genre_job = Some(std::thread::spawn(move || {
            let db = library::open(&path).map_err(|e| e.to_string())?;
            crate::genre::assign(&db).map_err(|e| e.to_string())
        }));
    }

    fn research(&mut self) {
        self.yt_rx = None; // a search still running is for the old text
        self.yt_note.clear();
        if self.prefs.yt_enabled && let Some(name) = self.query.strip_prefix('@') {
            self.mode = Mode::YouTube;
            self.results = crate::youtube::pick_channel(name, &self.prefs.yt_channels);
            if self.results.is_empty() {
                self.yt_note = t("ไม่มีช่องชื่อนี้ในรายการ เพิ่มช่องได้ที่ F12 › การค้นหา").into();
            }
        } else {
            self.results = library::search_ranked(&self.db, &self.query, self.mode, 500, &self.prefs.search_order, self.genre);
        }
        if self.mode != Mode::YouTube {
            self.yt_in = None;
        }
        self.sel = 0;
        self.pre_key = 0;
    }

    /// What is searched, for the head of the results: the mode and the genre.
    fn search_label(&self) -> String {
        let mode = t(self.mode.label());
        if let Some(c) = self.yt_in.as_ref().filter(|_| !self.query.starts_with('@')) {
            return format!("{mode} · {}", c.name);
        }
        if self.genre.is_empty() || self.mode == Mode::YouTube { mode.into() } else { format!("{mode} · {}", t(crate::genre::label(self.genre))) }
    }

    /// A channel's `@name` means nothing in the library, and would lead back to the channels.
    fn drop_channel_text(&mut self) {
        if self.query.starts_with('@') {
            self.query.clear();
        }
    }

    /// The rows found are channels, one of which is to be searched.
    fn picking_channel(&self) -> bool {
        self.results.first().is_some_and(|s| s.kind == crate::youtube::CHANNEL)
    }

    /// The search settings changed: list again, and leave YouTube when it was turned off.
    fn refresh_search(&mut self) {
        if !self.prefs.yt_enabled && self.mode == Mode::YouTube {
            self.mode = Mode::All;
        }
        if self.mode != Mode::YouTube {
            self.research();
        }
    }

    /// Look for the typed text on YouTube. Only on Enter: a search takes a few seconds, too long for every key press.
    fn search_youtube(&mut self) {
        self.mode = Mode::YouTube;
        self.research();
        if self.query.starts_with('@') {
            return; // the channels to pick from are listed
        }
        let (tx, rx) = std::sync::mpsc::channel();
        let query = self.query.trim().to_string();
        let one = self.yt_in.clone().filter(|_| !crate::youtube::is_link(&query));
        let (channels, verified) = (self.prefs.yt_channels.clone(), self.prefs.yt_verified);
        std::thread::spawn(move || {
            let _ = tx.send(match one {
                Some(c) => crate::youtube::search_in(&query, &c),
                None => crate::youtube::find(&query, &channels, verified),
            });
        });
        self.yt_rx = Some(rx);
    }

    /// Text pasted on the stage goes into the search; a link to a video is looked up at once.
    fn paste(&mut self, text: &str, now: f64) {
        let text = text.trim().lines().next().unwrap_or_default();
        if text.is_empty() {
            return;
        }
        let link = crate::youtube::is_link(text);
        if link || self.overlay != Overlay::Search {
            self.query.clear();
        }
        self.query.push_str(text);
        self.overlay = Overlay::Search;
        self.overlay_until = now + self.overlay_secs();
        if link && self.prefs.yt_enabled {
            self.search_youtube();
            return;
        }
        self.research();
        if link {
            self.toast(now, t(YT_OFF));
        }
    }

    /// Shift+Tab: straight between the library and YouTube, keeping the text typed so far.
    fn toggle_youtube(&mut self, now: f64) {
        if !self.prefs.yt_enabled {
            self.toast(now, t(YT_OFF));
            return;
        }
        if self.overlay != Overlay::Search {
            self.query.clear();
            self.overlay = Overlay::Search;
            self.overlay_until = now + self.overlay_secs();
        }
        if self.mode == Mode::YouTube {
            self.mode = Mode::All;
            self.drop_channel_text();
            self.research();
        } else if self.query.trim().is_empty() {
            self.mode = Mode::YouTube;
            self.research();
        } else {
            self.search_youtube();
        }
    }

    fn poll_youtube(&mut self, now: f64) {
        let Some(rx) = &self.yt_rx else { return };
        self.overlay_until = self.overlay_until.max(now + self.overlay_secs()); // don't hide while waiting
        let Ok(r) = rx.try_recv() else { return };
        self.yt_rx = None;
        match r {
            Ok(songs) if songs.is_empty() && self.yt_in.is_some() => self.yt_note = t("ไม่พบคาราโอเกะเพลงนี้ในช่องนี้ ลบคำค้นให้หมดแล้วกด Backspace เพื่อค้นทุกช่อง").into(),
            Ok(songs) if songs.is_empty() => self.yt_note = t("ไม่พบคาราโอเกะ official ของเพลงนี้ ลองใส่ชื่อศิลปินด้วย วางลิงก์คลิป หรือเพิ่มช่องที่ F12 › การค้นหา").into(),
            Ok(songs) => self.results = songs,
            Err(e) => {
                self.yt_note = e;
                self.check_ytdlp();
            }
        }
    }

    fn check_ytdlp(&mut self) {
        if !ANDROID && !crate::youtube::installed() {
            self.missing = Some(t(if cfg!(windows) { "ไม่พบ yt-dlp.exe จึงค้นและเล่นจาก YouTube ไม่ได้\nกรุณาติดตั้ง Ultra Karaoke ใหม่" } else { "ไม่พบ yt-dlp จึงค้นและเล่นจาก YouTube ไม่ได้\nกรุณาติดตั้ง yt-dlp" }).into());
        }
    }

    /// How long the search and the queue stay up; a remote or a finger takes longer than a keyboard.
    fn overlay_secs(&self) -> f64 {
        self.prefs.overlay_secs.max(if ANDROID { 20.0 } else { 0.0 })
    }

    /// Played songs listed above the queue when "keep played songs" is on (most recent last).
    fn hist_n(&self) -> usize {
        if self.prefs.keep_played { self.history.len().min(30) } else { 0 }
    }

    /// The queue index under the playlist cursor (None on a played-song row).
    fn sel_queue(&self) -> Option<usize> {
        self.pl_sel.checked_sub(self.hist_n()).filter(|&i| i < self.queue.len())
    }

    fn pl_total(&self) -> usize {
        self.hist_n() + self.queue.len()
    }

    fn change_key(&mut self, d: i32, t_now: f64) {
        match self.overlay {
            Overlay::Search => self.pre_key = (self.pre_key + d).clamp(-12, 12),
            Overlay::Playlist => {
                if let Some(s) = self.sel_queue().and_then(|i| self.queue.get_mut(i)) {
                    s.transpose = (s.transpose + d).clamp(-12, 12);
                }
            }
            _ => {
                if let Some(k) = self.change_song_key(d) {
                    self.toast(t_now, format!("{} {k:+}", t("คีย์เพลง")));
                }
            }
        }
    }

    /// Change the playing song's key; returns the new one.
    fn change_song_key(&mut self, d: i32) -> Option<i32> {
        match &mut self.media {
            Some(m) => {
                m.set_transpose(m.transpose + d);
                Some(m.transpose)
            }
            None => self.with_player(|p| {
                let k = p.transpose + d;
                p.set_transpose(k);
                p.transpose
            }),
        }
    }

    /// One step is 1 BPM, or 5% of the speed for MP3 / video. Returns what `tempo_label` shows.
    fn change_tempo(&mut self, d: f64) -> Option<(f64, f64)> {
        match &mut self.media {
            Some(m) => {
                m.set_speed((m.speed + d * 0.05).clamp(0.5, 1.5));
                Some((m.speed, 0.0))
            }
            None => self.with_player(|p| {
                p.change_bpm(d);
                (p.bpm_add, p.bpm())
            }),
        }
    }

    fn toggle_medley(&mut self, now: f64) {
        self.medley = !self.medley;
        let msg = if self.medley {
            format!("{}: {} ({NOTE} {:.0})", t("เมดเลย์"), t("เปิด"), self.prefs.medley_bpm)
        } else {
            format!("{}: {}", t("เมดเลย์"), t("ปิด"))
        };
        self.toast(now, msg);
    }

    /// Go to a part (0 to 1) of the playing song.
    fn seek_to(&mut self, part: f32) {
        match &mut self.media {
            Some(m) => m.seek((m.end_tick() as f32 * part) as u32),
            None => {
                self.with_player(|p| p.seek((p.end_tick() as f32 * part) as u32));
            }
        }
    }

    /// The song under the playlist cursor, played ones included.
    fn sel_song(&self) -> Option<&Song> {
        let h = self.hist_n();
        if self.pl_sel < h { self.history.get(self.history.len() - h + self.pl_sel) } else { self.sel_queue().map(|i| &self.queue[i]) }
    }

    /// Tie the song under the playlist cursor to the previous / next mixer profile; before the first: not tied, by genre.
    fn change_song_profile(&mut self, d: isize, t_now: f64) {
        let Some(path) = self.sel_song().filter(|s| !library::is_media(s)).map(|s| s.path.clone()) else { return };
        let profiles = &self.prefs.engine.profiles;
        if profiles.len() < 2 {
            return self.toast(t_now, t("ยังไม่มีโปรไฟล์อื่น เพิ่มได้ที่ ตั้งค่า (F12) › โปรไฟล์มิกเซอร์"));
        }
        let tied = library::song_profile(&self.db, &path);
        let at = profiles.iter().position(|p| p.name == tied).map_or(0, |i| i + 1);
        let to = (at as isize + d).rem_euclid(profiles.len() as isize + 1) as usize;
        self.tie_profile(&path, to.checked_sub(1), t_now);
    }

    /// Tie a song to mixer profile `to` (`None` = to none); a song playing now switches to it.
    fn tie_profile(&mut self, path: &str, to: Option<usize>, t_now: f64) {
        let name = to.map_or(String::new(), |i| self.prefs.engine.profiles[i].name.clone());
        library::set_song_profile(&self.db, path, &name);
        if self.prefs.synth_keep {
            self.toast(t_now, t("จำไว้แล้ว แต่ยังไม่มีผล เพราะซินธ์มิกเซอร์ (F10) › ตัวเลือก ตั้งให้ค้างโปรไฟล์ปัจจุบันไว้"));
        } else if self.now.as_ref().is_some_and(|n| n.song.path == path) {
            self.use_profile(&self.profile_for(path));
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
            Ok(mut songs) => {
                library::locate(&self.db, &mut songs);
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
        let Some(s) = self.sel_queue().and_then(|i| self.queue.get(i)) else { return };
        let Some((a, b, bars)) = self.medley_cut(s) else { return };
        self.overlay = Overlay::Medley(a, b, bars);
    }

    /// A MIDI song's medley cut: (start bar, end bar, total bars).
    fn medley_cut(&self, s: &Song) -> Option<(u32, u32, u32)> {
        let l = library::load(s).ok()?;
        let bars = l.midi.end_tick / l.midi.bar_ticks().max(1) + 1;
        let (a, b) = self.cut_of(s, &l);
        Some((a.min(bars - 1), b.min(bars), bars))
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
                        self.toggle_vocal(now);
                        continue;
                    }
                    if (s == "+" || s == "-") && self.overlay != Overlay::Search
                        && let Some(level) = self.media.as_ref().and_then(|m| m.vocal)
                    {
                        let level = if s == "+" { level + 10 } else { level.saturating_sub(10) };
                        self.set_vocal(level.min(100), now);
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
                    self.overlay_until = now + self.overlay_secs();
                }
                Event::Paste(s) if !matches!(self.overlay, Overlay::Medley(..)) => self.paste(&s, now),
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
                self.overlay_until = self.overlay_until.max(now + self.overlay_secs());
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
                    if let Some(s) = self.sel_queue().and_then(|i| self.queue.get_mut(i)) {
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
            (Key::F12, _) => self.show_settings = true,
            (Key::F2, _) => self.mixer_open = !self.mixer_open,
            (Key::F10, _) => self.synth_open = !self.synth_open,
            (Key::F3, _) => self.fx_open = !self.fx_open,
            (Key::B, _) if ctrl => {
                self.prefs.show_progress = !self.prefs.show_progress;
                self.prefs.save(&self.db);
                let state = if self.prefs.show_progress { t("เปิด") } else { t("ปิด") };
                self.toast(now, format!("{}: {state}", t("แถบความคืบหน้า")));
            }
            (Key::Enter, _) if ctrl => self.toggle_solo(now),
            (Key::R, _) if ctrl => self.toggle_rhythm(now),
            (Key::F4, _) => self.toggle_medley(now),
            (Key::Home, _) => self.restart(),
            (Key::F5, _) => {
                if self.now.is_none() {
                    self.play_next();
                } else {
                    self.set_playing(true);
                }
            }
            (Key::F6, _) => self.toggle_pause(),
            (Key::F7, _) => self.stop(),
            (Key::End, _) => self.skip(), // skip to the next queued song
            (Key::F8, _) => self.play_previous(),
            (Key::F9, _) => self.skip(),
            (Key::Space, Overlay::None) => self.detail_until = now + 4.0,
            (Key::Space, Overlay::Playlist) if self.medley => self.edit_medley(),
            (Key::S, Overlay::Playlist) if ctrl => self.save_playlist(now),
            (Key::O, Overlay::Playlist) if ctrl => self.pick_playlist(now),
            // without a numeric keypad: F1 is `*`, Shift+↑/↓ is `+` / `-`
            (Key::F1, _) => self.toggle_vocal(now),
            (Key::ArrowUp | Key::ArrowDown, Overlay::None) if m.shift && !ctrl => {
                if let Some(level) = self.media.as_ref().and_then(|m| m.vocal) {
                    let level = if key == Key::ArrowUp { level + 10 } else { level.saturating_sub(10) };
                    self.set_vocal(level.min(100), now);
                }
            }
            (Key::ArrowUp | Key::ArrowDown, _) if ctrl => self.ctrl_updown(if key == Key::ArrowUp { 1 } else { -1 }, now),
            (Key::ArrowLeft | Key::ArrowRight, Overlay::None) if ctrl => {
                let d = if key == Key::ArrowRight { 1.0 } else { -1.0 };
                if let Some((s, bpm)) = self.change_tempo(d) {
                    self.toast(now, self.tempo_label(s, bpm));
                }
            }
            (Key::Insert, _) => self.change_key(1, now),
            // ←/→ with nothing open: back to the last search where it was left, else browse the whole library
            (Key::ArrowLeft | Key::ArrowRight, Overlay::None) => {
                self.overlay = Overlay::Search;
                if (self.query.is_empty() || self.results.is_empty()) && self.yt_rx.is_none() {
                    self.query.clear();
                    if self.mode == Mode::YouTube {
                        self.mode = Mode::All; // there is no list to browse there
                    }
                    self.research();
                }
                self.pre_key = 0;
                self.overlay_until = now + self.overlay_secs();
            }
            // search
            (Key::ArrowLeft | Key::ArrowRight, Overlay::Search) if ctrl && self.mode != Mode::YouTube => {
                self.genre = crate::genre::step(self.genre, if key == Key::ArrowRight { 1 } else { -1 });
                self.research();
            }
            (Key::ArrowRight, Overlay::Search) => {
                self.sel = (self.sel + 1).min(self.results.len().saturating_sub(1));
                self.pre_key = 0;
            }
            (Key::ArrowLeft, Overlay::Search) => {
                self.sel = self.sel.saturating_sub(1);
                self.pre_key = 0;
            }
            // as in HandyKaraoke: Ctrl+Delete deletes, Delete alone lowers the key
            (Key::Delete, Overlay::Search) if ctrl => {
                if let Some(s) = self.results.get(self.sel).filter(|_| self.mode != Mode::YouTube).cloned() {
                    self.delete_confirm = Some((vec![s], false));
                }
            }
            (Key::Delete, Overlay::None | Overlay::Search) => self.change_key(-1, now),
            (Key::Tab, _) if m.shift => self.toggle_youtube(now),
            (Key::Tab, Overlay::Search) => {
                self.drop_channel_text();
                self.mode = self.mode.next();
                if self.mode == Mode::YouTube && !self.prefs.yt_enabled {
                    self.mode = Mode::All;
                }
                self.research();
            }
            (Key::Backspace, Overlay::Search) => {
                if self.query.pop().is_none() {
                    self.yt_in = None;
                }
                self.research();
            }
            (Key::Enter, Overlay::Search) if self.results.is_empty() && !self.query.trim().is_empty() => {
                if self.yt_rx.is_none() && self.prefs.yt_enabled {
                    self.search_youtube();
                }
            }
            (Key::Enter, Overlay::Search) if self.picking_channel() => {
                let id = &self.results[self.sel].path;
                self.yt_in = self.prefs.yt_channels.iter().find(|c| c.id == *id).cloned();
                self.query.clear();
                self.research();
                #[cfg(target_os = "android")]
                self.ask_search();
            }
            (Key::Enter, Overlay::Search) => {
                if let Some(mut s) = self.results.get(self.sel).cloned() {
                    s.transpose = self.pre_key;
                    self.toast(now, format!("{}: {}", t("เพิ่มเข้าคิว"), named(&s)));
                    self.enqueue(s);
                }
                self.overlay = Overlay::None;
            }
            (Key::ArrowUp, Overlay::Search) if self.picking_channel() => self.sel = self.sel.saturating_sub(1),
            (Key::ArrowDown, Overlay::Search) if self.picking_channel() => self.sel = (self.sel + 1).min(self.results.len() - 1),
            // playlist
            (Key::ArrowUp | Key::ArrowDown, Overlay::None | Overlay::Search) => {
                self.overlay = Overlay::Playlist;
                // start on the first upcoming song, below any played ones
                self.pl_sel = self.hist_n().min(self.pl_total().saturating_sub(1));
                self.overlay_until = now + self.overlay_secs();
            }
            (Key::ArrowUp, Overlay::Playlist) => self.pl_sel = self.pl_sel.saturating_sub(1),
            (Key::ArrowDown, Overlay::Playlist) => self.pl_sel = (self.pl_sel + 1).min(self.pl_total().saturating_sub(1)),
            (Key::ArrowLeft | Key::ArrowRight, Overlay::Playlist) if !ctrl => self.change_song_profile(if key == Key::ArrowLeft { -1 } else { 1 }, now),
            (Key::Delete, Overlay::Playlist) => {
                let h = self.hist_n();
                if let Some(qi) = self.sel_queue() {
                    self.queue.remove(qi);
                } else if self.pl_sel < h {
                    self.history.remove(self.history.len() - h + self.pl_sel);
                }
                self.pl_sel = self.pl_sel.min(self.pl_total().saturating_sub(1));
            }
            (Key::PageUp, Overlay::Playlist) if self.sel_queue().is_some_and(|i| i > 0) => {
                let i = self.sel_queue().unwrap();
                self.queue.swap(i, i - 1);
                self.pl_sel -= 1;
            }
            (Key::PageDown, Overlay::Playlist) if self.sel_queue().is_some_and(|i| i + 1 < self.queue.len()) => {
                let i = self.sel_queue().unwrap();
                self.queue.swap(i, i + 1);
                self.pl_sel += 1;
            }
            (Key::Enter, Overlay::Playlist) if self.pl_sel < self.pl_total() => {
                let h = self.hist_n();
                let s = match self.sel_queue() {
                    Some(i) => self.queue.remove(i),
                    None => self.history[self.history.len() - h + self.pl_sel].clone(), // play a played song again
                };
                self.queue.insert(0, s);
                self.overlay = Overlay::None;
                self.skip();
            }
            _ => {}
        }
    }

    fn toggle_fullscreen(ctx: &egui::Context) {
        let fs = ctx.input(|i| i.viewport().fullscreen.unwrap_or(false));
        ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(!fs));
    }

    fn check_updates(&mut self) {
        if self.install_rx.is_some() {
            return; // already downloading it
        }
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(crate::update::check());
        });
        self.update_rx = Some(rx);
    }

    /// Right-click menu, mirroring HandyKaraoke's main menu.
    fn menu(&mut self, ui: &mut egui::Ui, now: f64) {
        let ctx = ui.ctx().clone();
        ui.menu_button(t("เสียงร้อง"), |ui| self.vocal_menu(ui, now));
        ui.separator();
        if ui.button(t("จัดการรายการเพลง…")).clicked() {
            self.open_manage();
            ui.close();
        }
        ui.menu_button(t("จังหวะ"), |ui| self.rhythm_menu(ui));
        if ui.button(format!("{}  F12", t("ตั้งค่า…"))).clicked() {
            self.show_settings = true;
            ui.close();
        }
        if ui.button(format!("{}  F10", t("ซินธ์มิกเซอร์…"))).clicked() {
            self.synth_open = true;
            ui.close();
        }
        if ui.button(format!("{}  F2", t("มิกเซอร์…"))).clicked() {
            self.mixer_open = true;
            ui.close();
        }
        if ui.button(format!("{}  F3", t("เอฟเฟกต์…"))).clicked() {
            self.fx_open = true;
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
        if ui.button(t("จอ 2…")).clicked() {
            self.screens_open = true;
            ui.close();
        }
        if ui.button(format!("{}  F11", t("เต็มหน้าจอ (ย่อ/ขยาย)"))).clicked() {
            Self::toggle_fullscreen(&ctx);
            ui.close();
        }
        let mut changed = ui.checkbox(&mut self.prefs.on_top, t("อยู่บนสุดตลอดเวลา")).changed();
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
            self.update_silent = false;
            self.check_updates();
            self.toast(now, t("กำลังตรวจสอบอัปเดต…"));
            ui.close();
        }
        if ui.button(t("สนับสนุนโปรเจกต์…")).clicked() {
            self.donate = qr_texture(&ctx);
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

    /// Modal dialogs: delete song, exit, donate, about, update available.
    fn dialogs(&mut self, ctx: &egui::Context, now: f64) {
        if let Some((songs, files)) = &mut self.delete_confirm {
            let (mut go, mut cancel) = (false, false);
            egui::Modal::new(egui::Id::unique("delete")).show(ctx, |ui| {
                match songs.as_slice() {
                    [song] => {
                        ui.heading(t("ลบเพลงนี้ออกจากคลังหรือไม่"));
                        ui.label(format!("{}  —  {}", named(song), song.artist));
                    }
                    _ => {
                        ui.heading(format!("{} ({} {})", t("ลบเพลงที่เลือกออกจากคลังหรือไม่"), songs.len(), t("เพลง")));
                    }
                }
                let zipped = songs.iter().any(|s| !s.at.is_empty());
                *files &= !zipped;
                ui.add_enabled(!zipped, egui::Checkbox::new(files, t("ลบไฟล์เพลงออกจากดิสก์ด้วย"))).on_disabled_hover_text(t("ลบไฟล์เพลงที่อยู่ใน zip ไม่ได้"));
                ui.horizontal(|ui| {
                    go = ui.button(t("ลบ")).clicked() || plain_enter(ui);
                    cancel = ui.button(t("ยกเลิก")).clicked() || ui.input(|i| i.key_pressed(Key::Escape));
                });
            });
            if go {
                let (songs, files) = self.delete_confirm.take().unwrap();
                let failed: Vec<String> = songs.iter().filter_map(|s| library::delete_song(&self.db, s, files).err()).collect();
                let msg = match (failed.first(), songs.as_slice()) {
                    (Some(e), _) => format!("{}: {e}", t("ลบไม่สำเร็จ")),
                    (None, [song]) => format!("{}: {}", t("ลบแล้ว"), named(song)),
                    (None, _) => format!("{}: {} {}", t("ลบแล้ว"), songs.len(), t("เพลง")),
                };
                self.toast(now, msg);
                self.research();
                self.refresh_manage();
                self.overlay_until = now + self.overlay_secs();
            } else if cancel {
                self.delete_confirm = None;
            }
        }
        if self.confirm_exit {
            egui::Modal::new(egui::Id::unique("exit")).show(ctx, |ui| {
                ui.heading(t("ท่านต้องการออกจากโปรแกรมหรือไม่"));
                ui.horizontal(|ui| {
                    if ui.button(t("ออก")).clicked() || plain_enter(ui) {
                        self.allow_close = true;
                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    }
                    if ui.button(t("ยกเลิก")).clicked() || ui.input(|i| i.key_pressed(Key::Escape)) {
                        self.confirm_exit = false;
                    }
                });
            });
        }
        if let Some(text) = &self.missing {
            let r = egui::Modal::new(egui::Id::unique("missing")).show(ctx, |ui| {
                ui.label(text);
                ui.button(t("ตกลง")).clicked() // not Enter: the press that picked the song would close it at once
            });
            if r.inner || r.should_close() {
                self.missing = None;
            }
        }
        if let Some(qr) = &self.donate {
            let r = egui::Modal::new(egui::Id::unique("donate")).show(ctx, |ui| {
                ui.vertical_centered(|ui| {
                    ui.set_width(340.0);
                    ui.heading(t("สนับสนุนโปรเจกต์"));
                    ui.add_space(8.0);
                    // a phone's screen is low: leave room for the texts and the button
                    let side = (ui.ctx().content_rect().height() - 260.0).clamp(140.0, 300.0);
                    ui.add(egui::Image::new(qr).fit_to_exact_size(Vec2::splat(side)));
                    ui.add_space(8.0);
                    ui.label(t("สแกนด้วยแอปธนาคาร\nเลี้ยงกาแฟผู้พัฒนาผ่านพร้อมเพย์"));
                    ui.label(t("ขอบคุณที่ช่วยให้ Ultra Karaoke พัฒนาต่อไปได้ ขอให้ร้องเพลงอย่างมีความสุข"));
                    ui.add_space(8.0);
                    ui.button(t("ปิดหน้าต่าง")).clicked()
                })
                .inner
            });
            if r.inner || r.should_close() {
                self.donate = None;
            }
        }
        if self.about_open {
            let r = egui::Modal::new(egui::Id::unique("about")).show(ctx, |ui| {
                ui.heading(format!("Ultra Karaoke {}", crate::update::VERSION));
                ui.label(t("โปรแกรมคาราโอเกะ (EMK, NCN, KAR, MP3, video) สำหรับ Linux และ Windows"));
                ui.label("MIT License");
                ui.small("egui · rustysynth · cosmic-text · cpal · midir · rusqlite · EMK format notes: RustyKaraoke/karalib");
                ui.small("Instrument pictures: generated for this project · Microsoft Fluent Emoji (MIT)");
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
                Ok(Some(rel)) => self.update_offer = Some(rel),
                _ if self.update_silent => {} // automatic check: only speak up when there is a new version
                Ok(None) => self.toast(now, format!("{} ({})", t("เป็นรุ่นล่าสุดแล้ว"), crate::update::VERSION)),
                Err(e) => self.toast(now, format!("{}: {e}", t("ตรวจสอบอัปเดตไม่ได้"))),
            }
        }
        // no Enter shortcut in these two: they pop up by themselves, maybe while the user is typing
        if let Some(rel) = self.update_offer.clone() {
            egui::Modal::new(egui::Id::unique("update")).show(ctx, |ui| {
                ui.heading(format!("{} {}", t("มีรุ่นใหม่"), rel.tag));
                ui.label(format!("{} {}", t("รุ่นที่ใช้อยู่"), crate::update::VERSION));
                ui.hyperlink_to(t("ดูรายละเอียดของรุ่นนี้"), &rel.url);
                ui.horizontal(|ui| {
                    if ui.button(t("ดาวน์โหลดและติดตั้ง")).clicked() {
                        let (tx, rx) = std::sync::mpsc::channel();
                        std::thread::spawn(move || {
                            let _ = tx.send(crate::update::install(&rel));
                        });
                        self.install_rx = Some(rx);
                        self.update_offer = None;
                    }
                    if ui.button(t("ภายหลัง")).clicked() || ui.input(|i| i.key_pressed(Key::Escape)) {
                        self.update_offer = None;
                    }
                });
            });
        }
        if let Some(rx) = &self.install_rx {
            match rx.try_recv() {
                Ok(r) => {
                    self.install_rx = None;
                    self.toast = None;
                    match r {
                        Ok(_) if ANDROID => {} // the system's installer took over
                        Ok(exe) => self.restart_ask = Some(exe),
                        Err(e) => self.toast(now, format!("{}: {e}", t("ติดตั้งรุ่นใหม่ไม่สำเร็จ"))),
                    }
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => self.toast(now, t("กำลังดาวน์โหลดรุ่นใหม่ ใช้โปรแกรมต่อได้")), // stays up until done
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.install_rx = None;
                    self.toast(now, t("ติดตั้งรุ่นใหม่ไม่สำเร็จ"));
                }
            }
        }
        if self.restart_ask.is_some() {
            egui::Modal::new(egui::Id::unique("restart")).show(ctx, |ui| {
                ui.heading(t("ติดตั้งรุ่นใหม่แล้ว"));
                ui.label(t("ปิดแล้วเปิดโปรแกรมใหม่เพื่อเริ่มใช้เลยหรือไม่ เพลงที่เล่นอยู่จะหยุด"));
                ui.horizontal(|ui| {
                    if ui.button(t("เปิดโปรแกรมใหม่")).clicked() {
                        self.relaunch = self.restart_ask.take();
                        self.allow_close = true;
                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    }
                    if ui.button(t("ภายหลัง")).clicked() || ui.input(|i| i.key_pressed(Key::Escape)) {
                        self.restart_ask = None;
                    }
                });
            });
        }
    }

    /// Apply an edited routing/sound config from the settings or effects window.
    fn apply_sound(&mut self, action: crate::fx_ui::Action, cfg: EngineCfg, dev: String, now: f64) {
        use crate::fx_ui::Action;
        if matches!(action, Action::ReloadSoundFonts | Action::MidiOuts | Action::Tweak)
            && let Some(e) = crate::vst::sync(&cfg, None)
        {
            self.toast(now, e);
        }
        if matches!(action, Action::MidiOuts | Action::Tweak) && needs_soundfonts(&cfg) {
            match load_soundfonts(&self.sf_path, &cfg) {
                Ok((sfs, warn)) => {
                    let r = self.with_player(|p| p.configure(cfg.clone(), Some(sfs)));
                    if let Some(e) = warn.or(r.and_then(Result::err)) {
                        self.toast(now, e);
                    }
                }
                Err(e) => self.toast(now, e),
            }
        }
        match action {
            Action::None => {}
            Action::Rescan => {
                self.devices = output_devices();
                self.ports = midi_ports();
            }
            Action::Device => {
                self.prefs.audio_device = dev;
                self.prefs.save(&self.db);
                self.restart_audio();
            }
            Action::ReloadSoundFonts => {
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
            Action::MidiOuts | Action::Tweak => {
                let reconnect = action == Action::MidiOuts;
                self.prefs.engine = cfg.clone();
                self.save_at = Some(now + 0.5);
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

    /// Check `paths` (plugin files or folders of them) in the background and add the usable ones to the list.
    fn add_vst(&mut self, paths: Vec<PathBuf>) {
        self.vst_result = Default::default();
        let done = Arc::new(AtomicUsize::new(0));
        let d = done.clone();
        let known: Vec<String> = self.vst.plugins.iter().map(|p| p.path.clone()).collect();
        self.vst_scan = Some((done, std::thread::spawn(move || crate::vst::scan(&paths, &known, &d))));
    }

    fn save_vst_list(&self) {
        library::set_setting(&self.db, "vst_plugins", &serde_json::to_string(&self.vst.plugins).unwrap_or_default());
    }

    /// The plugin list as stored.
    fn load_vst_list(&mut self) {
        self.vst.plugins = serde_json::from_str(&library::get_setting(&self.db, "vst_plugins")).unwrap_or_default();
        self.sort_vst_list();
    }

    fn sort_vst_list(&mut self) {
        self.vst.plugins.sort_by_cached_key(|v| (v.vendor.to_lowercase(), v.name.to_lowercase()));
    }

    /// Put plugin settings changed in their editors into the saved config. `force`: also those still moving.
    fn save_vst_states(&mut self, force: bool) {
        let states = crate::vst::changed(force);
        if states.is_empty() {
            return;
        }
        self.prefs.engine.set_vst_states(&states);
        if let Some((saved, ..)) = &mut self.settings_saved {
            // the settings window is open: `prefs` is its draft, so change only the plugins in what is stored
            saved.engine.set_vst_states(&states);
            let mut stored = Prefs::load(&self.db);
            stored.engine.set_vst_states(&states);
            stored.save(&self.db);
        } else {
            self.prefs.save(&self.db);
        }
    }

    /// Every frame: plugin editors, their settings, the plugin scan.
    fn vst_ui(&mut self, ctx: &egui::Context, now: f64) {
        if self.vst_scan.as_ref().is_some_and(|s| s.1.is_finished()) {
            let (found, bad) = self.vst_scan.take().and_then(|s| s.1.join().ok()).unwrap_or_default();
            let mut msg = match found.len() {
                0 if bad.is_empty() => t("ปลั๊กอินที่เลือกมีในรายการแล้ว").to_string(),
                0 => String::new(),
                n => format!("{} {n} {}", t("เพิ่มปลั๊กอินแล้ว"), t("ตัว")),
            };
            if !bad.is_empty() {
                let names: Vec<String> = bad.iter().take(3).map(|(p, why)| format!("{} ({})", crate::theme::file_name(&p.to_string_lossy()), t(why))).collect();
                msg += &format!("{}{} {}: {}{}", if msg.is_empty() { "" } else { "\n" }, t("ใช้ไม่ได้"), bad.len(), names.join(", "), if bad.len() > 3 { "…" } else { "" });
            }
            self.vst.plugins.extend(found);
            self.sort_vst_list();
            if self.settings_saved.is_none() {
                self.save_vst_list(); // the settings were closed meanwhile; else it is part of their draft
            }
            self.vst_result = (msg, !bad.is_empty());
        }
        if std::mem::take(&mut self.vst.manage) {
            self.show_settings = true;
            self.settings_tab = 4;
        }
        if let Some((id, title)) = self.vst.open.take() {
            match self.editors.iter().find(|e| e.id == id) {
                Some(e) => e.raise(),
                None => match crate::vst::Editor::open(id, &title) {
                    Ok(e) => self.editors.push(e),
                    Err(e) => self.toast(now, format!("{title}: {e}")),
                },
            }
        }
        crate::vst::idle();
        let n = self.editors.len();
        self.editors.retain_mut(|e| e.poll());
        self.save_vst_states(self.editors.len() < n);
        if !self.editors.is_empty() {
            ctx.request_repaint_after(std::time::Duration::from_millis(30)); // editors draw when polled
        }
    }

    fn ctrl_updown(&mut self, d: i32, now: f64) {
        if self.overlay == Overlay::None {
            self.volume = (self.volume + d as f32 * 0.05).clamp(0.0, 1.5);
            self.apply_volume();
            self.toast(now, format!("{} {:.0}", t("ระดับเสียง"), self.volume * 100.0));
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
            let mut load = |name, img| self.share.texture(ctx, name, img);
            Tex {
                unsung: load(format!("{id}u"), img(&r.unsung)),
                sung: load(format!("{id}s"), img(&r.sung)),
                char_x: r.char_x,
                size: Vec2::new(r.w as f32, r.h as f32),
            }
        })
    }

    /// Background picture (single file, or a slideshow over a folder), cover-fit and dimmed.
    fn draw_background(&mut self, ctx: &egui::Context, painter: &egui::Painter, rect: Rect, now: f64) -> bool {
        if self.bg.source != self.prefs.bg_path {
            let p = Path::new(&self.prefs.bg_path);
            let usable = |f: &Path| is_image(f) || is_html(f);
            let mut files: Vec<PathBuf> = if let Some(page) = page_of(p) {
                vec![page]
            } else if p.is_dir() {
                std::fs::read_dir(p).map(|rd| rd.flatten().map(|e| e.path()).filter(|f| usable(f)).collect()).unwrap_or_default()
            } else if usable(p) {
                vec![p.to_path_buf()]
            } else {
                Vec::new()
            };
            files.sort();
            self.bg = Bg { source: self.prefs.bg_path.clone(), files, ..Default::default() };
        }
        if scenes::name(&self.prefs.bg_path).is_some() || is_module(Path::new(&self.prefs.bg_path)) {
            if self.bg.failed {
                return false; // the song goes on, over the usual colors
            }
            let levels = self.hear();
            let c = ctx.clone();
            let scene = self.bg.scene.get_or_insert_with(|| Scene::new(&self.prefs.bg_path, move || c.request_repaint()));
            let ready = scene.ready(|name, img| self.share.texture(ctx, name.into(), img));
            if ready {
                scene.draw(painter, rect, &levels, now);
            }
            if let Some(e) = scene.failure().map(String::from) {
                self.bg.failed = true;
                self.toast(now, e);
            }
            if !ready || self.bg.failed {
                return false;
            }
            ctx.request_repaint_after(crate::wallpaper::STEP);
            return true;
        }
        if self.bg.files.is_empty() {
            return false;
        }
        let want = self.bg.files[(now / self.prefs.bg_secs) as usize % self.bg.files.len()].clone();
        let html = is_html(&want);
        if html {
            self.play_page(ctx, &want, now);
        }
        if !html && self.bg.shown.as_ref().is_none_or(|s| s.0 != want) {
            let mut load = |img| self.share.texture(ctx, "bg".into(), img);
            self.bg.shown = load_image(&want).map(|img| (want, load(img)));
        }
        let Some((_, tex)) = &self.bg.shown else { return false };
        let s = tex.resolution_vec2();
        let scale = (rect.width() / s.x).max(rect.height() / s.y);
        let r = Rect::from_center_size(rect.center(), s * scale);
        painter.image(tex.id(), r, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
        if !html {
            painter.rect_filled(rect, 0.0, Color32::from_black_alpha(110)); // pages are shaded in the browser
        }
        true
    }

    /// What the music sounds like now.
    fn hear(&mut self) -> spectrum::Levels {
        // the sound of a MIDI song comes from our own mix, that of an MP3 from its file
        let path = self.now.as_ref().map(|n| n.song.path.as_str()).unwrap_or_default();
        let time = std::time::Instant::now();
        let s = self.bg.sound.get_or_insert_with(|| Sound { midi: (0.0, spectrum::Live::new(spectrum::RATE)), song: None, next: time, levels: [0.0; 128] });
        // the stage may be drawn several times for one picture: second screen, shared stage
        if time < s.next {
            return s.levels;
        }
        s.next = time + crate::wallpaper::STEP * 9 / 10;
        s.levels = match &self.media {
            // a video will cover the background in a moment
            Some(_) if !Path::new(path).extension().is_some_and(|e| media::AUDIO_EXTS.iter().any(|x| e.eq_ignore_ascii_case(x))) => [0.0; 128],
            Some(m) => {
                if s.song.as_ref().is_none_or(|s| s.0 != path) {
                    s.song = Some((path.into(), Heard::start(path)));
                }
                s.song.as_ref().filter(|_| m.playing()).map_or([0.0; 128], |s| s.1.at(m.elapsed()))
            }
            None => {
                s.song = None;
                match &self.player {
                    Some(p) => {
                        let (rate, sound) = {
                            let mut p = p.lock().unwrap();
                            (p.sample_rate, p.heard(spectrum::WINDOW))
                        };
                        if s.midi.0 != rate {
                            s.midi = (rate, spectrum::Live::new(rate as u32));
                        }
                        s.midi.1.levels(&sound)
                    }
                    None => [0.0; 128],
                }
            }
        };
        s.levels
    }

    /// Keep the page `file` going as the background, and put its newest picture in `bg.shown`.
    fn play_page(&mut self, ctx: &egui::Context, file: &Path, now: f64) {
        let levels = self.hear();
        let live = self.bg.live.get_or_insert_with(|| {
            let c = ctx.clone();
            Live { page: Wallpaper::start(file, move || c.request_repaint()), failed: false }
        });
        if live.failed {
            return;
        }
        live.page.show(file, levels);
        if let Some(img) = live.page.picture() {
            let img = Arc::new(img);
            let tex = match self.bg.shown.take() {
                Some((_, mut tex)) => {
                    tex.set(egui::ImageData::Color(img.clone()), TextureOptions::LINEAR);
                    tex
                }
                None => ctx.load_texture("bg", egui::ImageData::Color(img.clone()), TextureOptions::LINEAR),
            };
            self.share.keep(&tex, img);
            self.bg.shown = Some((file.into(), tex));
        }
        if let Some(e) = live.page.error() {
            live.failed = true;
            self.bg.shown = None;
            self.toast(now, e);
        }
    }

    /// The stage. `main` = the control window; the second screen shows the stage only.
    /// The current video frame, letterboxed on black. `false` for MIDI and audio-only songs.
    fn draw_video(&mut self, #[cfg_attr(target_os = "android", allow(unused))] ctx: &egui::Context, painter: &egui::Painter, rect: Rect) -> bool {
        #[cfg(target_os = "android")]
        let (id, [w, h]) = {
            if let (Some(m), Some((_, picture))) = (&mut self.media, &mut self.picture)
                && let Some(size) = m.draw(picture)
            {
                self.video = Some(size);
            }
            let (Some(size), Some((id, _))) = (self.video, &self.picture) else { return false };
            (*id, size)
        };
        #[cfg(not(target_os = "android"))]
        let (id, [w, h]) = {
            if let Some((size, rgba)) = self.media.as_mut().and_then(Media::frame) {
                let img = Arc::new(egui::ColorImage::from_rgba_premultiplied(size, &rgba));
                let data = egui::ImageData::Color(img.clone());
                match &mut self.video {
                    Some(tex) => tex.set(data, TextureOptions::LINEAR),
                    None => self.video = Some(ctx.load_texture("video", data, TextureOptions::LINEAR)),
                }
                if let Some(tex) = &self.video {
                    self.share.keep(tex, img);
                }
            }
            let Some(tex) = &self.video else { return false };
            (tex.id(), tex.resolution())
        };
        let size = Vec2::new(w as f32, h as f32);
        let size = size * (rect.width() / size.x).min(rect.height() / size.y);
        painter.rect_filled(rect, 0.0, Color32::BLACK);
        painter.image(id, Rect::from_center_size(rect.center(), size), Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
        true
    }

    fn draw_stage(&mut self, ui: &mut egui::Ui, main: bool) {
        let rect = ui.max_rect();
        let ctx = ui.ctx().clone();
        let painter = ui.painter_at(rect);
        let now_t = ctx.input(|i| i.time);
        let ppp = ctx.pixels_per_point();
        if main {
            // right-click menu (HandyKaraoke's main menu); registered first so the seek bar stays on top
            ui.interact(rect, ui.scope_id().with("stage"), STAGE_CLICK).context_menu(|ui| self.menu(ui, now_t));
            #[cfg(target_os = "android")]
            self.android_tap(ui);
        }

        if !self.draw_video(&ctx, &painter, rect) && !self.draw_background(&ctx, &painter, rect, now_t) {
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

        // a TV may cut the picture's edges off
        #[cfg(target_os = "android")]
        let rect = if touch() { rect } else { rect.shrink2(Vec2::new(24.0, 14.0)) };
        let is_media = self.media.is_some();
        let (tick, playing, transpose, speed, duration, ppq, bpm, sig, (bar, beat)) = match &self.media {
            // no beat grid: the lyric clock stands in for ticks
            Some(m) => (m.tick(), m.playing(), m.transpose, m.speed, m.duration(), media::PPQ, 120.0, (4, 4), (0, 0)),
            None => self
                .with_player(|p| (p.tick(), p.playing, p.transpose, p.bpm_add, p.duration(), p.ppq(), p.bpm(), p.time_sig(), p.bar_beat()))
                .unwrap_or((0, false, 0, 0.0, 0.0, 96, 120.0, (4, 4), (0, 0))),
        };

        // status strip (top-right): key / tempo / vocal / volume (+ medley, pause)
        let mut title_end = rect.right(); // the song title stops before the status line
        if main {
        let clock = if self.prefs.show_clock { format!("{}      ", chrono::Local::now().format("%H:%M")) } else { String::new() };
        let mut status = format!(
            "{clock}{} {transpose:+}   {}   {} {}   {} {:.0}",
            t("คีย์"),
            self.tempo_label(speed, bpm),
            t("เสียงร้อง"),
            match &self.media {
                Some(Media { vocal: Some(level), .. }) => format!("{level}%"),
                Some(m) if m.tracks.len() > 1 => format!("{} {}/{}", t("แทร็ก"), m.track, m.tracks.len()),
                _ => (if self.vocal_off { t("ปิด") } else { t("เปิด") }).to_string(),
            },
            t("ระดับเสียง"),
            self.volume * 100.0,
        );
        if self.medley {
            status += &format!("   {} {NOTE} {:.0}", t("เมดเลย์"), self.prefs.medley_bpm);
        }
        if self.prefs.rhythm_on && !is_media {
            status += &format!("   {} {}", t("จังหวะ"), self.rhythm_label());
            if let Some(n) = self.with_player(|p| p.rhythm_at().0).flatten() {
                status += &format!(" · {} {}", t("ท่อนส่ง"), n + 1);
            }
        }
        if self.now.is_some() && !playing {
            status += &format!("   {}{}", if ANDROID { "" } else { "⏸ " }, t("พัก"));
        }
        title_end = painter.text(rect.right_top() + Vec2::new(-20.0, 16.0), Align2::RIGHT_TOP, status, FontId::proportional(18.0), Color32::from_gray(190)).left();
        if self.prefs.show_vu && !is_media {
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
            let solo = self.preview == Some(Preview::Rhythm);
            if solo {
                let c = rect.center() - Vec2::new(0.0, 60.0);
                let fill = self.with_player(|p| p.rhythm_at().0).flatten();
                let part = fill.map_or(t("จังหวะหลัก").to_string(), |n| format!("{} {}", t("ท่อนส่ง"), n + 1));
                let name = self.prefs.rhythms[self.prefs.rhythm].name.clone();
                let tt = self.text_tex(&ctx, "rhythm".into(), &name, 72.0, rect.width() * 0.8);
                let (id, size) = (tt.unsung.id(), tt.size / ppp);
                painter.image(id, Rect::from_center_size(c - Vec2::new(0.0, 80.0), size), Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
                painter.text(c, Align2::CENTER_CENTER, format!("{NOTE} {bpm:.0}   ·   {part}"), FontId::proportional(28.0), GOLD);
                for i in 0..4 {
                    let col = if i == beat { if i == 0 { GOLD } else { ACCENT } } else { Color32::from_white_alpha(40) };
                    painter.circle_filled(c + Vec2::new((i as f32 - 1.5) * 44.0, 50.0), 13.0, col);
                }
                if main && !ANDROID {
                    painter.text(c + Vec2::new(0.0, 105.0), Align2::CENTER_CENTER, t("Ctrl+1–4 ท่อนส่ง   ·   Ctrl+←→ ความเร็ว   ·   F6 พัก   ·   Ctrl+Enter หยุด"),
                        FontId::proportional(18.0), Color32::from_gray(190));
                }
            }
            let welcome = self.prefs.show_welcome && !solo && !(main && self.overlay == Overlay::Search); // it would show through the search box
            let k = if ANDROID { 0.7 } else { 1.0 }; // lower screens: clear of the status line
            if welcome {
                painter.text(rect.center() - Vec2::new(0.0, 170.0 * k), Align2::CENTER_CENTER, "ULTRA KARAOKE", FontId::proportional(64.0 * k), GOLD);
                painter.text(rect.center() - Vec2::new(0.0, 100.0 * k), Align2::CENTER_CENTER,
                    if touch() { t("แตะหน้าจอเพื่อค้นหาเพลงและเปิดเมนู") } else if ANDROID { t("กดปุ่ม OK เพื่อค้นหาเพลง") } else { t("พิมพ์รหัสเพลง ชื่อเพลง หรือชื่อศิลปินเพื่อค้นหา") }, FontId::proportional(if ANDROID { 24.0 } else { 28.0 }), Color32::WHITE);
            }
            if main {
                if welcome {
                    let line = if ANDROID && n == 0 {
                        t("ยังไม่มีเพลงในคลัง คัดลอกเพลงไว้ในโฟลเดอร์ Karaoke แล้วสแกนที่ ตั้งค่า › คลังเพลง หรือค้นหาใน YouTube").to_string()
                    } else if touch() {
                        format!("{} {}", settings::thousands(n), t("เพลงในคลัง"))
                    } else if ANDROID {
                        format!("{} {}   ·   {}", settings::thousands(n), t("เพลงในคลัง"), t("ปุ่มลูกศรขึ้น/ลง: คิวเพลง   ·   ปุ่มย้อนกลับหรือแตะจอ: เมนู"))
                    } else {
                        format!("{} {}   ·   ←→ {}   ·   ↑↓ {}   ·   F4 {}   ·   F11 {}   ·   F12 {}   ·   {}",
                            settings::thousands(n), t("เพลงในคลัง"), t("ดูรายชื่อเพลง"), t("คิวเพลง"), t("เมดเลย์"), t("เต็มจอ"), t("ตั้งค่า"), t("คลิกขวาเพื่อเปิดเมนู"))
                    };
                    painter.text(rect.center() - Vec2::new(0.0, 55.0 * k), Align2::CENTER_CENTER, line, FontId::proportional(18.0), Color32::from_gray(170));
                }
                self.draw_transport(ui, rect, now_t);
                self.draw_overlays(ui, rect, now_t);
            }
            return;
        };
        let (song, lines, first) = (now.song.clone(), now.lines.clone(), now.lines.first().map_or(u32::MAX, Line::start));
        // the song info shows only at the start (Settings), or on Space
        let asked = now_t < self.detail_until && self.detail_until.is_finite();
        let played = if is_media {
            f64::from(tick) / f64::from(media::PPQ * 2)
        } else {
            let start = now.start; // a medley cut starts mid-song
            self.with_player(|p| p.secs_since(start)).unwrap_or(0.0)
        };
        let info = self.prefs.show_info && played < self.prefs.info_secs;

        // song header (top-left) + rhythm (bpm, signature, bar, beat dots)
        if info || asked {
            let mut job = egui::text::LayoutJob::simple_singleline(named(&song), FontId::proportional(26.0), Color32::WHITE);
            job.wrap = egui::text::TextWrapping::truncate_at_width(title_end - rect.left() - 48.0);
            painter.galley(rect.left_top() + Vec2::new(24.0, 14.0), painter.layout_job(job), Color32::WHITE);
            painter.text(rect.left_top() + Vec2::new(24.0, 48.0), Align2::LEFT_TOP,
                byline(&song, transpose),
                FontId::proportional(18.0), Color32::from_gray(190));
            if !is_media {
                let rhythm = format!("{NOTE} {bpm:.0}   {}/{}   {} {}", sig.0, sig.1, t("ห้อง"), bar + 1);
                let rg = painter.text(rect.left_top() + Vec2::new(24.0, 76.0), Align2::LEFT_TOP, rhythm, FontId::proportional(16.0), Color32::from_gray(170));
                for i in 0..sig.0.min(12) {
                    let c = if i == beat { if i == 0 { GOLD } else { ACCENT } } else { Color32::from_white_alpha(40) };
                    painter.circle_filled(Pos2::new(rg.right() + 18.0 + i as f32 * 16.0, rg.center().y), 5.0, c);
                }
            }
        }

        // title card: on Space, or at the start for the info time (less when the first lyric comes sooner)
        // (on Android a clip that has loaded shows its own title in that place)
        let own_title = ANDROID && song.kind == "YOUTUBE" && duration > 0.0;
        let intro = played < self.prefs.info_secs && tick < first.saturating_sub(ppq) && !own_title;
        if asked || intro {
            let w = rect.width() * 0.8;
            let c = rect.center() - Vec2::new(0.0, rect.height() * 0.15);
            let tt = self.text_tex(&ctx, "title".into(), &song.title, 72.0, w);
            let (id, size) = (tt.unsung.id(), tt.size / ppp);
            painter.image(id, Rect::from_center_size(c, size), Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
            painter.text(c + Vec2::new(0.0, size.y * 0.5 + 24.0), Align2::CENTER_CENTER,
                byline(&song, transpose), FontId::proportional(28.0), GOLD);
            // media has no tempo or time signature
            let rhythm = if is_media { String::new() } else { format!("{NOTE} {bpm:.0}   ·   {}/{}   ·   ", sig.0, sig.1) };
            let loading = song.kind == "YOUTUBE" && duration == 0.0;
            if loading {
                egui::Spinner::new().paint_at(ui, Rect::from_center_size(c + Vec2::new(0.0, size.y * 0.5 + 100.0), Vec2::splat(28.0)));
            }
            painter.text(c + Vec2::new(0.0, size.y * 0.5 + 62.0), Align2::CENTER_CENTER,
                if loading { t("กำลังโหลดจาก YouTube…").into() }
                else if song.kind == "YOUTUBE" { mmss(duration) }
                else { format!("{} {}   ·   {}   ·   {rhythm}{}", t("รหัส"), song.code, song.kind, mmss(duration)) },
                FontId::proportional(18.0), Color32::from_gray(200));
        }
        if tick >= first && self.detail_until.is_infinite() {
            self.detail_until = 0.0;
        }

        // lyrics: two alternating slots, or one line (Settings › lyrics)
        let cur = lines.iter().rposition(|l| l.start() <= tick);
        let base = cur.unwrap_or(0);
        let px = (rect.height() * 0.1 * self.prefs.lyric_scale).clamp(24.0, 160.0);
        let margin = 40.0;
        let max_w = rect.width() - 2.0 * margin;
        let one = self.prefs.lyric_lines == 1;
        // alternate left/right only makes sense with two lines; one line alone is centered
        let align = match self.prefs.lyric_align {
            0 if one => 2,
            a => a,
        };
        let slot_y = |idx: usize| {
            // a phone's screen is low, and the time at the bottom takes more of it
            let up = if touch() { 0.03 } else { 0.0 };
            rect.bottom() - rect.height() * (up + if one { 0.30 } else if idx.is_multiple_of(2) { 0.40 } else { 0.22 })
        };
        let slot_x = |idx: usize, w: f32| match align {
            1 => rect.left() + margin,
            2 => rect.center().x - w / 2.0,
            3 => rect.right() - margin - w,
            _ if idx.is_multiple_of(2) => rect.left() + margin,
            _ => rect.right() - margin - w,
        };
        let shown: Vec<usize> = if one {
            // move on to the next line once this one is fully sung
            let done = cur.is_some_and(|c| lines[c].ticks.iter().filter(|&&x| x != u32::MAX).all(|&x| x <= tick));
            vec![if done && base + 1 < lines.len() { base + 1 } else { base }]
        } else {
            vec![base, base + 1]
        };
        for idx in shown {
            let Some(line) = lines.get(idx) else { continue };
            if line.text.trim().is_empty() {
                continue;
            }
            let tx = self.text_tex(&ctx, format!("l{idx}"), &line.text, px, max_w);
            let size = tx.size / ppp;
            let r = Rect::from_min_size(Pos2::new(slot_x(idx, size.x), slot_y(idx)), size);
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
                let x0 = slot_x(next, 4.0 * 34.0);
                let y = slot_y(next) - 22.0;
                for d in 0..dots {
                    painter.circle_filled(Pos2::new(x0 + 14.0 + d as f32 * 34.0, y), 11.0, GOLD);
                }
            }
        }

        if !main {
            return;
        }
        self.draw_transport(ui, rect, now_t);
        self.draw_overlays(ui, rect, now_t);
    }

    /// Bottom bar: seek + time always (while a song plays); transport buttons and volume
    /// appear while the mouse is moving or hovering the bar, like a video player.
    fn draw_transport(&mut self, ui: &mut egui::Ui, rect: Rect, now: f64) {
        let painter = ui.painter_at(rect);
        let (elapsed, duration, end, stop_at, playing) = match &self.media {
            Some(m) => (m.elapsed(), m.duration(), m.end_tick().max(1), None, m.playing()),
            None => self
                .with_player(|p| (p.elapsed, p.duration(), p.end_tick().max(1), p.stop_at, p.playing))
                .unwrap_or((0.0, 0.0, 1, None, false)),
        };
        let has_song = self.now.is_some();
        let zone = Rect::from_min_max(Pos2::new(rect.left(), rect.bottom() - 80.0), rect.max);
        // buttons and volume come up on Space only; the mouse resting on them (or dragging) keeps them up
        let held = ui.ctx().input(|i| i.pointer.any_down() || i.pointer.hover_pos().is_some_and(|p| zone.contains(p)));
        let controls = now < self.detail_until && self.detail_until.is_finite() || self.controls_up && held;
        self.controls_up = controls;
        let row_y = rect.bottom() - 30.0;

        let mut x = rect.left() + 24.0;
        if controls {
            painter.rect_filled(zone, 0.0, Color32::from_black_alpha(120));
            let mut button = |icon: Icon, tip: &str| -> bool {
                let r = Rect::from_center_size(Pos2::new(x + 18.0, row_y), Vec2::splat(36.0));
                x += 42.0;
                let resp = ui.interact(r, ui.scope_id().with(("tb", tip)), egui::Sense::click()).on_hover_text(tip);
                if resp.hovered() {
                    painter.circle_filled(r.center(), 18.0, Color32::from_white_alpha(30));
                }
                draw_icon(&painter, r.center(), icon, if resp.hovered() { Color32::WHITE } else { Color32::from_gray(215) });
                resp.clicked()
            };
            if button(Icon::Prev, t("เพลงก่อนหน้า (F8)")) {
                self.play_previous();
            }
            let toggle = if has_song && playing { button(Icon::Pause, t("พัก (F6)")) } else { button(Icon::Play, t("เล่น (F5)")) };
            if toggle {
                if self.now.is_none() {
                    self.play_next();
                } else {
                    self.toggle_pause();
                }
            }
            if button(Icon::Stop, t("หยุด (F7)")) {
                self.stop();
            }
            if button(Icon::Next, t("เพลงถัดไป (F9)")) {
                self.skip();
            }
            x += 8.0;
            // volume, right-aligned
            let vr = Rect::from_min_max(Pos2::new(rect.right() - 150.0, row_y - 3.0), Pos2::new(rect.right() - 24.0, row_y + 3.0));
            draw_icon(&painter, Pos2::new(vr.left() - 20.0, row_y), Icon::Volume, Color32::from_gray(215));
            painter.rect_filled(vr, CornerRadius::same(3), Color32::from_white_alpha(40));
            let vf = (self.volume / 1.5).clamp(0.0, 1.0);
            painter.rect_filled(Rect::from_min_max(vr.min, Pos2::new(vr.left() + vr.width() * vf, vr.bottom())), CornerRadius::same(3), ACCENT);
            painter.circle_filled(Pos2::new(vr.left() + vr.width() * vf, row_y), 7.0, Color32::WHITE);
            let vresp = ui.interact(vr.expand2(Vec2::new(4.0, 10.0)), ui.scope_id().with("vol"), egui::Sense::click_and_drag()).on_hover_text(t("ระดับเสียง"));
            if let Some(pos) = vresp.interact_pointer_pos().filter(|_| vresp.clicked() || vresp.dragged()) {
                self.volume = ((pos.x - vr.left()) / vr.width()).clamp(0.0, 1.0) * 1.5;
                self.apply_volume();
            }
        }
        // hidden by Ctrl+B / Settings; Space still brings it up with the buttons, to seek
        if !has_song || !(self.prefs.show_progress || controls) {
            return;
        }
        // seek bar + time; in a medley the bar shows the cut
        let right = if controls { rect.right() - 200.0 } else { rect.right() - 24.0 };
        let time = format!("{} / {}", mmss(elapsed), mmss(duration));
        let time_w = 130.0;
        let bar_r = Rect::from_min_max(Pos2::new(x, row_y - 3.0), Pos2::new(right - time_w, row_y + 3.0));
        let frac = if duration > 0.0 { (elapsed / duration).clamp(0.0, 1.0) as f32 } else { 0.0 };
        painter.rect_filled(bar_r, CornerRadius::same(3), Color32::from_white_alpha(40));
        painter.rect_filled(Rect::from_min_max(bar_r.min, Pos2::new(bar_r.left() + bar_r.width() * frac, bar_r.bottom())), CornerRadius::same(3), ACCENT);
        if let Some(e) = stop_at {
            let x = bar_r.left() + bar_r.width() * (e as f32 / end as f32).min(1.0);
            painter.line_segment([Pos2::new(x, bar_r.top() - 4.0), Pos2::new(x, bar_r.bottom() + 4.0)], Stroke::new(2.0, GOLD));
        }
        painter.text(Pos2::new(right, row_y), Align2::RIGHT_CENTER, time, FontId::monospace(16.0), Color32::from_gray(210));
        let resp = ui.interact(bar_r.expand(if touch() { 24.0 } else { 8.0 }), ui.scope_id().with("seek"), STAGE_CLICK | egui::Sense::DRAG);
        if let Some(pos) = resp.interact_pointer_pos().filter(|_| resp.clicked() || resp.dragged()) {
            let f = ((pos.x - bar_r.left()) / bar_r.width()).clamp(0.0, 1.0);
            self.seek_to(f);
        }
    }

    fn draw_overlays(&mut self, ui: &mut egui::Ui, rect: Rect, now: f64) {
        let painter = ui.painter_at(rect);
        match self.overlay {
            #[cfg(target_os = "android")]
            Overlay::Search => self.android_results(ui, rect),
            #[cfg(not(target_os = "android"))]
            Overlay::Search => {
                let w = (rect.width() * 0.7).min(900.0);
                // top of the stage: the lyrics run along the bottom
                let picking = self.picking_channel();
                let rows = if picking { self.results.len().min(8) } else { 0 };
                let r = Rect::from_min_size(Pos2::new(rect.center().x - w / 2.0, rect.top() + 70.0), Vec2::new(w, if picking { 104.0 + 32.0 * rows as f32 } else { 200.0 }));
                painter.rect(r, CornerRadius::same(14), PANEL, Stroke::new(2.0, ACCENT), egui::StrokeKind::Inside);
                let p = r.left_top() + Vec2::new(24.0, 18.0);
                let mut job = egui::text::LayoutJob::simple_singleline(format!("{} [{}]  {}_", t("ค้นหา"), self.search_label(), self.query), FontId::proportional(24.0), GOLD);
                job.wrap = egui::text::TextWrapping::truncate_at_width(w - 150.0); // a pasted link is long
                painter.galley(p, painter.layout_job(job), GOLD);
                painter.text(r.right_top() + Vec2::new(-24.0, 22.0), Align2::RIGHT_TOP,
                    match self.results.len() {
                        0 if self.mode == Mode::YouTube => String::new(),
                        0 => t("ไม่พบเพลง").into(),
                        n => format!("{} / {n}", self.sel + 1),
                    },
                    FontId::proportional(18.0), Color32::from_gray(180));
                if picking {
                    let first = (self.sel + 1).saturating_sub(rows);
                    for (n, s) in self.results.iter().enumerate().skip(first).take(rows) {
                        let row = Rect::from_min_size(p + Vec2::new(-12.0, 40.0 + 32.0 * (n - first) as f32), Vec2::new(w - 24.0, 32.0));
                        if n == self.sel {
                            painter.rect_filled(row, 6.0, ACCENT.gamma_multiply(0.35));
                        }
                        let name = painter.with_clip_rect(row.shrink2(Vec2::new(8.0, 0.0)));
                        name.text(row.left_center() + Vec2::new(12.0, 0.0), Align2::LEFT_CENTER, &s.title, FontId::proportional(21.0), Color32::WHITE);
                    }
                } else if let Some(s) = self.results.get(self.sel) {
                    let mut job = egui::text::LayoutJob::simple_singleline(named(s), FontId::proportional(34.0), Color32::WHITE);
                    job.wrap = egui::text::TextWrapping::truncate_at_width(w - 48.0);
                    painter.galley(p + Vec2::new(0.0, 46.0), painter.layout_job(job), Color32::WHITE);
                    painter.text(p + Vec2::new(0.0, 94.0), Align2::LEFT_TOP,
                        if s.kind == "YOUTUBE" { byline(s, self.pre_key) } else { format!("{}   ·   {}", byline(s, self.pre_key), s.kind) },
                        FontId::proportional(20.0), Color32::from_gray(200));
                } else if self.mode == Mode::YouTube || (self.prefs.yt_enabled && !self.query.trim().is_empty()) {
                    let note = match self.yt_note.as_str() {
                        _ if self.yt_rx.is_some() => t("กำลังค้นใน YouTube…"),
                        "" if self.query.trim().is_empty() && self.yt_in.is_some() => t("พิมพ์ชื่อเพลง แล้วกด Enter เพื่อค้นในช่องนี้   กด Backspace เพื่อค้นทุกช่อง"),
                        "" if self.query.trim().is_empty() => t("พิมพ์ชื่อเพลงหรือศิลปิน แล้วกด Enter หรือพิมพ์ @ เพื่อเลือกช่อง หรือวางลิงก์คลิป (Ctrl+V)"),
                        "" => t("กด Enter เพื่อค้นคาราโอเกะ official ใน YouTube"),
                        e => e,
                    };
                    painter.galley(p + Vec2::new(0.0, 50.0), painter.layout(note.into(), FontId::proportional(22.0), Color32::WHITE, w - 48.0), Color32::WHITE);
                    if self.yt_rx.is_some() {
                        egui::Spinner::new().paint_at(ui, Rect::from_center_size(r.right_top() + Vec2::new(-38.0, 34.0), Vec2::splat(24.0)));
                    }
                }
                painter.text(r.left_bottom() + Vec2::new(24.0, -14.0), Align2::LEFT_BOTTOM,
                    if picking { t("↑/↓ เลือกช่อง   Enter ค้นในช่องนี้   Esc ปิด") }
                    else if self.mode == Mode::YouTube && self.results.is_empty() { t("Enter ค้นหา   Shift+Tab กลับไปคลังเพลง   Esc ปิด") }
                    else if self.mode == Mode::YouTube { t("←/→ เลือก   Ins/Del คีย์   Enter เพิ่มเข้าคิว   Shift+Tab กลับไปคลังเพลง   Esc ปิด") }
                    else if !self.prefs.yt_enabled { t("←/→ เลือก   Tab โหมดค้นหา   Ctrl+←/→ แนวเพลง   Ins/Del คีย์   Enter เพิ่มเข้าคิว   Esc ปิด") }
                    else { t("←/→ เลือก   Tab โหมดค้นหา   Ctrl+←/→ แนวเพลง   Shift+Tab YouTube   Ins/Del คีย์   Enter เพิ่มเข้าคิว   Esc ปิด") }, FontId::proportional(15.0), Color32::from_gray(150));
            }
            Overlay::Playlist | Overlay::Medley(..) => {
                let row = crate::theme::row_h(34.0);
                let hist_n = self.hist_n();
                let hist: Vec<Song> = self.history[self.history.len() - hist_n..].to_vec();
                let total = hist_n + self.queue.len();
                let top = if touch() { 12.0 } else if ANDROID { 60.0 } else { 110.0 };
                let h = (118.0 + row * total.max(1) as f32).min(rect.height() - if ANDROID { top + 12.0 } else { 160.0 });
                let r = Rect::from_min_size(Pos2::new(rect.right() - 540.0, rect.top() + top), Vec2::new(516.0, h));
                painter.rect(r, CornerRadius::same(14), PANEL, Stroke::new(2.0, ACCENT), egui::StrokeKind::Inside);
                painter.text(r.left_top() + Vec2::new(20.0, 14.0), Align2::LEFT_TOP,
                    format!("{} ({}){}", t("คิวเพลง"), self.queue.len(), if self.medley { format!("  ·  {}", t("เมดเลย์")) } else { String::new() }),
                    FontId::proportional(22.0), GOLD);
                if total == 0 {
                    painter.text(r.left_top() + Vec2::new(20.0, 52.0), Align2::LEFT_TOP, t("ยังไม่มีเพลงในคิว"), FontId::proportional(18.0), Color32::from_gray(170));
                }
                let draw = |painter: &egui::Painter, i: usize, rr: Rect| {
                    let s = if i < hist_n { &hist[i] } else { &self.queue[i - hist_n] };
                    let played = i < hist_n;
                    let label = if played { format!("{}  {}", t("เล่นแล้ว"), named(s)) } else { format!("{}. {}", i - hist_n + 1, named(s)) };
                    let mut right = key_label(&s.key, s.transpose);
                    if let (true, Some((a, b))) = (self.medley, s.cut) {
                        right = format!("{} {}-{}   {right}", t("ห้อง"), a + 1, b);
                    }
                    if !library::is_media(s) {
                        let auto = library::song_profile(&self.db, &s.path).is_empty();
                        let profile = self.profile_for(&s.path);
                        if !profile.is_empty() {
                            let profile = if profile == crate::engine::DEFAULT_PROFILE { t(crate::engine::DEFAULT_PROFILE) } else { &profile };
                            right = format!("[{profile}{}]   {right}", if auto { format!(" · {}", t("อัตโนมัติ")) } else { String::new() });
                        }
                    }
                    let right = painter.text(rr.right_center() - Vec2::new(10.0, 0.0), Align2::RIGHT_CENTER, right, FontId::proportional(16.0), GOLD);
                    let mut job = egui::text::LayoutJob::simple_singleline(label, FontId::proportional(18.0), if played { Color32::from_gray(140) } else { Color32::WHITE });
                    job.wrap = egui::text::TextWrapping::truncate_at_width(right.left() - rr.left() - 24.0);
                    let label = painter.layout_job(job);
                    painter.galley(Pos2::new(rr.left() + 10.0, rr.center().y - label.size().y / 2.0), label, Color32::WHITE);
                };
                #[cfg(not(target_os = "android"))]
                {
                    let visible = ((h - 118.0) / row).max(1.0) as usize;
                    let first = self.pl_sel.saturating_sub(visible.saturating_sub(1));
                    for i in (first..total).take(visible) {
                        let y = r.top() + 50.0 + (i - first) as f32 * row;
                        let rr = Rect::from_min_size(Pos2::new(r.left() + 10.0, y), Vec2::new(r.width() - 20.0, row - 4.0));
                        if i == self.pl_sel {
                            painter.rect_filled(rr, CornerRadius::same(6), ACCENT.gamma_multiply(0.6));
                        }
                        draw(&painter, i, rr);
                    }
                }
                #[cfg(target_os = "android")]
                {
                    let area = Rect::from_min_max(r.min + Vec2::new(10.0, 50.0), r.max - Vec2::new(10.0, 60.0));
                    let tapped = android::stage_list(ui, "queue", area, row, total, self.pl_sel, draw);
                    self.tap_queue(tapped, r);
                }
                let hint = if touch() {
                    t("แตะที่เพลง: คำสั่งของเพลงนี้")
                } else if ANDROID {
                    t("OK: คำสั่งของเพลงนี้   ·   ซ้าย/ขวา: โปรไฟล์   ·   ย้อนกลับ: ปิด")
                } else if self.medley {
                    t("Enter เล่นทันที  Del ลบ  PgUp/PgDn ย้าย  ←/→ โปรไฟล์  Space ตัดช่วง  Ctrl+S/O บันทึก/เปิด")
                } else {
                    t("Enter เล่นทันที  Del ลบ  PgUp/PgDn ย้าย  ←/→ โปรไฟล์  Ctrl+↑↓ คีย์  Ctrl+S/O บันทึก/เปิด")
                };
                let hint = painter.layout(hint.to_string(), FontId::proportional(14.0), Color32::from_gray(150), r.width() - 40.0);
                painter.galley(Pos2::new(r.left() + 20.0, r.bottom() - 12.0 - hint.size().y), hint, Color32::WHITE);

                if let Overlay::Medley(a, b, bars) = self.overlay {
                    let m = Rect::from_center_size(rect.center(), Vec2::new(620.0, if touch() { 210.0 } else { 170.0 }));
                    painter.rect(m, CornerRadius::same(14), PANEL, Stroke::new(2.0, GOLD), egui::StrokeKind::Inside);
                    let title = self.sel_queue().and_then(|i| self.queue.get(i)).map_or(String::new(), named);
                    painter.text(m.left_top() + Vec2::new(20.0, 14.0), Align2::LEFT_TOP, format!("{}: {title}", t("ตัดช่วงเมดเลย์")), FontId::proportional(20.0), GOLD);
                    let track = Rect::from_min_size(m.left_top() + Vec2::new(20.0, 64.0), Vec2::new(m.width() - 40.0, 18.0));
                    painter.rect_filled(track, CornerRadius::same(4), Color32::from_white_alpha(30));
                    let x = |bar: u32| track.left() + track.width() * bar as f32 / bars.max(1) as f32;
                    painter.rect_filled(Rect::from_min_max(Pos2::new(x(a), track.top()), Pos2::new(x(b), track.bottom())), CornerRadius::same(4), ACCENT);
                    painter.text(m.left_top() + Vec2::new(20.0, 96.0), Align2::LEFT_TOP,
                        format!("{} {} – {}   ({} / {bars} {})", t("ห้อง"), a + 1, b, b - a, t("ห้อง")),
                        FontId::proportional(18.0), Color32::WHITE);
                    #[cfg(target_os = "android")]
                    if touch() {
                        self.touch_medley(ui, m, track, (a, b, bars));
                        return;
                    }
                    painter.text(m.left_bottom() + Vec2::new(20.0, -12.0), Align2::LEFT_BOTTOM,
                        if ANDROID { t("ซ้าย/ขวา: ห้องเริ่ม   ·   ขึ้น/ลง: ห้องจบ   ·   OK: บันทึก") } else { t("←/→ ห้องเริ่ม   Ctrl+←/→ ห้องจบ   Enter บันทึก   Esc ยกเลิก") }, FontId::proportional(14.0), Color32::from_gray(160));
                }
            }
            Overlay::None => {}
        }
        if let Some((msg, until)) = &self.toast {
            if now < *until || *until <= TOAST_SECS {
                // over the windows too: a full-screen one would hide what it has to say
                let painter = ui.ctx().layer_painter(egui::LayerId::new(egui::Order::Tooltip, egui::Id::unique("toast")));
                let g = painter.layout(msg.clone(), FontId::proportional(24.0), Color32::WHITE, rect.width() - 80.0);
                let r = Rect::from_center_size(Pos2::new(rect.center().x, rect.top() + 120.0), g.size() + Vec2::new(40.0, 20.0));
                painter.rect(r, CornerRadius::same(20), PANEL, Stroke::new(1.5, ACCENT), egui::StrokeKind::Inside);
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
}

#[derive(Clone, Copy)]
enum Icon {
    Prev,
    Play,
    Pause,
    Stop,
    Next,
    Volume,
}

/// Transport icons drawn as vector shapes (no glyph fonts needed).
fn draw_icon(p: &egui::Painter, c: Pos2, icon: Icon, col: Color32) {
    let tri = |pts: Vec<Pos2>| egui::Shape::convex_polygon(pts, col, Stroke::NONE);
    match icon {
        Icon::Play => {
            p.add(tri(vec![c + Vec2::new(-6.0, -9.0), c + Vec2::new(9.0, 0.0), c + Vec2::new(-6.0, 9.0)]));
        }
        Icon::Pause => {
            p.rect_filled(Rect::from_center_size(c - Vec2::new(4.5, 0.0), Vec2::new(5.0, 17.0)), 1.0, col);
            p.rect_filled(Rect::from_center_size(c + Vec2::new(4.5, 0.0), Vec2::new(5.0, 17.0)), 1.0, col);
        }
        Icon::Stop => {
            p.rect_filled(Rect::from_center_size(c, Vec2::splat(15.0)), 2.0, col);
        }
        Icon::Prev => {
            p.rect_filled(Rect::from_center_size(c - Vec2::new(7.0, 0.0), Vec2::new(3.0, 15.0)), 1.0, col);
            p.add(tri(vec![c + Vec2::new(8.0, -8.0), c + Vec2::new(8.0, 8.0), c + Vec2::new(-5.0, 0.0)]));
        }
        Icon::Next => {
            p.rect_filled(Rect::from_center_size(c + Vec2::new(7.0, 0.0), Vec2::new(3.0, 15.0)), 1.0, col);
            p.add(tri(vec![c + Vec2::new(-8.0, -8.0), c + Vec2::new(5.0, 0.0), c + Vec2::new(-8.0, 8.0)]));
        }
        Icon::Volume => {
            p.rect_filled(Rect::from_min_size(c + Vec2::new(-8.0, -3.5), Vec2::new(4.0, 7.0)), 0.0, col);
            p.add(tri(vec![c + Vec2::new(-4.0, -3.5), c + Vec2::new(2.0, -8.0), c + Vec2::new(2.0, 8.0), c + Vec2::new(-4.0, 3.5)]));
            p.add(egui::Shape::line_segment([c + Vec2::new(5.0, -4.0), c + Vec2::new(7.0, 0.0)], Stroke::new(1.5, col)));
            p.add(egui::Shape::line_segment([c + Vec2::new(7.0, 0.0), c + Vec2::new(5.0, 4.0)], Stroke::new(1.5, col)));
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

/// Code and title; a YouTube video has no code.
fn named(s: &Song) -> String {
    if s.kind == "YOUTUBE" || s.kind == crate::youtube::CHANNEL { s.title.clone() } else { format!("{}  {}", s.code, s.title) }
}

/// Artist and key; of a YouTube video the channel, and the key only once it is changed.
fn byline(s: &Song, transpose: i32) -> String {
    let artist = if s.artist.is_empty() { "-" } else { &s.artist };
    if s.kind == "YOUTUBE" && transpose == 0 { artist.into() } else { format!("{artist}   ·   {} {}", t("คีย์"), key_label(&s.key, transpose)) }
}

impl App {
    /// egui's time, which stands still while nothing is drawn.
    fn now(&self) -> f64 {
        self.clock.1 + self.clock.0.elapsed().as_secs_f64()
    }

    /// Save what was changed a moment ago. Once the settings window is open `prefs` is its unsaved draft.
    fn save_due(&mut self, now: f64) {
        if self.save_at.take_if(|t| now >= *t || self.show_settings).is_some() {
            self.prefs.save(&self.db);
        }
    }

    /// All that goes on without the window: the queue, the phone remote, jobs that have ended.
    fn run(&mut self, ctx: &egui::Context) {
        let now = self.now();
        self.reopen_audio(now);
        if now - self.settings_rev_checked >= 1.0 {
            self.settings_rev_checked = now;
            if ANDROID && library::chosen_home(&self.db).is_none() && !Path::new(HOME_ROOT).exists() {
                library::make_layout(Path::new(HOME_ROOT)); // the user has just allowed it
            }
            if library::get_setting(&self.db, "settings_rev") != self.settings_rev {
                self.reload_settings();
                self.toast(now, t("โหลดการตั้งค่าใหม่ที่เปลี่ยนจากคำสั่ง"));
            }
        }
        // keeps this running while idle, or while nothing is drawn
        ctx.request_repaint_after(std::time::Duration::from_millis(if self.now.is_some() { 250 } else { 1000 }));
        self.poll_add(now);
        self.poll_tagging(now);
        self.poll_package(now);
        self.poll_youtube(now);
        self.poll_cache(now);
        self.poll_matching(now);
        // a library made or last filled in by an older version has no genres, or old ones
        if self.genre_job.is_none() && self.scan.is_none() && !std::mem::replace(&mut self.genres_checked, true) && library::get_setting(&self.db, "genre_rev") != crate::genre::revision() {
            self.start_genres();
        }
        if let Some(job) = self.genre_job.take_if(|j| j.is_finished()) {
            if let Ok(Err(e)) = job.join() {
                self.toast(now, format!("{}: {e}", t("จัดแนวเพลงไม่สำเร็จ")));
            } else if !self.genre.is_empty() {
                self.refresh_search();
            }
            if std::mem::take(&mut self.genres_again) {
                self.start_genres();
            } else {
                self.refresh_artists();
            }
        }
        if self.scan.as_ref().is_some_and(|s| s.job.is_finished()) {
            let s = self.scan.take().unwrap();
            let msg = match s.job.join() {
                Ok(Ok(n)) => format!(
                    "{} {n} {} ({} {} {}){}",
                    t("สแกนเสร็จ: ได้"),
                    t("เพลง"),
                    t("ตรวจสอบ"),
                    s.progress.load(Ordering::Relaxed),
                    t("รายการ"),
                    if n == 0 { format!(" {}", t("ไม่พบไฟล์เพลงที่สมบูรณ์")) } else { String::new() }
                ),
                Ok(Err(e)) => format!("{}: {e}", t("สแกนไม่สำเร็จ")),
                Err(_) => t("สแกนไม่สำเร็จ").into(),
            };
            self.toast(now, msg);
        }
        if self.with_player(Player::take_swapped).unwrap_or(false) {
            self.adopt_next();
        }
        self.sync_next();
        self.sync_rhythm();
        let done = match &mut self.media {
            Some(m) => {
                let done = m.done();
                if let Some(e) = m.error() {
                    let online = self.now.as_ref().is_some_and(|n| n.song.kind == "YOUTUBE");
                    self.toast(now, if online { format!("{} ({e})", t(if ANDROID { "เล่นจาก YouTube ไม่ได้" } else { "เล่นจาก YouTube ไม่ได้ ลองอัปเดต yt-dlp" })) } else { e });
                    if online {
                        self.check_ytdlp();
                    }
                }
                done
            }
            None => self.with_player(|p| p.done()).unwrap_or(false),
        };
        if done && self.preview == Some(Preview::Cut) {
            self.stop_preview();
        }
        if done && self.now.is_some() {
            if self.prefs.auto_next || self.medley {
                self.play_next();
            } else {
                self.stop();
            }
        }
        self.poll_remote(ctx, now);
        #[cfg(target_os = "android")]
        self.outside();
        self.save_due(now);
    }
}

impl eframe::App for App {
    fn on_exit(&mut self, #[cfg(any(target_os = "android", windows))] _gl: Option<&eframe::glow::Context>) {
        self.stop_cache();
        if let Some(a) = self.adding.take_if(|a| a.online.is_some()) {
            a.stop.store(true, Ordering::Relaxed); // yt-dlp would go on without us
            let _ = a.job.join();
        }
        if let Some(job) = self.tagging.take() {
            let _ = job.join();
        }
        if let Some(package::Pack::Work(job, work)) = self.pack.take() {
            job.stop.store(true, Ordering::Relaxed); // leaves no half-written file
            match work {
                package::Work::Export(_, j) => _ = j.join(),
                package::Work::Install(j) => _ = j.join(),
                package::Work::Read(j, _) => _ = j.join(),
            }
        }
        self.editors.clear();
        if self.save_at.take().is_some() {
            self.prefs.save(&self.db);
        }
        self.save_vst_states(true);
        // plugins left open crash while the process ends
        self.midi_in_conn = None;
        self._stream = None;
        self.player = None;
        crate::vst::close_all();
        self.share = Default::default(); // takes its Wi-Fi down
        self.bg.sound = None;
        #[cfg(not(target_os = "android"))]
        if let Some(live) = self.bg.live.take() {
            live.page.close();
        }
        #[cfg(not(target_os = "android"))]
        crate::browser::close_all(); // of a background changed just now
        if let Some(exe) = self.relaunch.take()
            && let Err(e) = std::process::Command::new(&exe).spawn()
        {
            eprintln!("{}: {e}", exe.display());
        }
        // eframe now waits for the window to be destroyed, which winit never reports on Android
        #[cfg(target_os = "android")]
        rfd::activity("close", &[]);
    }

    #[cfg(target_os = "android")]
    fn raw_input_hook(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput) {
        self.android_input(ctx, raw);
    }

    /// Unlike `ui`, also runs while the window is minimized.
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        #[cfg(not(target_os = "android"))]
        {
            let active = ctx.input(|i| i.viewport().focused == Some(true) && i.viewport().minimized != Some(true));
            if std::mem::replace(&mut self.awake.1, active) != active {
                let _ = self.awake.0.send(active);
            }
        }
        self.run(ctx);
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        #[cfg(not(target_os = "android"))]
        {
            static DRAWN: std::sync::Once = std::sync::Once::new();
            DRAWN.call_once(|| log::info!("first picture"));
        }
        #[cfg(target_os = "android")]
        if self.picture.is_none()
            && let Some(p) = _frame.gl().cloned().and_then(|gl| crate::media::Picture::new(gl).ok())
        {
            self.picture = Some((_frame.register_native_glow_texture(p.tex), p));
        }
        let ctx = ui.ctx().clone();
        let now = ctx.input(|i| i.time);
        self.clock = (std::time::Instant::now(), now);
        if self.on_top_applied != Some(self.prefs.on_top) {
            let level = if self.prefs.on_top { egui::WindowLevel::AlwaysOnTop } else { egui::WindowLevel::Normal };
            ctx.send_viewport_cmd(egui::ViewportCommand::WindowLevel(level));
            self.on_top_applied = Some(self.prefs.on_top);
        }
        #[cfg(target_os = "android")]
        if PIP.load(Ordering::Relaxed) {
            self.draw_small(&ctx);
            self.share_stage(&ctx, now);
            ctx.request_repaint(); // in the full window again
            return;
        }
        self.vst_ui(&ctx, now);
        if let Some(n) = ctx.input_mut(|i| rhythms::take_fill_key(&mut i.events)) {
            self.play_fill(n, now);
        }
        #[cfg_attr(not(target_os = "android"), allow(unused_mut))]
        let mut modal = self.modal();
        #[cfg(target_os = "android")]
        {
            modal |= self.tv_menu_open();
        }
        if ctx.input(|i| i.viewport().close_requested()) && !self.allow_close {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.confirm_exit = true;
        }
        if modal {
            // dialogs own the keyboard
        } else if egui::Popup::is_any_open(&ctx) && ctx.input(|i| i.key_pressed(Key::Escape)) {
            // Esc closes an open menu or list first, which they do themselves
        } else if self.show_settings {
            if !self.settings_ask && !self.rows.ask && self.rows.info.is_none() && self.cache_save.is_none() && ctx.input(|i| i.key_pressed(Key::F12) || i.key_pressed(Key::Escape)) {
                self.close_settings();
            }
        } else if self.manage.is_some() {
            // the list window owns the keyboard
            let dialog = self.finder.is_some() || self.cache_save.is_some(); // they close themselves
            if !dialog && ctx.input(|i| i.key_pressed(Key::Escape)) && !self.cancel_add() && !self.leave_details() {
                self.close_manage();
            }
        } else if self.rhythm_win.is_some() {
            if ctx.input(|i| i.key_pressed(Key::Escape)) {
                self.close_rhythms();
            }
        } else if self.overlay == Overlay::None
            && (self.screens_open || self.fx_open || self.mixer_open || (self.synth_open && !self.prefs.synth_separate))
            && ctx.input(|i| i.key_pressed(Key::Escape))
        {
            // Esc closes the floating windows before it reaches the stage
            if self.screens_open {
                self.screens_open = false;
            } else if self.fx_open {
                self.fx_open = false;
            } else if self.synth_open && !self.prefs.synth_separate {
                self.synth_open = self.strip_fx.take().is_some(); // a strip's effects first
            } else {
                self.mixer_open = false;
            }
        } else {
            self.handle_input(&ctx);
        }

        egui::CentralPanel::default().frame(egui::Frame::NONE).show(ui, |ui| self.draw_stage(ui, true));
        self.share_stage(&ctx, now);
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
        // before the settings window: once it is open `prefs` is its unsaved draft
        self.save_due(now);
        self.screens_ui(&ctx);
        self.settings_ui(&ctx);
        self.manage_ui(&ctx);
        self.youtube_dialogs(&ctx);
        self.package_ui(&ctx, now);
        self.rhythms_ui(&ctx);
        if self.mixer_open
            && let Some(p) = self.player.clone()
        {
            let mut open = true;
            if crate::mixer_ui::window(&ctx, &p, &mut self.prefs.locks, &mut self.mixer_tab, &mut open) {
                self.prefs.save(&self.db);
            }
            self.mixer_open = open;
        }
        // synth mixer: its own OS window (like HandyKaraoke's) or a window inside the stage, per prefs
        if self.synth_open
            && let Some(p) = self.player.clone()
        {
            let mut cfg = self.prefs.engine.clone();
            let mut close = false;
            let mut win = crate::mixer_ui::SynthWin { separate: self.prefs.synth_separate, on_top: self.prefs.synth_on_top, keep: self.prefs.synth_keep, fx: self.strip_fx, main_sf: self.sf_path.clone(), matching: self.matching.as_ref().map(|m| m.progress()), match_now: None };
            let vst = &mut self.vst;
            let icons = &mut self.icons;
            let mut song = self.now.as_ref().filter(|n| !library::is_media(&n.song)).map(|n| library::song_profile(&self.db, &n.song.path));
            let song_before = song.clone();
            let mut body = |ui: &mut egui::Ui, win: &mut crate::mixer_ui::SynthWin| {
                crate::mixer_ui::synth_tab(ui, &p, &mut cfg, icons, song.as_mut(), win, vst);
            };
            if win.separate {
                let level = if win.on_top { egui::WindowLevel::AlwaysOnTop } else { egui::WindowLevel::Normal };
                ctx.show_viewport_immediate(
                    egui::ViewportId::from_hash_of("synth-mixer"),
                    egui::ViewportBuilder::default()
                        .with_title(t("ซินธ์มิกเซอร์ — Ultra Karaoke"))
                        .with_inner_size([1400.0, 640.0])
                        .with_window_level(level),
                    |ui, _| {
                        let menu = egui::Popup::is_any_open(ui.ctx()); // Esc closes an open menu first
                        egui::CentralPanel::default().show(ui, |ui| body(ui, &mut win));
                        let esc = !menu && ui.input(|i| i.key_pressed(Key::Escape)) && win.fx.take().is_none(); // a strip's effects first
                        close = esc || ui.input(|i| i.viewport().close_requested() || i.key_pressed(Key::F10));
                    },
                );
            } else {
                let mut open = true;
                let window = egui::Window::new(t("ซินธ์มิกเซอร์"))
                    .open(&mut open)
                    .default_size([1200.0, 640.0])
                    .resizable(true);
                crate::theme::full(&ctx, window)
                    .show(&ctx, |ui| egui::ScrollArea::both().show(ui, |ui| body(ui, &mut win)));
                close = !open;
            }
            self.strip_fx = win.fx;
            if song != song_before
                && let (Some(n), Some(sp)) = (&self.now, song)
            {
                library::set_song_profile(&self.db, &n.song.path, &sp);
                if sp.is_empty() && !win.keep {
                    let name = self.profile_for(&n.song.path);
                    cfg.set_profile(cfg.profiles.iter().position(|p| p.name == name).unwrap_or(0));
                }
            }
            if (win.separate, win.on_top, win.keep) != (self.prefs.synth_separate, self.prefs.synth_on_top, self.prefs.synth_keep) {
                (self.prefs.synth_separate, self.prefs.synth_on_top, self.prefs.synth_keep) = (win.separate, win.on_top, win.keep);
                self.prefs.save(&self.db);
            }
            if close {
                self.synth_open = false;
            }
            match win.match_now {
                Some(true) => self.start_matching(cfg.clone(), true),
                Some(false) => self.matching = None,
                None => {}
            }
            if cfg != self.prefs.engine {
                let dev = self.prefs.audio_device.clone();
                self.apply_sound(crate::fx_ui::Action::Tweak, cfg, dev, now);
            }
        }
        if self.fx_open {
            let mut open = true;
            let mut cfg = self.prefs.engine.clone();
            let changed = crate::fx_ui::effects_window(&ctx, &mut cfg, &mut self.fx_tab, &mut open, &mut self.vst);
            self.fx_open = open;
            if changed {
                let dev = self.prefs.audio_device.clone();
                self.apply_sound(crate::fx_ui::Action::Tweak, cfg, dev, now);
            }
        }
        #[cfg(target_os = "android")]
        {
            self.android_menu(&ctx, now);
            self.android_text(&ctx);
        }
        if self.now.is_some() || self.scan.is_some() || self.adding.is_some() || self.pack.is_some() || self.preview.is_some() {
            ctx.request_repaint();
        } else {
            ctx.request_repaint_after(std::time::Duration::from_millis(250)); // overlay/toast/slideshow timers
        }
    }
}

#[cfg(test)]
mod soundfont_tests {
    use super::*;

    /// Listed SoundFonts are read only once a profile plays them.
    #[test]
    fn loads_only_used() {
        let gm = "/usr/share/sounds/sf2/default-GM.sf2";
        let dir = std::env::temp_dir().join(format!("uk-sf-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (a, b) = (dir.join("a.sf2"), dir.join("b.sf2"));
        if std::fs::copy(gm, &a).is_ok() {
            std::fs::copy(gm, &b).unwrap();
            let found = vec![a.to_string_lossy().into_owned(), b.to_string_lossy().into_owned()];
            let mut cfg = EngineCfg { extra_soundfonts: found.clone(), ..Default::default() };
            let (v, err) = load_soundfonts(gm, &cfg).unwrap();
            assert!(v.len() == 3 && Arc::ptr_eq(&v[0], &v[1]) && Arc::ptr_eq(&v[0], &v[2]) && err.is_none() && !needs_soundfonts(&cfg));
            cfg.groups[0].patch = Some(crate::engine::Patch { sf: crate::engine::sf_name(&found[1]).into(), preset: None, name: String::new() });
            assert!(needs_soundfonts(&cfg));
            let (w, _) = load_soundfonts(gm, &cfg).unwrap();
            assert!(Arc::ptr_eq(&v[0], &w[0]) && Arc::ptr_eq(&w[0], &w[1]) && !Arc::ptr_eq(&w[0], &w[2]) && !needs_soundfonts(&cfg));
        }
        std::fs::remove_dir_all(dir).unwrap();
    }
}
