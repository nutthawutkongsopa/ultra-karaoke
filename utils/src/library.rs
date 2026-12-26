//! The player's song library: open a song from it, or add an exported one.

use rusqlite::{Connection, OpenFlags, Row, params};
use std::path::{Path, PathBuf};

pub struct Song {
    pub kind: String,
    pub code: String,
    pub title: String,
    pub artist: String,
    pub key: String,
    pub path: String,
}

const COLUMNS: &str = "SELECT kind, code, title, artist, key, path FROM songs";

fn song(r: &Row) -> rusqlite::Result<Song> {
    Ok(Song { kind: r.get(0)?, code: r.get(1)?, title: r.get(2)?, artist: r.get(3)?, key: r.get(4)?, path: r.get(5)? })
}

pub fn open(db: &Path) -> Result<Connection, String> {
    Connection::open_with_flags(db, OpenFlags::SQLITE_OPEN_READ_ONLY).map_err(|e| format!("เปิดคลังเพลงไม่ได้ (สแกนเพลงใน Ultra Karaoke ก่อน): {e}"))
}

/// Code prefix or title / artist substring. Songs in a zip cannot be opened or saved back here.
pub fn search(db: &Connection, q: &str, limit: usize) -> Vec<Song> {
    let q = q.trim().replace(['%', '_'], "");
    let sql = format!("{COLUMNS} WHERE (code LIKE ?1 OR title LIKE ?2 OR artist LIKE ?2) AND path NOT LIKE '%.zip/%' ORDER BY code LIKE ?1 DESC, code, title LIMIT ?3");
    let Ok(mut st) = db.prepare_cached(&sql) else { return Vec::new() };
    st.query_map(params![format!("{q}%"), format!("%{q}%"), limit as i64], song).map(|rows| rows.flatten().collect()).unwrap_or_default()
}

pub fn find(db: &Connection, path: &Path) -> Option<Song> {
    db.query_row(&format!("{COLUMNS} WHERE path = ?"), [path.to_string_lossy()], song).ok()
}

/// Put an exported song into the library, so it is found without a rescan.
pub fn add(db: &Path, song: &Song) -> Result<(), String> {
    let fail = |e: rusqlite::Error| format!("เพิ่มเข้าคลังไม่ได้: {e}");
    // no CREATE: the player makes the library, on its first run
    let db = Connection::open_with_flags(db, OpenFlags::SQLITE_OPEN_READ_WRITE).map_err(fail)?;
    db.busy_timeout(std::time::Duration::from_secs(5)).map_err(fail)?;
    db.execute(
        "INSERT OR REPLACE INTO songs (kind, code, title, artist, key, path) VALUES (?, ?, ?, ?, ?, ?)",
        [&song.kind, &song.code, &song.title, &song.artist, &song.key, &song.path],
    )
    .map(drop)
    .map_err(fail)
}

/// The library root of a song under `<root>/Songs/…`, so that saving puts it back there.
pub fn root_of(path: &Path) -> Option<PathBuf> {
    let parts: Vec<_> = path.components().collect();
    let i = parts.iter().rposition(|c| c.as_os_str().eq_ignore_ascii_case("songs"))?;
    Some(parts[..i].iter().collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_and_root() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(
            "CREATE TABLE songs (kind TEXT, code TEXT, title TEXT, artist TEXT, key TEXT, path TEXT);
             INSERT INTO songs VALUES ('MP3', 'A1', 'ฝนตก', 'x', '', '/r/Songs/AUDIO/MP3/Song/A/A1.mp3'),
                                      ('EMK', 'A2', 'ฝนซา', 'x', '', '/r/a.emk'),
                                      ('EMK', 'A3', 'ฝนหาย', 'x', '', '/r/p.zip/a.emk');",
        )
        .unwrap();
        let got = search(&db, "ฝน", 10);
        assert_eq!(got.iter().map(|s| s.code.as_str()).collect::<Vec<_>>(), ["A1", "A2"]);
        assert_eq!(find(&db, Path::new(&got[0].path)).unwrap().title, "ฝนตก");
        assert_eq!(root_of(Path::new(&got[0].path)), Some(PathBuf::from("/r")));
    }
}
