//! Entry point of the Android app (the ultra-karaoke-mobile repo): the desktop player's code, started by NativeActivity.

#![cfg(target_os = "android")]
// VST plugins and the updater's desktop half are compiled in but have no way to run here
#![allow(dead_code)]

mod app;
mod dbf;
mod emk;
mod engine;
mod fx;
mod fx_ui;
mod gm;
mod i18n;
mod icons;
mod library;
mod lyrics;
mod media;
mod mixer_ui;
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

use std::sync::atomic::{AtomicBool, Ordering};
use winit::platform::android::activity::AndroidApp;

/// Runs on a TV: watched from afar and worked with a remote.
pub static IS_TV: AtomicBool = AtomicBool::new(false);

/// `MainActivity.left`: another app came to the front.
#[unsafe(no_mangle)]
extern "system" fn Java_io_github_nutthawutkongsopa_ultrakaraoke_player_MainActivity_left(_env: *mut std::ffi::c_void, _activity: *mut std::ffi::c_void) {
    app::pause_all();
}

#[unsafe(no_mangle)]
fn android_main(android: AndroidApp) {
    rfd::set_app(android.clone());
    if let Some((kind, name)) = rfd::activity("device", &[]).as_deref().and_then(|s| s.split_once('\n')) {
        IS_TV.store(kind == "tv", Ordering::Relaxed);
        // SAFETY: as below. The phone remote lists the player under this name.
        unsafe { std::env::set_var("COMPUTERNAME", name) };
    }
    if let Some(dir) = android.internal_data_path() {
        // SAFETY: nothing else runs yet that reads the environment.
        unsafe {
            std::env::set_var("XDG_DATA_HOME", &dir);
            std::env::set_var("TMPDIR", &dir); // `std::env::temp_dir` is not writable for an app
        }
    }
    let opts = eframe::NativeOptions { android_app: Some(android), ..Default::default() };
    if let Err(e) = eframe::run_native("Ultra Karaoke", opts, Box::new(|cc| {
        cc.egui_ctx.set_embed_viewports(true); // there is only the one window
        Ok(Box::new(app::App::new(cc)))
    })) {
        eprintln!("eframe: {e}");
    }
    // Android keeps the process after the window closes, and a second start would meet the old statics
    std::process::exit(0);
}
