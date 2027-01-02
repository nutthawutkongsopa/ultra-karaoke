//! Ultra Karaoke Video: find a song in the player's library and export it as a karaoke video.
//! With no arguments it opens the window; anything else is a command, see `cli`.

#![cfg_attr(windows, windows_subsystem = "windows")]
// the player's song loading, compiled in as it is
#![allow(dead_code)]

#[path = "../../src/args.rs"]
mod args;
#[path = "../../utils/src/audio.rs"]
mod audio;
#[path = "../../src/browser.rs"]
#[allow(dead_code)]
mod browser;
mod cli;
#[path = "../../src/codes.rs"]
mod codes;
#[path = "../../src/dbf.rs"]
mod dbf;
#[path = "../../src/emk.rs"]
mod emk;
#[path = "../../src/engine.rs"]
mod engine;
#[path = "../../src/fx.rs"]
mod fx;
#[path = "../../src/genre.rs"]
mod genre;
#[path = "../../src/gm.rs"]
mod gm;
#[path = "../../src/i18n.rs"]
mod i18n;
#[path = "../../src/icons.rs"]
mod icons;
#[path = "../../src/library.rs"]
mod library;
mod listen;
#[path = "../../src/lyrics.rs"]
mod lyrics;
#[path = "../../src/media.rs"]
mod media;
#[path = "../../src/ncn.rs"]
mod ncn;
#[path = "../../utils/src/motion.rs"]
mod motion;
#[path = "../../utils/src/page.rs"]
mod page;
#[path = "../../src/player.rs"]
mod player;
#[path = "../../src/prefs.rs"]
mod prefs;
#[path = "../../src/module.rs"]
mod module;
#[path = "../../src/raster.rs"]
mod raster;
#[path = "../../src/rhythm.rs"]
mod rhythm;
#[path = "../../src/scene_pick.rs"]
mod scene_pick;
#[path = "../../src/scenes.rs"]
mod scenes;
#[path = "../../utils/src/show.rs"]
mod show;
#[path = "../../src/spectrum.rs"]
#[allow(dead_code)]
mod spectrum;
#[path = "../../src/theme.rs"]
mod theme;
mod ui;
#[path = "../../utils/src/video.rs"]
mod video;
#[path = "../../src/vst.rs"]
mod vst;
#[path = "../../src/vst2.rs"]
mod vst2;
#[path = "../../src/vst3_host.rs"]
mod vst3_host;
#[path = "../../src/ytdlp.rs"]
mod ytdlp;
#[path = "../../src/zipfile.rs"]
mod zipfile;

use library::data_dir;

fn main() -> eframe::Result {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() {
        return ui::run();
    }
    if let Err(e) = cli::run(&args) {
        eprintln!("\n{e}");
        std::process::exit(1);
    }
    Ok(())
}
