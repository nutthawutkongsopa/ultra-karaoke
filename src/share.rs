//! The stage as a picture for other screens: a small web server that any browser on the local network can watch,
//! 1280×720, no sound. Viewers can only look: nothing they send changes anything. `app/share.rs` hands over the shapes,
//! this file turns them into pixels on its own thread (no graphics card involved) and sends them as H.264 (`crate::film`),
//! or as JPEG pictures to a browser that cannot play that. JPEG takes about five times the data.

use crate::i18n::t;
use egui::epaint::{ClippedPrimitive, Mesh, Primitive, Vertex};
use egui::{Color32, ColorImage, Pos2, Rect, TextureId};
use std::collections::{HashMap, VecDeque};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{IpAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{SyncSender, sync_channel};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

pub const PORT: u16 = 47811;
pub const SIZE: [usize; 2] = [1280, 720];
pub const FPS: f64 = 30.0;
/// Width, height, JPEG quality and H.264 bits per second: the full picture, and smaller ones for viewers whose network
/// is too slow for it. Each takes about a third of the data of the one before.
const LEVELS: [(usize, usize, u8, u32); 3] = [(SIZE[0], SIZE[1], 75, 3_000_000), (960, 540, 55, 1_200_000), (640, 360, 45, 500_000)];
const MAX_CONNS: usize = 32;
/// Pictures on their way to a viewer at once: enough that a slow answer does not hold up the next one, few enough
/// that a network too slow for all of them gets fewer pictures instead of late ones.
const AHEAD: usize = 3;
/// The same for H.264, whose pictures are small.
const FILM_AHEAD: usize = 10;
/// A viewer this many pictures behind starts afresh; the pieces of film are kept for as long.
const FILM_LATE: usize = 20;
/// Pictures between two that a viewer can start with, at least: those are big.
const FILM_STARTS: u64 = 15;
/// ... and at most: a player can only throw away what is before one. share.html counts on it.
const FILM_WHOLE: u64 = 300;
/// Something is sent at least this often, and answered, so that both sides notice when the other is gone.
const BEAT: Duration = Duration::from_secs(4);
const GONE: Duration = Duration::from_secs(10);
const PAGE: &str = include_str!("share.html");

pub type Images = HashMap<TextureId, Arc<ColorImage>>;

/// One picture to be made: what egui would give the graphics card. `origin` is where its top left corner is.
pub struct Scene {
    pub shapes: Vec<ClippedPrimitive>,
    pub images: Images,
    pub origin: Pos2,
}

pub enum Stage {
    #[cfg_attr(target_os = "android", allow(dead_code))]
    Scene(Scene),
    /// Drawn already.
    #[cfg(target_os = "android")]
    Picture(ColorImage),
}

/// A piece of film: its place on the time line, whether a viewer can start with it, and the bytes.
type Piece = (u64, bool, Arc<Vec<u8>>);

#[derive(Default)]
struct Last {
    /// The newest picture's number; 0 = none yet.
    n: u64,
    /// It as JPEG, for each level that somebody watches.
    jpg: [Arc<Vec<u8>>; LEVELS.len()],
    /// The newest pieces of film of each level, and what a viewer needs before the first.
    film: [(Arc<Vec<u8>>, VecDeque<Piece>); LEVELS.len()],
}

#[derive(Default)]
struct Shared {
    last: Mutex<Last>,
    new: Condvar,
    /// Viewers on each level: of JPEG, of film.
    levels: [[AtomicUsize; LEVELS.len()]; 2],
    /// Somebody waits for a piece to start with.
    starts: [AtomicBool; LEVELS.len()],
    /// When each viewer was last heard, and its level: one that lost the connection goes on with that.
    seen: Mutex<HashMap<IpAddr, (Instant, usize)>>,
    conns: AtomicUsize,
    stop: AtomicBool,
}

pub struct Server {
    shared: Arc<Shared>,
    stages: SyncSender<Stage>,
    #[cfg(test)]
    port: u16,
}

impl Drop for Server {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Relaxed);
        self.shared.new.notify_all();
    }
}

impl Server {
    pub fn start(port: u16) -> std::io::Result<Self> {
        let tcp = TcpListener::bind(("0.0.0.0", port))?;
        tcp.set_nonblocking(true)?;
        #[cfg(test)]
        let port = tcp.local_addr()?.port();
        let shared = Arc::new(Shared::default());
        let (stages, rx) = sync_channel::<Stage>(1);
        // drawn and packed at the same time, one picture apart
        let (drawn, pictures) = sync_channel::<Arc<ColorImage>>(1);
        let newest = Arc::new(Mutex::new(None));
        let to_film = newest.clone();
        std::thread::spawn(move || {
            for stage in rx {
                let img = Arc::new(match stage {
                    Stage::Scene(s) => ColorImage::new(SIZE, draw(&s)),
                    #[cfg(target_os = "android")]
                    Stage::Picture(img) => img,
                });
                *to_film.lock().unwrap() = Some(img.clone());
                if drawn.send(img).is_err() {
                    break;
                }
            }
        });
        for level in 0..LEVELS.len() {
            let (s, newest) = (shared.clone(), newest.clone());
            std::thread::spawn(move || film(&s, level, &newest));
        }
        let s = shared.clone();
        std::thread::spawn(move || {
            let (mut before, mut had) = (Arc::new(ColorImage::default()), [false; LEVELS.len()]);
            for img in pictures {
                let want: [bool; LEVELS.len()] = std::array::from_fn(|i| s.levels[0][i].load(Ordering::Relaxed) > 0);
                if want == [false; LEVELS.len()] || img == before && want == had {
                    continue;
                }
                let files = std::array::from_fn(|i| if want[i] { Arc::new(jpeg(&img, LEVELS[i])) } else { Default::default() });
                let mut last = s.last.lock().unwrap();
                (last.n, last.jpg) = (last.n + 1, files);
                s.new.notify_all();
                drop(last);
                (before, had) = (img, want);
            }
        });
        let s = shared.clone();
        std::thread::spawn(move || {
            while !s.stop.load(Ordering::Relaxed) {
                match tcp.accept() {
                    Ok((sock, from)) if s.conns.load(Ordering::Relaxed) < MAX_CONNS => {
                        s.conns.fetch_add(1, Ordering::Relaxed);
                        let s = s.clone();
                        std::thread::spawn(move || {
                            serve(&sock, from.ip(), &s);
                            s.conns.fetch_sub(1, Ordering::Relaxed);
                        });
                    }
                    Ok(_) => {}
                    Err(_) => std::thread::sleep(Duration::from_millis(50)),
                }
            }
        });
        Ok(Server {
            shared,
            stages,
            #[cfg(test)]
            port,
        })
    }

    /// How many devices are watching. Nothing has to be drawn for 0.
    pub fn viewers(&self) -> usize {
        let mut seen = self.shared.seen.lock().unwrap();
        seen.retain(|_, (at, _)| at.elapsed() < GONE);
        seen.len()
    }

    /// Where pictures go that are drawn already. One is skipped when the one before is still on its way.
    #[cfg(target_os = "android")]
    pub fn pictures(&self) -> SyncSender<Stage> {
        self.stages.clone()
    }

    /// Skipped when the one before is still being made.
    pub fn show(&self, scene: Scene) {
        let _ = self.stages.try_send(Stage::Scene(scene));
    }
}

/// Make a level's film while somebody watches it, a picture every 1/30 s whether it changed or not: players stop at a gap.
fn film(s: &Shared, level: usize, newest: &Mutex<Option<Arc<ColorImage>>>) {
    let (w, h, _, bits) = LEVELS[level];
    let begin = Instant::now();
    let (mut film, mut yuv, mut from) = (None, None, None);
    let (mut n, mut started) = (0, 0);
    while !s.stop.load(Ordering::Relaxed) {
        let img = newest.lock().unwrap().clone();
        let Some(img) = img.filter(|_| s.levels[1][level].load(Ordering::Relaxed) > 0) else {
            if film.take().is_some() {
                s.last.lock().unwrap().film[level].1.clear();
            }
            std::thread::sleep(Duration::from_millis(30));
            continue;
        };
        // all levels share one time line, so that a viewer can change
        let due = begin + Duration::from_secs_f64((n + 1) as f64 / FPS);
        std::thread::sleep(due.saturating_duration_since(Instant::now()));
        n = (n + 1).max((begin.elapsed().as_secs_f64() * FPS) as u64);
        if from.as_ref().is_none_or(|f| !Arc::ptr_eq(f, &img)) {
            yuv = Some(crate::film::yuv(&scaled(&img, w, h)));
            from = Some(img);
        }
        if film.is_none() {
            match crate::film::Film::new([w, h], bits) {
                Ok(f) => film = Some(f),
                Err(e) => {
                    eprintln!("H.264: {e}");
                    std::thread::sleep(Duration::from_secs(1));
                    continue;
                }
            }
        }
        let (Some(film_), Some(yuv)) = (&mut film, &yuv) else { continue };
        let start = n >= started + FILM_WHOLE || n >= started + FILM_STARTS && s.starts[level].swap(false, Ordering::Relaxed);
        let Some(new) = film_.add(yuv, n, start) else {
            film = None;
            continue;
        };
        if new.is_empty() {
            continue;
        }
        started = new.iter().filter(|p| p.1).map(|p| p.0).max().unwrap_or(started);
        let mut last = s.last.lock().unwrap();
        let (head, pieces) = &mut last.film[level];
        if **head != film_.head {
            *head = Arc::new(film_.head.clone());
        }
        pieces.extend(new.into_iter().map(|(n, key, piece)| (n, key, Arc::new(piece))));
        while pieces.len() > FILM_LATE {
            pieces.pop_front();
        }
        s.new.notify_all();
    }
}

fn serve(mut sock: &TcpStream, from: IpAddr, s: &Shared) -> Option<()> {
    sock.set_nonblocking(false).ok()?; // Windows hands down the listener's mode
    sock.set_nodelay(true).ok()?;
    sock.set_read_timeout(Some(GONE)).ok()?;
    sock.set_write_timeout(Some(Duration::from_secs(5))).ok()?;
    let mut r = BufReader::new(sock);
    let mut head = r.by_ref().take(8 * 1024);
    let mut line = || {
        let mut l = String::new();
        head.read_line(&mut l).ok()?;
        l.ends_with('\n').then(|| l.trim_end().to_string()) // else cut off, or too long
    };
    let path = line()?.strip_prefix("GET ")?.split(' ').next()?.to_string();
    let mut fields = HashMap::new();
    loop {
        let l = line()?;
        let Some((k, v)) = l.split_once(':') else { break };
        fields.insert(k.to_lowercase(), v.trim().to_string());
    }
    if path == "/ws" || path == "/film" {
        // other web sites may not watch through a visitor's browser
        if fields.get("origin").is_some_and(|o| o.split_once("://").map(|o| o.1) != fields.get("host").map(String::as_str)) {
            return None;
        }
        let key = format!("{}258EAFA5-E914-47DA-95CA-C5AB0DC85B11", fields.get("sec-websocket-key")?);
        let key = base64::Engine::encode(&base64::prelude::BASE64_STANDARD, sha1_smol::Sha1::from(key).digest().bytes());
        write!(sock, "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {key}\r\n\r\n").ok()?;
        return stream(sock, r, from, s, path == "/film");
    }
    let (status, page) = if path == "/" { ("200 OK", PAGE.replace("{lost}", t("ขาดการเชื่อมต่อ กำลังลองใหม่…"))) } else { ("404 Not Found", String::new()) };
    write!(sock, "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n{page}", page.len()).ok()
}

/// How well a viewer keeps up, and the level it gets for it.
struct Pace {
    level: usize,
    /// When the pictures it has not answered yet were sent.
    sent: VecDeque<Instant>,
    /// How long an answer takes, in seconds, smoothed.
    delay: f32,
    /// The shortest it took: how far away the viewer is.
    least: f32,
    changed: Instant,
    /// Wait this long before trying a better level; longer each time that did not work out.
    patience: Duration,
}

impl Pace {
    fn new(now: Instant, level: usize) -> Self {
        Pace { level, sent: VecDeque::new(), delay: 0.05, least: 0.1, changed: now, patience: Duration::from_secs(8) }
    }

    fn answered(&mut self, now: Instant) {
        let Some(at) = self.sent.pop_front() else { return };
        let took = (now - at).as_secs_f32().min(1.0);
        self.delay += (took - self.delay) * 0.2;
        self.least = self.least.min(took);
        let since = now - self.changed;
        if self.delay > self.least * 1.5 + 0.08 && since > Duration::from_millis(1500) && self.level + 1 < LEVELS.len() {
            if since < Duration::from_secs(10) {
                self.patience = (self.patience * 2).min(Duration::from_secs(120));
            }
            self.level += 1;
        } else if self.delay < self.least + 0.03 && since > self.patience && self.level > 0 {
            self.level -= 1;
        } else {
            return;
        }
        (self.changed, self.delay) = (now, self.least + 0.05);
    }
}

/// Send the pictures as WebSocket messages. The page answers each with "p", and an empty one with "b".
fn stream(sock: &TcpStream, mut r: BufReader<&TcpStream>, from: IpAddr, s: &Shared, film: bool) -> Option<()> {
    let now = Instant::now();
    let mut level = s.seen.lock().unwrap().get(&from).filter(|(at, _)| at.elapsed() < GONE).map_or(0, |v| v.1);
    // `pace` is only locked by who holds `last`, or the sender could miss a wake-up
    let (pace, open) = (Mutex::new(Pace::new(now, level)), AtomicBool::new(true));
    let levels = &s.levels[usize::from(film)];
    levels[level].fetch_add(1, Ordering::Relaxed);
    s.starts[level].fetch_or(film, Ordering::Relaxed);
    s.seen.lock().unwrap().insert(from, (now, level));
    std::thread::scope(|threads| {
        threads.spawn(|| {
            while let Some(m) = answer(&mut r) {
                let now = Instant::now();
                let _last = s.last.lock().unwrap();
                let mut pace = pace.lock().unwrap();
                if m == b"p" {
                    pace.answered(now);
                    s.new.notify_all();
                }
                s.seen.lock().unwrap().insert(from, (now, pace.level));
            }
            let _last = s.last.lock().unwrap();
            open.store(false, Ordering::Relaxed);
            s.new.notify_all();
        });
        // the picture sent last; for film `None` until there is one to start with
        let mut have = None;
        let running = || open.load(Ordering::Relaxed) && !s.stop.load(Ordering::Relaxed);
        while running() {
            let mut last = s.last.lock().unwrap();
            let until = Instant::now() + BEAT;
            let body = loop {
                let left = until.saturating_duration_since(Instant::now());
                if !running() || left.is_zero() {
                    break Vec::new();
                }
                let mut pace = pace.lock().unwrap();
                if pace.level != level {
                    levels[level].fetch_sub(1, Ordering::Relaxed);
                    level = pace.level;
                    levels[level].fetch_add(1, Ordering::Relaxed);
                    if film {
                        have = None;
                        s.starts[level].store(true, Ordering::Relaxed);
                    }
                }
                let next = if film {
                    next_piece(&last.film[level], &mut have, pace.sent.len() < FILM_AHEAD, &s.starts[level])
                } else {
                    // a level nobody had before comes with the next picture
                    let new = have != Some(last.n) && !last.jpg[level].is_empty() && pace.sent.len() < AHEAD;
                    new.then(|| {
                        have = Some(last.n);
                        last.jpg[level].to_vec()
                    })
                };
                if let Some(body) = next {
                    pace.sent.push_back(Instant::now());
                    break body;
                }
                drop(pace);
                last = s.new.wait_timeout(last, left).unwrap().0;
            };
            drop(last);
            if message(sock, &body).is_err() {
                break;
            }
        }
        let _ = sock.shutdown(std::net::Shutdown::Both); // ends the thread above
    });
    levels[level].fetch_sub(1, Ordering::Relaxed);
    None
}

/// What a viewer that has the film up to `have` gets next. Each picture builds on the one before, so none can be left
/// out: one too far behind waits for a new start instead.
fn next_piece((head, pieces): &(Arc<Vec<u8>>, VecDeque<Piece>), have: &mut Option<u64>, room: bool, start: &AtomicBool) -> Option<Vec<u8>> {
    if let Some(n) = *have {
        let at = pieces.iter().position(|p| p.0 > n)?;
        // the oldest one kept may not follow the one it has
        if at > 0 {
            return room.then(|| {
                *have = Some(pieces[at].0);
                pieces[at].2.to_vec()
            });
        }
        *have = None;
        start.store(true, Ordering::Relaxed);
    }
    if !room {
        return None;
    }
    let Some((n, _, piece)) = pieces.iter().rev().take(3).find(|p| p.1) else {
        start.store(true, Ordering::Relaxed); // asked for each time: it may have missed the last one
        return None;
    };
    *have = Some(*n);
    Some([head.as_slice(), piece].concat())
}

fn message(mut to: &TcpStream, body: &[u8]) -> std::io::Result<()> {
    let mut m = vec![0x82, 127]; // binary, whole; the length follows
    if body.is_empty() {
        m[1] = 0;
    } else if let Ok(n) = u16::try_from(body.len()) {
        if n < 126 {
            m[1] = n as u8;
        } else {
            m[1] = 126;
            m.extend(n.to_be_bytes());
        }
    } else {
        m.extend((body.len() as u64).to_be_bytes());
    }
    m.extend(body);
    to.write_all(&m)
}

/// The next short message from a browser; `None` when it hung up or sent something else.
fn answer(r: &mut impl Read) -> Option<Vec<u8>> {
    let mut head = [0; 6]; // kind, length, and the mask browsers must use
    r.read_exact(&mut head).ok()?;
    let len = head[1].checked_sub(0x80).filter(|n| *n < 126)?;
    if head[0] & 0x0f == 8 {
        return None; // goodbye
    }
    let mut body = vec![0; len.into()];
    r.read_exact(&mut body).ok()?;
    body.iter_mut().enumerate().for_each(|(i, b)| *b ^= head[2 + i % 4]);
    Some(body)
}

fn jpeg(img: &ColorImage, (w, h, quality, _): (usize, usize, u8, u32)) -> Vec<u8> {
    let mut out = Vec::new();
    let mut e = jpeg_encoder::Encoder::new(&mut out, quality);
    e.set_sampling_factor(jpeg_encoder::SamplingFactor::F_2_2);
    let _ = e.encode(scaled(img, w, h).as_raw(), w as u16, h as u16, jpeg_encoder::ColorType::Rgba);
    out
}

fn scaled(img: &ColorImage, w: usize, h: usize) -> std::borrow::Cow<'_, ColorImage> {
    if [w, h] == img.resolution() {
        return std::borrow::Cow::Borrowed(img);
    }
    let k = img.width() as f32 / w as f32;
    let at = |i: usize| (i as f32 + 0.5) * k - 0.5;
    let mut px = vec![Color32::BLACK; w * h];
    in_bands(&mut px, w, |top, band| {
        for (y, row) in band.chunks_mut(w).enumerate() {
            row.iter_mut().enumerate().for_each(|(x, p)| *p = texel(img, at(x), at(top + y)));
        }
    });
    std::borrow::Cow::Owned(ColorImage::new([w, h], px))
}

// ---------- pixels ----------

/// Work on a picture `width` wide with a few threads: each gets its first row's number and its rows.
fn in_bands(px: &mut [Color32], width: usize, work: impl Fn(usize, &mut [Color32]) + Sync) {
    let rows = (px.len() / width).div_ceil(std::thread::available_parallelism().map_or(1, |n| n.get().min(4)));
    std::thread::scope(|s| {
        for (i, band) in px.chunks_mut(rows * width).enumerate() {
            let work = &work;
            s.spawn(move || work(i * rows, band));
        }
    });
}

fn draw(scene: &Scene) -> Vec<Color32> {
    let mut px = vec![Color32::BLACK; SIZE[0] * SIZE[1]];
    in_bands(&mut px, SIZE[0], |top, band| {
        for p in &scene.shapes {
            if let Primitive::Mesh(m) = &p.primitive
                && let Some(img) = scene.images.get(&m.texture_id)
            {
                mesh(m, img, p.clip_rect.translate(-scene.origin.to_vec2()), scene.origin, top, band);
            }
        }
    });
    px
}

/// `px`: the rows from `top` on.
fn mesh(m: &Mesh, img: &ColorImage, clip: Rect, origin: Pos2, top: usize, px: &mut [Color32]) {
    let edge = |v: f32, max: usize| v.round().clamp(0.0, max as f32) as usize;
    let (x0, x1) = (edge(clip.left(), SIZE[0]), edge(clip.right(), SIZE[0]));
    let end = top + px.len() / SIZE[0];
    let (y0, y1) = (edge(clip.top(), SIZE[1]).clamp(top, end), edge(clip.bottom(), SIZE[1]).clamp(top, end));
    for tri in m.indices.as_chunks::<3>().0 {
        let v = tri.map(|i| {
            let v = m.vertices[i as usize];
            Vertex { pos: v.pos - origin.to_vec2(), ..v }
        });
        triangle(&v, img, [x0, x1], [y0, y1], top, px);
    }
}

/// Position in the picture (texels), then color: what changes evenly across a triangle.
type Values = [f32; 6];

fn triangle(v: &[Vertex; 3], img: &ColorImage, [cx0, cx1]: [usize; 2], [cy0, cy1]: [usize; 2], band: usize, px: &mut [Color32]) {
    let [a, b, c] = v.map(|v| v.pos);
    let area = (b.x - a.x) * (c.y - a.y) - (c.x - a.x) * (b.y - a.y);
    if area.abs() < 1e-6 {
        return;
    }
    let [w, h] = img.resolution().map(|n| n as f32);
    let vals = v.map(|v| -> Values { [v.uv.x * w - 0.5, v.uv.y * h - 0.5, v.color.r().into(), v.color.g().into(), v.color.b().into(), v.color.a().into()] });
    // how much each value grows per pixel to the right, and down
    let grow = |i: usize| {
        let (p, q) = (vals[1][i] - vals[0][i], vals[2][i] - vals[0][i]);
        ((p * (c.y - a.y) - q * (b.y - a.y)) / area, (q * (b.x - a.x) - p * (c.x - a.x)) / area)
    };
    let d: [(f32, f32); 6] = std::array::from_fn(grow);
    let one_texel = d[0] == (0.0, 0.0) && d[1] == (0.0, 0.0);
    let one_color = v[0].color == v[1].color && v[0].color == v[2].color;
    // a pixel belongs to the triangle its center is in, so that neighbours never both draw it
    let first = |p: f32, lo: usize, hi: usize| (p - 0.5).ceil().clamp(lo as f32, hi as f32) as usize;
    let (top, bottom) = (a.y.min(b.y).min(c.y), a.y.max(b.y).max(c.y));
    for y in first(top, cy0, cy1)..first(bottom, cy0, cy1) {
        let yc = y as f32 + 0.5;
        let (mut l, mut r) = (f32::MAX, f32::MIN);
        for (p, q) in [(a, b), (b, c), (c, a)] {
            if (p.y <= yc) != (q.y <= yc) {
                let x = p.x + (yc - p.y) * (q.x - p.x) / (q.y - p.y);
                (l, r) = (l.min(x), r.max(x));
            }
        }
        if l >= r {
            continue;
        }
        let (x0, x1) = (first(l, cx0, cx1), first(r, cx0, cx1));
        if x0 >= x1 {
            continue;
        }
        let (dx, dy) = (x0 as f32 + 0.5 - a.x, yc - a.y);
        let mut at: Values = std::array::from_fn(|i| vals[0][i] + d[i].0 * dx + d[i].1 * dy);
        let row = &mut px[(y - band) * SIZE[0]..][x0..x1];
        // not `round`, which is a call for each on older processors
        let color = |at: &Values| {
            let [r, g, b, a] = [at[2], at[3], at[4], at[5]].map(|v| (v + 0.5) as i32 as u8);
            Color32::from_rgba_premultiplied(r, g, b, a)
        };
        if one_texel && one_color {
            let s = tint(texel(img, at[0], at[1]), v[0].color);
            row.iter_mut().for_each(|p| *p = over(s, *p));
            continue;
        }
        if one_texel {
            let s = texel(img, at[0], at[1]);
            for p in row {
                *p = over(tint(s, color(&at)), *p);
                for i in 2..6 {
                    at[i] += d[i].0;
                }
            }
            continue;
        }
        for p in row {
            let s = tint(texel(img, at[0], at[1]), if one_color { v[0].color } else { color(&at) });
            *p = over(s, *p);
            for i in 0..if one_color { 2 } else { 6 } {
                at[i] += d[i].0;
            }
        }
    }
}

/// `a * b / 255`, rounded.
fn mul(a: u8, b: u8) -> u8 {
    let x = u32::from(a) * u32::from(b) + 128;
    ((x + (x >> 8)) >> 8) as u8
}

fn tint(s: Color32, c: Color32) -> Color32 {
    if c == Color32::WHITE {
        return s;
    }
    let (s, c) = (s.to_array(), c.to_array());
    let [r, g, b, a] = std::array::from_fn(|i| mul(s[i], c[i]));
    Color32::from_rgba_premultiplied(r, g, b, a)
}

fn over(s: Color32, under: Color32) -> Color32 {
    match s.a() {
        255 => s,
        0 if s == Color32::TRANSPARENT => under,
        a => {
            let (s, u) = (s.to_array(), under.to_array());
            let [r, g, b, _] = std::array::from_fn(|i| s[i].saturating_add(mul(u[i], 255 - a)));
            Color32::from_rgb(r, g, b)
        }
    }
}

/// Between the four pixels around (x, y).
fn texel(img: &ColorImage, x: f32, y: f32) -> Color32 {
    let [w, h] = img.resolution();
    if w == 0 || h == 0 {
        return Color32::TRANSPARENT;
    }
    let (x, y) = (x.clamp(0.0, (w - 1) as f32), y.clamp(0.0, (h - 1) as f32));
    let (x0, y0) = (x as usize, y as usize);
    let (fx, fy) = (((x - x0 as f32) * 256.0) as u64, ((y - y0 as f32) * 256.0) as u64);
    let (x1, y1) = ((x0 + 1).min(w - 1), (y0 + 1).min(h - 1));
    let px = img.pixels();
    let at = |x: usize, y: usize| px[y * w + x];
    let four = [at(x0, y0), at(x1, y0), at(x0, y1), at(x1, y1)];
    if four[1] == four[0] && four[2] == four[0] && four[3] == four[0] {
        return four[0];
    }
    // all four colors at once, 16 bits each
    let lanes = |c: Color32| {
        let c = u64::from(u32::from_le_bytes(c.to_array()));
        let c = (c | c << 16) & 0x0000_ffff_0000_ffff;
        (c | c << 8) & 0x00ff_00ff_00ff_00ff
    };
    let mix = |p: u64, q: u64, f: u64| ((p * (256 - f) + q * f) >> 8) & 0x00ff_00ff_00ff_00ff;
    let [p, q, r, s] = four.map(lanes);
    let c = mix(mix(p, q, fx), mix(r, s, fx), fy);
    let c = (c | c >> 8) & 0x0000_ffff_0000_ffff;
    let [r, g, b, a] = ((c | c >> 16) as u32).to_le_bytes();
    Color32::from_rgba_premultiplied(r, g, b, a)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scene(color: Color32) -> Scene {
        let full = Rect::from_min_size(Pos2::new(-5000.0, 0.0), egui::vec2(1280.0, 720.0));
        let mut m = Mesh::default();
        m.add_rect_with_uv(full, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), color);
        let img = ColorImage::new([2, 1], vec![Color32::WHITE, Color32::BLACK]);
        let shapes = vec![ClippedPrimitive { clip_rect: Rect::from_min_max(full.min, full.min + egui::vec2(1280.0, 360.0)), primitive: Primitive::Mesh(m) }];
        Scene { shapes, images: HashMap::from([(TextureId::default(), Arc::new(img))]), origin: full.min }
    }

    #[test]
    fn draws_each_pixel_once() {
        // half see-through: a pixel on the seam of the two triangles drawn twice or never would stand out
        let px = draw(&scene(Color32::from_white_alpha(128)));
        for y in 0..360 {
            let row = &px[y * 1280..][..1280];
            assert!(row[..320].iter().all(|c| c.r() == 128), "row {y}");
            assert!(row[960..].iter().all(|c| c.r() == 0), "row {y}");
        }
        assert!((60..=68).contains(&px[640].r()), "blended in between: {:?}", px[640]);
        assert!(px[360 * 1280..].iter().all(|c| *c == Color32::BLACK), "clipped");
    }

    fn ask(s: &Server, path: &str, more: &str) -> BufReader<TcpStream> {
        let mut c = TcpStream::connect(("127.0.0.1", s.port)).unwrap();
        c.set_read_timeout(Some(Duration::from_millis(1500))).unwrap();
        c.write_all(format!("GET {path} HTTP/1.1\r\nHost: me:1\r\n{more}\r\n").as_bytes()).unwrap();
        BufReader::new(c)
    }

    #[test]
    fn film_pieces_follow_each_other() {
        let start = AtomicBool::new(false);
        let mut all = (Arc::new(vec![9]), VecDeque::new());
        let mut have = None;
        let next = |all: &_, have: &mut _, room| next_piece(all, have, room, &start).map(|p| (p, start.swap(false, Ordering::Relaxed)));
        for n in 10..13 {
            all.1.push_back((n, n == 11, Arc::new(vec![n as u8])));
        }
        assert_eq!(next(&all, &mut have, true), Some((vec![9, 11], false)));
        assert_eq!(next(&all, &mut have, false), None);
        assert_eq!(next(&all, &mut have, true), Some((vec![12], false)));
        assert_eq!(next(&all, &mut have, true), None);
        // 13 was sent on and thrown away meanwhile
        all.1 = (14..18).map(|n| (n, false, Arc::new(vec![n as u8]))).collect();
        assert_eq!((next(&all, &mut have, true), have, start.load(Ordering::Relaxed)), (None, None, true));
        all.1.push_back((18, true, Arc::new(vec![18])));
        assert_eq!(next_piece(&all, &mut have, true, &start), Some(vec![9, 18]));
        // the start asked for came while the viewer had no room for it, and is gone
        have = None;
        start.store(false, Ordering::Relaxed);
        all.1 = (19..23).map(|n| (n, false, Arc::new(vec![n as u8]))).collect();
        assert_eq!((next_piece(&all, &mut have, false, &start), start.load(Ordering::Relaxed)), (None, false));
        assert_eq!((next_piece(&all, &mut have, true, &start), start.load(Ordering::Relaxed)), (None, true));
    }

    #[test]
    fn sends_film() {
        let s = Server::start(0).unwrap();
        s.show(scene(Color32::WHITE));
        let mut c = ask(&s, "/film", "Sec-WebSocket-Key: x\r\n");
        let mut line = String::new();
        while line != "\r\n" {
            line.clear();
            c.read_line(&mut line).unwrap();
        }
        let all: Vec<_> = (0..8).map(|_| picture(&mut c).unwrap()).collect();
        assert_eq!((&all[0][4..8], &all[1][4..8]), (&b"ftyp"[..], &b"moof"[..]));
    }

    #[test]
    fn slow_viewers_get_smaller_pictures() {
        let mut now = Instant::now();
        let mut p = Pace::new(now, 0);
        let mut run = |p: &mut Pace, secs: f32, delay: u64| {
            for _ in 0..(secs * 30.0) as usize {
                p.sent.push_back(now);
                now += Duration::from_millis(33);
                p.answered(now + Duration::from_millis(delay) - Duration::from_millis(33));
            }
            p.level
        };
        assert_eq!(run(&mut p, 20.0, 40), 0);
        assert_eq!(run(&mut p, 20.0, 90), 0, "far away, but it keeps up");
        assert_eq!(run(&mut p, 1.2, 200), 1);
        assert_eq!(run(&mut p, 6.0, 90), 1);
        assert_eq!(run(&mut p, 6.0, 200), 2);
        assert_eq!(run(&mut p, 60.0, 30), 0, "better again");
        // not up and down all the time where the better one does not work
        let mut changes = 0;
        for _ in 0..300 {
            let (l, delay) = (p.level, if p.level == 0 { 200 } else { 30 });
            changes += usize::from(run(&mut p, 1.0, delay) != l);
        }
        assert!(changes <= 14, "{changes}");
    }

    #[test]
    fn keeps_the_level_when_back() {
        let s = Server::start(0).unwrap();
        s.shared.seen.lock().unwrap().insert([127, 0, 0, 1].into(), (Instant::now(), 2));
        let _c = ask(&s, "/film", "Sec-WebSocket-Key: x\r\n");
        let until = Instant::now() + Duration::from_secs(2);
        while s.shared.levels[1][2].load(Ordering::Relaxed) == 0 {
            assert!(Instant::now() < until);
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn picture(c: &mut BufReader<TcpStream>) -> Option<Vec<u8>> {
        let mut head = [0; 2];
        c.read_exact(&mut head).ok()?;
        let len = match head {
            [0x82, 126] => { let mut n = [0; 2]; c.read_exact(&mut n).unwrap(); u16::from_be_bytes(n).into() }
            [0x82, 127] => { let mut n = [0; 8]; c.read_exact(&mut n).unwrap(); u64::from_be_bytes(n) as usize }
            [0x82, n] => n.into(),
            _ => panic!("{head:?}"),
        };
        let mut body = vec![0; len];
        c.read_exact(&mut body).unwrap();
        Some(body)
    }

    #[test]
    fn sends_new_pictures_only() {
        let s = Server::start(0).unwrap();
        let read = |mut c: BufReader<TcpStream>| { let mut t = String::new(); let _ = c.read_to_string(&mut t); t };
        assert!(read(ask(&s, "/", "")).contains("<video"));
        assert!(read(ask(&s, "/x", "")).starts_with("HTTP/1.1 404"));
        let key = "Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n";
        assert_eq!(read(ask(&s, "/ws", &format!("Origin: http://other.site\r\n{key}"))), "", "another site");
        assert_eq!(s.viewers(), 0);

        let mut c = ask(&s, "/ws", &format!("Origin: http://me:1\r\n{key}"));
        let mut line = String::new();
        while line != "\r\n" {
            line.clear();
            c.read_line(&mut line).unwrap();
            if let Some(v) = line.strip_prefix("Sec-WebSocket-Accept: ") {
                assert_eq!(v.trim(), "s3pPLMBiTxaQ9kYGzzhZRbK+xOo="); // the standard's own example
            }
        }
        let show = |grey: u8| s.show(scene(Color32::from_gray(grey)));
        show(255);
        let img = image::load_from_memory(&picture(&mut c).unwrap()).unwrap();
        assert_eq!((img.width(), img.height(), s.viewers()), (1280, 720, 1));
        show(255);
        assert!(picture(&mut c).is_none(), "the same again is no news");
        // without an answer only so many are sent, then the newest once there is one
        for grey in [10, 60, 110, 160, 210] {
            show(grey);
            std::thread::sleep(Duration::from_millis(300));
        }
        assert!(picture(&mut c).is_some() && picture(&mut c).is_some() && picture(&mut c).is_none());
        c.get_mut().write_all(&[0x81, 0x81, 1, 2, 3, 4, b'p' ^ 1]).unwrap();
        std::thread::sleep(Duration::from_millis(200));
        show(210); // so late an answer means a smaller picture, which comes with the next one drawn
        let newest = image::load_from_memory(&picture(&mut c).unwrap()).unwrap().to_rgb8();
        assert!(newest.get_pixel(5, 5).0[0].abs_diff(210) < 4);
    }

    #[test]
    #[ignore] // cargo test --release share_speed -- --ignored --nocapture
    fn share_speed() {
        // a Full HD video frame under a see-through layer
        let noise = |i: usize| Color32::from_rgb((i % 251) as u8, (i / 1920 % 256) as u8, (i / 7 % 256) as u8);
        let mut s = scene(Color32::WHITE);
        s.images.insert(TextureId::default(), Arc::new(ColorImage::new([1920, 1080], (0..1920 * 1080).map(noise).collect())));
        s.shapes[0].clip_rect.max.y = 720.0;
        let t = Instant::now();
        let px = (0..20).map(|_| draw(&s)).last().unwrap();
        assert!(px[719 * 1280 + 900] != Color32::BLACK);
        println!("draw {:?}", t.elapsed() / 20);
        let img = ColorImage::new(SIZE, px);
        for level in LEVELS {
            let t = Instant::now();
            let len = (0..20).map(|_| jpeg(&img, level).len()).last().unwrap();
            println!("jpeg {level:?} {:?} {} KB", t.elapsed() / 20, len / 1024);
        }
    }
}
