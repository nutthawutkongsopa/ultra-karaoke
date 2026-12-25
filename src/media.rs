//! MP3 / video songs, played by libmpv. The library is loaded at runtime, so MIDI songs work without it.

use libloading::Library;
use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

/// Lyric clock of a media song: `.cur` ticks as for NCN at a fixed 120 BPM, i.e. 48 per second.
pub const PPQ: u32 = 24;
const TICKS_PER_SEC: f64 = 48.0;

pub const AUDIO_EXTS: [&str; 4] = ["mp3", "ogg", "m4a", "flac"];
pub const VIDEO_EXTS: [&str; 10] = ["mp4", "mkv", "avi", "mpg", "mpeg", "vob", "wmv", "mov", "webm", "dat"];

type Handle = *mut c_void;

#[repr(C)]
struct Event {
    id: c_int,
    error: c_int,
    userdata: u64,
    data: *const c_void,
}

#[repr(C)]
struct EndFile {
    reason: c_int,
    error: c_int,
}

#[repr(C)]
struct RenderParam {
    kind: c_int,
    data: *mut c_void,
}

const EVENT_NONE: c_int = 0;
const EVENT_END_FILE: c_int = 7;
const EVENT_FILE_LOADED: c_int = 8;
const END_REASON_ERROR: c_int = 4;
const RENDER_API_TYPE: c_int = 1;
const RENDER_BLOCK_FOR_TARGET_TIME: c_int = 12;
const RENDER_SW_SIZE: c_int = 17;
const RENDER_SW_FORMAT: c_int = 18;
const RENDER_SW_STRIDE: c_int = 19;
const RENDER_SW_POINTER: c_int = 20;

struct Api {
    create: unsafe extern "C" fn() -> Handle,
    set_option: unsafe extern "C" fn(Handle, *const c_char, *const c_char) -> c_int,
    initialize: unsafe extern "C" fn(Handle) -> c_int,
    command: unsafe extern "C" fn(Handle, *const *const c_char) -> c_int,
    set_property: unsafe extern "C" fn(Handle, *const c_char, *const c_char) -> c_int,
    get_property: unsafe extern "C" fn(Handle, *const c_char) -> *mut c_char,
    free: unsafe extern "C" fn(*mut c_void),
    wait_event: unsafe extern "C" fn(Handle, f64) -> *const Event,
    destroy: unsafe extern "C" fn(Handle),
    render_create: unsafe extern "C" fn(*mut Handle, Handle, *mut RenderParam) -> c_int,
    render_update: unsafe extern "C" fn(Handle) -> u64,
    render: unsafe extern "C" fn(Handle, *mut RenderParam) -> c_int,
    render_free: unsafe extern "C" fn(Handle),
    _lib: Library,
}

fn load_api() -> Result<Api, String> {
    let names: &[&str] = if cfg!(windows) { &["libmpv-2.dll", "mpv-2.dll"] } else { &["libmpv.so.2", "libmpv.so.1"] };
    // SAFETY: the signatures above match mpv's client.h / render.h.
    unsafe {
        let lib = names.iter().find_map(|n| Library::new(n).ok()).ok_or_else(|| format!("libmpv not found ({})", names.join(" / ")))?;
        macro_rules! sym {
            ($n:literal) => {
                *lib.get($n).map_err(|e| format!("libmpv: {e}"))?
            };
        }
        Ok(Api {
            create: sym!(b"mpv_create\0"),
            set_option: sym!(b"mpv_set_option_string\0"),
            initialize: sym!(b"mpv_initialize\0"),
            command: sym!(b"mpv_command\0"),
            set_property: sym!(b"mpv_set_property_string\0"),
            get_property: sym!(b"mpv_get_property_string\0"),
            free: sym!(b"mpv_free\0"),
            wait_event: sym!(b"mpv_wait_event\0"),
            destroy: sym!(b"mpv_terminate_destroy\0"),
            render_create: sym!(b"mpv_render_context_create\0"),
            render_update: sym!(b"mpv_render_context_update\0"),
            render: sym!(b"mpv_render_context_render\0"),
            render_free: sym!(b"mpv_render_context_free\0"),
            _lib: lib,
        })
    }
}

fn api() -> Result<&'static Api, String> {
    static API: OnceLock<Result<Api, String>> = OnceLock::new();
    API.get_or_init(load_api).as_ref().map_err(Clone::clone)
}

/// yt-dlp put next to the player (the way libmpv is on Windows); `None` = the one on PATH.
pub fn bundled_ytdlp() -> Option<PathBuf> {
    let name = if cfg!(windows) { "yt-dlp.exe" } else { "yt-dlp" };
    Some(std::env::current_exe().ok()?.with_file_name(name)).filter(|p| p.is_file())
}

/// Title and artist from the file's own tags ("" where it has none, or without libmpv).
pub fn tags(path: &Path) -> (String, String) {
    read_tags(path).unwrap_or_default()
}

fn read_tags(path: &Path) -> Option<(String, String)> {
    let api = api().ok()?;
    let file = CString::new(path.to_str()?).ok()?;
    // SAFETY: a fresh handle, used only here and destroyed once at the end.
    unsafe {
        let mpv = (api.create)();
        if mpv.is_null() {
            return None;
        }
        for (k, v) in [(c"config", c"no"), (c"terminal", c"no"), (c"vo", c"null"), (c"ao", c"null"), (c"pause", c"yes"), (c"audio-display", c"no")] {
            (api.set_option)(mpv, k.as_ptr(), v.as_ptr());
        }
        let args = [c"loadfile".as_ptr(), file.as_ptr(), std::ptr::null()];
        let mut loaded = (api.initialize)(mpv) >= 0 && (api.command)(mpv, args.as_ptr()) >= 0;
        // a broken file ends at once; the limit is for a drive that hangs
        let limit = Instant::now() + Duration::from_secs(5);
        while loaded {
            match (*(api.wait_event)(mpv, 0.5)).id {
                EVENT_FILE_LOADED => break,
                EVENT_END_FILE => loaded = false,
                _ => loaded = Instant::now() < limit,
            }
        }
        let get = |name: &CStr| {
            let p = (api.get_property)(mpv, name.as_ptr());
            if p.is_null() {
                return String::new();
            }
            let s = CStr::from_ptr(p).to_string_lossy().into_owned();
            (api.free)(p.cast());
            thai_tag(s.trim())
        };
        let found = loaded.then(|| (get(c"metadata/by-key/title"), get(c"metadata/by-key/artist")));
        (api.destroy)(mpv);
        found
    }
}

/// Old Thai MP3s hold TIS-620 in tags marked Latin-1, which come out as "à¾Å§". Three such letters
/// in a row do not happen in European names.
fn thai_tag(s: &str) -> String {
    let high = |c: &char| ('\u{a1}'..='\u{fb}').contains(c);
    let latin: Option<Vec<u8>> = s.chars().map(|c| u8::try_from(c).ok()).collect();
    match latin {
        Some(b) if s.chars().collect::<Vec<_>>().windows(3).any(|w| w.iter().all(high)) => crate::ncn::thai(&b),
        _ => s.to_string(),
    }
}

/// Which side of the stereo pair is heard: karaoke discs keep the guide vocal on one side.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub enum Side {
    #[default]
    Both,
    Left,
    Right,
}

impl Side {
    pub fn next(self) -> Self {
        match self {
            Side::Both => Side::Left,
            Side::Left => Side::Right,
            Side::Right => Side::Both,
        }
    }
}

/// mpv audio filter chain for a vocal side and a key change in semitones ("" = none).
fn filters(side: Side, key: i32) -> String {
    let mut v = Vec::new();
    match side {
        Side::Both => {}
        Side::Left => v.push("lavfi=[pan=stereo|c0=c0|c1=c0]".to_string()),
        Side::Right => v.push("lavfi=[pan=stereo|c0=c1|c1=c1]".to_string()),
    }
    if key != 0 {
        v.push(format!("rubberband=pitch-scale={:.6}", 2f64.powf(key as f64 / 12.0)));
    }
    v.join(",")
}

/// One playing file.
pub struct Media {
    api: &'static Api,
    mpv: Handle,
    render: Handle,
    pub transpose: i32,
    pub speed: f64,
    pub side: Side,
    /// Guide vocal level in percent of a two-track song; `None` = a single track.
    pub vocal: Option<u8>,
    /// Where the current two-track mix starts, in seconds.
    mix_from: f64,
    /// Names of the file's audio tracks once it has loaded (empty for a two-track song).
    pub tracks: Vec<String>,
    /// The audio track heard, from 1.
    pub track: usize,
    /// What to pick once loaded: a side for a one-track file, a track number for the others.
    prefer: (Side, usize),
    failed: Option<String>,
}

impl Media {
    /// `vocal`: a second track holding the guide vocal and the percentage to mix it in at.
    pub fn open(path: &str, vocal: Option<(&str, u8)>, volume: f32) -> Result<Self, String> {
        let api = api()?;
        // SAFETY: a fresh handle, used only from this thread.
        let mpv = unsafe { (api.create)() };
        if mpv.is_null() {
            return Err("mpv_create failed".into());
        }
        let mut m = Media { api, mpv, render: std::ptr::null_mut(), transpose: 0, speed: 1.0, side: Side::Both, vocal: None, mix_from: 0.0, tracks: Vec::new(), track: 1, prefer: (Side::Both, 1), failed: None };
        for (k, v) in [
            ("config", "no"),
            ("terminal", "no"),
            ("vo", "libmpv"),
            ("keep-open", "yes"),
            ("audio-display", "no"), // cover art is not a video
            ("volume-max", "150"),
        ]
        .into_iter()
        // CI machines have no sound device, and playback would never start there
        .chain(cfg!(test).then_some(("ao", "null")))
        {
            let (k, v) = (CString::new(k).unwrap(), CString::new(v).unwrap());
            unsafe { (api.set_option)(mpv, k.as_ptr(), v.as_ptr()) };
        }
        if path.starts_with("https://") {
            // `ytdl` is off by default in libmpv. HLS first: YouTube refuses mpv the plain files (HTTP 403).
            // Frames are drawn by the CPU, so no 4K streams.
            let format = "bv[protocol^=m3u8][height<=?1080]+ba[protocol^=m3u8]/bv[height<=?1080]+ba/b";
            let mut opts = vec![("ytdl", "yes".to_string()), ("ytdl-format", format.to_string())];
            if let Some(p) = bundled_ytdlp() {
                let p = p.to_string_lossy();
                opts.push(("script-opts", format!("ytdl_hook-ytdl_path=%{}%{p}", p.len()))); // %length% quotes the path
            }
            for (k, v) in opts {
                let (k, v) = (CString::new(k).unwrap(), CString::new(v).map_err(|e| e.to_string())?);
                unsafe { (api.set_option)(mpv, k.as_ptr(), v.as_ptr()) };
            }
        }
        if unsafe { (api.initialize)(mpv) } < 0 {
            return Err("mpv_initialize failed".into());
        }
        let mut params = [
            RenderParam { kind: RENDER_API_TYPE, data: c"sw".as_ptr() as *mut c_void },
            RenderParam { kind: 0, data: std::ptr::null_mut() },
        ];
        if unsafe { (api.render_create)(&mut m.render, mpv, params.as_mut_ptr()) } < 0 {
            return Err("mpv: video renderer failed".into());
        }
        m.set_volume(volume);
        if let Some((track, level)) = vocal {
            // a command, not the list option: paths may hold the list separator
            let track = CString::new(track).map_err(|e| e.to_string())?;
            let args = [c"change-list".as_ptr(), c"audio-files".as_ptr(), c"append".as_ptr(), track.as_ptr(), std::ptr::null()];
            if unsafe { (api.command)(mpv, args.as_ptr()) } < 0 {
                return Err("mpv: cannot add the vocal track".into());
            }
            m.vocal = Some(level.min(100));
            m.set_mix();
        }
        let file = CString::new(path).map_err(|e| e.to_string())?;
        let args = [c"loadfile".as_ptr(), file.as_ptr(), std::ptr::null()];
        if unsafe { (api.command)(mpv, args.as_ptr()) } < 0 {
            return Err("mpv: cannot open the file".into());
        }
        Ok(m)
    }

    fn set(&self, name: &CStr, value: &str) {
        if let Ok(v) = CString::new(value) {
            unsafe { (self.api.set_property)(self.mpv, name.as_ptr(), v.as_ptr()) };
        }
    }

    fn get(&self, name: &CStr) -> Option<String> {
        unsafe {
            let p = (self.api.get_property)(self.mpv, name.as_ptr());
            if p.is_null() {
                return None;
            }
            let s = CStr::from_ptr(p).to_string_lossy().into_owned();
            (self.api.free)(p.cast());
            Some(s)
        }
    }

    fn num(&self, name: &CStr) -> f64 {
        self.get(name).and_then(|s| s.parse().ok()).unwrap_or(0.0)
    }

    pub fn playing(&self) -> bool {
        self.get(c"pause").as_deref() == Some("no")
    }

    pub fn set_playing(&self, on: bool) {
        self.set(c"pause", if on { "no" } else { "yes" });
    }

    /// Seconds into the file.
    pub fn elapsed(&self) -> f64 {
        self.num(c"time-pos")
    }

    pub fn duration(&self) -> f64 {
        self.num(c"duration")
    }

    /// Lyric position (see `PPQ`).
    pub fn tick(&self) -> u32 {
        (self.elapsed() * TICKS_PER_SEC).max(0.0) as u32
    }

    pub fn end_tick(&self) -> u32 {
        (self.duration() * TICKS_PER_SEC) as u32
    }

    pub fn seek(&mut self, tick: u32) {
        self.seek_secs(tick as f64 / TICKS_PER_SEC);
    }

    fn seek_secs(&mut self, secs: f64) {
        if self.vocal.is_some() {
            self.mix_from = secs;
            self.set_mix();
        }
        self.set(c"time-pos", &format!("{secs:.3}"));
    }

    pub fn set_volume(&self, v: f32) {
        self.set(c"volume", &format!("{:.1}", v * 100.0));
    }

    /// Tempo factor; mpv keeps the pitch.
    pub fn set_speed(&mut self, s: f64) {
        self.speed = s;
        self.set(c"speed", &format!("{s:.3}"));
    }

    pub fn set_transpose(&mut self, t: i32) {
        self.transpose = t.clamp(-12, 12);
        self.set(c"af", &filters(self.side, self.transpose));
    }

    pub fn set_side(&mut self, side: Side) {
        self.side = side;
        self.set(c"af", &filters(self.side, self.transpose));
    }

    /// The last choice of the singer, applied when the file has loaded.
    pub fn prefer(&mut self, side: Side, track: usize) {
        self.prefer = (side, track);
    }

    pub fn set_track(&mut self, n: usize) {
        self.track = n;
        self.set(c"aid", &n.to_string());
    }

    fn loaded(&mut self) {
        if self.vocal.is_some() {
            return;
        }
        let prop = |i: usize, p: &str| CString::new(format!("track-list/{i}/{p}")).ok().and_then(|n| self.get(&n));
        let count = self.num(c"track-list/count") as usize;
        self.tracks = (0..count)
            .filter(|&i| prop(i, "type").as_deref() == Some("audio"))
            .map(|i| prop(i, "title").or_else(|| prop(i, "lang")).unwrap_or_default())
            .collect();
        let (side, track) = self.prefer;
        if self.tracks.len() < 2 {
            if side != Side::Both {
                self.set_side(side);
            }
        } else if (2..=self.tracks.len()).contains(&track) {
            self.set_track(track);
        }
    }

    /// Mix the second track under the first at `level` percent.
    pub fn set_vocal(&mut self, level: u8) {
        self.vocal = Some(level.min(100));
        // the new mix restarts both tracks, so it has to be told where from
        self.seek_secs(self.elapsed());
    }

    /// A video seek lands on a keyframe while the vocal file seeks exactly, and the mix ignores
    /// timestamps: cut or pad both tracks to start at `mix_from`.
    fn set_mix(&self) {
        let Some(level) = self.vocal else { return };
        // first_pts counts input samples, so the rate is fixed in a step of its own
        let align = format!("aresample=48000,aresample=48000:async=1:min_hard_comp=0.001:first_pts={}", (self.mix_from * 48000.0).round() as i64);
        let gain = level as f32 / 100.0;
        self.set(c"lavfi-complex", &format!("[aid1]{align}[a];[aid2]{align},volume={gain:.2}[v];[a][v]amix=inputs=2:normalize=0[ao]"));
    }

    /// The reason playback failed, once mpv has reported one.
    pub fn error(&mut self) -> Option<String> {
        loop {
            // SAFETY: the event is valid until the next wait_event on this handle.
            let e = unsafe { &*(self.api.wait_event)(self.mpv, 0.0) };
            match e.id {
                EVENT_NONE => return self.failed.clone(),
                EVENT_FILE_LOADED => self.loaded(),
                EVENT_END_FILE if !e.data.is_null() => {
                    let end = unsafe { &*(e.data as *const EndFile) };
                    if end.reason == END_REASON_ERROR {
                        self.failed = Some(format!("mpv error {}", end.error));
                    }
                }
                _ => {}
            }
        }
    }

    pub fn done(&mut self) -> bool {
        self.error().is_some() || self.get(c"eof-reached").as_deref() == Some("yes")
    }

    /// A new video frame as opaque RGBA, if there is one. Audio files never have one.
    pub fn frame(&mut self) -> Option<([usize; 2], Vec<u8>)> {
        if unsafe { (self.api.render_update)(self.render) } & 1 == 0 {
            return None;
        }
        let (w, h) = (self.num(c"dwidth"), self.num(c"dheight"));
        if w < 1.0 || h < 1.0 {
            return None;
        }
        // shortcut: software rendering capped at 1920 px wide; use mpv's OpenGL render API if 4K video matters
        let k = (1920.0 / w).min(1.0);
        let mut size = [((w * k) as c_int).max(2), ((h * k) as c_int).max(2)];
        let mut stride = size[0] as usize * 4;
        let mut px = vec![0u8; stride * size[1] as usize];
        let mut block: c_int = 0; // never stall the UI thread
        let mut params = [
            RenderParam { kind: RENDER_SW_SIZE, data: size.as_mut_ptr().cast() },
            RenderParam { kind: RENDER_SW_FORMAT, data: c"rgb0".as_ptr() as *mut c_void },
            RenderParam { kind: RENDER_SW_STRIDE, data: (&mut stride as *mut usize).cast() },
            RenderParam { kind: RENDER_SW_POINTER, data: px.as_mut_ptr().cast() },
            RenderParam { kind: RENDER_BLOCK_FOR_TARGET_TIME, data: (&mut block as *mut c_int).cast() },
            RenderParam { kind: 0, data: std::ptr::null_mut() },
        ];
        if unsafe { (self.api.render)(self.render, params.as_mut_ptr()) } < 0 {
            return None;
        }
        px.iter_mut().skip(3).step_by(4).for_each(|a| *a = 255);
        Some(([size[0] as usize, size[1] as usize], px))
    }
}

impl Drop for Media {
    fn drop(&mut self) {
        // SAFETY: the render context must go before its mpv handle.
        unsafe {
            if !self.render.is_null() {
                (self.api.render_free)(self.render);
            }
            (self.api.destroy)(self.mpv);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filter_chain() {
        assert_eq!(filters(Side::Both, 0), "");
        assert_eq!(filters(Side::Left, 12), "lavfi=[pan=stereo|c0=c0|c1=c0],rubberband=pitch-scale=2.000000");
    }

    #[test]
    fn thai_tags() {
        assert_eq!(thai_tag("à¾Å§ 1"), "เพลง 1");
        for s in ["Beyoncé", "เพลง", "Song", ""] {
            assert_eq!(thai_tag(s), s);
        }
    }

    /// Tags of files made with ffmpeg; skipped where it or libmpv is missing.
    #[test]
    fn file_tags() {
        if api().is_err() {
            return;
        }
        for ext in ["mp3", "m4a", "mp4", "mkv"] {
            let f = std::env::temp_dir().join(format!("uk-tags-{}.{ext}", std::process::id()));
            let made = std::process::Command::new("ffmpeg")
                .args(["-v", "error", "-y", "-f", "lavfi", "-i", "sine=d=1", "-metadata", "title=ซมซาน", "-metadata", "artist=โลโซ"])
                .arg(&f)
                .status()
                .is_ok_and(|s| s.success());
            if made {
                assert_eq!(tags(&f), ("ซมซาน".into(), "โลโซ".into()), "{ext}");
                std::fs::remove_file(f).unwrap();
            }
        }
        assert_eq!(tags(Path::new("/nonexistent.mp3")), Default::default());
    }

    fn wait(what: &str, mut ok: impl FnMut() -> bool) {
        let t = Instant::now();
        while !ok() {
            assert!(t.elapsed() < Duration::from_secs(10), "timed out: {what}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Real playback of a generated silent WAV; skipped where libmpv is not installed.
    #[test]
    fn play_seek_filter_and_end() {
        if let Err(e) = api() {
            eprintln!("skipped: {e}");
            return;
        }
        let (rate, secs) = (8000u32, 4u32);
        let data = rate * secs * 4;
        let mut wav = b"RIFF".to_vec();
        wav.extend((36 + data).to_le_bytes());
        wav.extend(b"WAVEfmt ");
        for v in [16u32, 0x0002_0001, rate, rate * 4, 0x0010_0004] {
            wav.extend(v.to_le_bytes());
        }
        wav.extend(b"data");
        wav.extend(data.to_le_bytes());
        wav.resize(wav.len() + data as usize, 0);
        let path = std::env::temp_dir().join(format!("uk-media-{}.wav", std::process::id()));
        std::fs::write(&path, wav).unwrap();

        let mut m = Media::open(path.to_str().unwrap(), None, 0.0).unwrap();
        // mpv drops a seek sent before playback has really started
        wait("open", || m.duration() > 3.9 && m.playing() && m.elapsed() > 0.05);
        m.set_transpose(2);
        m.set_side(Side::Right);
        assert!(m.get(c"af").unwrap().contains("rubberband"), "mpv rejected the filter chain");
        m.set_speed(1.5);
        m.set_playing(false);
        assert!(!m.playing());
        m.seek(PPQ * 2 * 3); // 3 s
        wait("seek", || (m.elapsed() - 3.0).abs() < 0.3);
        assert!(!m.done() && m.frame().is_none());
        m.set_playing(true);
        wait("end", || m.done());
        assert_eq!(m.error(), None);

        // two tracks: the mix builds and its level changes while playing
        let p = path.to_str().unwrap();
        let mut two = Media::open(p, Some((p, 50)), 0.0).unwrap();
        wait("two tracks", || two.duration() > 3.9 && two.elapsed() > 0.1);
        assert_eq!(two.num(c"track-list/count"), 2.0);
        two.set_vocal(0);
        let at = two.elapsed();
        wait("still playing after the level change", || two.elapsed() > at + 0.3);
        assert_eq!((two.vocal, two.error()), (Some(0), None));
        // a seek restarts both tracks of the mix from the same place
        two.seek(PPQ * 2);
        assert!(two.get(c"lavfi-complex").unwrap().contains("first_pts=48000"));
        wait("seek in the mix", || two.elapsed() > 1.1 && two.elapsed() < 3.0);
        assert_eq!(two.error(), None);
        std::fs::remove_file(path).unwrap();

        // a file with two audio tracks (made with ffmpeg, where there is one)
        let mka = std::env::temp_dir().join(format!("uk-media-{}.mka", std::process::id()));
        let made = std::process::Command::new("ffmpeg")
            .args(["-v", "error", "-y", "-f", "lavfi", "-i", "sine=d=4", "-f", "lavfi", "-i", "sine=f=300:d=4", "-map", "0", "-map", "1"])
            .arg(&mka)
            .status()
            .is_ok_and(|s| s.success());
        if made {
            let mut m = Media::open(mka.to_str().unwrap(), None, 0.0).unwrap();
            m.prefer(Side::Left, 2);
            wait("tracks", || m.error().is_none() && m.tracks.len() == 2);
            wait("second track", || m.get(c"current-tracks/audio/id").as_deref() == Some("2"));
            // the side is for one-track files only
            assert_eq!((m.track, m.side), (2, Side::Both));
            m.set_track(1);
            wait("first track", || m.get(c"current-tracks/audio/id").as_deref() == Some("1"));
            std::fs::remove_file(mka).unwrap();
        }

        let mut bad = Media::open("/nonexistent.mp3", None, 0.0).unwrap();
        wait("error", || bad.error().is_some());
    }
}
