//! Finding a song and exporting it without the window, for scripts and AI agents.

use crate::args::{self, Args, Command};
use crate::library::{self, Mode, Song};
use crate::prefs::Prefs;
use crate::show::show;
use crate::ui::{self, Loaded, Order, SHORTEST};
use crate::video::{Background, CREDIT, Clip, Cue, Cut};
use crate::{page, scenes};
use rusqlite::Connection;
use serde_json::json;
use std::ops::Range;
use std::path::{Path, PathBuf};

const COMMANDS: &[Command] = &[
    Command {
        usage: "search <text> [--limit N]",
        about: "Find songs in the library by code, title or artist. Prints a JSON list of the first 20 (--limit):\n{code, title, artist, kind, path, vocals}; vocals = there is a track to sing along with (--vocals).",
        switches: &[],
        values: &["--limit"],
        words: (1, 1),
    },
    Command {
        usage: "lines <song>",
        about: "Print the lyrics as JSON, to choose a part of the song: {title, artist, secs, lines: [{line, start, end, text}]}.",
        switches: &[],
        values: &[],
        words: (1, 1),
    },
    Command {
        usage: "scenes",
        about: "Print the moving backgrounds as JSON: {id, name, hears, downloaded}; hears = it moves with the music.\nPictures of them: https://github.com/ultrakaraoke/ultra-karaoke-scenes",
        switches: &[],
        values: &[],
        words: (0, 0),
    },
    Command {
        usage: "export <song> <out.mp4> [--background B] [--part FROM-TO | --lines N-M] [--tall] [--fade] [--card] [--short] [--vocals] [--profile NAME] [--force]",
        about: "Make the karaoke video, MP4 1920x1080. Prints {out, secs, size}. Takes two to four times as long as the song.\n\
                --background  the id of a scene (`scenes`), a file (.jpg .png .webp .html .ukbg) or `gradient`\n              default: the song's own video, else the scene \"stage\"\n\
                --part        only these seconds, like 54.3-83 or 0:54.3-1:23\n\
                --lines       only these lines of `lines`, like 12-18; begins and ends a moment beside them, not in other lines\n\
                --tall        upright, 1080x1920, for Shorts, Reels and TikTok\n\
                --fade        the sound fades in and out\n\
                --card        ends with the card of Ultra Karaoke, 4 more seconds\n\
                --short       the same as --tall --fade --card, with --lines or --part\n\
                --vocals      keep the sung part: the vocal track, or the guide melody of a MIDI song\n\
                --profile     mixer profile of a MIDI song (default: the one the player uses for it)\n\
                --force       replace out.mp4\n\
                Font, size and colors of the lyrics are the ones last chosen in the window, else the player's.",
        switches: &["--tall", "--fade", "--card", "--short", "--vocals", "--force"],
        values: &["--background", "--part", "--lines", "--profile"],
        words: (2, 2),
    },
];

fn help() -> String {
    format!(
        "Ultra Karaoke Video: export a song of the Ultra Karaoke library as a karaoke video.

usage: ultra-karaoke-video                   open the window
       ultra-karaoke-video <command> ...     work without it

A whole song, then a short clip of its chorus:
  ultra-karaoke-video search \"title or singer\"                  -> [{{\"code\": \"N00001\", ...}}]
  ultra-karaoke-video export N00001 song.mp4 --background moonlit-forest
  ultra-karaoke-video lines N00001                              -> the chorus is lines 12 to 18
  ultra-karaoke-video export N00001 short.mp4 --short --lines 12-18 --background moonlit-forest

commands (<song> is a code of the library, or the path of a song file that is in it or has its .lyr and .cur beside it):
{}
Results go to stdout, progress and errors to stderr. Exit code: 0 done, 1 not done.
Needs ffmpeg; .html backgrounds also need Chrome, Chromium or Edge. Nothing in the library is changed.
A new song gets into the library with ultra-karaoke-utils (see its --help), or with a scan in the player.
On Windows the output only shows when piped, as in `ultra-karaoke-video.exe --help | more`.
Songs belong to their owners, who may block or claim a video on YouTube.",
        args::list(COMMANDS)
    )
}

pub fn run(typed: &[String]) -> Result<(), String> {
    if args::wants_help(typed) {
        println!("{}", help());
        return Ok(());
    }
    let (command, a) = args::parse(COMMANDS, typed)?;
    let open = || {
        let dir = library::data_dir();
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        library::open(&dir.join("library.db")).map_err(|e| e.to_string())
    };
    let out = match command.name() {
        "search" => search(&open()?, &a.words[0], a.get("--limit"))?,
        "lines" => {
            let (song, files) = find(&open()?, &a.words[0])?;
            lines(&song, &ui::load(&song, files.as_ref()).map_err(|e| ui::plain(&e))?)
        }
        "scenes" => {
            let all: Vec<_> = scenes::all_now().into_iter().map(|s| json!({ "id": s.bg.trim_start_matches(':'), "name": s.name, "hears": s.hears, "downloaded": s.kb.is_none() })).collect();
            rows(&all)
        }
        "export" => {
            let order = order(&open()?, &a)?;
            let size = order.look.size();
            let secs = order.cut.part.as_ref().map(|p| p.end - p.start);
            let secs = secs.or_else(|| ui::load(&order.song, order.files.as_ref()).ok()?.secs).map(|s| (s + if order.cut.credit { CREDIT } else { 0.0 }).round());
            let done = ui::export(order, &show).map_err(|e| ui::plain(&e));
            page::close_all();
            let _ = std::fs::remove_dir_all(ui::work_dir());
            json!({ "out": done?, "secs": secs, "size": size }).to_string()
        }
        _ => unreachable!("the table has the commands"),
    };
    println!("{out}");
    Ok(())
}

/// A JSON list with every entry on its own row.
fn rows(all: &[serde_json::Value]) -> String {
    format!("[\n{}\n]", all.iter().map(|v| format!("  {v}")).collect::<Vec<_>>().join(",\n"))
}

fn search(db: &Connection, text: &str, limit: Option<&str>) -> Result<String, String> {
    let limit = limit.map_or(Ok(20), |n| n.parse().map_err(|_| format!("not a number: {n}")))?;
    let found = library::search(db, text, Mode::All, limit);
    if found.is_empty() && library::count(db) == 0 {
        return Err("the library is empty: scan for songs in Ultra Karaoke first, or save one with ultra-karaoke-utils".into());
    }
    let found: Vec<_> = found
        .iter()
        .map(|s| json!({ "code": s.code, "title": s.title, "artist": s.artist, "kind": s.kind, "path": s.path, "vocals": library::is_media(s) && library::vocal_track(&s.path).is_some() }))
        .collect();
    Ok(rows(&found))
}

/// A song by its code, or by its file; then with the lyrics and cursor beside it, if it is not one of the library.
fn find(db: &Connection, name: &str) -> Result<(Song, Option<(PathBuf, PathBuf)>), String> {
    let path = Path::new(name);
    if path.is_file() {
        let path = path.canonicalize().map_err(|e| e.to_string())?;
        let beside = |ext: &str| [ext.to_string(), ext.to_uppercase()].iter().map(|e| path.with_extension(e)).find(|p| p.is_file());
        if let (Some(lyr), Some(cur)) = (beside("lyr"), beside("cur")) {
            return Ok((ui::picked_file(&path, &lyr)?, Some((lyr, cur))));
        }
        return library::song_of(&path).map(|s| (s, None)).ok_or_else(|| format!("no lyrics for this file (.lyr and .cur beside it): {name}"));
    }
    // a code can be the beginning of many others, and come twice: as MIDI and as MP3
    let mut same: Vec<Song> = library::search(db, name, Mode::Code, 1000).into_iter().filter(|s| s.code.eq_ignore_ascii_case(name) || s.path == name).collect();
    match same.len() {
        0 => Err(format!("no song with the code \"{name}\" in the library; look for it with: ultra-karaoke-video search \"{name}\"")),
        1 => Ok((same.remove(0), None)),
        _ => Err(format!("{} songs have the code {name}, give the path of one:\n{}", same.len(), same.iter().map(|s| format!("  {} ({}) {}", s.title, s.kind, s.path)).collect::<Vec<_>>().join("\n"))),
    }
}

/// The lines that are sung, in their order.
fn sung(clip: &Clip) -> Vec<&Cue> {
    clip.cues.iter().filter(|c| !c.text.trim().is_empty() && c.start().is_finite()).collect()
}

fn lines(song: &Song, l: &Loaded) -> String {
    let hundredths = |v: f64| (v * 100.0).round() / 100.0;
    let all: Vec<_> = sung(&l.clip).iter().enumerate().map(|(i, c)| json!({ "line": i + 1, "start": hundredths(c.start()), "end": hundredths(c.end()), "text": c.text.trim() })).collect();
    format!("{{\n \"title\": {}, \"artist\": {}, \"secs\": {},\n \"lines\": {}\n}}", json!(song.title), json!(song.artist), json!(l.secs.map(hundredths)), rows(&all))
}

/// The seconds of `--part` or `--lines`.
fn part(a: &Args, l: &Loaded) -> Result<Option<Range<f64>>, String> {
    let (from, to) = match (a.get("--part"), a.get("--lines")) {
        (None, None) => return Ok(None),
        (Some(_), Some(_)) => return Err("--part or --lines, not both".into()),
        (Some(p), None) => args::range(p)?,
        (None, Some(n)) => {
            let all = sung(&l.clip);
            let (first, last) = n.split_once('-').unwrap_or((n, n));
            let line = |n: &str| n.trim().parse::<usize>().ok().and_then(|n| all.get(n.checked_sub(1)?).copied());
            let (Some(first), Some(last)) = (line(first), line(last)) else { return Err(format!("not lines of this song: {n} (1-{})", all.len())) };
            (ui::cut_beside(&l.clip, first, false), ui::cut_beside(&l.clip, last, true))
        }
    };
    let to = to.min(l.secs.unwrap_or(f64::INFINITY));
    if to - from < SHORTEST {
        return Err(format!("nothing to export between {from:.1} and {to:.1} seconds"));
    }
    Ok(Some(from..to))
}

fn background(name: &str) -> Result<Background, String> {
    if name == "gradient" {
        return Ok(Background::Gradient);
    }
    let path = Path::new(name);
    let ext = library::ext(path);
    if !path.is_file() {
        if ext.is_empty() {
            let id = format!(":{}", name.trim_start_matches(':'));
            let all = scenes::all_now();
            if all.iter().any(|s| s.bg == id) {
                return Ok(Background::Scene(id));
            }
            let all: Vec<_> = all.iter().map(|s| s.bg.trim_start_matches(':')).collect();
            return Err(format!("no scene \"{name}\" (have: {})", all.join(", ")));
        }
        return Err(format!("no such file: {name}"));
    }
    let path = path.canonicalize().map_err(|e| e.to_string())?;
    match ext.as_str() {
        "ukbg" => Ok(Background::Scene(path.to_string_lossy().into_owned())),
        "html" | "htm" => Ok(Background::Html(vec![path])),
        "jpg" | "jpeg" | "png" | "webp" => Ok(Background::Image(path)),
        _ => Err(format!("not a background (.jpg .png .webp .html .ukbg): {name}")),
    }
}

fn order(db: &Connection, a: &Args) -> Result<Order, String> {
    let (song, files) = find(db, &a.words[0])?;
    let out = std::path::absolute(&a.words[1]).map_err(|e| e.to_string())?;
    if library::ext(&out) != "mp4" {
        return Err(format!("the video must end in .mp4: {}", out.display()));
    }
    if !out.parent().is_some_and(Path::is_dir) {
        return Err(format!("no such folder: {}", out.parent().unwrap_or(&out).display()));
    }
    if out.exists() {
        // whatever it is called: the song itself is never replaced
        if out.canonicalize().ok() == Path::new(&song.path).canonicalize().ok() {
            return Err("this would replace the song itself".into());
        }
        if !a.on("--force") {
            return Err(format!("{} is there already (--force replaces it)", out.display()));
        }
    }
    let loaded = ui::load(&song, files.as_ref()).map_err(|e| ui::plain(&e))?;
    if sung(&loaded.clip).is_empty() {
        return Err("this song has no timed lyrics".into());
    }
    let is_media = library::is_media(&song);
    if a.on("--vocals") && is_media && library::vocal_track(&song.path).is_none() {
        return Err("this song has no vocal track".into());
    }
    if a.on("--short") && a.get("--part").or(a.get("--lines")).is_none() {
        return Err("--short needs --lines or --part (see `lines`)".into());
    }
    let prefs = Prefs::load(db);
    let mut engine = prefs.engine.clone();
    engine.set_profile(match a.get("--profile") {
        None => ui::usual_profile(db, &prefs, &song),
        Some(_) if is_media => return Err("--profile is for MIDI songs".into()),
        Some(name) => {
            let all = &prefs.engine.profiles;
            all.iter().position(|p| p.name == name).ok_or_else(|| format!("no mixer profile \"{name}\" (have: {})", all.iter().map(|p| p.name.as_str()).collect::<Vec<_>>().join(", ")))?
        }
    });
    let short = a.on("--short");
    let mut look = ui::load_look(db);
    look.tall = a.on("--tall") || short;
    Ok(Order {
        vocals: a.on("--vocals"),
        back: a.get("--background").map(background).transpose()?,
        soundfont: ui::main_soundfont(db),
        cut: Cut { part: part(a, &loaded)?, fade: a.on("--fade") || short, credit: a.on("--card") || short },
        engine,
        look,
        song,
        files,
        out,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn typed(line: &str) -> Args {
        args::parse(COMMANDS, &line.split(' ').map(String::from).collect::<Vec<_>>()).unwrap().1
    }

    #[test]
    fn help_says_what_there_is() {
        args::check(COMMANDS);
        assert!(COMMANDS.iter().all(|c| help().contains(c.usage)) && help().contains("moonlit-forest"));
        assert!(run(&["export".into(), "--help".into()]).is_ok() && run(&["nope".into()]).is_err());
    }

    #[test]
    fn parts_by_seconds_and_lines() {
        let line = |text: &str, a: f64, b: f64| Cue { text: text.into(), times: vec![a, b] };
        let cues = vec![line("ก", 10.0, 13.0), line(" ", 13.1, 13.2), line("ข", 13.5, 16.0), line("ค", 20.0, 22.0)];
        let l = Loaded { clip: Clip { title: String::new(), artist: String::new(), beat: 0.5, cues }, secs: Some(22.5), midi: None };
        let get = |s: &str| part(&typed(&format!("export a b {s}")), &l);
        assert_eq!(part(&typed("export a b"), &l), Ok(None));
        assert_eq!(get("--lines 2-3"), Ok(Some(13.2..22.5)));
        assert_eq!(get("--lines 1"), Ok(Some(9.0..13.1)));
        assert_eq!(get("--part 0:05-99"), Ok(Some(5.0..22.5)));
        for bad in ["--lines 0-2", "--lines 2-4", "--lines 3-1", "--part 5-5.5", "--part 1-9 --lines 1"] {
            assert!(get(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_code_is_one_song() {
        let db = library::open(Path::new(":memory:")).unwrap();
        for (code, path) in [("N1", "/a/N1.mp3"), ("N12", "/a/N12.mp3"), ("M1", "/a/M1.mp3"), ("M1", "/b/M1.mid")] {
            db.execute("INSERT INTO songs (kind, code, title, artist, key, path) VALUES ('MP3', ?1, 'x', '', '', ?2)", [code, path]).unwrap();
        }
        assert_eq!(find(&db, "n1").unwrap().0.path, "/a/N1.mp3");
        assert!(find(&db, "N").is_err_and(|e| e.contains("search")));
        assert!(find(&db, "M1").is_err_and(|e| e.contains("/b/M1.mid")));
    }
}
