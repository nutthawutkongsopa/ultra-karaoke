//! Finds official karaoke videos on YouTube with yt-dlp. mpv streams them through the same program (see `media`).

use crate::i18n::t;
use crate::library::Song;
use crate::prefs::Channel;
use serde_json::Value;
use std::path::Path;
use std::process::{Child, Command, Stdio};

/// Longer videos are whole albums or non-stop mixes.
const MAX_SECS: f64 = 15.0 * 60.0;

fn command() -> Command {
    let c = Command::new(crate::media::bundled_ytdlp().unwrap_or_else(|| "yt-dlp".into()));
    no_window(c)
}

#[cfg_attr(not(windows), allow(unused_mut))]
pub fn no_window(mut c: Command) -> Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    c
}

/// Whether yt-dlp is there to be started.
pub fn installed() -> bool {
    let run = command().arg("--version").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn();
    run.map(|mut c| stop(&mut c)).is_ok()
}

fn not_started(e: std::io::Error) -> String {
    match e.kind() {
        std::io::ErrorKind::NotFound => t("ต้องติดตั้ง yt-dlp ก่อนจึงจะค้นใน YouTube ได้").to_string(),
        _ => format!("yt-dlp: {e}"),
    }
}

/// Start saving a video as `<dir>/<id>.mkv`; its picture and sound are joined by ffmpeg.
pub fn download(url: &str, dir: &Path, id: &str) -> Result<Child, String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let mut c = command();
    c.args(["-q", "--no-warnings", "--no-playlist", "--socket-timeout", "10"]);
    c.args(["-f", "bv*[height<=1080]+ba/b[height<=1080]", "--remux-video", "mkv", "-P"]).arg(dir);
    c.args(["-o", &format!("{id}.%(ext)s"), "--", url]);
    c.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped()).spawn().map_err(not_started)
}

/// Why a finished download failed.
pub fn error_of(child: &mut Child) -> String {
    let mut err = String::new();
    if let Some(e) = &mut child.stderr {
        let _ = std::io::Read::read_to_string(e, &mut err);
    }
    known(&err).map_or_else(|| last_line(&err).to_string(), str::to_string)
}

/// The usual errors of yt-dlp in words that help; the others are shown as they are.
fn known(err: &str) -> Option<&'static str> {
    let err = err.to_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| err.contains(w));
    if has(&["video unavailable", "video is unavailable", "private video", "contentnotavailable", "privatecontent", "geographicrestriction", "video has been removed", "not available in your country"]) {
        Some(t("คลิปนี้เปิดไม่ได้ อาจถูกลบ เป็นส่วนตัว หรือไม่เปิดให้ดูในประเทศนี้"))
    } else if has(&["failed to resolve", "unable to resolve host", "sockettimeout", "getaddrinfo", "name resolution", "name or service not known", "network is unreachable", "connection refused", "timed out"]) {
        Some(t("ต่อ YouTube ไม่ได้ ตรวจอินเทอร์เน็ตแล้วลองใหม่"))
    } else {
        None
    }
}

fn last_line(err: &str) -> &str {
    err.lines().last().unwrap_or("yt-dlp").trim_start_matches("ERROR: ")
}

/// End a download. The yt-dlp binary runs itself as a second process, which `Child::kill` would leave behind.
pub fn stop(child: &mut Child) {
    let id = child.id().to_string();
    let r = if cfg!(windows) { no_window(Command::new("taskkill")).args(["/F", "/T", "/PID", &id]).status() } else { Command::new("kill").arg(&id).status() };
    if !r.is_ok_and(|s| s.success()) {
        let _ = child.kill();
    }
    let _ = child.wait();
}

/// The same from `MainActivity.youtube`, which stands in for yt-dlp on Android.
#[cfg(target_os = "android")]
fn ytdlp(target: &str, failed: &str) -> Result<Value, String> {
    match target.strip_prefix("ytsearch30:") {
        Some(query) => extract("search", query),
        None => extract("link", target),
    }
    .map_err(|e| known(&e).map_or_else(|| format!("{failed}: {e}"), str::to_string))
}

#[cfg(target_os = "android")]
fn extract(what: &str, text: &str) -> Result<Value, String> {
    let v: Value = serde_json::from_str(&rfd::activity("youtube", &[what, text]).unwrap_or_default()).map_err(|e| e.to_string())?;
    v["error"].as_str().map_or(Ok(()), |e| Err(e.to_string())).map(|()| v)
}

/// Where to stream a video from: the picture, and the sound where it is apart (blocking).
#[cfg(target_os = "android")]
pub fn stream(url: &str) -> Result<(String, Option<String>), String> {
    let v = extract("stream", url).map_err(|e| known(&e).map_or(e, str::to_string))?;
    let text = |k: &str| v[k].as_str().map(str::to_string);
    Ok((text("video").ok_or("no stream")?, text("audio")))
}

/// Run yt-dlp and read its JSON (blocking). `failed`: what to tell the user went wrong.
#[cfg(not(target_os = "android"))]
fn ytdlp(target: &str, failed: &str) -> Result<Value, String> {
    let mut c = command();
    c.args(["--flat-playlist", "--no-playlist", "--no-warnings", "--socket-timeout", "10", "-J"]);
    if !target.starts_with("ytsearch") {
        // a channel: its name is enough, not every video
        c.args(["--playlist-items", if target.contains(IN_CHANNEL) { "1:30" } else { "1" }]);
    }
    c.args(["--", target]);
    let out = c.output().map_err(not_started)?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        if err.contains("HTTP Error 404") {
            return Err(failed.into());
        }
        return Err(match known(&err) {
            Some(why) => why.into(),
            None => format!("{failed}: {}", last_line(&err)),
        });
    }
    serde_json::from_slice(&out.stdout).map_err(|e| format!("yt-dlp: {e}"))
}

/// Between a channel's address and the words to find in it.
const IN_CHANNEL: &str = "/search?query=";

/// Karaoke videos of one channel for `query`, best match first (blocking).
pub fn search_in(query: &str, channel: &Channel) -> Result<Vec<Song>, String> {
    let ask = if cfg!(target_os = "android") {
        format!("ytsearch30:คาราโอเกะ {query} {}", channel.name) // NewPipe cannot search inside a channel
    } else {
        let words: String = query.bytes().map(|b| format!("%{b:02X}")).collect();
        format!("https://www.youtube.com/channel/{}{IN_CHANNEL}{words}", channel.id)
    };
    Ok(merge(&[ytdlp(&ask, t("ค้นใน YouTube ไม่สำเร็จ"))?], std::slice::from_ref(channel), false))
}

/// The channels whose names have `text` in them, to pick one from: a row each in the list of songs found.
pub fn pick_channel(text: &str, channels: &[Channel]) -> Vec<Song> {
    let text = text.trim().to_lowercase();
    let row = |c: &Channel| Song { kind: CHANNEL.into(), title: c.name.clone(), path: c.id.clone(), ..Default::default() };
    channels.iter().filter(|c| c.name.to_lowercase().contains(&text)).map(row).collect()
}

/// The kind of a row that is a channel, not a song.
pub const CHANNEL: &str = "CHANNEL";

/// What to ask YouTube for `query`. Titles mostly start with "คาราโอเกะ"; extra words push some of those out
/// but bring in others, so ask both ways. An answer is 30 videos, often none of them from a small channel
/// the user added, or from TMC: with its name those come first.
// shortcut: the first 6 such channels, each question runs a yt-dlp; ask in turns if someone needs more
fn questions(query: &str, channels: &[Channel]) -> Vec<String> {
    let known = crate::prefs::default_channels();
    let added = channels.iter().filter(|c| c.id == crate::prefs::TMC || known.iter().all(|k| k.id != c.id)).take(6);
    let words = ["", " official karaoke"].map(String::from).into_iter().chain(added.map(|c| format!(" {}", c.name)));
    words.map(|w| format!("ytsearch30:คาราโอเกะ {query}{w}")).collect()
}

/// Official karaoke videos for `query`, best match first (blocking; run it off the UI thread).
/// Official = from `channels`, or with `verified` also from verified channels that say so.
pub fn search(query: &str, channels: &[Channel], verified: bool) -> Result<Vec<Song>, String> {
    let asks = questions(query, channels);
    let answers: Vec<_> = std::thread::scope(|s| {
        let jobs: Vec<_> = asks.iter().map(|a| s.spawn(|| ytdlp(a, t("ค้นใน YouTube ไม่สำเร็จ")))).collect();
        jobs.into_iter().map(|j| j.join().unwrap()).collect()
    });
    if answers.iter().all(Result::is_err) {
        return Err(answers.into_iter().find_map(Result::err).unwrap());
    }
    let found: Vec<_> = answers.into_iter().flatten().collect();
    let mut songs = merge(&found, channels, verified);
    // the matches from an added channel come last, though one may be the very song
    let plain = |s: &str| s.to_lowercase().split_whitespace().collect::<String>();
    let words = plain(query);
    songs.sort_by_key(|s| !plain(&s.title).contains(&words));
    Ok(songs)
}

/// The official videos of several searches, each once.
fn merge(found: &[Value], channels: &[Channel], verified: bool) -> Vec<Song> {
    let mut seen = std::collections::HashSet::new();
    let all = found.iter().filter_map(|v| v["entries"].as_array()).flatten();
    all.filter(|e| official(e, channels, verified)).filter_map(song).filter(|s| seen.insert(s.path.clone())).collect()
}

/// Videos to add to the library: the one a link leads to, official or not, else what a search finds (blocking).
pub fn find(text: &str, channels: &[Channel], verified: bool) -> Result<Vec<Song>, String> {
    let Some(url) = channel_url(text) else { return search(text, channels, verified) };
    let bad = t("ลิงก์นี้ไม่ใช่คลิปของ YouTube");
    song(&ytdlp(&url, t("เปิดลิงก์นี้ไม่สำเร็จ"))?).filter(|s| crate::ytcache::video_id(s).is_some()).map(|s| vec![s]).ok_or_else(|| bad.into())
}

/// The channel behind a link to it or to one of its videos, or its `@handle` (blocking).
pub fn channel(link: &str) -> Result<Channel, String> {
    let url = channel_url(link).ok_or(t("ใส่ลิงก์ช่อง ลิงก์คลิป หรือ @ชื่อช่อง ของ YouTube"))?;
    let v = ytdlp(&url, t("หาช่องนี้ไม่เจอ"))?;
    let text = |k: &str| v[k].as_str().map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
    let id = text("channel_id").ok_or(t("หาช่องนี้ไม่เจอ"))?;
    Ok(Channel { name: text("channel").unwrap_or_else(|| id.clone()), id })
}

pub fn is_link(text: &str) -> bool {
    channel_url(text).is_some()
}

fn channel_url(link: &str) -> Option<String> {
    let s = link.trim();
    if s.starts_with('@') {
        return Some(format!("https://www.youtube.com/{s}"));
    }
    let s = s.trim_start_matches("https://").trim_start_matches("http://");
    let s = s.trim_start_matches("www.").trim_start_matches("m.").trim_start_matches("music.");
    (s.starts_with("youtube.com/") || s.starts_with("youtu.be/")).then(|| format!("https://{s}"))
}

/// A karaoke video from a listed channel, or from a verified one that calls itself or the video official.
/// The title alone proves nothing: anyone can write "official karaoke" there.
fn official(e: &Value, channels: &[Channel], verified: bool) -> bool {
    let text = |k: &str| e[k].as_str().unwrap_or_default().to_lowercase();
    let title = text("title");
    if !(title.contains("karaoke") || title.contains("คาราโอเกะ")) || e["duration"].as_f64().is_none_or(|d| d > MAX_SECS) {
        return false;
    }
    let says_so = ["official karaoke", "original karaoke", "karaoke official"].iter().any(|s| title.contains(s));
    channels.iter().any(|c| e["channel_id"] == c.id.as_str())
        || verified && e["channel_is_verified"] == true && (says_so || text("channel").contains("official"))
}

fn song(e: &Value) -> Option<Song> {
    Some(song_of(e["id"].as_str()?, e["title"].as_str()?.trim(), e["channel"].as_str().unwrap_or_default().trim()))
}

pub fn song_of(id: &str, title: &str, channel: &str) -> Song {
    Song {
        kind: "YOUTUBE".into(),
        code: "YT".into(),
        title: title.into(),
        artist: channel.into(),
        path: format!("https://www.youtube.com/watch?v={id}"),
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::prefs::default_channels;
    use serde_json::json;

    #[test]
    fn only_official() {
        let list = default_channels();
        let gmm = list[0].id.as_str();
        let test = |title: &str, channel: &str, id: &str, verified: Value, secs: f64, also_verified: bool| {
            official(&json!({"id": "x", "title": title, "channel": channel, "channel_id": id, "channel_is_verified": verified, "duration": secs}), &list, also_verified)
        };
        let v = |title: &str, channel: &str, id: &str, verified: Value, secs: f64| test(title, channel, id, verified, secs, true);
        // only the listed channels
        assert!(!test("เมด อิน ไทยแลนด์ [Official Karaoke]", "Carabao", "c", json!(true), 300.0, false));
        assert!(test("คาราโอเกะ ฝุ่น", "GMM Karaoke", gmm, Value::Null, 298.0, false));
        assert!(v("คาราโอเกะ ฝุ่น - BIG ASS", "GMM Karaoke", gmm, Value::Null, 298.0));
        assert!(v("เมด อิน ไทยแลนด์ [Official Karaoke]", "Carabao", "c", json!(true), 300.0));
        assert!(v("MEAN - ตัวแถม l Karaoke", "MEAN Band Official", "c", json!(true), 300.0));
        assert!(!v("ฝุ่น [Official Karaoke]", "someone", "c", Value::Null, 300.0)); // only the title says so
        assert!(!v("ฝุ่น #karaoke", "covers", "c", json!(true), 300.0));
        assert!(!v("ฝุ่น [Official MV]", "GMM Karaoke", gmm, json!(true), 300.0));
        assert!(!v("รวมเพลง คาราโอเกะ", "GMM Karaoke", gmm, json!(true), 3600.0));
    }

    #[test]
    fn merged_searches() {
        let list = default_channels();
        let v = |ids: &[&str]| json!({"entries": ids.iter().map(|id| json!({"id": id, "title": "คาราโอเกะ", "channel_id": list[0].id, "duration": 300.0})).collect::<Vec<_>>()});
        let got = merge(&[v(&["a", "b"]), v(&["b", "c"])], &list, false);
        assert_eq!(got.iter().map(|s| &s.path[s.path.len() - 1..]).collect::<String>(), "abc");
    }

    #[test]
    fn added_channels() {
        let mut list = default_channels();
        let tmc = list.pop().unwrap();
        assert_eq!(questions("x", &list), ["ytsearch30:คาราโอเกะ x", "ytsearch30:คาราโอเกะ x official karaoke"]);
        assert_eq!(questions("x", std::slice::from_ref(&tmc))[2..], [format!("ytsearch30:คาราโอเกะ x {}", tmc.name)]);
        list.insert(0, Channel { id: "UCmine".into(), name: "mine".into() });
        assert_eq!(questions("x", &list)[2..], ["ytsearch30:คาราโอเกะ x mine"]);
    }

    #[test]
    fn channels_to_pick() {
        let list = default_channels();
        assert_eq!(pick_channel("", &list).len(), list.len());
        let got = pick_channel(" gmm", &list);
        assert_eq!((got.len(), got[0].kind.as_str(), &got[0].path), (1, CHANNEL, &list[0].id));
    }

    /// `cargo test in_added -- --ignored --nocapture` (needs the network and yt-dlp).
    #[test]
    #[ignore]
    fn in_added() {
        let list = default_channels();
        let tmc = list.iter().find(|c| c.id == crate::prefs::TMC).unwrap();
        for q in ["หันมาแหน่นา", "ความลับ", "นกเขาอ้ายขันบ่อ"] {
            let t0 = std::time::Instant::now();
            let found = search(q, &list, true).unwrap();
            println!("{q}: {} in {:?}, first: {} [{}]", found.len(), t0.elapsed(), found[0].title, found[0].artist);
            assert!(found.iter().take(8).any(|s| s.title.contains(q) && s.title.contains("TMC")), "{q}");
            let t0 = std::time::Instant::now();
            let one = search_in(q, tmc).unwrap();
            println!("  in the channel: {} in {:?}, first: {}", one.len(), t0.elapsed(), one[0].title);
            assert!(one[0].title.contains(q));
        }
    }

    #[test]
    fn known_errors() {
        assert!(known("ERROR: [youtube] 00000000000: This video is unavailable").is_some());
        assert!(known("ERROR: Unable to download API page: Failed to resolve 'www.youtube.com'").is_some());
        let other = "WARNING: x\nERROR: Requested format is not available";
        assert_eq!((known(other), last_line(other)), (None, "Requested format is not available"));
    }

    #[test]
    fn channel_links() {
        let u = |s: &str| channel_url(s);
        assert_eq!(u(" @gmmkaraoke ").unwrap(), "https://www.youtube.com/@gmmkaraoke");
        assert_eq!(u("https://www.youtube.com/channel/UCx").unwrap(), "https://youtube.com/channel/UCx");
        assert_eq!(u("m.youtube.com/watch?v=x").unwrap(), "https://youtube.com/watch?v=x");
        assert_eq!(u("https://youtu.be/x").unwrap(), "https://youtu.be/x");
        for bad in ["", "gmm karaoke", "https://example.com/@x", "--exec=x", "file:///etc/passwd"] {
            assert_eq!(u(bad), None, "{bad}");
        }
    }

    /// `cargo test lookup -- --ignored` (needs the network and yt-dlp).
    #[test]
    #[ignore]
    fn lookup() {
        for link in ["@gmmkaraoke", "https://www.youtube.com/watch?v=IAL4GxuFHG0", "https://youtu.be/IAL4GxuFHG0"] {
            assert_eq!(channel(link).unwrap(), default_channels()[0], "{link}");
        }
        let one = find("https://www.youtube.com/watch?v=IAL4GxuFHG0&list=RDIAL4GxuFHG0", &[], false).unwrap();
        assert_eq!((one.len(), one[0].path.as_str()), (1, "https://www.youtube.com/watch?v=IAL4GxuFHG0"));
        assert!(find("@gmmkaraoke", &[], false).is_err());
        // YouTube ranks this one out when the title's own words are not first
        let found = search("อดีตฮักมักสาวครู", &default_channels(), false).unwrap();
        assert!(found.iter().any(|s| s.title.contains("มักสาวครู") && s.title.contains("Original Karaoke")), "{:?}", found.iter().map(|s| &s.title).collect::<Vec<_>>());
        println!("{:?}", channel("@nosuchchannel998877").unwrap_err());
    }

    /// Searches and streams for real: `cargo test live -- --ignored` (needs the network, yt-dlp and libmpv).
    #[test]
    #[ignore]
    fn live() {
        use crate::media::Media;
        use std::time::{Duration, Instant};
        let found = search(&std::env::var("UK_SONG").unwrap_or("ทางของฝุ่น".into()), &default_channels(), true).unwrap();
        for s in &found {
            println!("{}  [{}]", s.title, s.artist);
        }
        let mut m = Media::open(&found[0].path, None, 0.0).unwrap();
        let mut bad = Media::open("https://www.youtube.com/watch?v=00000000000", None, 0.0).unwrap();
        let (t0, mut size) = (Instant::now(), None);
        while size.is_none() || m.elapsed() < 2.0 || bad.error().is_none() {
            assert_eq!(m.error(), None);
            assert!(t0.elapsed() < Duration::from_secs(45), "at {} s, picture {size:?}, bad: {:?}", m.elapsed(), bad.error());
            size = m.frame().map(|f| f.0).or(size);
            std::thread::sleep(Duration::from_millis(20));
        }
        println!("{size:?}, {} s long, ready after {:?}; bad: {:?}", m.duration(), t0.elapsed(), bad.error());
        m.set_transpose(2);
        m.seek(crate::media::PPQ * 2 * 60);
        while m.elapsed() < 60.5 {
            assert!(t0.elapsed() < Duration::from_secs(60) && m.error().is_none(), "seek: at {}", m.elapsed());
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}
