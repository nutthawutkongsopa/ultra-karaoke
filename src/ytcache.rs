//! YouTube karaoke kept on disk, so a song plays again at once and offline. Off unless turned on in Settings.
//! The files are not songs of the library: the oldest ones go when the cache is full.

use crate::library::Song;
use rusqlite::{Connection, params};
use std::path::{Path, PathBuf};

/// Outside the data folder: that one may be scanned for songs.
pub fn dir() -> PathBuf {
    let base = std::env::var_os(if cfg!(windows) { "LOCALAPPDATA" } else { "XDG_CACHE_HOME" })
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".cache"));
    base.join("ultra-karaoke").join("youtube")
}

/// The video id of a YouTube song. It becomes a file name and may come from a playlist file, so it is checked.
pub fn video_id(song: &Song) -> Option<&str> {
    let id = song.path.strip_prefix("https://www.youtube.com/watch?v=").filter(|_| song.kind == "YOUTUBE")?;
    (id.len() == 11 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')).then_some(id)
}

pub fn file(dir: &Path, id: &str) -> PathBuf {
    dir.join(format!("{id}.mkv"))
}

pub struct Cached {
    pub id: String,
    pub title: String,
    pub channel: String,
    pub size: u64,
}

fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64)
}

/// What is kept, last played first.
pub fn list(db: &Connection) -> Vec<Cached> {
    let get = || -> rusqlite::Result<Vec<Cached>> {
        let mut st = db.prepare_cached("SELECT id, title, channel, size FROM yt_cache ORDER BY used DESC")?;
        let rows = st.query_map([], |r| Ok(Cached { id: r.get(0)?, title: r.get(1)?, channel: r.get(2)?, size: r.get::<_, i64>(3)? as u64 }))?;
        rows.collect()
    };
    get().unwrap_or_default()
}

/// The file kept for this video, if there is one.
pub fn find(db: &Connection, dir: &Path, id: &str) -> Option<PathBuf> {
    db.query_row("SELECT 1 FROM yt_cache WHERE id = ?", [id], |_| Ok(())).ok()?;
    Some(file(dir, id)).filter(|f| f.is_file())
}

pub fn played(db: &Connection, id: &str) {
    let _ = db.execute("UPDATE yt_cache SET used = ? WHERE id = ?", params![now(), id]);
}

/// Take in a finished download.
pub fn add(db: &Connection, dir: &Path, id: &str, song: &Song) -> Result<(), String> {
    let size = std::fs::metadata(file(dir, id)).map_err(|e| e.to_string())?.len();
    db.execute("INSERT OR REPLACE INTO yt_cache (id, title, channel, size, used) VALUES (?, ?, ?, ?, ?)", params![id, song.title, song.artist, size as i64, now()])
        .map(|_| ())
        .map_err(|e| e.to_string())
}

pub fn remove(db: &Connection, dir: &Path, id: &str) -> Result<(), String> {
    match std::fs::remove_file(file(dir, id)) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.to_string()), // playing, on Windows
        _ => {}
    }
    db.execute("DELETE FROM yt_cache WHERE id = ?", [id]).map(|_| ()).map_err(|e| e.to_string())
}

/// Remove the songs not played for longest until the rest fits in `limit` bytes. `keep`: playing or up next.
pub fn trim(db: &Connection, dir: &Path, limit: u64, keep: &[String]) {
    let all = list(db);
    let mut total: u64 = all.iter().map(|c| c.size).sum();
    for c in all.iter().rev().filter(|c| !keep.contains(&c.id)) {
        if total <= limit {
            break;
        }
        if remove(db, dir, &c.id).is_ok() {
            total -= c.size;
        }
    }
}

/// At start: forget files deleted by hand, and delete what cut-short downloads left (a day old, so that
/// another running copy keeps its own).
pub fn clean_up(db: &Connection, dir: &Path) {
    let all = list(db);
    for c in all.iter().filter(|c| !file(dir, &c.id).is_file()) {
        let _ = db.execute("DELETE FROM yt_cache WHERE id = ?", [&c.id]);
    }
    for f in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let known = all.iter().any(|c| file(dir, &c.id) == f.path());
        let old = f.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).is_some_and(|a| a.as_secs() > 86_400);
        if !known && old {
            let _ = std::fs::remove_file(f.path());
        }
    }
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
    fn ids() {
        let s = |path: &str, kind: &str| Song { path: path.into(), kind: kind.into(), ..Default::default() };
        assert_eq!(video_id(&s("https://www.youtube.com/watch?v=-_4GxuFHG0a", "YOUTUBE")), Some("-_4GxuFHG0a"));
        for (p, k) in [("https://www.youtube.com/watch?v=../../etc/x", "YOUTUBE"), ("https://www.youtube.com/watch?v=IAL4GxuFHG0", "VIDEO"), ("/a.mp4", "YOUTUBE")] {
            assert_eq!(video_id(&s(p, k)), None);
        }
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

    #[test]
    fn full_cache_drops_the_oldest() {
        let dir = std::env::temp_dir().join(format!("uk-ytcache-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let db = crate::library::open(Path::new(":memory:")).unwrap();
        for (i, id) in ["a", "b", "c", "d"].iter().enumerate() {
            std::fs::write(file(&dir, id), [0; 100]).unwrap();
            add(&db, &dir, id, &Song::default()).unwrap();
            db.execute("UPDATE yt_cache SET used = ? WHERE id = ?", params![i as i64, id]).unwrap();
        }
        played(&db, "b");
        let ids = || list(&db).into_iter().map(|c| c.id).collect::<Vec<_>>();
        assert_eq!(ids(), ["b", "d", "c", "a"]);
        trim(&db, &dir, 400, &[]);
        assert_eq!(ids().len(), 4);
        trim(&db, &dir, 250, &["a".into()]); // the oldest is playing
        assert_eq!(ids(), ["b", "a"]);
        assert!(!file(&dir, "c").exists() && find(&db, &dir, "a").is_some() && find(&db, &dir, "c").is_none());
        std::fs::remove_file(file(&dir, "a")).unwrap();
        std::fs::write(dir.join("x.part"), "").unwrap(); // new: maybe another copy's download
        clean_up(&db, &dir);
        assert_eq!(ids(), ["b"]);
        assert!(dir.join("x.part").exists());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
