//! The window: pick a song, remove vocals, type lyrics, time them, save for Ultra Karaoke.

use crate::lyrics::{self, Renderer, Style};
use crate::library;
use crate::media::Media;
use crate::models::{self, Progress};
use crate::workfile::{self, Work};
use crate::project::{self, Info, Kind, Word};
use crate::{align, audio, data_dir, separate, theme, video, words};
use egui::{Align2, Color32, CornerRadius, FontId, Key, Pos2, Rect, Sense, Stroke, TextureHandle, TextureOptions, Vec2};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::Instant;

/// What a finished job does to the app.
type Apply = Box<dyn FnOnce(&mut App) + Send>;

enum Msg {
    Progress(String, f32),
    Done(Result<Apply, String>),
}

struct Job {
    label: String,
    done: f32,
    /// When this step (label) began, for the time left.
    since: Instant,
    /// `None` for jobs that must not be interrupted.
    cancel: Option<Arc<AtomicBool>>,
}

/// What saving writes; differs from the last saved or loaded one while there is work to lose.
type Doc = (String, Vec<Word>, [String; 4], bool);

#[derive(Clone, Copy, PartialEq)]
enum Track {
    Original,
    Vocals,
    Instrumental,
}

/// What waits for a yes. Asked inside the window: native message boxes need zenity on Linux.
enum Ask {
    Open(PathBuf),
    Close,
    Align,
    /// Overwrite files of an export.
    Save(Dest),
    /// A model has to be fetched before this can run.
    Download(fn(&mut App)),
}

const BROWSE_LIMIT: usize = 200;

/// Where an export goes.
#[derive(Clone)]
enum Dest {
    /// The player's folder layout under the root, and into its library.
    Library,
    /// Song, `.lyr` and `.cur` side by side in a folder.
    Files(PathBuf),
}

/// Shift+click marks everything from `sel` to `i`, Ctrl+click adds or removes `i`.
fn mark(marked: &mut BTreeSet<usize>, sel: usize, i: usize, shift: bool) {
    if shift {
        marked.clear();
        marked.extend(sel.min(i)..=sel.max(i));
        return;
    }
    // the word already selected is part of what Ctrl+click builds on
    if marked.is_empty() {
        marked.insert(sel);
    }
    if !marked.remove(&i) {
        marked.insert(i);
    }
}

struct Export {
    vocals: bool,
    /// Picture behind the lyrics instead of the plain color (or the song's own video).
    image: Option<PathBuf>,
}

/// The "open from the library" window.
struct Browse {
    db: rusqlite::Connection,
    query: String,
    found: Vec<library::Song>,
}

struct App {
    ctx: egui::Context,
    browse: Option<Browse>,
    /// The word selected when playback was paused: the timeline stays there until another is picked.
    rest: Option<usize>,
    /// Words picked together (Shift / Ctrl+click), to clear their timing.
    marked: BTreeSet<usize>,
    /// The file that was opened (`input` is what was unpacked from it, for an EMK).
    source: PathBuf,
    /// The `.ukproj` this work is saved in.
    project_file: Option<PathBuf>,
    input: Option<(PathBuf, Kind)>,
    midi: Option<project::Midi>,
    channel: usize,
    code: String,
    info: Info,
    root: String,
    soundfont: String,
    model: separate::Model,
    /// Take the backing vocals out too, not only the lead.
    cut_chorus: bool,
    /// The download question was just answered with yes.
    agreed: bool,
    /// Instrumental and vocal files of the current song.
    stems: Option<(PathBuf, PathBuf)>,
    /// The stems came from this session's separation (or a `Vocal` folder) and are to be saved.
    separated: bool,
    /// A MIDI song rendered to audio for playback.
    rendered: Option<PathBuf>,
    text: String,
    lines: Vec<String>,
    words: Vec<Word>,
    sel: usize,
    /// The intro, ahead of the first word, is selected: nothing is highlighted until the first tap.
    intro: bool,
    /// Tapped word still being sung: it lasts until the next tap, or until tapping stops.
    held: Option<usize>,
    scroll_to_sel: bool,
    tap: bool,
    track: Track,
    player: Option<Media>,
    speed: f64,
    /// Word being dragged in the timeline (and whether by its end) with the frozen view start.
    drag: Option<(usize, bool, f64)>,
    /// Seconds of song visible in the timeline.
    window: f64,
    hide_lyrics: bool,
    /// Text and words before each change, newest last.
    undo: Vec<(String, Vec<Word>)>,
    saved: Doc,
    /// Word last scrolled to during playback.
    sung: usize,
    /// A MIDI song rendered with only one channel's notes.
    solo: Option<(usize, PathBuf)>,
    job: Option<Job>,
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
    status: (String, bool),
    /// Question on screen: what a yes does, its title and detail.
    ask: Option<(Ask, &'static str, String)>,
    closing: bool,
    /// Choices on screen for the video export.
    export: Option<Export>,
    renderer: Renderer,
    preview: Option<(String, TextureHandle, TextureHandle, Vec<f32>, Vec2)>,
}

fn config_path() -> PathBuf {
    data_dir().join("utils.txt")
}

fn temp_dir() -> PathBuf {
    std::env::temp_dir().join(format!("ultra-karaoke-utils-{}", std::process::id()))
}

fn clock(secs: f64) -> String {
    let s = secs.max(0.0) as u64;
    format!("{}:{:02}", s / 60, s % 60)
}

/// The song with every other channel's notes muted.
fn solo(midi: &[u8], channel: usize) -> Result<Vec<u8>, String> {
    let mut smf = midly::Smf::parse(midi).map_err(|e| format!("MIDI: {e}"))?;
    for event in smf.tracks.iter_mut().flatten() {
        if let midly::TrackEventKind::Midi { channel: c, message: midly::MidiMessage::NoteOn { vel, .. } } = &mut event.kind
            && c.as_int() as usize != channel
        {
            *vel = 0.into();
        }
    }
    let mut out = Vec::new();
    smf.write_std(&mut out).map_err(|e| e.to_string())?;
    Ok(out)
}

fn render_midi(midi: &Path, soundfont: &str, only: Option<usize>, progress: Progress) -> Result<PathBuf, String> {
    use rustysynth::{MidiFile, MidiFileSequencer, SoundFont, Synthesizer, SynthesizerSettings};
    use std::sync::Arc;
    progress("กำลังสร้างเสียงจาก MIDI", 0.0);
    let open = |p: &Path| std::fs::File::open(p).map_err(|e| format!("{}: {e}", p.display()));
    let font = Arc::new(SoundFont::new(&mut std::io::BufReader::new(open(Path::new(soundfont))?)).map_err(|e| format!("SoundFont: {e}"))?);
    let mut bytes = std::fs::read(midi).map_err(|e| format!("{}: {e}", midi.display()))?;
    if let Some(channel) = only {
        bytes = solo(&bytes, channel)?;
    }
    let file = Arc::new(MidiFile::new(&mut bytes.as_slice()).map_err(|e| format!("MIDI: {e}"))?);
    let synth = Synthesizer::new(&font, &SynthesizerSettings::new(44100)).map_err(|e| e.to_string())?;
    let mut seq = MidiFileSequencer::new(synth);
    seq.play(&file, false);
    let n = ((file.get_length() + 2.0) * 44100.0) as usize;
    let (mut l, mut r) = (vec![0.0; n], vec![0.0; n]);
    seq.render(&mut l, &mut r);
    std::fs::create_dir_all(temp_dir()).map_err(|e| e.to_string())?;
    let path = temp_dir().join(only.map_or("midi.wav".into(), |c| format!("solo{c}.wav")));
    audio::encode(&separate::interleave(&[l, r]), &path)?;
    Ok(path)
}

impl App {
    fn new(cc: &eframe::CreationContext) -> Self {
        theme::apply(&cc.egui_ctx);
        let renderer = Renderer::new();
        crate::lyrics::ui_font(&cc.egui_ctx);
        let config = std::fs::read_to_string(config_path()).unwrap_or_default();
        let get = |k: &str| config.lines().find_map(|l| l.strip_prefix(k)?.strip_prefix('=')).map(str::to_string);
        let (tx, rx) = channel();
        App {
            ctx: cc.egui_ctx.clone(),
            browse: None,
            rest: None,
            marked: BTreeSet::new(),
            source: PathBuf::new(),
            project_file: None,
            input: None,
            midi: None,
            channel: 8,
            code: String::new(),
            info: Info { title: String::new(), artist: String::new(), key: String::new() },
            root: get("root").unwrap_or_else(|| data_dir().to_string_lossy().into_owned()),
            soundfont: get("soundfont").unwrap_or_default(),
            model: separate::Model::Fast,
            cut_chorus: true,
            agreed: false,
            stems: None,
            separated: false,
            rendered: None,
            text: String::new(),
            lines: Vec::new(),
            words: Vec::new(),
            sel: 0,
            intro: false,
            held: None,
            scroll_to_sel: false,
            tap: false,
            track: Track::Original,
            player: None,
            speed: 1.0,
            drag: None,
            window: 8.0,
            hide_lyrics: false,
            undo: Vec::new(),
            saved: Doc::default(),
            sung: 0,
            solo: None,
            job: None,
            tx,
            rx,
            status: ("เลือกไฟล์เพลงเพื่อเริ่ม".into(), false),
            ask: None,
            closing: false,
            export: None,
            renderer,
            preview: None,
        }
    }

    fn say(&mut self, msg: impl Into<String>) {
        self.status = (msg.into(), false);
    }

    fn fail(&mut self, msg: impl Into<String>) {
        self.status = (msg.into(), true);
    }

    fn save_config(&self) {
        let _ = std::fs::create_dir_all(data_dir());
        let _ = std::fs::write(config_path(), format!("root={}\nsoundfont={}\n", self.root, self.soundfont));
    }

    fn doc(&self) -> Doc {
        let info = [self.code.clone(), self.info.title.clone(), self.info.artist.clone(), self.info.key.clone()];
        (self.text.clone(), self.words.clone(), info, self.separated)
    }

    fn dirty(&self) -> bool {
        self.input.is_some() && self.doc() != self.saved
    }

    /// Keep the current text and timing so the next change can be undone.
    fn remember(&mut self) {
        if self.undo.last().is_some_and(|u| u.0 == self.text && u.1 == self.words) {
            return;
        }
        self.undo.push((self.text.clone(), self.words.clone()));
        if self.undo.len() > 100 {
            self.undo.remove(0);
        }
    }

    fn undo(&mut self) {
        let Some((text, words)) = self.undo.pop() else { return };
        self.held = None;
        self.marked.clear();
        self.lines = project::words_of(&text).0;
        (self.text, self.words) = (text, words);
        self.sel = self.sel.min(self.words.len().saturating_sub(1));
        self.scroll_to_sel = true;
        self.say("เลิกทำแล้ว");
    }

    fn cancel(&mut self) {
        if let Some(flag) = self.job.take().and_then(|j| j.cancel) {
            flag.store(true, Ordering::Relaxed);
        }
        // whatever the abandoned job still sends goes nowhere
        (self.tx, self.rx) = channel();
        self.say("ยกเลิกแล้ว");
    }

    /// Run `f` off the UI thread; what it returns is applied to the app. One job at a time.
    fn spawn(&mut self, cancellable: bool, f: impl FnOnce(Progress) -> Result<Apply, String> + Send + 'static) {
        let flag = Arc::new(AtomicBool::new(false));
        self.job = Some(Job { label: "กำลังเริ่ม".into(), done: 0.0, since: Instant::now(), cancel: cancellable.then(|| flag.clone()) });
        let (tx, ctx) = (self.tx.clone(), self.ctx.clone());
        std::thread::spawn(move || {
            let progress = |label: &str, done: f32| {
                // a cancelled job stops at its next step; resume_unwind skips the panic message
                if flag.load(Ordering::Relaxed) {
                    std::panic::resume_unwind(Box::new(()));
                }
                let _ = tx.send(Msg::Progress(label.into(), done));
                ctx.request_repaint();
            };
            let done = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(&progress))).unwrap_or_else(|_| Err("งานล้มเหลว (ดูรายละเอียดใน terminal)".into()));
            let _ = tx.send(Msg::Done(done));
            ctx.request_repaint();
        });
    }

    fn open(&mut self, path: PathBuf) {
        if self.dirty() {
            self.ask = Some((Ask::Open(path), "ทิ้งงานที่ยังไม่บันทึก?", "เพลงที่เปิดอยู่ยังไม่ได้บันทึก เปิดไฟล์ใหม่แล้วงานจะหาย".into()));
            return;
        }
        self.load(path);
    }

    fn load(&mut self, path: PathBuf) {
        if !workfile::is(&path) {
            return self.load_song(path, None);
        }
        match workfile::read(&path) {
            Ok(work) => self.load_song(work.source.clone(), Some((path, work))),
            Err(e) => self.fail(e),
        }
    }

    fn load_song(&mut self, path: PathBuf, saved_work: Option<(PathBuf, Work)>) {
        let Some(kind) = Kind::of(&path) else { return self.fail("ชนิดไฟล์นี้ยังไม่รองรับ") };
        // an EMK is a MIDI song, its lyrics and timing in one file: unpacked, the rest is the same as NCN
        let emk = if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("emk")) {
            match std::fs::read(&path).map_err(|e| e.to_string()).and_then(|b| crate::emk::decode(&b)) {
                Ok(e) if !matches!(e.info("TYPE"), "" | "MIDI") => return self.fail(format!("EMK ชนิด {} ยังไม่รองรับ (เฉพาะ MIDI)", e.info("TYPE"))),
                Ok(e) => Some(e),
                Err(e) => return self.fail(e),
            }
        } else {
            None
        };
        let midi = match kind {
            Kind::Midi => match emk.as_ref().map_or_else(|| std::fs::read(&path).map_err(|e| e.to_string()), |e| Ok(e.midi.clone())).and_then(|b| project::Midi::parse(&b)) {
                Ok(m) => Some(m),
                Err(e) => return self.fail(e),
            },
            _ => None,
        };
        let _ = std::fs::remove_dir_all(temp_dir());
        let stem = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        self.held = None;
        (self.player, self.midi, self.rendered, self.stems, self.separated) = (None, midi, None, None, false);
        (self.text, self.tap, self.track, self.sel, self.intro) = (String::new(), false, Track::Original, 0, false);
        self.lines.clear();
        self.words.clear();
        self.marked.clear();
        self.undo.clear();
        self.solo = None;
        self.code = stem.clone();
        self.info = Info { title: stem.clone(), artist: String::new(), key: String::new() };
        let opened = path.clone();
        let path = match &emk {
            Some(e) => {
                if !e.info("TITLE").is_empty() {
                    self.info = Info { title: e.info("TITLE").into(), artist: e.info("ARTIST").into(), key: e.info("KEY").into() };
                }
                if let Ok(ch @ 1..=16) = e.info("VOCAL_CHANNEL").parse::<usize>() {
                    self.channel = ch - 1;
                }
                let mid = temp_dir().join(format!("{stem}.mid"));
                let written = std::fs::create_dir_all(temp_dir())
                    .and_then(|()| std::fs::write(&mid, &e.midi))
                    .and_then(|()| std::fs::write(mid.with_extension("lyr"), &e.lyric))
                    .and_then(|()| std::fs::write(mid.with_extension("cur"), &e.cursor));
                if let Err(e) = written {
                    return self.fail(e.to_string());
                }
                mid
            }
            None => path,
        };
        if kind != Kind::Midi {
            let (title, artist) = crate::media::tags(&path);
            if !title.is_empty() {
                self.info.title = title;
            }
            self.info.artist = artist;
        }
        // a library song keeps its names and is saved back into its own library
        if let Some(song) = library::open(&data_dir().join("library.db")).ok().and_then(|db| library::find(&db, &opened)) {
            self.info = Info { title: song.title, artist: song.artist, key: song.key };
            if let Some(root) = library::root_of(&opened) {
                self.root = root.to_string_lossy().into_owned();
            }
        }
        if let Some(v) = project::companion(&path, "Vocal", &crate::media::AUDIO_EXTS) {
            self.stems = Some((path.clone(), v));
        }
        let beside = |folder: &str, ext: &str| {
            project::companion(&path, folder, &[ext]).or_else(|| Some(path.with_extension(ext)).filter(|p| p.is_file()))
        };
        let existing = beside("Lyrics", "lyr").zip(beside("Cursor", "cur"));
        self.input = Some((path.clone(), kind));
        self.say(format!("เปิด {}", opened.display()));
        self.saved = self.doc();
        if kind != Kind::Midi {
            self.load_player(false);
        }
        (self.source, self.project_file) = (opened, None);
        if let Some((file, work)) = saved_work {
            return self.restore(file, work);
        }
        if let Some((lyr, cur)) = existing {
            let midi_path = (kind == Kind::Midi).then_some(path);
            self.spawn(true, move |progress| {
                let read = |p: &Path| std::fs::read(p).map_err(|e| format!("{}: {e}", p.display()));
                let midi = midi_path.map(|p| project::Midi::parse(&read(&p)?)).transpose()?;
                let mut splitter = words::Splitter::new(progress)?;
                let (info, text, words) = project::decode(&read(&lyr)?, &read(&cur)?, midi.as_ref(), |t| splitter.split(t))?;
                Ok(Box::new(move |app: &mut App| {
                    (app.info, app.text, app.words) = (info, text, words);
                    app.lines = project::words_of(&app.text).0;
                    app.undo.clear();
                    app.saved = app.doc();
                    app.say("โหลดเนื้อเพลงและจังหวะเดิมแล้ว");
                }))
            });
        }
    }

    /// Put a project's work back on its freshly opened song.
    fn restore(&mut self, file: PathBuf, work: Work) {
        if work.separated {
            let from = workfile::tracks(&file);
            let to = (temp_dir().join("instrumental.mp3"), temp_dir().join("vocals.mp3"));
            let copied = std::fs::create_dir_all(temp_dir()).and_then(|()| std::fs::copy(&from.0, &to.0)).and_then(|_| std::fs::copy(&from.1, &to.1));
            match copied {
                Ok(_) => (self.stems, self.separated) = (Some(to), true),
                Err(e) => return self.fail(format!("ไม่พบแทร็กที่แยกไว้ของโปรเจกต์: {e}")),
            }
        }
        (self.root, self.code, self.channel) = (work.root, work.code, work.channel.min(15));
        self.info = Info { title: work.title, artist: work.artist, key: work.key };
        let (lines, mut words) = project::words_of(&work.text);
        for (w, (start, end)) in words.iter_mut().zip(work.times) {
            (w.start, w.end) = (start, end);
        }
        (self.text, self.lines, self.words) = (work.text, lines, words);
        self.say(format!("เปิดโปรเจกต์ {}", file.display()));
        self.project_file = Some(file);
        self.saved = self.doc();
        if self.separated {
            self.load_player(false);
        }
    }

    /// Ctrl+S: write the work, finished or not, into its project file (asked for the first time).
    fn save_project(&mut self) {
        if self.input.is_none() || self.job.is_some() {
            return;
        }
        let file = match &self.project_file {
            Some(f) => f.clone(),
            None => {
                let dir = data_dir().join("projects");
                let _ = std::fs::create_dir_all(&dir);
                let name = format!("{}.{}", self.code, workfile::EXT);
                let Some(f) = rfd::FileDialog::new().set_directory(&dir).set_file_name(name).add_filter("โปรเจกต์", &[workfile::EXT]).save_file() else { return };
                if workfile::is(&f) { f } else { f.with_added_extension(workfile::EXT) }
            }
        };
        let work = Work {
            source: self.source.clone(),
            root: self.root.clone(),
            code: self.code.clone(),
            title: self.info.title.clone(),
            artist: self.info.artist.clone(),
            key: self.info.key.clone(),
            text: self.text.clone(),
            times: self.words.iter().map(|w| (w.start, w.end)).collect(),
            channel: self.channel,
            separated: self.separated,
        };
        match workfile::write(&file, &work, self.stems.as_ref().filter(|_| self.separated)) {
            Ok(()) => {
                self.say(format!("บันทึกโปรเจกต์แล้ว: {}", file.display()));
                self.project_file = Some(file);
                self.saved = self.doc();
            }
            Err(e) => self.fail(e),
        }
    }

    /// The audio behind the chosen track, or `None` while it still has to be made.
    fn track_path(&self) -> Option<PathBuf> {
        let (input, kind) = self.input.as_ref()?;
        match (self.track, &self.stems) {
            (Track::Vocals, None) if *kind == Kind::Midi => self.solo.as_ref().filter(|s| s.0 == self.channel).map(|s| s.1.clone()),
            (Track::Vocals, Some(s)) => Some(s.1.clone()),
            (Track::Instrumental, Some(s)) => Some(s.0.clone()),
            _ if *kind == Kind::Midi => self.rendered.clone(),
            _ => Some(input.clone()),
        }
    }

    fn now(&self) -> f64 {
        self.player.as_ref().map_or(0.0, Media::elapsed)
    }

    fn playing(&mut self) -> bool {
        self.player.as_mut().is_some_and(|p| p.playing() && !p.done())
    }

    /// Open the player on the chosen track, keeping the position; renders MIDI first.
    fn load_player(&mut self, play: bool) {
        let Some(path) = self.track_path() else {
            if let Some((midi, Kind::Midi)) = self.input.clone() {
                if self.soundfont.is_empty() {
                    return self.fail("เลือก SoundFont (.sf2) ก่อน เพื่อเล่นไฟล์ MIDI");
                }
                let font = self.soundfont.clone();
                let only = (self.track == Track::Vocals).then_some(self.channel);
                self.spawn(true, move |progress| {
                    let wav = render_midi(&midi, &font, only, progress)?;
                    Ok(Box::new(move |app: &mut App| {
                        match only {
                            Some(c) => app.solo = Some((c, wav)),
                            None => app.rendered = Some(wav),
                        }
                        app.load_player(play);
                    }))
                });
            }
            return;
        };
        let at = self.now();
        // a saved song keeps only the music in `Song`: the original sound is that plus its `Vocal` track
        let vocal = self.stems.as_ref().filter(|_| self.track == Track::Original && !self.separated).map(|s| s.1.to_string_lossy().into_owned());
        match Media::open(&path.to_string_lossy(), vocal.as_deref().map(|v| (v, 100)), 1.0) {
            Ok(mut m) => {
                m.set_speed(self.speed);
                m.set_playing(play);
                self.player = Some(m);
                if at > 0.0 {
                    self.seek(at);
                }
            }
            Err(e) => self.fail(e),
        }
    }

    fn seek(&mut self, secs: f64) {
        self.held = None;
        let Some(p) = &mut self.player else { return };
        let secs = secs.max(0.0);
        // mpv drops a seek sent while a file is still starting: repeat until it takes (0.5 s at most)
        for _ in 0..50 {
            p.seek((secs * crate::media::PPQ as f64 * 2.0) as u32);
            if (p.elapsed() - secs).abs() < 0.5 || (p.duration() > 0.0 && secs >= p.duration()) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }

    /// Put the selected word's start (or end) at `secs`.
    fn place(&mut self, secs: f64, end: bool) {
        let i = self.sel;
        let Some(timed) = self.words.get(i).map(|w| w.start >= 0.0) else { return };
        if end && !timed {
            return self.fail("คำนี้ยังไม่มีจุดเริ่ม กด Ctrl+คลิกซ้ายวางจุดเริ่มก่อน");
        }
        self.remember();
        self.marked.clear();
        if end {
            project::set_end(&mut self.words, i, secs);
        } else if timed {
            project::set_start(&mut self.words, i, secs);
        } else {
            project::tap(&mut self.words, i, secs, false); // an untimed word gets a length too
        }
        self.intro = false;
    }

    /// Space / ⏸: stop where the song is, not back at the word selected before playing.
    fn pause(&mut self) {
        let now = self.now();
        self.toggle();
        // while recording the selection is the next word to time
        if !self.tap
            && let Some(i) = self.words.iter().rposition(|w| w.start >= 0.0 && w.start <= now)
        {
            (self.sel, self.intro, self.scroll_to_sel) = (i, false, true);
        }
        self.rest = Some(self.sel);
    }

    /// Space while recording: time the next word at this point, leaving recorded ones as they are.
    fn tap_now(&mut self) {
        let (now, n) = (self.now(), self.words.len());
        if let Some(i) = project::next_tap(&self.words, now) {
            self.remember();
            let held = i > 0 && self.held == Some(i - 1);
            project::tap(&mut self.words, i, now, held);
            (self.held, self.scroll_to_sel) = (Some(i), true);
            self.sel = (i + 1).min(n - 1);
            if self.words.iter().all(|w| w.start >= 0.0) {
                self.say("คำสุดท้ายแล้ว กด Space อีกครั้งเมื่อร้องจบ");
            }
            return;
        }
        // one more tap ends the word still being sung
        let ended = self.held.is_some();
        self.release();
        if self.words.iter().all(|w| w.start >= 0.0) {
            self.tap = false;
            self.say("เคาะครบทุกคำแล้ว");
        } else if !ended {
            self.say("ช่วงนี้บันทึกจังหวะแล้ว เล่นต่อถึงช่วงที่ยังว่างแล้วกด Space (ล้างจังหวะก่อนถ้าจะบันทึกใหม่)");
        }
    }

    fn toggle(&mut self) {
        if self.player.is_none() {
            return self.load_player(true);
        }
        let playing = self.playing();
        if !playing && self.player.as_mut().is_some_and(|p| p.done()) {
            self.seek(0.0);
        }
        if let Some(p) = &self.player {
            p.set_playing(!playing);
        }
    }

    /// The word to paint as highlighted: the one being sung while playing (never the one still
    /// waiting for its tap), the selected one while stopped.
    fn current(&mut self) -> Option<usize> {
        if !self.playing() {
            return (!self.intro).then_some(self.sel);
        }
        let now = self.now();
        self.held.or_else(|| self.words.iter().rposition(|w| w.start >= 0.0 && w.start <= now))
    }

    /// Tapping stopped (paused, left the mode, song over): the held word ends here.
    fn release(&mut self) {
        let Some(i) = self.held.take() else { return };
        let now = self.now();
        let next = self.words.get(i + 1).map(|w| w.start).filter(|&s| s >= 0.0).unwrap_or(f64::MAX);
        if let Some(w) = self.words.get_mut(i).filter(|w| now > w.start) {
            w.end = now.min(next.max(w.start));
        }
    }

    fn set_text(&mut self, text: String) {
        self.held = None;
        self.marked.clear();
        let (lines, mut new) = project::words_of(&text);
        project::carry_times(&self.words, &mut new);
        (self.text, self.lines, self.words) = (text, lines, new);
        self.sel = self.sel.min(self.words.len().saturating_sub(1));
    }

    /// True when the models are here or the user agreed to fetch them; else asks, then runs `then`.
    fn may_download(&mut self, files: &[&models::File], then: fn(&mut App)) -> bool {
        let missing: Vec<_> = files.iter().filter(|f| !models::ready(f)).collect();
        if std::mem::take(&mut self.agreed) || missing.is_empty() {
            return true;
        }
        let list: String = missing.iter().map(|f| format!("{} ({} MB)\n", f.name, models::mb(f))).collect();
        self.ask = Some((Ask::Download(then), "ดาวน์โหลดโมเดลก่อน?", format!("ครั้งแรกต้องโหลดจากอินเทอร์เน็ต:\n{list}เก็บไว้ใน {} ครั้งต่อไปไม่ต้องโหลดอีก", models::dir().display())));
        false
    }

    fn separate(&mut self) {
        let Some((input, _)) = self.input.clone() else { return };
        let model = self.model;
        let file = match model {
            separate::Model::Fast => &models::MDX,
            separate::Model::Best => &models::MELBAND,
        };
        let cut_chorus = self.cut_chorus;
        let files: &[&models::File] = if cut_chorus { &[file] } else { &[file, &models::KARA] };
        if !self.may_download(files, App::separate) {
            return;
        }
        self.player = None; // its file may be replaced
        self.track = Track::Original;
        self.spawn(true, move |progress| {
            progress("กำลังอ่านไฟล์เสียง", 0.0);
            let mix = separate::planar(&audio::decode(&input, 44100, 2)?);
            let (inst, vocals) = separate::separate(model, &mix, cut_chorus, progress)?;
            std::fs::create_dir_all(temp_dir()).map_err(|e| e.to_string())?;
            let out = (temp_dir().join("instrumental.mp3"), temp_dir().join("vocals.mp3"));
            progress("กำลังบันทึกเสียง", 1.0);
            audio::encode(&separate::interleave(&inst), &out.0)?;
            audio::encode(&separate::interleave(&vocals), &out.1)?;
            Ok(Box::new(move |app: &mut App| {
                (app.stems, app.separated) = (Some(out), true);
                app.load_player(false);
                app.say("แยกเสียงร้องเสร็จแล้ว ลองฟังได้ที่ \"ฟังเสียง\"");
            }))
        });
    }

    fn split_words(&mut self) {
        if !self.may_download(&[&models::DEEPCUT], App::split_words) {
            return;
        }
        let text = self.text.clone();
        let kept = text.lines().filter(|l| l.contains('|')).count();
        self.spawn(true, move |progress| {
            let split = words::Splitter::new(progress)?.split(&text)?;
            Ok(Box::new(move |app: &mut App| {
                app.remember();
                app.set_text(split);
                let note = if kept > 0 { format!(" · ข้าม {kept} บรรทัดที่มี | อยู่แล้ว (ลบ | ออกถ้าจะตัดใหม่)") } else { String::new() };
                app.say(format!("ตัดคำแล้ว {} คำ แก้เครื่องหมาย | ได้ตามต้องการ{note}", app.words.len()));
            }))
        });
    }

    fn auto_align(&mut self, replace: bool) {
        if self.words.is_empty() {
            return self.fail("ใส่เนื้อเพลงก่อน");
        }
        let Some((input, kind)) = self.input.clone() else { return self.fail("เลือกไฟล์เพลงก่อน") };
        if !replace && self.words.iter().any(|w| w.start >= 0.0) {
            self.ask = Some((Ask::Align, "ปาดเนื้อใหม่?", "จังหวะที่มีอยู่ รวมที่แก้มือแล้ว จะถูกแทนที่ (กดเลิกทำเพื่อย้อนได้)".into()));
            return;
        }
        if kind == Kind::Midi {
            self.remember();
            let res = self.midi.as_ref().expect("MIDI input is parsed").align_to_melody(self.channel, &mut self.words);
            return match res {
                Ok(()) => self.say(format!("จัดคำตามโน้ตทำนองช่อง {} แล้ว ฟังแล้วเคาะแก้ได้", self.channel + 1)),
                Err(e) => self.fail(e),
            };
        }
        if !self.may_download(&[&models::DEEPCUT, &models::OMNI, &models::OMNI_TOKENS], |app| app.auto_align(true)) {
            return;
        }
        let (source, with_vocals) = match &self.stems {
            Some(s) => (s.1.clone(), true),
            None => (input, false),
        };
        // unbroken lines still get timed: split them first
        let text = self.text.clone();
        self.spawn(true, move |progress| {
            let text = words::Splitter::new(progress)?.split(&text)?;
            let names: Vec<String> = project::words_of(&text).1.into_iter().map(|w| w.text).collect();
            let spans = align::align(&audio::decode(&source, 16000, 1)?, &names, progress)?;
            Ok(Box::new(move |app: &mut App| {
                app.remember();
                app.set_text(text);
                for (w, (a, b)) in app.words.iter_mut().zip(spans) {
                    (w.start, w.end) = (a, b);
                }
                (app.sel, app.intro) = (0, false);
                app.say(if with_vocals { "ปาดเนื้ออัตโนมัติเสร็จ ฟังแล้วแก้คำที่เพี้ยนได้" } else { "ปาดเนื้อเสร็จ (ใช้เสียงต้นฉบับ แยกเสียงร้องก่อนจะแม่นกว่า)" });
            }))
        });
    }

    /// Write the song into `root` in the layout Ultra Karaoke reads.
    fn export_song(&mut self, dest: Dest, overwrite: bool) {
        let Some((input, kind)) = self.input.clone() else { return self.fail("เลือกไฟล์เพลงก่อน") };
        if !project::valid_code(&self.code) {
            return self.fail("รหัสเพลงใช้เป็นชื่อไฟล์ไม่ได้");
        }
        let (lyr, cur) = match project::encode(&self.info, &self.lines, &self.words, self.midi.as_ref()) {
            Ok(v) => v,
            Err(e) => return self.fail(e),
        };
        let root = PathBuf::from(self.root.trim());
        let ext = input.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
        let song_ext = match kind {
            Kind::Midi => "mid".to_string(),
            Kind::Audio if self.separated || ext == "wav" => "mp3".to_string(),
            // containers that cannot take an mp3 track move to mkv
            Kind::Video if self.separated && !["mp4", "mkv", "mov", "avi", "mpg", "mpeg"].contains(&ext.as_str()) => "mkv".to_string(),
            _ => ext.clone(),
        };
        let file = |folder: &str, ext: &str| match &dest {
            Dest::Library => project::target(&root, kind, folder, &self.code, ext),
            Dest::Files(dir) => dir.join(format!("{}.{ext}", self.code)),
        };
        let song = file("Song", &song_ext);
        let vocal = file("Vocal", "mp3");
        let (lyr_path, cur_path) = (file("Lyrics", "lyr"), file("Cursor", "cur"));
        let same = |a: &Path, b: &Path| a.canonicalize().ok().is_some_and(|a| b.canonicalize().ok() == Some(a));
        let stems = self.stems.clone().filter(|_| self.separated);
        let carried = self.stems.as_ref().filter(|_| !self.separated).map(|s| {
            let ext = s.1.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
            (s.1.clone(), file("Vocal", &ext))
        });
        // the three files of an export have no place for the vocal track
        let library = matches!(dest, Dest::Library);
        let carried = carried.filter(|(from, to)| library && !same(from, to));
        let replaced: Vec<String> = [Some(&song).filter(|s| stems.is_some() || !same(&input, s)), stems.as_ref().filter(|_| library).map(|_| &vocal), carried.as_ref().map(|c| &c.1), Some(&lyr_path), Some(&cur_path)]
            .into_iter()
            .flatten()
            .filter(|p| p.exists())
            .map(|p| p.display().to_string())
            .collect();
        if !replaced.is_empty() && !overwrite {
            self.ask = Some((Ask::Save(dest), "เขียนทับไฟล์เดิม?", replaced.join("\n")));
            return;
        }
        self.player = None;
        self.save_config();
        let overwritten = library && stems.is_some() && same(&input, &song);
        let entry = library::Song {
            kind: match kind {
                Kind::Audio => "MP3",
                Kind::Video => "VIDEO",
                Kind::Midi => "NCN",
            }
            .into(),
            code: self.code.clone(),
            title: self.info.title.clone(),
            artist: self.info.artist.clone(),
            key: self.info.key.clone(),
            path: song.to_string_lossy().into_owned(),
        };
        self.spawn(false, move |progress| {
            progress("กำลังบันทึก", 0.5);
            let mkdir = |p: &Path| std::fs::create_dir_all(p.parent().expect("has a folder")).map_err(|e| e.to_string());
            let copy = |from: &Path, to: &Path| {
                mkdir(to)?;
                std::fs::copy(from, to).map(drop).map_err(|e| format!("{}: {e}", to.display()))
            };
            let write = |to: &Path, data: &[u8]| {
                mkdir(to)?;
                std::fs::write(to, data).map_err(|e| format!("{}: {e}", to.display()))
            };
            match (&stems, kind) {
                (Some((inst, voc)), Kind::Video) => {
                    mkdir(&song)?;
                    // written beside and renamed: the source may be the target itself
                    let part = song.with_extension(format!("part.{song_ext}"));
                    audio::replace_audio(&input, inst, &part)?;
                    std::fs::rename(&part, &song).map_err(|e| e.to_string())?;
                    if library {
                        copy(voc, &vocal)?;
                    }
                }
                (Some((inst, voc)), _) => {
                    copy(inst, &song)?;
                    if library {
                        copy(voc, &vocal)?;
                    }
                }
                (None, _) if same(&input, &song) => {}
                (None, Kind::Audio) if ext == "wav" => {
                    mkdir(&song)?;
                    audio::encode(&audio::decode(&input, 44100, 2)?, &song)?;
                }
                (None, _) => copy(&input, &song)?,
            }
            if let Some((from, to)) = &carried {
                copy(from, to)?;
            }
            write(&lyr_path, &lyr)?;
            write(&cur_path, &cur)?;
            if library {
                library::add(&data_dir().join("library.db"), &entry)?;
            }
            Ok(Box::new(move |app: &mut App| {
                if overwritten {
                    (app.stems, app.separated) = (Some((song.clone(), vocal)), false);
                }
                // three files leave the vocal track behind: the work still counts as unsaved
                if library {
                    app.saved = app.doc();
                }
                app.load_player(false);
                let done = if library { "เข้าคลังแล้ว" } else { "ส่งออก 3 ไฟล์แล้ว" };
                app.say(format!("{done}: {}", song.display()));
            }))
        });
    }

    fn keys(&mut self, ctx: &egui::Context) {
        if ctx.egui_wants_keyboard_input() || self.job.is_some() || self.ask.is_some() || self.export.is_some() || self.browse.is_some() {
            return;
        }
        let pressed = |k| ctx.input(|i| i.key_pressed(k));
        let shift = ctx.input(|i| i.modifiers.shift);
        let n = self.words.len();
        if ctx.input(|i| i.modifiers.command) && pressed(Key::S) {
            self.save_project();
        }
        if ctx.input(|i| i.modifiers.command) && pressed(Key::Z) {
            self.undo();
        }
        if pressed(Key::Space) {
            // the intro ends where the first word begins: that tap times the first word
            if self.tap && self.playing() {
                self.intro = false;
            }
            if self.tap && n > 0 && self.playing() {
                self.tap_now();
            } else if self.playing() {
                self.pause();
            } else {
                self.toggle();
            }
        }
        if pressed(Key::Escape) {
            self.marked.clear();
            self.tap = false;
        }
        for (key, d) in [(Key::ArrowUp, -1isize), (Key::ArrowDown, 1)] {
            if pressed(key) && n > 0 {
                // the intro sits above the first word
                let at = if self.intro { -1 } else { self.sel as isize };
                let to = (at + d).clamp(-1, n as isize - 1);
                (self.intro, self.sel) = (to < 0, to.max(0) as usize);
                self.scroll_to_sel = true;
            }
        }
        for (key, d) in [(Key::ArrowLeft, -1.0), (Key::ArrowRight, 1.0)] {
            if pressed(key) {
                match self.words.get(self.sel).map(|w| w.start).filter(|&s| s >= 0.0 && !self.intro) {
                    Some(s) => {
                        self.remember();
                        project::set_start(&mut self.words, self.sel, s + d * if shift { 0.5 } else { 0.05 });
                    }
                    None => self.seek(self.now() + d * 2.0),
                }
            }
        }
        let from = if self.intro { Some(1.0) } else { self.words.get(self.sel).map(|w| w.start).filter(|&s| s >= 0.0) };
        if pressed(Key::Enter)
            && let Some(s) = from
        {
            if self.player.is_none() {
                self.load_player(true);
            }
            self.seek(s - 1.0);
            if let Some(p) = &self.player {
                p.set_playing(true);
            }
        }
    }

    fn pick_song(&mut self) {
        let all: Vec<&str> = crate::media::AUDIO_EXTS.iter().chain(&crate::media::VIDEO_EXTS).copied().chain(["wav", "mid", "midi", "kar", "emk", workfile::EXT]).collect();
        if let Some(p) = rfd::FileDialog::new().add_filter("เพลง", &all).pick_file() {
            self.open(p);
        }
    }

    fn browse_library(&mut self) {
        match library::open(&data_dir().join("library.db")) {
            Ok(db) => {
                let found = library::search(&db, "", BROWSE_LIMIT);
                self.browse = Some(Browse { db, query: String::new(), found });
            }
            Err(e) => self.fail(e),
        }
    }

    fn browse_dialog(&mut self, ctx: &egui::Context) {
        let Some(browse) = &mut self.browse else { return };
        let mut picked = None;
        let modal = egui::Modal::new(egui::Id::unique("browse")).show(ctx, |ui| {
            ui.set_width(640.0);
            ui.heading("เปิดจากคลังเพลง");
            let mut layout = theme::layouter(egui::TextStyle::Body.resolve(ui.style()), false);
            let field = ui.add(egui::TextEdit::singleline(&mut browse.query).hint_text("รหัส / ชื่อเพลง / ศิลปิน").desired_width(f32::INFINITY).layouter(&mut layout));
            if field.changed() {
                browse.found = library::search(&browse.db, &browse.query, BROWSE_LIMIT);
            }
            if field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                picked = browse.found.first().map(|s| s.path.clone());
            } else if ui.memory(|m| m.focused().is_none()) {
                field.request_focus();
            }
            egui::ScrollArea::vertical().max_height(420.0).auto_shrink(false).show(ui, |ui| {
                for s in &browse.found {
                    let artist = if s.artist.is_empty() { "-" } else { &s.artist };
                    if ui.selectable_label(false, format!("{}   {}   ·   {artist}   ·   {}", s.code, s.title, s.kind)).clicked() {
                        picked = Some(s.path.clone());
                    }
                }
            });
            ui.weak(match browse.found.len() {
                0 => "ไม่พบเพลง".to_string(),
                BROWSE_LIMIT => format!("แสดง {BROWSE_LIMIT} เพลงแรก พิมพ์เพิ่มเพื่อกรอง"),
                n => format!("พบ {n} เพลง"),
            });
        });
        if let Some(path) = picked {
            self.browse = None;
            self.open(path.into());
        } else if modal.should_close() {
            self.browse = None;
        }
    }

    fn question(&mut self, ctx: &egui::Context) {
        let Some((_, title, text)) = &self.ask else { return };
        let mut answer = None;
        let modal = egui::Modal::new(egui::Id::unique("ask")).show(ctx, |ui| {
            ui.set_max_width(560.0);
            ui.heading(*title);
            ui.label(text);
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if ui.button("ตกลง").clicked() {
                    answer = Some(true);
                }
                if ui.button("ยกเลิก").clicked() {
                    answer = Some(false);
                }
            });
        });
        if modal.should_close() {
            answer = answer.or(Some(false));
        }
        let Some(yes) = answer else { return };
        let Some((what, ..)) = self.ask.take() else { return };
        if !yes {
            return;
        }
        match what {
            Ask::Open(path) => self.load(path),
            Ask::Close => {
                self.closing = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            Ask::Align => self.auto_align(true),
            Ask::Save(dest) => self.export_song(dest, true),
            Ask::Download(then) => {
                self.agreed = true;
                then(self);
            }
        }
    }

    fn export_dialog(&mut self, ctx: &egui::Context) {
        let Some((input, kind)) = self.input.clone() else { return };
        // a MIDI song has no separate vocal to leave out
        let has_stems = self.stems.is_some();
        let Some(choice) = &mut self.export else { return };
        let (mut go, mut close) = (false, false);
        let modal = egui::Modal::new(egui::Id::unique("export")).show(ctx, |ui| {
            ui.set_max_width(560.0);
            ui.heading("ส่งออกวิดีโอคาราโอเกะ");
            ui.weak("MP4 1920×1080 สำหรับอัปโหลด YouTube");
            if has_stems {
                ui.label("เสียง");
                ui.radio_value(&mut choice.vocals, false, "ดนตรีอย่างเดียว (คาราโอเกะ)");
                ui.radio_value(&mut choice.vocals, true, "มีเสียงร้อง");
            } else if kind != Kind::Midi {
                ui.colored_label(theme::GOLD, "ยังไม่ได้แยกเสียงร้อง วิดีโอจะใช้เสียงต้นฉบับ");
            }
            ui.label("พื้นหลัง");
            ui.horizontal(|ui| {
                let plain = if kind == Kind::Video { "ภาพจากวิดีโอต้นฉบับ" } else { "พื้นแบบตัวเล่น" };
                if ui.radio(choice.image.is_none(), plain).clicked() {
                    choice.image = None;
                }
                if ui.radio(choice.image.is_some(), "รูปภาพ…").clicked()
                    && let Some(p) = rfd::FileDialog::new().add_filter("รูปภาพ", &["jpg", "jpeg", "png", "webp"]).pick_file()
                {
                    choice.image = Some(p);
                }
                if let Some(p) = &choice.image {
                    ui.weak(theme::file_name(&p.to_string_lossy()));
                }
            });
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                go = ui.add(egui::Button::new("เลือกที่บันทึกและส่งออก…").fill(theme::ACCENT)).clicked();
                close = ui.button("ยกเลิก").clicked();
            });
        });
        if close || modal.should_close() {
            self.export = None;
        } else if go {
            self.export_video(input, kind);
        }
    }

    fn export_video(&mut self, input: PathBuf, kind: Kind) {
        if let Some(w) = self.words.iter().find(|w| w.start < 0.0) {
            self.export = None;
            return self.fail(format!("บรรทัด {} คำว่า \"{}\" ยังไม่มีจังหวะ", w.line + 1, w.text));
        }
        let cues = self.lines.iter().cloned().zip(project::char_times(&self.lines, &self.words)).map(|(text, times)| video::Cue { text, times }).collect();
        let clip = video::Clip { title: self.info.title.clone(), artist: self.info.artist.clone(), cues, beat: 0.5 };
        let name = if self.info.title.is_empty() { &self.code } else { &self.info.title };
        let name = format!("{}.mp4", name.replace(['/', '\\', ':', '*', '?', '"', '<', '>', '|'], "_"));
        let Some(out) = rfd::FileDialog::new().add_filter("MP4", &["mp4"]).set_file_name(name).save_file() else { return };
        let out = out.with_extension("mp4");
        if std::path::absolute(&out).ok() == std::path::absolute(&input).ok() {
            return self.fail("ห้ามส่งออกทับไฟล์ต้นฉบับ");
        }
        let Some(choice) = self.export.take() else { return };
        let stems = self.stems.clone();
        let separated = self.separated;
        let background = match choice.image {
            Some(p) => video::Background::Image(p),
            None if kind == Kind::Video => video::Background::Video(input.clone()),
            None => video::Background::Gradient,
        };
        let midi = (kind == Kind::Midi).then(|| (self.rendered.clone(), self.soundfont.clone()));
        if midi.as_ref().is_some_and(|(wav, font)| wav.is_none() && font.is_empty()) {
            return self.fail("เลือก SoundFont (.sf2) ก่อน");
        }
        let length = self.player.as_ref().map_or(0.0, Media::duration);
        let last = self.words.iter().fold(0.0, |m: f64, w| m.max(w.end));
        self.player = None;
        self.spawn(true, move |progress| {
            let (sound, rendered) = match (midi, stems) {
                (Some((wav, soundfont)), _) => {
                    let wav = match wav {
                        Some(w) => w,
                        None => render_midi(&input, &soundfont, None, progress)?,
                    };
                    (vec![wav.clone()], Some(wav))
                }
                (None, Some((music, _))) if !choice.vocals => (vec![music], None),
                // a saved song keeps only the music in `Song`
                (None, Some((music, voice))) if !separated => (vec![music, voice], None),
                _ => (vec![input.clone()], None),
            };
            let secs = if length > 0.0 { length } else { last + 3.0 };
            let mut stage = video::Stage::new(video::Look::default());
            video::export(&mut stage, &clip, &background, &sound, secs, &temp_dir(), &out, progress)?;
            Ok(Box::new(move |app: &mut App| {
                if rendered.is_some() {
                    app.rendered = rendered;
                }
                app.load_player(false);
                app.say(format!("ส่งออกวิดีโอแล้ว: {}", out.display()));
            }))
        });
    }

    /// Progress of the running job, or the last message and the save button.
    fn status_bar(&mut self, ui: &mut egui::Ui) {
        let mut cancel = false;
        if let Some(job) = &self.job {
            let spent = job.since.elapsed().as_secs_f64();
            let left = if job.done > 0.05 && job.done < 1.0 && spent > 3.0 {
                format!(" · เหลือราว {}", clock(spent * (1.0 - job.done as f64) / job.done as f64))
            } else {
                String::new()
            };
            ui.horizontal(|ui| {
                cancel = job.cancel.is_some() && ui.button("ยกเลิก").clicked();
                ui.add(egui::ProgressBar::new(job.done).text(format!("{}{left}", job.label)));
            });
        } else {
            ui.horizontal(|ui| {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if self.input.is_some() {
                        if ui.add(egui::Button::new("บันทึกโปรเจกต์").fill(theme::ACCENT)).on_hover_text("Ctrl+S").clicked() {
                            self.save_project();
                        }
                        ui.menu_button("ส่งออก", |ui| {
                            if ui.button("วิดีโอ…").clicked() {
                                self.export = Some(Export { vocals: false, image: None });
                            }
                            if ui.button("3 ไฟล์ (เพลง .lyr .cur)…").clicked()
                                && let Some(dir) = rfd::FileDialog::new().pick_folder()
                            {
                                self.export_song(Dest::Files(dir), false);
                            }
                            if ui.button("เข้าคลัง").clicked() {
                                self.export_song(Dest::Library, false);
                            }
                        });
                        if self.dirty() {
                            ui.colored_label(theme::GOLD, "ยังไม่ได้บันทึก");
                        }
                    }
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        if self.status.1 {
                            theme::badge(ui, &self.status.0, theme::DANGER);
                        } else {
                            ui.colored_label(theme::MUTED, &self.status.0);
                        }
                    });
                });
            });
        }
        if cancel {
            self.cancel();
        }
    }

    fn song_panel(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            if ui.button("เปิดไฟล์เพลง…").clicked() {
                self.pick_song();
            }
            if ui.button("เปิดจากคลัง…").clicked() {
                self.browse_library();
            }
            match &self.input {
                Some((p, k)) => ui.label(format!("{}  ·  {}", p.file_name().unwrap_or_default().to_string_lossy(), match k {
                    Kind::Audio => "เสียง",
                    Kind::Video => "วิดีโอ",
                    Kind::Midi => "MIDI",
                })),
                None => ui.weak("MP3 / วิดีโอ / MIDI"),
            };
        });
        ui.horizontal(|ui| {
            for (label, value, width) in [("รหัส", &mut self.code, 90.0), ("ชื่อเพลง", &mut self.info.title, 240.0), ("ศิลปิน", &mut self.info.artist, 180.0), ("คีย์", &mut self.info.key, 40.0)] {
                ui.label(label);
                let mut layout = theme::layouter(egui::TextStyle::Body.resolve(ui.style()), false);
                ui.add(egui::TextEdit::singleline(value).desired_width(width).layouter(&mut layout));
            }
        });
        ui.horizontal(|ui| {
            ui.label("โฟลเดอร์คลังเพลง");
            let mut layout = theme::layouter(egui::TextStyle::Body.resolve(ui.style()), false);
            ui.add(egui::TextEdit::singleline(&mut self.root).desired_width(420.0).layouter(&mut layout));
            if ui.button("เลือก…").clicked()
                && let Some(d) = rfd::FileDialog::new().pick_folder()
            {
                self.root = d.to_string_lossy().into_owned();
                self.save_config();
            }
        });
    }

    fn lyrics_panel(&mut self, ui: &mut egui::Ui) {
        let kind = self.input.as_ref().map(|i| i.1);
        if matches!(kind, Some(Kind::Audio | Kind::Video)) {
            ui.heading("1. แยกเสียงร้อง");
            ui.radio_value(&mut self.model, separate::Model::Fast, "เน้นความเร็ว");
            ui.radio_value(&mut self.model, separate::Model::Best, "เน้นคุณภาพ").on_hover_text("ช้ากว่าหลายเท่า และใช้ RAM ประมาณ 8 GB");
            ui.checkbox(&mut self.cut_chorus, "ตัดคอรัส").on_hover_text("ไม่ติ๊ก = ตัดเฉพาะเสียงร้องนำ เก็บคอรัสไว้ในดนตรี");
            ui.horizontal(|ui| {
                if ui.button("แยกเสียงร้อง").clicked() {
                    self.separate();
                }
                if self.stems.is_some() {
                    ui.colored_label(theme::OK, "มีแทร็กดนตรีและเสียงร้องแล้ว");
                }
            });
            ui.separator();
        }
        if kind == Some(Kind::Midi) {
            ui.heading("1. เสียงและทำนอง");
            ui.horizontal(|ui| {
                if ui.button("เลือก SoundFont…").clicked()
                    && let Some(p) = rfd::FileDialog::new().add_filter("SoundFont", &["sf2"]).pick_file()
                {
                    self.soundfont = p.to_string_lossy().into_owned();
                    (self.rendered, self.solo, self.player) = (None, None, None);
                    self.save_config();
                }
                ui.label(Path::new(&self.soundfont).file_name().map_or("ยังไม่ได้เลือก".into(), |f| f.to_string_lossy().into_owned()));
            });
            ui.horizontal(|ui| {
                ui.label("ช่องทำนองร้อง");
                let mut ch = self.channel + 1;
                if ui.add(egui::DragValue::new(&mut ch).range(1..=16)).changed() && self.track == Track::Vocals {
                    self.player = None; // press play to hear the new channel
                }
                self.channel = ch - 1;
                let notes = self.midi.as_ref().map_or(0, |m| m.notes[self.channel].len());
                ui.weak(format!("{notes} โน้ต"));
            });
            ui.separator();
        }
        ui.heading("2. เนื้อเพลง");
        ui.horizontal(|ui| {
            if ui.button("ตัดคำอัตโนมัติ").clicked() {
                self.split_words();
            }
            if ui.button("เปิด .txt / .lyr…").clicked()
                && let Some(p) = rfd::FileDialog::new().add_filter("เนื้อเพลง", &["txt", "lyr"]).pick_file()
            {
                match std::fs::read(&p) {
                    Ok(b) => {
                        let utf8 = String::from_utf8(b.clone()).ok().map(|s| s.trim_start_matches('\u{feff}').to_string());
                        let text = if p.extension().is_some_and(|e| e.eq_ignore_ascii_case("lyr")) {
                            crate::ncn::parse_lyr(&b).lines.join("\n")
                        } else {
                            utf8.unwrap_or_else(|| crate::ncn::thai(&b))
                        };
                        self.remember();
                        self.set_text(text.replace('\r', ""));
                    }
                    Err(e) => self.fail(e.to_string()),
                }
            }
        });
        ui.weak("หนึ่งบรรทัด = หนึ่งบรรทัดบนจอ · คั่นคำด้วย |");
        egui::ScrollArea::vertical().id_salt("text").show(ui, |ui| {
            let mut text = self.text.clone();
            let mut layout = theme::layouter(FontId::proportional(18.0), true);
            if ui.add(egui::TextEdit::multiline(&mut text).desired_width(f32::INFINITY).desired_rows(20).layouter(&mut layout)).changed() {
                // one undo step per spell of typing
                if self.undo.last().is_none_or(|u| u.0 == self.text) {
                    self.remember();
                }
                self.set_text(text);
            }
        });
    }

    /// The words an action applies to: the marked ones, else the selected one.
    fn picked(&self) -> Vec<usize> {
        if self.marked.is_empty() { vec![self.sel] } else { self.marked.iter().copied().collect() }
    }

    fn join_next(&mut self) {
        let picked = self.picked();
        self.remember();
        match project::join_next(&mut self.words, &picked) {
            0 => self.say("ไม่มีคำที่ต้องปรับ (ต้องมีจังหวะทั้งคำที่เลือกและคำถัดไป)"),
            n => self.say(format!("ปรับจุดจบ {n} คำแล้ว (Ctrl+Z เลิกทำ)")),
        }
    }

    /// Take times back off words, to tap them again.
    fn clear_menu(&mut self, ui: &mut egui::Ui) {
        let timed = self.words.iter().any(|w| w.start >= 0.0);
        ui.add_enabled_ui(timed, |ui| {
            ui.menu_button("ล้างจังหวะ", |ui| {
                let picked = self.picked();
                if ui.button(format!("คำที่เลือก ({} คำ)", picked.len())).on_hover_text("เลือกหลายคำ: Shift+คลิก เป็นช่วง · Ctrl+คลิก ทีละคำ").clicked() {
                    self.clear_times(&picked);
                }
                if ui.button("ตั้งแต่คำที่เลือกจนจบ").clicked() {
                    self.clear_times(&(picked[0]..self.words.len()).collect::<Vec<_>>());
                }
                if ui.button("ทั้งเพลง").clicked() {
                    self.clear_times(&(0..self.words.len()).collect::<Vec<_>>());
                }
            });
        });
    }

    /// Untime the words (ascending), select the first and go back to the word before it, ready to tap (Ctrl+Z undoes).
    fn clear_times(&mut self, picked: &[usize]) {
        let Some(&first) = picked.first().filter(|&&i| i < self.words.len()) else { return };
        self.remember();
        for &i in picked {
            if let Some(w) = self.words.get_mut(i) {
                (w.start, w.end) = (-1.0, -1.0);
            }
        }
        self.marked.clear();
        self.sel = first;
        (self.intro, self.scroll_to_sel) = (first == 0, true);
        if self.playing() {
            self.toggle();
        }
        let back = self.words[..first].iter().rev().find(|w| w.start >= 0.0).map_or(0.0, |w| w.start);
        self.seek(back);
        self.say("ล้างจังหวะแล้ว กด ⏺ แล้วเคาะใหม่ได้ (Ctrl+Z เลิกทำ)");
    }

    /// A click on word `i` with Shift or Ctrl marks it; a plain click drops the marks. True when it marked.
    fn mark_click(&mut self, ui: &egui::Ui, i: usize) -> bool {
        let m = ui.input(|i| i.modifiers);
        if !(m.shift || m.command) {
            self.marked.clear();
            return false;
        }
        mark(&mut self.marked, self.sel, i, m.shift);
        true
    }

    /// Play, pause, stop and record (tap mode: the lyric timing is recorded with Space), as one button group.
    fn transport(&mut self, ui: &mut egui::Ui) {
        let playing = self.playing();
        // no nested row: it would sit lower than the buttons beside the group
        let gap = std::mem::replace(&mut ui.spacing_mut().item_spacing.x, 1.0);
            let button = |ui: &mut egui::Ui, icon: egui::RichText, on: bool, tip: &str| {
            ui.add(egui::Button::new(icon).selected(on).min_size(Vec2::new(36.0, 0.0))).on_hover_text(tip).clicked()
        };
        if button(ui, "▶".into(), playing, "เล่น (Space)") && !playing {
            self.toggle();
        }
        if button(ui, "⏸".into(), false, "พัก (Space)") && playing {
            self.pause();
        }
        if button(ui, "⏹".into(), false, "หยุด กลับไปต้นเพลง") {
            if playing {
                self.toggle();
            }
            self.tap = false;
            self.seek(0.0);
        }
        let record = egui::RichText::new("⏺").color(egui::Color32::from_rgb(235, 70, 70));
        if button(ui, record, self.tap, "บันทึกจังหวะ (โหมดเคาะ)") && !self.words.is_empty() {
            self.tap = !self.tap;
            if self.tap {
                if self.player.is_none() {
                    self.load_player(false);
                }
                // a first take starts from the top, a later one wherever the song is
                if self.words.iter().all(|w| w.start < 0.0) {
                    (self.sel, self.intro, self.scroll_to_sel) = (0, true, true);
                    self.seek(0.0);
                }
            }
        }
        ui.spacing_mut().item_spacing.x = gap;
        ui.add_space(gap - 1.0);
    }

    fn timing_panel(&mut self, ui: &mut egui::Ui) {
        ui.heading("3. ปาดเนื้อ");
        ui.horizontal_wrapped(|ui| {
            if ui.button("ปาดเนื้ออัตโนมัติ").clicked() {
                self.auto_align(false);
            }
            self.transport(ui);
            if ui.add_enabled(!self.undo.is_empty(), egui::Button::new("เลิกทำ")).on_hover_text("Ctrl+Z").clicked() {
                self.undo();
            }
            self.clear_menu(ui);
            let tip = "ยืดจุดจบของคำที่เลือกไปชนจุดเริ่มของคำถัดไป\nเลือกหลายคำ: Shift+คลิก เป็นช่วง · Ctrl+คลิก ในรายการคำ";
            if ui.add_enabled(self.words.iter().any(|w| w.start >= 0.0), egui::Button::new("ชนคำถัดไป")).on_hover_text(tip).clicked() {
                self.join_next();
            }
            if ui.add(egui::Button::new("ซ่อนเนื้อเพลง").selected(self.hide_lyrics)).clicked() {
                self.hide_lyrics = !self.hide_lyrics;
            }
            ui.weak("คีย์ลัด ⓘ").on_hover_text("Space เล่น/พัก\nShift / Ctrl+คลิก เลือกหลายคำ (Esc ยกเลิก)\n↑ ↓ เลือกคำ\n← → เลื่อนคำ 0.05 วิ (กด Shift = 0.5 วิ)\nEnter ฟังจากคำนี้\nCtrl+Z เลิกทำ\nลากคำบนแถบเวลาได้\nบนแถบเวลา: Ctrl+คลิกซ้าย วางจุดเริ่มของคำที่เลือก · Ctrl+คลิกขวา วางจุดจบ");
        });
        ui.horizontal_wrapped(|ui| {
            ui.label("ความเร็ว");
            for s in [0.5, 0.75, 1.0] {
                if ui.add(egui::Button::new(format!("{}%", s * 100.0)).selected(self.speed == s)).clicked() {
                    self.speed = s;
                    if let Some(p) = &mut self.player {
                        p.set_speed(s);
                    }
                }
            }
            ui.separator();
            // wrap between groups, never inside one
            if ui.available_width() < 300.0 {
                ui.end_row();
            }
            let midi = self.input.as_ref().is_some_and(|i| i.1 == Kind::Midi);
            let tracks: &[(Track, &str)] = if self.stems.is_some() {
                &[(Track::Original, "ต้นฉบับ"), (Track::Vocals, "ร้อง"), (Track::Instrumental, "ดนตรี")]
            } else if midi {
                &[(Track::Original, "ทุกช่อง"), (Track::Vocals, "เฉพาะทำนอง")]
            } else {
                &[]
            };
            if !tracks.is_empty() {
                ui.label("ฟังเสียง");
            }
            for &(t, name) in tracks {
                if ui.add(egui::Button::new(name).selected(self.track == t)).clicked() && self.track != t {
                    let play = self.playing();
                    self.track = t;
                    if self.player.is_some() {
                        self.load_player(play);
                    }
                }
            }
            if !tracks.is_empty() {
                ui.separator();
            }
            if ui.available_width() < 180.0 {
                ui.end_row();
            }
            ui.label("ซูมแถบเวลา");
            if ui.add_enabled(self.window < 32.0, egui::Button::new("−")).clicked() {
                self.window *= 2.0;
            }
            if ui.add_enabled(self.window > 2.0, egui::Button::new("+")).clicked() {
                self.window /= 2.0;
            }
        });
        if self.tap {
            let hint = if self.intro { "โหมดเคาะ (intro): Space เริ่มเล่น แล้วกด Space เมื่อคำแรกเริ่มร้อง · Esc ออก" } else { "โหมดเคาะ: กด Space ตามจังหวะร้อง (คำที่บันทึกแล้วไม่ถูกแก้) · Esc ออก" };
            ui.colored_label(theme::GOLD, hint);
        }
        self.seek_bar(ui);
        self.timeline(ui);
        self.preview(ui);
        self.word_list(ui);
    }

    fn seek_bar(&mut self, ui: &mut egui::Ui) {
        let total = self.player.as_ref().map_or(0.0, Media::duration);
        if total <= 0.0 {
            return;
        }
        let mut at = self.now();
        ui.horizontal(|ui| {
            ui.monospace(format!("{} / {}", clock(at), clock(total)));
            ui.spacing_mut().slider_width = (ui.available_width() - 10.0).max(100.0);
            if ui.add(egui::Slider::new(&mut at, 0.0..=total).show_value(false)).changed() {
                self.seek(at);
                if let Some(i) = self.words.iter().rposition(|w| w.start >= 0.0 && w.start <= at) {
                    (self.sel, self.intro, self.scroll_to_sel) = (i, false, true);
                }
            }
        });
    }

    fn timeline(&mut self, ui: &mut egui::Ui) {
        let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 74.0), Sense::click_and_drag());
        let current = self.current();
        let now = self.now();
        let playing = self.playing();
        let center = if playing || self.rest == Some(self.sel) { now } else { self.words.get(self.sel).map(|w| w.start).filter(|&s| s >= 0.0 && !self.intro).unwrap_or(now) };
        let from = self.drag.map_or((center - self.window * 0.4).max(0.0), |d| d.2);
        let window = self.window;
        let x = |t: f64| rect.left() + ((t - from) / window) as f32 * rect.width();
        let time = |px: f32| from + ((px - rect.left()) / rect.width()) as f64 * window;
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, CornerRadius::same(6), theme::NAVY_2);
        for s in (from.ceil() as u64..=(from + self.window) as u64).filter(|s| self.window <= 12.0 || s % 5 == 0) {
            painter.line_segment([Pos2::new(x(s as f64), rect.top()), Pos2::new(x(s as f64), rect.top() + 8.0)], Stroke::new(1.0, theme::LINE));
            painter.text(Pos2::new(x(s as f64) + 3.0, rect.top()), Align2::LEFT_TOP, format!("{}:{:02}", s / 60, s % 60), FontId::monospace(10.0), theme::MUTED);
        }
        let block = |w: &Word| Rect::from_min_max(Pos2::new(x(w.start), rect.top() + 18.0), Pos2::new(x(w.end).max(x(w.start) + 4.0), rect.bottom() - 8.0));
        let visible = |w: &Word| w.start >= 0.0 && w.end >= from && w.start <= from + window;
        for (i, w) in self.words.iter().enumerate().filter(|(_, w)| visible(w)) {
            let r = block(w);
            let fill = if current == Some(i) {
                theme::ACCENT
            } else if self.marked.contains(&i) {
                theme::GOLD.gamma_multiply(0.45)
            } else {
                theme::NAVY_3
            };
            painter.rect_filled(r, CornerRadius::same(4), fill);
            painter.line_segment([r.left_top(), r.left_bottom()], Stroke::new(2.0, theme::GOLD));
            painter.text(r.left_center() + Vec2::new(4.0, 0.0), Align2::LEFT_CENTER, &w.text, FontId::proportional(15.0), Color32::WHITE);
        }
        painter.line_segment([Pos2::new(x(now), rect.top()), Pos2::new(x(now), rect.bottom())], Stroke::new(2.0, theme::DANGER));
        if !self.words.iter().any(|w| w.start >= 0.0) {
            let note = if self.words.is_empty() { "ใส่เนื้อเพลงในช่อง \"เนื้อเพลง\" ก่อน" } else { "ยังไม่มีจังหวะ: กดปาดเนื้ออัตโนมัติ หรือกดปุ่ม ⏺" };
            painter.text(rect.center(), Align2::CENTER_CENTER, note, FontId::proportional(16.0), theme::GOLD);
        }

        if let Some(pos) = resp.interact_pointer_pos() {
            let hit = |w: &Word| visible(w) && block(w).expand2(Vec2::new(4.0, 0.0)).contains(pos);
            // the last (topmost) block under the pointer
            let found = self.words.iter().rposition(hit);
            // Ctrl+click puts the selected word's start here, Ctrl+right-click its end
            let ctrl = ui.input(|i| i.modifiers.command);
            if ctrl && (resp.clicked() || resp.secondary_clicked() || resp.drag_started_by(egui::PointerButton::Primary)) {
                self.place(time(pos.x), resp.secondary_clicked());
            } else if !ctrl && (resp.drag_started() || resp.clicked()) {
                if let Some(i) = found
                    && !self.mark_click(ui, i)
                {
                    (self.sel, self.intro) = (i, false);
                    self.scroll_to_sel = true;
                    // only the last word of a line has an end of its own to drag
                    let last = self.words.get(i + 1).is_none_or(|n| n.line != self.words[i].line);
                    let by_end = last && pos.x > block(&self.words[i]).right() - 6.0;
                    if resp.drag_started() {
                        self.remember();
                        self.drag = Some((i, by_end, from));
                    }
                } else if found.is_none() && resp.clicked() {
                    self.seek(time(pos.x));
                }
            }
            if let Some((i, by_end, _)) = self.drag
                && resp.dragged()
            {
                if by_end {
                    let high = self.words.get(i + 1).map(|w| w.start).filter(|&s| s >= 0.0).unwrap_or(f64::MAX);
                    self.words[i].end = time(pos.x).clamp(self.words[i].start, high.max(self.words[i].start));
                } else {
                    project::set_start(&mut self.words, i, time(pos.x));
                }
            }
        }
        if resp.drag_stopped() {
            self.drag = None;
        }
    }

    /// The line being sung, drawn as the player draws it (egui cannot stack Thai marks).
    fn preview(&mut self, ui: &mut egui::Ui) {
        let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), if ui.available_height() < 260.0 { 64.0 } else { 90.0 }), Sense::hover());
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, CornerRadius::same(6), Color32::BLACK);
        let now = self.now();
        let playing = self.playing();
        let held = self.held.filter(|_| playing);
        let at = held.or_else(|| self.words.iter().rposition(|w| w.start >= 0.0 && w.start <= now).filter(|_| playing)).unwrap_or(self.sel);
        let Some(line) = self.words.get(at).map(|w| w.line) else { return };
        let Some(text) = self.lines.get(line).cloned() else { return };
        let ppp = ui.ctx().pixels_per_point();
        let key = format!("{text}@{}", rect.width());
        if self.preview.as_ref().is_none_or(|p| p.0 != key) {
            let r = self.renderer.render(&text, 40.0 * ppp, (rect.width() - 20.0) * ppp, &Style::default());
            let tex = |name: &str, rgba: &[u8]| ui.ctx().load_texture(name, egui::ColorImage::from_rgba_unmultiplied([r.w, r.h], rgba), TextureOptions::LINEAR);
            self.preview = Some((key, tex("unsung", &r.unsung), tex("sung", &r.sung), r.char_x.clone(), Vec2::new(r.w as f32, r.h as f32) / ppp));
        }
        let Some((_, unsung, sung, char_x, size)) = &self.preview else { return };
        let r = Rect::from_center_size(rect.center(), *size);
        let uv = Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0));
        painter.image(unsung.id(), r, uv, Color32::WHITE);
        // words not sung yet wait far ahead; the held one fills at a guessed pace until the next tap
        let own: Vec<Word> = self
            .words
            .iter()
            .enumerate()
            .filter(|(_, w)| w.line == line)
            .map(|(i, w)| {
                let (start, end) = match w.start {
                    // not sung yet, whatever old time it holds
                    _ if held.is_some_and(|h| i > h) => (1e6, 1e6),
                    s if s < 0.0 => (1e6, 1e6),
                    s if held == Some(i) => (s, project::held_end(&w.text, s, now)),
                    s => (s, w.end),
                };
                Word { line: 0, start, end, text: w.text.clone() }
            })
            .collect();
        let mut times = project::char_times(std::slice::from_ref(&text), &own).remove(0);
        if held.is_some() {
            // the boundary after the held word is where the next one starts: keep it at the word's own end
            let end = own.iter().filter(|w| w.start < 1e6).map(|w| w.end).fold(0.0, f64::max);
            if let Some(t) = times.iter_mut().find(|t| **t >= 1e6) {
                *t = end;
            }
        }
        let ticks: Vec<u32> = times.iter().map(|s| (s * 1000.0) as u32).collect();
        let wx = lyrics::wipe_x(&ticks, char_x, (now * 1000.0) as u32) / ppp;
        if wx > 0.0 {
            painter.with_clip_rect(Rect::from_min_max(r.min, Pos2::new(r.min.x + wx, r.max.y)).intersect(rect)).image(sung.id(), r, uv, Color32::WHITE);
        }
    }

    fn word_list(&mut self, ui: &mut egui::Ui) {
        let now = self.now();
        let mut scroll = std::mem::take(&mut self.scroll_to_sel).then_some(self.sel);
        if !self.tap && self.playing()
            && let Some(i) = self.words.iter().rposition(|w| w.start >= 0.0 && w.start <= now)
            && i != self.sung
        {
            (self.sung, scroll) = (i, Some(i));
        }
        let current = self.current();
        let untimed = self.words.iter().filter(|w| w.start < 0.0).count();
        if untimed > 0 {
            ui.colored_label(theme::DANGER, format!("ยังไม่มีจังหวะ {untimed} คำ (สีแดง)"));
        }
        egui::ScrollArea::vertical().id_salt("words").auto_shrink(false).show(ui, |ui| {
            if let Some(first) = self.words.first().map(|w| w.start) {
                let label = if first >= 0.0 { format!("(intro {})", clock(first)) } else { "(intro)".into() };
                let resp = ui.selectable_label(self.intro, egui::RichText::new(label).size(18.0).color(theme::MUTED));
                if self.intro && scroll.is_some() {
                    resp.scroll_to_me(Some(egui::Align::Center));
                }
                if resp.clicked() {
                    (self.intro, self.sel) = (true, 0);
                    self.seek(0.0);
                }
            }
            for line in 0..self.lines.len() {
                ui.horizontal_wrapped(|ui| {
                    for i in 0..self.words.len() {
                        let w = &self.words[i];
                        if w.line != line {
                            continue;
                        }
                        let color = if current == Some(i) {
                            Color32::WHITE
                        } else if w.start < 0.0 {
                            theme::DANGER
                        } else {
                            theme::TEXT
                        };
                        let tip = if w.start < 0.0 { "ยังไม่มีจังหวะ".to_string() } else { format!("{:.2} – {:.2} วิ", w.start, w.end) };
                        let resp = {
                            let marked = self.marked.contains(&i);
                            let mut text = egui::RichText::new(&w.text).size(18.0).color(color);
                            if marked {
                                text = text.background_color(theme::GOLD.gamma_multiply(0.45));
                            }
                            ui.selectable_label(current == Some(i), text).on_hover_text(tip)
                        };
                        if scroll == Some(i) {
                            resp.scroll_to_me(Some(egui::Align::Center));
                        }
                        if resp.clicked() && !self.mark_click(ui, i) {
                            (self.sel, self.intro) = (i, false);
                            let start = self.words[i].start;
                            if start >= 0.0 {
                                self.seek(start);
                            }
                        }
                    }
                });
            }
        });
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        while let Ok(msg) = self.rx.try_recv() {
            match msg {
                Msg::Progress(label, done) => {
                    if let Some(job) = &mut self.job {
                        if job.label != label {
                            (job.label, job.since) = (label, Instant::now());
                        }
                        job.done = done;
                    }
                }
                Msg::Done(result) => {
                    self.job = None;
                    match result {
                        Ok(apply) => apply(self),
                        Err(e) => self.fail(e),
                    }
                }
            }
        }
        let ctx = ui.ctx().clone();
        if let Some(p) = ctx.input(|i| i.raw.dropped_files.first().map(|f| f.path().to_path_buf()))
            && self.job.is_none()
        {
            self.open(p);
        }
        if ctx.input(|i| i.viewport().close_requested()) && !self.closing && self.dirty() {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.ask = Some((Ask::Close, "ปิดโดยไม่บันทึก?", "งานที่ยังไม่บันทึกจะหาย".into()));
        }
        if !(self.tap && self.playing()) {
            self.release();
        }
        self.keys(&ctx);
        let idle = self.job.is_none();
        egui::Panel::bottom("status").show(ui, |ui| self.status_bar(ui));
        if self.input.is_none() {
            egui::CentralPanel::default().show(ui, |ui| {
                ui.vertical_centered(|ui| {
                    ui.add_space(ui.available_height() * 0.35);
                    ui.heading("ทำเพลงคาราโอเกะ");
                    if ui.add(egui::Button::new("เปิดไฟล์เพลง…").fill(theme::ACCENT)).clicked() {
                        self.pick_song();
                    }
                    if ui.button("เปิดจากคลัง…").clicked() {
                        self.browse_library();
                    }
                    ui.weak("หรือลากไฟล์มาวาง · MP3 / วิดีโอ / MIDI");
                });
            });
        } else {
            egui::Panel::top("song").show(ui, |ui| {
                ui.add_enabled_ui(idle, |ui| self.song_panel(ui));
            });
            if !self.hide_lyrics {
                let max = (ctx.content_rect().width() * 0.36).max(300.0);
                egui::Panel::left("lyrics").default_size(420.0).max_size(max).show(ui, |ui| {
                    ui.add_enabled_ui(idle, |ui| self.lyrics_panel(ui));
                });
            }
            egui::CentralPanel::default().show(ui, |ui| {
                ui.add_enabled_ui(idle, |ui| self.timing_panel(ui));
            });
        }
        self.browse_dialog(&ctx);
        self.question(&ctx);
        self.export_dialog(&ctx);
        if self.playing() {
            ctx.request_repaint();
        } else {
            ctx.request_repaint_after(std::time::Duration::from_millis(200));
        }
    }

    fn on_exit(&mut self) {
        self.player = None;
        let _ = std::fs::remove_dir_all(temp_dir());
    }
}

pub fn run(file: Option<PathBuf>) -> eframe::Result {
    let opts = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Ultra Karaoke Utils")
            .with_app_id("ultra-karaoke-utils")
            .with_icon(eframe::icon_data::from_png_bytes(include_bytes!("../../assets/app-icon-utils.png")).unwrap_or_default())
            .with_inner_size([1280.0, 800.0]),
        ..Default::default()
    };
    eframe::run_native(
        "Ultra Karaoke Utils",
        opts,
        Box::new(|cc| {
            let mut app = App::new(cc);
            if let Some(f) = file {
                app.open(f);
            }
            Ok(Box::new(app))
        }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mark_ranges_and_toggles() {
        let mut m = BTreeSet::new();
        mark(&mut m, 4, 2, true);
        assert_eq!(m.iter().copied().collect::<Vec<_>>(), [2, 3, 4]);
        mark(&mut m, 4, 3, false);
        mark(&mut m, 4, 7, false);
        assert_eq!(m.iter().copied().collect::<Vec<_>>(), [2, 4, 7]);
        m.clear();
        mark(&mut m, 1, 5, false);
        assert_eq!(m.iter().copied().collect::<Vec<_>>(), [1, 5]);
    }

    #[test]
    fn sara_am_keeps_one_glyph_per_char() {
        let ctx = egui::Context::default();
        crate::lyrics::ui_font(&ctx);
        let text = "ทำน้ำ|ลำบาก\nำ กขค ซ้ำ";
        let mut out = ctx.run_ui(Default::default(), |ui| {
            for wrap in [30.0, 1000.0] {
                let galley = theme::layouter(FontId::proportional(18.0), true)(ui, &text, wrap);
                let glyphs: usize = galley.rows.iter().map(|r| r.glyphs.len() + usize::from(r.ends_with_newline)).sum();
                assert_eq!(glyphs, text.chars().count(), "wrap {wrap}");
            }
        });
        out.textures_delta.clear();
    }

    #[test]
    fn solo_mutes_other_channels() {
        let track: [u8; 12] = [0, 0x90, 60, 100, 0, 0x91, 62, 100, 0, 0xFF, 0x2F, 0];
        let mut smf = b"MThd\0\0\0\x06\0\0\0\x01\0\x60MTrk\0\0\0\x0c".to_vec();
        smf.extend(track);
        let m = project::Midi::parse(&solo(&smf, 1).unwrap()).unwrap();
        assert!(m.notes[0].is_empty() && m.notes[1] == [0]);
    }
}
