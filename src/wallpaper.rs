//! An HTML page as the stage's background, live and moving with the music. A browser without a window plays it
//! and sends its pictures, on Android a WebView (`Wallpaper.kt` of the app); the page gets what Wallpaper Engine
//! would tell it about the sound.

#[cfg(not(target_os = "android"))]
use crate::browser::{self, Page};
use crate::spectrum::{self, Levels};
use egui::ColorImage;
use serde_json::Value;
#[cfg(not(target_os = "android"))]
use serde_json::json;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
#[cfg(not(target_os = "android"))]
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// Between two pictures, and between two times the page hears something.
pub const STEP: Duration = Duration::from_millis(33);
#[cfg(not(target_os = "android"))]
/// Not asked for this long, the page stops: a video covers it, or the window is minimized.
const IDLE: Duration = Duration::from_secs(3);

pub fn is_html(p: &Path) -> bool {
    p.extension().is_some_and(|e| e.eq_ignore_ascii_case("html") || e.eq_ignore_ascii_case("htm"))
}

/// The page of a wallpaper's folder from Wallpaper Engine, if it is one made of HTML.
pub fn page_of(folder: &Path) -> Option<PathBuf> {
    let text = std::fs::read_to_string(folder.join("project.json")).ok()?;
    let project: Value = serde_json::from_str(text.trim_start_matches('\u{feff}')).ok()?;
    let file = folder.join(project["file"].as_str()?);
    (is_html(&file) && file.is_file()).then_some(file)
}

fn work_dir() -> PathBuf {
    // on Linux /tmp is often kept in memory
    let disk = Path::new("/var/tmp");
    let root = if cfg!(target_os = "linux") && disk.is_dir() { disk.to_path_buf() } else { std::env::temp_dir() };
    root.join(format!("ultra-karaoke-{}", std::process::id()))
}

#[cfg(not(target_os = "android"))]
struct Shared {
    /// The page to show, when it was last asked for, and what it hears.
    want: Mutex<(PathBuf, Instant, Levels)>,
    picture: Mutex<Option<ColorImage>>,
    error: Mutex<Option<String>>,
    stop: AtomicBool,
}

#[cfg(not(target_os = "android"))]
pub struct Wallpaper {
    shared: Arc<Shared>,
    job: JoinHandle<()>,
}

#[cfg(not(target_os = "android"))]
/// Letting go of it ends the browser, soon.
impl Drop for Wallpaper {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Relaxed);
    }
}

#[cfg(not(target_os = "android"))]
impl Wallpaper {
    /// `news` is called for every picture, and when there is an error.
    pub fn start(file: &Path, news: impl Fn() + Send + 'static) -> Self {
        let shared = Arc::new(Shared { want: Mutex::new((file.into(), Instant::now(), [0.0; 128])), picture: Mutex::new(None), error: Mutex::new(None), stop: AtomicBool::new(false) });
        let s = shared.clone();
        let job = std::thread::spawn(move || {
            if let Err(e) = play(&s, &news)
                && !s.stop.load(Ordering::Relaxed)
            {
                *s.error.lock().unwrap() = Some(e);
                news();
            }
        });
        Wallpaper { shared, job }
    }

    /// Show `file`, which hears `levels`. Has to be told again and again, or the page stops.
    pub fn show(&self, file: &Path, levels: Levels) {
        let mut want = self.shared.want.lock().unwrap();
        if want.0 != file {
            want.0 = file.into();
        }
        (want.1, want.2) = (Instant::now(), levels);
    }

    /// The newest picture, once.
    pub fn picture(&self) -> Option<ColorImage> {
        self.shared.picture.lock().unwrap().take()
    }

    /// Why it ended, once.
    pub fn error(&self) -> Option<String> {
        self.shared.error.lock().unwrap().take()
    }

    /// The program ends: be sure that no browser is left.
    pub fn close(self) {
        self.shared.stop.store(true, Ordering::Relaxed);
        while !self.job.is_finished() {
            browser::close_all();
            std::thread::sleep(Duration::from_millis(20));
        }
        browser::remove(&work_dir());
    }
}

#[cfg(not(target_os = "android"))]
fn play(s: &Shared, news: &dyn Fn()) -> Result<(), String> {
    let mut file = s.want.lock().unwrap().0.clone();
    let mut page = Page::open(&file, &work_dir(), &[include_str!("live.js")], browser::LIVE, true)?;
    let mut awake = false;
    // the picture the browser waits to hear about, and when it was last told something
    let (mut seen, mut told) = (None::<Value>, Instant::now());
    while !s.stop.load(Ordering::Relaxed) {
        let (want, asked, levels) = s.want.lock().unwrap().clone();
        if want != file {
            if awake {
                // pictures that come while it loads are lost, and the browser would wait for thanks for them
                page.send("Page.stopScreencast", json!({}))?;
                (seen, awake) = (None, false);
            }
            page.load(&want)?;
            file = want;
        }
        if awake != (asked.elapsed() < IDLE) {
            awake = !awake;
            let [w, h] = browser::LIVE;
            page.patience(if awake { Duration::from_millis(5) } else { Duration::from_millis(200) })?;
            if awake {
                page.send("Page.startScreencast", json!({ "format": "jpeg", "quality": 85, "maxWidth": w, "maxHeight": h }))?;
            } else {
                seen = None;
                page.send("Page.stopScreencast", json!({}))?;
                page.send("Runtime.evaluate", json!({ "expression": "__rest(true)" }))?;
            }
        }
        if awake && told.elapsed() >= STEP {
            told = Instant::now();
            page.send("Runtime.evaluate", json!({ "expression": format!("__hear({})", spectrum::json(&levels)) }))?;
            // the browser sends no more than it is thanked for
            if let Some(id) = seen.take() {
                page.send("Page.screencastFrameAck", json!({ "sessionId": id }))?;
            }
        }
        let Some(mut m) = page.next()? else { continue };
        if m["method"] == "Page.screencastFrame" {
            seen = Some(m["params"]["sessionId"].take());
            if let Some(img) = m["params"]["data"].as_str().and_then(decode) {
                *s.picture.lock().unwrap() = Some(img);
                news();
            }
        } else if m["method"] == "Inspector.targetCrashed" {
            return Err("HTML: crashed".into());
        }
    }
    Ok(())
}

#[cfg(not(target_os = "android"))]
fn decode(jpeg: &str) -> Option<ColorImage> {
    use base64::Engine;
    let bytes = base64::engine::general_purpose::STANDARD.decode(jpeg).ok()?;
    let img = image::load_from_memory_with_format(&bytes, image::ImageFormat::Jpeg).ok()?.into_rgb8();
    Some(ColorImage::from_rgb([img.width() as usize, img.height() as usize], img.as_raw()))
}

#[cfg(target_os = "android")]
pub use webview::Wallpaper;

/// `Wallpaper` by Android's WebView, of which there is only one at a time.
#[cfg(target_os = "android")]
mod webview {
    use super::*;
    use jni::JNIEnv;
    use jni::objects::{JByteBuffer, JClass, JString};
    use std::cell::{Cell, RefCell};

    static PICTURE: Mutex<Option<ColorImage>> = Mutex::new(None);
    static ERROR: Mutex<Option<String>> = Mutex::new(None);
    type News = Box<dyn Fn() + Send>;
    static NEWS: Mutex<Option<News>> = Mutex::new(None);

    pub struct Wallpaper {
        file: RefCell<PathBuf>,
        told: Cell<Instant>,
    }

    impl Drop for Wallpaper {
        fn drop(&mut self) {
            open("");
            *NEWS.lock().unwrap() = None;
        }
    }

    fn open(file: &str) {
        // the page may not be heard over the song
        let quiet = "addEventListener('play', (e) => { e.target.muted = true; }, true);";
        rfd::activity("wallpaper", &[file, &[include_str!("wallpaper.js"), include_str!("live.js"), quiet].concat()]);
        (*PICTURE.lock().unwrap(), *ERROR.lock().unwrap()) = (None, None);
    }

    impl Wallpaper {
        pub fn start(file: &Path, news: impl Fn() + Send + 'static) -> Self {
            open(&file.to_string_lossy());
            *NEWS.lock().unwrap() = Some(Box::new(news));
            Wallpaper { file: RefCell::new(file.into()), told: Cell::new(Instant::now()) }
        }

        pub fn show(&self, file: &Path, levels: Levels) {
            if *self.file.borrow() != file {
                open(&file.to_string_lossy());
                *self.file.borrow_mut() = file.into();
            }
            if self.told.get().elapsed() >= STEP * 9 / 10 {
                self.told.set(Instant::now());
                rfd::activity("hear", &[&spectrum::json(&levels)]);
            }
        }

        pub fn picture(&self) -> Option<ColorImage> {
            PICTURE.lock().unwrap().take()
        }

        pub fn error(&self) -> Option<String> {
            ERROR.lock().unwrap().take()
        }
    }

    fn news() {
        if let Some(f) = &*NEWS.lock().unwrap() {
            f();
        }
    }

    #[unsafe(no_mangle)]
    extern "system" fn Java_io_github_nutthawutkongsopa_ultrakaraoke_player_Wallpaper_picture(env: JNIEnv, _: JClass, pixels: JByteBuffer, stride: i32, width: i32, height: i32) {
        let (stride, w, h) = (stride as usize, width as usize, height as usize);
        let (Ok(at), Ok(len)) = (env.get_direct_buffer_address(&pixels), env.get_direct_buffer_capacity(&pixels)) else { return };
        if w == 0 || stride < w * 4 || len < stride * (h - 1) + w * 4 {
            return;
        }
        // SAFETY: Java holds the picture until this returns.
        let bytes = unsafe { std::slice::from_raw_parts(at, len) };
        let mut px = Vec::with_capacity(w * h);
        for row in bytes.chunks(stride).take(h) {
            px.extend(row[..w * 4].as_chunks().0.iter().map(|p: &[u8; 4]| egui::Color32::from_rgb(p[0], p[1], p[2])));
        }
        *PICTURE.lock().unwrap() = Some(ColorImage::new([w, h], px));
        news();
    }

    #[unsafe(no_mangle)]
    extern "system" fn Java_io_github_nutthawutkongsopa_ultrakaraoke_player_Wallpaper_failed(mut env: JNIEnv, _: JClass, why: JString) {
        *ERROR.lock().unwrap() = Some(env.get_string(&why).map(Into::into).unwrap_or_default());
        news();
    }
}

/// What a song played by mpv sounds like: mpv keeps its sound to itself, so the file is read a second time,
/// much faster than it plays.
pub struct Heard {
    levels: Arc<OnceLock<Vec<Levels>>>,
    stop: Arc<AtomicBool>,
}

impl Drop for Heard {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

const FPS: usize = 30;

impl Heard {
    pub fn start(song: &str) -> Self {
        let (levels, stop) = (Arc::new(OnceLock::new()), Arc::new(AtomicBool::new(false)));
        let (l, s, song) = (levels.clone(), stop.clone(), song.to_string());
        std::thread::spawn(move || {
            match listen(&song, &s) {
                Ok(all) => _ = l.set(all),
                Err(e) => eprintln!("background: {e}"),
            }
        });
        Heard { levels, stop }
    }

    /// Nothing while the file is still being read.
    pub fn at(&self, secs: f64) -> Levels {
        self.levels.get().and_then(|l| l.get((secs * FPS as f64) as usize)).copied().unwrap_or([0.0; 128])
    }
}

fn listen(song: &str, stop: &AtomicBool) -> Result<Vec<Levels>, String> {
    use std::io::Read;
    static COUNT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    // beside that folder, which is removed when a page closes
    let raw = work_dir().with_extension(format!("{}.raw", COUNT.fetch_add(1, Ordering::Relaxed)));
    let read = || {
        crate::media::decode(song, &raw, spectrum::RATE, stop)?;
        let file = std::io::BufReader::new(std::fs::File::open(&raw).map_err(|e| e.to_string())?);
        let mut bytes = file.bytes().map_while(Result::ok);
        let frames = std::iter::from_fn(|| {
            let b: [u8; 4] = [bytes.next()?, bytes.next()?, bytes.next()?, bytes.next()?];
            Some([[b[0], b[1]], [b[2], b[3]]].map(|s| f32::from(i16::from_le_bytes(s)) / 32768.0))
        });
        Ok(spectrum::levels(frames.take_while(|_| !stop.load(Ordering::Relaxed)), FPS))
    };
    let found = read();
    let _ = std::fs::remove_file(raw);
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wait(what: &str, mut ok: impl FnMut() -> bool) {
        let t = Instant::now();
        while !ok() {
            assert!(t.elapsed() < Duration::from_secs(20), "timed out: {what}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// A page hears the music, rests while nobody looks, makes way for another, and leaves no browser behind.
    #[test]
    fn a_page_plays_live() {
        if browser::browser().is_none() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("uk-live-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // the left half is as bright as band 3; the right half changes with every step
        let (a, b) = (dir.join("a.html"), dir.join("b.html"));
        std::fs::write(&a, "<body style='margin:0;background:#000'><div id=l style='position:absolute;width:50vw;height:50vh'></div><div id=r style='position:absolute;left:50vw;width:50vw;height:50vh'></div>
            <script>wallpaperRegisterAudioListener(v => l.style.background = `rgb(0 ${v[3] * 255} 0)`);
            let n = 0; const f = () => { r.style.background = `rgb(0 0 ${++n % 2 * 255})`; requestAnimationFrame(f); }; f();</script>").unwrap();
        std::fs::write(&b, "<body style='margin:0;background:#f00'>").unwrap();
        let w = Wallpaper::start(&a, || {});
        let hear = |v: f32| std::array::from_fn(|i| if i == 3 { v } else { 0.0 });
        let left = |i: &ColorImage| i.pixels()[i.resolution()[0] * 20 + 20];
        for (level, from, to) in [(1.0, 200, 255), (0.0, 0, 20), (0.5, 90, 140)] {
            wait("the page hears", || {
                w.show(&a, hear(level));
                w.picture().is_some_and(|i| i.resolution() == browser::LIVE && (from..=to).contains(&left(&i).g()))
            });
        }
        let count = |secs: f32| {
            let (t, mut n) = (Instant::now(), 0);
            while t.elapsed().as_secs_f32() < secs {
                w.show(&a, hear(0.5));
                n += usize::from(w.picture().is_some());
                std::thread::sleep(Duration::from_millis(5));
            }
            n
        };
        let n = count(2.0);
        println!("{n} pictures in 2 s");
        assert!((4..=70).contains(&n), "{n}"); // a busy machine without a graphics chip makes few

        std::thread::sleep(IDLE + Duration::from_millis(700));
        w.picture();
        std::thread::sleep(Duration::from_millis(500));
        assert!(w.picture().is_none(), "goes on with nobody looking");
        // long enough that the page would think the player gone
        std::thread::sleep(Duration::from_secs(2));
        assert!(count(2.0) > 2, "does not go on");

        wait("another page", || {
            w.show(&b, hear(0.0));
            w.picture().is_some_and(|i| left(&i).r() > 200)
        });
        assert_eq!(w.error(), None);
        w.close();
        assert!(browser::running().is_empty() && !work_dir().exists());

        // closed while it still starts
        let t = Instant::now();
        Wallpaper::start(&a, || {}).close();
        assert!(t.elapsed() < Duration::from_secs(10) && browser::running().is_empty());

        let w = Wallpaper::start(&dir.join("none.html"), || {});
        wait("error", || w.error().is_some());
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Skipped without ffmpeg or libmpv.
    #[test]
    fn hears_a_file() {
        let file = std::env::temp_dir().join(format!("uk-heard-{}.mp3", std::process::id()));
        let made = std::process::Command::new("ffmpeg").args(["-v", "error", "-y", "-f", "lavfi", "-i", "sine=f=1000:d=200,volume=enable='lt(t,100)':volume=0"]).arg(&file).status().is_ok_and(|s| s.success());
        if !made || crate::media::missing().is_some() {
            return;
        }
        let t = Instant::now();
        let h = Heard::start(&file.to_string_lossy());
        wait("reads", || h.levels.get().is_some());
        println!("200 s read in {:?}", t.elapsed());
        let loud = |secs: f64| h.at(secs).iter().fold(0.0f32, |m, v| m.max(*v));
        assert!(loud(50.0) < 0.1 && loud(150.0) > 0.8 && loud(500.0) == 0.0, "{} {}", loud(50.0), loud(150.0));
        // the next song starts while one is still being read
        let short = file.with_extension("short.mp3");
        assert!(std::process::Command::new("ffmpeg").args(["-v", "error", "-y", "-f", "lavfi", "-i", "sine=d=2"]).arg(&short).status().unwrap().success());
        for ms in [200, 600, 1000, 2000] {
            let old = Heard::start(&file.to_string_lossy());
            std::thread::sleep(Duration::from_millis(ms));
            drop(old);
            let next = listen(&short.to_string_lossy(), &AtomicBool::new(false));
            assert!(next.as_ref().is_ok_and(|l| l.len() > 50), "after {ms} ms: {:?}", next.err());
        }
        let _ = std::fs::remove_file(short);
        let _ = std::fs::remove_file(file);
    }

    #[test]
    fn finds_the_page_of_a_wallpaper() {
        let dir = std::env::temp_dir().join(format!("uk-we-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("main.html"), "x").unwrap();
        assert_eq!(page_of(&dir), None);
        std::fs::write(dir.join("project.json"), "\u{feff}{\"file\":\"main.html\",\"type\":\"web\"}").unwrap();
        assert_eq!(page_of(&dir), Some(dir.join("main.html")));
        std::fs::write(dir.join("project.json"), "{\"file\":\"scene.json\"}").unwrap();
        assert_eq!(page_of(&dir), None);
        let _ = std::fs::remove_dir_all(dir);
    }
}
