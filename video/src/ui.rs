//! One window: search box, results, and the export choices of the picked song.

use crate::library::{self, Mode, Song};
use crate::prefs::Prefs;
use crate::scene_pick::ScenePick;
use crate::video::{self, Background, Clip, Cue, Cut, Look, Progress, Size, Stage};
use crate::engine::EngineCfg;
use crate::listen::{self, Listening};
use crate::{audio, emk, media, motion, ncn, page, player, theme, vst};
use rusqlite::Connection;
use rustysynth::SoundFont;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, channel};
use std::time::Instant;

struct Job {
    /// The song, which need not be the one picked now.
    title: String,
    label: String,
    /// When the step of this label began.
    since: Instant,
    done: f32,
    cancel: Arc<AtomicBool>,
    rx: Receiver<Msg>,
}

/// Most results listed at once.
const LIMIT: usize = 300;

enum Msg {
    Progress(String, f32),
    Done(Result<PathBuf, String>),
}

struct App {
    db: Connection,
    query: String,
    mode: Mode,
    songs: Vec<Song>,
    picked: Option<Song>,
    /// Lyrics and cursor picked by hand for `picked`, instead of the library's.
    files: Option<(PathBuf, PathBuf)>,
    /// Lyrics of `picked`, for the preview.
    clip: Option<Clip>,
    /// Second of the song shown in the preview.
    at: f64,
    /// Seconds the picked song lasts.
    total: f64,
    /// The seconds to export; `None` = the whole song.
    part: Option<Range<f64>>,
    fade: bool,
    credit: bool,
    /// The moment the preview shows the card instead of.
    card_at: Option<f64>,
    /// Some seconds of its sound, to hear the choices before exporting.
    listening: Option<Listening>,
    stage: Stage,
    look: Look,
    families: Vec<String>,
    /// Keep the sung part: the `Vocal` track, or the MIDI guide melody.
    vocals: bool,
    /// The player's settings, for its mixer profiles.
    prefs: Prefs,
    /// Mixer profile of MIDI songs; `None` = the one the player uses for the song.
    profile: Option<String>,
    /// `None` = the usual one for the song.
    back: Option<Background>,
    /// Choosing an animation.
    scenes: Option<ScenePick>,
    /// The preview picture and what it was drawn from.
    shot: Option<(f64, Look, f64, bool, egui::TextureHandle)>,
    /// The preview's background, and what and which second it shows.
    background: Option<(Background, egui::TextureHandle)>,
    /// First HTML page chosen, being drawn by the browser for the preview.
    still: Option<(Background, Receiver<Result<egui::ColorImage, String>>)>,
    job: Option<Job>,
    status: (String, bool),
    /// The last exported file, to open its folder.
    done: Option<PathBuf>,
}

/// Everything an export needs, gathered before the job leaves the UI thread.
pub struct Order {
    pub song: Song,
    pub vocals: bool,
    pub back: Option<Background>,
    pub soundfont: String,
    pub engine: EngineCfg,
    pub look: Look,
    pub cut: Cut,
    pub files: Option<(PathBuf, PathBuf)>,
    pub out: PathBuf,
}

pub fn work_dir() -> PathBuf {
    // on Linux /tmp is often kept in memory, and the recordings of a song are large
    let disk = Path::new("/var/tmp");
    let root = if cfg!(target_os = "linux") && disk.is_dir() { disk.to_path_buf() } else { std::env::temp_dir() };
    root.join(format!("ultra-karaoke-video-{}", std::process::id()))
}

fn seconds_of(file: &Path) -> Result<f64, String> {
    // not ffprobe: the Windows package has only ffmpeg, which ends with an error here but prints the length first
    let out = std::process::Command::new("ffmpeg")
        .args(["-hide_banner", "-nostdin", "-i"])
        .arg(file)
        .output()
        .map_err(|e| format!("เรียก ffmpeg ไม่ได้ (ติดตั้ง ffmpeg ก่อน): {e}"))?;
    duration(&String::from_utf8_lossy(&out.stderr)).ok_or_else(|| format!("อ่านความยาวของ {} ไม่ได้", file.display()))
}

/// Seconds of ffmpeg's "  Duration: 00:03:25.43, start: …" line.
fn duration(log: &str) -> Option<f64> {
    let time = log.lines().find_map(|l| l.trim_start().strip_prefix("Duration: "))?.split(',').next()?;
    time.split(':').try_fold(0.0, |sum, part| Some(sum * 60.0 + part.parse::<f64>().ok()?))
}

fn seconds(ticks: &[u32], secs: impl Fn(u32) -> f64) -> Vec<f64> {
    ticks.iter().map(|&t| if t == u32::MAX { f64::INFINITY } else { secs(t) }).collect()
}

/// Cues from a `.lyr` + `.cur` pair; a MIDI song gives the cursor its tempo.
fn cues_of(lyr: &Path, cur: &Path, midi: Option<&player::Midi>) -> Result<(ncn::Lyr, Vec<Cue>), String> {
    let read = |p: &Path| std::fs::read(p).map_err(|e| format!("{}: {e}", p.display()));
    let lyr = ncn::parse_lyr(&read(lyr)?);
    let ppq = midi.map_or(media::PPQ, |m| m.ppq);
    let cues = ncn::time_lines(&lyr.lines, &ncn::parse_cur(&read(cur)?, ppq))
        .into_iter()
        .map(|l| Cue { times: seconds(&l.ticks, |t| midi.map_or(t as f64 / (media::PPQ as f64 * 2.0), |m| m.secs_at(t))), text: l.text })
        .collect();
    Ok((lyr, cues))
}

/// `[title, artist, key]` header and kind of a file picked by hand.
pub fn picked_file(path: &Path, lyr: &Path) -> Result<Song, String> {
    let ext = path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    let kind = if matches!(ext.as_str(), "mid" | "midi" | "kar") {
        "MIDI"
    } else if media::VIDEO_EXTS.contains(&ext.as_str()) {
        "VIDEO"
    } else {
        "MP3"
    };
    let lyr = ncn::parse_lyr(&std::fs::read(lyr).map_err(|e| format!("{}: {e}", lyr.display()))?);
    let code = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let title = if lyr.title.is_empty() { code.clone() } else { lyr.title };
    Ok(Song { kind: kind.into(), code, title, artist: lyr.artist, key: lyr.key, path: path.display().to_string(), ..Default::default() })
}

/// The SoundFonts as `cfg` counts them; those its active profile does not play are not read.
fn soundfonts(main: &str, cfg: &EngineCfg) -> Result<Vec<Arc<SoundFont>>, String> {
    let read = |path: &str| -> Result<Arc<SoundFont>, String> {
        let file = std::fs::File::open(path).map_err(|e| format!("{path}: {e}"))?;
        Ok(Arc::new(SoundFont::new(&mut std::io::BufReader::new(file)).map_err(|e| format!("SoundFont {path}: {e}"))?))
    };
    let used = cfg.used_soundfonts(cfg.extra_soundfonts.len() + 1);
    let mut all = vec![read(main)?];
    for (i, path) in cfg.extra_soundfonts.iter().enumerate() {
        all.push(if used.contains(&(i + 1)) { read(path)? } else { all[0].clone() });
    }
    Ok(all)
}

/// A player at the start of the song, which sounds as the player does with the active profile of `cfg`; channel
/// `mute` is silent.
fn midi_player(midi: player::Midi, mute: Option<u8>, soundfont: &str, mut cfg: EngineCfg, rate: u32) -> Result<player::Player, String> {
    if soundfont.is_empty() {
        return Err("ยังไม่ได้ตั้ง SoundFont ในตัวเล่น (F12 › ซาวด์ฟ้อนท์)".into());
    }
    cfg.midi_out.fill(None); // their sound would not come back here
    if let Some(e) = vst::sync(&cfg, Some(rate as f32)) {
        return Err(e);
    }
    let mut player = player::Player::new(soundfonts(soundfont, &cfg)?, rate, cfg)?;
    player.load(midi);
    player.set_mute(mute);
    Ok(player)
}

/// The song's MIDI as a sound file.
fn render_midi(midi: &[u8], mute: Option<u8>, soundfont: &str, cfg: EngineCfg, progress: Progress) -> Result<(PathBuf, f64), String> {
    const RATE: u32 = 44100;
    let label = "กำลังสร้างเสียงจาก MIDI";
    progress(label, 0.0);
    let midi = player::parse_midi(midi)?;
    let secs = midi.duration + 2.0;
    let mut player = midi_player(midi, mute, soundfont, cfg, RATE)?;
    let mut sound = vec![0f32; (secs * RATE as f64) as usize * 2];
    let parts = sound.len().div_ceil(RATE as usize * 2);
    for (i, second) in sound.chunks_mut(RATE as usize * 2).enumerate() {
        progress(label, i as f32 / parts as f32);
        player.fill(second, 2);
    }
    std::fs::create_dir_all(work_dir()).map_err(|e| e.to_string())?;
    let path = work_dir().join("midi.wav");
    audio::encode(&sound, &path)?;
    Ok((path, secs))
}

/// Lyrics of a song, and for a MIDI one its bytes and guide-melody channel.
pub struct Loaded {
    pub clip: Clip,
    pub secs: Option<f64>,
    pub midi: Option<(Vec<u8>, u8)>,
}

pub fn load(song: &Song, files: Option<&(PathBuf, PathBuf)>) -> Result<Loaded, String> {
    let path = PathBuf::from(&song.path);
    let clip = |cues, beat| Clip { title: song.title.clone(), artist: song.artist.clone(), cues, beat };
    if library::is_media(song) {
        let cues = match files {
            Some((lyr, cur)) => cues_of(lyr, cur, None)?.1,
            None => library::media_lines(song).into_iter().map(|l| Cue { times: seconds(&l.ticks, |t| t as f64 / (media::PPQ as f64 * 2.0)), text: l.text }).collect(),
        };
        return Ok(Loaded { clip: clip(cues, 0.5), secs: seconds_of(&path).ok(), midi: None });
    }
    let bytes = match files {
        Some(_) => std::fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?,
        // the song may be inside a .zip
        None => library::song_files(song)?.swap_remove(0),
    };
    let (cues, beat, vocal_ch, secs, bytes) = match files {
        Some((lyr, cur)) => {
            let midi = player::parse_midi(&bytes)?;
            (cues_of(lyr, cur, Some(&midi))?.1, 60.0 / midi.bpm_at(0), 8, midi.duration, bytes)
        }
        None => {
            let l = library::load(song)?;
            let cues = l.lines.iter().map(|x| Cue { times: seconds(&x.ticks, |t| l.midi.secs_at(t)), text: x.text.clone() }).collect();
            let bytes = if song.kind == "EMK" { emk::decode(&bytes)?.midi } else { bytes };
            (cues, 60.0 / l.midi.bpm_at(0), l.vocal_ch, l.midi.duration, bytes)
        }
    };
    Ok(Loaded { clip: clip(cues, beat), secs: Some(secs), midi: Some((bytes, vocal_ch)) })
}

pub fn export(order: Order, progress: Progress) -> Result<PathBuf, String> {
    let Order { song, vocals, back, soundfont, engine, look, cut, files, out } = order;
    let path = PathBuf::from(&song.path);
    let Loaded { clip, midi, .. } = load(&song, files.as_ref())?;
    let (sound, secs) = match midi {
        Some((bytes, vocal_ch)) => {
            let (wav, secs) = render_midi(&bytes, (!vocals).then_some(vocal_ch), &soundfont, engine, progress)?;
            (vec![wav], secs)
        }
        None => {
            let mut sound = vec![path.clone()];
            sound.extend(library::vocal_track(&song.path).filter(|_| vocals));
            (sound, seconds_of(&path)?)
        }
    };
    let background = back.unwrap_or_else(|| Background::usual((song.kind == "VIDEO").then_some(path)));
    video::export(&mut Stage::new(look), &clip, &background, &sound, secs, &cut, &work_dir(), &out, progress)?;
    Ok(out)
}

/// A picture as the preview shows it: covering the screen, with `light` percent of its light as in the video.
fn covering(picture: image::DynamicImage, light: u32, size: Size) -> egui::ColorImage {
    let [w, h] = size.map(|v| v / 2);
    let mut picture = picture.resize_to_fill(w as u32, h as u32, image::imageops::FilterType::Triangle).to_rgb8();
    for v in picture.iter_mut() {
        *v = (*v as u32 * light / 100) as u8;
    }
    egui::ColorImage::from_rgb([w, h], &picture)
}

/// One picture of a background that takes a moment to draw.
fn still(back: &Background, size: Size) -> Result<egui::ColorImage, String> {
    match back {
        Background::Html(files) => {
            let picture = page::still(&files[0], &work_dir(), size)?;
            Ok(covering(image::load_from_memory(&picture).map_err(|e| e.to_string())?, 100, size))
        }
        Background::Scene(path) => motion::still(path, size),
        _ => Err(String::new()),
    }
}

/// "40%", and after a few seconds also how long it will take.
fn progress_text(title: &str, label: &str, done: f32, passed: f32) -> String {
    let title = if title.chars().count() > 40 { title.chars().take(39).chain(['…']).collect() } else { title.to_string() };
    let left = passed * (1.0 - done) / done.max(0.001);
    let left = match left {
        _ if passed < 4.0 || done < 0.02 => String::new(),
        l if l < 60.0 => format!(" · เหลือประมาณ {} วินาที", (l / 10.0).ceil() * 10.0),
        l => format!(" · เหลือประมาณ {} นาที", (l / 60.0).ceil()),
    };
    format!("{title} · {label} {:.0}%{left}", done * 100.0)
}

/// What the system says about a file, in words that help.
pub fn plain(error: &str) -> String {
    if let Some((ours, _)) = error.split_once("ก่อน): ") {
        return format!("{ours}ก่อน)"); // no ffmpeg
    }
    let code = error.rsplit_once("(os error ").and_then(|(_, n)| n.trim_end_matches(')').parse::<i32>().ok());
    let what = match code {
        Some(2 | 3) => "หาไฟล์ไม่เจอ",
        Some(13) => "ไม่มีสิทธิ์ใช้ไฟล์",
        Some(5) if cfg!(windows) => "ไม่มีสิทธิ์ใช้ไฟล์",
        Some(32) if cfg!(windows) => "โปรแกรมอื่นกำลังใช้ไฟล์",
        Some(28 | 112) => "ที่เก็บข้อมูลเต็ม",
        _ => return error.into(),
    };
    let Some((path, _)) = error.rsplit_once(": ") else { return what.into() };
    let name = theme::file_name(path);
    let font = Path::new(&name).extension().is_some_and(|e| e.eq_ignore_ascii_case("sf2"));
    format!("{what}: {name}{}", if font { "  เลือกใหม่ได้ที่ ตั้งค่า › ซาวด์ฟ้อนท์ ในตัวเล่น" } else { "" })
}

fn minutes(secs: f64) -> String {
    format!("{}:{:02}", secs as u64 / 60, secs as u64 % 60)
}

/// "1:02.5"
fn clock(secs: f64) -> String {
    let tenths = (secs * 10.0).round() as u64;
    format!("{}:{:02}.{}", tenths / 600, tenths / 10 % 60, tenths % 10)
}

/// Seconds of "1:02.5" or "62.5".
fn parse_clock(text: &str) -> Option<f64> {
    crate::args::seconds(text)
}

fn time_box(secs: &mut f64, range: std::ops::RangeInclusive<f64>) -> egui::DragValue<'_> {
    egui::DragValue::new(secs).range(range).speed(0.05).custom_formatter(|v, _| clock(v)).custom_parser(parse_clock)
}

/// Least seconds of a video.
pub const SHORTEST: f64 = 1.0;

/// A good place to begin (or `end`) a part near `at`: a moment off the line sung then, and not into the one beside it.
fn cut_near(clip: &Clip, at: f64, end: bool) -> f64 {
    let sung = clip.cues.iter().filter(|c| c.start().is_finite()).find(|c| (c.start()..c.end()).contains(&at));
    sung.map_or(at, |line| cut_beside(clip, line, end))
}

/// The same for a line.
pub fn cut_beside(clip: &Clip, line: &Cue, end: bool) -> f64 {
    let lines = || clip.cues.iter().filter(|c| c.start().is_finite());
    if end {
        let next = lines().map(Cue::start).filter(|&s| s >= line.end()).fold(f64::INFINITY, f64::min);
        (line.end() + 1.0).min(next)
    } else {
        let before = lines().map(Cue::end).filter(|&e| e <= line.start()).fold(0.0, f64::max);
        (line.start() - 1.0).max(before)
    }
}

/// Index of the mixer profile the player would use for a song.
pub fn usual_profile(db: &Connection, prefs: &Prefs, song: &Song) -> usize {
    if prefs.synth_keep {
        return prefs.engine.profile;
    }
    let name = prefs.profile_for(db, &song.path);
    prefs.engine.profiles.iter().position(|p| p.name == name).unwrap_or(0)
}

/// The player's own SoundFont, else the one in a song folder.
pub fn main_soundfont(db: &Connection) -> String {
    let set = library::get_setting(db, "soundfont");
    if !set.is_empty() {
        return set;
    }
    let dirs = library::get_setting(db, "song_dirs");
    dirs.lines().find_map(|d| library::root_soundfont(Path::new(d.trim()))).map(|p| p.display().to_string()).unwrap_or_default()
}

/// `listen::SECS` of the song's sound from a moment on, as the export would have it.
fn sample(song: &Song, files: Option<&(PathBuf, PathBuf)>, vocals: bool, soundfont: &str, engine: EngineCfg, from: f64, rate: u32) -> Result<Vec<f32>, String> {
    if library::is_media(song) {
        let part = Some((from, listen::SECS));
        let mut sound = audio::decode_part(Path::new(&song.path), rate, 2, part)?;
        if let Some(track) = library::vocal_track(&song.path).filter(|_| vocals) {
            let voice = audio::decode_part(&track, rate, 2, part)?;
            sound.iter_mut().zip(voice).for_each(|(s, v)| *s += v);
        }
        return Ok(sound);
    }
    let (bytes, vocal_ch) = load(song, files)?.midi.ok_or("MIDI")?;
    let midi = player::parse_midi(&bytes)?;
    // the tick of that moment
    let (mut a, mut b) = (0, midi.end_tick);
    while a < b {
        let mid = a + (b - a) / 2;
        if midi.secs_at(mid) < from { a = mid + 1 } else { b = mid }
    }
    let mut player = midi_player(midi, (!vocals).then_some(vocal_ch), soundfont, engine, rate)?;
    player.seek(a);
    let mut sound = vec![0f32; (listen::SECS * rate as f64) as usize * 2];
    player.fill(&mut sound, 2);
    Ok(sound)
}

fn save_look(db: &Connection, look: &Look) {
    let hex = |[r, g, b]: [u8; 3]| format!("{r:02x}{g:02x}{b:02x}");
    let st = &look.style;
    let v = [st.family.clone(), hex(st.fill), hex(st.outline), hex(st.sung_fill), hex(st.sung_outline), look.scale.to_string(), look.lines.to_string(), look.align.to_string(), (look.tall as u8).to_string()];
    library::set_setting(db, "video_look2", &v.join("\n"));
}

/// The player's own lyric settings.
fn player_look(db: &Connection) -> Look {
    let p = Prefs::load(db);
    Look { style: p.style, scale: p.lyric_scale, lines: p.lyric_lines, align: p.lyric_align, tall: false }
}

/// What was last used here, else the player's settings.
pub fn load_look(db: &Connection) -> Look {
    let saved = library::get_setting(db, "video_look2");
    let v: Vec<&str> = saved.split('\n').collect();
    let mut look = player_look(db);
    let [family, fill, outline, sung_fill, sung_outline, scale, lines, align, ref tall @ ..] = v[..] else { return look };
    look.style.family = family.into();
    let st = &mut look.style;
    for (color, hex) in [&mut st.fill, &mut st.outline, &mut st.sung_fill, &mut st.sung_outline].into_iter().zip([fill, outline, sung_fill, sung_outline]) {
        if let Ok(v) = u32::from_str_radix(hex, 16) {
            *color = [(v >> 16) as u8, (v >> 8) as u8, v as u8];
        }
    }
    look.scale = scale.parse().unwrap_or(look.scale).clamp(0.5, 2.0);
    look.lines = lines.parse().unwrap_or(look.lines).clamp(1, 2);
    look.align = align.parse().unwrap_or(look.align).clamp(0, 3);
    look.tall = tall.first() == Some(&"1"); // not there before 0.31
    look
}

impl App {
    fn new(cc: &eframe::CreationContext, db: Connection) -> Self {
        theme::apply(&cc.egui_ctx);
        let look = load_look(&db);
        let mut stage = Stage::new(look.clone());
        crate::lyrics::ui_font(&cc.egui_ctx);
        let families = stage.families();
        let songs = library::search(&db, "", Mode::All, LIMIT);
        let prefs = Prefs::load(&db);
        let (fade, credit) = (library::get_setting(&db, "video_fade") != "0", library::get_setting(&db, "video_credit") == "1");
        App { db, query: String::new(), mode: Mode::All, songs, picked: None, files: None, clip: None, at: 0.0, total: 0.0, part: None, fade, credit, card_at: None, listening: None, stage, look, families, vocals: false, prefs, profile: None, back: None, scenes: None, shot: None, background: None, still: None, job: None, status: (String::new(), false), done: None }
    }

    /// Index of the mixer profile the picked song is exported with.
    fn profile_of(&self, song: &Song) -> usize {
        let find = |name: &str| self.prefs.engine.profiles.iter().position(|p| p.name == name);
        self.profile.as_deref().and_then(find).unwrap_or_else(|| self.usual_profile(song))
    }

    /// The one the player would use.
    fn usual_profile(&self, song: &Song) -> usize {
        usual_profile(&self.db, &self.prefs, song)
    }

    fn pick(&mut self, song: Song, files: Option<(PathBuf, PathBuf)>) {
        self.listening = None;
        self.prefs = Prefs::load(&self.db); // the player may have changed them meanwhile
        match load(&song, files.as_ref()) {
            Ok(l) => {
                // a moment into the first line shows both colors
                self.at = l.clip.cues.iter().filter_map(|c| c.times.first()).find(|t| t.is_finite()).map_or(0.0, |t| t + 1.0);
                let last = l.clip.cues.iter().flat_map(|c| &c.times).filter(|t| t.is_finite()).fold(0.0, |m: f64, &t| m.max(t));
                self.total = l.secs.unwrap_or(0.0).max(last);
                self.clip = Some(l.clip);
                self.status = (String::new(), false);
            }
            Err(e) => {
                self.clip = None;
                self.status = (e, true);
            }
        }
        (self.picked, self.files, self.part, self.shot, self.done) = (Some(song), files, None, None, None);
    }

    /// Song, lyrics and cursor chosen one by one, for files outside the library.
    fn pick_files(&mut self) {
        let songs: Vec<&str> = media::AUDIO_EXTS.iter().chain(&media::VIDEO_EXTS).copied().chain(["wav", "mid", "midi", "kar"]).collect();
        let Some(song) = rfd::FileDialog::new().set_title("1/3 ไฟล์เพลง").add_filter("เพลง", &songs).pick_file() else { return };
        let dir = song.parent().map(Path::to_path_buf).unwrap_or_default();
        let Some(lyr) = rfd::FileDialog::new().set_title("2/3 ไฟล์เนื้อเพลง .lyr").set_directory(&dir).add_filter("เนื้อเพลง", &["lyr", "LYR"]).pick_file() else { return };
        let dir = lyr.parent().map(Path::to_path_buf).unwrap_or_default();
        let Some(cur) = rfd::FileDialog::new().set_title("3/3 ไฟล์ cursor .cur").set_directory(&dir).add_filter("Cursor", &["cur", "CUR"]).pick_file() else { return };
        match picked_file(&song, &lyr) {
            Ok(s) => self.pick(s, Some((lyr, cur))),
            Err(e) => self.status = (e, true),
        }
    }

    fn results(&mut self, ui: &mut egui::Ui) {
        if self.songs.is_empty() {
            ui.weak(if library::count(&self.db) == 0 { "คลังเพลงว่าง เปิด Ultra Karaoke แล้วสแกนเพลงก่อน" } else { "ไม่พบเพลง ลองคำอื่น หรือกด \"เลือกไฟล์เอง\"" });
            return;
        }
        if self.songs.len() == LIMIT {
            ui.weak(format!("แสดง {LIMIT} เพลงแรก พิมพ์เพิ่มเพื่อกรอง"));
        } else {
            ui.weak(format!("{} เพลง", self.songs.len()));
        }
        let row = ui.text_style_height(&egui::TextStyle::Body) + ui.text_style_height(&egui::TextStyle::Small) + 8.0;
        let mut chosen = None;
        egui::ScrollArea::vertical().auto_shrink(false).show_rows(ui, row, self.songs.len(), |ui, range| {
            for song in &self.songs[range] {
                let on = self.picked.as_ref().is_some_and(|p| p.path == song.path);
                // painted by hand: a button truncates to one line and would drop the second
                let (rect, hit) = ui.allocate_exact_size(egui::Vec2::new(ui.available_width(), row), egui::Sense::click());
                hit.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, on, &song.title));
                let look = ui.style().interact_selectable(&hit, on);
                if on || hit.hovered() || hit.has_focus() {
                    ui.painter().rect_filled(rect, look.corner_radius, look.weak_bg_fill);
                }
                let painter = ui.painter_at(rect.shrink2(egui::Vec2::new(6.0, 0.0)));
                let font = |s: egui::TextStyle| s.resolve(ui.style());
                let (main, sub) = if on { (egui::Color32::WHITE, egui::Color32::WHITE) } else { (theme::TEXT, theme::MUTED) };
                let at = rect.left_top() + egui::Vec2::new(6.0, 3.0);
                painter.text(at, egui::Align2::LEFT_TOP, &song.title, font(egui::TextStyle::Body), main);
                let below = at + egui::Vec2::new(0.0, ui.text_style_height(&egui::TextStyle::Body));
                painter.text(below, egui::Align2::LEFT_TOP, format!("{}  ·  {}  ·  {}", song.artist, song.code, song.kind), font(egui::TextStyle::Small), sub);
                if hit.clicked() {
                    chosen = Some(song.clone());
                }
            }
        });
        if let Some(song) = chosen {
            self.pick(song, None);
        }
    }

    fn preview(&mut self, ui: &mut egui::Ui) {
        let Some(clip) = &self.clip else {
            ui.centered_and_justified(|ui| ui.weak("เลือกเพลงจากรายการทางซ้าย เพื่อดูตัวอย่างวิดีโอ"));
            return;
        };
        ui.heading(&clip.title);
        let kind = self.picked.as_ref().map_or("", |s| s.kind.as_str());
        let note = if self.files.is_some() { "ไฟล์ที่เลือกเอง" } else { kind };
        ui.weak(format!("{}  ·  {note}", clip.artist));

        let size = self.look.size();
        let shape = size[0] as f32 / size[1] as f32;
        let width = ui.available_width();
        // with room for the notes and buttons below, which take one more row in a narrow window
        let below = if width < 540.0 { 150.0 } else { 110.0 };
        let height = if self.look.tall { (ui.available_height() - below).max(100.0).min(width / shape) } else { width / shape };
        let (area, _) = ui.allocate_exact_size(egui::Vec2::new(width, height), egui::Sense::hover());
        let rect = egui::Rect::from_center_size(area.center(), egui::Vec2::new(height * shape, height));
        let own_video = kind == "VIDEO" && self.back.is_none();
        // the song's own video is not shown here
        let back = if own_video { Background::Gradient } else { self.back.clone().unwrap_or_else(|| Background::usual(None)) };
        if self.background.as_ref().is_none_or(|b| b.0 != back) {
            let picture = match &back {
                Background::Image(p) => image::open(p).ok().map(|i| covering(i, 57, size)),
                Background::Html(_) | Background::Scene(_) => {
                    let (tx, rx) = channel();
                    let (wanted, ctx) = (back.clone(), ui.ctx().clone());
                    self.still = Some((back.clone(), rx));
                    std::thread::spawn(move || {
                        let _ = tx.send(still(&wanted, size));
                        ctx.request_repaint();
                    });
                    None // until it is drawn
                }
                _ => None,
            };
            let picture = picture.unwrap_or_else(|| {
                let rgb: Vec<u8> = (0..90).flat_map(|y| video::gradient(y, 90).repeat(160)).collect();
                egui::ColorImage::from_rgb([160, 90], &rgb)
            });
            self.background = Some((back, ui.ctx().load_texture("background", picture, egui::TextureOptions::LINEAR)));
        }
        let pages = match &self.back {
            Some(Background::Html(files)) => files.as_slice(),
            _ => &[],
        };
        if let Some((wanted, rx)) = &self.still
            && let Ok(picture) = rx.try_recv()
        {
            let current = self.background.as_ref().is_some_and(|b| b.0 == *wanted);
            self.still = None;
            match picture {
                Ok(p) if current => {
                    if let Some((.., texture)) = &mut self.background {
                        texture.set(p, egui::TextureOptions::LINEAR);
                    }
                }
                Err(e) if current => self.status = (e, true),
                _ => {}
            }
        }
        // what comes after the part is not in the video
        let until = self.part.as_ref().map_or(f64::INFINITY, |p| if self.at < p.end { p.end } else { f64::INFINITY });
        let card = self.credit && self.card_at == Some(self.at);
        if self.shot.as_ref().is_none_or(|s| s.0 != self.at || s.1 != self.look || s.2 != until || s.3 != card) {
            self.stage.set_look(self.look.clone());
            self.stage.until = until;
            self.stage.credit = if card { self.at - 1.0 } else { f64::INFINITY };
            let mut picture = vec![0u8; size[0] * size[1] * 4];
            video::paint(&self.stage.scene(clip, self.at), size, &mut picture);
            let picture = egui::ColorImage::from_rgba_unmultiplied(size, &picture);
            self.shot = Some((self.at, self.look.clone(), until, card, ui.ctx().load_texture("frame", picture, egui::TextureOptions::LINEAR)));
        }
        let painter = ui.painter_at(rect);
        for texture in [self.background.as_ref().map(|b| &b.1), self.shot.as_ref().map(|s| &s.4)].into_iter().flatten() {
            // the middle of a picture that is wider than the video
            let part = egui::Vec2::new((shape / texture.aspect_ratio()).min(1.0), 1.0);
            painter.image(texture.id(), rect, egui::Rect::from_center_size(egui::Pos2::new(0.5, 0.5), part), egui::Color32::WHITE);
        }
        if own_video {
            ui.weak("วิดีโอจริงใช้ภาพจากเพลงเป็นพื้นหลัง (ตัวอย่างไม่แสดง)");
        }

        if self.still.is_some() {
            ui.weak("กำลังวาดตัวอย่างพื้นหลัง…");
        } else if !own_video && matches!(self.background, Some((Background::Scene(_), _))) {
            ui.weak("ตัวอย่างแสดงภาพนิ่ง วิดีโอจริงจะเคลื่อนไหว");
        } else if !pages.is_empty() {
            ui.weak("ตัวอย่างแสดงภาพนิ่งของไฟล์แรก วิดีโอจริงจะเคลื่อนไหวและสุ่มสลับทุกไฟล์");
        }

        let (shown, mut listen) = (self.at, false);
        ui.horizontal(|ui| {
            let text = match &self.listening {
                Some(l) if l.ready() => "หยุด",
                Some(_) => "กำลังเตรียมเสียง…",
                None => "ฟังเสียง",
            };
            let hint = format!("ฟัง {:.0} วินาทีจากจุดที่เลื่อนไว้ ด้วยเสียงและโปรไฟล์ที่เลือก", listen::SECS);
            listen = ui.add_enabled(self.job.is_none(), egui::Button::new(text)).on_hover_text(hint).clicked();
            ui.monospace(format!("{} / {}", minutes(self.at), minutes(self.total)));
            ui.spacing_mut().slider_width = (ui.available_width() - 10.0).max(100.0);
            ui.add(egui::Slider::new(&mut self.at, 0.0..=self.total).show_value(false));
        });
        if self.at != shown {
            self.listening = None; // moved by hand
        }
        ui.add_enabled_ui(self.job.is_none(), |ui| self.part_row(ui));
        if listen {
            self.listen(&ui.ctx().clone());
        }
    }

    /// Which part of the song to export.
    fn part_row(&mut self, ui: &mut egui::Ui) {
        let Some(clip) = &self.clip else { return };
        if self.total <= SHORTEST {
            return;
        }
        ui.horizontal_wrapped(|ui| {
            let Range { start: mut from, end: mut to } = self.part.clone().unwrap_or(0.0..self.total);
            let hint = "เลื่อนไปที่ท่อนที่ต้องการแล้วกด โปรแกรมขยับไปต้นหรือท้ายบรรทัดให้";
            if ui.button("เริ่มตรงนี้").on_hover_text(hint).clicked() {
                from = cut_near(clip, self.at, false).min(self.total - SHORTEST);
                if to < from + SHORTEST {
                    to = self.total;
                }
            }
            if ui.button("จบตรงนี้").on_hover_text(hint).clicked() {
                to = cut_near(clip, self.at, true).clamp(SHORTEST, self.total);
                if from > to - SHORTEST {
                    from = 0.0;
                }
            }
            ui.add(time_box(&mut from, 0.0..=to - SHORTEST));
            ui.label("ถึง");
            ui.add(time_box(&mut to, from + SHORTEST..=self.total));
            ui.weak(format!("{:.0} วินาที", to - from));
            let whole = ui.add_enabled(self.part.is_some(), egui::Button::new("ทั้งเพลง")).clicked();
            self.part = (!whole && (from > 0.0 || to < self.total)).then_some(from..to);
        });
    }

    /// How the video begins and ends.
    fn ends_panel(&mut self, ui: &mut egui::Ui) {
        if ui.checkbox(&mut self.fade, "เฟดเสียงเข้าและออก").changed() {
            library::set_setting(&self.db, "video_fade", if self.fade { "1" } else { "0" });
        }
        ui.horizontal_wrapped(|ui| {
            let hint = format!("โลโก้ ชื่อโปรแกรม และ ultrakaraoke.app ต่อท้ายอีก {:.0} วินาที", video::CREDIT);
            if ui.checkbox(&mut self.credit, "ปิดท้ายด้วยเครดิต Ultra Karaoke").on_hover_text(hint).changed() {
                library::set_setting(&self.db, "video_credit", if self.credit { "1" } else { "0" });
                self.card_at = Some(self.at);
            }
            let shown = self.card_at == Some(self.at);
            if self.credit && ui.add(egui::Button::new("ดูตัวอย่าง").selected(shown)).clicked() {
                self.card_at = (!shown).then_some(self.at);
            }
        });
    }

    /// Lying or upright.
    fn shape_panel(&mut self, ui: &mut egui::Ui) {
        let before = self.look.tall;
        ui.horizontal(|ui| {
            ui.radio_value(&mut self.look.tall, false, "แนวนอน 16:9");
            ui.radio_value(&mut self.look.tall, true, "แนวตั้ง 9:16");
        });
        let card = if self.credit { video::CREDIT } else { 0.0 };
        if self.look.tall && self.part.as_ref().map_or(self.total, |p| p.end - p.start) + card > 180.0 {
            ui.weak("YouTube Shorts ยาวได้ไม่เกิน 3 นาที เลือกช่วงของเพลงได้ใต้ภาพตัวอย่าง");
        }
        if self.look.tall != before {
            (self.background, self.still) = (None, None); // drawn in the other shape
            save_look(&self.db, &self.look);
        }
    }

    fn look_panel(&mut self, ui: &mut egui::Ui) {
        let before = self.look.clone();
        egui::Grid::new("look").num_columns(2).spacing([12.0, 8.0]).show(ui, |ui| {
            ui.label("ฟอนต์");
            let name = |f: &str| if f.is_empty() { "ค่าเริ่มต้น".to_string() } else { f.to_string() };
            egui::ComboBox::from_id_salt("font").width(220.0).selected_text(name(&self.look.style.family)).show_ui(ui, |ui| {
                ui.selectable_value(&mut self.look.style.family, String::new(), "ค่าเริ่มต้น");
                for f in &self.families {
                    ui.selectable_value(&mut self.look.style.family, f.clone(), f);
                }
            });
            ui.end_row();
            ui.label("ขนาด");
            ui.add(egui::Slider::new(&mut self.look.scale, 0.5..=2.0).custom_formatter(|v, _| format!("{:.0}%", v * 100.0)));
            ui.end_row();
            ui.label("บรรทัด");
            ui.horizontal(|ui| {
                ui.radio_value(&mut self.look.lines, 2, "2 บรรทัด");
                ui.radio_value(&mut self.look.lines, 1, "1 บรรทัด");
            });
            ui.end_row();
            ui.label("จัดวาง");
            ui.horizontal(|ui| {
                let two = self.look.lines == 2 && !self.look.tall;
                // one line alone is centered
                let align = if !two && self.look.align == 0 { 2 } else { self.look.align };
                for (i, name) in ["สลับข้าง", "ซ้าย", "กลาง", "ขวา"].into_iter().enumerate() {
                    if ui.add_enabled(two || i > 0, egui::Button::new(name).selected(align == i as u8)).clicked() {
                        self.look.align = i as u8;
                    }
                }
            });
            ui.end_row();
        });
        egui::Grid::new("colors").num_columns(3).spacing([24.0, 8.0]).show(ui, |ui| {
            ui.label("สี");
            ui.weak("ตัวอักษร");
            ui.weak("ขอบ");
            ui.end_row();
            let st = &mut self.look.style;
            for (label, fill, outline) in [("ก่อนร้อง", &mut st.fill, &mut st.outline), ("ร้องแล้ว", &mut st.sung_fill, &mut st.sung_outline)] {
                ui.label(label);
                ui.color_edit_button_srgb(fill);
                ui.color_edit_button_srgb(outline);
                ui.end_row();
            }
        });
        ui.horizontal(|ui| {
            if ui.button("ใช้ค่าจากตัวเล่น").clicked() {
                self.look = Look { tall: self.look.tall, ..player_look(&self.db) };
            }
            if ui.button("คืนค่าเดิม").clicked() {
                self.look = Look { tall: self.look.tall, ..Look::default() };
            }
        });
        if self.look != before {
            save_look(&self.db, &self.look);
        }
    }

    /// The main SoundFont, and the mixer with the song's profile.
    fn sound_of(&self, song: &Song) -> (String, EngineCfg) {
        let mut engine = self.prefs.engine.clone();
        engine.set_profile(self.profile_of(song));
        (main_soundfont(&self.db), engine)
    }

    /// Start or stop hearing the song from the moment shown.
    fn listen(&mut self, ctx: &egui::Context) {
        if let Some(l) = self.listening.take() {
            self.at = l.from;
            return;
        }
        let Some(song) = self.picked.clone() else { return };
        let (soundfont, engine) = self.sound_of(&song);
        let (files, vocals, from) = (self.files.clone(), self.vocals, self.at);
        let make = move |rate: u32| sample(&song, files.as_ref(), vocals, &soundfont, engine, from, rate);
        match Listening::start(&self.prefs.audio_device, from, self.heard_with(), ctx, make) {
            Ok(l) => self.listening = Some(l),
            Err(e) => self.status = (e, true),
        }
    }

    /// What the sound depends on.
    fn heard_with(&self) -> (bool, usize) {
        (self.vocals, self.picked.as_ref().map_or(0, |s| self.profile_of(s)))
    }

    /// The moment shown goes along with the sound.
    fn follow(&mut self, ctx: &egui::Context) {
        let with = self.heard_with();
        let Some(l) = &mut self.listening else { return };
        let from = l.from;
        match l.poll() {
            _ if l.with != with => self.listening = None,
            Ok(Some(at)) => {
                self.at = at.min(self.total);
                ctx.request_repaint_after(std::time::Duration::from_millis(33));
            }
            Ok(None) => (self.listening, self.at) = (None, from),
            Err(e) => (self.listening, self.status) = (None, (e, true)),
        }
    }

    fn start(&mut self, ctx: &egui::Context) {
        let Some(song) = self.picked.clone() else { return };
        // not the name of the whole song's video
        let kind = if self.look.tall { " (แนวตั้ง)" } else if self.part.is_some() { " (ตัดช่วง)" } else { "" };
        let name = format!("{} - {}{kind}.mp4", song.code, song.title).replace(['/', '\\', ':', '*', '?', '"', '<', '>', '|'], "_");
        let Some(out) = rfd::FileDialog::new().add_filter("MP4", &["mp4"]).set_file_name(name).save_file() else { return };
        let out = out.with_extension("mp4");
        if std::path::absolute(&out).ok() == std::path::absolute(&song.path).ok() {
            self.status = ("ห้ามส่งออกทับไฟล์ต้นฉบับ".into(), true);
            return;
        }
        self.prefs = Prefs::load(&self.db);
        self.listening = None;
        let (soundfont, engine) = self.sound_of(&song);
        let title = song.title.clone();
        let order = Order { song, vocals: self.vocals, back: self.back.clone(), soundfont, engine, look: self.look.clone(), cut: Cut { part: self.part.clone(), fade: self.fade, credit: self.credit }, files: self.files.clone(), out };
        let cancel = Arc::new(AtomicBool::new(false));
        let (tx, rx) = channel();
        self.job = Some(Job { title, label: "กำลังเริ่ม".into(), since: Instant::now(), done: 0.0, cancel: cancel.clone(), rx });
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let progress = |label: &str, done: f32| {
                // unwinding drops the running ffmpeg, which stops it
                if cancel.load(Ordering::Relaxed) {
                    std::panic::resume_unwind(Box::new(()));
                }
                let _ = tx.send(Msg::Progress(label.into(), done));
                ctx.request_repaint();
            };
            let done = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| export(order, &progress))).unwrap_or_else(|_| Err("ยกเลิกแล้ว".into()));
            let _ = tx.send(Msg::Done(done));
            ctx.request_repaint();
        });
    }

    fn poll(&mut self) {
        while let Some(msg) = self.job.as_ref().and_then(|j| j.rx.try_recv().ok()) {
            match msg {
                Msg::Progress(label, done) => {
                    if let Some(j) = &mut self.job {
                        if j.label != label {
                            j.since = Instant::now();
                        }
                        (j.label, j.done) = (label, done);
                    }
                }
                Msg::Done(result) => {
                    self.job = None;
                    self.status = match result {
                        Ok(out) => {
                            let message = format!("ส่งออกแล้ว: {}", out.display());
                            self.done = Some(out);
                            (message, false)
                        }
                        Err(e) => (e, true),
                    };
                }
            }
        }
    }

    fn profile_box(&mut self, ui: &mut egui::Ui, song: &Song) {
        let profiles = &self.prefs.engine.profiles;
        let usual = format!("ตามตัวเล่น ({})", profiles[self.usual_profile(song)].name);
        let known = self.profile.clone().filter(|name| profiles.iter().any(|p| p.name == *name));
        ui.horizontal(|ui| {
            ui.label("โปรไฟล์มิกเซอร์");
            egui::ComboBox::from_id_salt("profile").width(ui.available_width() - 8.0).selected_text(known.as_ref().unwrap_or(&usual).as_str()).show_ui(ui, |ui| {
                ui.selectable_value(&mut self.profile, None, &usual).on_hover_text("โปรไฟล์ที่ผูกกับเพลง หรือของแนวเพลงนี้");
                for p in &self.prefs.engine.profiles {
                    ui.selectable_value(&mut self.profile, Some(p.name.clone()), &p.name);
                }
            });
        });
    }

    fn options(&mut self, ui: &mut egui::Ui) {
        let Some(song) = self.picked.clone() else {
            ui.weak("ยังไม่ได้เลือกเพลง");
            return;
        };
        theme::section(ui, "รูปแบบ");
        self.shape_panel(ui);
        theme::section(ui, "เสียง");
        if !library::is_media(&song) {
            ui.radio_value(&mut self.vocals, false, "คาราโอเกะ (ปิดทำนองนำ)");
            ui.radio_value(&mut self.vocals, true, "มีทำนองนำ");
            self.profile_box(ui, &song);
        } else if library::vocal_track(&song.path).is_some() {
            ui.radio_value(&mut self.vocals, false, "คาราโอเกะ (ดนตรีอย่างเดียว)");
            ui.radio_value(&mut self.vocals, true, "มีเสียงร้อง");
        } else {
            ui.weak("ใช้เสียงในไฟล์ตามเดิม");
        }
        theme::section(ui, "เปิดและปิดท้าย");
        self.ends_panel(ui);
        theme::section(ui, "พื้นหลัง");
        video::choose(ui, &mut self.back, song.kind == "VIDEO", &mut self.scenes);
        theme::section(ui, "เนื้อร้อง");
        self.look_panel(ui);
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.poll();
        self.follow(&ui.ctx().clone());
        let idle = self.job.is_none();
        let side = egui::Frame::side_top_panel(ui.style()).inner_margin(egui::Margin::symmetric(8, 10));
        egui::Panel::bottom("status").show(ui, |ui| {
            let mut start = false;
            ui.horizontal(|ui| match &self.job {
                Some(job) => {
                    if ui.button("ยกเลิก").clicked() {
                        job.cancel.store(true, Ordering::Relaxed);
                    }
                    ui.add(egui::ProgressBar::new(job.done).text(progress_text(&job.title, &job.label, job.done, job.since.elapsed().as_secs_f32())));
                }
                None => {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        start = ui.add_enabled(self.clip.is_some(), egui::Button::new("ส่งออกวิดีโอ…").fill(theme::ACCENT)).clicked();
                        let [w, h] = self.look.size();
                        ui.weak(format!("MP4 {w}×{h} · คีย์ต้นฉบับ"));
                        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                            if let Some(dir) = self.done.as_ref().and_then(|p| p.parent())
                                && ui.button("เปิดโฟลเดอร์").clicked()
                            {
                                let opener = if cfg!(windows) { "explorer" } else { "xdg-open" };
                                let _ = std::process::Command::new(opener).arg(dir).spawn();
                            }
                            if self.status.1 {
                                ui.scope(|ui| theme::badge(ui, &plain(&self.status.0), theme::DANGER)).response.on_hover_text(&self.status.0);
                            } else {
                                ui.label(&self.status.0);
                            }
                        });
                    });
                }
            });
            if start {
                self.start(&ui.ctx().clone());
            }
        });
        egui::Panel::left("songs").default_size(340.0).frame(side).show(ui, |ui| {
            let mut changed = false;
            let mut layout = theme::layouter(egui::TextStyle::Body.resolve(ui.style()), false);
            let search = ui.add(egui::TextEdit::singleline(&mut self.query).hint_text("ค้นหา รหัส / ชื่อ / ศิลปิน").desired_width(f32::INFINITY).layouter(&mut layout));
            changed |= search.changed();
            // ready to type on opening
            if ui.ctx().memory(|m| m.focused().is_none()) && self.picked.is_none() {
                search.request_focus();
            }
            ui.horizontal_wrapped(|ui| {
                for mode in [Mode::All, Mode::Code, Mode::Title, Mode::Artist] {
                    if ui.add(egui::Button::new(mode.label()).selected(self.mode == mode)).clicked() {
                        self.mode = mode;
                        changed = true;
                    }
                }
            });
            if ui.button("เลือกไฟล์เอง…").on_hover_text("ไฟล์เพลง + .lyr + .cur").clicked() {
                self.pick_files();
            }
            if changed {
                self.songs = library::search(&self.db, &self.query, self.mode, LIMIT);
            }
            self.results(ui);
        });
        egui::Panel::right("options").default_size(360.0).frame(side).show(ui, |ui| {
            egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                ui.add_enabled_ui(idle, |ui| self.options(ui));
                ui.add_space(8.0);
                ui.weak("เพลงมีลิขสิทธิ์ เจ้าของสิทธิ์อาจบล็อกหรือเคลมคลิปบน YouTube ได้");
            });
        });
        egui::CentralPanel::default().frame(side).show(ui, |ui| self.preview(ui));
    }

    fn on_exit(&mut self, #[cfg(windows)] _gl: Option<&eframe::glow::Context>) {
        if let Some(j) = &self.job {
            j.cancel.store(true, Ordering::Relaxed);
        }
        page::close_all();
        let _ = std::fs::remove_dir_all(work_dir());
    }
}

pub fn run() -> eframe::Result {
    let viewport = egui::ViewportBuilder::default().with_title("Ultra Karaoke Video").with_app_id("ultra-karaoke-video").with_icon(eframe::icon_data::from_png_bytes(include_bytes!("../../assets/app-icon-video.png")).unwrap_or_default()).with_inner_size([1280.0, 800.0]).with_min_inner_size([1080.0, 640.0]);
    crate::theme::run_native(
        "Ultra Karaoke Video",
        viewport,
        |cc| {
            let data = library::data_dir();
            let _ = std::fs::create_dir_all(&data);
            let db = library::open(&data.join("library.db"))?;
            Ok(Box::new(App::new(cc, db)))
        },
    )
}

#[cfg(test)]
mod tests {
    use super::{Clip, Cue, clock, cut_near, duration, parse_clock};

    #[test]
    fn cuts_between_lines() {
        let line = |a: f64, b: f64| Cue { text: "x".into(), times: vec![a, b] };
        let clip = Clip { title: String::new(), artist: String::new(), beat: 0.5, cues: vec![line(10.0, 13.0), line(13.5, 16.0), line(20.0, 22.0)] };
        assert_eq!([12.0, 14.0, 21.0, 18.0].map(|at| cut_near(&clip, at, false)), [9.0, 13.0, 19.0, 18.0]);
        assert_eq!([12.0, 14.0, 21.0, 18.0].map(|at| cut_near(&clip, at, true)), [13.5, 17.0, 23.0, 18.0]);
        assert_eq!((clock(62.46).as_str(), clock(59.97).as_str()), ("1:02.5", "1:00.0"));
        assert_eq!((parse_clock("1:02.5"), parse_clock(" 62.5"), parse_clock("x")), (Some(62.5), Some(62.5), None));
    }

    #[test]
    fn length_from_ffmpeg() {
        let log = |d: &str| format!("Input #0, mp3, from 'a.mp3':\n  Metadata:\n    title : x\n  Duration: {d}, start: 0.025, bitrate: 128 kb/s\nAt least one output file must be specified");
        assert_eq!(duration(&log("01:03:25.50")), Some(3805.5));
        assert_eq!(duration(&log("N/A")), None);
        assert_eq!(duration("a.mp3: No such file or directory"), None);
    }

    #[test]
    fn says_what_is_wrong() {
        let missing = std::fs::read("/none/ก.SF2").unwrap_err();
        let text = super::plain(&format!("/none/ก.SF2: {missing}"));
        assert!(text.starts_with("หาไฟล์ไม่เจอ: ก.SF2  เลือกใหม่"), "{text}");
        assert_eq!(super::plain(&format!("เรียก ffmpeg ไม่ได้ (ติดตั้ง ffmpeg ก่อน): {missing}")), "เรียก ffmpeg ไม่ได้ (ติดตั้ง ffmpeg ก่อน)");
        assert_eq!(super::plain("ยกเลิกแล้ว"), "ยกเลิกแล้ว");
    }

    #[test]
    fn tells_how_long() {
        assert_eq!(super::progress_text("คู่กรรม", "กำลังสร้างวิดีโอ", 0.4, 60.0), "คู่กรรม · กำลังสร้างวิดีโอ 40% · เหลือประมาณ 2 นาที");
        assert_eq!(super::progress_text("ก", "ข", 0.9, 60.0), "ก · ข 90% · เหลือประมาณ 10 วินาที");
        assert_eq!(super::progress_text("ก", "ข", 0.0, 1.0), "ก · ข 0%");
    }
}
