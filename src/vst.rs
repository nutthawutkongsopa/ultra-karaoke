//! Plugin host: VST 2.4 (`vst2`) and VST 3 (`vst3_host`) effects and instruments behind one type,
//! the running instances, the scan, and the native windows for plugin editors.

use crate::engine::EngineCfg;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

pub const BLOCK: usize = crate::player::BLOCK;

/// A plugin found by the scan.
#[derive(Clone, PartialEq, Debug, Default, Serialize, Deserialize)]
pub struct VstInfo {
    /// The file, or the `.vst3` bundle folder.
    pub path: String,
    pub name: String,
    pub vendor: String,
    /// VST 3 class id in hex: one file can hold several plugins. "" for VST 2.
    #[serde(default)]
    pub uid: String,
    /// Plays notes, instead of changing sound.
    #[serde(default)]
    pub instrument: bool,
}

impl VstInfo {
    pub fn slot(&self) -> VstSlot {
        VstSlot { path: self.path.clone(), name: self.name.clone(), uid: self.uid.clone(), id: new_id(), state: String::new() }
    }

    pub fn format(&self) -> &'static str {
        if is_vst3(Path::new(&self.path)) { "VST3" } else { "VST2" }
    }
}

/// A plugin in use: an effect in a chain, or the instrument of a synth-mixer group.
#[derive(Clone, PartialEq, Debug, Default, Serialize, Deserialize)]
pub struct VstSlot {
    pub path: String,
    pub name: String,
    #[serde(default)]
    pub uid: String,
    /// Which running instance is this slot's; unique in the whole config.
    pub id: u64,
    /// `Backend::state`, "" = the plugin's own defaults.
    #[serde(default)]
    pub state: String,
}

pub fn new_id() -> u64 {
    static LAST: AtomicU64 = AtomicU64::new(0);
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(1, |d| d.as_micros() as u64);
    let last = LAST.fetch_max(now, Ordering::Relaxed);
    if last < now { now } else { LAST.fetch_add(1, Ordering::Relaxed) + 1 }
}

pub fn is_vst3(p: &Path) -> bool {
    p.extension().is_some_and(|e| e.eq_ignore_ascii_case("vst3"))
}

static TEMPO: AtomicU32 = AtomicU32::new(0);

/// Song tempo, for tempo-synced plugins.
pub fn set_tempo(bpm: f64) {
    TEMPO.store((bpm as f32).to_bits(), Ordering::Relaxed);
}

pub fn tempo() -> f64 {
    let t = f32::from_bits(TEMPO.load(Ordering::Relaxed)) as f64;
    if t < 1.0 { 120.0 } else { t }
}

pub fn millis() -> u64 {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    START.get_or_init(std::time::Instant::now).elapsed().as_millis() as u64 + 1
}

pub fn hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    bytes.iter().flat_map(|b| [HEX[(b >> 4) as usize] as char, HEX[(b & 15) as usize] as char]).collect()
}

/// None when damaged.
pub fn from_hex(s: &str) -> Option<Vec<u8>> {
    s.as_bytes().chunks(2).map(|c| u8::from_str_radix(std::str::from_utf8(c).ok()?, 16).ok()).collect()
}

/// Channel buffers handed to a plugin; channels past the stereo pair (sidechains) stay silent.
pub struct Io {
    bufs: Vec<[f32; BLOCK]>,
    pub ins: Vec<*mut f32>,
    pub outs: Vec<*mut f32>,
    /// Channels of the main input and output (0 to 2 are used).
    main: (usize, usize),
}

impl Io {
    pub fn new(ins: usize, outs: usize) -> Io {
        Io::with_main(ins, outs, (ins, outs))
    }

    /// `main`: how many of the channels belong to the main busses, which come first.
    pub fn with_main(ins: usize, outs: usize, main: (usize, usize)) -> Io {
        let mut bufs = vec![[0.0; BLOCK]; ins + outs];
        let ptrs: Vec<*mut f32> = bufs.iter_mut().map(|b| b.as_mut_ptr()).collect();
        Io { ins: ptrs[..ins].to_vec(), outs: ptrs[ins..].to_vec(), bufs, main }
    }

    pub fn feed(&mut self, l: &[f32], r: &[f32]) {
        let n = l.len();
        for b in &mut self.bufs {
            b.fill(0.0); // plugins may write to their inputs or leave outputs untouched
        }
        match self.main.0 {
            0 => {}
            1 => self.bufs[0].iter_mut().zip(l.iter().zip(r)).for_each(|(b, (l, r))| *b = (l + r) * 0.5),
            _ => {
                self.bufs[0][..n].copy_from_slice(l);
                self.bufs[1][..n].copy_from_slice(r);
            }
        }
    }

    /// Copy the result out, unless it is garbage: one NaN would stay in every filter and reverb after this plugin.
    pub fn take(&self, l: &mut [f32], r: &mut [f32]) -> bool {
        let (n, first) = (l.len(), self.ins.len());
        let (ol, or) = (&self.bufs[first][..n], &self.bufs[first + (self.main.1 > 1) as usize][..n]);
        let ok = ol.iter().chain(or).all(|s| s.is_finite());
        if ok {
            l.copy_from_slice(ol);
            r.copy_from_slice(or);
        }
        ok
    }
}

// ---------- plugin instance ----------

/// One plugin format. `process` runs on the audio thread, everything else on the UI thread.
pub trait Backend: Send + Sync {
    /// (name, vendor)
    fn name(&self) -> (String, String);
    fn instrument(&self) -> bool;
    fn set_sample_rate(&self, sr: f32);
    /// Switch processing off and on, which clears filters and tails.
    fn restart(&self);
    /// Run up to `BLOCK` samples in place, playing `midi` at the start. None: busy, nothing was
    /// done; Some(false): it gave garbage, the buffers are unchanged.
    fn process(&self, l: &mut [f32], r: &mut [f32], midi: &[[u8; 3]]) -> Option<bool>;
    /// When a setting last changed (`millis`, 0 = nothing new).
    fn changed_at(&self) -> &AtomicU64;
    fn param_count(&self) -> i32;
    /// (name, value 0..1, value as the plugin shows it)
    fn param(&self, i: i32) -> (String, f32, String);
    fn set_param(&self, i: i32, v: f32);
    /// Everything the user set, as text.
    fn state(&self) -> String;
    /// Apply a saved state; a damaged one is ignored.
    fn set_state(&self, s: &str);
    fn has_editor(&self) -> bool;
    fn editor_size(&self) -> Option<(u32, u32)>;
    /// `window`: HWND, or X11 window id.
    fn open_editor(&self, window: *mut c_void) -> Result<(), String>;
    fn close_editor(&self);
    /// Every frame while open; returns the size the plugin asks for, if it changed.
    fn idle_editor(&self) -> Option<(u32, u32)>;
}

#[derive(Default)]
struct Notes {
    /// Waiting for the next block.
    queue: Vec<[u8; 3]>,
    /// Sounding, so that they can be released whatever happens to the routing: (channel, key).
    held: Vec<(u8, u8)>,
}

pub struct Plugin {
    be: Box<dyn Backend>,
    notes: Mutex<Notes>,
    /// State last applied or captured.
    last: Mutex<String>,
    /// The last block came out as garbage (NaN) and was left out.
    failing: AtomicBool,
    /// `millis` of the last `revive`.
    revived_at: AtomicU64,
}

impl std::ops::Deref for Plugin {
    type Target = dyn Backend;
    fn deref(&self) -> &Self::Target {
        &*self.be
    }
}

impl Plugin {
    pub fn new(be: Box<dyn Backend>) -> Plugin {
        let notes = Mutex::new(Notes { queue: Vec::with_capacity(512), held: Vec::with_capacity(128) });
        Plugin { be, notes, last: Mutex::default(), failing: AtomicBool::new(false), revived_at: AtomicU64::new(0) }
    }

    pub fn load(path: &str, uid: &str, sr: f32) -> Result<Plugin, String> {
        Ok(Plugin::new(if is_vst3(Path::new(path)) { Box::new(crate::vst3_host::Vst3::load(path, uid, sr)?) } else { Box::new(crate::vst2::Vst2::load(path, sr)?) }))
    }

    /// Queue a MIDI message for the next block.
    pub fn midi(&self, m: [u8; 3]) {
        let mut n = self.notes.lock().unwrap();
        let key = (m[0] & 15, m[1]);
        match m[0] & 0xF0 {
            0x90 if m[2] > 0 => n.held.push(key),
            0x80 | 0x90 => n.held.retain(|h| *h != key),
            _ => {}
        }
        n.queue.push(m);
    }

    /// Release the notes held on `ch`, and its sustain pedal.
    pub fn notes_off(&self, ch: u8) {
        let n = &mut *self.notes.lock().unwrap();
        n.queue.push([0xB0 | ch, 64, 0]);
        n.queue.extend(n.held.extract_if(.., |h| h.0 == ch).map(|(ch, key)| [0x80 | ch, key, 0]));
    }

    /// Run a block. While the UI thread is reconfiguring the plugin the block passes dry.
    pub fn process(&self, l: &mut [f32], r: &mut [f32]) {
        let mut n = self.notes.lock().unwrap();
        if let Some(ok) = self.be.process(l, r, &n.queue) {
            n.queue.clear();
            self.failing.store(!ok, Ordering::Relaxed);
        }
    }

    pub fn failing(&self) -> bool {
        self.failing.load(Ordering::Relaxed)
    }

    /// Restart a failing plugin. Without this it stays broken after the setting that broke it is
    /// changed (ZamEQ2 fails while a peak band is at exactly 0 dB, its default).
    fn revive(&self) {
        let (now, last) = (millis(), self.revived_at.load(Ordering::Relaxed));
        if self.failing() && (last == 0 || now >= last + 200) {
            self.revived_at.store(now, Ordering::Relaxed);
            self.restart();
        }
    }

    fn info(&self, path: &str, uid: &str) -> VstInfo {
        let (name, vendor) = self.name();
        let name = if name.is_empty() { crate::vst2::stem(path) } else { name };
        VstInfo { path: path.into(), name, vendor, uid: uid.into(), instrument: self.instrument() }
    }
}

// ---------- running instances ----------

/// Instances by `VstSlot::id`; None = failed to load. They outlive the player's FX chains, so
/// rerouting or an audio restart neither reloads a plugin nor closes its editor.
static RACK: Mutex<Option<HashMap<u64, Option<Arc<Plugin>>>>> = Mutex::new(None);

fn rack<R>(f: impl FnOnce(&mut HashMap<u64, Option<Arc<Plugin>>>) -> R) -> R {
    f(RACK.lock().unwrap().get_or_insert_default())
}

pub fn get(id: u64) -> Option<Arc<Plugin>> {
    rack(|r| r.get(&id).cloned().flatten())
}

/// Load the plugins `cfg` plays through and drop the ones it no longer has. Call on the UI thread
/// before handing `cfg` to the player: loading can take seconds. Returns the first new failure.
/// `sr`: the output rate; given when audio starts, which also retries failed plugins.
pub fn sync(cfg: &EngineCfg, sr: Option<f32>) -> Option<String> {
    static RATE: AtomicU32 = AtomicU32::new(0);
    if let Some(sr) = sr {
        RATE.store(sr.to_bits(), Ordering::Relaxed);
        rack(|r| r.retain(|_, p| p.is_some()));
    }
    let sr = f32::from_bits(RATE.load(Ordering::Relaxed));
    if sr <= 0.0 {
        return None; // no audio yet
    }
    let mut err = None;
    for s in cfg.active_vst() {
        let p = match rack(|r| r.get(&s.id).cloned()) {
            Some(None) => continue,
            Some(Some(p)) => {
                p.set_sample_rate(sr);
                p
            }
            None => {
                let p = Plugin::load(&s.path, &s.uid, sr).map(Arc::new).map_err(|e| err = err.take().or(Some(format!("VST {}: {e}", s.name)))).ok();
                rack(|r| r.insert(s.id, p.clone()));
                let Some(p) = p else { continue };
                p
            }
        };
        let mut last = p.last.lock().unwrap();
        if !s.state.is_empty() && *last != s.state {
            p.set_state(&s.state);
            last.clone_from(&s.state);
        }
    }
    let keep: std::collections::HashSet<u64> = cfg.all_vst().map(|s| s.id).collect();
    let gone: Vec<_> = rack(|r| r.extract_if(|id, _| !keep.contains(id)).collect());
    drop(gone); // outside the lock: closing a plugin calls into it
    err
}

/// Every frame: timers and events VST 3 plugins registered, restarts of plugins that got stuck.
pub fn idle() {
    crate::vst3_host::run_loop();
    let all: Vec<_> = rack(|r| r.values().flatten().cloned().collect());
    all.iter().for_each(|p| p.revive());
}

/// On exit, once nothing plays any more.
pub fn close_all() {
    let all = rack(std::mem::take);
    drop(all); // outside the lock: closing a plugin calls into it
}

/// States that changed since last time: of plugins whose controls have settled, or of all (`force`).
pub fn changed(force: bool) -> Vec<(u64, String)> {
    let all: Vec<_> = rack(|r| r.iter().filter_map(|(id, p)| Some((*id, p.clone()?))).collect());
    let now = millis();
    all.into_iter()
        .filter_map(|(id, p)| {
            let at = p.changed_at().load(Ordering::Relaxed);
            if !force && (at == 0 || now < at + 500) {
                return None;
            }
            p.changed_at().store(0, Ordering::Relaxed);
            let s = p.state();
            let mut last = p.last.lock().unwrap();
            (!s.is_empty() && *last != s).then(|| {
                last.clone_from(&s);
                (id, s)
            })
        })
        .collect()
}

// ---------- scan ----------

/// VST 2 file extension.
const EXT: &str = if cfg!(windows) { "dll" } else { "so" };

/// What the file dialog offers. On Linux a VST 3 is a folder: its `.so` inside stands for it.
pub const FILE_EXTS: &[&str] = if cfg!(windows) { &["dll", "vst3", "DLL", "VST3"] } else { &["so"] };

/// The usual plugin folders that exist on this machine (where the add dialogs start).
pub fn default_dirs() -> Vec<String> {
    let mut v: Vec<PathBuf> = std::env::var_os("VST_PATH").map(|p| std::env::split_paths(&p).collect()).unwrap_or_default();
    if cfg!(windows) {
        let base = std::env::var_os("ProgramFiles").map_or_else(|| PathBuf::from(r"C:\Program Files"), PathBuf::from);
        v.extend(["VSTPlugins", "VstPlugins", r"Steinberg\VSTPlugins", r"Common Files\VST2", r"Common Files\Steinberg\VST2", r"Common Files\VST3"].map(|d| base.join(d)));
        v.dedup_by_key(|p| p.to_string_lossy().to_lowercase());
    } else {
        let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
        v.extend([".vst", ".vst3"].map(|d| home.join(d)));
        v.extend(["/usr/lib/vst", "/usr/lib/vst3", "/usr/local/lib/vst", "/usr/local/lib/vst3"].map(PathBuf::from));
    }
    v.retain(|p| p.is_dir());
    v.into_iter().map(|p| p.to_string_lossy().into_owned()).collect()
}

fn find(p: &Path, depth: u8, out: &mut Vec<PathBuf>) {
    if is_vst3(p) {
        out.push(p.into()); // a bundle folder is one plugin; do not look inside
    } else if p.is_dir() {
        if depth > 0 {
            std::fs::read_dir(p).into_iter().flatten().flatten().for_each(|e| find(&e.path(), depth - 1, out));
        }
    } else if p.extension().is_some_and(|x| x.eq_ignore_ascii_case(EXT)) {
        out.push(p.into());
    }
}

fn files_of(paths: &[PathBuf], known: &[String]) -> Vec<PathBuf> {
    let mut files = Vec::new();
    for p in paths {
        // a binary picked from inside a bundle means the bundle
        let p = p.ancestors().find(|a| is_vst3(a) && a.is_dir()).unwrap_or(p);
        if p.is_dir() { find(p, 9, &mut files) } else { files.push(p.into()) }
    }
    files.sort();
    files.dedup();
    files.retain(|f| !known.iter().any(|k| Path::new(k) == f));
    files
}

/// The plugins among `paths` (files, or folders searched through), and the files that are
/// not usable ones. Files in `known` are left out. Each file is opened in its own process
/// (`probe`), so a plugin that crashes or hangs is only skipped. `done` counts files.
pub fn scan(paths: &[PathBuf], known: &[String], done: &AtomicUsize) -> (Vec<VstInfo>, Vec<(PathBuf, &'static str)>) {
    let (mut found, mut bad) = (Vec::new(), Vec::new());
    for f in files_of(paths, known) {
        match probe_process(&f) {
            Ok(v) => found.extend(v),
            Err(why) => bad.push((f, why)),
        }
        done.fetch_add(1, Ordering::Relaxed);
    }
    (found, bad)
}

/// The plugins in a file, or why there are none (an i18n key).
fn probe_process(file: &Path) -> Result<Vec<VstInfo>, &'static str> {
    use std::process::{Command, Stdio};
    let run = || {
        let mut child = Command::new(std::env::current_exe()?).arg("vst-info").arg(file).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn()?;
        let start = std::time::Instant::now();
        let mut hung = false;
        while child.try_wait()?.is_none() {
            if start.elapsed().as_secs() >= 20 {
                child.kill()?;
                child.wait()?;
                hung = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let mut s = Vec::new();
        std::io::Read::read_to_end(&mut child.stdout.take().unwrap(), &mut s)?;
        Ok::<_, std::io::Error>((s, hung, child.wait()?.code()))
    };
    // the plugin may have printed lines of its own; what was reported before a crash is usable
    let Ok((out, hung, code)) = run() else { return Err("เปิดไฟล์ไม่ได้") };
    let out = String::from_utf8_lossy(&out);
    let found: Vec<VstInfo> = out.lines().filter_map(|l| serde_json::from_str(l).ok()).collect();
    if !found.is_empty() {
        return Ok(found);
    }
    Err(match code {
        _ if hung => "ไม่ตอบสนอง",
        Some(2) if out.contains("ELFCLASS32") || out.contains("os error 193") => "ไม่ใช่ปลั๊กอิน 64 บิต",
        Some(2) => "ไม่ใช่ปลั๊กอิน VST หรือขาดไฟล์ที่ต้องใช้",
        _ => "ปลั๊กอินปิดตัวเองระหว่างตรวจสอบ",
    })
}

/// `ultra-karaoke vst-info <file>`: print one JSON line per plugin in the file.
pub fn probe(path: &str) -> Result<(), String> {
    let uids = if is_vst3(Path::new(path)) { crate::vst3_host::classes(path)? } else { vec![String::new()] };
    let mut res = Err("no plugin in the file".to_string());
    for uid in uids {
        res = res.or(Plugin::load(path, &uid, 44100.0).and_then(|p| {
            // the plugin must also survive a block of audio
            p.process(&mut [0.0; BLOCK], &mut [0.0; BLOCK]);
            println!("{}", serde_json::to_string(&p.info(path, &uid)).map_err(|e| e.to_string())?);
            Ok(())
        }));
    }
    res
}

// ---------- editor window ----------

/// A plugin's own editor in a native window. Lives on the UI thread; call `poll` every frame.
pub struct Editor {
    pub id: u64,
    plugin: Arc<Plugin>,
    win: native::Window,
}

impl Editor {
    pub fn open(id: u64, title: &str) -> Result<Editor, String> {
        let plugin = get(id).filter(|p| p.has_editor()).ok_or("no editor")?;
        let size = plugin.editor_size().unwrap_or((640, 400));
        let win = native::Window::new(title, size)?;
        plugin.open_editor(win.handle())?;
        if let Some(s) = plugin.editor_size().filter(|s| *s != size) {
            win.resize(s); // some plugins know their size only once open
        }
        win.show_children();
        Ok(Editor { id, plugin, win })
    }

    pub fn raise(&self) {
        self.win.raise();
    }

    /// Keep the editor alive; false once the user closed it or its plugin was removed.
    pub fn poll(&mut self) -> bool {
        if let Some(s) = self.plugin.idle_editor() {
            self.win.resize(s);
        }
        !self.win.closed() && get(self.id).is_some()
    }
}

impl Drop for Editor {
    fn drop(&mut self) {
        self.plugin.close_editor(); // before its parent window goes
        // plugins do not report everything done in their window (a sample file loaded): read the settings once more
        self.plugin.changed_at().store(1, Ordering::Relaxed);
    }
}

/// X11, also on a Wayland desktop (through XWayland): plugin editors on Linux are X11 windows.
#[cfg(not(windows))]
mod native {
    use x11rb::connection::Connection;
    use x11rb::protocol::Event;
    use x11rb::protocol::xproto::*;
    use x11rb::rust_connection::RustConnection;
    use x11rb::wrapper::ConnectionExt as _;

    pub struct Window {
        conn: RustConnection,
        id: u32,
        wm_delete: u32,
    }

    impl Window {
        pub fn new(title: &str, size: (u32, u32)) -> Result<Window, String> {
            Self::create(title, size).map_err(|e| format!("X11: {e}"))
        }

        fn create(title: &str, (w, h): (u32, u32)) -> Result<Window, Box<dyn std::error::Error>> {
            let (conn, screen) = x11rb::connect(None)?;
            let screen = &conn.setup().roots[screen];
            let (root, black) = (screen.root, screen.black_pixel);
            let id = conn.generate_id()?;
            let aux = CreateWindowAux::new().background_pixel(black);
            conn.create_window(x11rb::COPY_DEPTH_FROM_PARENT, id, root, 0, 0, w as u16, h as u16, 0, WindowClass::INPUT_OUTPUT, 0, &aux)?;
            let atom = |n: &str| -> Result<u32, Box<dyn std::error::Error>> { Ok(conn.intern_atom(false, n.as_bytes())?.reply()?.atom) };
            let wm_delete = atom("WM_DELETE_WINDOW")?;
            conn.change_property32(PropMode::REPLACE, id, atom("WM_PROTOCOLS")?, AtomEnum::ATOM, &[wm_delete])?;
            conn.change_property8(PropMode::REPLACE, id, atom("_NET_WM_NAME")?, atom("UTF8_STRING")?, title.as_bytes())?;
            conn.change_property8(PropMode::REPLACE, id, AtomEnum::WM_CLASS, AtomEnum::STRING, b"ultra-karaoke\0ultra-karaoke\0")?;
            let win = Window { conn, id, wm_delete };
            win.resize((w, h));
            win.conn.map_window(id)?;
            win.conn.sync()?; // the plugin looks the window up from its own connection
            Ok(win)
        }

        pub fn handle(&self) -> *mut std::ffi::c_void {
            self.id as usize as *mut _
        }

        pub fn resize(&self, (w, h): (u32, u32)) {
            let hint = Some((w as i32, h as i32));
            let hints = x11rb::properties::WmSizeHints { min_size: hint, max_size: hint, ..Default::default() };
            let _ = hints.set_normal_hints(&self.conn, self.id);
            let _ = self.conn.configure_window(self.id, &ConfigureWindowAux::new().width(w).height(h));
            let _ = self.conn.flush();
        }

        /// Some toolkits leave mapping their window to the host.
        pub fn show_children(&self) {
            let tree = self.conn.sync().ok().and_then(|()| self.conn.query_tree(self.id).ok()?.reply().ok());
            for w in tree.map(|t| t.children).unwrap_or_default() {
                let _ = self.conn.map_window(w);
            }
            let _ = self.conn.flush();
        }

        pub fn raise(&self) {
            let _ = self.conn.configure_window(self.id, &ConfigureWindowAux::new().stack_mode(StackMode::ABOVE));
            let _ = self.conn.flush();
        }

        pub fn closed(&self) -> bool {
            loop {
                match self.conn.poll_for_event() {
                    Ok(Some(Event::ClientMessage(m))) if m.data.as_data32()[0] == self.wm_delete => return true,
                    Ok(Some(_)) => {}
                    Ok(None) => return false,
                    Err(_) => return true,
                }
            }
        }
    }

    impl Drop for Window {
        fn drop(&mut self) {
            let _ = self.conn.destroy_window(self.id);
            let _ = self.conn.sync();
        }
    }
}

#[cfg(windows)]
mod native {
    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::WindowsAndMessaging::*;

    pub struct Window(HWND);

    const STYLE: u32 = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX | WS_CLIPCHILDREN;

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain([0]).collect()
    }

    /// The close button only hides the window; `closed` sees that and the owner destroys it.
    unsafe extern "system" fn proc(h: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        unsafe {
            if msg == WM_CLOSE {
                ShowWindow(h, SW_HIDE);
                return 0;
            }
            DefWindowProcW(h, msg, w, l)
        }
    }

    impl Window {
        /// Its messages are pumped by the app's own event loop, which runs on the same thread.
        pub fn new(title: &str, size: (u32, u32)) -> Result<Window, String> {
            let (class, title) = (wide("UltraKaraokeVst"), wide(title));
            unsafe {
                let inst = GetModuleHandleW(std::ptr::null());
                let wc = WNDCLASSW {
                    lpfnWndProc: Some(proc),
                    hInstance: inst,
                    hCursor: LoadCursorW(std::ptr::null_mut(), IDC_ARROW),
                    lpszClassName: class.as_ptr(),
                    ..std::mem::zeroed()
                };
                RegisterClassW(&wc); // fails harmlessly when already registered
                let h = CreateWindowExW(0, class.as_ptr(), title.as_ptr(), STYLE, CW_USEDEFAULT, CW_USEDEFAULT, 100, 100, std::ptr::null_mut(), std::ptr::null_mut(), inst, std::ptr::null());
                if h.is_null() {
                    return Err(std::io::Error::last_os_error().to_string());
                }
                let win = Window(h);
                win.resize(size);
                ShowWindow(h, SW_SHOW);
                Ok(win)
            }
        }

        pub fn handle(&self) -> *mut std::ffi::c_void {
            self.0
        }

        pub fn resize(&self, (w, h): (u32, u32)) {
            let mut r = RECT { left: 0, top: 0, right: w as i32, bottom: h as i32 };
            unsafe {
                AdjustWindowRectEx(&mut r, STYLE, 0, 0);
                SetWindowPos(self.0, std::ptr::null_mut(), 0, 0, r.right - r.left, r.bottom - r.top, SWP_NOMOVE | SWP_NOZORDER);
            }
        }

        pub fn show_children(&self) {}

        pub fn raise(&self) {
            unsafe {
                ShowWindow(self.0, SW_RESTORE);
                SetForegroundWindow(self.0);
            }
        }

        pub fn closed(&self) -> bool {
            unsafe { IsWindowVisible(self.0) == 0 }
        }
    }

    impl Drop for Window {
        fn drop(&mut self) {
            unsafe { DestroyWindow(self.0) };
        }
    }
}

/// Run `be` as instance `id`.
#[cfg(test)]
pub fn install(id: u64, be: Box<dyn Backend>) {
    rack(|r| r.insert(id, Some(Arc::new(Plugin::new(be)))));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hosts_a_plugin() {
        let p = crate::vst2::tests::fake_plugin();
        assert_eq!(p.info("/x/y.so", "").name, "Fake");
        let (mut l, mut r) = ([0.8; BLOCK], [0.1; BLOCK]);
        p.process(&mut l, &mut r);
        assert_eq!((l[5], r[5]), (0.4, 0.4));
        let saved = p.state();
        assert_eq!(saved, "p0:0.5");
        p.set_param(0, 0.25);
        p.set_state("garbage");
        p.set_state("p0:oops");
        assert_eq!(p.param(0).1, 0.25);
        p.set_state(&saved);
        assert_eq!(p.param(0).1, 0.5);
        // a plugin gone wrong must not poison the chain
        p.set_param(0, f32::NAN);
        l = [0.8; BLOCK];
        p.process(&mut l, &mut r);
        assert_eq!((l[0], p.failing()), (0.8, true));
        // and works again once the bad setting is gone
        p.set_param(0, 0.5);
        p.revive();
        p.process(&mut l, &mut r);
        assert_eq!((l[0], p.failing()), (0.4, false));
        assert!(new_id() < new_id());
    }

    #[test]
    fn scan_paths() {
        let dir = std::env::temp_dir().join(format!("uk-vst-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        let (a, b, txt) = (dir.join("a").with_extension(EXT), dir.join("sub/b").with_extension(EXT), dir.join("c.txt"));
        [&a, &b, &txt].iter().for_each(|f| std::fs::write(f, "x").unwrap());
        // folder and file together: each file once, subfolders too, listed ones left out
        let known = [b.to_string_lossy().into_owned()];
        assert_eq!(files_of(&[dir.clone(), a.clone()], &[]), [a.clone(), b]);
        assert_eq!(files_of(std::slice::from_ref(&dir), &known), [a]);
        // a VST3 bundle is one plugin, also when the binary inside is what was picked
        let bundle = dir.join("v.vst3");
        let inner = bundle.join("Contents/x86_64-linux/v").with_extension(EXT);
        std::fs::create_dir_all(inner.parent().unwrap()).unwrap();
        std::fs::write(&inner, "x").unwrap();
        assert_eq!(files_of(&[dir.clone(), inner], &known), [dir.join("a").with_extension(EXT), bundle]);
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Every ZamAudio and DPF plugin installed on this machine or under `UK_VST` (both formats):
    /// loads, keeps its state, effects pass sound, instruments play a note and stop.
    #[test]
    fn installed_plugins() {
        let mut files = Vec::new();
        let dirs = std::env::var("UK_VST").map_or_else(|_| default_dirs(), |d| vec![d]);
        dirs.iter().for_each(|d| find(Path::new(d), 9, &mut files));
        files.retain(|f| std::env::var("UK_VST").is_ok() || f.to_string_lossy().contains("Zam"));
        for f in files {
            let path = f.to_string_lossy();
            let uids = if is_vst3(&f) { crate::vst3_host::classes(&path).unwrap() } else { vec![String::new()] };
            for uid in uids {
                let p = Plugin::load(&path, &uid, 48000.0).unwrap_or_else(|e| panic!("{path}: {e}"));
                let info = p.info(&path, &uid);
                let run = |n: usize, amp: f32| {
                    (0..n).map(|b| {
                        let mut l: [f32; BLOCK] = std::array::from_fn(|i| ((b * BLOCK + i) as f32 * 0.05).sin() * amp);
                        let mut r = l;
                        p.process(&mut l, &mut r);
                        l.iter().chain(&r).map(|s| s.abs()).sum::<f32>()
                    }).sum::<f32>()
                };
                run(4, 0.0);
                if p.param_count() > 0 {
                    let v = p.param(0).1;
                    p.set_param(0, if v > 0.5 { 0.0 } else { 1.0 });
                    run(4, 0.0);
                    let (changed, s) = (p.param(0).1, p.state());
                    p.set_param(0, v);
                    run(4, 0.0);
                    p.set_state(&s);
                    run(4, 0.0);
                    assert!((p.param(0).1 - changed).abs() < 1e-3, "{path}: {} != {changed}", p.param(0).1);
                    p.set_param(0, v);
                }
                let heard = if info.instrument {
                    run(50, 0.0);
                    p.midi([0x90, 60, 100]);
                    let on = run(100, 0.0);
                    p.notes_off(0);
                    run(8000, 0.0);
                    let off = run(100, 0.0);
                    assert!(on > 1.0 && off < on * 0.05, "{path}: on {on} off {off}");
                    on
                } else {
                    run(200, 0.3)
                };
                eprintln!("{} {} by {}: instrument {} params {} level {heard:.1}", info.format(), info.name, info.vendor, info.instrument, p.param_count());
                assert!(heard.is_finite());
            }
        }
    }
}
