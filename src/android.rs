//! Entry point of the Android app (the ultra-karaoke-mobile repo): the desktop player's code, started by NativeActivity.

#![cfg(target_os = "android")]
// VST plugins and the updater's desktop half are compiled in but have no way to run here
#![allow(dead_code)]

mod app;
mod codec;
mod codes;
mod dbf;
mod direct;
mod emk;
mod engine;
mod film;
mod fx;
mod fx_ui;
mod genre;
mod gm;
mod i18n;
mod icons;
mod level;
mod library;
mod lyrics;
mod media;
mod mixer_ui;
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
mod share;
mod spectrum;
mod stage_gl;
mod tags;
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
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use winit::application::ApplicationHandler;
use winit::dpi::PhysicalSize;
use winit::event::{DeviceEvent, DeviceId, StartCause, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::keyboard::{Key, NamedKey};
use winit::platform::android::EventLoopBuilderExtAndroid;
use winit::platform::android::activity::AndroidApp;
use winit::window::WindowId;

/// Runs on a TV: watched from afar and worked with a remote.
pub static IS_TV: AtomicBool = AtomicBool::new(false);

/// `MainActivity.left`: another app came to the front; `keep`: the song goes on.
#[unsafe(no_mangle)]
extern "system" fn Java_io_github_nutthawutkongsopa_ultrakaraoke_player_MainActivity_left(_env: *mut std::ffi::c_void, _class: *mut std::ffi::c_void, keep: u8) {
    app::left(keep != 0);
}

/// `MainActivity.command`: a button of the notification or a headset.
#[unsafe(no_mangle)]
extern "system" fn Java_io_github_nutthawutkongsopa_ultrakaraoke_player_MainActivity_command(_env: *mut std::ffi::c_void, _class: *mut std::ffi::c_void, what: i32) {
    app::command(what);
}

/// `MainActivity.pip`: the window is a small one above other apps, or no longer.
#[unsafe(no_mangle)]
extern "system" fn Java_io_github_nutthawutkongsopa_ultrakaraoke_player_MainActivity_pip(_env: *mut std::ffi::c_void, _class: *mut std::ffi::c_void, on: u8) {
    app::PIP.store(on != 0, Ordering::Relaxed);
}

/// eframe's window, with the keys of a TV remote that egui has no name for and would drop,
/// and the app going on while there is no window.
struct Window<'a> {
    eframe: eframe::EframeWinitApplication<'a>,
    app: app::Hosted,
    /// There is no window: the last time there was a reason to go on.
    hidden: Option<Instant>,
    /// The window's size as eframe last heard.
    size: PhysicalSize<u32>,
    /// When the small window above other apps is drawn next.
    next: Instant,
}

impl ApplicationHandler<eframe::UserEvent> for Window<'_> {
    fn window_event(&mut self, event_loop: &ActiveEventLoop, id: WindowId, mut event: WindowEvent) {
        if let WindowEvent::KeyboardInput { event: key, .. } = &mut event {
            match key.logical_key {
                Key::Named(NamedKey::MediaPlay) => key.logical_key = Key::Named(NamedKey::F5), // play, or go on
                Key::Named(NamedKey::MediaPause) => key.logical_key = Key::Named(NamedKey::MediaPlayPause),
                _ => {}
            }
        }
        self.eframe.window_event(event_loop, id, event);
    }
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        self.app.show();
        self.hidden = None;
        self.eframe.resumed(event_loop);
    }
    fn suspended(&mut self, event_loop: &ActiveEventLoop) {
        self.app.hide(); // the GL context is still there
        self.hidden = Some(Instant::now());
        self.eframe.suspended(event_loop);
    }
    fn new_events(&mut self, event_loop: &ActiveEventLoop, cause: StartCause) {
        self.eframe.new_events(event_loop, cause);
    }
    fn user_event(&mut self, event_loop: &ActiveEventLoop, event: eframe::UserEvent) {
        self.eframe.user_event(event_loop, event);
    }
    fn device_event(&mut self, event_loop: &ActiveEventLoop, id: DeviceId, event: DeviceEvent) {
        self.eframe.device_event(event_loop, id, event);
    }
    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        self.eframe.about_to_wait(event_loop);
        if let Some(since) = &mut self.hidden {
            if app::kept() {
                *since = Instant::now();
            }
            // a while longer: Java says a moment after the window is gone whether to go on, and winit does not
            // wake for that; at the end the phone remote still has to hear of it
            let on = since.elapsed() < Duration::from_secs(5);
            if on {
                self.app.run_hidden();
            }
            event_loop.set_control_flow(if on { ControlFlow::wait_duration(Duration::from_millis(100)) } else { ControlFlow::Wait });
            return;
        }
        // winit counts a window that is seen but not in front as asleep: it tells neither its new size nor to draw it
        let size = event_loop.primary_monitor().map(|m| m.size()).unwrap_or_default();
        if size != self.size && size.width > 0 && size.height > 0 {
            self.size = size;
            self.eframe.window_event(event_loop, WindowId::dummy(), WindowEvent::Resized(size));
        }
        if app::PIP.load(Ordering::Relaxed) {
            let now = Instant::now();
            if now >= self.next {
                self.next = now + Duration::from_millis(16);
                self.eframe.window_event(event_loop, WindowId::dummy(), WindowEvent::RedrawRequested);
            }
            event_loop.set_control_flow(ControlFlow::WaitUntil(self.next));
        }
    }
    fn exiting(&mut self, event_loop: &ActiveEventLoop) {
        self.eframe.exiting(event_loop);
    }
    fn memory_warning(&mut self, event_loop: &ActiveEventLoop) {
        self.eframe.memory_warning(event_loop);
    }
}

/// `eframe::run_native`, but through `Window`.
fn run(android: AndroidApp, opts: eframe::NativeOptions) -> Result<(), winit::error::EventLoopError> {
    let event_loop = EventLoop::<eframe::UserEvent>::with_user_event().with_android_app(android).build()?;
    let app = app::Hosted::default();
    let hosted = app.clone();
    let eframe = eframe::create_native("Ultra Karaoke", opts, Box::new(move |cc| {
        cc.egui_ctx.set_embed_viewports(true); // there is only the one window
        hosted.set(app::App::new(cc), cc.egui_ctx.clone());
        Ok(Box::new(hosted))
    }), &event_loop);
    event_loop.run_app(&mut Window { eframe, app, hidden: None, size: PhysicalSize::default(), next: Instant::now() })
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
    let opts = eframe::NativeOptions { android_app: Some(android.clone()), ..Default::default() };
    if let Err(e) = run(android, opts) {
        eprintln!("event loop: {e}");
    }
    // Android keeps the process after the window closes, and a second start would meet the old statics
    std::process::exit(0);
}
