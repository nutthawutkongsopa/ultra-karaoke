//! Ultra Karaoke Utils: make karaoke songs (vocal removal, Thai word splitting, lyric timing).
//! With no arguments it opens the window; `split`, `separate`, `align`, `youtube` and `cut` run one step headless.

#![cfg_attr(windows, windows_subsystem = "windows")]
mod align;
mod audio;
// their previews are only in Ultra Karaoke Video
#[allow(dead_code)]
mod backdrop;
#[path = "../../src/browser.rs"]
#[allow(dead_code)]
mod browser;
#[path = "../../src/codes.rs"]
mod codes;
mod cut;
#[path = "../../src/emk.rs"]
#[allow(dead_code)]
mod emk;
#[path = "../../src/forest.rs"]
mod forest;
#[path = "../../src/i18n.rs"]
#[allow(dead_code)]
mod i18n;
#[path = "../../src/lyrics.rs"]
#[allow(dead_code)]
mod lyrics;
mod library;
mod lrclib;
mod models;
#[allow(dead_code)]
mod motion;
#[path = "../../src/media.rs"]
#[allow(dead_code)]
mod media;
#[path = "../../src/ncn.rs"]
#[allow(dead_code)]
mod ncn;
#[allow(dead_code)]
mod page;
mod prepare;
mod project;
#[path = "../../src/module.rs"]
mod module;
#[path = "../../src/raster.rs"]
mod raster;
#[path = "../../src/scenes.rs"]
#[allow(dead_code)]
mod scenes;
mod separate;
#[path = "../../src/spectrum.rs"]
#[allow(dead_code)]
mod spectrum;
#[path = "../../src/theme.rs"]
#[allow(dead_code)]
mod theme;
mod ui;
#[allow(dead_code)] // the video app uses all of it
mod video;
mod words;
mod workfile;
mod youtube;
#[path = "../../src/ytdlp.rs"]
#[allow(dead_code)]
mod ytdlp;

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
        ["youtube", link, dir, ref flags @ ..] if flags.iter().all(|f| *f == "--video") => {
            let url = youtube::clip_link(link).ok_or("ลิงก์นี้ไม่ใช่คลิปของ YouTube")?;
            println!("{}", youtube::download(&url, !flags.is_empty(), Path::new(dir), &show)?.path.display());
        }
        ["cut", input, out, ref parts @ ..] if !parts.is_empty() => {
            let (input, out) = (Path::new(input), Path::new(out));
            let ext = if project::Kind::of(input) == Some(project::Kind::Video) { "mp4" } else { "mp3" };
            if out.extension().is_none_or(|e| e != ext) || out.exists() {
                return Err(format!("ไฟล์ที่ได้ต้องเป็น .{ext} และยังไม่มีอยู่: {}", out.display()));
            }
            let total = cut::peaks(input)?.len() as f64 / 100.0;
            let mut cuts = Vec::new();
            for p in parts {
                let ends = p.split_once('-').and_then(|(a, b)| Some((prepare::seconds(a)?, if b.is_empty() { total } else { prepare::seconds(b)? })));
                cut::add(&mut cuts, ends.ok_or(format!("ไม่เข้าใจช่วง {p} (เช่น 0-0:12.5 หรือ 3:40-)"))?, total);
            }
            cut::write(input, &cut::kept(&cuts, total), total, out, &show)?;
        }
        _ => return Err("usage: ultra-karaoke-utils [youtube <link> <dir> [--video] | cut <song> <out> <from-to>... | split <text> | separate <audio> <out dir> [--best] [--keep-chorus] | align <vocals> <lyrics.txt>]".into()),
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
