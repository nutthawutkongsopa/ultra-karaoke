//! Ultra Karaoke Video: find a song in the player's library and export it as a karaoke video.

#![cfg_attr(windows, windows_subsystem = "windows")]
// the player's song loading, compiled in as it is
#![allow(dead_code)]

#[path = "../../utils/src/audio.rs"]
mod audio;
#[path = "../../src/browser.rs"]
#[allow(dead_code)]
mod browser;
#[path = "../../src/codes.rs"]
mod codes;
#[path = "../../utils/src/backdrop.rs"]
mod backdrop;
#[path = "../../src/dbf.rs"]
mod dbf;
#[path = "../../src/emk.rs"]
mod emk;
#[path = "../../src/engine.rs"]
mod engine;
#[path = "../../src/forest.rs"]
mod forest;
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
#[path = "../../src/scenes.rs"]
mod scenes;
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

fn main() -> eframe::Result {
    ui::run()
}
