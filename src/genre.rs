//! Song genres. Song files do not say what they are, so the genre comes from the artist
//! (`assets/artist_genres.tsv`), else from other songs of the same title.

use rusqlite::{Connection, params};
use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

/// Id kept in the database, and the name shown. A song whose genre is not known has "".
pub const GENRES: [(&str, &str); 12] = [
    ("lukthung", "ลูกทุ่ง"),
    ("isan", "ลูกทุ่งอีสาน/หมอลำ"),
    ("lukkrung", "ลูกกรุง"),
    ("pop", "ป๊อป"),
    ("rock", "ร็อก"),
    ("dance", "แดนซ์"),
    ("hiphop", "ฮิปฮอป"),
    ("life", "เพื่อชีวิต"),
    ("jazz", "แจ๊ส"),
    ("intl", "สากล"),
    ("chinese", "จีน"),
    ("indian", "อินเดีย"),
];

const TABLE: &str = include_str!("../assets/artist_genres.tsv");

pub fn label(id: &str) -> &'static str {
    GENRES.iter().find(|g| g.0 == id).map_or("ไม่ระบุ", |g| g.1)
}

/// The genre `d` steps from `id`, with "" (all songs) between the last and the first.
pub fn step(id: &str, d: isize) -> &'static str {
    let at = GENRES.iter().position(|g| g.0 == id).map_or(0, |i| i + 1);
    let to = (at as isize + d).rem_euclid(GENRES.len() as isize + 1) as usize;
    if to == 0 { "" } else { GENRES[to - 1].0 }
}

/// Changes with the table, so that a library filled in by an older version is done again.
pub fn revision() -> String {
    format!("1-{}", TABLE.len())
}

fn thai(s: &str) -> bool {
    s.chars().any(|c| ('ก'..='๛').contains(&c))
}

/// A name as compared: the first artist of several, without notes, spaces, marks and letter case.
pub fn key(name: &str) -> String {
    let s = name.to_lowercase().replace("เเ", "แ").replace("ํา", "ำ");
    let mut head = s.as_str();
    for cut in [" feat", " ft.", " ft ", "&", ",", "/", " x ", "+", " vs", "by nick", "by_นิค", "แสดงสด", " cover"] {
        // a name that starts with one keeps it
        if let Some(i) = head.find(cut).filter(|&i| i > 0) {
            head = &head[..i];
        }
    }
    let mut depth = 0;
    head.chars()
        .filter(|c| {
            match c {
                '(' | '[' => depth += 1,
                ')' | ']' => depth -= 1,
                _ => {}
            }
            depth <= 0 && (c.is_ascii_alphanumeric() || ('ก'..='๛').contains(c))
        })
        .collect()
}

struct Table {
    exact: HashMap<String, &'static str>,
    /// Names long enough to be looked for inside others ("แสดงสด ไมค์ ภิรมย์พร"), longest first.
    inside: Vec<(String, &'static str)>,
}

fn table() -> &'static Table {
    static T: OnceLock<Table> = OnceLock::new();
    T.get_or_init(|| {
        let exact: HashMap<String, &'static str> = TABLE.lines().filter_map(|l| l.split_once('\t')).map(|(g, a)| (key(a), g)).collect();
        let mut inside: Vec<_> = exact.iter().filter(|(k, _)| k.chars().count() >= 8).map(|(k, g)| (k.clone(), *g)).collect();
        inside.sort_by(|a, b| b.0.len().cmp(&a.0.len()).then_with(|| a.0.cmp(&b.0)));
        Table { exact, inside }
    })
}

/// A title or artist that says it is a jazz version: "สายชล [Jazz]", "Jazzy * เปิ้ล พัชรา", "คนพิเศษ Bossa".
fn says_jazz(name: &str) -> bool {
    let s = name.to_lowercase();
    if s.contains("jspkk") || s.contains("hates jazz") {
        return false; // names of artists who do not play it
    }
    let letter = |c: Option<char>| c.is_some_and(|c| c.is_ascii_alphabetic());
    s.contains("bossa")
        || s.match_indices("jazz").any(|(i, w)| {
            let after = &s[i + w.len()..];
            !letter(s[..i].chars().next_back()) && !letter(after.strip_prefix('y').unwrap_or(after).chars().next())
        })
}

/// The genre an artist's name and a title tell, if they do.
fn of_names(title: &str, artist: &str, key: &str) -> Option<&'static str> {
    if says_jazz(title) || says_jazz(artist) {
        return Some("jazz");
    }
    let a = artist.to_lowercase();
    if a.contains("อินเดีย") || a.contains("โชเล่พเนจร") || a == "india" {
        return Some("indian");
    }
    if a.contains("เพลงจีน") || a.contains("chinese") {
        return Some("chinese");
    }
    let t = table();
    if let Some(g) = t.exact.get(key).copied().or_else(|| t.inside.iter().find(|(k, _)| key.contains(k.as_str())).map(|(_, g)| *g)) {
        return Some(g);
    }
    // no Thai anywhere: a foreign song, unless the artist is one of the Thai bands above
    (!thai(title) && !thai(artist) && a.chars().any(|c| c.is_ascii_alphabetic())).then_some("intl")
}

fn pairs(db: &Connection, sql: &str) -> rusqlite::Result<HashMap<String, String>> {
    db.prepare(sql)?.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect()
}

/// Work out the genre of every song in the library. Genres chosen by hand win.
pub fn assign(db: &Connection) -> rusqlite::Result<()> {
    let by_path = pairs(db, "SELECT path, genre FROM song_genres")?;
    let by_artist = pairs(db, "SELECT artist, genre FROM artist_genres")?;
    struct Row {
        id: i64,
        path: String,
        old: String,
        title: String,
        artist: String,
        genre: Option<String>,
    }
    let mut known: HashMap<(bool, String), Option<&'static str>> = HashMap::new(); // the same few artists come up all the time
    let mut rows: Vec<Row> = db
        .prepare("SELECT id, path, genre, title, artist FROM songs")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get::<_, String>(3)?, r.get::<_, String>(4)?)))?
        .map(|r| {
            r.map(|(id, path, old, title, name)| {
                let artist = key(&name);
                let genre = by_artist.get(&artist).cloned().or_else(|| {
                    if says_jazz(&title) {
                        return Some("jazz".into());
                    }
                    known.entry((thai(&title), name)).or_insert_with_key(|(_, name)| of_names(&title, name, &artist)).map(str::to_string)
                });
                Row { id, path, old, title: key(&title), artist, genre }
            })
        })
        .collect::<Result<_, _>>()?;
    // the artists who sing a title, by genre: one artist is one vote, however many files there are
    // (a jazz version tells nothing about the other versions of the song)
    let mut votes: HashMap<&str, HashMap<&str, HashSet<&str>>> = HashMap::new();
    for r in rows.iter().filter(|r| r.title.chars().count() >= 5) {
        if let Some(g) = r.genre.as_deref().filter(|g| !g.is_empty() && *g != "jazz") {
            votes.entry(&r.title).or_default().entry(g).or_default().insert(&r.artist);
        }
    }
    let winners: HashMap<String, String> = votes
        .iter()
        .filter_map(|(title, by)| {
            let all: usize = by.values().map(HashSet::len).sum();
            let (g, n) = by.iter().map(|(g, a)| (g, a.len())).max_by_key(|x| x.1)?;
            (n * 10 >= all * 7).then(|| (title.to_string(), g.to_string()))
        })
        .collect();
    for r in &mut rows {
        if let Some(g) = by_path.get(&r.path) {
            r.genre = Some(g.clone());
        } else if r.genre.is_none() {
            r.genre = winners.get(&r.title).cloned();
        }
    }
    let tx = if db.is_autocommit() { Some(db.unchecked_transaction()?) } else { None };
    {
        let mut up = db.prepare("UPDATE songs SET genre = ?2 WHERE id = ?1")?;
        for r in &rows {
            let g = r.genre.as_deref().unwrap_or_default();
            if g != r.old {
                up.execute(params![r.id, g])?;
            }
        }
    }
    db.execute("INSERT OR REPLACE INTO settings (k, v) VALUES ('genre_rev', ?)", [revision()])?;
    tx.map_or(Ok(()), |tx| tx.commit())
}

/// The genre of one song that was added or edited. What only `assign` can tell is left as it is.
pub fn assign_one(db: &Connection, path: &str) -> rusqlite::Result<()> {
    let (title, artist): (String, String) = db.query_row("SELECT title, artist FROM songs WHERE path = ?", [path], |r| Ok((r.get(0)?, r.get(1)?)))?;
    let k = key(&artist);
    let genre = db
        .query_row("SELECT genre FROM song_genres WHERE path = ?", [path], |r| r.get::<_, String>(0))
        .or_else(|_| db.query_row("SELECT genre FROM artist_genres WHERE artist = ?", [&k], |r| r.get(0)))
        .ok()
        .or_else(|| of_names(&title, &artist, &k).map(str::to_string));
    if let Some(g) = genre {
        db.execute("UPDATE songs SET genre = ?2 WHERE path = ?1", [path, &g])?;
    }
    Ok(())
}

pub fn of_song(db: &Connection, path: &str) -> String {
    db.query_row("SELECT genre FROM songs WHERE path = ?", [path], |r| r.get(0)).unwrap_or_default()
}

/// The genre chosen by hand for a song (`None` = worked out by the app).
pub fn chosen(db: &Connection, path: &str) -> Option<String> {
    db.query_row("SELECT genre FROM song_genres WHERE path = ?", [path], |r| r.get(0)).ok()
}

/// Choose a song's genre by hand, kept across rescans; `None` gives it back to the app (then run `assign`).
pub fn choose(db: &Connection, path: &str, genre: Option<&str>) -> rusqlite::Result<()> {
    match genre {
        Some(g) => {
            db.execute("INSERT OR REPLACE INTO song_genres (path, genre) VALUES (?, ?)", [path, g])?;
        }
        None => {
            db.execute("DELETE FROM song_genres WHERE path = ?", [path])?;
            db.execute("UPDATE songs SET genre = '' WHERE path = ?", [path])?;
        }
    }
    assign_one(db, path)
}

/// Choose the genre of every song of an artist (`None` = by the app); a song with a genre of its own keeps it. Run `assign` after.
pub fn choose_artist(db: &Connection, artist: &str, genre: Option<&str>) -> rusqlite::Result<()> {
    match genre {
        Some(g) => db.execute("INSERT OR REPLACE INTO artist_genres (artist, genre) VALUES (?, ?)", [&key(artist), g])?,
        None => db.execute("DELETE FROM artist_genres WHERE artist = ?", [key(artist)])?,
    };
    Ok(())
}

pub struct Artist {
    /// As most of the songs write it.
    pub name: String,
    pub songs: usize,
    /// The genre of most of the songs.
    pub genre: String,
    /// The genre chosen by hand (`None` = worked out by the app).
    pub chosen: Option<String>,
}

/// The artists in the library, the one with the most songs first.
pub fn artists(db: &Connection) -> rusqlite::Result<Vec<Artist>> {
    let mut by_artist = pairs(db, "SELECT artist, genre FROM artist_genres")?;
    let mut all: HashMap<String, (HashMap<String, usize>, HashMap<String, usize>)> = HashMap::new(); // names and genres, with their songs
    let mut st = db.prepare("SELECT artist, genre, COUNT(*) FROM songs GROUP BY 1, 2")?;
    for r in st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)? as usize)))? {
        let (name, genre, n) = r?;
        let (names, genres) = all.entry(key(&name)).or_default();
        *names.entry(name.trim().to_string()).or_default() += n;
        *genres.entry(genre).or_default() += n;
    }
    all.remove("");
    let most = |m: HashMap<String, usize>| m.into_iter().max_by(|a, b| a.1.cmp(&b.1).then_with(|| b.0.cmp(&a.0))).unwrap_or_default().0;
    let mut out: Vec<Artist> = all
        .into_iter()
        .map(|(k, (names, genres))| Artist { songs: names.values().sum(), name: most(names), genre: most(genres), chosen: by_artist.remove(&k) })
        .collect();
    out.sort_by(|a, b| b.songs.cmp(&a.songs).then_with(|| a.name.cmp(&b.name)));
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn db(songs: &[(&str, &str, &str)]) -> Connection {
        let db = crate::library::open(std::path::Path::new(":memory:")).unwrap();
        for (path, title, artist) in songs {
            db.execute("INSERT INTO songs (kind, code, title, artist, key, path) VALUES ('EMK', ?1, ?2, ?3, '', ?1)", [path, title, artist]).unwrap();
        }
        assign(&db).unwrap();
        db
    }

    #[test]
    fn table_is_valid() {
        for l in TABLE.lines() {
            let (g, a) = l.split_once('\t').unwrap();
            assert!(GENRES.iter().any(|x| x.0 == g) && !key(a).is_empty(), "{l}");
        }
    }

    #[test]
    fn by_artist() {
        let db = db(&[
            ("1", "ก", "คาราบาว"),
            ("2", "ข", "มนต์แคน  แก่นคูน feat F.HERO"),
            ("3", "ค", "แสดงสด ไมค์ ภิรมย์พร"),
            ("4", "Yesterday", "Somebody New"),
            ("5", "รักเธอ", "Somebody New"),
            ("6", "ฆ", "เพลงจีน By_นิค_คาราโอเกะ"),
            ("7", "สามพี่น้อง", "เพลงอินเดีย"),
            ("8", "Dream", "Bodyslam"),
            ("9", "ง", ""),
        ]);
        let got: Vec<String> = (1..=9).map(|i| of_song(&db, &i.to_string())).collect();
        assert_eq!(got, ["life", "isan", "isan", "intl", "", "chinese", "indian", "rock", ""]);
    }

    #[test]
    fn jazz() {
        let db = db(&[
            ("1", "My Way", "Frank Sinatra"),
            ("2", "ลมหายใจ", "โก้ เศกพล Mr.Saxman"),
            ("3", "สายชลนที [Jazz] ( C )", "By Nick_Karaoke"),
            ("4", "คนของเธอคนเดียว", "Jazzy * เปิ้ล พัชรา ดีล่า"),
            ("5", "คนพิเศษ Bossa Version", "Bodyslam"),
            ("6", "สายชลนที", "คนทำมิดี้"), // the plain version is not jazz
            ("7", "JazzAdd แจ๊สแอ๊ด", "Jspkk Ft. แอ๊ด คาราบาว"),
            ("8", "Shattered Dreams", "Johny Hates Jazz"),
            ("9", "หลวงพี่ 4G Ost หลวงพี่แจ๊ส", "แจ๊ส ชวนชื่น"),
        ]);
        let got: Vec<String> = (1..=9).map(|i| of_song(&db, &i.to_string())).collect();
        assert_eq!(got, ["jazz", "jazz", "jazz", "jazz", "jazz", "", "", "intl", ""]);
    }

    #[test]
    fn by_title() {
        let db = db(&[
            ("1", "สาวนาสั่งแฟน", "พุ่มพวง ดวงจันทร์"),
            ("2", "สาวนาสั่งแฟน ( C )", "คนทำมิดี้"),
            ("3", "ชื่อเดียวกัน", "คาราบาว"),
            ("4", "ชื่อเดียวกัน", "พุ่มพวง ดวงจันทร์"),
            ("5", "ชื่อเดียวกัน", "คนทำมิดี้"),
        ]);
        assert_eq!(of_song(&db, "2"), "lukthung");
        assert_eq!(of_song(&db, "5"), ""); // the artists disagree
    }

    #[test]
    fn by_hand() {
        let db = db(&[("1", "ก", "คาราบาว"), ("2", "ข", "คาราบาว"), ("3", "ค", "ใครสักคน")]);
        choose(&db, "1", Some("rock")).unwrap();
        choose_artist(&db, "คาราบาว", Some("pop")).unwrap();
        assign(&db).unwrap();
        assert_eq!((of_song(&db, "1").as_str(), of_song(&db, "2").as_str()), ("rock", "pop"));
        choose(&db, "1", None).unwrap();
        assert_eq!((of_song(&db, "1").as_str(), chosen(&db, "1")), ("pop", None));
        choose(&db, "2", Some("")).unwrap(); // "not known" is a choice too
        assign(&db).unwrap();
        assert_eq!(of_song(&db, "2"), "");
    }

    #[test]
    fn artist_list() {
        let db = db(&[("1", "ก", "คาราบาว"), ("2", "ข", "คาราบาว"), ("3", "ค", "คาราบาว feat ใคร"), ("4", "ง", "ใครสักคน"), ("5", "จ", "")]);
        let list = || artists(&db).unwrap().into_iter().map(|a| (a.name, a.songs, a.genre, a.chosen)).collect::<Vec<_>>();
        let nobody = || ("ใครสักคน".to_string(), 1, String::new(), None);
        assert_eq!(list(), [("คาราบาว".into(), 3, "life".into(), None), nobody()]);
        choose_artist(&db, "คาราบาว", Some("lukthung")).unwrap();
        assign(&db).unwrap();
        assert_eq!(list(), [("คาราบาว".into(), 3, "lukthung".into(), Some("lukthung".into())), nobody()]);
        choose_artist(&db, "คาราบาว", None).unwrap();
        assign(&db).unwrap();
        assert_eq!(list()[0].2, "life");
    }

    #[test]
    fn steps() {
        assert_eq!((step("", 1), step("", -1), step("indian", 1), step("lukthung", -1)), ("lukthung", "indian", "", ""));
    }

    /// `UK_DB=<copy of library.db> cargo test --release genre::tests::real -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn real() {
        let db = crate::library::open(std::path::Path::new(&std::env::var("UK_DB").unwrap())).unwrap();
        let t = std::time::Instant::now();
        assign(&db).unwrap();
        println!("assigned in {:?}", t.elapsed());
        let n: Vec<(String, i64)> = db.prepare("SELECT genre, COUNT(*) FROM songs GROUP BY 1 ORDER BY 2 DESC").unwrap().query_map([], |r| Ok((r.get(0)?, r.get(1)?))).unwrap().flatten().collect();
        println!("{n:?}");
        let t = std::time::Instant::now();
        assign(&db).unwrap();
        println!("again, nothing to change: {:?}", t.elapsed());
        let t = std::time::Instant::now();
        let r = crate::library::search_ranked(&db, "รัก", crate::library::Mode::All, 500, &[], "lukthung");
        println!("search: {} in {:?}", r.len(), t.elapsed());
    }
}
