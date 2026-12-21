//! Song library: scan folders into SQLite, search, and load a song for playback.

use crate::{emk, ncn, player};
use rusqlite::{Connection, params};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

#[derive(Debug, Clone, Default)]
pub struct Song {
    pub kind: String,
    pub code: String,
    pub title: String,
    pub artist: String,
    pub key: String,
    pub path: String,
    /// Key change chosen while queueing (not stored in the library).
    pub transpose: i32,
}

pub struct Loaded {
    pub midi: player::Midi,
    pub lines: Vec<ncn::Line>,
    /// 0-based MIDI channel carrying the guide melody (EMK `VOCAL_CHANNEL`, NCN convention 9).
    pub vocal_ch: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum Mode {
    #[default]
    All,
    Code,
    Title,
    Artist,
}

impl Mode {
    pub fn next(self) -> Self {
        match self {
            Mode::All => Mode::Code,
            Mode::Code => Mode::Title,
            Mode::Title => Mode::Artist,
            Mode::Artist => Mode::All,
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Mode::All => "ทั้งหมด",
            Mode::Code => "รหัสเพลง",
            Mode::Title => "ชื่อเพลง",
            Mode::Artist => "ศิลปิน",
        }
    }
}

pub fn data_dir() -> PathBuf {
    let base = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("XDG_DATA_HOME").map(PathBuf::from))
        .unwrap_or_else(|| PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".local/share"));
    base.join("ultra-karaoke")
}

pub fn open(path: &Path) -> rusqlite::Result<Connection> {
    let db = Connection::open(path)?;
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS songs (id INTEGER PRIMARY KEY, kind TEXT, code TEXT, title TEXT,
           artist TEXT, key TEXT, path TEXT UNIQUE);
         CREATE TABLE IF NOT EXISTS settings (k TEXT PRIMARY KEY, v TEXT);",
    )?;
    Ok(db)
}

pub fn get_setting(db: &Connection, k: &str) -> String {
    db.query_row("SELECT v FROM settings WHERE k = ?", [k], |r| r.get(0)).unwrap_or_default()
}

pub fn set_setting(db: &Connection, k: &str, v: &str) {
    let _ = db.execute("INSERT OR REPLACE INTO settings (k, v) VALUES (?, ?)", [k, v]);
}

pub fn count(db: &Connection) -> usize {
    db.query_row("SELECT COUNT(*) FROM songs", [], |r| r.get::<_, i64>(0)).unwrap_or(0) as usize
}

/// `All`: code prefix or title/artist substring. Empty query browses everything (by code).
pub fn search(db: &Connection, q: &str, mode: Mode, limit: usize) -> Vec<Song> {
    let q = q.trim();
    let like = format!("%{}%", q.replace(['%', '_'], ""));
    let prefix = format!("{}%", q.replace(['%', '_'], ""));
    let filter = match mode {
        Mode::All => "code LIKE ?1 OR title LIKE ?2 OR artist LIKE ?2",
        Mode::Code => "code LIKE ?1 AND ?2 = ?2",
        Mode::Title => "title LIKE ?2 AND ?1 = ?1",
        Mode::Artist => "artist LIKE ?2 AND ?1 = ?1",
    };
    let sql = format!(
        "SELECT kind, code, title, artist, key, path FROM songs WHERE {filter}
         ORDER BY code LIKE ?1 DESC, code, title LIMIT ?3"
    );
    let mut st = db.prepare_cached(&sql).unwrap();
    st.query_map(params![prefix, like, limit as i64], |r| {
        Ok(Song {
            kind: r.get(0)?,
            code: r.get(1)?,
            title: r.get(2)?,
            artist: r.get(3)?,
            key: r.get(4)?,
            path: r.get(5)?,
            transpose: 0,
        })
    })
    .map(|rows| rows.flatten().collect())
    .unwrap_or_default()
}

fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() {
            walk(&p, out);
        } else {
            out.push(p);
        }
    }
}

fn ext(p: &Path) -> String {
    p.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default()
}

fn stem(p: &Path) -> String {
    p.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
}

/// NCN layout: `<root>/Song/**/X.mid` pairs with `<root>/Lyrics/**/X.lyr` and `<root>/Cursor/**/X.cur`.
fn ncn_sibling(mid: &Path, folder: &str, exts: &[&str]) -> Option<PathBuf> {
    let parts: Vec<_> = mid.components().collect();
    let i = parts.iter().rposition(|c| c.as_os_str().eq_ignore_ascii_case("song"))?;
    let mut p: PathBuf = parts[..i].iter().collect();
    p.push(folder);
    p.extend(&parts[i + 1..parts.len() - 1]);
    exts.iter().map(|e| p.join(format!("{}.{e}", stem(mid)))).find(|c| c.exists())
}

fn lyr_path(mid: &Path) -> Option<PathBuf> {
    ncn_sibling(mid, "Lyrics", &["lyr", "LYR", "Lyr"])
}

fn cur_path(mid: &Path) -> Option<PathBuf> {
    ncn_sibling(mid, "Cursor", &["cur", "CUR", "Cur"])
}

pub fn song_of(p: &Path) -> Option<Song> {
    let path = p.to_string_lossy().into_owned();
    match ext(p).as_str() {
        "emk" => {
            let e = emk::decode(&std::fs::read(p).ok()?).ok()?;
            let code = Some(e.info("CODE")).filter(|c| !c.is_empty()).map_or_else(|| stem(p), str::to_string);
            Some(Song {
                kind: "EMK".into(),
                code,
                title: e.info("TITLE").into(),
                artist: e.info("ARTIST").into(),
                key: e.info("KEY").into(),
                path,
                transpose: 0,
            })
        }
        "mid" | "midi" if cur_path(p).is_some() => {
            // half-extracted collections leave 0-byte / broken .mid files behind
            player::parse_midi(&std::fs::read(p).ok()?).ok()?;
            let l = ncn::parse_lyr(&std::fs::read(lyr_path(p)?).ok()?);
            Some(Song { kind: "NCN".into(), code: stem(p), title: l.title, artist: l.artist, key: l.key, path, transpose: 0 })
        }
        "kar" | "mid" | "midi" => {
            // a karaoke library only wants MIDI that carries lyrics
            if player::parse_midi(&std::fs::read(p).ok()?).ok()?.syllables.is_empty() {
                return None;
            }
            Some(Song { kind: "KAR".into(), code: stem(p), title: stem(p), path, ..Default::default() })
        }
        _ => None,
    }
}

/// Rebuild the library from `dirs`. `progress` counts files examined.
pub fn scan(db: &mut Connection, dirs: &[PathBuf], progress: &AtomicUsize) -> rusqlite::Result<usize> {
    let mut files = Vec::new();
    for d in dirs {
        walk(d, &mut files);
    }
    let tx = db.transaction()?;
    tx.execute("DELETE FROM songs", [])?;
    let mut n = 0;
    {
        let mut ins = tx.prepare(
            "INSERT OR IGNORE INTO songs (kind, code, title, artist, key, path) VALUES (?, ?, ?, ?, ?, ?)",
        )?;
        for f in &files {
            if let Some(s) = song_of(f) {
                n += ins.execute(params![s.kind, s.code, s.title, s.artist, s.key, s.path])?;
            }
            progress.fetch_add(1, Ordering::Relaxed);
        }
    }
    tx.commit()?;
    Ok(n)
}

pub fn load(song: &Song) -> Result<Loaded, String> {
    let p = Path::new(&song.path);
    let read = |p: &Path| std::fs::read(p).map_err(|e| format!("{}: {e}", p.display()));
    match song.kind.as_str() {
        "EMK" => {
            let e = emk::decode(&read(p)?)?;
            let t = e.info("TYPE");
            if !t.is_empty() && t != "MIDI" {
                return Err(format!("EMK type {t} not supported yet (MIDI only)"));
            }
            let midi = player::parse_midi(&e.midi)?;
            let lines = ncn::time_lines(&ncn::parse_lyr(&e.lyric).lines, &ncn::parse_cur(&e.cursor, midi.ppq));
            let vocal_ch = e.info("VOCAL_CHANNEL").parse::<u8>().ok().filter(|c| (1..=16).contains(c)).map_or(8, |c| c - 1);
            Ok(Loaded { midi, lines, vocal_ch })
        }
        "NCN" => {
            let midi = player::parse_midi(&read(p)?)?;
            let lyr = ncn::parse_lyr(&read(&lyr_path(p).ok_or("missing .lyr")?)?);
            let cur = ncn::parse_cur(&read(&cur_path(p).ok_or("missing .cur")?)?, midi.ppq);
            Ok(Loaded { lines: ncn::time_lines(&lyr.lines, &cur), midi, vocal_ch: 8 })
        }
        _ => {
            let midi = player::parse_midi(&read(p)?)?;
            Ok(Loaded { lines: ncn::kar_lines(&midi.syllables), midi, vocal_ch: 8 })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scan_and_search() {
        let root = std::env::temp_dir().join(format!("uk-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for d in ["NCN/Song/A", "NCN/Lyrics/A", "NCN/Cursor/A", "EMK"] {
            std::fs::create_dir_all(root.join(d)).unwrap();
        }
        const SMF: &[u8] = b"MThd\0\0\0\x06\0\0\0\x01\0\x60MTrk\0\0\0\x04\0\xff\x2f\0";
        std::fs::write(root.join("NCN/Song/A/00042.mid"), SMF).unwrap();
        // broken NCN (0-byte .mid, as in half-extracted packs) and lyric-less MIDI are skipped
        std::fs::write(root.join("NCN/Song/A/00043.mid"), b"").unwrap();
        std::fs::write(root.join("NCN/Lyrics/A/00043.lyr"), &[]).unwrap();
        std::fs::write(root.join("NCN/Cursor/A/00043.cur"), &[]).unwrap();
        std::fs::write(root.join("EMK/plain.mid"), SMF).unwrap();
        let lyr = encoding_rs::WINDOWS_874.encode("ลมหนาว\r\nศิลปิน\r\nAm\r\n\r\nเนื้อ\r\n").0;
        std::fs::write(root.join("NCN/Lyrics/A/00042.lyr"), &lyr).unwrap();
        std::fs::write(root.join("NCN/Cursor/A/00042.cur"), [0u8; 12]).unwrap();
        let info = encoding_rs::WINDOWS_874.encode("CODE=77001\r\nTITLE=ฝนตก\r\nARTIST=ใครสักคน\r\n").0;
        std::fs::write(root.join("EMK/x.emk"), emk::tests::encode(&[("SONG_INFO", &info)])).unwrap();
        std::fs::write(root.join("EMK/broken.emk"), b"nope").unwrap();

        let mut db = open(Path::new(":memory:")).unwrap();
        let n = scan(&mut db, &[root.clone()], &AtomicUsize::new(0)).unwrap();
        assert_eq!(n, 2);
        let s = search(&db, "ลม", Mode::All, 10);
        assert_eq!((s[0].kind.as_str(), s[0].code.as_str(), s[0].key.as_str()), ("NCN", "00042", "Am"));
        assert_eq!(search(&db, "770", Mode::All, 10)[0].title, "ฝนตก");
        assert!(search(&db, "770", Mode::Title, 10).is_empty());
        assert_eq!(search(&db, "ใคร", Mode::Artist, 10).len(), 1);
        assert!(search(&db, "ใคร", Mode::Code, 10).is_empty());
        assert_eq!(search(&db, "ใคร", Mode::All, 10)[0].kind, "EMK");
        assert!(lyr_path(&root.join("NCN/Song/A/00042.mid")).is_some());
        assert_eq!(search(&db, "", Mode::All, 10).len(), 2);
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// Local fixtures (gitignored): scan + load every kind end to end.
    #[test]
    fn testdata_library() {
        let dir = PathBuf::from("testdata/library");
        if !dir.exists() {
            return;
        }
        let mut db = open(Path::new(":memory:")).unwrap();
        scan(&mut db, &[dir], &AtomicUsize::new(0)).unwrap();
        for q in ["000001", "90001", "90002"] {
            let s = search(&db, q, Mode::Code, 1).pop().unwrap_or_else(|| panic!("{q} not found"));
            let l = load(&s).unwrap();
            assert!(!l.lines.is_empty() && l.lines[0].start() != u32::MAX, "{q}: no timed lyrics");
        }
    }
}
