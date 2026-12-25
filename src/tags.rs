//! Writes the title and artist into an MP3 / video file itself, with ffmpeg. Reading them is in `media`.

use crate::i18n::t;
use std::path::Path;
use std::process::{Command, Stdio};

/// ffmpeg's name for the file type; `None` where the type has no place for tags (MPEG, VOB, DAT).
fn format(ext: &str) -> Option<&'static str> {
    Some(match ext {
        "mp3" => "mp3",
        "ogg" => "ogg",
        "m4a" => "ipod",
        "flac" => "flac",
        "mp4" => "mp4",
        "mkv" => "matroska",
        "webm" => "webm",
        "mov" => "mov",
        "avi" => "avi",
        "wmv" => "asf",
        _ => return None,
    })
}

/// Set the title and artist of `path` ("" removes one). Sound and picture are copied as they are, into
/// a new file that takes the old one's place only once it is whole.
pub fn write(path: &Path, title: &str, artist: &str) -> Result<(), String> {
    let ext = path.extension().unwrap_or_default().to_string_lossy().to_lowercase();
    let format = format(&ext).ok_or_else(|| format!(".{ext} {}", t("เป็นชนิดไฟล์ที่เก็บชื่อเพลงไม่ได้")))?;
    let fail = |e: std::io::Error| format!("{}: {e}", path.display());
    let path = path.canonicalize().map_err(fail)?; // a link stays a link
    let old = path.metadata().map_err(fail)?;
    // not a song's extension: a scan must not find it
    let mut part = path.clone().into_os_string();
    part.push(".tagging");

    let mut c = crate::youtube::no_window(Command::new("ffmpeg"));
    c.args(["-hide_banner", "-loglevel", "error", "-nostdin", "-y", "-i"]).arg(&path);
    c.args(["-map", "0", "-dn", "-c", "copy", "-id3v2_version", "3"]);
    // Ogg keeps them with the sound; elsewhere that would rename the audio track
    for to in ["-metadata", "-metadata:s:a:0"].iter().take(if ext == "ogg" { 2 } else { 1 }) {
        c.args([to, &*format!("title={title}"), to, &*format!("artist={artist}")]);
    }
    let made = c.args(["-f", format]).arg(&part).stdout(Stdio::null()).output();
    let result = made.map_err(|e| format!("{}: {e}", t("เรียก ffmpeg ไม่ได้ ต้องติดตั้ง ffmpeg ก่อน"))).and_then(|out| {
        if !out.status.success() {
            return Err(format!("ffmpeg: {}", String::from_utf8_lossy(&out.stderr).lines().last().unwrap_or_default()));
        }
        let new = std::fs::File::options().append(true).open(&part).map_err(fail)?;
        // ffmpeg reports success for a damaged file too, after dropping what it could not read
        if new.metadata().map_err(fail)?.len() < old.len() / 10 * 9 {
            return Err(t("ไฟล์อาจเสียหาย จึงไม่ได้แก้ไฟล์เดิม").into());
        }
        new.sync_all().map_err(fail)?;
        drop(new);
        std::fs::set_permissions(&part, old.permissions()).map_err(fail)?;
        if !path.exists() {
            return Err(t("ไฟล์ถูกลบหรือย้ายไปแล้ว").into());
        }
        std::fs::rename(&part, &path).map_err(fail)
    });
    if result.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media;

    /// Real files made with ffmpeg; skipped where it or libmpv is missing.
    #[test]
    fn written_tags_are_read_back() {
        let dir = std::env::temp_dir().join(format!("uk-write-tags-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for ext in media::AUDIO_EXTS.iter().chain(&["mp4", "mkv", "webm", "mov", "avi", "wmv"]) {
            let f = dir.join(format!("เพลง.{ext}"));
            let made = Command::new("ffmpeg")
                .args(["-v", "error", "-y", "-f", "lavfi", "-i", "sine=d=1", "-metadata", "title=old", "-metadata", "artist=old"])
                .arg(&f)
                .status()
                .is_ok_and(|s| s.success());
            if !made || media::tags(&f).0.is_empty() {
                eprintln!("skipped: {ext}");
                continue;
            }
            write(&f, "ซมซาน = \"1\"", "โลโซ").unwrap();
            assert_eq!(media::tags(&f), ("ซมซาน = \"1\"".into(), "โลโซ".into()), "{ext}");
            write(&f, "ใหม่", "").unwrap();
            assert_eq!(media::tags(&f), ("ใหม่".into(), String::new()), "{ext}");
        }
        // what cannot be written stays as it was, with nothing left beside it
        for name in ["broken.mp3", "disc.vob"] {
            std::fs::write(dir.join(name), "not a song").unwrap();
            assert!(write(&dir.join(name), "a", "b").is_err());
            assert_eq!(std::fs::read(dir.join(name)).unwrap(), b"not a song");
        }
        assert!(std::fs::read_dir(&dir).unwrap().flatten().all(|e| e.path().extension().unwrap() != "tagging"));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
