//! Leave parts out of a song: the list of cuts, and the new file made without them.

use crate::media;
use std::io::{BufRead, Read};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::Duration;

/// Start and end in seconds.
pub type Span = (f64, f64);

/// What is left between two cuts is not worth keeping below this.
const LEAST: f64 = 0.05;

/// Add a cut; those it touches become one with it. The list stays in order.
pub fn add(cuts: &mut Vec<Span>, (a, b): Span, total: f64) {
    let (mut a, mut b) = (a.min(b).clamp(0.0, total), a.max(b).clamp(0.0, total));
    if b - a < 0.01 {
        return;
    }
    cuts.retain(|c| {
        let apart = c.1 < a || c.0 > b;
        if !apart {
            (a, b) = (a.min(c.0), b.max(c.1));
        }
        apart
    });
    cuts.push((a, b));
    cuts.sort_by(|x, y| x.0.total_cmp(&y.0));
}

/// What the cuts leave of the song.
pub fn kept(cuts: &[Span], total: f64) -> Vec<Span> {
    let mut at = 0.0;
    let mut left = Vec::new();
    for &(a, b) in cuts.iter().chain([&(total, total)]) {
        if a - at >= LEAST {
            left.push((at, a));
        }
        at = b;
    }
    left
}

pub fn length(kept: &[Span]) -> f64 {
    kept.iter().map(|k| k.1 - k.0).sum()
}

/// Where second `t` of the song is in the cut one; inside a cut, where that cut is.
pub fn moved(kept: &[Span], t: f64) -> f64 {
    kept.iter().map(|k| (t.min(k.1) - k.0).max(0.0)).sum()
}

/// Ends the program when the job is cancelled or fails.
struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        if !matches!(self.0.try_wait(), Ok(Some(_))) {
            crate::ytdlp::stop(&mut self.0);
        }
    }
}

/// Run a program to its end. `line` gets every line it prints, and `None` now and then in between,
/// so that a cancelled job (it unwinds from there) does not wait for the next line.
/// `Err(Ok(e))`: it could not be started; `Err(Err(text))`: it failed and said this.
pub fn follow(mut c: Command, mut line: impl FnMut(Option<&str>)) -> Result<(), Result<std::io::Error, String>> {
    let mut run = Running(c.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().map_err(Ok)?);
    let (out, mut err) = (run.0.stdout.take().expect("piped"), run.0.stderr.take().expect("piped"));
    let err = std::thread::spawn(move || {
        let mut b = Vec::new();
        let _ = err.read_to_end(&mut b);
        String::from_utf8_lossy(&b).into_owned()
    });
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for l in std::io::BufReader::new(out).split(b'\n').map_while(Result::ok) {
            if tx.send(String::from_utf8_lossy(&l).trim_end().to_string()).is_err() {
                break;
            }
        }
    });
    loop {
        match rx.recv_timeout(Duration::from_millis(200)) {
            Ok(l) => line(Some(&l)),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => line(None),
            Err(_) => break,
        }
    }
    if run.0.wait().map_err(Ok)?.success() { Ok(()) } else { Err(Err(err.join().unwrap_or_default())) }
}

fn ffmpeg() -> Command {
    crate::ytdlp::no_window(Command::new("ffmpeg"))
}

/// Sound tracks and picture rate of a file, from what ffmpeg says about it (there is no ffprobe on Windows).
fn streams(about: &str) -> (usize, Option<f64>) {
    let lines = || about.lines().map(str::trim).filter(|l| l.starts_with("Stream #0:"));
    let fps = lines().filter(|l| l.contains("Video:") && !l.contains("(attached pic)")).find_map(|l| l.split(", ").find_map(|p| p.trim().strip_suffix(" fps")?.parse().ok()));
    (lines().filter(|l| l.contains("Audio:")).count(), fps)
}

/// A steady picture rate to cut at, as ffmpeg's fraction. Still pictures come at 1 a second or less: too coarse for a cut.
fn rate(fps: Option<f64>) -> (u32, u32) {
    let fps = fps.unwrap_or(25.0);
    match fps {
        f if !(10.0..=61.0).contains(&f) => (25, 1),
        f if (f - f.round()).abs() < 0.005 => (f.round() as u32, 1),
        // 23.98, 29.97 and 59.94
        f if (f * 1.001 - f.ceil()).abs() < 0.02 => (f.ceil() as u32 * 1000, 1001),
        f => ((f * 100.0).round() as u32, 100),
    }
}

/// The filters that take the `kept` parts out and join them. `video`: the picture's rate.
/// Parts begin and end on a picture, so sound and picture of each are equally long: ffmpeg would fill the difference with silence.
fn graph(kept: &[Span], total: f64, tracks: usize, video: Option<(u32, u32)>) -> String {
    let mut g = String::new();
    let mut pads = String::new();
    for (i, &(a, b)) in kept.iter().enumerate() {
        if let Some((n, d)) = video {
            let frame = |t: f64| (t * n as f64 / d as f64).round() as u64;
            // the last part runs to the end, whatever the last frame is
            let end = if b >= total { String::new() } else { format!(":end_frame={}", frame(b)) };
            g += &format!("[0:v:0]fps={n}/{d}:start_time=0,trim=start_frame={}{end},setpts=PTS-STARTPTS,setsar=1,format=yuv420p[v{i}];", frame(a));
            pads += &format!("[v{i}]");
        }
        for t in 0..tracks {
            let end = if b >= total { String::new() } else { format!(":end={b:.6}") };
            g += &format!("[0:a:{t}]atrim=start={a:.6}{end},asetpts=PTS-STARTPTS");
            // a wave cut in the middle clicks
            if a > 0.0 {
                g += ",afade=t=in:d=0.008";
            }
            if b < total {
                g += &format!(",afade=t=out:st={:.6}:d=0.008", b - a - 0.008);
            }
            g += &format!("[a{i}_{t}];");
            pads += &format!("[a{i}_{t}]");
        }
    }
    let v = usize::from(video.is_some());
    g += &format!("{pads}concat=n={}:v={v}:a={tracks}{}", kept.len(), if v == 1 { "[v]" } else { "" });
    (0..tracks).for_each(|t| g += &format!("[a{t}]"));
    g
}

/// Write the kept parts of `input` to `out`: an MP3, or an MP4 with every sound track where it is a video.
/// Gives the parts as they were really cut.
pub fn write(input: &Path, kept: &[Span], total: f64, out: &Path, progress: crate::models::Progress) -> Result<Vec<Span>, String> {
    let video = crate::project::Kind::of(input) == Some(crate::project::Kind::Video);
    let no_ffmpeg = |e: std::io::Error| format!("เรียก ffmpeg ไม่ได้ (ติดตั้ง ffmpeg ก่อน): {e}");
    progress("กำลังตัด", 0.0);
    let about = ffmpeg().args(["-hide_banner", "-nostdin", "-i"]).arg(input).output().map_err(no_ffmpeg)?;
    let (tracks, fps) = streams(&String::from_utf8_lossy(&about.stderr));
    let rate = video.then(|| rate(fps));
    let snap = |t: f64| rate.filter(|_| t < total).map_or(t, |(n, d)| (t * n as f64 / d as f64).round() * d as f64 / n as f64);
    let kept: Vec<Span> = kept.iter().map(|k| (snap(k.0), snap(k.1))).filter(|k| k.1 - k.0 >= 0.02).collect();
    if kept.is_empty() || tracks == 0 {
        return Err("ไม่เหลืออะไรให้บันทึก".into());
    }
    let length = length(&kept);
    let tracks = if video { tracks } else { 1 };
    // written beside and renamed: a cancelled cut leaves no half song
    let part = Part(out.with_extension(if video { "part.mp4" } else { "part.mp3" }));
    let mut c = ffmpeg();
    c.args(["-hide_banner", "-loglevel", "error", "-nostdin", "-y", "-i"]).arg(input);
    c.args(["-filter_complex", &graph(&kept, total, tracks, rate)]);
    if video {
        c.args(["-map", "[v]", "-c:v", "libx264", "-preset", "veryfast", "-crf", "18", "-c:a", "aac", "-b:a", "256k", "-movflags", "+faststart"]);
    } else {
        c.args(["-c:a", "libmp3lame", "-q:a", "0", "-id3v2_version", "3"]);
    }
    for t in 0..tracks {
        c.args(["-map", &format!("[a{t}]")]);
    }
    c.args(["-map_chapters", "-1", "-progress", "pipe:1", "-nostats"]).arg(&part.0);
    let mut done = 0.0;
    follow(c, |l| {
        if let Some(us) = l.and_then(|l| l.strip_prefix("out_time_us=")?.parse::<f64>().ok()) {
            done = (us / 1e6 / length).clamp(0.0, 1.0) as f32;
        }
        progress("กำลังตัด", done);
    })
    .map_err(|e| e.map_or_else(|said| format!("ffmpeg: {}", said.trim()), no_ffmpeg))?;
    std::fs::rename(&part.0, out).map_err(|e| format!("{}: {e}", out.display()))?;
    Ok(kept)
}

/// A file or folder of unfinished work, gone when the job is.
pub struct Part(pub std::path::PathBuf);

impl Drop for Part {
    fn drop(&mut self) {
        let _ = if self.0.is_dir() { std::fs::remove_dir_all(&self.0) } else { std::fs::remove_file(&self.0) };
    }
}

/// Loudest sample of every 10 ms, for the waveform.
pub fn peaks(path: &Path) -> Result<Vec<f32>, String> {
    let sound = crate::audio::decode(path, 8000, 1)?;
    Ok(sound.chunks(80).map(|c| c.iter().fold(0.0, |m: f32, s| m.max(s.abs()))).collect())
}

/// `<dir>/<name>.<ext>`, with a number where that file is there already. `name` may be any text.
pub fn free_path(dir: &Path, name: &str, ext: &str) -> std::path::PathBuf {
    let name: String = name.chars().map(|c| if c.is_control() || "/\\:*?\"<>|#%".contains(c) { ' ' } else { c }).collect();
    // file names end at 255 bytes, 3 to a Thai letter
    let name: String = name.split_whitespace().collect::<Vec<_>>().join(" ").trim_matches(['.', ' ']).chars().take(70).collect();
    let name = if name.trim().is_empty() { "song" } else { name.trim() };
    (1..).map(|n| dir.join(if n == 1 { format!("{name}.{ext}") } else { format!("{name} ({n}).{ext}") })).find(|p| !p.exists()).expect("some number is free")
}

/// Files that can be cut: sound and video.
pub fn can(path: &Path) -> bool {
    path.extension().is_some_and(|e| {
        let e = e.to_string_lossy().to_lowercase();
        e == "wav" || media::AUDIO_EXTS.contains(&e.as_str()) || media::VIDEO_EXTS.contains(&e.as_str())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cuts_merge_and_leave_the_rest() {
        let mut c = Vec::new();
        add(&mut c, (50.0, 60.0), 100.0);
        add(&mut c, (10.0, -5.0), 100.0);
        add(&mut c, (90.0, 200.0), 100.0);
        assert_eq!(c, [(0.0, 10.0), (50.0, 60.0), (90.0, 100.0)]);
        assert_eq!(kept(&c, 100.0), [(10.0, 50.0), (60.0, 90.0)]);
        add(&mut c, (55.0, 70.0), 100.0);
        add(&mut c, (30.0, 30.001), 100.0); // a slip of the mouse
        assert_eq!(c, [(0.0, 10.0), (50.0, 70.0), (90.0, 100.0)]);
        let k = kept(&c, 100.0);
        assert_eq!((length(&k), moved(&k, 5.0), moved(&k, 20.0), moved(&k, 60.0), moved(&k, 75.0), moved(&k, 99.0)), (60.0, 0.0, 10.0, 40.0, 45.0, 60.0));
        assert_eq!(kept(&[], 9.0), [(0.0, 9.0)]);
        assert!(kept(&[(0.0, 9.0)], 9.0).is_empty());
    }

    #[test]
    fn reads_what_ffmpeg_says() {
        let about = "  Stream #0:0[0x1](und): Video: h264 (High), yuv420p, 1920x1080 [SAR 1:1 DAR 16:9], 29.97 fps, 29.97 tbr\n  Stream #0:1: Audio: aac\n  Stream #0:2: Audio: mp2\n  Stream #0:3: Video: mjpeg, 90k tbr (attached pic)";
        assert_eq!(streams(about), (2, Some(29.97)));
        let r = |f| rate(Some(f));
        assert_eq!([r(25.0), r(29.97), r(23.98), r(59.94), r(1.0), r(30.0), rate(None)], [(25, 1), (30000, 1001), (24000, 1001), (60000, 1001), (25, 1), (30, 1), (25, 1)]);
    }

    #[test]
    fn names_become_files() {
        let dir = std::env::temp_dir().join(format!("uk-names-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = free_path(&dir, " a/b: ฝน?? ", "mp3");
        assert_eq!(p.file_name().unwrap(), "a b ฝน.mp3");
        std::fs::write(&p, "").unwrap();
        assert_eq!(free_path(&dir, "a/b: ฝน", "mp3").file_name().unwrap(), "a b ฝน (2).mp3");
        assert_eq!(free_path(&dir, "..", "mp4").file_name().unwrap(), "song.mp4");
        assert!(free_path(&dir, &"ที่".repeat(200), "mp4").file_name().unwrap().len() < 255);
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Cuts real files whose sound says where it is from: 200 Hz up to 2 s, 400 Hz up to 4 s, then 800 Hz.
    /// Skipped where ffmpeg is missing.
    #[test]
    fn cuts_files() {
        if Command::new("ffmpeg").arg("-version").output().is_err() {
            return;
        }
        let dir = Part(std::env::temp_dir().join(format!("uk-cut-{}", std::process::id())));
        std::fs::create_dir_all(&dir.0).unwrap();
        let tone = "aevalsrc='0.5*sin(2*PI*t*if(lt(t,2),200,if(lt(t,4),400,800)))':d=6:s=44100";
        for (name, fps) in [("a.wav", ""), ("b.mp4", "30000/1001"), ("c.mkv", "1")] {
            let input = dir.0.join(name);
            let mut c = Command::new("ffmpeg");
            c.args(["-v", "error", "-y", "-f", "lavfi", "-i", tone]);
            if !fps.is_empty() {
                c.args(["-f", "lavfi", "-i", &format!("testsrc=d=6:s=160x120:r={fps}"), "-map", "0", "-map", "0", "-map", "1"]);
            }
            assert!(c.arg(&input).status().unwrap().success());
            let out = free_path(&dir.0, "out", if fps.is_empty() { "mp3" } else { "mp4" });
            let parts = write(&input, &kept(&[(0.0, 1.0), (2.0, 4.0)], 6.0), 6.0, &out, &|_, _| {}).unwrap();
            assert_eq!(parts.len(), 2);
            let sound = crate::audio::decode(&out, 8000, 1).unwrap();
            let secs = sound.len() as f64 / 8000.0;
            assert!((secs - 3.0).abs() < 0.15, "{name}: {secs} s");
            let pitch = |from: f64| {
                let s = &sound[(from * 8000.0) as usize..][..4000];
                s.windows(2).filter(|w| w[0] < 0.0 && w[1] >= 0.0).count() as f64 * 2.0
            };
            assert!((pitch(0.3) - 200.0).abs() < 8.0 && (pitch(1.5) - 800.0).abs() < 8.0, "{name}: {} then {}", pitch(0.3), pitch(1.5));
            // no silence at the join
            let quiet = sound[7600..8800].chunks(40).filter(|c| c.iter().all(|s| s.abs() < 0.05)).count();
            assert!(quiet <= 4, "{name}: {} ms of silence at the join", quiet * 5);
            if !fps.is_empty() {
                let about = Command::new("ffmpeg").arg("-i").arg(&out).output().unwrap();
                assert_eq!(streams(&String::from_utf8_lossy(&about.stderr)).0, 2, "both sound tracks");
            }
            assert!(!out.with_extension("part.mp3").exists() && !out.with_extension("part.mp4").exists());
        }
        // cancelled: the job unwinds, and nothing is left behind
        let out = dir.0.join("never.mp3");
        let calls = std::cell::Cell::new(0);
        let stopped = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            write(&dir.0.join("a.wav"), &[(0.0, 3.0)], 6.0, &out, &|_, _| {
                calls.set(calls.get() + 1);
                if calls.get() > 1 {
                    std::panic::resume_unwind(Box::new(()));
                }
            })
        }));
        assert!(stopped.is_err() && !out.exists() && !out.with_extension("part.mp3").exists());
    }
}
