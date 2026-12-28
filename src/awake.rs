//! Keeps the screen on while the player's window is the active one. (Android: a window flag set by the activity.)

use std::sync::mpsc::{Sender, channel};

/// Starts the thread that talks to the system; send it whether the screen must stay on.
/// A thread of its own because a slow session bus must not stop the picture, and Windows ties the request to one.
pub fn start() -> Sender<bool> {
    let (tx, rx) = channel();
    std::thread::spawn(move || {
        #[cfg(windows)]
        for on in rx {
            use windows_sys::Win32::System::Power::*;
            let want = if on { ES_DISPLAY_REQUIRED | ES_SYSTEM_REQUIRED } else { 0 };
            if unsafe { SetThreadExecutionState(ES_CONTINUOUS | want) } == 0 {
                log::warn!("cannot keep the screen on");
            }
        }
        #[cfg(target_os = "linux")]
        {
            let mut _held = None; // the desktop lets go when the connection closes
            for on in rx {
                _held = if on { inhibit().inspect_err(|e| log::warn!("cannot keep the screen on: {e}")).ok() } else { None };
            }
        }
        #[cfg(not(any(windows, target_os = "linux")))]
        drop(rx);
    });
    tx
}

#[cfg(target_os = "linux")]
fn inhibit() -> zbus::Result<zbus::blocking::Connection> {
    let bus = zbus::blocking::Connection::session()?;
    let name = "org.freedesktop.ScreenSaver";
    bus.call_method(Some(name), "/org/freedesktop/ScreenSaver", Some(name), "Inhibit", &("Ultra Karaoke", "Karaoke"))?;
    Ok(bus)
}
