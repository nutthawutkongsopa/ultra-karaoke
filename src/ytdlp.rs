//! Running yt-dlp, and reading what it says. Shared by the player and Utils.

use crate::i18n::t;
use std::process::{Child, Command};

pub fn command() -> Command {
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

pub fn not_started(e: std::io::Error) -> String {
    match e.kind() {
        std::io::ErrorKind::NotFound => t("ต้องติดตั้ง yt-dlp ก่อนจึงจะค้นใน YouTube ได้").to_string(),
        _ => format!("yt-dlp: {e}"),
    }
}

/// The usual errors of yt-dlp in words that help; the others are shown as they are.
pub fn known(err: &str) -> Option<&'static str> {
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

pub fn last_line(err: &str) -> &str {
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

/// The address in a link to YouTube, `None` for any other text.
pub fn link(text: &str) -> Option<String> {
    let s = text.trim().trim_start_matches("https://").trim_start_matches("http://");
    let s = s.trim_start_matches("www.").trim_start_matches("m.").trim_start_matches("music.");
    (s.starts_with("youtube.com/") || s.starts_with("youtu.be/")).then(|| format!("https://{s}"))
}

/// A guess at (title, artist) from a video title such as "คาราโอเกะ เพลง (Song) - ศิลปิน [ Original Karaoke ]".
/// Some channels write the artist first: the user can swap them.
pub fn names(video: &str) -> (String, String) {
    let mut s = video.split('|').next().unwrap_or_default().to_string();
    for (open, close) in [('[', ']'), ('【', '】'), ('「', '」'), ('(', ')')] {
        let mut from = 0;
        while let Some(a) = s[from..].find(open).map(|i| i + from)
            && let Some(b) = s[a..].find(close).map(|i| i + a + close.len_utf8())
        {
            // round brackets often hold a part of the title
            let part = s[a..b].to_lowercase();
            if open == '(' && !part.contains("karaoke") && !part.contains("คาราโอเกะ") {
                from = b;
            } else {
                s.replace_range(a..b, " ");
                from = a;
            }
        }
    }
    for w in ["คาราโอเกะ", "Karaoke", "KARAOKE", "karaoke"] {
        s = s.replace(w, " ");
    }
    let tidy = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ").trim_matches(|c| c == '-' || c == ':' || c == ' ').to_string();
    let s = tidy(&s);
    match s.split_once(" - ").or_else(|| s.split_once(" : ")) {
        Some((a, b)) => (tidy(a), tidy(b)),
        None => (s, String::new()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_errors() {
        assert!(known("ERROR: [youtube] 00000000000: This video is unavailable").is_some());
        assert!(known("ERROR: Unable to download API page: Failed to resolve 'www.youtube.com'").is_some());
        let other = "WARNING: x\nERROR: Requested format is not available";
        assert_eq!((known(other), last_line(other)), (None, "Requested format is not available"));
    }

    #[test]
    fn titles() {
        let n = |s: &str| names(s);
        assert_eq!(n("คาราโอเกะ ทางของฝุ่น (Dust) - Atom ชนกันต์ [ Original Karaoke ]"), ("ทางของฝุ่น (Dust)".into(), "Atom ชนกันต์".into()));
        assert_eq!(n("คิดถึง - พงษ์สิทธิ์ คำภีร์【 OFFICIAL KARAOKE 】"), ("คิดถึง".into(), "พงษ์สิทธิ์ คำภีร์".into()));
        assert_eq!(n("Ed Sheeran - Shape Of You (Karaoke Version)"), ("Ed Sheeran".into(), "Shape Of You".into()));
        assert_eq!(n("PiXXiE - DEJAYOU | OFFICIAL KARAOKE"), ("PiXXiE".into(), "DEJAYOU".into()));
        assert_eq!(n("เจ้าที่แรง : บลูเบอร์รี่ [Official Karaoke"), ("เจ้าที่แรง".into(), "บลูเบอร์รี่ [Official".into())); // unclosed: no panic
        assert_eq!(n(""), Default::default());
    }
}
