//! MP3 / video songs, played by libmpv. The library is loaded at runtime, so MIDI songs work without it.

use libloading::Library;
use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
#[cfg(target_os = "android")]
use std::sync::atomic::{AtomicBool, Ordering};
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
#[cfg(target_os = "android")]
const RENDER_OPENGL_INIT_PARAMS: c_int = 2;
#[cfg(target_os = "android")]
const RENDER_OPENGL_FBO: c_int = 3;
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
    let names: &[&str] = if cfg!(windows) { &["libmpv-2.dll", "mpv-2.dll"] } else if cfg!(target_os = "android") { &["libmpv.so"] } else { &["libmpv.so.2", "libmpv.so.1"] };
    // SAFETY: the signatures above match mpv's client.h / render.h.
    unsafe {
        let lib = names.iter().find_map(|n| Library::new(n).ok()).ok_or_else(|| format!("libmpv not found ({})", names.join(" / ")))?;
        #[cfg(target_os = "android")]
        {
            // the hardware decoders and the sound output are reached through Java
            let codec = Library::new("libavcodec.so").map_err(|e| e.to_string())?;
            let set_vm: libloading::Symbol<unsafe extern "C" fn(*mut c_void, *mut c_void) -> c_int> = codec.get(b"av_jni_set_java_vm\0").map_err(|e| e.to_string())?;
            set_vm(rfd::java_vm(), std::ptr::null_mut());
        }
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

/// Why no MP3 or video can play here: libmpv is not there, or not a usable one.
pub fn missing() -> Option<String> {
    api().err()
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

/// The sound of `song` as raw 16-bit stereo in the file `to`, at most half an hour of it.
#[allow(dead_code)] // only the player's
pub fn decode(song: &str, to: &Path, rate: u32, stop: &std::sync::atomic::AtomicBool) -> Result<(), String> {
    let api = api()?;
    let song = CString::new(song).map_err(|e| e.to_string())?;
    let to = CString::new(to.to_string_lossy().as_ref()).map_err(|e| e.to_string())?;
    let rate = CString::new(rate.to_string()).map_err(|e| e.to_string())?;
    // SAFETY: a fresh handle, used only here and destroyed once at the end.
    unsafe {
        let mpv = (api.create)();
        if mpv.is_null() {
            return Err("mpv_create failed".into());
        }
        for (k, v) in [(c"config", c"no"), (c"terminal", c"no"), (c"vid", c"no"), (c"sid", c"no"), (c"ao", c"pcm"), (c"ao-pcm-waveheader", c"no"), (c"ao-pcm-file", to.as_c_str()),
            (c"audio-format", c"s16"), (c"audio-channels", c"stereo"), (c"audio-samplerate", rate.as_c_str()), (c"end", c"1800")] {
            (api.set_option)(mpv, k.as_ptr(), v.as_ptr());
        }
        let args = [c"loadfile".as_ptr(), song.as_ptr(), std::ptr::null()];
        let mut result = if (api.initialize)(mpv) >= 0 && (api.command)(mpv, args.as_ptr()) >= 0 { Ok(()) } else { Err("mpv: cannot open the file".to_string()) };
        while result.is_ok() {
            if stop.load(std::sync::atomic::Ordering::Relaxed) {
                result = Err("stopped".into());
            }
            let e = &*(api.wait_event)(mpv, 0.2);
            if e.id == EVENT_END_FILE {
                let end = &*(e.data as *const EndFile);
                if end.reason == END_REASON_ERROR {
                    result = Err(format!("mpv error {}", end.error));
                }
                break;
            }
        }
        (api.destroy)(mpv); // also writes the rest of the file
        result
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
    if key != 0 && !cfg!(target_os = "android") {
        v.push(format!("rubberband=pitch-scale={:.6}", 2f64.powf(key as f64 / 12.0)));
    }
    v.join(",")
}

/// Where mpv draws the video on Android: a texture egui can show, made once and kept.
#[cfg(target_os = "android")]
pub struct Picture {
    gl: std::sync::Arc<eframe::glow::Context>,
    pub tex: eframe::glow::Texture,
    fbo: eframe::glow::Framebuffer,
    size: [c_int; 2],
}

#[cfg(target_os = "android")]
impl Picture {
    pub fn new(gl: std::sync::Arc<eframe::glow::Context>) -> Result<Self, String> {
        use eframe::glow::{self, HasContext};
        // SAFETY: called while the window is drawn, so its GL context is current.
        unsafe {
            let (tex, fbo) = (gl.create_texture()?, gl.create_framebuffer()?);
            gl.bind_texture(glow::TEXTURE_2D, Some(tex));
            for (k, v) in [(glow::TEXTURE_MIN_FILTER, glow::LINEAR), (glow::TEXTURE_MAG_FILTER, glow::LINEAR), (glow::TEXTURE_WRAP_S, glow::CLAMP_TO_EDGE), (glow::TEXTURE_WRAP_T, glow::CLAMP_TO_EDGE)] {
                gl.tex_parameter_i32(glow::TEXTURE_2D, k, v as i32);
            }
            Ok(Self { gl, tex, fbo, size: [0, 0] })
        }
    }

    fn resize(&mut self, size: [c_int; 2]) {
        use eframe::glow::{self, HasContext};
        if self.size == size {
            return;
        }
        self.size = size;
        // SAFETY: as in `new`.
        unsafe {
            self.gl.bind_texture(glow::TEXTURE_2D, Some(self.tex));
            self.gl.tex_image_2d(glow::TEXTURE_2D, 0, glow::RGBA as i32, size[0], size[1], 0, glow::RGBA, glow::UNSIGNED_BYTE, glow::PixelUnpackData::Slice(None));
            self.gl.bind_framebuffer(glow::FRAMEBUFFER, Some(self.fbo));
            self.gl.framebuffer_texture_2d(glow::FRAMEBUFFER, glow::COLOR_ATTACHMENT0, glow::TEXTURE_2D, Some(self.tex), 0);
        }
    }
}

#[cfg(target_os = "android")]
unsafe extern "C" fn gl_proc(_: *mut c_void, name: *const c_char) -> *mut c_void {
    #[link(name = "EGL")]
    unsafe extern "C" {
        fn eglGetProcAddress(name: *const c_char) -> *mut c_void;
    }
    unsafe { eglGetProcAddress(name) }
}

#[cfg(target_os = "android")]
fn ca_file() -> PathBuf {
    std::env::temp_dir().join("cacert.pem")
}

/// Put the certificates this Android trusts into the one file mpv wants for https. Once per start.
#[cfg(target_os = "android")]
fn certificates() {
    static DONE: std::sync::Once = std::sync::Once::new();
    DONE.call_once(|| {
        // Android 14 and later update them apart from the system
        let dir = ["/apex/com.android.conscrypt/cacerts", "/system/etc/security/cacerts"].into_iter().find_map(|d| std::fs::read_dir(d).ok());
        let pem: Vec<u8> = dir.into_iter().flatten().flatten().filter_map(|f| std::fs::read(f.path()).ok()).flat_map(|mut c| { c.push(b'\n'); c }).collect();
        if let Err(e) = std::fs::write(ca_file(), pem) {
            eprintln!("cacert.pem: {e}");
        }
    });
}

/// libmpv trusts only the root certificates already in Windows' store. A new Windows lacks Google's until
/// one of its own functions connects there, so make one do that.
#[cfg(windows)]
fn certificates() {
    let url: Vec<u16> = "https://manifest.googlevideo.com/\0".encode_utf16().collect();
    let mut file = [0u16; 260];
    // SAFETY: a zero-ended string, and the length of the buffer. The page itself does not matter.
    unsafe { windows_sys::Win32::System::Com::Urlmon::URLDownloadToCacheFileW(std::ptr::null_mut(), url.as_ptr(), file.as_mut_ptr(), file.len() as u32, 0, std::ptr::null_mut()) };
}

/// The window is gone, and its GL context with it.
#[cfg(target_os = "android")]
pub static HIDDEN: AtomicBool = AtomicBool::new(false);

/// The mpv of the playing file.
#[cfg(target_os = "android")]
static OPEN: std::sync::Mutex<Option<usize>> = std::sync::Mutex::new(None);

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
    /// Something was heard or seen.
    started: bool,
    /// The streams of a YouTube song, while they are looked up.
    #[cfg(target_os = "android")]
    stream: Option<std::sync::mpsc::Receiver<Result<(String, Option<String>), String>>>,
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
        let mut m = Media { api, mpv, render: std::ptr::null_mut(), transpose: 0, speed: 1.0, side: Side::Both, vocal: None, mix_from: 0.0, tracks: Vec::new(), track: 1, prefer: (Side::Both, 1), failed: None, started: false,
            #[cfg(target_os = "android")]
            stream: None,
        };
        #[cfg(target_os = "android")]
        for (k, v) in [
            // warnings go to logcat
            (c"terminal", c"yes"),
            (c"input-terminal", c"no"),
            (c"msg-level", c"all=warn"),
            (c"profile", c"fast"), // a TV's graphics chip has no power to spare
            (c"hwdec", c"mediacodec-copy"),
            (c"ao", c"audiotrack,opensles"),
            (c"ytdl", c"no"),
            (c"demuxer-max-bytes", c"32MiB"), // of 150, on a TV with 2 GB
            (c"demuxer-max-back-bytes", c"16MiB"),
        ] {
            unsafe { (api.set_option)(mpv, k.as_ptr(), v.as_ptr()) };
        }
        for (k, v) in [
            ("config", "no"),
            #[cfg(not(target_os = "android"))]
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
        if path.starts_with("https://") && !cfg!(target_os = "android") {
            #[cfg(windows)]
            std::thread::spawn(certificates); // done long before yt-dlp has found the streams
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
        #[cfg(target_os = "android")]
        if HIDDEN.load(Ordering::Relaxed) {
            m.set(c"vid", "no"); // `draw` turns it on
        } else {
            m.renderer()?;
        }
        #[cfg(not(target_os = "android"))]
        m.renderer()?;
        m.set_volume(volume);
        #[cfg(target_os = "android")]
        {
            *OPEN.lock().unwrap() = Some(mpv as usize);
        }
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
        #[cfg(target_os = "android")]
        if path.starts_with("https://") {
            let (tx, rx) = std::sync::mpsc::channel();
            let url = path.to_string();
            std::thread::spawn(move || {
                certificates();
                tx.send(crate::youtube::stream(&url))
            });
            m.stream = Some(rx);
            return Ok(m);
        }
        m.load(path)?;
        Ok(m)
    }

    /// Make what mpv draws with. On Android the window's GL context must be current.
    fn renderer(&mut self) -> Result<(), String> {
        #[cfg(target_os = "android")]
        let mut gl_init: [*mut c_void; 2] = [gl_proc as *mut c_void, std::ptr::null_mut()]; // mpv_opengl_init_params
        #[cfg(target_os = "android")]
        let mut params = [
            RenderParam { kind: RENDER_API_TYPE, data: c"opengl".as_ptr() as *mut c_void },
            RenderParam { kind: RENDER_OPENGL_INIT_PARAMS, data: gl_init.as_mut_ptr().cast() },
            RenderParam { kind: 0, data: std::ptr::null_mut() },
        ];
        #[cfg(not(target_os = "android"))]
        let mut params = [
            RenderParam { kind: RENDER_API_TYPE, data: c"sw".as_ptr() as *mut c_void },
            RenderParam { kind: 0, data: std::ptr::null_mut() },
        ];
        if unsafe { (self.api.render_create)(&mut self.render, self.mpv, params.as_mut_ptr()) } < 0 {
            return Err("mpv: video renderer failed".into());
        }
        Ok(())
    }

    /// The window is going away, and its GL context with it: only the sound goes on. `draw` brings the picture back.
    #[cfg(target_os = "android")]
    pub fn hide(&mut self) {
        self.set(c"vid", "no");
        if !self.render.is_null() {
            // SAFETY: made by `renderer`, with the same GL context still current.
            unsafe { (self.api.render_free)(self.render) };
            self.render = std::ptr::null_mut();
        }
    }

    fn load(&self, path: &str) -> Result<(), String> {
        let file = CString::new(path).map_err(|e| e.to_string())?;
        let args = [c"loadfile".as_ptr(), file.as_ptr(), std::ptr::null()];
        if unsafe { (self.api.command)(self.mpv, args.as_ptr()) } < 0 {
            return Err("mpv: cannot open the file".into());
        }
        Ok(())
    }

    /// Start a YouTube song once its streams are known.
    #[cfg(target_os = "android")]
    fn poll_stream(&mut self) {
        let Some(Ok(found)) = self.stream.as_ref().map(|rx| rx.try_recv()) else { return };
        self.stream = None;
        self.set(c"tls-ca-file", &ca_file().to_string_lossy());
        let started = found.and_then(|(video, audio)| {
            if let Some(audio) = audio.and_then(|a| CString::new(a).ok()) {
                let args = [c"change-list".as_ptr(), c"audio-files".as_ptr(), c"append".as_ptr(), audio.as_ptr(), std::ptr::null()];
                unsafe { (self.api.command)(self.mpv, args.as_ptr()) };
            }
            self.load(&video)
        });
        if let Err(e) = &started {
            eprintln!("youtube: {e}");
        }
        self.failed = started.err();
    }

    /// Pause from any thread, when the app is left.
    #[cfg(target_os = "android")]
    pub fn pause_any() {
        let open = OPEN.lock().unwrap();
        if let (Ok(api), Some(mpv)) = (api(), *open) {
            // SAFETY: `drop` takes the handle out of OPEN before it destroys it.
            unsafe { (api.set_property)(mpv as Handle, c"pause".as_ptr(), c"yes".as_ptr()) };
        }
    }

    fn set(&self, name: &CStr, value: &str) {
        if let Ok(v) = CString::new(value) {
            let r = unsafe { (self.api.set_property)(self.mpv, name.as_ptr(), v.as_ptr()) };
            if r < 0 && cfg!(target_os = "android") {
                eprintln!("mpv: {name:?}={value}: error {r}"); // into logcat: that libmpv lacks some filters
            }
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
        // no rubberband in the Android build of libmpv
        #[cfg(target_os = "android")]
        self.set(c"pitch", &format!("{:.6}", 2f64.powf(self.transpose as f64 / 12.0)));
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
        #[cfg(target_os = "android")]
        self.poll_stream();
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
        if self.error().is_some() {
            return true;
        }
        let end = self.get(c"eof-reached").as_deref() == Some("yes");
        // at the end too: a paused song moved there has not failed, though nobody asked before
        self.started |= self.elapsed() > 0.0;
        if end && !self.started {
            // mpv calls streams it could not open the end of the song
            self.failed = Some("mpv: no stream could be opened".into());
        }
        end
    }

    /// Draw the newest video frame into `to`: its size, or `None` when nothing changed. Audio files never have one.
    #[cfg(target_os = "android")]
    pub fn draw(&mut self, to: &mut Picture) -> Option<[usize; 2]> {
        use eframe::glow::{self, HasContext};
        if self.render.is_null() {
            if let Err(e) = self.renderer() {
                eprintln!("{e}");
                return None;
            }
            self.set(c"vid", "auto");
        }
        if unsafe { (self.api.render_update)(self.render) } & 1 == 0 {
            return None;
        }
        let (w, h) = (self.num(c"dwidth"), self.num(c"dheight"));
        if w < 1.0 || h < 1.0 {
            return None;
        }
        let k = (1920.0 / w).min(1.0);
        let size = [((w * k) as c_int).max(2), ((h * k) as c_int).max(2)];
        to.resize(size);
        let mut fbo: [c_int; 4] = [to.fbo.0.get() as c_int, size[0], size[1], 0]; // mpv_opengl_fbo
        let mut block: c_int = 0; // never stall the UI thread
        let mut params = [
            RenderParam { kind: RENDER_OPENGL_FBO, data: fbo.as_mut_ptr().cast() },
            RenderParam { kind: RENDER_BLOCK_FOR_TARGET_TIME, data: (&mut block as *mut c_int).cast() },
            RenderParam { kind: 0, data: std::ptr::null_mut() },
        ];
        // SAFETY: called while the window is drawn, so its GL context is current; egui draws into framebuffer 0.
        let ok = unsafe { (self.api.render)(self.render, params.as_mut_ptr()) } >= 0;
        unsafe { to.gl.bind_framebuffer(glow::FRAMEBUFFER, None) };
        ok.then_some(size.map(|n| n as usize))
    }

    /// A new video frame as opaque RGBA, if there is one. Audio files never have one.
    pub fn frame(&mut self) -> Option<([usize; 2], Vec<u8>)> {
        if unsafe { (self.api.render_update)(self.render) } & 1 == 0 {
            return None;
        }
        self.redraw()
    }

    /// The frame that is up now, new or not: mpv stops announcing one that was not fetched within 200 ms.
    pub fn redraw(&mut self) -> Option<([usize; 2], Vec<u8>)> {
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
        #[cfg(target_os = "android")]
        OPEN.lock().unwrap().take_if(|m| *m == self.mpv as usize);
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

        // opened late, as the streams of YouTube are
        let mut late = Media::open("edl://!new_stream;!no_clip;!delay_open,media_type=audio;/nonexistent.wav,length=5", None, 0.0).unwrap();
        wait("late error", || late.done());
        assert_eq!(late.error().as_deref(), Some("mpv: no stream could be opened"));

        let mut bad = Media::open("/nonexistent.mp3", None, 0.0).unwrap();
        wait("error", || bad.error().is_some());
    }

    /// Paused, moved to its end and played again, a song is no failure.
    #[test]
    fn plays_again_from_the_end() {
        let file = std::env::temp_dir().join(format!("uk-end-{}.mp3", std::process::id()));
        let made = std::process::Command::new("ffmpeg").args(["-v", "error", "-y", "-f", "lavfi", "-i", "sine=d=20"]).arg(&file).status().is_ok_and(|s| s.success());
        if !made || missing().is_some() {
            return;
        }
        let mut m = Media::open(&file.to_string_lossy(), None, 1.0).unwrap();
        m.set_playing(false);
        let wait = |m: &mut Media, what: &str, ok: &dyn Fn(&mut Media) -> bool| {
            let t0 = Instant::now();
            while !ok(m) {
                assert!(t0.elapsed() < Duration::from_secs(8), "{what}");
                std::thread::sleep(Duration::from_millis(20));
            }
        };
        wait(&mut m, "opens", &|m| m.duration() > 0.0);
        std::thread::sleep(Duration::from_millis(300));
        // nothing asks `done` until the song is at its end
        m.seek_secs(30.0);
        wait(&mut m, "gets to the end", &|m| m.get(c"eof-reached").as_deref() == Some("yes"));
        std::thread::sleep(Duration::from_millis(300));
        assert!(m.done());
        m.seek_secs(0.0);
        m.set_playing(true);
        wait(&mut m, "plays again", &|m| !m.done() && m.playing() && m.elapsed() > 0.2);
        assert_eq!(m.error(), None);
        let _ = std::fs::remove_file(file);
    }
}
