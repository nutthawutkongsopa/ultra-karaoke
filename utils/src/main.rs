//! Ultra Karaoke Utils: make karaoke songs (vocal removal, Thai word splitting, lyric timing).
//! With no arguments, or a file, it opens the window; anything else is a command, see `cli`.

#![cfg_attr(windows, windows_subsystem = "windows")]
mod align;
#[path = "../../src/args.rs"]
mod args;
mod audio;
#[path = "../../src/browser.rs"]
#[allow(dead_code)]
mod browser;
#[path = "../../src/codes.rs"]
mod codes;
mod cli;
mod cut;
#[path = "../../src/emk.rs"]
#[allow(dead_code)]
mod emk;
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
#[path = "../../src/scene_pick.rs"]
mod scene_pick;
#[path = "../../src/scenes.rs"]
#[allow(dead_code)]
mod scenes;
mod save;
mod separate;
mod show;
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

use std::path::PathBuf;

/// The player's data folder, shared so both apps sit side by side.
pub fn data_dir() -> PathBuf {
    let base = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("XDG_DATA_HOME").map(PathBuf::from))
        .unwrap_or_else(|| PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".local/share"));
    base.join("ultra-karaoke")
}

fn config_path() -> PathBuf {
    data_dir().join("utils.txt")
}

/// What the window remembered under this name.
fn setting(name: &str) -> Option<String> {
    let config = std::fs::read_to_string(config_path()).ok()?;
    config.lines().find_map(|l| l.strip_prefix(name)?.strip_prefix('=')).map(str::to_string)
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
    } else if let Err(e) = cli::run(&args) {
        eprintln!("\n{e}");
        std::process::exit(1);
    }
}
