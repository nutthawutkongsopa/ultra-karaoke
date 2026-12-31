//! Song library: scan folders into SQLite, search, and load a song for playback.

use crate::engine::EngineCfg;
use crate::{dbf, emk, genre, media, ncn, player, zipfile};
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
    /// For a song in a zip: the path of the zip, `/`, the path inside.
    pub path: String,
    /// Where the files of a song in a zip are in it, see `zip_songs` ("" = a song of its own files, or not known).
    pub at: String,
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
    /// Official karaoke videos, found online by `youtube` (not in the library).
    YouTube,
}

impl Mode {
    pub fn next(self) -> Self {
        match self {
            Mode::All => Mode::Code,
            Mode::Code => Mode::Title,
            Mode::Title => Mode::Artist,
            Mode::Artist => Mode::YouTube,
            Mode::YouTube => Mode::All,
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Mode::All => "ทั้งหมด",
            Mode::Code => "รหัสเพลง",
            Mode::Title => "ชื่อเพลง",
            Mode::Artist => "ศิลปิน",
            Mode::YouTube => "YouTube",
        }
    }
}

/// The folder that other Android apps can put songs in.
pub const HOME_ROOT: &str = "/storage/emulated/0/Karaoke";

pub fn data_dir() -> PathBuf {
    let base = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("XDG_DATA_HOME").map(PathBuf::from))
        .unwrap_or_else(|| PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".local/share"));
    base.join("ultra-karaoke")
}

/// The main folder chosen in the settings: what is installed or saved goes there.
pub fn chosen_home(db: &Connection) -> Option<PathBuf> {
    Some(get_setting(db, "home_dir")).filter(|d| !d.is_empty()).map(PathBuf::from)
}

/// The main folder: the chosen one, else the app's own.
pub fn home(db: &Connection) -> PathBuf {
    chosen_home(db).unwrap_or_else(|| if cfg!(target_os = "android") { HOME_ROOT.into() } else { data_dir() })
}

/// The song folder of a main folder. One with a `SONG.DBF` is read from that, as a whole.
pub fn home_songs(home: &Path) -> PathBuf {
    if has_dbf(home) { home.to_path_buf() } else { home.join("Songs") }
}

/// Whether a scan of `dirs` finds the songs in `dir`.
pub fn covers(dirs: &[String], dir: &Path) -> bool {
    dirs.iter().map(Path::new).any(|d| dir == d || dir.starts_with(d) && !has_dbf(d))
}

pub fn has_files(dir: &Path) -> bool {
    std::fs::read_dir(dir).is_ok_and(|rd| rd.flatten().any(|e| { let p = e.path(); !p.is_dir() || has_files(&p) }))
}

/// Create the eXtreme-style folder tree under `root` (idempotent).
pub fn make_layout(root: &Path) {
    for d in EXTREME_DIRS {
        let _ = std::fs::create_dir_all(root.join(d));
    }
}

/// First SoundFont in `<root>/SoundFont`, as eXtreme keeps it. `root` may also be the `Songs` folder in it.
pub fn root_soundfont(root: &Path) -> Option<PathBuf> {
    let first = |root: &Path| {
        let files = std::fs::read_dir(root.join("SoundFont")).ok()?;
        files.flatten().map(|e| e.path()).filter(|p| ext(p) == "sf2").min()
    };
    first(root).or_else(|| first(root.parent().filter(|_| root.ends_with("Songs"))?))
}

pub fn open(path: &Path) -> rusqlite::Result<Connection> {
    let db = Connection::open(path)?;
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS songs (id INTEGER PRIMARY KEY, kind TEXT, code TEXT, title TEXT,
           artist TEXT, key TEXT, path TEXT UNIQUE);
         CREATE TABLE IF NOT EXISTS settings (k TEXT PRIMARY KEY, v TEXT);
         CREATE TABLE IF NOT EXISTS song_profiles (path TEXT PRIMARY KEY, profile TEXT);
         CREATE TABLE IF NOT EXISTS song_cuts (path TEXT PRIMARY KEY, cut TEXT);
         CREATE TABLE IF NOT EXISTS song_edits (path TEXT PRIMARY KEY, title TEXT, artist TEXT, key TEXT);
         CREATE TABLE IF NOT EXISTS yt_cache (id TEXT PRIMARY KEY, title TEXT, channel TEXT, size INTEGER, used INTEGER);
         CREATE TABLE IF NOT EXISTS added_songs (path TEXT PRIMARY KEY, code TEXT);
         CREATE TABLE IF NOT EXISTS song_genres (path TEXT PRIMARY KEY, genre TEXT);
         CREATE TABLE IF NOT EXISTS artist_genres (artist TEXT PRIMARY KEY, genre TEXT);
         CREATE INDEX IF NOT EXISTS songs_code ON songs (code COLLATE NOCASE);",
    )?;
    // libraries made before songs could be in a zip; an error = the column is there
    let _ = db.execute("ALTER TABLE songs ADD COLUMN at TEXT NOT NULL DEFAULT ''", []);
    let _ = db.execute("ALTER TABLE songs ADD COLUMN genre TEXT NOT NULL DEFAULT ''", []); // see `genre`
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
const LOCAL_KEYS: [&str; 7] = ["genre_rev", "home_dir", "last_update_check", "remote_pin", "scanned_dirs", "settings_rev", "share_password"];

/// The parts of a settings file that can be left out, as shown to the user.
pub const PARTS: [&str; 10] = ["โปรไฟล์มิกเซอร์", "ซาวด์ฟ้อนท์", "เสียง อุปกรณ์ และปลั๊กอิน", "คลังเพลง", "เนื้อร้อง", "หน้าจอ", "จังหวะ", "การค้นหา", "โปรไฟล์และช่วงเมดเลย์ของแต่ละเพลง", "การเล่นและอื่นๆ"];
pub type Parts = [bool; PARTS.len()];
pub const ALL_PARTS: Parts = [true; PARTS.len()];

/// The part a setting belongs to; `engine.x` is a field of the engine's JSON.
fn part_of(key: &str) -> usize {
    match key {
        "engine.profiles" | "engine.profile" | "engine.groups" | "engine.inst" | "engine.icons_seeded" | "engine.icons_set" | "genre_profiles" => 0,
        "soundfont" | "engine.extra_soundfonts" => 1,
        "audio_device" | "midi_in" | "latency_ms" | "vst_plugins" => 2,
        "song_dirs" | "code_template" => 3,
        "bg_path" | "bg_secs" | "on_top" | "second_screen" | "share" | "info_secs" | "vu_hold" | "lang_en" | "synth_separate" | "synth_on_top" | "ui_scale" => 5,
        "search_order" => 7,
        "song_profiles" | "song_cuts" => 8,
        _ if key.starts_with("engine.") || key.starts_with("lock_") => 2,
        _ if key.starts_with("lyric_") => 4,
        _ if key.starts_with("show_") => 5,
        _ if key.starts_with("rhythm") => 6,
        _ if key.starts_with("yt_") => 7,
        _ => 9,
    }
}

/// Leave only `parts` in the contents of a settings file.
fn keep_parts(v: &mut serde_json::Value, parts: &Parts) {
    if let Some(s) = v["settings"].as_object_mut() {
        s.retain(|k, _| k == "engine" || parts[part_of(k)]);
        let engine = s.get_mut("engine").and_then(|e| e.as_object_mut()).map(|e| {
            e.retain(|k, _| parts[part_of(&format!("engine.{k}"))]);
            e.len()
        });
        if engine.unwrap_or(0) == 0 {
            s.remove("engine");
        }
    }
    if let Some(v) = v.as_object_mut() {
        v.retain(|k, _| !matches!(k.as_str(), "song_profiles" | "song_cuts") || parts[part_of(k)]);
    }
}

fn read_settings_file(json: &str) -> Result<serde_json::Value, String> {
    let v: serde_json::Value = serde_json::from_str(json).map_err(|e| e.to_string())?;
    if v["app"] == "ultra-karaoke" { Ok(v) } else { Err("not an Ultra Karaoke settings file".into()) }
}

/// Which parts a settings file has.
pub fn parts_in(json: &str) -> Result<Parts, String> {
    let v = read_settings_file(json)?;
    Ok(std::array::from_fn(|i| {
        let mut one = v.clone();
        keep_parts(&mut one, &std::array::from_fn(|k| k == i));
        ["settings", "song_profiles", "song_cuts"].iter().any(|k| one[*k].as_object().is_some_and(|m| !m.is_empty()))
    }))
}

/// Settings + song→profile links as one JSON file (paths are kept as-is).
pub fn export_settings(db: &Connection, parts: &Parts) -> rusqlite::Result<String> {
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
    let mut out = serde_json::json!({
        "app": "ultra-karaoke",
        "version": 1,
        "settings": settings,
        "song_profiles": pairs("SELECT path, profile FROM song_profiles ORDER BY path")?,
        "song_cuts": pairs("SELECT path, cut FROM song_cuts ORDER BY path")?,
    });
    keep_parts(&mut out, parts);
    Ok(serde_json::to_string_pretty(&out).unwrap_or_default())
}

/// Write an exported file back. Values are stored as text; `Prefs::load` clamps them when read.
/// Song→profile links are merged, links not in the file are kept. Returns the SoundFonts that are not here.
pub fn import_settings(db: &mut Connection, json: &str, parts: &Parts) -> Result<Vec<String>, String> {
    let mut v = read_settings_file(json)?;
    keep_parts(&mut v, parts);
    if let Some(new) = v["settings"]["engine"].as_object_mut() {
        // parts of the engine that the file does not bring stay as they are here
        let part = |k: &str| part_of(&format!("engine.{k}"));
        let brought: Vec<usize> = new.keys().map(|k| part(k)).collect();
        let old: serde_json::Map<_, _> = serde_json::from_str(&get_setting(db, "engine")).unwrap_or_default();
        new.extend(old.into_iter().filter(|(k, _)| !brought.contains(&part(k))));
    }
    let map = |key: &str| v[key].as_object().cloned().unwrap_or_default();
    let engine = |db: &Connection| serde_json::from_str::<EngineCfg>(&get_setting(db, "engine")).map(EngineCfg::sanitize).unwrap_or_default();
    let had: Vec<String> = std::iter::once(get_setting(db, "soundfont")).chain(engine(db).extra_soundfonts).collect();
    let dirs = get_setting(db, "song_dirs");
    let dirs: Vec<PathBuf> = std::iter::once(home(db)).chain(dirs.lines().map(|d| d.trim().into())).map(|d| d.join("SoundFont")).collect();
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
    let mut missing = Vec::new();
    if parts[0] || parts[1] {
        let (mut main, mut cfg) = (get_setting(&tx, "soundfont"), engine(&tx));
        missing = cfg.find_soundfonts(&mut main, &had, &dirs);
        for (k, v) in [("soundfont", main), ("engine", serde_json::to_string(&cfg).unwrap_or_default())] {
            tx.execute("INSERT OR REPLACE INTO settings (k, v) VALUES (?, ?)", [k, &v]).map_err(|e| e.to_string())?;
        }
    }
    tx.commit().map_err(|e| e.to_string())?;
    Ok(missing)
}

/// The library has a song in this folder.
pub fn has_songs_in(db: &Connection, dir: &Path) -> bool {
    let dir = dir.join("").to_string_lossy().into_owned(); // ends with a separator
    db.query_row("SELECT EXISTS (SELECT 1 FROM songs WHERE substr(path, 1, length(?1)) = ?1)", [dir], |r| r.get(0)).unwrap_or(false)
}

pub fn count(db: &Connection) -> usize {
    db.query_row("SELECT COUNT(*) FROM songs", [], |r| r.get::<_, i64>(0)).unwrap_or(0) as usize
}

/// `n` MIDI songs spread over the whole library, the same ones every time.
pub fn sample_midi(db: &Connection, n: usize) -> Vec<Song> {
    let ids = "SELECT id FROM songs WHERE kind NOT IN ('VIDEO', 'MP3') ORDER BY id";
    let Ok(ids) = db.prepare(ids).and_then(|mut st| st.query_map([], |r| r.get::<_, i64>(0))?.collect::<Result<Vec<_>, _>>()) else { return Vec::new() };
    let n = n.min(ids.len());
    (0..n)
        .filter_map(|i| {
            let id = ids[(i * 2 + 1) * ids.len() / (n * 2)];
            db.query_row("SELECT kind, path, at FROM songs WHERE id = ?", [id], |r| Ok(Song { kind: r.get(0)?, path: r.get(1)?, at: r.get(2)?, ..Default::default() })).ok()
        })
        .collect()
}

/// Song types that can be ranked in search results. "MIDI" is every kind that is not a media file.
pub const TYPES: [&str; 3] = ["VIDEO", "MP3", "MIDI"];

/// `All`: code prefix or title/artist substring. Empty query browses everything (by code).
pub fn search(db: &Connection, q: &str, mode: Mode, limit: usize) -> Vec<Song> {
    search_ranked(db, q, mode, limit, &[], "")
}

/// `search` with these `TYPES` first, in this order; the others follow. Within a type: by code.
/// Songs whose code was typed stay above the rest, the exact code on top.
/// `genre`: only songs of that one (`genre::GENRES`), "" = all.
pub fn search_ranked(db: &Connection, q: &str, mode: Mode, limit: usize, order: &[&str], genre: &str) -> Vec<Song> {
    let q = q.trim();
    let like = format!("%{}%", q.replace(['%', '_'], ""));
    let prefix = format!("{}%", q.replace(['%', '_'], ""));
    let filter = match mode {
        Mode::All => "code LIKE ?1 OR title LIKE ?2 OR artist LIKE ?2",
        Mode::Code => "code LIKE ?1 AND ?2 = ?2",
        Mode::Title => "title LIKE ?2 AND ?1 = ?1",
        Mode::Artist => "artist LIKE ?2 AND ?1 = ?1",
        Mode::YouTube => return Vec::new(),
    };
    let rank: String = order.iter().enumerate().map(|(i, k)| match *k {
        "VIDEO" => format!("WHEN kind = 'VIDEO' THEN {i} "),
        "MP3" => format!("WHEN kind = 'MP3' THEN {i} "),
        _ => format!("WHEN kind NOT IN ('VIDEO', 'MP3') THEN {i} "),
    }).collect();
    let rank = if rank.is_empty() { rank } else { format!("CASE {rank}ELSE {} END, ", order.len()) };
    let sql = format!(
        "SELECT kind, code, title, artist, key, path, at FROM songs WHERE ({filter}) AND (?5 = '' OR genre = ?5)
         ORDER BY code LIKE ?1 DESC, code = ?4 COLLATE NOCASE DESC, {rank}code, title LIMIT ?3"
    );
    let mut st = db.prepare_cached(&sql).unwrap();
    st.query_map(params![prefix, like, limit as i64, q, genre], |r| {
        Ok(Song {
            kind: r.get(0)?,
            code: r.get(1)?,
            title: r.get(2)?,
            artist: r.get(3)?,
            key: r.get(4)?,
            path: r.get(5)?,
            at: r.get(6)?,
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

pub fn ext(p: &Path) -> String {
    p.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default()
}

fn stem(p: &Path) -> String {
    p.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
}

/// NCN layout: `<root>/Song/**/X.mid` pairs with `<root>/Lyrics/**/X.lyr` and `<root>/Cursor/**/X.cur`;
/// the three may also lie in one folder.
fn ncn_file(mid: &Path, folder: &str, exts: &[&str]) -> Option<PathBuf> {
    ncn_sibling(mid, folder, exts).or_else(|| exts.iter().map(|e| mid.with_extension(e)).find(|c| c.is_file()))
}

fn ncn_sibling(mid: &Path, folder: &str, exts: &[&str]) -> Option<PathBuf> {
    let parts: Vec<_> = mid.components().collect();
    let i = parts.iter().rposition(|c| c.as_os_str().eq_ignore_ascii_case("song"))?;
    let mut p: PathBuf = parts[..i].iter().collect();
    p.push(folder);
    p.extend(&parts[i + 1..parts.len() - 1]);
    exts.iter().map(|e| p.join(format!("{}.{e}", stem(mid)))).find(|c| c.exists())
}

fn lyr_path(mid: &Path) -> Option<PathBuf> {
    ncn_file(mid, "Lyrics", &["lyr", "LYR", "Lyr"])
}

fn cur_path(mid: &Path) -> Option<PathBuf> {
    ncn_file(mid, "Cursor", &["cur", "CUR", "Cur"])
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
pub fn media_kind(p: &Path) -> Option<&'static str> {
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
    matches!(song.kind.as_str(), "MP3" | "VIDEO" | "YOUTUBE")
}

/// A song with its `.lyr` and `.cur` is named by the `.lyr`; without the full set the file's tags
/// come first. A title in neither: the file name.
fn media_song(p: &Path, kind: &str) -> Song {
    let l = lyric_file(p, "Lyrics", "lyr").and_then(|f| std::fs::read(f).ok()).map(|b| ncn::parse_lyr(&b));
    let (mut title, mut artist, key) = l.map_or_else(Default::default, |l| (l.title, l.artist, l.key));
    let full = lyric_file(p, "Cursor", "cur").is_some();
    if title.is_empty() || !full {
        let (tag_title, tag_artist) = media::tags(p);
        for (name, tag) in [(&mut title, tag_title), (&mut artist, tag_artist)] {
            if !tag.is_empty() && (name.is_empty() || !full) {
                *name = tag;
            }
        }
    }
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
                ..Default::default()
            })
        }
        "mid" | "midi" if cur_path(p).is_some() && lyr_path(p).is_some() => {
            // half-extracted collections leave 0-byte / broken .mid files behind
            player::parse_midi(&std::fs::read(p).ok()?).ok()?;
            let l = ncn::parse_lyr(&std::fs::read(lyr_path(p)?).ok()?);
            Some(Song { kind: "NCN".into(), code: stem(p), title: if l.title.is_empty() { stem(p) } else { l.title }, artist: l.artist, key: l.key, path, ..Default::default() })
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
            ..Default::default()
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
    for (_, zip) in by_lower.iter().filter(|(k, _)| k.ends_with(".zip")) {
        out.extend(zip_songs(zip, progress));
    }
    Some(out)
}

/// The names a companion (`.lyr`, `.cur`) of the MIDI file `mid` may have, both in lower case. As `ncn_file`.
fn zip_companion(mid: &str, folder: &str, e: &str) -> [String; 2] {
    let stem = mid.rsplit_once('.').map_or(mid, |s| s.0);
    let mut parts: Vec<&str> = stem.split('/').collect();
    if let Some(i) = parts[..parts.len() - 1].iter().rposition(|p| *p == "song") {
        parts[i] = folder;
    }
    [format!("{}.{e}", parts.join("/")), format!("{stem}.{e}")]
}

/// The files of a song in a zip as text, for `Song::at`: offset and packed size of the song, then for NCN of its `.lyr` and `.cur`.
fn zip_at(files: &[&zipfile::Entry]) -> String {
    files.iter().map(|e| format!("{} {}", e.at, e.packed)).collect::<Vec<_>>().join(" ")
}

/// Files of a zip that MIDI songs are made of. Mac zips have a shadow of every file in `__MACOSX`.
fn zip_wanted(name: &str) -> bool {
    matches!(ext(Path::new(name)).as_str(), "emk" | "mid" | "midi" | "kar" | "lyr" | "cur") && !name.starts_with("__MACOSX/")
}

/// Each song file in the zip with the files it needs: the song, and for NCN its `.lyr` and `.cur`.
fn zip_files(entries: &[zipfile::Entry]) -> Vec<(&'static str, Vec<&zipfile::Entry>)> {
    let is = |e: &zipfile::Entry, exts: &[&str]| exts.contains(&ext(Path::new(&e.name)).as_str());
    let with: HashMap<String, &zipfile::Entry> = entries.iter().filter(|e| is(e, &["lyr", "cur"])).map(|e| (e.name.to_lowercase(), e)).collect();
    let songs = entries.iter().filter(|e| !is(e, &["lyr", "cur"]));
    songs.map(|e| {
        if is(e, &["emk"]) {
            return ("EMK", vec![e]);
        }
        let name = e.name.to_lowercase();
        let find = |folder, x| zip_companion(&name, folder, x).iter().find_map(|n| with.get(n).copied());
        match (is(e, &["mid", "midi"]), find("lyrics", "lyr"), find("cursor", "cur")) {
            (true, Some(lyr), Some(cur)) => ("NCN", vec![e, lyr, cur]),
            _ => ("KAR", vec![e]),
        }
    }).collect()
}

/// The MIDI songs (EMK, NCN, KAR) in a zip, which stays packed. As in a folder, broken files are left out.
fn zip_songs(zip: &Path, progress: &AtomicUsize) -> Vec<Song> {
    let Ok(mut f) = zipfile::open(zip) else { return Vec::new() };
    let Ok(entries) = zipfile::entries(&mut f, zip_wanted) else { return Vec::new() };
    let mut files = zip_files(&entries);
    // the file that names the song; read in the order they lie in the zip
    let named_by = |files: &[&zipfile::Entry]| if files.len() == 3 { files[1].at } else { files[0].at };
    files.sort_by_key(|(_, files)| named_by(files));
    let mut out = Vec::new();
    for (kind, files) in files {
        progress.fetch_add(1, Ordering::Relaxed);
        // packs made from a half-extracted collection have 0-byte .mid files
        if files[0].size < 14 {
            continue;
        }
        let mut read = |e: &zipfile::Entry| zipfile::read(&mut f, e.at, e.packed).ok().map(|f| f.1);
        let stem = stem(Path::new(&files[0].name));
        let or_stem = |s: &str| if s.is_empty() { stem.clone() } else { s.to_string() };
        let song = match kind {
            "EMK" => read(files[0]).and_then(|b| emk::decode_info(&b).ok()).map(|e| Song {
                code: or_stem(e.info("CODE")),
                title: e.info("TITLE").into(),
                artist: e.info("ARTIST").into(),
                key: e.info("KEY").into(),
                ..Default::default()
            }),
            "NCN" => read(files[1]).map(|b| ncn::parse_lyr(&b)).map(|l| Song { code: stem.clone(), title: or_stem(&l.title), artist: l.artist, key: l.key, ..Default::default() }),
            _ => read(files[0]).and_then(|b| player::parse_midi(&b).ok()).filter(|m| !m.syllables.is_empty()).map(|_| Song { code: stem.clone(), title: stem.clone(), ..Default::default() }),
        };
        out.extend(song.map(|s| Song { kind: kind.into(), path: format!("{}/{}", zip.display(), files[0].name), at: zip_at(&files), ..s }));
    }
    out
}

/// The zip a song's path leads into, and the path inside.
fn in_zip(path: &str) -> Option<(&Path, &str)> {
    let zip = Path::new(path).ancestors().skip(1).find(|a| ext(a) == "zip" && a.is_file())?;
    Some((zip, path.get(zip.as_os_str().len() + 1..)?))
}

/// The files of a song in a zip: the song, and for NCN its `.lyr` and `.cur`.
fn read_zip(song: &Song, zip: &Path, name: &str) -> Result<Vec<Vec<u8>>, String> {
    let fail = |e: std::io::Error| format!("{}: {e}", song.path);
    let mut f = zipfile::open(zip).map_err(fail)?;
    let low = name.to_lowercase();
    let (lyr, cur) = (zip_companion(&low, "lyrics", "lyr"), zip_companion(&low, "cursor", "cur"));

    let at: Vec<u64> = song.at.split(' ').filter_map(|n| n.parse().ok()).collect();
    let got: Vec<_> = at.as_chunks::<2>().0.iter().filter_map(|&[at, packed]| zipfile::read(&mut f, at, packed).ok()).collect();
    let as_scanned = match got.as_slice() {
        [s] => song.kind != "NCN" && s.0 == name,
        [s, l, c] => s.0 == name && lyr.contains(&l.0.to_lowercase()) && cur.contains(&c.0.to_lowercase()),
        _ => false,
    };
    if as_scanned {
        return Ok(got.into_iter().map(|f| f.1).collect());
    }
    // the zip was replaced since the scan, or the song is not from the library: look through the whole directory
    let entries = zipfile::entries(&mut f, |n| n == name || [&lyr, &cur].iter().any(|c| c.contains(&n.to_lowercase()))).map_err(fail)?;
    let files = zip_files(&entries).into_iter().map(|f| f.1).find(|f| f[0].name == name).ok_or_else(|| format!("{}: not in the zip any more", song.path))?;
    files.iter().map(|e| zipfile::read(&mut f, e.at, e.packed).map(|f| f.1).map_err(fail)).collect()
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
            if ext(f) == "zip" {
                songs.extend(zip_songs(f, progress));
                continue;
            }
            songs.extend(song_of(f));
            progress.fetch_add(1, Ordering::Relaxed);
        }
    }
    // songs added one by one, wherever they are
    let added: Vec<String> = db.prepare("SELECT path FROM added_songs")?.query_map([], |r| r.get(0))?.collect::<Result<_, _>>()?;
    let known: std::collections::HashSet<&str> = songs.iter().map(|s| s.path.as_str()).collect();
    let more: Vec<Song> = added.iter().filter(|p| !known.contains(p.as_str())).filter_map(|p| song_of(Path::new(p))).collect();
    songs.extend(more);
    let tx = db.transaction()?;
    tx.execute("DELETE FROM songs", [])?;
    let mut n = 0;
    {
        let mut ins = tx.prepare(
            "INSERT OR IGNORE INTO songs (kind, code, title, artist, key, path, at) VALUES (?, ?, ?, ?, ?, ?, ?)",
        )?;
        for s in &songs {
            n += ins.execute(params![s.kind, s.code, s.title, s.artist, s.key, s.path, s.at])?;
        }
    }
    // details fixed by hand win over what the files say
    tx.execute(
        "UPDATE songs SET title = e.title, artist = e.artist, key = e.key FROM song_edits e WHERE songs.path = e.path",
        [],
    )?;
    // so do codes chosen when adding
    tx.execute("UPDATE songs SET code = a.code FROM added_songs a WHERE songs.path = a.path", [])?;
    genre::assign(&tx)?;
    tx.commit()?;
    Ok(n)
}

/// A song code becomes a file name: no separators or characters Windows refuses.
pub fn valid_code(code: &str) -> bool {
    !code.is_empty() && !code.starts_with('.') && code.trim() == code && !code.chars().any(|c| c.is_control() || "/\\:*?\"<>|".contains(c))
}

#[derive(Debug, PartialEq)]
pub enum CodeProblem {
    Invalid,
    /// By the song of this title.
    Used(String),
    /// By a file in the folder that is not in the library.
    FileExists,
}

/// Where the files of an added song are kept: as they are, or copied / moved into a library folder.
#[derive(Clone)]
pub enum Place {
    Keep,
    Copy(PathBuf),
    Move(PathBuf),
}

/// Why a song cannot be added under its `code`.
pub fn code_problem(db: &Connection, song: &Song, place: &Place) -> Option<CodeProblem> {
    if !valid_code(&song.code) {
        return Some(CodeProblem::Invalid);
    }
    let dest = match place {
        Place::Keep => None,
        Place::Copy(root) | Place::Move(root) => layout_path(song, root, "Song", &ext(Path::new(&song.path))),
    };
    // a copy stands beside the song it was made from, if that one is in the library too
    let own = if matches!(place, Place::Copy(_)) && dest.is_some() { "" } else { &song.path };
    let used = db.query_row("SELECT title FROM songs WHERE code = ?1 COLLATE NOCASE AND path <> ?2 LIMIT 1", [&song.code, own], |r| r.get(0));
    if let Ok(title) = used {
        return Some(CodeProblem::Used(title));
    }
    dest.filter(|dest| taken(song, dest)).map(|_| CodeProblem::FileExists)
}

/// A code template such as `YT######`: the text before the number, its digits, the text after.
/// `None` unless it has exactly one run of up to 9 `#` and gives usable codes.
fn code_template(template: &str) -> Option<(&str, usize, &str)> {
    let template = template.trim();
    let (a, b) = (template.find('#')?, template.rfind('#')? + 1);
    let one_run = template[a..b].bytes().all(|c| c == b'#') && b - a <= 9;
    (one_run && valid_code(&template.replace('#', "0"))).then_some((&template[..a], b - a, &template[b..]))
}

/// Give `songs` the first free codes of a template, counting from 1. `avoid`: codes (in lower case) taken by songs not in the library yet.
/// False if the template cannot be used: the songs are left as they were.
pub fn fill_codes<'a>(db: &Connection, template: &str, songs: impl Iterator<Item = &'a mut Song>, place: &Place, avoid: &std::collections::HashSet<String>) -> bool {
    let Some((pre, digits, post)) = code_template(template) else { return false };
    let (low_pre, low_post) = (pre.to_lowercase(), post.to_lowercase());
    let number = |code: &str| -> Option<u64> {
        let code = code.to_lowercase();
        let n = code.strip_prefix(&low_pre)?.strip_suffix(&low_post)?;
        n.parse().ok().filter(|_| n.len() == digits && n.bytes().all(|c| c.is_ascii_digit()))
    };
    let like = format!("{pre}{}{post}", "_".repeat(digits));
    let used: std::collections::HashSet<u64> = db
        .prepare_cached("SELECT code FROM songs WHERE code LIKE ?")
        .and_then(|mut st| st.query_map([like], |r| r.get::<_, String>(0))?.collect::<Result<Vec<_>, _>>())
        .unwrap_or_default()
        .iter().chain(avoid).filter_map(|c| number(c)).collect();
    let mut n = 1;
    for song in songs {
        loop {
            // past the last number the code grows a digit
            song.code = format!("{pre}{n:0digits$}{post}");
            let free = !used.contains(&n) && !avoid.contains(&song.code.to_lowercase()) && code_problem(db, song, place).is_none();
            n += 1;
            if free {
                break;
            }
        }
    }
    true
}

/// Where a file of the song goes in the eXtreme layout under `root`; `None` if the song is there already.
fn layout_path(song: &Song, root: &Path, folder: &str, e: &str) -> Option<PathBuf> {
    if let (Ok(f), Ok(r)) = (Path::new(&song.path).canonicalize(), root.canonicalize())
        && f.starts_with(r)
    {
        return None;
    }
    Some(layout_in(song, folder, e).iter().fold(root.to_path_buf(), |dir, part| dir.join(part)))
}

/// The folders and the name a file of the song has in the eXtreme layout. A path of them is joined one by
/// one: on Windows a scan finds the file with `\\` only, and paths are compared as text.
pub fn layout_in(song: &Song, folder: &str, e: &str) -> Vec<String> {
    let parts: &[&str] = match song.kind.as_str() {
        "MP3" => &["Songs", "AUDIO", "MP3", folder],
        "VIDEO" => &["Songs", "VIDEO", folder],
        "EMK" => &["Songs", "MIDI", "EMK"],
        _ => &["Songs", "MIDI", "NCN", folder],
    };
    let first = song.code.chars().take(1).collect::<String>();
    parts.iter().map(|p| p.to_string()).chain([first, format!("{}.{e}", song.code)]).collect()
}

/// True if there is a song at `dest`, or lyrics or vocals of its name, which would attach themselves to a new one.
pub fn taken(song: &Song, dest: &Path) -> bool {
    dest.exists() || lyr_path(dest).is_some() || cur_path(dest).is_some() || (is_media(song) && vocal_track(&dest.to_string_lossy()).is_some())
}

/// The lyrics, cursor and vocal files of a song, each with its folder in the layout.
pub fn companions(song: &Song) -> Vec<(&'static str, PathBuf)> {
    let p = Path::new(&song.path);
    let (lyr, cur, vocal) = match song.kind.as_str() {
        "NCN" => (lyr_path(p), cur_path(p), None),
        _ if is_media(song) => (lyric_file(p, "Lyrics", "lyr"), lyric_file(p, "Cursor", "cur"), vocal_track(&song.path)),
        _ => (None, None, None),
    };
    [("Lyrics", lyr), ("Cursor", cur), ("Vocal", vocal)].into_iter().filter_map(|(folder, f)| Some((folder, f?))).collect()
}

/// Bring a song and the files that go with it into the eXtreme layout under `root`, named by its code,
/// and return where it went (the file itself if it is under `root` already). Never overwrites:
/// `None` = the name is taken. With `link` (the originals go next) no data is copied on the same disk.
fn copy_into(song: &Song, root: &Path, link: bool) -> Result<Option<PathBuf>, String> {
    let from = Path::new(&song.path);
    let Some(dest) = layout_path(song, root, "Song", &ext(from)) else { return Ok(Some(from.to_path_buf())) };
    if taken(song, &dest) {
        return Ok(None);
    }
    // the song last, under another name until it is whole
    let part = dest.with_extension("part");
    // left by a move cut short, it may be a link to the original: writing into it would empty that
    if part.exists() {
        std::fs::remove_file(&part).map_err(|e| format!("{}: {e}", part.display()))?;
    }
    let mut files: Vec<_> = companions(song).into_iter().map(|(folder, f)| (layout_path(song, root, folder, &ext(&f)).expect("not under the root"), f)).collect();
    files.push((part.clone(), from.to_path_buf()));
    let bring = |from: &Path, to: &Path| {
        std::fs::create_dir_all(to.parent().expect("has a folder"))?;
        if link && !from.is_symlink() && std::fs::hard_link(from, to).is_ok() {
            return Ok(());
        }
        std::fs::copy(from, to)?;
        // on the disk for sure before the original is deleted
        if link { std::fs::File::options().append(true).open(to)?.sync_all() } else { Ok(()) }
    };
    let result = files.iter().try_for_each(|(to, from)| bring(from, to).map_err(|e| format!("{}: {e}", to.display())));
    if let Err(e) = result.and_then(|()| std::fs::rename(&part, &dest).map_err(|e| format!("{}: {e}", dest.display()))) {
        for (f, _) in files {
            let _ = std::fs::remove_file(f);
        }
        return Err(e);
    }
    Ok(Some(dest))
}

/// Delete the files of a song that was moved away. Lyrics that another song of the same name beside
/// it still uses stay.
fn remove_originals(song: &Song) -> std::io::Result<()> {
    let p = Path::new(&song.path);
    let with = companions(song);
    std::fs::remove_file(p)?;
    if with.is_empty() {
        return Ok(());
    }
    let name = stem(p).to_lowercase();
    let same = |f: &Path| stem(f).to_lowercase() == name && (media_kind(f).is_some() || matches!(ext(f).as_str(), "mid" | "midi" | "kar"));
    if std::fs::read_dir(p.parent().unwrap_or(Path::new(".")))?.flatten().any(|e| same(&e.path())) {
        return Ok(());
    }
    with.into_iter().try_for_each(|(_, f)| std::fs::remove_file(f))
}

/// Add a song (from `song_of`, its code maybe changed) to the library, its files put in `place`;
/// kept across rescans. `None`: the name is taken there.
pub fn add_song(db: &Connection, song: &Song, place: &Place) -> Result<Option<Song>, String> {
    let mut s = song.clone();
    if let Place::Copy(root) | Place::Move(root) = place {
        let Some(dest) = copy_into(song, root, matches!(place, Place::Move(_)))? else { return Ok(None) };
        s.path = dest.to_string_lossy().into_owned();
    }
    let moved = matches!(place, Place::Move(_)) && s.path != song.path;
    let fail = |e: rusqlite::Error| e.to_string();
    if moved {
        // a library song takes what was set for it along
        for table in ["song_edits", "song_cuts", "song_profiles", "song_genres"] {
            db.execute(&format!("UPDATE OR REPLACE {table} SET path = ?2 WHERE path = ?1"), [&song.path, &s.path]).map_err(fail)?;
        }
        for table in ["songs", "added_songs"] {
            db.execute(&format!("DELETE FROM {table} WHERE path = ?"), [&song.path]).map_err(fail)?;
        }
    }
    db.execute("INSERT OR REPLACE INTO added_songs (path, code) VALUES (?, ?)", [&s.path, &s.code]).map_err(fail)?;
    db.execute(
        "INSERT INTO songs (kind, code, title, artist, key, path) VALUES (?, ?, ?, ?, ?, ?)
         ON CONFLICT (path) DO UPDATE SET kind = excluded.kind, code = excluded.code, title = excluded.title, artist = excluded.artist, key = excluded.key",
        [&s.kind, &s.code, &s.title, &s.artist, &s.key, &s.path],
    )
    .map_err(fail)?;
    // a title that was only the file name is lost with that name
    if s.title == stem(Path::new(&song.path)) && s.title != stem(Path::new(&s.path)) {
        db.execute("INSERT OR IGNORE INTO song_edits (path, title, artist, key) VALUES (?, ?, ?, ?)", [&s.path, &s.title, &s.artist, &s.key]).map_err(fail)?;
    }
    // as in a scan, details fixed by hand win
    if let Ok(e) = db.query_row("SELECT title, artist, key FROM song_edits WHERE path = ?", [&s.path], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))) {
        (s.title, s.artist, s.key) = e;
        edit_song(db, &s.path, &s.title, &s.artist, &s.key).map_err(fail)?;
    }
    genre::assign_one(db, &s.path).map_err(fail)?;
    if moved {
        remove_originals(song).map_err(|e| format!("added, but the original could not be deleted: {e}"))?;
    }
    Ok(Some(s))
}

/// Change a song's title, artist and key; kept across rescans. The song's files are not touched (see `tags`).
pub fn edit_song(db: &Connection, path: &str, title: &str, artist: &str, key: &str) -> rusqlite::Result<()> {
    db.execute("INSERT OR REPLACE INTO song_edits (path, title, artist, key) VALUES (?, ?, ?, ?)", [path, title, artist, key])?;
    db.execute("UPDATE songs SET title = ?2, artist = ?3, key = ?4 WHERE path = ?1", [path, title, artist, key])?;
    match genre::assign_one(db, path) {
        Err(rusqlite::Error::QueryReturnedNoRows) => Ok(()), // not in the library
        r => r,
    }
}

/// Remove a song from the library; with `files`, also delete it from disk (NCN: .mid/.lyr/.cur).
/// A song in a zip has no files of its own to delete.
pub fn delete_song(db: &Connection, song: &Song, files: bool) -> Result<(), String> {
    if files && in_zip(&song.path).is_some() {
        return Err(format!("{}: in a zip", song.path));
    }
    db.execute("DELETE FROM songs WHERE path = ?", [&song.path]).map_err(|e| e.to_string())?;
    db.execute("DELETE FROM added_songs WHERE path = ?", [&song.path]).map_err(|e| e.to_string())?;
    if !files {
        return Ok(());
    }
    db.execute("DELETE FROM song_edits WHERE path = ?", [&song.path]).map_err(|e| e.to_string())?;
    db.execute("DELETE FROM song_genres WHERE path = ?", [&song.path]).map_err(|e| e.to_string())?;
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
                ..Default::default()
            })
        })
        .collect())
}

/// The files a MIDI song is made of: the song, and for NCN its `.lyr` and `.cur`.
pub fn song_files(song: &Song) -> Result<Vec<Vec<u8>>, String> {
    if let Some((zip, name)) = in_zip(&song.path) {
        return read_zip(song, zip, name);
    }
    let p = Path::new(&song.path);
    let mut files = vec![p.to_path_buf()];
    if song.kind == "NCN" {
        files.push(lyr_path(p).ok_or("missing .lyr")?);
        files.push(cur_path(p).ok_or("missing .cur")?);
    }
    files.iter().map(|p| std::fs::read(p).map_err(|e| format!("{}: {e}", p.display()))).collect()
}

/// Songs of a playlist as the library has them now in their zip, so that each loads without a search through it.
pub fn locate(db: &Connection, songs: &mut [Song]) {
    for s in songs {
        s.at = db.query_row("SELECT at FROM songs WHERE path = ?", [&s.path], |r| r.get(0)).unwrap_or_default();
    }
}

pub fn load(song: &Song) -> Result<Loaded, String> {
    if is_media(song) {
        return Err("not a MIDI song".into());
    }
    let files = song_files(song)?;
    match (song.kind.as_str(), files.as_slice()) {
        ("EMK", [emk]) => {
            let e = emk::decode(emk)?;
            let t = e.info("TYPE");
            if !t.is_empty() && t != "MIDI" {
                return Err(format!("EMK type {t} not supported yet (MIDI only)"));
            }
            let midi = player::parse_midi(&e.midi)?;
            let lines = ncn::time_lines(&ncn::parse_lyr(&e.lyric).lines, &ncn::parse_cur(&e.cursor, midi.ppq));
            let vocal_ch = e.info("VOCAL_CHANNEL").parse::<u8>().ok().filter(|c| (1..=16).contains(c)).map_or(8, |c| c - 1);
            Ok(Loaded { midi, lines, vocal_ch })
        }
        ("NCN", [mid, lyr, cur]) => {
            let midi = player::parse_midi(mid)?;
            let cur = ncn::parse_cur(cur, midi.ppq);
            Ok(Loaded { lines: ncn::time_lines(&ncn::parse_lyr(lyr).lines, &cur), midi, vocal_ch: 8 })
        }
        ("NCN", _) => Err("missing .lyr or .cur".into()),
        _ => {
            let midi = player::parse_midi(&files[0])?;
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
        let json = export_settings(&db, &ALL_PARTS).unwrap();
        assert!(!json.contains("scanned_dirs"));
        let mut other = open(Path::new(":memory:")).unwrap();
        set_song_profile(&other, "/b.emk", "สากล");
        import_settings(&mut other, &json, &ALL_PARTS).unwrap();
        assert_eq!(get_setting(&other, "lyric_lines"), "1");
        assert_eq!((song_cut(&other, "/a.emk"), song_cut(&other, "/b.emk")), (Some((8, 24)), None));
        set_song_cut(&other, "/a.emk", None).unwrap();
        assert_eq!(song_cut(&other, "/a.emk"), None);
        assert_eq!((song_profile(&other, "/a.emk").as_str(), song_profile(&other, "/b.emk").as_str()), ("ลูกทุ่ง", "สากล"));
        assert!(import_settings(&mut other, "{\"settings\":{}}", &ALL_PARTS).is_err());
        assert!(import_settings(&mut other, "not json", &ALL_PARTS).is_err());
    }

    #[test]
    fn settings_in_parts() {
        use crate::prefs::Prefs;
        let only = |i: usize| -> Parts { std::array::from_fn(|k| k == i) };
        let mut db = open(Path::new(":memory:")).unwrap();
        let mut from = Prefs { lyric_lines: 1, ..Default::default() };
        from.engine.add_profile("ลูกทุ่ง".into());
        from.engine.groups[3].strip.gain = 0.5;
        from.engine.buses[0].gain = 0.25;
        from.save(&db);
        set_song_profile(&db, "/a.emk", "ลูกทุ่ง");
        let all = export_settings(&db, &ALL_PARTS).unwrap();
        assert_eq!(parts_in(&all).unwrap(), std::array::from_fn(|i| i != 3)); // no song folders set
        let profiles = export_settings(&db, &only(0)).unwrap();
        assert_eq!(parts_in(&profiles).unwrap(), only(0));

        // the profiles alone, from a file of their own or out of a full one
        for json in [&profiles, &all] {
            let mut other = open(Path::new(":memory:")).unwrap();
            let mut mine = Prefs::default();
            mine.engine.buses[0].gain = 0.75;
            mine.engine.extra_soundfonts = vec!["/mine.sf2".into()];
            mine.save(&other);
            import_settings(&mut other, json, &only(0)).unwrap();
            let got = Prefs::load(&other);
            assert_eq!((got.engine.profiles.clone(), got.engine.profile, &got.engine.groups), (from.engine.profiles.clone(), 1, &from.engine.groups));
            assert_eq!((got.engine.buses[0].gain, got.engine.extra_soundfonts.len(), got.lyric_lines), (0.75, 1, 2));
            assert_eq!(song_profile(&other, "/a.emk"), "");
        }
        // nothing chosen changes nothing
        let before = export_settings(&db, &ALL_PARTS).unwrap();
        import_settings(&mut db, &profiles, &only(4)).unwrap();
        assert_eq!(export_settings(&db, &ALL_PARTS).unwrap(), before);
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
    fn add_songs() {
        let root = std::env::temp_dir().join(format!("uk-add-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        const SMF: &[u8] = b"MThd\0\0\0\x06\0\0\0\x01\0\x60MTrk\0\0\0\x04\0\xff\x2f\0";
        let lyr = encoding_rs::WINDOWS_874.encode("จากเนื้อ\r\nนักร้อง\r\nC\r\n\r\nกา\r\n").0;
        for (f, data) in [("n.mid", SMF), ("n.lyr", &lyr), ("n.cur", &[0u8; 6]), ("bare.mid", SMF), ("full.mp3", b"x"), ("full.lyr", &lyr), ("full.cur", &[0u8; 6]), ("part.mp3", b"x")] {
            std::fs::write(root.join(f), data).unwrap();
        }
        let mut db = open(Path::new(":memory:")).unwrap();
        let add = |f: &str| song_of(&root.join(f)).map(|s| add_song(&db, &s, &Place::Keep).unwrap().unwrap()).map(|s| (s.kind, s.title, s.artist, s.key));
        let named = |kind: &str| Some((kind.to_string(), "จากเนื้อ".to_string(), "นักร้อง".to_string(), "C".to_string()));
        assert_eq!((add("n.mid"), add("full.mp3"), add("bare.mid")), (named("NCN"), named("MP3"), None));
        assert_eq!(add("part.mp3").unwrap().1, "part"); // no tags either
        add("n.mid"); // twice is once
        // the lyrics of the three files in one folder play
        assert_eq!(load(&search(&db, "n", Mode::Code, 1)[0]).unwrap().lines[0].text, "กา");
        // tags name a song without the full set, even over a lone .lyr
        let tagged = root.join("tag.mp3");
        let made = std::process::Command::new("ffmpeg")
            .args(["-v", "error", "-y", "-f", "lavfi", "-i", "sine=d=1", "-metadata", "title=จากแท็ก"])
            .arg(&tagged)
            .status()
            .is_ok_and(|s| s.success());
        if made && !media::tags(&tagged).0.is_empty() {
            std::fs::write(root.join("tag.lyr"), &lyr).unwrap();
            assert_eq!(song_of(&tagged).map(|s| (s.title, s.artist)), Some(("จากแท็ก".into(), "นักร้อง".into())));
            std::fs::write(root.join("tag.cur"), [0u8; 6]).unwrap();
            assert_eq!(song_of(&tagged).unwrap().title, "จากเนื้อ");
        }

        // a chosen code is kept, and so is a title that was the file name
        let mut coded = song_of(&root.join("part.mp3")).unwrap();
        coded.code = "777".into();
        add_song(&db, &coded, &Place::Keep).unwrap();
        std::fs::create_dir_all(root.join("lib")).unwrap();
        std::fs::write(root.join("ชื่อไฟล์.mp3"), b"x").unwrap();
        let mut moved = song_of(&root.join("ชื่อไฟล์.mp3")).unwrap();
        moved.code = "778".into();
        let moved = add_song(&db, &moved, &Place::Copy(root.join("lib"))).unwrap().unwrap();
        scan(&mut db, &[], &AtomicUsize::new(0)).unwrap();
        assert_eq!(search(&db, "77", Mode::Code, 9).iter().map(|s| s.title.as_str()).collect::<Vec<_>>(), ["part", "ชื่อไฟล์"]);
        delete_song(&db, &moved, false).unwrap();
        coded.code = "part".into();
        add_song(&db, &coded, &Place::Keep).unwrap();

        // a rescan keeps them, a delete does not bring them back
        edit_song(&db, &root.join("part.mp3").to_string_lossy(), "แก้แล้ว", "", "").unwrap();
        assert_eq!(scan(&mut db, &[], &AtomicUsize::new(0)).unwrap(), 3);
        assert_eq!(search(&db, "part", Mode::Code, 1)[0].title, "แก้แล้ว");
        delete_song(&db, &search(&db, "full", Mode::Code, 1)[0], false).unwrap();
        assert_eq!(scan(&mut db, &[], &AtomicUsize::new(0)).unwrap(), 2);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn copy_songs() {
        let base = std::env::temp_dir().join(format!("uk-copy-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let (from, root) = (base.join("in"), base.join("lib"));
        for d in [from.join("Song"), from.join("Vocal"), root.clone()] {
            std::fs::create_dir_all(d).unwrap();
        }
        const SMF: &[u8] = b"MThd\0\0\0\x06\0\0\0\x01\0\x60MTrk\0\0\0\x04\0\xff\x2f\0";
        let lyr: &[u8] = b"Title\r\nSinger\r\nC\r\n\r\nab\r\n";
        for (f, data) in [("n.MID", SMF), ("n.lyr", lyr), ("n.cur", &[0u8; 6]), ("Song/m.mp3", b"song"), ("Song/m.lyr", lyr), ("Song/m.cur", &[0u8; 6]), ("Vocal/m.ogg", b"voice")] {
            std::fs::write(from.join(f), data).unwrap();
        }
        let copy = |f: &str| copy_into(&song_of(&from.join(f)).unwrap(), &root, false).unwrap();
        let (n, m) = (copy("n.MID").unwrap(), copy("Song/m.mp3").unwrap());
        assert_eq!((&n, &m), (&root.join("Songs/MIDI/NCN/Song/n/n.mid"), &root.join("Songs/AUDIO/MP3/Song/m/m.mp3")));
        let (n, m) = (song_of(&n).unwrap(), song_of(&m).unwrap());
        assert_eq!((n.kind.as_str(), n.title.as_str(), m.title.as_str()), ("NCN", "Title", "Title"));
        assert!(load(&n).is_ok() && !media_lines(&m).is_empty() && vocal_track(&m.path).is_some());
        assert!(from.join("n.MID").exists() && !Path::new(&m.path).with_extension("part").exists());
        // a taken code is reported, and another one takes the song in under it
        let db = open(Path::new(":memory:")).unwrap();
        let into = Place::Copy(root.clone());
        let mut again = song_of(&from.join("Song/m.mp3")).unwrap();
        assert_eq!(code_problem(&db, &again, &Place::Keep), None);
        assert_eq!(code_problem(&db, &again, &into), Some(CodeProblem::FileExists));
        add_song(&db, &m, &Place::Keep).unwrap();
        again.code = "M".into(); // Windows does not tell m from M
        assert_eq!(code_problem(&db, &again, &Place::Keep), Some(CodeProblem::Used("Title".into())));
        assert_eq!(code_problem(&db, &m, &into), None); // itself
        again.code = "a/b".into();
        assert_eq!(code_problem(&db, &again, &Place::Keep), Some(CodeProblem::Invalid));
        again.code = "m2".into();
        assert_eq!(code_problem(&db, &again, &into), None);
        let m2 = add_song(&db, &again, &into).unwrap().unwrap();
        assert!(m2.path.ends_with("m2.mp3") && !media_lines(&m2).is_empty() && vocal_track(&m2.path).is_some());
        // the name is taken; a song of the library stays where it is
        assert_eq!(copy("Song/m.mp3"), None);
        assert_eq!(copy_into(&m, &root, false).unwrap(), Some(PathBuf::from(&m.path)));
        // a failed copy leaves nothing behind
        std::fs::write(base.join("file"), b"").unwrap();
        assert!(copy_into(&song_of(&from.join("n.MID")).unwrap(), &base.join("file"), false).is_err());
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn move_songs() {
        let base = std::env::temp_dir().join(format!("uk-move-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let (from, root) = (base.join("in"), base.join("lib"));
        std::fs::create_dir_all(&from).unwrap();
        std::fs::create_dir_all(&root).unwrap();
        let lyr: &[u8] = b"Title\r\nSinger\r\nC\r\n\r\nab\r\n";
        for (f, data) in [("m.mp3", b"song" as &[u8]), ("m.mp4", b"film"), ("m.lyr", lyr), ("m.cur", &[0u8; 6]), ("other.mp3", b"x")] {
            std::fs::write(from.join(f), data).unwrap();
        }
        let left = || {
            let mut v: Vec<_> = std::fs::read_dir(&from).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
            v.sort();
            v
        };
        let mut db = open(Path::new(":memory:")).unwrap();
        let to = Place::Move(root.clone());
        // a song already in the library keeps its edits, and is there once
        let song = add_song(&db, &song_of(&from.join("m.mp3")).unwrap(), &Place::Keep).unwrap().unwrap();
        edit_song(&db, &song.path, "แก้แล้ว", "", "").unwrap();
        assert_eq!(code_problem(&db, &song, &to), None);
        assert_eq!(code_problem(&db, &song, &Place::Copy(root.clone())), Some(CodeProblem::Used("แก้แล้ว".into())));
        // as after a move cut short by a power loss
        std::fs::create_dir_all(root.join("Songs/AUDIO/MP3/Song/m")).unwrap();
        std::fs::hard_link(&song.path, root.join("Songs/AUDIO/MP3/Song/m/m.part")).unwrap();
        let song = add_song(&db, &song, &to).unwrap().unwrap();
        assert_eq!((song.title.as_str(), std::fs::read(&song.path).unwrap()), ("แก้แล้ว", b"song".to_vec()));
        assert!(!media_lines(&song).is_empty());
        // the video of the same name still needs the lyrics, and takes them along
        assert_eq!(left(), ["m.cur", "m.lyr", "m.mp4", "other.mp3"]);
        let mut film = song_of(&from.join("m.mp4")).unwrap();
        film.code = "m2".into();
        let film = add_song(&db, &film, &to).unwrap().unwrap();
        assert!(!media_lines(&film).is_empty());
        assert_eq!(left(), ["other.mp3"]);
        assert_eq!(scan(&mut db, std::slice::from_ref(&root), &AtomicUsize::new(0)).unwrap(), 2);
        // a song under the library folder is not touched, nor is one whose name is taken
        assert_eq!(add_song(&db, &song, &to).unwrap().unwrap().path, song.path);
        assert!(Path::new(&song.path).exists());
        let mut other = song_of(&from.join("other.mp3")).unwrap();
        other.code = "m".into();
        assert!(add_song(&db, &other, &to).unwrap().is_none());
        assert_eq!(left(), ["other.mp3"]);
        std::fs::remove_dir_all(base).unwrap();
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
    fn template_codes() {
        let db = open(Path::new(":memory:")).unwrap();
        for code in ["yt000007", "YT000002", "YTX00009", "YT99", "A9"] {
            db.execute("INSERT INTO songs (kind, code, title, artist, key, path) VALUES ('MP3', ?1, 't', '', '', ?1)", [code]).unwrap();
        }
        let fill = |template: &str, avoid: &[&str]| {
            let mut songs: Vec<Song> = ["/a", "/b"].map(|p| Song { path: p.into(), kind: "MP3".into(), ..Default::default() }).into();
            let ok = fill_codes(&db, template, songs.iter_mut(), &Place::Keep, &avoid.iter().map(|s| s.to_string()).collect());
            ok.then(|| songs.into_iter().map(|s| s.code).collect::<Vec<_>>())
        };
        assert_eq!(fill("YT######", &[]).unwrap(), ["YT000001", "YT000003"]);
        assert_eq!(fill(" YT###### ", &["yt000001", "yt000003"]).unwrap(), ["YT000004", "YT000005"]);
        assert_eq!(fill("ก##-x", &[]).unwrap(), ["ก01-x", "ก02-x"]);
        assert_eq!(fill("A#", &[]).unwrap(), ["A1", "A2"]);
        for bad in ["", "YT", "Y##T##", "a/##", "##########"] {
            assert!(fill(bad, &[]).is_none(), "{bad}");
        }
    }

    #[test]
    fn ranked_search() {
        let db = open(Path::new(":memory:")).unwrap();
        for (kind, code) in [("NCN", "10"), ("MP3", "101"), ("EMK", "102"), ("VIDEO", "103"), ("MP3", "9")] {
            db.execute("INSERT INTO songs (kind, code, title, artist, key, path) VALUES (?1, ?2, 'ฝน', '', '', ?2)", [kind, code]).unwrap();
        }
        let codes = |q: &str, order: &[&str]| search_ranked(&db, q, Mode::All, 10, order, "").into_iter().map(|s| s.code).collect::<Vec<_>>();
        assert_eq!(codes("ฝน", &[]), ["10", "101", "102", "103", "9"]);
        assert_eq!(codes("ฝน", &["VIDEO", "MP3", "MIDI"]), ["103", "101", "9", "10", "102"]);
        assert_eq!(codes("ฝน", &["MP3"]), ["101", "9", "10", "102", "103"]); // the rest by code
        assert_eq!(codes("", &["MIDI"]), ["10", "102", "101", "103", "9"]);
        assert_eq!(codes("10", &["VIDEO"]), ["10", "103", "101", "102"]); // the exact code stays on top
        db.execute("UPDATE songs SET genre = 'rock' WHERE code IN ('10', '9')", []).unwrap();
        let rock = |q: &str| search_ranked(&db, q, Mode::All, 10, &[], "rock").into_iter().map(|s| s.code).collect::<Vec<_>>();
        assert_eq!((rock("ฝน"), rock("10")), (vec!["10".to_string(), "9".into()], vec!["10".to_string()]));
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

    /// A zip as Windows makes it: deflated, Thai names in the system's code page.
    fn build_zip(files: &[(&str, &[u8])]) -> Vec<u8> {
        use std::io::Write;
        let (mut out, mut dir) = (Vec::new(), Vec::new());
        for (name, data) in files {
            let name = encoding_rs::WINDOWS_874.encode(name).0;
            let mut z = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
            z.write_all(data).unwrap();
            let z = z.finish().unwrap();
            let mut h = vec![20, 0, 0, 0, 8, 0, 0, 0, 0, 0, 0, 0, 0, 0];
            for v in [z.len() as u32, data.len() as u32, name.len() as u32] {
                h.extend(v.to_le_bytes()); // the last one is the name's length and no extra field
            }
            dir.extend(b"PK\x01\x02\x14\0");
            dir.extend(&h);
            dir.extend([0; 10]);
            dir.extend((out.len() as u32).to_le_bytes());
            dir.extend(&*name);
            out.extend(b"PK\x03\x04");
            out.extend(&h);
            out.extend(&*name);
            out.extend(z);
        }
        let (at, n) = (out.len() as u32, files.len() as u16);
        out.extend(&dir);
        out.extend(b"PK\x05\x06\0\0\0\0");
        out.extend([n.to_le_bytes(), n.to_le_bytes()].concat());
        out.extend([(dir.len() as u32).to_le_bytes(), at.to_le_bytes()].concat());
        out.extend([0, 0]);
        out
    }

    #[test]
    fn songs_in_a_zip() {
        let root = std::env::temp_dir().join(format!("uk-zip-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        const SMF: &[u8] = b"MThd\0\0\0\x06\0\0\0\x01\0\x60MTrk\0\0\0\x04\0\xff\x2f\0";
        const KAR: &[u8] = b"MThd\0\0\0\x06\0\0\0\x01\0\x60MTrk\0\0\0\x0a\0\xff\x01\x02la\0\xff\x2f\0";
        let thai = |s: &str| encoding_rs::WINDOWS_874.encode(s).0.into_owned();
        let lyr = thai("ลมหนาว\r\nศิลปิน\r\nAm\r\n\r\nกา\r\n");
        let emk = emk::tests::encode(&[("SONG_INFO", &thai("CODE=77001\r\nTITLE=ฝนตก\r\n")), ("MIDI_DATA", SMF), ("LYRIC_DATA", &lyr), ("CURSOR_DATA", &[0; 6])]);
        let zip = root.join("เพลง.ZIP");
        let files: Vec<(&str, &[u8])> = vec![
            ("NCN/Song/A/00042.MID", SMF),
            ("NCN/Lyrics/A/00042.lyr", &lyr),
            ("NCN/Cursor/A/00042.Cur", &[24, 0, 48, 0, 72, 0]),
            ("NCN/Song/A/empty.mid", b""),
            ("NCN/Lyrics/A/empty.lyr", &lyr),
            ("NCN/Cursor/A/empty.cur", &[0; 6]),
            ("รวม\\ข้างกัน.mid", SMF),
            ("รวม\\ข้างกัน.lyr", &lyr),
            ("รวม\\ข้างกัน.cur", &[0; 6]),
            ("EMK/x.emk", &emk),
            ("EMK/broken.emk", b"nope nope nope nope"),
            ("k.kar", KAR),
            ("plain.mid", SMF),
            ("__MACOSX/k.kar", KAR),
            ("readme.txt", b"hi"),
        ];
        std::fs::write(&zip, build_zip(&files)).unwrap();
        std::fs::write(root.join("cut.zip"), &build_zip(&files)[..200]).unwrap(); // half copied

        let mut db = open(Path::new(":memory:")).unwrap();
        scan(&mut db, std::slice::from_ref(&root), &AtomicUsize::new(0)).unwrap();
        let songs = search(&db, "", Mode::All, 20);
        let got: Vec<_> = songs.iter().map(|s| (s.kind.as_str(), s.code.as_str(), s.title.as_str())).collect();
        assert_eq!(got, [("NCN", "00042", "ลมหนาว"), ("EMK", "77001", "ฝนตก"), ("KAR", "k", "k"), ("NCN", "ข้างกัน", "ลมหนาว")]);
        assert_eq!(load(&songs[0]).unwrap().lines[0].ticks, [96, 192, 288]);
        assert!(songs.iter().all(|s| !load(s).unwrap().lines.is_empty()));

        // from a playlist, and after the zip was replaced by one with the songs in other places
        let list = root.join("l.ukp");
        save_playlist(&list, &songs).unwrap();
        let mut listed = load_playlist(&list).unwrap();
        assert!(listed.iter().all(|s| s.at.is_empty() && load(s).is_ok()));
        locate(&db, &mut listed);
        assert_eq!(listed[0].at, songs[0].at);
        std::fs::write(&zip, build_zip(&files.iter().rev().copied().collect::<Vec<_>>())).unwrap();
        assert_eq!(load(&songs[0]).unwrap().lines[0].ticks, [96, 192, 288]);
        std::fs::write(&zip, build_zip(&files[3..])).unwrap();
        assert!(load(&songs[0]).is_err() && load(&songs[1]).is_ok());

        // the zip itself is never touched
        assert!(delete_song(&db, &songs[1], true).is_err());
        assert_eq!(count(&db), 4);
        delete_song(&db, &songs[1], false).unwrap();
        assert!(count(&db) == 3 && zip.is_file());
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// `UK_ZIP=pack.zip cargo test --release zip_speed -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn zip_speed() {
        let zip = PathBuf::from(std::env::var("UK_ZIP").unwrap());
        let mem = |k: &str| std::fs::read_to_string("/proc/self/status").unwrap().lines().find(|l| l.starts_with(k)).unwrap_or_default().to_string();
        let t = std::time::Instant::now();
        let n = zipfile::entries(&mut zipfile::open(&zip).unwrap(), zip_wanted).unwrap().len();
        println!("directory: {n} files, {:?}", t.elapsed());
        let t = std::time::Instant::now();
        let songs = zip_songs(&zip, &AtomicUsize::new(0));
        println!("scan: {} songs, {:?}, {} {}", songs.len(), t.elapsed(), mem("VmHWM"), mem("VmRSS"));
        let some: Vec<_> = songs.iter().step_by((songs.len() / 500).max(1)).collect();
        let t = std::time::Instant::now();
        let bad: Vec<_> = some.iter().filter_map(|s| load(s).err()).collect();
        println!("load: {:?} a song, {} of {} failed {:?}", t.elapsed() / some.len() as u32, bad.len(), some.len(), bad.first());
        let t = std::time::Instant::now();
        load(&Song { at: String::new(), ..some[0].clone() }).unwrap();
        println!("load without its place: {:?}", t.elapsed());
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
