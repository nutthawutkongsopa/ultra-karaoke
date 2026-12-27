#![cfg_attr(windows, windows_subsystem = "windows")]
mod app;
mod cli;
mod dbf;
mod i18n;
mod icons;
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
mod player;
mod prefs;
mod remote;
mod rhythm;
mod tags;
mod theme;
mod update;
mod vst;
mod vst2;
mod vst3_host;
mod youtube;
mod ytcache;
mod zipfile;

fn main() -> eframe::Result {
    if let Some(code) = cli::run(&std::env::args().skip(1).collect::<Vec<_>>()) {
        std::process::exit(code);
    }
    let opts = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Ultra Karaoke")
            .with_app_id("ultra-karaoke") // matches the .desktop file, so Linux desktops show its icon
            .with_icon(eframe::icon_data::from_png_bytes(include_bytes!("../assets/app-icon.png")).unwrap_or_default())
            .with_inner_size([1280.0, 760.0]),
        ..Default::default()
    };
    eframe::run_native("Ultra Karaoke", opts, Box::new(|cc| Ok(Box::new(app::App::new(cc)))))
}
