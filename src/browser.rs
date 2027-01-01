//! Chrome or Edge without a window, showing an HTML page from disk: for the video export, which draws it
//! frame by frame, and for the player's stage, where it plays live.

use crate::i18n::t;
use crate::ytdlp::no_window;
use serde_json::{Value, json};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};
use tungstenite::{Message, WebSocket};

/// Size of a page that plays live. At 1920x1080 a browser that draws without the graphics chip gets to 18 of
/// the 30 pictures a second.
pub const LIVE: [usize; 2] = [1280, 720];

pub fn browser() -> Option<PathBuf> {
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

pub fn running() -> std::sync::MutexGuard<'static, Vec<Child>> {
    RUNNING.lock().unwrap_or_else(|e| e.into_inner())
}

/// Stop every browser: the program is closing, perhaps in the middle of an export.
pub fn close_all() {
    for mut child in running().drain(..) {
        let _ = child.kill();
        let _ = child.wait();
    }
}

/// Delete a folder of the browser, whose helpers may still write there for a moment after it was killed.
pub fn remove(dir: &Path) {
    for _ in 0..50 {
        match std::fs::remove_dir_all(dir) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => std::thread::sleep(std::time::Duration::from_millis(20)),
            _ => return,
        }
    }
}

/// A browser with one page open, its clock stopped at 0.
pub struct Page {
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
        remove(&self.profile);
    }
}

impl Page {
    /// `scripts` run before the page's own. `live` = somebody watches it as it plays.
    pub fn open(file: &Path, work: &Path, scripts: &[&str], live: bool) -> Result<Page, String> {
        let browser = browser().ok_or_else(|| t("พื้นหลัง HTML ต้องมี Google Chrome, Chromium หรือ Microsoft Edge ในเครื่อง"))?;
        if !file.is_file() {
            return Err(format!("{} {}", t("ไม่พบไฟล์"), file.display()));
        }
        static COUNT: AtomicUsize = AtomicUsize::new(0);
        let profile = work.join(format!("browser-{}", COUNT.fetch_add(1, Ordering::Relaxed)));
        std::fs::create_dir_all(&profile).map_err(|e| e.to_string())?;
        let mut c = no_window(Command::new(browser));
        c.args(["--headless=new", "--remote-debugging-port=0", "--no-first-run", "--no-default-browser-check", "--mute-audio", "--hide-scrollbars"]);
        // or it asks to unlock the wallet of the desktop, and waits for an answer
        c.args(["--password-store=basic", "--use-mock-keychain"]);
        // canvas pages with WebGL also work where there is no graphics card to use
        c.arg("--enable-unsafe-swiftshader");
        let [w, h] = if live { LIVE } else { [1920, 1080] };
        c.arg(format!("--window-size={w},{h}"));
        if !live {
            // nobody watches: a picture need not wait for the next refresh of a screen
            c.args(["--disable-frame-rate-limit", "--disable-gpu-vsync"]);
        }
        c.arg(format!("--user-data-dir={}", profile.display())).arg("about:blank");
        #[cfg(target_os = "linux")]
        if live {
            use std::os::unix::process::CommandExt;
            unsafe extern "C" {
                fn prctl(option: i32, ...) -> i32;
            }
            // a player that crashes takes it along; `live` only, as this goes by the thread that starts it
            unsafe {
                c.pre_exec(|| {
                    prctl(1, 9usize); // PR_SET_PDEATHSIG, SIGKILL
                    Ok(())
                });
            }
        }
        let child = c.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().map_err(|e| format!("{}: {e}", t("เปิดเบราว์เซอร์ไม่ได้")))?;
        let pid = child.id();
        running().push(child);
        let mut page = Page { pid, profile, folder: PathBuf::new(), socket: None, session: String::new(), id: 0 };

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
            // `close_all` may have stopped it meanwhile
            if since.elapsed() > Duration::from_secs(30) || !running().iter().any(|c| c.id() == pid) {
                return Err(t("เบราว์เซอร์ไม่ตอบ").into());
            }
            std::thread::sleep(Duration::from_millis(50));
        };
        let stream = TcpStream::connect(format!("127.0.0.1:{port}")).map_err(|e| format!("Chrome: {e}"))?;
        let _ = stream.set_nodelay(true);
        stream.set_read_timeout(Some(Duration::from_secs(60))).map_err(|e| e.to_string())?;
        let (socket, _) = tungstenite::client(format!("ws://127.0.0.1:{port}{path}"), stream).map_err(|e| format!("Chrome: {e}"))?;
        page.socket = Some(socket);

        let target = page.call("Target.createTarget", json!({ "url": "about:blank" }))?["targetId"].clone();
        let session = page.call("Target.attachToTarget", json!({ "targetId": target, "flatten": true }))?;
        page.session = session["sessionId"].as_str().unwrap_or_default().into();
        page.call("Page.enable", json!({}))?;
        page.call("Emulation.setDeviceMetricsOverride", json!({ "width": w, "height": h, "deviceScaleFactor": 1, "mobile": false }))?;
        for source in [include_str!("wallpaper.js")].iter().chain(scripts) {
            page.call("Page.addScriptToEvaluateOnNewDocument", json!({ "source": source }))?;
        }
        page.call("Fetch.enable", json!({ "patterns": [{ "urlPattern": format!("{SITE}*") }] }))?;
        page.load(file)?;
        Ok(page)
    }

    pub fn load(&mut self, file: &Path) -> Result<(), String> {
        self.folder = std::path::absolute(file).ok().and_then(|f| f.parent().map(Path::to_path_buf)).unwrap_or_default();
        self.call("Page.navigate", json!({ "url": address(&file.file_name().unwrap_or_default().to_string_lossy()) }))?;
        self.wait(|m| m["method"] == "Page.loadEventFired")?;
        let user = properties(&self.folder);
        self.run(&format!("document.fonts.ready.then(() => __properties({user}))")).map(|_| ())
    }

    /// How long `next` waits.
    pub fn patience(&self, time: Duration) -> Result<(), String> {
        self.socket.as_ref().ok_or("no socket")?.get_ref().set_read_timeout(Some(time)).map_err(|e| e.to_string())
    }

    /// The next message, or `None` when none came in time. Requests for files are answered on the way.
    pub fn next(&mut self) -> Result<Option<Value>, String> {
        use std::io::ErrorKind::{TimedOut, WouldBlock};
        loop {
            let message = match self.socket.as_mut().ok_or("no socket")?.read() {
                Err(tungstenite::Error::Io(e)) if matches!(e.kind(), TimedOut | WouldBlock) => return Ok(None),
                m => m.map_err(|e| format!("Chrome: {e}"))?,
            };
            let Message::Text(text) = message else { continue };
            let v: Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
            if v["method"] != "Fetch.requestPaused" {
                return Ok(Some(v));
            }
            let mut a = answer(&self.folder, &v["params"]["request"]);
            a["requestId"] = v["params"]["requestId"].clone();
            self.send("Fetch.fulfillRequest", a)?;
        }
    }

    fn wait(&mut self, wanted: impl Fn(&Value) -> bool) -> Result<Value, String> {
        let since = Instant::now();
        while since.elapsed() < Duration::from_secs(60) {
            if let Some(v) = self.next()?.filter(&wanted) {
                return Ok(v);
            }
        }
        Err(t("เบราว์เซอร์ไม่ตอบ").into())
    }

    /// Send without waiting for the answer, which will have the number given back.
    pub fn send(&mut self, method: &str, params: Value) -> Result<u64, String> {
        self.id += 1;
        let id = self.id;
        let mut m = json!({ "id": id, "method": method, "params": params });
        if !self.session.is_empty() {
            m["sessionId"] = json!(self.session);
        }
        self.socket.as_mut().ok_or("no socket")?.send(Message::text(m.to_string())).map_err(|e| format!("Chrome: {e}"))?;
        Ok(id)
    }

    pub fn call(&mut self, method: &str, params: Value) -> Result<Value, String> {
        let id = self.send(method, params)?;
        let mut answer = self.wait(|v| v["id"] == id)?;
        match answer["error"]["message"].as_str() {
            Some(e) => Err(format!("Chrome: {method}: {e}")),
            None => Ok(answer["result"].take()),
        }
    }

    pub fn run(&mut self, script: &str) -> Result<Value, String> {
        let mut r = self.call("Runtime.evaluate", json!({ "expression": script, "awaitPromise": true, "returnByValue": true }))?;
        match r["exceptionDetails"]["exception"]["description"].as_str() {
            Some(e) => Err(format!("HTML: {e}")),
            None => Ok(r["result"]["value"].take()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
