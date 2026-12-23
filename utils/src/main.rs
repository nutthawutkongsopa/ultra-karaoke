//! Ultra Karaoke Utils: make karaoke songs (vocal removal, Thai word splitting, lyric timing).
//! With no arguments it opens the window; `split`, `separate` and `align` run one step headless.

#![cfg_attr(windows, windows_subsystem = "windows")]
mod align;
mod audio;
#[path = "../../src/emk.rs"]
#[allow(dead_code)]
mod emk;
#[path = "../../src/lyrics.rs"]
#[allow(dead_code)]
mod lyrics;
mod library;
mod models;
#[path = "../../src/media.rs"]
#[allow(dead_code)]
mod media;
#[path = "../../src/ncn.rs"]
#[allow(dead_code)]
mod ncn;
mod project;
mod separate;
#[path = "../../src/theme.rs"]
#[allow(dead_code)]
mod theme;
mod ui;
#[allow(dead_code)] // the video app uses all of it
mod video;
mod words;
mod workfile;

use std::path::{Path, PathBuf};

/// The player's data folder, shared so both apps sit side by side.
pub fn data_dir() -> PathBuf {
    let base = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("XDG_DATA_HOME").map(PathBuf::from))
        .unwrap_or_else(|| PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".local/share"));
    base.join("ultra-karaoke")
}

fn show(label: &str, done: f32) {
    eprint!("\r{label} {:3.0}%   ", done * 100.0);
}

fn cli(args: &[String]) -> Result<(), String> {
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match args[..] {
        ["split", text] => println!("{}", words::Splitter::new(&show)?.split(text)?),
        ["separate", input, out, ref flags @ ..] if flags.iter().all(|f| matches!(*f, "--best" | "--keep-chorus")) => {
            let model = if flags.contains(&"--best") { separate::Model::Best } else { separate::Model::Fast };
            let mix = separate::planar(&audio::decode(Path::new(input), 44100, 2)?);
            let (inst, vocals) = separate::separate(model, &mix, !flags.contains(&"--keep-chorus"), &show)?;
            audio::encode(&separate::interleave(&inst), &Path::new(out).join("instrumental.mp3"))?;
            audio::encode(&separate::interleave(&vocals), &Path::new(out).join("vocals.mp3"))?;
        }
        ["align", vocals, lyrics] => {
            let text = std::fs::read_to_string(lyrics).map_err(|e| e.to_string())?;
            let text = words::Splitter::new(&show)?.split(&text)?;
            let (_, words) = project::words_of(&text);
            let names: Vec<String> = words.iter().map(|w| w.text.clone()).collect();
            let spans = align::align(&audio::decode(Path::new(vocals), 16000, 1)?, &names, &show)?;
            eprintln!();
            for (w, (a, b)) in words.iter().zip(spans) {
                println!("{a:7.2} {b:7.2}  {}", w.text);
            }
        }
        _ => return Err("usage: ultra-karaoke-utils [split <text> | separate <audio> <out dir> [--best] [--keep-chorus] | align <vocals> <lyrics.txt>]".into()),
    }
    eprintln!();
    Ok(())
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    // a single existing file opens in the window, anything else is a command
    let file = args.first().map(PathBuf::from).filter(|p| args.len() == 1 && p.is_file());
    if args.is_empty() || file.is_some() {
        if let Err(e) = ui::run(file) {
            eprintln!("{e}");
            std::process::exit(1);
        }
    } else if let Err(e) = cli(&args) {
        eprintln!("\n{e}");
        std::process::exit(1);
    }
}
