//! VST 2.4 plugins: only the ABI parts a small host needs.

use crate::vst::{BLOCK, Backend, Io, from_hex, hex, millis, tempo};
use std::cell::UnsafeCell;
use std::ffi::{CStr, c_char, c_void};
use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

const MAGIC: i32 = 0x5673_7450; // "VstP"
const HAS_EDITOR: i32 = 1;
const CAN_REPLACING: i32 = 1 << 4;
const PROGRAM_CHUNKS: i32 = 1 << 5;
const IS_SYNTH: i32 = 1 << 8;

/// Plugin opcodes (`eff…`).
mod op {
    pub const OPEN: i32 = 0;
    pub const CLOSE: i32 = 1;
    pub const SET_PROGRAM: i32 = 2;
    pub const GET_PROGRAM: i32 = 3;
    pub const PARAM_LABEL: i32 = 6;
    pub const PARAM_DISPLAY: i32 = 7;
    pub const PARAM_NAME: i32 = 8;
    pub const SET_SAMPLE_RATE: i32 = 10;
    pub const SET_BLOCK_SIZE: i32 = 11;
    pub const MAINS_CHANGED: i32 = 12;
    pub const EDIT_GET_RECT: i32 = 13;
    pub const EDIT_OPEN: i32 = 14;
    pub const EDIT_CLOSE: i32 = 15;
    pub const EDIT_IDLE: i32 = 19;
    pub const GET_CHUNK: i32 = 23;
    pub const SET_CHUNK: i32 = 24;
    pub const PROCESS_EVENTS: i32 = 25;
    pub const EFFECT_NAME: i32 = 45;
    pub const VENDOR: i32 = 47;
    pub const PRODUCT: i32 = 48;
    pub const START_PROCESS: i32 = 71;
    pub const STOP_PROCESS: i32 = 72;
}

type HostCallback = unsafe extern "C" fn(*mut AEffect, i32, i32, isize, *mut c_void, f32) -> isize;
type PluginMain = unsafe extern "C" fn(HostCallback) -> *mut AEffect;

#[repr(C)]
struct AEffect {
    magic: i32,
    dispatcher: unsafe extern "C" fn(*mut AEffect, i32, i32, isize, *mut c_void, f32) -> isize,
    _process: *const c_void,
    set_parameter: unsafe extern "C" fn(*mut AEffect, i32, f32),
    get_parameter: unsafe extern "C" fn(*mut AEffect, i32) -> f32,
    num_programs: i32,
    num_params: i32,
    num_inputs: i32,
    num_outputs: i32,
    flags: i32,
    _resvd: [isize; 2],
    _initial_delay: i32,
    _qualities: [i32; 2],
    _io_ratio: f32,
    _object: *mut c_void,
    /// Ours: the `Host` of this instance.
    user: *mut c_void,
    _unique_id: i32,
    _version: i32,
    process_replacing: unsafe extern "C" fn(*mut AEffect, *const *mut f32, *const *mut f32, i32),
    _process_double: *const c_void,
    _future: [u8; 56],
}

#[repr(C)]
#[derive(Default)]
struct TimeInfo {
    sample_pos: f64,
    sample_rate: f64,
    nanos: f64,
    ppq_pos: f64,
    tempo: f64,
    bar_start: f64,
    cycle: [f64; 2],
    time_sig: [i32; 2],
    smpte: [i32; 2],
    to_next_clock: i32,
    flags: i32,
}

#[repr(C)]
struct Rect {
    top: i16,
    left: i16,
    bottom: i16,
    right: i16,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct MidiEvent {
    kind: i32,
    size: i32,
    delta: i32,
    flags: i32,
    note_length: i32,
    note_offset: i32,
    midi: [u8; 4],
    detune: [u8; 4],
}

/// Events per `PROCESS_EVENTS` call.
const EVENTS: usize = 512;

#[repr(C)]
struct Events {
    count: i32,
    _reserved: isize,
    list: [*mut MidiEvent; EVENTS],
}

/// Per-instance data the plugin reaches through the host callback.
struct Host {
    sample_rate: AtomicU32,
    /// When a parameter last changed from the plugin's side (ms since start, 0 = nothing new).
    changed_at: AtomicU64,
    /// Editor size asked for: width << 32 | height, 0 = none.
    resize: AtomicU64,
    /// Touched only inside the audio callback.
    time: UnsafeCell<TimeInfo>,
}

unsafe extern "C" fn host_callback(fx: *mut AEffect, opcode: i32, index: i32, value: isize, ptr: *mut c_void, _opt: f32) -> isize {
    // null while the plugin is still being created
    let host = unsafe { fx.as_ref().and_then(|e| (e.user as *const Host).as_ref()) };
    let put = |s: &CStr| {
        if !ptr.is_null() {
            unsafe { std::ptr::copy_nonoverlapping(s.as_ptr(), ptr as *mut c_char, s.to_bytes_with_nul().len()) };
        }
        1
    };
    match opcode {
        0 | 42 | 44 => {
            // automate, updateDisplay, endEdit
            if let Some(h) = host {
                h.changed_at.store(millis(), Ordering::Relaxed);
            }
            1
        }
        1 => 2400,
        7 => {
            let Some(h) = host else { return 0 };
            let t = unsafe { &mut *h.time.get() };
            t.sample_rate = f32::from_bits(h.sample_rate.load(Ordering::Relaxed)) as f64;
            t.tempo = tempo();
            t.ppq_pos = t.sample_pos / t.sample_rate * t.tempo / 60.0;
            t.time_sig = [4, 4];
            t.flags = 1 << 1 | 1 << 9 | 1 << 10 | 1 << 13; // playing; ppq, tempo and time signature valid
            t as *mut TimeInfo as isize
        }
        15 => {
            if let Some(h) = host {
                h.resize.store((index.max(1) as u64) << 32 | value.max(1) as u64, Ordering::Relaxed);
            }
            1
        }
        16 => host.map_or(44100, |h| f32::from_bits(h.sample_rate.load(Ordering::Relaxed)) as isize),
        17 => BLOCK as isize,
        32 | 33 => put(c"Ultra Karaoke"),
        34 => 1,
        37 if !ptr.is_null() => {
            let what = unsafe { CStr::from_ptr(ptr as *const c_char) }.to_bytes();
            matches!(what, b"sizeWindow" | b"sendVstTimeInfo" | b"startStopProcess" | b"sendVstEvents" | b"sendVstMidiEvent") as isize
        }
        _ => 0,
    }
}

pub struct Vst2 {
    fx: *mut AEffect,
    host: *mut Host,
    io: Mutex<(Io, Box<Events>, Vec<MidiEvent>)>,
}

// The audio thread only calls `process`; everything else happens on the UI thread, which is how
// VST2 hosts are expected to split the work. `io` keeps the two apart where they must not overlap.
unsafe impl Send for Vst2 {}
unsafe impl Sync for Vst2 {}

impl Vst2 {
    pub fn load(path: &str, sr: f32) -> Result<Vst2, String> {
        #[cfg(windows)]
        let lib = unsafe { libloading::os::windows::Library::load_with_flags(path, 0x8) }; // the plugin's folder is searched for its DLLs
        #[cfg(not(windows))]
        let lib = unsafe { libloading::Library::new(path) };
        let lib = lib.map_err(|e| e.to_string())?;
        let main = unsafe { lib.get::<PluginMain>(b"VSTPluginMain\0").or_else(|_| lib.get::<PluginMain>(b"main\0")).map(|f| *f) };
        let main = main.map_err(|_| "not a VST2 plugin".to_string())?;
        // never unloaded: plugins leave threads and handlers behind that crash once their code is gone
        std::mem::forget(lib);
        unsafe { Self::start(main, sr) }
    }

    unsafe fn start(main: PluginMain, sr: f32) -> Result<Vst2, String> {
        let fx = unsafe { main(host_callback) };
        let Some(e) = (unsafe { fx.as_mut() }).filter(|e| e.magic == MAGIC) else { return Err("not a VST2 plugin".into()) };
        let host = Box::into_raw(Box::new(Host {
            sample_rate: AtomicU32::new(sr.to_bits()),
            changed_at: AtomicU64::new(0),
            resize: AtomicU64::new(0),
            time: UnsafeCell::default(),
        }));
        e.user = host as *mut c_void;
        let (ni, no, flags) = (e.num_inputs.max(0) as usize, e.num_outputs.max(0) as usize, e.flags);
        let events = Box::new(Events { count: 0, _reserved: 0, list: [std::ptr::null_mut(); EVENTS] });
        let p = Vst2 { fx, host, io: Mutex::new((Io::new(ni, no), events, Vec::with_capacity(EVENTS))) };
        p.call(op::OPEN, 0, 0, std::ptr::null_mut(), 0.0);
        p.resume();
        // checked last, so that a refused plugin is closed properly by `drop`
        // shortcut: shell plugins (one file, many effects, e.g. Waves) are refused or load their first effect; enumerate effShellGetNextPlugin when someone needs them
        if flags & CAN_REPLACING == 0 || no == 0 || (ni == 0 && flags & IS_SYNTH == 0) {
            return Err("makes no sound".into());
        }
        Ok(p)
    }

    fn call(&self, opcode: i32, index: i32, value: isize, ptr: *mut c_void, opt: f32) -> isize {
        unsafe { ((*self.fx).dispatcher)(self.fx, opcode, index, value, ptr, opt) }
    }

    fn effect(&self) -> &AEffect {
        unsafe { &*self.fx }
    }

    fn host(&self) -> &Host {
        unsafe { &*self.host }
    }

    fn rate(&self) -> f32 {
        f32::from_bits(self.host().sample_rate.load(Ordering::Relaxed))
    }

    fn resume(&self) {
        self.call(op::SET_SAMPLE_RATE, 0, 0, std::ptr::null_mut(), self.rate());
        self.call(op::SET_BLOCK_SIZE, 0, BLOCK as isize, std::ptr::null_mut(), 0.0);
        self.call(op::MAINS_CHANGED, 0, 1, std::ptr::null_mut(), 0.0);
        self.call(op::START_PROCESS, 0, 0, std::ptr::null_mut(), 0.0);
    }

    fn suspend(&self) {
        self.call(op::STOP_PROCESS, 0, 0, std::ptr::null_mut(), 0.0);
        self.call(op::MAINS_CHANGED, 0, 0, std::ptr::null_mut(), 0.0);
    }

    fn text(&self, opcode: i32, index: i32) -> String {
        let mut buf = [0u8; 1024]; // the spec says 8-64 bytes; plugins write more
        self.call(opcode, index, 0, buf.as_mut_ptr() as *mut c_void, 0.0);
        let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
        String::from_utf8_lossy(&buf[..end]).trim().to_string()
    }

}

impl Backend for Vst2 {
    fn name(&self) -> (String, String) {
        let name = [self.text(op::EFFECT_NAME, 0), self.text(op::PRODUCT, 0)].into_iter().find(|s| !s.is_empty()).unwrap_or_default();
        (name, self.text(op::VENDOR, 0))
    }

    fn instrument(&self) -> bool {
        self.effect().flags & IS_SYNTH != 0
    }

    fn set_sample_rate(&self, sr: f32) {
        if self.rate() != sr {
            self.host().sample_rate.store(sr.to_bits(), Ordering::Relaxed);
            self.restart();
        }
    }

    fn restart(&self) {
        let _busy = self.io.lock();
        self.suspend();
        self.resume();
    }

    fn process(&self, l: &mut [f32], r: &mut [f32], midi: &[[u8; 3]]) -> Option<bool> {
        let mut io = self.io.try_lock().ok()?;
        let (io, events, list) = &mut *io;
        for part in midi.chunks(EVENTS) {
            list.clear(); // within its capacity, so the pointers stay good
            list.extend(part.iter().map(|m| MidiEvent { kind: 1, size: 32, delta: 0, flags: 0, note_length: 0, note_offset: 0, midi: [m[0], m[1], m[2], 0], detune: [0; 4] }));
            events.count = list.len() as i32;
            for (p, e) in events.list.iter_mut().zip(list.iter_mut()) {
                *p = e;
            }
            self.call(op::PROCESS_EVENTS, 0, 0, &mut **events as *mut Events as *mut c_void, 0.0);
        }
        io.feed(l, r);
        unsafe {
            ((*self.fx).process_replacing)(self.fx, io.ins.as_ptr(), io.outs.as_ptr(), l.len() as i32);
            (*self.host().time.get()).sample_pos += l.len() as f64;
        }
        Some(io.take(l, r))
    }

    fn changed_at(&self) -> &AtomicU64 {
        &self.host().changed_at
    }

    fn param_count(&self) -> i32 {
        self.effect().num_params.max(0)
    }

    fn param(&self, i: i32) -> (String, f32, String) {
        let v = unsafe { (self.effect().get_parameter)(self.fx, i) };
        (self.text(op::PARAM_NAME, i), v, format!("{} {}", self.text(op::PARAM_DISPLAY, i), self.text(op::PARAM_LABEL, i)))
    }

    fn set_param(&self, i: i32, v: f32) {
        unsafe { (self.effect().set_parameter)(self.fx, i, v) };
        self.host().changed_at.store(millis(), Ordering::Relaxed);
    }

    /// `c<program>:<chunk as hex>` or `p<program>:<value>,<value>…`.
    fn state(&self) -> String {
        let prog = self.call(op::GET_PROGRAM, 0, 0, std::ptr::null_mut(), 0.0);
        if self.effect().flags & PROGRAM_CHUNKS != 0 {
            let mut data: *mut u8 = std::ptr::null_mut();
            let len = self.call(op::GET_CHUNK, 0, 0, &mut data as *mut *mut u8 as *mut c_void, 0.0);
            if data.is_null() || len <= 0 {
                return String::new();
            }
            format!("c{prog}:{}", hex(unsafe { std::slice::from_raw_parts(data, len as usize) }))
        } else {
            let vals: Vec<String> = (0..self.param_count()).map(|i| unsafe { (self.effect().get_parameter)(self.fx, i) }.to_string()).collect();
            format!("p{prog}:{}", vals.join(","))
        }
    }

    fn set_state(&self, s: &str) {
        let Some((head, data)) = s.split_once(':') else { return };
        let (Some(kind @ ('c' | 'p')), Some(Ok(prog))) = (head.chars().next(), head.get(1..).map(str::parse::<isize>)) else { return };
        let _busy = self.io.lock();
        if (0..self.effect().num_programs as isize).contains(&prog) {
            self.call(op::SET_PROGRAM, 0, prog, std::ptr::null_mut(), 0.0);
        }
        if kind == 'c' {
            if let Some(mut b) = from_hex(data).filter(|b| !b.is_empty()) {
                self.call(op::SET_CHUNK, 0, b.len() as isize, b.as_mut_ptr() as *mut c_void, 0.0);
            }
        } else {
            for (i, v) in (0..self.param_count()).zip(data.split(',')) {
                if let Some(v) = v.parse::<f32>().ok().filter(|v| v.is_finite()) {
                    unsafe { (self.effect().set_parameter)(self.fx, i, v) };
                }
            }
        }
    }

    fn has_editor(&self) -> bool {
        self.effect().flags & HAS_EDITOR != 0
    }

    fn editor_size(&self) -> Option<(u32, u32)> {
        let mut r: *const Rect = std::ptr::null();
        self.call(op::EDIT_GET_RECT, 0, 0, &mut r as *mut *const Rect as *mut c_void, 0.0);
        let r = unsafe { r.as_ref() }?;
        let (w, h) = (r.right as i32 - r.left as i32, r.bottom as i32 - r.top as i32);
        (w > 0 && h > 0).then_some((w as u32, h as u32))
    }

    fn open_editor(&self, window: *mut c_void) -> Result<(), String> {
        self.host().resize.store(0, Ordering::Relaxed);
        self.call(op::EDIT_OPEN, 0, 0, window, 0.0);
        Ok(())
    }

    fn close_editor(&self) {
        self.call(op::EDIT_CLOSE, 0, 0, std::ptr::null_mut(), 0.0);
    }

    fn idle_editor(&self) -> Option<(u32, u32)> {
        self.call(op::EDIT_IDLE, 0, 0, std::ptr::null_mut(), 0.0);
        match self.host().resize.swap(0, Ordering::Relaxed) {
            0 => None,
            s => Some(((s >> 32) as u32, s as u32)),
        }
    }
}

impl Drop for Vst2 {
    fn drop(&mut self) {
        self.suspend();
        self.call(op::CLOSE, 0, 0, std::ptr::null_mut(), 0.0); // frees `fx`
        drop(unsafe { Box::from_raw(self.host) });
    }
}

/// File stem, for plugins that do not say their name.
pub fn stem(path: &str) -> String {
    Path::new(path).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::vst::Plugin;

    /// A gain plugin written against the ABI: one parameter, right output is the left input too.
    mod fake {
        use super::super::*;
        use std::sync::atomic::AtomicBool;
        pub static mut GAIN: f32 = 0.5;
        /// Once NaN, stays NaN until switched off and on, like a recursive filter.
        static STUCK: AtomicBool = AtomicBool::new(false);
        unsafe extern "C" fn dispatch(fx: *mut AEffect, op: i32, _i: i32, _v: isize, p: *mut c_void, _o: f32) -> isize {
            match op {
                op::MAINS_CHANGED => STUCK.store(false, Ordering::Relaxed),
                op::CLOSE => drop(unsafe { Box::from_raw(fx) }),
                op::EFFECT_NAME => unsafe { std::ptr::copy_nonoverlapping(c"Fake".as_ptr(), p as *mut c_char, 5) },
                _ => {}
            }
            0
        }
        unsafe extern "C" fn set(_: *mut AEffect, _: i32, v: f32) {
            unsafe { GAIN = v }
        }
        unsafe extern "C" fn get(_: *mut AEffect, _: i32) -> f32 {
            unsafe { GAIN }
        }
        unsafe extern "C" fn run(_: *mut AEffect, i: *const *mut f32, o: *const *mut f32, n: i32) {
            let gain = unsafe { GAIN };
            let gain = if gain.is_nan() || STUCK.load(Ordering::Relaxed) { f32::NAN } else { gain };
            STUCK.store(gain.is_nan(), Ordering::Relaxed);
            for k in 0..n as usize {
                unsafe {
                    *(*o).add(k) = *(*i).add(k) * gain;
                    *(*o.add(1)).add(k) = *(*i).add(k) * gain;
                }
            }
        }
        pub unsafe extern "C" fn main(cb: HostCallback) -> *mut AEffect {
            assert_eq!(unsafe { cb(std::ptr::null_mut(), 1, 0, 0, std::ptr::null_mut(), 0.0) }, 2400);
            Box::into_raw(Box::new(AEffect {
                magic: MAGIC,
                dispatcher: dispatch,
                _process: std::ptr::null(),
                set_parameter: set,
                get_parameter: get,
                num_programs: 1,
                num_params: 1,
                num_inputs: 2,
                num_outputs: 2,
                flags: CAN_REPLACING,
                _resvd: [0; 2],
                _initial_delay: 0,
                _qualities: [0; 2],
                _io_ratio: 1.0,
                _object: std::ptr::null_mut(),
                user: std::ptr::null_mut(),
                _unique_id: 1,
                _version: 1,
                process_replacing: run,
                _process_double: std::ptr::null(),
                _future: [0; 56],
            }))
        }
    }

    /// The fake as a loaded plugin.
    pub fn fake_plugin() -> Plugin {
        Plugin::new(Box::new(unsafe { Vst2::start(fake::main, 48000.0) }.unwrap()))
    }
}
