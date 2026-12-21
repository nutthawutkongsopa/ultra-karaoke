#![cfg_attr(windows, windows_subsystem = "windows")]
mod app;
mod dbf;
mod i18n;
mod icons;
mod emk;
mod engine;
mod fx;
mod fx_ui;
mod gm;
mod library;
mod mixer_ui;
mod lyrics;
mod ncn;
mod player;
mod prefs;
mod theme;
mod update;

fn main() -> eframe::Result {
    #[allow(unused_mut)]
    let mut opts = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_title("Ultra Karaoke").with_inner_size([1280.0, 760.0]),
        ..Default::default()
    };
    // Linux: prefer X11 (XWayland under a Wayland desktop) — Wayland gives apps no "always on top"
    // and won't raise new windows (synth mixer, second screen). UK_WAYLAND=1 keeps native Wayland.
    #[cfg(target_os = "linux")]
    if std::env::var_os("DISPLAY").is_some() && std::env::var_os("UK_WAYLAND").is_none() {
        opts.event_loop_builder = Some(Box::new(|b| {
            use winit::platform::x11::EventLoopBuilderExtX11;
            b.with_x11();
        }));
    }
    eframe::run_native("Ultra Karaoke", opts, Box::new(|cc| Ok(Box::new(app::App::new(cc)))))
}
