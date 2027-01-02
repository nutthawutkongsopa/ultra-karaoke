//! HTML animations as pictures: Chrome or Edge, without a window, draws the page frame by frame.

use crate::browser::Page;
pub use crate::browser::close_all;
use crate::spectrum::{self, Levels};
use crate::video::Size;
use crate::ytdlp::no_window;
use serde_json::json;
use std::io::Write;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

/// Seconds recorded of each page.
const CLIP: usize = 20;
/// Seconds one page takes to turn into the next.
const FADE: usize = 1;

/// A page whose clock stands at 0 until `step` moves it.
fn open(file: &Path, work: &Path, size: Size) -> Result<Page, String> {
    let mut page = Page::open(file, work, &[include_str!("page.js")], size, false)?;
    page.run("__step(0)")?;
    Ok(page)
}

trait Clock {
    fn step(&mut self, secs: f64, levels: Option<&Levels>) -> Result<(), String>;
    fn at(&mut self, secs: f64, levels: Option<&Levels>) -> Result<Vec<u8>, String>;
}

impl Clock for Page {
    fn step(&mut self, secs: f64, levels: Option<&Levels>) -> Result<(), String> {
        let levels = levels.map_or("null".into(), spectrum::json);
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
pub fn still(file: &Path, work: &Path, size: Size) -> Result<Vec<u8>, String> {
    let mut page = open(file, work, size)?;
    // pages that build themselves up do it step by step
    let levels = spectrum::example();
    for n in 1..30 {
        page.step(n as f64 / 10.0, Some(&levels))?;
    }
    page.at(3.0, Some(&levels))
}

/// Whether the page moves with the music.
fn listens(file: &Path, work: &Path, size: Size) -> Result<bool, String> {
    let mut page = open(file, work, size)?;
    // some ask for the music a little after loading
    page.step(1.0, None)?;
    Ok(page.run("__listens()")? == true)
}

/// The levels at every video frame of the song; several files sound together.
pub fn levels_of(sound: &[PathBuf], fps: usize) -> Result<Vec<Levels>, String> {
    let mut mix: Vec<f32> = Vec::new();
    for s in sound {
        let one = crate::audio::decode(s, spectrum::RATE, 2)?;
        mix.resize(mix.len().max(one.len()), 0.0);
        mix.iter_mut().zip(one).for_each(|(m, s)| *m += s);
    }
    Ok(spectrum::levels(mix.as_chunks::<2>().0.iter().copied(), fps))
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
fn record(takes: &[Take], levels: &[Levels], work: &Path, size: Size, fps: usize, progress: &dyn Fn(f32)) -> Result<(), String> {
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
                        let done = record_one(take, levels, work, size, fps, &frames, &stop);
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

fn record_one(take: &Take, levels: &[Levels], work: &Path, size: Size, fps: usize, frames: &AtomicUsize, stop: &AtomicBool) -> Result<(), String> {
    let mut page = open(&take.file, work, size)?;
    let [w, h] = size;
    let mut child = no_window(Command::new("ffmpeg"))
        .args(["-hide_banner", "-loglevel", "error", "-y", "-threads", "1", "-f", "image2pipe", "-c:v", "mjpeg", "-framerate", &fps.to_string(), "-i", "pipe:0"])
        .args(["-vf", &format!("scale={w}:{h}:out_color_matrix=bt709:out_range=tv,format=yuv420p"), "-c:v", "libx264", "-preset", "ultrafast", "-threads", "2", "-crf", "12"])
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

/// Record `files` and put them in a random order that lasts as long as the `part` of the song, each fading into the next.
/// A page that only moves is recorded once and used again; one that moves with the music (`sound`)
/// is recorded for each place it has in the song.
/// Gives a list for ffmpeg's concat reader, which opens one piece at a time: a graph of all the
/// clips would hold gigabytes of frames.
pub fn sequence(files: &[PathBuf], sound: &[PathBuf], part: Range<f64>, size: Size, work: &Path, fps: usize, progress: &dyn Fn(f32)) -> Result<PathBuf, String> {
    let mut order = order(files.len(), part.end - part.start);
    let mut hears = vec![false; files.len()];
    for (i, f) in files.iter().enumerate().filter(|(i, _)| order.contains(i)) {
        progress(0.0);
        hears[i] = listens(f, work, size)?;
    }
    let mut levels = if hears.contains(&true) { levels_of(sound, fps)? } else { Vec::new() };
    levels.drain(..((part.start * fps as f64) as usize).min(levels.len()));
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
    record(&takes, &levels, work, size, fps, progress)?;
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
    use crate::browser::{browser, running};
    use crate::video::{TALL, WIDE};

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
        let mut page = open(&file, &work, WIDE).unwrap();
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
        assert!(!listens(&file, &work, WIDE).unwrap());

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
        assert!(listens(&file, &work, WIDE).unwrap());
        let mut levels = [0.0; 128];
        levels[3] = 0.5;
        let mut page = open(&file, &work, WIDE).unwrap();
        let picture = image::load_from_memory(&page.at(0.1, Some(&levels)).unwrap()).unwrap().to_luma8();
        assert_eq!((0..1920).find(|&x| picture.get_pixel(x, 50)[0] > 128), Some(300 + 500 + 128));
        drop(page);
        let picture = image::load_from_memory(&still(&file, &work, TALL).unwrap()).unwrap().to_luma8();
        assert_eq!(picture.dimensions(), (1080, 1920));
        let left = 300.0 + spectrum::example()[3] * 1000.0 + 128.0;
        assert!((0..1080).find(|&x| picture.get_pixel(x, 50)[0] > 128).unwrap().abs_diff(left as u32) <= 2);

        // the program closes in the middle: the browser goes too
        let mut page = open(&file, &work, WIDE).unwrap();
        assert_eq!(running().len(), 1);
        close_all();
        assert!(running().is_empty() && page.at(0.1, None).is_err());
        drop(page);
        let _ = std::fs::remove_dir_all(work);
    }
}
