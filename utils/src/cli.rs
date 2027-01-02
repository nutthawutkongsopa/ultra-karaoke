//! The steps of making a song without the window, for scripts and AI agents.

use crate::args::{self, Args, Command};
use crate::project::{self, Info, Kind, Word};
use crate::save::{self, Dest, Save};
use crate::show::show;
use crate::workfile::{self, Work};
use crate::{align, audio, cut, data_dir, library, lrclib, prepare, separate, words, youtube};
use serde_json::json;
use std::path::{Path, PathBuf};

const COMMANDS: &[Command] = &[
    Command {
        usage: "youtube <link> <folder> [--video]",
        about: "Download a clip as MP3, or with --video as a video of up to 1080p (needs yt-dlp).\nPrints the path of the file, which is named after the clip.",
        switches: &["--video"],
        values: &[],
        words: (2, 2),
    },
    Command {
        usage: "cut <song> <new file> <from-to>...",
        about: "Write a copy without these parts: .mp3 from sound, .mp4 from video. Times are seconds or m:ss.\nLike `cut a.mp3 b.mp3 0-0:12.5 3:40-` (no end = to the end of the song). Do this before `make`.",
        switches: &[],
        values: &[],
        words: (3, usize::MAX),
    },
    Command {
        usage: "lyrics <title> [--artist NAME] [--secs N]",
        about: "Look for lyrics on LRCLIB (sends the title there). Prints a JSON list, best first:\n{title, artist, secs, text, synced}; synced has the second every line starts, or is null.\n--artist and --secs (length of the song) only sort the list. They are typed in by users: check them.",
        switches: &[],
        values: &["--artist", "--secs"],
        words: (1, 1),
    },
    Command {
        usage: "make <song> <lyrics.txt> <project.ukproj> [--title T] [--artist A] [--code C] [--best] [--keep-chorus] [--force]",
        about: "Make a karaoke project of an MP3, WAV or video: remove the vocals, split the Thai words, time every word.\nPrints the same JSON as `lines`. Takes about as long as the song, --best several times that.\n\
                lyrics.txt: UTF-8, one line on screen per line, everything that is sung in the order it is sung (write\nrepeated choruses out). Words are split by themselves, or by hand with | as in คำ|คำ.\n\
                --code              code in the library, or a template as N##### for the next free number (default: the one last used in the window)\n\
                --title, --artist   default: the tags of the file\n\
                --best              cleaner vocal removal, needs about 8 GB of memory\n\
                --keep-chorus       remove only the lead voice, keep the backing vocals\n\
                --force             replace the project. Its separated tracks are used again, so correcting the lyrics is quick, but all\n                    lines are timed anew; delete <project.ukproj>.files to separate anew",
        switches: &["--best", "--keep-chorus", "--force"],
        values: &["--title", "--artist", "--code"],
        words: (3, 3),
    },
    Command {
        usage: "lines <project.ukproj>",
        about: "Print the timing of a project as JSON: {title, artist, code, source, vocals, lines: [{line, start, end, text,\nwords: [[text, start, end]...], warning}]}. Times are seconds. `warning` is there only when the timing\nlooks wrong; listen to `vocals` there, or compare with other sources.\nCompare `start` with `synced` of `lyrics` too: the lines should be off by the same bit, one that is not is wrong.",
        switches: &[],
        values: &[],
        words: (1, 1),
    },
    Command {
        usage: "retime <project.ukproj> <line> <from-to> [--word N]",
        about: "Time one line again, listening only between these seconds of the song. Prints the new line as JSON.\n--word N: no listening, word N of the line (from 1) is sung exactly then.",
        switches: &[],
        values: &["--word"],
        words: (3, 3),
    },
    Command {
        usage: "save <project.ukproj> [--code C] [--to FOLDER] [--force]",
        about: "Put the finished song into the Ultra Karaoke library: song without vocals, vocal track, lyrics and cursor.\nPrints {code, song}. The code is written into the project, so saving it again means the same song.\n\
                --code    as for `make`\n--to      write song, .lyr and .cur into this folder instead, and not into the library\n--force   replace the files of this code",
        switches: &["--force"],
        values: &["--code", "--to"],
        words: (1, 1),
    },
    Command {
        usage: "split <text>",
        about: "Print Thai text with | between its words.",
        switches: &[],
        values: &[],
        words: (1, 1),
    },
    Command {
        usage: "separate <song> <folder> [--best] [--keep-chorus]",
        about: "Only remove the vocals: writes instrumental.mp3 and vocals.mp3 into the folder.",
        switches: &["--best", "--keep-chorus"],
        values: &[],
        words: (2, 2),
    },
    Command {
        usage: "align <vocals> <lyrics.txt>",
        about: "Only time the words: prints start, end and text of each.",
        switches: &[],
        values: &[],
        words: (2, 2),
    },
];

fn help() -> String {
    format!(
        "Ultra Karaoke Utils: make karaoke songs out of MP3s and videos.

usage: ultra-karaoke-utils [song or project]      open the window
       ultra-karaoke-utils <command> ...          do one step without it

A song from start to end:
  ultra-karaoke-utils youtube \"https://youtu.be/...\" .          -> ./Song.mp3
  ultra-karaoke-utils lyrics \"song title\" --artist \"singer\"     -> pick one, check it, write lyrics.txt
  ultra-karaoke-utils make Song.mp3 lyrics.txt song.ukproj --title \"Title\" --artist \"Singer\" --code \"N#####\"
  ultra-karaoke-utils retime song.ukproj 12 1:02-1:06.5         -> for lines with a warning or a wrong start
  ultra-karaoke-utils save song.ukproj                          -> {{\"code\": \"N00001\", ...}}
  ultra-karaoke-video export N00001 song.mp4                    -> see ultra-karaoke-video --help

commands:
{}
Results go to stdout, progress and errors to stderr. Exit code: 0 done, 1 not done.
Needs ffmpeg. Models are downloaded the first time they are used (up to 900 MB together), into {}.
On Windows the output only shows when piped, as in `ultra-karaoke-utils.exe --help | more`.
Lyrics and recordings belong to their owners: use what you have the right to use.",
        args::list(COMMANDS),
        data_dir().join("models").display()
    )
}

pub fn run(typed: &[String]) -> Result<(), String> {
    if args::wants_help(typed) {
        println!("{}", help());
        return Ok(());
    }
    let (command, a) = args::parse(COMMANDS, typed)?;
    let w: Vec<&str> = a.words.iter().map(String::as_str).collect();
    match (command.name(), &w[..]) {
        ("youtube", [link, dir]) => {
            let url = youtube::clip_link(link).ok_or("ลิงก์นี้ไม่ใช่คลิปของ YouTube")?;
            println!("{}", youtube::download(&url, a.on("--video"), Path::new(dir), &show)?.path.display());
        }
        ("cut", [input, out, parts @ ..]) => cut_parts(Path::new(input), Path::new(out), parts)?,
        ("lyrics", [title]) => {
            let secs = a.get("--secs").map_or(Ok(0.0), |s| args::seconds(s).ok_or(format!("not a length: {s}")))?;
            let artist = a.get("--artist").unwrap_or_default();
            let found = lrclib::search(title, artist, secs)?;
            let found: Vec<_> = found.iter().map(|f| json!({ "title": f.title, "artist": f.artist, "secs": f.duration, "text": f.text, "synced": f.synced })).collect();
            println!("{}", pretty(&json!(found)));
        }
        ("make", [song, lyrics, file]) => {
            make(Path::new(song), Path::new(lyrics), Path::new(file), &a)?;
            print_lines(Path::new(file))?;
        }
        ("lines", [file]) => print_lines(Path::new(file))?,
        ("retime", [file, line, range]) => retime(Path::new(file), line, range, a.get("--word"))?,
        ("save", [file]) => save_song(Path::new(file), &a)?,
        ("split", [text]) => println!("{}", words::Splitter::new(&show)?.split(text)?),
        ("separate", [input, out]) => {
            let out = Path::new(out);
            separate_into(Path::new(input), (&out.join("instrumental.mp3"), &out.join("vocals.mp3")), &a)?;
        }
        ("align", [vocals, lyrics]) => {
            let text = words::Splitter::new(&show)?.split(&read_lyrics(Path::new(lyrics))?)?;
            let (_, mut words) = project::words_of(&text);
            time(&mut words, Path::new(vocals), None)?;
            for w in &words {
                println!("{:7.2} {:7.2}  {}", w.start, w.end, w.text);
            }
        }
        _ => unreachable!("the table has the commands"),
    }
    Ok(())
}

fn pretty(v: &serde_json::Value) -> String {
    serde_json::to_string_pretty(v).unwrap_or_default()
}

fn cut_parts(input: &Path, out: &Path, parts: &[&str]) -> Result<(), String> {
    let ext = if Kind::of(input) == Some(Kind::Video) { "mp4" } else { "mp3" };
    if out.extension().is_none_or(|e| e != ext) || out.exists() {
        return Err(format!("ไฟล์ที่ได้ต้องเป็น .{ext} และยังไม่มีอยู่: {}", out.display()));
    }
    let total = cut::peaks(input)?.len() as f64 / 100.0;
    let mut cuts = Vec::new();
    for p in parts {
        let ends = p.split_once('-').and_then(|(a, b)| Some((prepare::seconds(a)?, if b.is_empty() { total } else { prepare::seconds(b)? })));
        cut::add(&mut cuts, ends.ok_or(format!("ไม่เข้าใจช่วง {p} (เช่น 0-0:12.5 หรือ 3:40-)"))?, total);
    }
    cut::write(input, &cut::kept(&cuts, total), total, out, &show).map(drop)
}

/// The lines of a lyrics file, without the empty ones.
fn read_lyrics(path: &Path) -> Result<String, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    // ำ as two characters does not fit the player's files
    let text = text.trim_start_matches('\u{feff}').replace("\u{e4d}า", "ำ");
    Ok(text.lines().map(str::trim).filter(|l| !l.is_empty()).collect::<Vec<_>>().join("\n"))
}

fn separate_into(song: &Path, (inst_to, voc_to): (&Path, &Path), a: &Args) -> Result<(), String> {
    let model = if a.on("--best") { separate::Model::Best } else { separate::Model::Fast };
    let mix = separate::planar(&audio::decode(song, 44100, 2)?);
    let (inst, vocals) = separate::separate(model, &mix, !a.on("--keep-chorus"), &show)?;
    for (sound, to) in [(inst, inst_to), (vocals, voc_to)] {
        std::fs::create_dir_all(to.parent().expect("has a folder")).map_err(|e| format!("{}: {e}", to.display()))?;
        // never half a file, which would be used again
        let part = to.with_extension("part.mp3");
        audio::encode(&separate::interleave(&sound), &part)?;
        std::fs::rename(&part, to).map_err(|e| format!("{}: {e}", to.display()))?;
    }
    Ok(())
}

/// Times for these words out of the vocals, or out of some seconds of them.
fn time(words: &mut [Word], vocals: &Path, part: Option<(f64, f64)>) -> Result<(), String> {
    let names: Vec<String> = words.iter().map(|w| w.text.clone()).collect();
    let from = part.map_or(0.0, |p| p.0);
    let sound = audio::decode_part(vocals, 16000, 1, part.map(|(a, b)| (a, b - a)))?;
    if sound.is_empty() {
        return Err(format!("no sound there: {}", vocals.display()));
    }
    for (w, (a, b)) in words.iter_mut().zip(align::align(&sound, &names, &show)?) {
        (w.start, w.end) = (from + a, from + b);
    }
    project::join_near(words);
    Ok(())
}

/// The lyrics and their words of a project.
fn words_in(work: &Work) -> (Vec<String>, Vec<Word>) {
    let (lines, mut words) = project::words_of(&work.text);
    for (w, t) in words.iter_mut().zip(&work.times) {
        (w.start, w.end) = *t;
    }
    (lines, words)
}

fn times_of(words: &[Word]) -> Vec<(f64, f64)> {
    words.iter().map(|w| (w.start, w.end)).collect()
}

/// What the voice is listened to in.
fn vocals_of(file: &Path, work: &Work) -> PathBuf {
    if work.separated { workfile::tracks(file).1 } else { work.source.clone() }
}

fn media_only(song: &Path) -> Result<Kind, String> {
    match Kind::of(song) {
        Some(Kind::Midi) => Err("MIDI and EMK songs are made in the window: ultra-karaoke-utils <song>".into()),
        None => Err(format!("not a song: {}", song.display())),
        Some(kind) if song.is_file() => Ok(kind),
        _ => Err(format!("no such file: {}", song.display())),
    }
}

fn template() -> String {
    crate::setting("template").filter(|t| !t.is_empty()).unwrap_or_else(|| crate::ui::TEMPLATE.into())
}

fn make(song: &Path, lyrics: &Path, file: &Path, a: &Args) -> Result<(), String> {
    media_only(song)?;
    if !workfile::is(file) {
        return Err(format!("the project must end in .{}: {}", workfile::EXT, file.display()));
    }
    let source = std::path::absolute(song).map_err(|e| e.to_string())?;
    let old = file.exists().then(|| workfile::read(file));
    if old.is_some() && !a.on("--force") {
        return Err(format!("{} is there already (--force replaces it)", file.display()));
    }
    let text = read_lyrics(lyrics)?;
    if text.is_empty() {
        return Err(format!("no lyrics in {}", lyrics.display()));
    }
    let old = old.and_then(Result::ok);
    // as the window has it: what is given, what the project had, the tags of the file, its name
    let name = source.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let keep = |new: Option<&str>, old: Option<&String>, tag: String| new.map(str::to_string).or_else(|| old.cloned()).unwrap_or(tag);
    let tags = crate::media::tags(&source);
    let code = a.get("--code").map(str::to_string).or_else(|| old.as_ref().map(|o| o.code.clone())).unwrap_or_else(template);
    check_code(&code)?;
    let mut work = Work {
        root: old.as_ref().map(|o| o.root.clone()).or_else(|| crate::setting("root")).unwrap_or_else(|| data_dir().display().to_string()),
        code,
        title: keep(a.get("--title"), old.as_ref().map(|o| &o.title), if tags.0.is_empty() { name } else { tags.0 }),
        artist: keep(a.get("--artist"), old.as_ref().map(|o| &o.artist), tags.1),
        key: old.as_ref().map(|o| o.key.clone()).unwrap_or_default(),
        text: words::Splitter::new(&show)?.split(&text)?,
        channel: 8,
        separated: true,
        times: Vec::new(),
        source,
    };
    let (inst, voc) = workfile::tracks(file);
    let ready = old.is_some_and(|o| o.source == work.source) && inst.is_file() && voc.is_file();
    if ready {
        eprintln!("using the separated tracks of before: {}", voc.display());
    } else {
        separate_into(&work.source, (&inst, &voc), a)?;
    }
    let (_, mut words) = project::words_of(&work.text);
    time(&mut words, &voc, None)?;
    work.times = times_of(&words);
    workfile::write(file, &work, None)
}

/// One line for `lines`; `None` for an empty one. `before`: when the line before it ends.
fn line_json(i: usize, text: &str, words: &[Word], before: f64) -> Option<serde_json::Value> {
    let (first, last) = (words.first()?, words.last()?);
    let hundredths = |v: f64| (v * 100.0).round() / 100.0;
    let mut out = json!({
        "line": i + 1,
        "start": hundredths(first.start),
        "end": hundredths(last.end),
        "text": text,
        "words": words.iter().map(|w| json!([w.text, hundredths(w.start), hundredths(w.end)])).collect::<Vec<_>>(),
    });
    let gap = words.windows(2).map(|w| (w[1].start - w[0].end, &w[1].text)).max_by(|a, b| a.0.total_cmp(&b.0)).filter(|g| g.0 > 2.0);
    let per_word = (last.end - first.start) / words.len() as f64;
    let warning = if words.iter().any(|w| w.start < 0.0) {
        Some("not timed yet".to_string())
    } else if let Some(w) = words.iter().find(|w| w.end - w.start < 0.02) {
        Some(format!("\"{}\" has no length", w.text))
    } else if first.start < before - 0.01 {
        Some("begins before the line above ends".into())
    } else if let Some((secs, word)) = gap {
        Some(format!("{secs:.1} s of silence before \"{word}\""))
    } else if let Some(w) = words.iter().find(|w| w.end - w.start > 2.5) {
        Some(format!("\"{}\" is held for {:.1} s", w.text, w.end - w.start))
    } else if per_word < 0.12 {
        Some("sung too fast to be true".into())
    } else {
        None
    };
    if let Some(w) = warning {
        out["warning"] = w.into();
    }
    Some(out)
}

fn lines_json(lines: &[String], words: &[Word]) -> Vec<serde_json::Value> {
    let mut before = 0.0;
    lines
        .iter()
        .enumerate()
        .filter_map(|(i, text)| {
            let own: Vec<Word> = words.iter().filter(|w| w.line == i).cloned().collect();
            let out = line_json(i, text, &own, before);
            before = own.last().map_or(before, |w| w.end);
            out
        })
        .collect()
}

/// The lines each on one row, so that a long song stays readable.
fn print_lines(file: &Path) -> Result<(), String> {
    let work = workfile::read(file)?;
    let (lines, words) = words_in(&work);
    let about = [("title", json!(work.title)), ("artist", json!(work.artist)), ("code", json!(work.code)), ("source", json!(work.source)), ("vocals", json!(vocals_of(file, &work)))];
    let about: String = about.iter().map(|(k, v)| format!(" \"{k}\": {v},\n")).collect();
    let lines: Vec<String> = lines_json(&lines, &words).iter().map(|l| format!("  {l}")).collect();
    println!("{{\n{about} \"lines\": [\n{}\n ]\n}}", lines.join(",\n"));
    Ok(())
}

fn retime(file: &Path, line: &str, range: &str, word: Option<&str>) -> Result<(), String> {
    let mut work = workfile::read(file)?;
    let (lines, mut words) = words_in(&work);
    let (from, to) = args::range(range)?;
    let none = || format!("no line {line} in the project (1-{})", lines.len());
    let i = line.parse::<usize>().ok().and_then(|n| n.checked_sub(1)).ok_or_else(none)?;
    let first = words.iter().position(|w| w.line == i).ok_or_else(none)?;
    let count = words[first..].iter().take_while(|w| w.line == i).count();
    let own = first..first + count;
    match word {
        Some(n) => {
            let k = n.parse::<usize>().ok().filter(|k| (1..=count).contains(k)).ok_or(format!("no word {n} in the line (1-{count})"))?;
            (words[first + k - 1].start, words[first + k - 1].end) = (from, to);
        }
        None => time(&mut words[own.clone()], &vocals_of(file, &work), Some((from, to)))?,
    }
    // the word sung before gives way
    if own.start > 0 {
        let start = words[own.start].start;
        let before = &mut words[own.start - 1];
        if before.start < start {
            before.end = before.end.min(start);
        }
    }
    let before = if first > 0 { words[first - 1].end } else { 0.0 };
    work.times = times_of(&words);
    workfile::write(file, &work, None)?;
    println!("{}", line_json(i, &lines[i], &words[own], before).unwrap_or_default());
    Ok(())
}

fn check_code(code: &str) -> Result<(), String> {
    if code.contains('#') {
        return crate::codes::parse(code).map(drop).ok_or_else(|| crate::ui::BAD_TEMPLATE.into());
    }
    if project::valid_code(code) { Ok(()) } else { Err(format!("not a code the library can use: {code}")) }
}

fn save_song(file: &Path, a: &Args) -> Result<(), String> {
    let mut work = workfile::read(file)?;
    let kind = media_only(&work.source)?;
    let (lines, words) = words_in(&work);
    // a word that begins before the one in front of it would be moved without a word
    if let Some(w) = words.windows(2).find(|w| w[1].start >= 0.0 && w[1].start < w[0].start - 0.01) {
        return Err(format!("line {}: \"{}\" is sung before \"{}\", which stands in front of it. Correct it with `retime`", w[1].line + 1, w[1].text, w[0].text));
    }
    let info = Info { title: work.title.clone(), artist: work.artist.clone(), key: work.key.clone() };
    let (lyr, cur) = project::encode(&info, &lines, &words, None)?;
    let dest = a.get("--to").map_or(Dest::Library, |dir| Dest::Files(dir.into()));
    if matches!(dest, Dest::Library) {
        library::open(&data_dir().join("library.db"))?;
    }
    if let Some(code) = a.get("--code") {
        work.code = code.into();
    }
    check_code(&work.code)?;
    let root = PathBuf::from(work.root.trim());
    if work.code.contains('#') {
        work.code = save::next_code(&work.code, &root, kind, &dest).ok_or(crate::ui::BAD_TEMPLATE)?;
    }
    let tracks = workfile::tracks(file);
    let job = Save::new(&work.source, kind, &work.code, &root, &dest, Some(&tracks).filter(|_| work.separated), work.separated);
    let replaces = job.replaces();
    if !replaces.is_empty() && !a.on("--force") {
        return Err(format!("code {} is there already (--force replaces it):\n{}", work.code, replaces.join("\n")));
    }
    if work.separated && job.song.canonicalize().ok().is_some_and(|s| work.source.canonicalize().ok() == Some(s)) {
        return Err(format!("this would replace the song the project is made from: {}\nsave it under another --code", work.source.display()));
    }
    job.write(&info, &lyr, &cur, &show)?;
    workfile::write(file, &work, None)?;
    println!("{}", pretty(&json!({ "code": work.code, "song": job.song })));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn word(text: &str, line: usize, start: f64, end: f64) -> Word {
        Word { text: text.into(), line, start, end }
    }

    #[test]
    fn help_says_what_there_is() {
        args::check(COMMANDS);
        assert!(COMMANDS.iter().all(|c| help().contains(c.usage)));
        assert!(run(&["--help".into()]).is_ok() && run(&["make".into(), "--help".into()]).is_ok());
        assert!(run(&["make".into()]).unwrap_err().contains("<lyrics.txt>"));
    }

    #[test]
    fn says_which_lines_look_wrong() {
        let lines = ["กข", "คง", "", "จฉ", "ชซ", "ฌ"].map(String::from);
        let words = [word("ก", 0, 1.0, 1.5), word("ข", 0, 1.5, 2.0), word("ค", 1, 2.0, 2.5), word("ง", 1, 9.0, 9.5), word("จ", 3, 9.5, 9.5), word("ฉ", 3, 9.6, 11.0), word("ช", 4, 10.0, 11.0), word("ซ", 4, -1.0, -1.0), word("ฌ", 5, 11.0, 14.0)];
        let out = lines_json(&lines, &words);
        let warnings: Vec<_> = out.iter().map(|l| (l["line"].as_u64().unwrap(), l["warning"].as_str().unwrap_or("").to_string())).collect();
        assert_eq!(warnings[0], (1, String::new()));
        assert!(warnings[1].1.contains("6.5 s") && warnings[2].0 == 4 && warnings[2].1.contains("no length") && warnings[3].1.contains("not timed") && warnings[4].1.contains("held for 3.0 s"), "{warnings:?}");
    }

    #[test]
    fn a_word_by_hand_and_into_a_folder() {
        let dir = std::env::temp_dir().join(format!("uk-cli-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (source, file) = (dir.join("a.mp3"), dir.join("a.ukproj"));
        std::fs::write(&source, b"song").unwrap();
        let work = Work { source, root: dir.display().to_string(), code: "T####".into(), title: "ก".into(), text: "ฝน|ตก\nลม".into(), times: vec![(1.0, 2.0), (2.0, 5.0), (4.0, 6.0)], ..Default::default() };
        workfile::write(&file, &work, None).unwrap();
        retime(&file, "2", "4.5-0:06.5", Some("1")).unwrap();
        assert_eq!(workfile::read(&file).unwrap().times, [(1.0, 2.0), (2.0, 4.5), (4.5, 6.5)]);
        assert!(retime(&file, "3", "4-5", Some("1")).is_err() && retime(&file, "2", "4-5", Some("2")).is_err());

        let to = dir.join("out");
        let save = |more: &[&str]| {
            let typed: Vec<String> = ["save", file.to_str().unwrap(), "--to", to.to_str().unwrap()].iter().chain(more).map(|s| s.to_string()).collect();
            run(&typed)
        };
        save(&[]).unwrap();
        assert!(["mp3", "lyr", "cur"].iter().all(|e| to.join(format!("T0001.{e}")).is_file()));
        // the code is the song's own now
        assert!(save(&[]).unwrap_err().contains("--force"));
        save(&["--force"]).unwrap();
        assert!(!to.join("T0002.mp3").exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
