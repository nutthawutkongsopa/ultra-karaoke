//! `--debug`: says what the program does as it starts, and why it died. On Windows, which gives a
//! window program no console, it all goes into `debug.log` in the data folder.

struct Stderr;

impl log::Log for Stderr {
    fn enabled(&self, m: &log::Metadata) -> bool {
        // the graphics libraries tell a lot about every frame
        m.level() <= log::Level::Info || m.target().starts_with("eframe")
    }
    fn log(&self, r: &log::Record) {
        if self.enabled(r.metadata()) {
            eprintln!("{} {:5} {}: {}", chrono::Local::now().format("%H:%M:%S%.3f"), r.level(), r.target(), r.args());
        }
    }
    fn flush(&self) {}
}

/// Call before any other thread runs: it sets an environment variable.
pub fn start() {
    unsafe { std::env::set_var("RUST_BACKTRACE", "1") };
    #[cfg(windows)]
    windows::start();
    let _ = log::set_logger(&Stderr);
    log::set_max_level(log::LevelFilter::Debug);
    log::info!("Ultra Karaoke {} {} {}", env!("CARGO_PKG_VERSION"), std::env::consts::OS, std::env::consts::ARCH);
    log::info!("{:?}", std::env::args_os().collect::<Vec<_>>());
    log::info!("program {:?}, data {}", std::env::current_exe(), crate::library::data_dir().display());
}

#[cfg(windows)]
mod windows {
    use std::os::windows::io::IntoRawHandle;
    use windows_sys::Win32::System::Console::{ATTACH_PARENT_PROCESS, AttachConsole, STD_ERROR_HANDLE, SetStdHandle};
    use windows_sys::Win32::System::Diagnostics::Debug::{EXCEPTION_CONTINUE_SEARCH, EXCEPTION_POINTERS, SetUnhandledExceptionFilter};
    use windows_sys::Win32::System::LibraryLoader::{GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT, GetModuleFileNameW, GetModuleHandleExW};

    pub fn start() {
        let dir = crate::library::data_dir();
        let path = dir.join("debug.log");
        let file = std::fs::create_dir_all(&dir).and_then(|()| std::fs::File::create(&path));
        // started from a command prompt: say there where to look
        if unsafe { AttachConsole(ATTACH_PARENT_PROCESS) } != 0
            && let Ok(mut con) = std::fs::OpenOptions::new().write(true).open("CONOUT$")
        {
            use std::io::Write;
            let _ = match &file {
                Ok(_) => writeln!(con, "\ndebug log: {}", path.display()),
                Err(e) => writeln!(con, "\n{}: {e}", path.display()),
            };
        }
        unsafe {
            if let Ok(f) = file {
                SetStdHandle(STD_ERROR_HANDLE, f.into_raw_handle());
            }
            SetUnhandledExceptionFilter(Some(crashed));
        }
    }

    /// A crash that is no Rust panic, in a graphics driver for one: name the file it happened in.
    unsafe extern "system" fn crashed(info: *const EXCEPTION_POINTERS) -> i32 {
        unsafe {
            let e = &*(*info).ExceptionRecord;
            let (mut module, mut name) = (std::ptr::null_mut(), [0u16; 512]);
            GetModuleHandleExW(GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT, e.ExceptionAddress as _, &mut module);
            let n = if module.is_null() { 0 } else { GetModuleFileNameW(module, name.as_mut_ptr(), name.len() as u32) };
            eprintln!("CRASH 0x{:08X} in {} +0x{:X}", e.ExceptionCode, String::from_utf16_lossy(&name[..n as usize]), (e.ExceptionAddress as usize).wrapping_sub(module as usize));
        }
        EXCEPTION_CONTINUE_SEARCH // Windows writes its own report as well
    }
}
