//! Song library: scan folders into SQLite, search, and load a song for playback.

use crate::{dbf, emk, media, ncn, player};
use rusqlite::{Connection, params};
use std::collections::HashMap;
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
    /// Medley cut as (start bar, end bar), 0-based, end exclusive.
    pub cut: Option<(u32, u32)>,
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

/// Create the eXtreme-style folder tree under `root` (idempotent).
pub fn make_layout(root: &Path) {
    for d in EXTREME_DIRS {
        let _ = std::fs::create_dir_all(root.join(d));
    }
}

/// First SoundFont in `<root>/SoundFont`, as eXtreme keeps it.
pub fn root_soundfont(root: &Path) -> Option<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(root.join("SoundFont")).ok()?.flatten().map(|e| e.path())
        .filter(|p| ext(p) == "sf2").collect();
    v.sort();
    v.into_iter().next()
}

pub fn open(path: &Path) -> rusqlite::Result<Connection> {
    let db = Connection::open(path)?;
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS songs (id INTEGER PRIMARY KEY, kind TEXT, code TEXT, title TEXT,
           artist TEXT, key TEXT, path TEXT UNIQUE);
         CREATE TABLE IF NOT EXISTS settings (k TEXT PRIMARY KEY, v TEXT);
         CREATE TABLE IF NOT EXISTS song_profiles (path TEXT PRIMARY KEY, profile TEXT);
         CREATE TABLE IF NOT EXISTS song_cuts (path TEXT PRIMARY KEY, cut TEXT);
         CREATE TABLE IF NOT EXISTS song_edits (path TEXT PRIMARY KEY, title TEXT, artist TEXT, key TEXT);",
    )?;
    Ok(db)
}

pub fn get_setting(db: &Connection, k: &str) -> String {
    db.query_row("SELECT v FROM settings WHERE k = ?", [k], |r| r.get(0)).unwrap_or_default()
}

pub fn set_setting(db: &Connection, k: &str, v: &str) {
    let _ = db.execute("INSERT OR REPLACE INTO settings (k, v) VALUES (?, ?)", [k, v]);
}

/// Mixer profile a song is tied to ("" = none, plays with the default profile).
/// Kept apart from `songs`, which a rescan rebuilds.
pub fn song_profile(db: &Connection, path: &str) -> String {
    db.query_row("SELECT profile FROM song_profiles WHERE path = ?", [path], |r| r.get(0)).unwrap_or_default()
}

pub fn set_song_profile(db: &Connection, path: &str, profile: &str) {
    let _ = if profile.is_empty() {
        db.execute("DELETE FROM song_profiles WHERE path = ?", [path])
    } else {
        db.execute("INSERT OR REPLACE INTO song_profiles (path, profile) VALUES (?, ?)", [path, profile])
    };
}

/// The medley cut saved for a song, as (start bar, end bar), 0-based, end exclusive.
pub fn song_cut(db: &Connection, path: &str) -> Option<(u32, u32)> {
    let s: String = db.query_row("SELECT cut FROM song_cuts WHERE path = ?", [path], |r| r.get(0)).ok()?;
    let (a, b) = s.split_once('-')?;
    a.parse().ok().zip(b.parse().ok()).filter(|(a, b)| a < b)
}

pub fn set_song_cut(db: &Connection, path: &str, cut: Option<(u32, u32)>) -> rusqlite::Result<()> {
    match cut {
        Some((a, b)) => db.execute("INSERT OR REPLACE INTO song_cuts (path, cut) VALUES (?, ?)", [path, &format!("{a}-{b}")]),
        None => db.execute("DELETE FROM song_cuts WHERE path = ?", [path]),
    }
    .map(|_| ())
}

/// Keep songs tied to a profile when it is renamed ("" `to` = it was deleted).
pub fn rename_song_profile(db: &Connection, from: &str, to: &str) {
    let _ = if to.is_empty() {
        db.execute("DELETE FROM song_profiles WHERE profile = ?", [from])
    } else {
        db.execute("UPDATE song_profiles SET profile = ? WHERE profile = ?", [to, from])
    };
}

/// Settings that only make sense on this machine's current state, never exported.
const LOCAL_KEYS: [&str; 3] = ["last_update_check", "scanned_dirs", "settings_rev"];

/// Settings + song→profile links as one JSON file (paths are kept as-is).
pub fn export_settings(db: &Connection) -> rusqlite::Result<String> {
    let pairs = |sql: &str| -> rusqlite::Result<serde_json::Map<String, serde_json::Value>> {
        let mut st = db.prepare(sql)?;
        let rows = st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
        rows.map(|r| r.map(|(k, v)| (k, v.into()))).collect()
    };
    let mut settings = pairs("SELECT k, v FROM settings ORDER BY k")?;
    for k in LOCAL_KEYS {
        settings.remove(k);
    }
    // engine as a JSON object, not an escaped string, so people and AI can read and edit it
    if let Some(e) = settings.get("engine").and_then(|v| v.as_str()).and_then(|s| serde_json::from_str(s).ok()) {
        settings.insert("engine".into(), e);
    }
    let out = serde_json::json!({
        "app": "ultra-karaoke",
        "version": 1,
        "settings": settings,
        "song_profiles": pairs("SELECT path, profile FROM song_profiles ORDER BY path")?,
        "song_cuts": pairs("SELECT path, cut FROM song_cuts ORDER BY path")?,
    });
    Ok(serde_json::to_string_pretty(&out).unwrap_or_default())
}

/// Write an exported file back. Values are stored as text; `Prefs::load` clamps them when read.
/// Song→profile links are merged, links not in the file are kept.
pub fn import_settings(db: &mut Connection, json: &str) -> Result<(), String> {
    let v: serde_json::Value = serde_json::from_str(json).map_err(|e| e.to_string())?;
    if v["app"] != "ultra-karaoke" {
        return Err("not an Ultra Karaoke settings file".into());
    }
    let map = |key: &str| v[key].as_object().cloned().unwrap_or_default();
    let tx = db.transaction().map_err(|e| e.to_string())?;
    for (k, val) in map("settings") {
        let s = match val {
            serde_json::Value::String(s) => s,
            serde_json::Value::Object(_) => val.to_string(), // engine
            _ => continue,
        };
        if !LOCAL_KEYS.contains(&k.as_str()) {
            tx.execute("INSERT OR REPLACE INTO settings (k, v) VALUES (?, ?)", [&k, &s]).map_err(|e| e.to_string())?;
        }
    }
    for (path, val) in map("song_profiles") {
        if let Some(s) = val.as_str().filter(|s| !s.is_empty()) {
            tx.execute("INSERT OR REPLACE INTO song_profiles (path, profile) VALUES (?, ?)", [&path, s]).map_err(|e| e.to_string())?;
        }
    }
    for (path, val) in map("song_cuts") {
        if let Some(s) = val.as_str() {
            tx.execute("INSERT OR REPLACE INTO song_cuts (path, cut) VALUES (?, ?)", [&path, s]).map_err(|e| e.to_string())?;
        }
    }
    tx.commit().map_err(|e| e.to_string())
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
            cut: None,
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

/// A file beside `p` with the same stem and this extension, in any letter case.
fn beside(p: &Path, want: &str) -> Option<PathBuf> {
    let name = p.with_extension(want);
    if name.is_file() {
        return Some(name);
    }
    let name = name.file_name()?.to_string_lossy().to_lowercase();
    std::fs::read_dir(p.parent()?).ok()?.flatten().map(|e| e.path()).find(|c| c.file_name().is_some_and(|f| f.to_string_lossy().to_lowercase() == name))
}

/// "MP3" (any audio), "VIDEO", or `None` for other files.
fn media_kind(p: &Path) -> Option<&'static str> {
    let e = ext(p);
    if media::AUDIO_EXTS.contains(&e.as_str()) {
        Some("MP3")
    } else {
        media::VIDEO_EXTS.contains(&e.as_str()).then_some("VIDEO")
    }
}

/// A companion of a media song: in `<root>/<folder>` of the NCN-like `<root>/Song/**` layout,
/// or (lyrics only) beside the file.
fn companion(p: &Path, folder: &str, e: &str) -> Option<PathBuf> {
    let title = e[..1].to_uppercase() + &e[1..];
    ncn_sibling(p, folder, &[e, &e.to_uppercase(), &title])
}

fn lyric_file(p: &Path, folder: &str, e: &str) -> Option<PathBuf> {
    companion(p, folder, e).or_else(|| beside(p, e))
}

/// The guide-vocal track of a two-track song: `<root>/Vocal/**` mirroring `<root>/Song/**`.
pub fn vocal_track(path: &str) -> Option<PathBuf> {
    media::AUDIO_EXTS.iter().find_map(|e| companion(Path::new(path), "Vocal", e))
}

/// True for a file of a `Vocal` folder next to a `Song` folder: a track, not a song of its own.
fn is_vocal_track(p: &Path) -> bool {
    let parts: Vec<_> = p.components().collect();
    parts.iter().rposition(|c| c.as_os_str().eq_ignore_ascii_case("vocal")).is_some_and(|i| {
        let root: PathBuf = parts[..i].iter().collect();
        root.join("Song").is_dir()
    })
}

pub fn is_media(song: &Song) -> bool {
    matches!(song.kind.as_str(), "MP3" | "VIDEO")
}

/// Title, artist and key come from the song's `.lyr`, else the file name is the title.
fn media_song(p: &Path, kind: &str) -> Song {
    let l = lyric_file(p, "Lyrics", "lyr").and_then(|f| std::fs::read(f).ok()).map(|b| ncn::parse_lyr(&b));
    let (title, artist, key) = l.map_or_else(Default::default, |l| (l.title, l.artist, l.key));
    Song {
        kind: kind.into(),
        code: stem(p),
        title: if title.is_empty() { stem(p) } else { title },
        artist,
        key,
        path: p.to_string_lossy().into_owned(),
        ..Default::default()
    }
}

/// Timed lyrics of a media song: `.lyr` + `.cur` beside it (empty without both).
pub fn media_lines(song: &Song) -> Vec<ncn::Line> {
    let read = |folder, e| lyric_file(Path::new(&song.path), folder, e).and_then(|f| std::fs::read(f).ok());
    match (read("Lyrics", "lyr"), read("Cursor", "cur")) {
        (Some(l), Some(c)) => ncn::time_lines(&ncn::parse_lyr(&l).lines, &ncn::parse_cur(&c, media::PPQ)),
        _ => Vec::new(),
    }
}

pub fn song_of(p: &Path) -> Option<Song> {
    if let Some(kind) = media_kind(p) {
        if is_vocal_track(p) {
            return None;
        }
        return Some(media_song(p, kind));
    }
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
            cut: None,
            })
        }
        "mid" | "midi" if cur_path(p).is_some() => {
            // half-extracted collections leave 0-byte / broken .mid files behind
            player::parse_midi(&std::fs::read(p).ok()?).ok()?;
            let l = ncn::parse_lyr(&std::fs::read(lyr_path(p)?).ok()?);
            Some(Song { kind: "NCN".into(), code: stem(p), title: l.title, artist: l.artist, key: l.key, path, transpose: 0, cut: None })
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

/// eXtreme Karaoke root layout: `Data/SONG.DBF` + `Songs/MIDI/{NCN/Song,EMK}/<first char>/<code>.<ext>`.
pub const EXTREME_DIRS: [&str; 12] = [
    "Data",
    "PlayLists",
    "Songs/MIDI/NCN/Song",
    "Songs/MIDI/NCN/Lyrics",
    "Songs/MIDI/NCN/Cursor",
    "Songs/MIDI/EMK",
    "Songs/AUDIO/MP3/Song",
    "Songs/AUDIO/MP3/Vocal",
    "Songs/AUDIO/MP3/Lyrics",
    "Songs/AUDIO/MP3/Cursor",
    "Songs/VIDEO",
    "SoundFont",
];

/// True for an eXtreme Karaoke root (indexed from its SONG.DBF instead of a file scan).
pub fn has_dbf(root: &Path) -> bool {
    find_dbf(root).is_some()
}

fn find_dbf(root: &Path) -> Option<PathBuf> {
    ["SONG.DBF", "song.dbf", "Song.dbf"].iter().map(|f| root.join("Data").join(f)).find(|p| p.is_file())
}

/// Case- and separator-insensitive key: Windows walks give `\\`, our relative paths use `/`.
fn path_key(p: &Path) -> String {
    p.to_string_lossy().replace('\\', "/").to_lowercase()
}

/// Index an eXtreme root from its SONG.DBF (no per-file decoding). File names are matched
/// case-insensitively: Windows packs mix `.MID`/`.mid`.
fn extreme_songs(root: &Path, progress: &AtomicUsize) -> Option<Vec<Song>> {
    let rows = dbf::read(&std::fs::read(find_dbf(root)?).ok()?, &["CODE", "SUB_TYPE", "TITLE", "ARTIST", "KEY"]).ok()?;
    let mut files = Vec::new();
    walk(&root.join("Songs"), &mut files);
    let by_lower: HashMap<String, PathBuf> =
        files.into_iter().map(|p| (path_key(&p), p)).collect();
    let mut out = Vec::new();
    for r in rows {
        progress.fetch_add(1, Ordering::Relaxed);
        let (code, sub) = (&r[0], r[1].to_uppercase());
        let Some(c0) = code.chars().next() else { continue };
        let rel = match sub.as_str() {
            "NCN" => format!("Songs/MIDI/NCN/Song/{c0}/{code}.mid"),
            "EMK" => format!("Songs/MIDI/EMK/{c0}/{code}.emk"),
            _ => continue, // MP3 / video are picked up from their folders below
        };
        let Some(path) = by_lower.get(&path_key(&root.join(rel))) else { continue };
        out.push(Song {
            kind: sub,
            code: code.clone(),
            title: r[2].clone(),
            artist: r[3].clone(),
            key: r[4].clone(),
            path: path.to_string_lossy().into_owned(),
            transpose: 0,
            cut: None,
        });
    }
    // NCN songs added since the DBF was built (e.g. by Ultra Karaoke Utils)
    let ncn = path_key(&root.join("Songs/MIDI/NCN/Song")) + "/";
    let listed: std::collections::HashSet<String> = out.iter().map(|s| path_key(Path::new(&s.path))).collect();
    let mut extra: Vec<_> = by_lower.iter().filter(|(k, _)| k.starts_with(&ncn) && !listed.contains(*k)).filter_map(|(_, p)| song_of(p)).collect();
    extra.sort_by(|a, b| a.path.cmp(&b.path));
    out.extend(extra);
    // MP3 and video songs need no DBF row: everything in their eXtreme folders is a song
    for dir in ["Songs/AUDIO/MP3", "Songs/VIDEO"] {
        let dir = path_key(&root.join(dir)) + "/";
        let mut media: Vec<_> = by_lower.iter().filter(|(k, _)| k.starts_with(&dir)).filter(|(_, p)| !is_vocal_track(p)).filter_map(|(_, p)| Some(media_song(p, media_kind(p)?))).collect();
        media.sort_by(|a, b| a.path.cmp(&b.path));
        progress.fetch_add(media.len(), Ordering::Relaxed);
        out.extend(media);
    }
    Some(out)
}

/// Rebuild the library from `dirs`: eXtreme roots (with `Data/SONG.DBF`) are indexed from the
/// DBF, any other folder is walked file by file. `progress` counts files/rows examined.
pub fn scan(db: &mut Connection, dirs: &[PathBuf], progress: &AtomicUsize) -> rusqlite::Result<usize> {
    let mut songs = Vec::new();
    for d in dirs {
        if let Some(s) = extreme_songs(d, progress) {
            songs.extend(s);
            continue;
        }
        let mut files = Vec::new();
        walk(d, &mut files);
        for f in &files {
            songs.extend(song_of(f));
            progress.fetch_add(1, Ordering::Relaxed);
        }
    }
    let tx = db.transaction()?;
    tx.execute("DELETE FROM songs", [])?;
    let mut n = 0;
    {
        let mut ins = tx.prepare(
            "INSERT OR IGNORE INTO songs (kind, code, title, artist, key, path) VALUES (?, ?, ?, ?, ?, ?)",
        )?;
        for s in &songs {
            n += ins.execute(params![s.kind, s.code, s.title, s.artist, s.key, s.path])?;
        }
    }
    // details fixed by hand win over what the files say
    tx.execute(
        "UPDATE songs SET title = e.title, artist = e.artist, key = e.key FROM song_edits e WHERE songs.path = e.path",
        [],
    )?;
    tx.commit()?;
    Ok(n)
}

/// Change a song's title, artist and key; kept across rescans. The song's files are not touched.
pub fn edit_song(db: &Connection, path: &str, title: &str, artist: &str, key: &str) -> rusqlite::Result<()> {
    db.execute("INSERT OR REPLACE INTO song_edits (path, title, artist, key) VALUES (?, ?, ?, ?)", [path, title, artist, key])?;
    db.execute("UPDATE songs SET title = ?2, artist = ?3, key = ?4 WHERE path = ?1", [path, title, artist, key])?;
    Ok(())
}

/// Remove a song from the library; with `files`, also delete it from disk (NCN: .mid/.lyr/.cur).
pub fn delete_song(db: &Connection, song: &Song, files: bool) -> Result<(), String> {
    db.execute("DELETE FROM songs WHERE path = ?", [&song.path]).map_err(|e| e.to_string())?;
    if !files {
        return Ok(());
    }
    db.execute("DELETE FROM song_edits WHERE path = ?", [&song.path]).map_err(|e| e.to_string())?;
    set_song_cut(db, &song.path, None).map_err(|e| e.to_string())?;
    let p = Path::new(&song.path);
    let mut paths = vec![p.to_path_buf()];
    if song.kind == "NCN" {
        paths.extend(lyr_path(p));
        paths.extend(cur_path(p));
    } else if is_media(song) {
        paths.extend(lyric_file(p, "Lyrics", "lyr"));
        paths.extend(lyric_file(p, "Cursor", "cur"));
        paths.extend(vocal_track(&song.path));
    }
    for f in paths {
        std::fs::remove_file(&f).map_err(|e| format!("{}: {e}", f.display()))?;
    }
    Ok(())
}

const PLAYLIST_HEADER: &str = "#ULTRA-KARAOKE-PLAYLIST 1";

/// Playlist file: header line, then one tab-separated song per line.
pub fn save_playlist(path: &Path, songs: &[Song]) -> std::io::Result<()> {
    let clean = |s: &str| s.replace(['\t', '\n', '\r'], " ");
    let mut out = format!("{PLAYLIST_HEADER}\n");
    for s in songs {
        let (a, b) = s.cut.map_or((String::new(), String::new()), |(a, b)| (a.to_string(), b.to_string()));
        out += &[clean(&s.kind), clean(&s.code), clean(&s.title), clean(&s.artist), clean(&s.key), clean(&s.path),
            s.transpose.to_string(), a, b].join("\t");
        out.push('\n');
    }
    std::fs::write(path, out)
}

pub fn load_playlist(path: &Path) -> Result<Vec<Song>, String> {
    let text = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
    let mut lines = text.lines();
    if lines.next() != Some(PLAYLIST_HEADER) {
        return Err("not an Ultra Karaoke playlist".into());
    }
    Ok(lines
        .filter_map(|l| {
            let f: Vec<&str> = l.split('\t').collect();
            (f.len() >= 9).then(|| Song {
                kind: f[0].into(),
                code: f[1].into(),
                title: f[2].into(),
                artist: f[3].into(),
                key: f[4].into(),
                path: f[5].into(),
                transpose: f[6].parse().unwrap_or(0),
                cut: f[7].parse().ok().zip(f[8].parse().ok()),
            })
        })
        .collect())
}

pub fn load(song: &Song) -> Result<Loaded, String> {
    let p = Path::new(&song.path);
    let read = |p: &Path| std::fs::read(p).map_err(|e| format!("{}: {e}", p.display()));
    match song.kind.as_str() {
        "MP3" | "VIDEO" => Err("not a MIDI song".into()),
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
    fn settings_roundtrip() {
        let db = open(Path::new(":memory:")).unwrap();
        set_setting(&db, "lyric_lines", "1");
        set_setting(&db, "scanned_dirs", "/x");
        set_song_profile(&db, "/a.emk", "ลูกทุ่ง");
        set_song_cut(&db, "/a.emk", Some((8, 24))).unwrap();
        let json = export_settings(&db).unwrap();
        assert!(!json.contains("scanned_dirs"));
        let mut other = open(Path::new(":memory:")).unwrap();
        set_song_profile(&other, "/b.emk", "สากล");
        import_settings(&mut other, &json).unwrap();
        assert_eq!(get_setting(&other, "lyric_lines"), "1");
        assert_eq!((song_cut(&other, "/a.emk"), song_cut(&other, "/b.emk")), (Some((8, 24)), None));
        set_song_cut(&other, "/a.emk", None).unwrap();
        assert_eq!(song_cut(&other, "/a.emk"), None);
        assert_eq!((song_profile(&other, "/a.emk").as_str(), song_profile(&other, "/b.emk").as_str()), ("ลูกทุ่ง", "สากล"));
        assert!(import_settings(&mut other, "{\"settings\":{}}").is_err());
        assert!(import_settings(&mut other, "not json").is_err());
    }

    #[test]
    fn song_profiles() {
        let db = open(Path::new(":memory:")).unwrap();
        set_song_profile(&db, "/a.emk", "ลูกทุ่ง");
        set_song_profile(&db, "/b.emk", "ลูกทุ่ง");
        assert_eq!((song_profile(&db, "/a.emk").as_str(), song_profile(&db, "/c.emk").as_str()), ("ลูกทุ่ง", ""));
        rename_song_profile(&db, "ลูกทุ่ง", "หมอลำ");
        assert_eq!(song_profile(&db, "/b.emk"), "หมอลำ");
        set_song_profile(&db, "/a.emk", "");
        rename_song_profile(&db, "หมอลำ", "");
        assert_eq!((song_profile(&db, "/a.emk").as_str(), song_profile(&db, "/b.emk").as_str()), ("", ""));
    }

    #[test]
    fn extreme_root_lists_new_ncn_songs() {
        let root = std::env::temp_dir().join(format!("uk-ncn-extra-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        make_layout(&root);
        std::fs::write(root.join("Data/SONG.DBF"), crate::dbf::tests::build(&[("CODE", 8)], &[], &[])).unwrap();
        const SMF: &[u8] = b"MThd\0\0\0\x06\0\0\0\x01\0\x60MTrk\0\0\0\x04\0\xff\x2f\0";
        for (dir, name, data) in [("Song", "1.mid", SMF), ("Lyrics", "1.lyr", b"T\r\nA\r\nC\r\n\r\nx"), ("Cursor", "1.cur", &[0, 0])] {
            let d = root.join("Songs/MIDI/NCN").join(dir).join("1");
            std::fs::create_dir_all(&d).unwrap();
            std::fs::write(d.join(name), data).unwrap();
        }
        let songs = extreme_songs(&root, &AtomicUsize::new(0)).unwrap();
        assert_eq!(songs.iter().map(|s| (s.kind.as_str(), s.title.as_str())).collect::<Vec<_>>(), [("NCN", "T")]);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn edits_survive_a_rescan() {
        let root = std::env::temp_dir().join(format!("uk-edit-lib-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("a.mp3"), b"x").unwrap();
        let mut db = open(Path::new(":memory:")).unwrap();
        scan(&mut db, std::slice::from_ref(&root), &AtomicUsize::new(0)).unwrap();
        let path = search(&db, "", Mode::All, 10)[0].path.clone();
        edit_song(&db, &path, "ชื่อใหม่", "ใครสักคน", "Am").unwrap();
        scan(&mut db, std::slice::from_ref(&root), &AtomicUsize::new(0)).unwrap();
        let s = &search(&db, "ชื่อใหม่", Mode::All, 10)[0];
        assert_eq!((s.artist.as_str(), s.key.as_str()), ("ใครสักคน", "Am"));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn media_songs() {
        let root = std::env::temp_dir().join(format!("uk-media-lib-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        make_layout(&root);
        for d in ["Songs/AUDIO/HotBeat", "Songs/AUDIO/MP3/Song/9", "Songs/AUDIO/MP3/Vocal/9", "Songs/AUDIO/MP3/Lyrics/9", "Songs/AUDIO/MP3/Cursor/9", "Songs/VIDEO/VCD"] {
            std::fs::create_dir_all(root.join(d)).unwrap();
        }
        std::fs::write(root.join("Data/SONG.DBF"), crate::dbf::tests::build(&[("CODE", 8)], &[], &[])).unwrap();
        for f in ["Songs/AUDIO/MP3/Song/9/90001.MP3", "Songs/AUDIO/MP3/Vocal/9/90001.mp3", "Songs/AUDIO/HotBeat/beat.wav", "Songs/VIDEO/VCD/90002.DAT", "Songs/VIDEO/VCD/note.txt"] {
            std::fs::write(root.join(f), b"x").unwrap();
        }
        std::fs::write(root.join("Songs/AUDIO/MP3/Lyrics/9/90001.lyr"), "Title\r\nSinger\r\nC\r\n\r\nab\r\n").unwrap();
        std::fs::write(root.join("Songs/AUDIO/MP3/Cursor/9/90001.CUR"), [48u8, 0, 72, 0, 96, 0]).unwrap();

        let mut db = open(Path::new(":memory:")).unwrap();
        assert_eq!(scan(&mut db, std::slice::from_ref(&root), &AtomicUsize::new(0)).unwrap(), 2);
        let songs = search(&db, "", Mode::All, 10);
        let got: Vec<_> = songs.iter().map(|s| (s.kind.as_str(), s.code.as_str(), s.title.as_str())).collect();
        assert_eq!(got, [("MP3", "90001", "Title"), ("VIDEO", "90002", "90002")]);
        assert_eq!(media_lines(&songs[0])[0].ticks, [48, 72, 96]);
        assert!(media_lines(&songs[1]).is_empty());
        assert!(vocal_track(&songs[0].path).is_some() && vocal_track(&songs[1].path).is_none());
        delete_song(&db, &songs[0], true).unwrap();
        for d in ["Song", "Vocal", "Lyrics", "Cursor"] {
            assert_eq!(std::fs::read_dir(root.join("Songs/AUDIO/MP3").join(d).join("9")).unwrap().count(), 0, "{d}");
        }
        std::fs::remove_dir_all(&root).unwrap();
    }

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
        // delete from the library only, then with its files
        let ncn = search(&db, "00042", Mode::Code, 1).pop().unwrap();
        delete_song(&db, &ncn, false).unwrap();
        assert!(search(&db, "00042", Mode::Code, 1).is_empty() && Path::new(&ncn.path).exists());
        delete_song(&db, &ncn, true).unwrap();
        assert!(!Path::new(&ncn.path).exists() && !root.join("NCN/Lyrics/A/00042.lyr").exists() && !root.join("NCN/Cursor/A/00042.cur").exists());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn extreme_root_from_dbf() {
        let root = std::env::temp_dir().join(format!("uk-xk-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        make_layout(&root);
        for d in ["Songs/MIDI/EMK/7", "Songs/MIDI/NCN/Song/0", "Songs/MIDI/NCN/Lyrics/0", "Songs/MIDI/NCN/Cursor/0"] {
            std::fs::create_dir_all(root.join(d)).unwrap();
        }
        std::fs::write(root.join("Songs/MIDI/EMK/7/77001.EMK"), b"x").unwrap(); // upper-case ext, as in Windows packs
        std::fs::write(root.join("Songs/MIDI/NCN/Song/0/00042.mid"), b"x").unwrap();
        std::fs::write(root.join("SoundFont/Live.SF2"), b"x").unwrap();
        let dbf = dbf::tests::build(
            &[("CODE", 10), ("TYPE", 6), ("SUB_TYPE", 6), ("TITLE", 30), ("KEY", 4), ("ARTIST", 30)],
            &[
                &["77001", "MIDI", "EMK", "ฝนตก", "Am", "ใครสักคน"],
                &["00042", "MIDI", "NCN", "ลมหนาว", "C", "ศิลปิน"],
                &["99999", "MIDI", "EMK", "ไม่มีไฟล์", "C", "-"],
                &["M0001", "MP3", "MP3", "mp3 song", "C", "-"],
            ],
            &[],
        );
        std::fs::write(root.join("Data/SONG.DBF"), dbf).unwrap();

        let mut db = open(Path::new(":memory:")).unwrap();
        assert_eq!(scan(&mut db, &[root.clone()], &AtomicUsize::new(0)).unwrap(), 2);
        let s = search(&db, "ฝน", Mode::All, 5);
        assert_eq!((s[0].kind.as_str(), s[0].key.as_str(), s[0].artist.as_str()), ("EMK", "Am", "ใครสักคน"));
        assert!(s[0].path.ends_with("77001.EMK"));
        assert_eq!(search(&db, "00042", Mode::Code, 5)[0].kind, "NCN");
        assert!(root_soundfont(&root).unwrap().ends_with("Live.SF2"));
        assert_eq!(path_key(Path::new("C:\\X\\Songs/MIDI\\A.MID")), "c:/x/songs/midi/a.mid");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn playlist_roundtrip() {
        let p = std::env::temp_dir().join(format!("uk-pl-{}.ukp", std::process::id()));
        let songs = vec![
            Song { kind: "EMK".into(), code: "1".into(), title: "ก\tข".into(), path: "/a/1.emk".into(), transpose: -2, cut: Some((4, 20)), ..Default::default() },
            Song { kind: "NCN".into(), code: "2".into(), title: "ลม".into(), path: "/a/2.mid".into(), ..Default::default() },
        ];
        save_playlist(&p, &songs).unwrap();
        let back = load_playlist(&p).unwrap();
        assert_eq!(back.len(), 2);
        assert_eq!((back[0].title.as_str(), back[0].transpose, back[0].cut), ("ก ข", -2, Some((4, 20))));
        assert_eq!((back[1].cut, back[1].path.as_str()), (None, "/a/2.mid"));
        std::fs::write(&p, "garbage").unwrap();
        assert!(load_playlist(&p).is_err());
        std::fs::remove_file(&p).unwrap();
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
