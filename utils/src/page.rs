//! HTML animations as pictures: Chrome or Edge, without a window, draws the page frame by frame.

use crate::spectrum::{self, Levels};
use crate::ytdlp::no_window;
use serde_json::{Value, json};
use std::io::Write;
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};
use tungstenite::{Message, WebSocket};

/// Seconds recorded of each page.
const CLIP: usize = 20;
/// Seconds one page takes to turn into the next.
const FADE: usize = 1;

fn browser() -> Option<PathBuf> {
    let (dirs, names): (Vec<PathBuf>, &[&str]) = if cfg!(windows) {
        let roots = ["ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"].iter().filter_map(std::env::var_os).map(PathBuf::from).collect();
        (roots, &["Google/Chrome/Application/chrome.exe", "Microsoft/Edge/Application/msedge.exe", "BraveSoftware/Brave-Browser/Application/brave.exe"])
    } else {
        let path = std::env::var_os("PATH").unwrap_or_default();
        (std::env::split_paths(&path).collect(), &["google-chrome", "google-chrome-stable", "chromium", "chromium-browser", "microsoft-edge", "microsoft-edge-stable", "brave-browser"])
    };
    names.iter().find_map(|n| dirs.iter().map(|d| d.join(n)).find(|p| p.is_file()))
}

/// Where the page seems to be. Requests to it are answered from the page's own folder, so scripts
/// may use the pictures beside them (not allowed on `file://`) and nothing outside the folder.
const SITE: &str = "http://wallpaper.localhost/";

fn address(name: &str) -> String {
    let mut url = String::from(SITE);
    for b in name.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) {
            url.push(b as char);
        } else {
            url.push_str(&format!("%{b:02X}"));
        }
    }
    url
}

/// The file in `folder` that `url` means, if it is really inside.
fn local(folder: &Path, url: &str) -> Option<PathBuf> {
    let path = url.strip_prefix(SITE)?.split(['?', '#']).next()?.as_bytes();
    let mut name = Vec::new();
    let mut i = 0;
    while i < path.len() {
        let hex = (path[i] == b'%').then(|| path.get(i + 1..i + 3)).flatten().and_then(|h| u8::from_str_radix(std::str::from_utf8(h).ok()?, 16).ok());
        name.push(hex.unwrap_or(path[i]));
        i += if hex.is_some() { 3 } else { 1 };
    }
    let file = folder.join(String::from_utf8(name).ok()?).canonicalize().ok()?;
    (file.is_file() && file.starts_with(folder.canonicalize().ok()?)).then_some(file)
}

fn mime(file: &Path) -> &'static str {
    match file.extension().unwrap_or_default().to_string_lossy().to_lowercase().as_str() {
        "html" | "htm" => "text/html",
        "js" | "mjs" => "text/javascript",
        "css" => "text/css",
        "json" => "application/json",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "mp4" => "video/mp4",
        "webm" => "video/webm",
        "mp3" => "audio/mpeg",
        "ogg" => "audio/ogg",
        "wasm" => "application/wasm",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        _ => "application/octet-stream",
    }
}

/// The answer to one request of the page, for `Fetch.fulfillRequest`.
fn answer(folder: &Path, request: &Value) -> Value {
    use base64::Engine;
    let Some((file, bytes)) = local(folder, request["url"].as_str().unwrap_or_default()).and_then(|f| std::fs::read(&f).ok().map(|b| (f, b))) else {
        return json!({ "responseCode": 404 });
    };
    let mut headers = vec![json!({ "name": "Content-Type", "value": mime(&file) }), json!({ "name": "Accept-Ranges", "value": "bytes" })];
    // a video can only be moved to a moment when parts of it can be asked for
    let range = request["headers"].as_object().and_then(|h| h.iter().find(|(k, _)| k.eq_ignore_ascii_case("range"))).and_then(|(_, v)| v.as_str()?.strip_prefix("bytes=")?.split_once('-'));
    let part = range.and_then(|(a, z)| {
        let (a, z) = (a.parse::<usize>().ok()?, z.parse::<usize>().unwrap_or(usize::MAX).min(bytes.len().checked_sub(1)?));
        (a <= z).then_some((a, z))
    });
    let (code, body) = match part {
        Some((a, z)) => {
            headers.push(json!({ "name": "Content-Range", "value": format!("bytes {a}-{z}/{}", bytes.len()) }));
            (206, &bytes[a..=z])
        }
        None => (200, &bytes[..]),
    };
    json!({ "responseCode": code, "responseHeaders": headers, "body": base64::engine::general_purpose::STANDARD.encode(body) })
}

/// The settings a Wallpaper Engine wallpaper has in the `project.json` beside it.
fn properties(folder: &Path) -> Value {
    let text = std::fs::read_to_string(folder.join("project.json")).unwrap_or_default();
    let project: Value = serde_json::from_str(text.trim_start_matches('\u{feff}')).unwrap_or_default();
    let p = &project["general"]["properties"];
    if p.is_object() { p.clone() } else { json!({}) }
}

/// Browsers running now. One that is not stopped stays after the program has ended.
static RUNNING: Mutex<Vec<Child>> = Mutex::new(Vec::new());

fn running() -> std::sync::MutexGuard<'static, Vec<Child>> {
    RUNNING.lock().unwrap_or_else(|e| e.into_inner())
}

/// Stop every browser: the program is closing, perhaps in the middle of an export.
pub fn close_all() {
    for mut child in running().drain(..) {
        let _ = child.kill();
        let _ = child.wait();
    }
}

/// A browser with one page open, its clock stopped at 0.
struct Page {
    pid: u32,
    profile: PathBuf,
    folder: PathBuf,
    socket: Option<WebSocket<TcpStream>>,
    session: String,
    id: u64,
}

impl Drop for Page {
    fn drop(&mut self) {
        let mut all = running();
        if let Some(i) = all.iter().position(|c| c.id() == self.pid) {
            let mut child = all.swap_remove(i);
            drop(all);
            let _ = child.kill();
            let _ = child.wait();
        }
        let _ = std::fs::remove_dir_all(&self.profile);
    }
}

impl Page {
    fn open(file: &Path, work: &Path) -> Result<Page, String> {
        let browser = browser().ok_or("พื้นหลัง HTML ต้องมี Google Chrome, Chromium หรือ Microsoft Edge ในเครื่อง")?;
        if !file.is_file() {
            return Err(format!("ไม่พบไฟล์ {}", file.display()));
        }
        static COUNT: AtomicUsize = AtomicUsize::new(0);
        let profile = work.join(format!("browser-{}", COUNT.fetch_add(1, Ordering::Relaxed)));
        std::fs::create_dir_all(&profile).map_err(|e| e.to_string())?;
        let mut c = no_window(Command::new(browser));
        c.args(["--headless=new", "--remote-debugging-port=0", "--no-first-run", "--no-default-browser-check", "--mute-audio", "--hide-scrollbars"]);
        // or it asks to unlock the wallet of the desktop, and waits for an answer
        c.args(["--password-store=basic", "--use-mock-keychain"]);
        // canvas pages with WebGL also work where there is no graphics card to use
        c.args(["--enable-unsafe-swiftshader", "--window-size=1920,1080"]);
        // nobody watches: a picture need not wait for the next refresh of a screen
        c.args(["--disable-frame-rate-limit", "--disable-gpu-vsync"]);
        c.arg(format!("--user-data-dir={}", profile.display())).arg("about:blank");
        let child = c.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().map_err(|e| format!("เปิดเบราว์เซอร์ไม่ได้: {e}"))?;
        let folder = std::path::absolute(file).ok().and_then(|f| f.parent().map(Path::to_path_buf)).unwrap_or_default();
        let pid = child.id();
        running().push(child);
        let mut page = Page { pid, profile, folder, socket: None, session: String::new(), id: 0 };

        // the browser writes its port here once it listens
        let ready = page.profile.join("DevToolsActivePort");
        let since = Instant::now();
        let (port, path) = loop {
            if let Ok(s) = std::fs::read_to_string(&ready)
                && let Some((port, path)) = s.split_once('\n')
                && !path.trim().is_empty()
            {
                break (port.trim().to_string(), path.trim().to_string());
            }
            if since.elapsed() > Duration::from_secs(30) {
                return Err("เบราว์เซอร์ไม่ตอบ".into());
            }
            std::thread::sleep(Duration::from_millis(50));
        };
        let stream = TcpStream::connect(format!("127.0.0.1:{port}")).map_err(|e| format!("เบราว์เซอร์: {e}"))?;
        let _ = stream.set_nodelay(true);
        stream.set_read_timeout(Some(Duration::from_secs(60))).map_err(|e| e.to_string())?;
        let (socket, _) = tungstenite::client(format!("ws://127.0.0.1:{port}{path}"), stream).map_err(|e| format!("เบราว์เซอร์: {e}"))?;
        page.socket = Some(socket);

        let target = page.call("Target.createTarget", json!({ "url": "about:blank" }))?["targetId"].clone();
        let session = page.call("Target.attachToTarget", json!({ "targetId": target, "flatten": true }))?;
        page.session = session["sessionId"].as_str().unwrap_or_default().into();
        page.call("Page.enable", json!({}))?;
        page.call("Emulation.setDeviceMetricsOverride", json!({ "width": 1920, "height": 1080, "deviceScaleFactor": 1, "mobile": false }))?;
        page.call("Page.addScriptToEvaluateOnNewDocument", json!({ "source": include_str!("page.js") }))?;
        page.call("Fetch.enable", json!({ "patterns": [{ "urlPattern": format!("{SITE}*") }] }))?;
        page.call("Page.navigate", json!({ "url": address(&file.file_name().unwrap_or_default().to_string_lossy()) }))?;
        page.wait(|m| m["method"] == "Page.loadEventFired")?;
        let user = properties(&page.folder);
        page.run(&format!("document.fonts.ready.then(() => {{ __properties({user}); return __step(0); }})"))?;
        Ok(page)
    }

    fn wait(&mut self, wanted: impl Fn(&Value) -> bool) -> Result<Value, String> {
        loop {
            let socket = self.socket.as_mut().ok_or("no socket")?;
            let message = socket.read().map_err(|e| format!("เบราว์เซอร์: {e}"))?;
            if let Message::Text(t) = message {
                let v: Value = serde_json::from_str(&t).map_err(|e| e.to_string())?;
                if v["method"] == "Fetch.requestPaused" {
                    let mut a = answer(&self.folder, &v["params"]["request"]);
                    a["requestId"] = v["params"]["requestId"].clone();
                    self.send("Fetch.fulfillRequest", a)?;
                } else if wanted(&v) {
                    return Ok(v);
                }
            }
        }
    }

    /// Send without waiting for the answer, which will have the number given back.
    fn send(&mut self, method: &str, params: Value) -> Result<u64, String> {
        self.id += 1;
        let id = self.id;
        let mut m = json!({ "id": id, "method": method, "params": params });
        if !self.session.is_empty() {
            m["sessionId"] = json!(self.session);
        }
        self.socket.as_mut().ok_or("no socket")?.send(Message::text(m.to_string())).map_err(|e| format!("เบราว์เซอร์: {e}"))?;
        Ok(id)
    }

    fn call(&mut self, method: &str, params: Value) -> Result<Value, String> {
        let id = self.send(method, params)?;
        let mut answer = self.wait(|v| v["id"] == id)?;
        match answer["error"]["message"].as_str() {
            Some(e) => Err(format!("เบราว์เซอร์: {method}: {e}")),
            None => Ok(answer["result"].take()),
        }
    }

    fn run(&mut self, script: &str) -> Result<Value, String> {
        let mut r = self.call("Runtime.evaluate", json!({ "expression": script, "awaitPromise": true, "returnByValue": true }))?;
        match r["exceptionDetails"]["exception"]["description"].as_str() {
            Some(e) => Err(format!("HTML: {e}")),
            None => Ok(r["result"]["value"].take()),
        }
    }

    fn step(&mut self, secs: f64, levels: Option<&Levels>) -> Result<(), String> {
        let levels = levels.map_or("null".into(), |l| format!("[{}]", l.iter().map(|v| format!("{v:.3}")).collect::<Vec<_>>().join(",")));
        self.run(&format!("__step({}, {levels})", secs * 1000.0)).map(|_| ())
    }

    /// The page at `secs` as JPEG, hearing `levels`; time only goes forward.
    fn at(&mut self, secs: f64, levels: Option<&Levels>) -> Result<Vec<u8>, String> {
        use base64::Engine;
        self.step(secs, levels)?;
        let r = self.call("Page.captureScreenshot", json!({ "format": "jpeg", "quality": 95, "optimizeForSpeed": true }))?;
        base64::engine::general_purpose::STANDARD.decode(r["data"].as_str().unwrap_or_default()).map_err(|e| e.to_string())
    }
}

/// One picture of the page some seconds in, for the preview (JPEG).
pub fn still(file: &Path, work: &Path) -> Result<Vec<u8>, String> {
    let mut page = Page::open(file, work)?;
    // pages that build themselves up do it step by step
    let levels = spectrum::example();
    for n in 1..30 {
        page.step(n as f64 / 10.0, Some(&levels))?;
    }
    page.at(3.0, Some(&levels))
}

/// Whether the page moves with the music.
fn listens(file: &Path, work: &Path) -> Result<bool, String> {
    let mut page = Page::open(file, work)?;
    // some ask for the music a little after loading
    page.step(1.0, None)?;
    Ok(page.run("__listens()")? == true)
}

/// A recording to make: `CLIP` seconds of a page, with the music from some frame on if it listens.
struct Take {
    file: PathBuf,
    out: PathBuf,
    from: usize,
}

/// Tells the recorders to stop when the export is cancelled, which unwinds through `record`.
struct Stop<'a>(&'a AtomicBool);

impl Drop for Stop<'_> {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

/// The megabytes programs can still take, where the system tells (Linux).
fn spare_memory() -> Option<usize> {
    let info = std::fs::read_to_string("/proc/meminfo").ok()?;
    let line = info.lines().find_map(|l| l.strip_prefix("MemAvailable:"))?;
    Some(line.trim().trim_end_matches("kB").trim().parse::<usize>().ok()? / 1024)
}

/// How many browsers fit, with 2 GB left for everything else. Few where the memory is not known.
fn room(spare: Option<usize>) -> usize {
    spare.map_or(3, |mb| mb.saturating_sub(2048) / 1024)
}

/// Make all the recordings, some at the same time.
fn record(takes: &[Take], levels: &[Levels], work: &Path, fps: usize, progress: &dyn Fn(f32)) -> Result<(), String> {
    let (next, frames, stop) = (AtomicUsize::new(0), AtomicUsize::new(0), AtomicBool::new(false));
    // a browser keeps about two cores busy, and holds about 1 GB together with its encoder
    let cores = std::thread::available_parallelism().map_or(1, |n| n.get() / 2);
    let browsers = cores.min(room(spare_memory())).clamp(1, 6).min(takes.len());
    std::thread::scope(|scope| {
        let stopping = Stop(&stop);
        let jobs: Vec<_> = (0..browsers)
            .map(|_| {
                scope.spawn(|| {
                    while let Some(take) = takes.get(next.fetch_add(1, Ordering::Relaxed)) {
                        let done = record_one(take, levels, work, fps, &frames, &stop);
                        if done.is_err() {
                            stop.store(true, Ordering::Relaxed);
                            return done;
                        }
                    }
                    Ok(())
                })
            })
            .collect();
        while jobs.iter().any(|j| !j.is_finished()) {
            progress(frames.load(Ordering::Relaxed) as f32 / (takes.len() * CLIP * fps) as f32);
            std::thread::sleep(Duration::from_millis(100));
        }
        drop(stopping);
        let results: Vec<_> = jobs.into_iter().map(|j| j.join().unwrap_or_else(|_| Err("crashed".into()))).collect();
        // the page that failed, not those it stopped
        results.iter().find(|r| r.as_ref().is_err_and(|e| e != STOPPED)).or(results.iter().find(|r| r.is_err())).cloned().unwrap_or(Ok(()))
    })
}

const STOPPED: &str = "ยกเลิกแล้ว";

fn record_one(take: &Take, levels: &[Levels], work: &Path, fps: usize, frames: &AtomicUsize, stop: &AtomicBool) -> Result<(), String> {
    let mut page = Page::open(&take.file, work)?;
    let mut child = no_window(Command::new("ffmpeg"))
        .args(["-hide_banner", "-loglevel", "error", "-y", "-threads", "1", "-f", "image2pipe", "-c:v", "mjpeg", "-framerate", &fps.to_string(), "-i", "pipe:0"])
        .args(["-vf", "scale=1920:1080:out_color_matrix=bt709:out_range=tv,format=yuv420p", "-c:v", "libx264", "-preset", "ultrafast", "-threads", "2", "-crf", "12"])
        .arg(&take.out)
        .stdin(Stdio::piped())
        .spawn()
        .map_err(|e| format!("เรียก ffmpeg ไม่ได้ (ติดตั้ง ffmpeg ก่อน): {e}"))?;
    let mut stdin = child.stdin.take().ok_or("ffmpeg: no stdin")?;
    for n in 0..CLIP * fps {
        if stop.load(Ordering::Relaxed) {
            return Err(STOPPED.into());
        }
        frames.fetch_add(1, Ordering::Relaxed);
        if stdin.write_all(&page.at(n as f64 / fps as f64, Some(levels.get(take.from + n).unwrap_or(&[0.0; 128])))?).is_err() {
            break; // ffmpeg stopped: its exit code tells
        }
    }
    drop(stdin);
    if child.wait().map_err(|e| e.to_string())?.success() { Ok(()) } else { Err("ffmpeg: บันทึกพื้นหลัง HTML ไม่สำเร็จ".into()) }
}

/// Record `files` and put them in a random order that lasts `secs`, each fading into the next.
/// A page that only moves is recorded once and used again; one that moves with the music (`sound`)
/// is recorded for each place it has in the song.
/// Gives a list for ffmpeg's concat reader, which opens one piece at a time: a graph of all the
/// clips would hold gigabytes of frames.
pub fn sequence(files: &[PathBuf], sound: &[PathBuf], secs: f64, work: &Path, fps: usize, progress: &dyn Fn(f32)) -> Result<PathBuf, String> {
    let mut order = order(files.len(), secs);
    let mut hears = vec![false; files.len()];
    for (i, f) in files.iter().enumerate().filter(|(i, _)| order.contains(i)) {
        progress(0.0);
        hears[i] = listens(f, work)?;
    }
    let levels = if hears.contains(&true) { spectrum::of(sound, fps)? } else { Vec::new() };
    let mut takes: Vec<Take> = Vec::new();
    for (place, clip) in order.iter_mut().enumerate() {
        let file = files[*clip].clone();
        let from = if hears[*clip] { place * (CLIP - FADE) * fps } else { 0 };
        if hears[*clip] {
            *clip = files.len() + place; // a clip of its own
        }
        let out = work.join(format!("page{clip}.mkv"));
        if !takes.iter().any(|t| t.out == out) {
            takes.push(Take { file, out, from });
        }
    }
    record(&takes, &levels, work, fps, progress)?;
    join(&order, work, fps, progress)
}

fn join(order: &[usize], work: &Path, fps: usize, progress: &dyn Fn(f32)) -> Result<PathBuf, String> {
    let clip = |i: usize| work.join(format!("page{i}.mkv"));
    let (fade, end) = (FADE * fps, CLIP * fps);
    let mut made = std::collections::HashSet::new();
    let mut list = String::new();
    let mut piece = |name: String, clips: &[usize], graph: String| {
        list += &format!("file '{name}'\n");
        if !made.insert(name.clone()) {
            return Ok(());
        }
        let mut c = no_window(Command::new("ffmpeg"));
        c.args(["-hide_banner", "-loglevel", "error", "-nostdin", "-y"]);
        for &i in clips {
            c.arg("-i").arg(clip(i));
        }
        // all pieces alike: where the pixel format changes, ffmpeg starts its filters anew and drops frames
        c.args(["-filter_complex", &graph, "-pix_fmt", "yuv420p", "-c:v", "libx264", "-preset", "veryfast", "-crf", "12", "-bf", "0"]).arg(work.join(&name));
        let out = c.output().map_err(|e| format!("เรียก ffmpeg ไม่ได้ (ติดตั้ง ffmpeg ก่อน): {e}"))?;
        if out.status.success() { Ok(()) } else { Err(format!("ffmpeg: {}", String::from_utf8_lossy(&out.stderr).trim())) }
    };
    let cut = |from: usize, to: usize| format!("trim=start_frame={from}:end_frame={to},setpts=PTS-STARTPTS,settb=1/{fps}");
    let (first, last) = (order[0], order[order.len() - 1]);
    piece(format!("head{first}.mkv"), &[first], cut(0, fade))?;
    for (n, &i) in order.iter().enumerate() {
        progress(1.0);
        piece(format!("body{i}.mkv"), &[i], cut(fade, end - fade))?;
        if let Some(&next) = order.get(n + 1) {
            let graph = format!("[0:v]{}[a];[1:v]{}[b];[a][b]xfade=duration={FADE}:offset=0", cut(end - fade, end), cut(0, fade));
            piece(format!("fade{i}-{next}.mkv"), &[i, next], graph)?;
        }
    }
    piece(format!("tail{last}.mkv"), &[last], cut(end - fade, end))?;
    let path = work.join("pages.txt");
    std::fs::write(&path, list).map_err(|e| e.to_string())?;
    Ok(path)
}

/// Which page plays when: all of them in a random order, then again in another, never one twice
/// in a row, until `secs` are filled.
fn order(pages: usize, secs: f64) -> Vec<usize> {
    let count = ((secs - FADE as f64) / (CLIP - FADE) as f64).ceil().max(1.0) as usize;
    let mut out: Vec<usize> = Vec::new();
    while out.len() < count {
        let mut round: Vec<usize> = (0..pages).collect();
        fastrand::shuffle(&mut round);
        if pages > 1 && out.last() == round.first() {
            round.rotate_left(1);
        }
        out.extend(round);
    }
    out.truncate(count);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn random_order_fills_the_song() {
        for pages in 1..5 {
            let o = order(pages, 240.0);
            assert!(o.len() * (CLIP - FADE) + FADE >= 240 && o.iter().all(|&p| p < pages));
            assert!(pages == 1 || o.windows(2).all(|w| w[0] != w[1]));
            assert!((0..pages).all(|p| o.contains(&p)));
        }
        assert_eq!(order(3, 5.0).len(), 1);
    }

    #[test]
    fn browsers_fit_in_memory() {
        assert_eq!(room(Some(900)), 0);
        assert_eq!(room(Some(6 * 1024)), 4);
        assert_eq!(room(None), 3);
        assert!(!cfg!(target_os = "linux") || spare_memory().unwrap() > 0);
    }

    #[test]
    fn addresses() {
        assert_eq!(address("a ก#.html"), format!("{SITE}a%20%E0%B8%81%23.html"));
        let root = std::env::temp_dir().join(format!("uk-site-{}-{}", std::process::id(), env!("CARGO_PKG_NAME")));
        let folder = root.join("page");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("ก #.js"), "0123456789").unwrap();
        std::fs::write(root.join("secret"), "x").unwrap();
        assert!(local(&folder, &(address("ก #.js") + "?v=1")).is_some());
        for bad in ["../secret", "..%2Fsecret", "%2Fetc%2Fpasswd", "none.js", ""] {
            assert_eq!(local(&folder, &format!("{SITE}{bad}")), None, "{bad}");
        }
        let a = answer(&folder, &json!({ "url": address("ก #.js"), "headers": { "Range": "bytes=2-4" } }));
        assert!(a["responseCode"] == 206 && a["body"] == "MjM0" && a["responseHeaders"][2]["value"] == "bytes 2-4/10", "{a}");
        let _ = std::fs::remove_dir_all(root);
    }

    /// No frame is lost where the pieces meet; skipped without ffmpeg.
    #[test]
    fn joined_pages_keep_every_frame() {
        let work = std::env::temp_dir().join(format!("uk-join-{}-{}", std::process::id(), env!("CARGO_PKG_NAME")));
        std::fs::create_dir_all(&work).unwrap();
        for i in 0..2 {
            let mut c = Command::new("ffmpeg");
            c.args(["-loglevel", "error", "-f", "lavfi", "-i", &format!("testsrc=s=320x180:r=30:d={CLIP}"), "-pix_fmt", "yuv420p"]).arg(work.join(format!("page{i}.mkv")));
            if c.status().is_err() {
                return;
            }
        }
        let list = join(&[0, 1, 0, 1], &work, 30, &|_| {}).unwrap();
        // as in the export: a second picture laid over it
        let mut c = Command::new("ffmpeg");
        c.args(["-f", "concat", "-safe", "0", "-i"]).arg(list).args(["-f", "lavfi", "-i", "color=red@0.5:s=320x180:r=30,format=yuva420p"]);
        let out = c.args(["-filter_complex", "[0:v]fps=30[a];[a][1:v]overlay=shortest=1", "-c:v", "libx264", "-preset", "ultrafast"]).arg(work.join("out.mp4")).output().unwrap();
        let log = String::from_utf8_lossy(&out.stderr);
        let frames: usize = log.rsplit("frame=").next().unwrap().split_whitespace().next().unwrap().parse().unwrap();
        assert_eq!(frames, (4 * (CLIP - FADE) + FADE) * 30, "{log}");
        let _ = std::fs::remove_dir_all(work);
    }

    /// Script, timer and CSS motion are all where they should be at 2 s; skipped without a browser.
    #[test]
    fn a_page_moves_by_our_clock() {
        if browser().is_none() {
            return;
        }
        let work = std::env::temp_dir().join(format!("uk-page-{}-{}", std::process::id(), env!("CARGO_PKG_NAME")));
        std::fs::create_dir_all(&work).unwrap();
        let file = work.join("ทดสอบ 1.html");
        let html = "<style>body{margin:0;background:#000}div{position:absolute;width:100px;height:100px;background:#fff}
            #c{top:200px;animation:m 4s linear infinite}@keyframes m{to{transform:translateX(1600px)}}</style>
            <div id=a></div><div id=b style='top:400px'></div><div id=c></div>
            <script>let n=0;setInterval(()=>b.style.left=100*++n+'px',500);
            const f=t=>{a.style.left=t/2+'px';requestAnimationFrame(f)};requestAnimationFrame(f)</script>";
        std::fs::write(&file, html).unwrap();
        let mut page = Page::open(&file, &work).unwrap();
        let mut last = Vec::new();
        for n in 0..=60 {
            last = page.at(n as f64 / 30.0, None).unwrap();
        }
        let picture = image::load_from_memory(&last).unwrap().to_luma8();
        let left = |y: u32| (0..1920).find(|&x| picture.get_pixel(x, y)[0] > 128).unwrap();
        for (what, y, x) in [("requestAnimationFrame", 50, 1000), ("setInterval", 450, 400), ("CSS", 250, 800)] {
            assert!(left(y).abs_diff(x) <= 2, "{what}: {} instead of {x}", left(y));
        }
        drop(page);
        assert!(!listens(&file, &work).unwrap());

        // a Wallpaper Engine page: a script and a picture beside it, its settings, and the music
        std::fs::write(work.join("project.json"), "\u{feff}{\"general\":{\"properties\":{\"size\":{\"value\":300}}}}").unwrap();
        image::RgbImage::from_pixel(1, 1, image::Rgb([255; 3])).save(work.join("white.png")).unwrap();
        std::fs::write(work.join("main.js"), "
            let size = 0, white = 0;
            window.wallpaperPropertyListener = { applyUserProperties: p => { if (p.size) size = p.size.value; } };
            const i = new Image(); i.src = 'white.png';
            i.onload = () => { const g = document.createElement('canvas').getContext('2d'); g.drawImage(i, 0, 0); white = g.getImageData(0, 0, 1, 1).data[0]; };
            window.wallpaperRegisterAudioListener(l => { bar.style.cssText = `background:rgb(${white} ${white} ${white});width:100px;height:100px;position:absolute;left:${size + l[3] * 1000 + l.length}px`; });").unwrap();
        let file = work.join("we.html");
        std::fs::write(&file, "<body style='margin:0;background:#000'><div id=bar></div><script src=main.js></script>").unwrap();
        assert!(listens(&file, &work).unwrap());
        let mut levels = [0.0; 128];
        levels[3] = 0.5;
        let mut page = Page::open(&file, &work).unwrap();
        let picture = image::load_from_memory(&page.at(0.1, Some(&levels)).unwrap()).unwrap().to_luma8();
        assert_eq!((0..1920).find(|&x| picture.get_pixel(x, 50)[0] > 128), Some(300 + 500 + 128));
        drop(page);
        let picture = image::load_from_memory(&still(&file, &work).unwrap()).unwrap().to_luma8();
        let left = 300.0 + spectrum::example()[3] * 1000.0 + 128.0;
        assert!((0..1920).find(|&x| picture.get_pixel(x, 50)[0] > 128).unwrap().abs_diff(left as u32) <= 2);

        // the program closes in the middle: the browser goes too
        let mut page = Page::open(&file, &work).unwrap();
        assert_eq!(running().len(), 1);
        close_all();
        assert!(running().is_empty() && page.at(0.1, None).is_err());
        drop(page);
        let _ = std::fs::remove_dir_all(work);
    }
}
