//! Moving backgrounds: scenes in files of their own (`module.rs`). `bg_path` is such a file, or `:` and the name of
//! one from the ultra-karaoke-scenes repository, which is downloaded when it is first shown. Its list is read from
//! there too, so a new scene needs no new version of the app.

use crate::i18n::t;
use crate::module::{Module, VERSION, is_module};
use crate::spectrum::Levels;
use egui::{ColorImage, Painter, Rect, Shape, TextureHandle};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};
use std::time::{Duration, Instant};

/// Where people see what they look like.
pub const PAGE: &str = "https://github.com/ultrakaraoke/ultra-karaoke-scenes";

#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    /// What `bg_path` says for it.
    pub bg: String,
    pub name: String,
    /// Whether it moves with the music; the others go their own way.
    pub hears: bool,
    /// Of the download, if it is not here yet.
    pub kb: Option<u64>,
    /// Checksum of its picture, if it has one.
    pub picture: Option<String>,
}

/// From `scenes.json`.
#[derive(Clone)]
struct Listed {
    id: String,
    names: [String; 2],
    hears: bool,
    bytes: u64,
    sha1: String,
    preview: Option<String>,
}

/// The list, and when it was last asked for.
static LIST: Mutex<(Option<Vec<Listed>>, Option<Instant>)> = Mutex::new((None, None));

/// Whether the list could not be read the last time.
static FAILED: AtomicBool = AtomicBool::new(false);

/// Whether there is no list, and not because it is still on its way.
pub fn unreachable() -> bool {
    FAILED.load(Ordering::Relaxed)
}

fn dir() -> PathBuf {
    crate::data_dir().join("scenes")
}

fn path_of(id: &str) -> PathBuf {
    dir().join(id).with_extension("ukbg")
}

fn parse(text: &str) -> Option<Vec<Listed>> {
    let v: serde_json::Value = serde_json::from_str(text).ok()?;
    if v["version"] != VERSION {
        return None; // for a later version of the app
    }
    let safe = |id: &str| !id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-');
    Some(v["scenes"].as_array()?.iter().filter_map(|s| {
        let word = |k: &str| s[k].as_str().map(str::to_string);
        Some(Listed { id: word("id").filter(|id| safe(id))?, names: [word("name")?, word("name_en")?], hears: s["hears"] == true, bytes: s["bytes"].as_u64()?, sha1: word("sha1")?, preview: word("preview") })
    }).collect())
}

/// The list as last read, also by another run of the app.
fn known() -> Vec<Listed> {
    let mut list = LIST.lock().unwrap();
    list.0.get_or_insert_with(|| std::fs::read_to_string(dir().join("scenes.json")).ok().and_then(|s| parse(&s)).unwrap_or_default()).clone()
}

fn download(file: &str) -> Result<Vec<u8>, String> {
    let url = format!("{PAGE}/releases/latest/download/{file}");
    let get = ureq::get(&url).header("User-Agent", "ultra-karaoke-scenes").config().timeout_global(Some(Duration::from_secs(60))).build();
    get.call().and_then(|mut r| r.body_mut().read_to_vec()).map_err(|e| {
        eprintln!("{url}: {e}");
        t("ดาวน์โหลดฉากไม่ได้ ตรวจสอบอินเทอร์เน็ตแล้วเลือกฉากอีกครั้ง").into()
    })
}

/// Never half a file, whatever happens.
fn save(to: &Path, data: &[u8]) -> Result<(), String> {
    static COUNT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let part = to.with_extension(format!("{}-{}.part", std::process::id(), COUNT.fetch_add(1, Ordering::Relaxed)));
    std::fs::create_dir_all(dir()).and_then(|()| std::fs::write(&part, data)).and_then(|()| std::fs::rename(&part, to)).map_err(|e| {
        let _ = std::fs::remove_file(&part);
        format!("{}: {e}", to.display())
    })
}

fn sum(data: &[u8]) -> String {
    sha1_smol::Sha1::from(data).digest().to_string()
}

fn fetch(s: &Listed) -> Result<(), String> {
    let data = download(&format!("{}.ukbg", s.id))?;
    if sum(&data) != s.sha1 {
        // a new release in this very moment
        eprintln!("scene {}: not the file of the list", s.id);
        return Err(t("ดาวน์โหลดฉากไม่ได้ ตรวจสอบอินเทอร์เน็ตแล้วเลือกฉากอีกครั้ง").into());
    }
    save(&path_of(&s.id), &data)
}

/// Reads the list anew, and brings the scenes that are here up to date.
fn refresh() -> Result<Vec<Listed>, String> {
    let text = download("scenes.json")?;
    let list = std::str::from_utf8(&text).ok().and_then(parse).ok_or_else(|| t("ต้องอัปเดตโปรแกรมก่อน จึงจะดาวน์โหลดฉากได้").to_string())?;
    save(&dir().join("scenes.json"), &text)?;
    LIST.lock().unwrap().0 = Some(list.clone());
    for s in &list {
        if std::fs::read(path_of(&s.id)).is_ok_and(|old| sum(&old) != s.sha1) {
            let _ = fetch(s);
        }
    }
    Ok(list)
}

/// All there are: those of the list, then those somebody put into the folder. The first call has the list read anew.
pub fn all(ctx: &egui::Context) -> Vec<Entry> {
    let list = known();
    {
        let asked = &mut LIST.lock().unwrap().1;
        // again after a while, when there was no internet
        if asked.is_none_or(|a| list.is_empty() && a.elapsed() > Duration::from_secs(20)) {
            *asked = Some(Instant::now());
            let ctx = ctx.clone();
            std::thread::spawn(move || {
                FAILED.store(refresh().is_err(), Ordering::Relaxed);
                ctx.request_repaint();
            });
        }
    }
    entries(&list)
}

/// All there are, read anew here and now: for a command line.
#[allow(dead_code)] // only the video app has one
pub fn all_now() -> Vec<Entry> {
    entries(&refresh().unwrap_or_else(|e| {
        eprintln!("{e}");
        known()
    }))
}

fn entries(list: &[Listed]) -> Vec<Entry> {
    let own = std::fs::read_dir(dir()).into_iter().flatten().flatten().map(|f| f.path());
    let mut own: Vec<String> = own.filter(|p| is_module(p)).filter_map(|p| Some(p.file_stem()?.to_str()?.to_string())).filter(|id| list.iter().all(|s| s.id != *id)).collect();
    own.sort();
    let listed = list.iter().map(|s| Entry {
        bg: format!(":{}", s.id),
        name: s.names[usize::from(crate::i18n::english())].clone(),
        hears: s.hears,
        kb: (!path_of(&s.id).exists()).then_some(s.bytes.div_ceil(1000)),
        picture: s.preview.clone(),
    });
    listed.chain(own.into_iter().map(|id| Entry { bg: format!(":{id}"), name: id, hears: true, kb: None, picture: None })).collect()
}

/// Sends the picture of a scene of the list, with its checksum; it is kept for the next time.
pub fn send_picture(ctx: &egui::Context, bg_path: &str, want: &str, to: Sender<(String, ColorImage)>) {
    let (ctx, id, want) = (ctx.clone(), bg_path.trim_start_matches(':').to_string(), want.to_string());
    std::thread::spawn(move || {
        let path = path_of(&id).with_extension("jpg");
        let old = std::fs::read(&path).ok().filter(|d| sum(d) == want);
        let Some(data) = old.or_else(|| {
            let new = download(&format!("{id}.jpg")).ok().filter(|d| sum(d) == want)?;
            let _ = save(&path, &new);
            Some(new)
        }) else { return };
        let Ok(img) = image::load_from_memory(&data) else { return };
        let img = img.into_rgb8();
        let _ = to.send((want, ColorImage::from_rgb([img.width() as usize, img.height() as usize], &img)));
        ctx.request_repaint();
    });
}

/// Whether `bg_path` asks for a scene.
pub fn is_scene(bg_path: &str) -> bool {
    bg_path.starts_with(':') || is_module(Path::new(bg_path))
}

/// Its name, if `bg_path` asks for one from the repository.
pub fn name(bg_path: &str) -> Option<String> {
    let id = bg_path.strip_prefix(':')?;
    Some(known().into_iter().find(|s| s.id == id).map_or_else(|| format!("{} {id}", t("ฉาก")), |s| s.names[usize::from(crate::i18n::english())].clone()))
}

/// Whether it needs to hear the music.
#[allow(dead_code)] // only the video export asks
pub fn hears(bg_path: &str) -> bool {
    let id = bg_path.strip_prefix(':').unwrap_or_default();
    known().iter().find(|s| s.id == id).is_none_or(|s| s.hears)
}

/// The file `bg_path` asks for, downloaded if need be.
fn file(bg_path: &str) -> Result<PathBuf, String> {
    let Some(id) = bg_path.strip_prefix(':') else { return Ok(bg_path.into()) };
    let path = path_of(id);
    if !path.exists() {
        let find = |list: Vec<Listed>| list.into_iter().find(|s| s.id == id);
        let first = find(known()).map_or_else(|| Err(String::new()), |s| fetch(&s));
        // the list may be older than the scene
        first.or_else(|_| fetch(&find(refresh()?).ok_or_else(|| format!("{} {id}", t("ไม่พบฉาก")))?))?;
    }
    Ok(path)
}

/// A scene being shown.
pub struct Scene {
    module: State,
    start: Option<f64>,
    last: f64,
}

enum State {
    /// Being downloaded and read.
    Coming(Receiver<Result<Module, String>>),
    Here(Box<Module>),
    /// Why there will never be anything to draw.
    Failed(String),
}

impl Scene {
    /// `news`: there is something to draw now, or there never will be.
    pub fn new(bg_path: &str, news: impl FnOnce() + Send + 'static) -> Self {
        let (tx, rx) = channel();
        let bg = bg_path.to_string();
        std::thread::spawn(move || {
            let seed = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(7, |d| d.subsec_nanos());
            let _ = tx.send(file(&bg).and_then(|f| Module::open(&f, seed)));
            news();
        });
        Scene { module: State::Coming(rx), start: None, last: 0.0 }
    }

    pub fn failure(&self) -> Option<&str> {
        match &self.module {
            State::Failed(e) => Some(e),
            _ => None,
        }
    }

    /// Whether there is something to draw. `texture` makes one.
    pub fn ready(&mut self, texture: impl FnMut(&str, ColorImage) -> TextureHandle) -> bool {
        if let State::Coming(rx) = &self.module {
            self.module = match rx.try_recv() {
                Ok(Ok(mut m)) => {
                    m.show(texture);
                    State::Here(Box::new(m))
                }
                Ok(Err(e)) => State::Failed(e),
                Err(TryRecvError::Empty) => return false,
                Err(TryRecvError::Disconnected) => State::Failed(t("ไฟล์ฉากนี้ใช้ไม่ได้").into()),
            };
        }
        matches!(self.module, State::Here(_))
    }

    pub fn draw(&mut self, painter: &Painter, rect: Rect, heard: &Levels, now: f64) {
        let State::Here(m) = &mut self.module else { return };
        if rect.width() < 1.0 || rect.height() < 1.0 {
            return;
        }
        // 0 when drawn once more for another screen
        let dt = ((now - self.last) as f32).clamp(0.0, 0.1);
        self.last = now;
        let t = (now - *self.start.get_or_insert(now)) as f32;
        match m.draw(rect, painter.pixels_per_point(), heard, t, dt) {
            Ok(all) => painter.with_clip_rect(painter.clip_rect().intersect(rect)).extend(all.into_iter().map(Shape::mesh)),
            Err(e) => self.module = State::Failed(e),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_list() {
        let list = |version: u32, id: &str| format!(r#"{{"version":{version},"scenes":[{{"id":"{id}","name":"ก","name_en":"A","hears":true,"bytes":1500,"sha1":"00"}},{{"id":"half"}}]}}"#);
        let all = parse(&list(1, "neon-grid")).unwrap();
        assert!(all.len() == 1 && all[0].id == "neon-grid" && all[0].names == ["ก", "A"] && all[0].hears);
        assert!(parse(&list(1, "../etc")).unwrap().is_empty());
        assert!(parse(&list(2, "plasma")).is_none() && parse("<html>").is_none());
        assert_eq!(sum(b"abc"), "a9993e364706816aba3e25717850c26c9cd0d89d");
    }

    #[test]
    fn shows_a_file_or_says_why_not() {
        assert!(is_scene(":plasma") && is_scene("/a/b.UKBG") && !is_scene("") && !is_scene("/a/b.html"));
        let ctx = egui::Context::default();
        let wait = |path: &Path| {
            let (tx, rx) = channel();
            let mut s = Scene::new(path.to_str().unwrap(), move || _ = tx.send(()));
            rx.recv().unwrap();
            let ready = s.ready(|name, img| ctx.load_texture(name, img, Default::default()));
            (s, ready)
        };
        let good = std::env::temp_dir().join(format!("uk-scenes-{}-{}.ukbg", std::process::id(), env!("CARGO_PKG_NAME")));
        std::fs::write(&good, crate::module::EXAMPLE).unwrap();
        let (mut s, ready) = wait(&good);
        let _ = std::fs::remove_file(&good);
        assert!(ready && s.failure().is_none());
        // in every shape of window, one of no size too
        for size in [[1280.0, 720.0], [300.0, 700.0], [0.0, 0.0]] {
            let rect = Rect::from_min_size(egui::pos2(-5000.0, 0.0), size.into());
            let mut out = ctx.run_ui(Default::default(), |ui| s.draw(&ui.ctx().layer_painter(egui::LayerId::background()).with_clip_rect(rect), rect, &[1.0; 128], 9.0));
            out.textures_delta.clear();
            assert!(out.shapes.is_empty() == (size[0] == 0.0) && s.failure().is_none(), "{size:?}");
        }
        let (s, ready) = wait(&good);
        assert!(!ready && s.failure().is_some_and(|e| e.contains("uk-scenes")));
    }
}
