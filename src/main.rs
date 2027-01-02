#![cfg_attr(windows, windows_subsystem = "windows")]
mod app;
mod awake;
mod browser;
mod cli;
mod codes;
mod dbf;
mod debug;
mod direct;
mod i18n;
mod icons;
mod level;
mod emk;
mod engine;
mod fx;
mod fx_ui;
mod genre;
mod gm;
mod library;
mod mixer_ui;
mod lyrics;
mod media;
mod ncn;
mod package;
mod player;
mod module;
mod prefs;
mod raster;
mod remote;
mod rhythm;
mod scene_pick;
mod scenes;
mod film;
mod share;
mod tags;
mod spectrum;
mod theme;
mod update;
mod vst;
mod vst2;
mod vst3_host;
mod wallpaper;
mod youtube;
mod ytcache;
mod ytdlp;
mod zipfile;

use library::data_dir;

fn main() -> eframe::Result {
    if let Some(code) = cli::run(&std::env::args().skip(1).collect::<Vec<_>>()) {
        std::process::exit(code);
    }
    if std::env::args_os().any(|a| a == "--debug") {
        debug::start();
    }
    let viewport = egui::ViewportBuilder::default()
        .with_title("Ultra Karaoke")
        .with_app_id("ultra-karaoke") // matches the .desktop file, so Linux desktops show its icon
        .with_icon(eframe::icon_data::from_png_bytes(include_bytes!("../assets/app-icon.png")).unwrap_or_default())
        .with_inner_size([1280.0, 760.0]);
    theme::run_native("Ultra Karaoke", viewport, |cc| {
        log::info!("window ready");
        Ok(Box::new(app::App::new(cc)))
    })
}
