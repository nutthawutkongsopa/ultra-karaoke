//! `ultra-karaoke settings …`: read and change settings from a shell, so scripts and AI agents
//! can configure the app. Writes bump `settings_rev`; a running app sees it and reloads.

use crate::engine::EngineCfg;
use crate::library::{self, get_setting, set_setting};
use crate::prefs::Prefs;
use rusqlite::Connection;
use std::io::Read;

/// Every key `set` accepts, with its format.
const KEYS: &[(&str, &str)] = &[
    ("home_dir", "main folder: packages are installed there, and its Songs folder is in the library (\"\" = the app's own; restart the app after changing)"),
    ("song_dirs", "song folders, one path per line (rescan in the app after changing)"),
    ("soundfont", "path of the default SoundFont (.sf2)"),
    ("engine", "JSON: synth mixer, instrument groups, mixer profiles, extra SoundFonts, MIDI out (read it with `get engine` first, edit, then set it back)"),
    ("vst_plugins", "JSON list of the VST2 effect plugins to choose from: path, name, vendor (`ultra-karaoke vst-info <file>` prints one)"),
    ("audio_device", "audio output device name (\"\" = system default)"),
    ("latency_ms", "audio buffer in ms, 0-500 (0 = automatic)"),
    ("midi_in", "MIDI input port name (\"\" = none)"),
    ("lang_en", "1 = English UI, 0 = Thai"),
    ("auto_next", "1/0: play the next queued song automatically"),
    ("keep_played", "1/0: keep played songs in the queue"),
    ("overlay_secs", "seconds before the search box and queue hide, 2-30"),
    ("genre_profiles", "JSON: the mixer profile songs of a genre play with, like {\"isan\":\"my profile\"}; genres: lukthung isan lukkrung pop rock dance hiphop life jazz intl chinese indian"),
    ("search_order", "song types listed first in search results, best first: VIDEO,MP3,MIDI or part of it (\"\" = by code only)"),
    ("yt_enabled", "1/0: search karaoke on YouTube"),
    ("remote", "1/0: let the Android remote control the player over the local network (the PIN is in the app, F12)"),
    ("medley_bpm", "medley tempo, 40-240"),
    ("rhythm_on", "1/0: play a drum rhythm instead of the songs' own drums"),
    ("rhythm", "which rhythm, as its position in `rhythms`, from 0"),
    ("rhythms", "JSON list of drum rhythms: name, bars, bpm, kit, vol, hits [tick (480 per beat), GM drum note, velocity], fills (4 one-bar lists of hits)"),
    ("update_on_start", "1/0: check for a new version when the app starts"),
    ("on_top", "1/0: main window always on top"),
    ("second_screen", "1/0: show lyrics on a second screen"),
    ("share", "1/0: let browsers on the local network watch the stage (http://<this computer>:47811)"),
    ("show_clock", "1/0: show the clock"),
    ("show_vu", "1/0: show the VU meter"),
    ("show_progress", "1/0: show the progress bar at the bottom"),
    ("vu_hold", "VU peak hold in seconds, 0-10"),
    ("bg_path", "background image or HTML file, or folder of them (\"\" = none)"),
    ("bg_secs", "seconds per background image, 3-600"),
    ("lyric_font", "lyric font family (\"\" = the app's own, Noto Sans Thai)"),
    ("lyric_scale", "lyric size, 0.5-2.0"),
    ("lyric_lines", "lyric lines on screen, 1-2"),
    ("lyric_align", "lyric alignment, 0-3"),
    ("lyric_fill", "lyric color, hex #RRGGBB"),
    ("lyric_outline", "lyric outline color, hex #RRGGBB"),
    ("lyric_sung_fill", "sung lyric color, hex #RRGGBB"),
    ("lyric_sung_outline", "sung lyric outline color, hex #RRGGBB"),
    ("lock_bass", "GM program 0-127 forced on bass (\"\" = off)"),
    ("lock_drums", "drum kit 0-127 forced on drums (\"\" = off)"),
    ("lock_melody", "GM program 0-127 forced on the melody (\"\" = off)"),
    ("lock_snare", "snare note 0-127 forced (\"\" = off)"),
    ("synth_separate", "1/0: synth mixer in its own window"),
    ("synth_keep", "1/0: keep the current mixer profile when the song changes"),
    ("synth_on_top", "1/0: synth mixer window always on top"),
];

const USAGE: &str = "usage: ultra-karaoke [song files...]    open the player; the files are queued and played
       ultra-karaoke settings <command>  read and change settings (`settings --help` lists the commands)
       ultra-karaoke vst-info <file>     print the VST plugins in a file as JSON
       ultra-karaoke --debug             open the player and log what it does (Windows: to %APPDATA%\\ultra-karaoke\\debug.log)
       ultra-karaoke --help              show this help

Two more programs come with it and can be used from a shell too:
  ultra-karaoke-utils --help    make a karaoke song: download, lyrics, remove the vocals, time the words, save to the library
  ultra-karaoke-video --help    export a song of the library as a video: find it, choose a part and a background";

const HELP: &str = "usage: ultra-karaoke settings <command>
  keys                         list every key and its format
  list                         all settings as JSON (same format as export)
  get <key>                    print one value
  set <key> <value>            change one value (value \"-\" reads stdin); prints the value stored
  song-profile <song> [name]   show or set the mixer profile tied to a song file (\"\" = default)
  export <file.json>           write all settings to a file
  import <file.json>           read settings from a file
A running Ultra Karaoke picks up changes within a second.";

/// Handles `--help`, `settings …` and `vst-info`, and returns the exit code; `None` when args are not a CLI command.
pub fn run(args: &[String]) -> Option<i32> {
    if matches!(args.first().map(String::as_str), Some("--help" | "-h")) {
        println!("{USAGE}");
        return Some(0);
    }
    if let [cmd, path] = args
        && cmd == "vst-info"
    {
        // the plugin scan runs this in a process of its own, see `vst::scan`
        return Some(crate::vst::probe(path).map_or_else(|e| { println!("{e}"); 2 }, |()| 0));
    }
    if args.first().map(String::as_str) != Some("settings") {
        return None;
    }
    let dir = library::data_dir();
    let _ = std::fs::create_dir_all(&dir);
    let res = library::open(&dir.join("library.db")).map_err(|e| e.to_string()).and_then(|mut db| cmd(&mut db, &args[1..]));
    Some(match res {
        Ok(out) => {
            if !out.is_empty() {
                println!("{out}");
            }
            0
        }
        Err(e) => {
            eprintln!("{e}");
            2
        }
    })
}

fn cmd(db: &mut Connection, args: &[String]) -> Result<String, String> {
    let a: Vec<&str> = args.iter().map(String::as_str).collect();
    match a.as_slice() {
        [] | ["help" | "--help" | "-h"] => Ok(HELP.into()),
        ["keys"] => Ok(KEYS.iter().map(|(k, d)| format!("{k:<20} {d}")).collect::<Vec<_>>().join("\n")),
        ["list"] => library::export_settings(db, &library::ALL_PARTS).map_err(|e| e.to_string()),
        ["get", key] => {
            known(key)?;
            Ok(show(db, key))
        }
        ["set", key, value] => {
            known(key)?;
            let value = if *value == "-" {
                let mut s = String::new();
                std::io::stdin().read_to_string(&mut s).map_err(|e| e.to_string())?;
                s
            } else {
                value.to_string()
            };
            if *key == "engine" {
                serde_json::from_str::<EngineCfg>(&value).map_err(|e| format!("engine: invalid JSON: {e}"))?;
            }
            if *key == "vst_plugins" {
                serde_json::from_str::<Vec<crate::vst::VstInfo>>(&value).map_err(|e| format!("vst_plugins: invalid JSON: {e}"))?;
            }
            if *key == "rhythms" {
                crate::rhythm::parse(&value).map_err(|e| format!("rhythms: invalid JSON: {e}"))?;
            }
            let value = value.trim_end_matches('\n');
            set_setting(db, key, value);
            Prefs::load(db).save(db); // stores clamped/normalized values, so `show` prints what the app will use
            bump(db);
            let stored = show(db, key);
            if !matches!(*key, "engine" | "rhythms") && !same(&stored, value) {
                eprintln!("note: \"{value}\" was out of range or invalid; stored \"{stored}\"");
            }
            Ok(stored)
        }
        ["song-profile", song] => Ok(library::song_profile(db, song)),
        ["song-profile", song, name] => {
            let profiles = Prefs::load(db).engine.profiles;
            if !name.is_empty() && !profiles.iter().any(|p| p.name == *name) {
                let names: Vec<_> = profiles.iter().map(|p| p.name.as_str()).collect();
                return Err(format!("no mixer profile \"{name}\" (have: {})", names.join(", ")));
            }
            library::set_song_profile(db, song, name);
            bump(db);
            Ok(String::new())
        }
        ["export", file] => {
            let j = library::export_settings(db, &library::ALL_PARTS).map_err(|e| e.to_string())?;
            std::fs::write(file, j).map_err(|e| e.to_string())?;
            Ok(String::new())
        }
        ["import", file] => {
            let j = std::fs::read_to_string(file).map_err(|e| e.to_string())?;
            let missing = library::import_settings(db, &j, &library::ALL_PARTS)?;
            Prefs::load(db).save(db);
            bump(db);
            Ok(if missing.is_empty() { String::new() } else { format!("SoundFonts not found: {}", missing.join(", ")) })
        }
        _ => Err(HELP.into()),
    }
}

/// Same value once formatting is ignored ("ff0000" = "#ff0000", "1.50" = "1.5").
fn same(stored: &str, given: &str) -> bool {
    let (a, b) = (stored.trim_start_matches('#'), given.trim().trim_start_matches('#'));
    a.eq_ignore_ascii_case(b) || a.parse::<f64>().ok().is_some_and(|x| b.parse::<f64>().ok() == Some(x))
}

fn known(key: &str) -> Result<(), String> {
    if KEYS.iter().any(|(k, _)| *k == key) { Ok(()) } else { Err(format!("unknown key \"{key}\"; run `ultra-karaoke settings keys`")) }
}

/// The value as the app will read it; `engine` pretty-printed.
fn show(db: &Connection, key: &str) -> String {
    if key == "engine" {
        return serde_json::to_string_pretty(&Prefs::load(db).engine).unwrap_or_default();
    }
    get_setting(db, key)
}

fn bump(db: &Connection) {
    let rev = get_setting(db, "settings_rev").parse::<u64>().unwrap_or(0) + 1;
    set_setting(db, "settings_rev", &rev.to_string());
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(db: &mut Connection, a: &[&str]) -> Result<String, String> {
        cmd(db, &a.iter().map(|s| s.to_string()).collect::<Vec<_>>())
    }

    #[test]
    fn help_does_not_open_the_player() {
        assert_eq!(super::run(&["--help".into()]), Some(0));
        assert_eq!(super::run(&["-h".into()]), Some(0));
        assert_eq!(super::run(&["song.emk".into()]), None);
        let mut db = library::open(std::path::Path::new(":memory:")).unwrap();
        assert_eq!(run(&mut db, &["--help"]).unwrap(), HELP);
    }

    #[test]
    fn set_get_validate() {
        let mut db = library::open(std::path::Path::new(":memory:")).unwrap();
        assert_eq!(run(&mut db, &["set", "lyric_lines", "5"]).unwrap(), "2"); // clamped
        assert_eq!(get_setting(&db, "settings_rev"), "1");
        assert!(run(&mut db, &["set", "nope", "1"]).is_err());
        assert!(run(&mut db, &["set", "engine", "{broken"]).is_err());
        assert!(run(&mut db, &["set", "rhythms", "{broken"]).is_err());
        let engine = run(&mut db, &["get", "engine"]).unwrap();
        assert!(run(&mut db, &["set", "engine", &engine]).is_ok());
        assert!(run(&mut db, &["song-profile", "/a.emk", "ไม่มีโปรไฟล์นี้"]).is_err());
        assert!(!run(&mut db, &["list"]).unwrap().contains("settings_rev"));
        assert!(same("#ff0000", "FF0000") && same("1.5", "1.50") && !same("2", "9"));
    }
}
