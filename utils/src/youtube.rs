//! Download the sound or the video of a YouTube clip with yt-dlp.

use crate::cut::{Part, follow, free_path};
use crate::ytdlp;
use std::path::{Path, PathBuf};

pub struct Clip {
    pub path: PathBuf,
    pub title: String,
    pub channel: String,
}

fn not_started(e: std::io::Error) -> String {
    match e.kind() {
        std::io::ErrorKind::NotFound => "ต้องติดตั้ง yt-dlp ก่อนจึงจะโหลดจาก YouTube ได้".into(),
        _ => ytdlp::not_started(e),
    }
}

/// The link to one clip, `None` for anything else: a channel or a playlist would download everything in it.
pub fn clip_link(text: &str) -> Option<String> {
    let url = ytdlp::link(text)?;
    let clip = url.starts_with("https://youtu.be/") && url.len() > 17 || ["/watch?", "/shorts/", "/live/", "/embed/"].iter().any(|p| url.contains(p));
    clip.then_some(url)
}

/// Run yt-dlp once, into `dir`; gives what it knows about the clip. `stream`: take the HLS formats rather than the plain files.
fn fetch(url: &str, video: bool, stream: bool, dir: &Path, progress: crate::models::Progress) -> Result<serde_json::Value, Result<std::io::Error, String>> {
    let label = "กำลังโหลดจาก YouTube";
    let mut c = ytdlp::command();
    c.args(["-q", "--no-warnings", "--no-playlist", "--socket-timeout", "10", "--newline", "--progress", "--embed-metadata", "--no-embed-chapters"]);
    c.args(["--progress-template", "download:@%(info.vcodec)s %(progress._percent)s", "--progress-template", "postprocess:~"]);
    // plain ASCII: on Windows yt-dlp prints in the system's code page
    c.args(["--print", "after_move:=%(.{title,channel})j"]);
    if video {
        // H.264 first: it plays everywhere, and Windows 7 machines are slow with the others
        let plain = "bv*[height<=1080][vcodec^=avc1]+ba[ext=m4a]/bv*[height<=1080]+ba/b[height<=1080]/b";
        let hls = "bv*[protocol^=m3u8][height<=1080][vcodec^=avc1]+ba[protocol^=m3u8]/bv*[protocol^=m3u8][height<=1080]+ba[protocol^=m3u8]/b[protocol^=m3u8][height<=1080]";
        c.args(["-f", &if stream { format!("{hls}/{plain}") } else { plain.to_string() }, "--merge-output-format", "mp4/mkv"]);
    } else {
        c.args(["-f", if stream { "ba[protocol^=m3u8]/b[protocol^=m3u8]/ba/b" } else { "ba/b" }, "-x", "--audio-format", "mp3", "--audio-quality", "0"]);
    }
    c.arg("-P").arg(dir).args(["-o", "clip.%(ext)s", "--", url]);
    let (mut about, mut shown) = (serde_json::Value::Null, (label, 0.0));
    follow(c, |l| {
        match l.and_then(|l| Some((l.chars().next()?, l.get(1..)?))) {
            Some(('@', l)) => {
                let (codec, percent) = l.split_once(' ').unwrap_or_default();
                let name = if !video { label } else if codec == "none" { "กำลังโหลดเสียงจาก YouTube" } else { "กำลังโหลดภาพจาก YouTube" };
                shown = (name, percent.parse::<f32>().map_or(shown.1, |p| (p / 100.0).clamp(0.0, 1.0)));
            }
            Some(('~', _)) => shown = (if video { "กำลังรวมภาพกับเสียง" } else { "กำลังแปลงเป็น MP3" }, 0.0),
            Some(('=', json)) => about = serde_json::from_str(json).unwrap_or_default(),
            _ => {}
        }
        progress(shown.0, shown.1);
    })?;
    Ok(about)
}

/// Save a clip into `dir` as an MP3, or as a video of up to 1080p. The file is named after the clip.
pub fn download(url: &str, video: bool, dir: &Path, progress: crate::models::Progress) -> Result<Clip, String> {
    progress("กำลังโหลดจาก YouTube", 0.0);
    // a folder of its own: what a stopped download leaves goes with it
    let work = Part(dir.join(format!(".part-{}", std::process::id())));
    std::fs::create_dir_all(&work.0).map_err(|e| format!("{}: {e}", dir.display()))?;
    let refused = |said: &str| said.contains("HTTP Error 403");
    let mut about = fetch(url, video, false, &work.0, progress);
    // YouTube refuses the plain files at times, but not the stream its own players use
    if matches!(&about, Err(Err(said)) if refused(said)) {
        for f in std::fs::read_dir(&work.0).into_iter().flatten().flatten() {
            let _ = std::fs::remove_file(f.path()); // half a file of another kind
        }
        about = fetch(url, video, true, &work.0, progress);
    }
    let about = about.map_err(|e| match e {
        Ok(e) => not_started(e),
        Err(said) if refused(&said) => "YouTube ไม่ให้โหลดคลิปนี้ (403) ลองใหม่อีกครั้ง หรืออัปเดต yt-dlp".into(),
        Err(said) => ytdlp::known(&said).map_or_else(|| ytdlp::last_line(&said).to_string(), str::to_string),
    })?;
    let text = |k: &str| about[k].as_str().unwrap_or_default().trim().to_string();
    let (title, channel) = (text("title"), text("channel"));
    let made = std::fs::read_dir(&work.0).into_iter().flatten().flatten().map(|f| f.path()).find(|p| crate::cut::can(p)).ok_or("yt-dlp ไม่ได้ให้ไฟล์ที่ใช้ได้มา")?;
    let path = free_path(dir, &title, &made.extension().unwrap_or_default().to_string_lossy());
    std::fs::rename(&made, &path).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(Clip { path, title, channel })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_to_one_clip() {
        for good in ["https://www.youtube.com/watch?v=x&list=RDx", "youtu.be/x?t=3", " https://m.youtube.com/shorts/x", "https://music.youtube.com/watch?v=x"] {
            assert!(clip_link(good).is_some(), "{good}");
        }
        for bad in ["", "https://youtu.be/", "https://www.youtube.com/@x", "https://www.youtube.com/playlist?list=x", "https://example.com/watch?v=x", "--exec=x"] {
            assert!(clip_link(bad).is_none(), "{bad}");
        }
    }

    /// `cargo test -p ultra-karaoke-utils live -- --ignored` (needs the network, yt-dlp and ffmpeg).
    #[test]
    #[ignore]
    fn live() {
        let dir = Part(std::env::temp_dir().join(format!("uk-yt-{}", std::process::id())));
        for (video, ext) in [(false, "mp3"), (true, "mp4")] {
            let clip = download("https://www.youtube.com/watch?v=jNQXAC9IVRw", video, &dir.0, &|_, _| {}).unwrap();
            assert_eq!((clip.title.as_str(), clip.channel.as_str(), clip.path.extension().unwrap().to_str()), ("Me at the zoo", "jawed", Some(ext)));
            assert!((crate::cut::peaks(&clip.path).unwrap().len() as f64 / 100.0 - 19.0).abs() < 0.3);
        }
        assert_eq!(std::fs::read_dir(&dir.0).unwrap().count(), 2, "nothing but the two files");
        let e = download("https://www.youtube.com/watch?v=00000000000", false, &dir.0, &|_, _| {}).err().unwrap();
        assert!(e.contains("คลิปนี้เปิดไม่ได้"), "{e}");
    }
}
