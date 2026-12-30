//! H.264 by the encoder built into the phone or TV (`AMediaCodec`): their processors are too slow for it.

use std::ffi::{CStr, c_char, c_void};
use std::ptr::null_mut;

type Codec = *mut c_void;
type Format = *mut c_void;

#[repr(C)]
#[derive(Default)]
struct Info {
    offset: i32,
    size: i32,
    time: i64,
    flags: u32,
}

#[link(name = "mediandk")]
unsafe extern "C" {
    fn AMediaCodec_createEncoderByType(mime: *const c_char) -> Codec;
    fn AMediaCodec_delete(c: Codec) -> i32;
    fn AMediaCodec_configure(c: Codec, f: Format, surface: *mut c_void, crypto: *mut c_void, flags: u32) -> i32;
    fn AMediaCodec_start(c: Codec) -> i32;
    fn AMediaCodec_stop(c: Codec) -> i32;
    fn AMediaCodec_dequeueInputBuffer(c: Codec, wait_us: i64) -> isize;
    fn AMediaCodec_getInputBuffer(c: Codec, i: usize, size: *mut usize) -> *mut u8;
    fn AMediaCodec_queueInputBuffer(c: Codec, i: usize, offset: isize, size: usize, time: u64, flags: u32) -> i32; // offset: C's long
    fn AMediaCodec_dequeueOutputBuffer(c: Codec, info: *mut Info, wait_us: i64) -> isize;
    fn AMediaCodec_getOutputBuffer(c: Codec, i: usize, size: *mut usize) -> *mut u8;
    fn AMediaCodec_releaseOutputBuffer(c: Codec, i: usize, render: bool) -> i32;
    fn AMediaCodec_setParameters(c: Codec, f: Format) -> i32;
    fn AMediaFormat_new() -> Format;
    fn AMediaFormat_delete(f: Format) -> i32;
    fn AMediaFormat_setInt32(f: Format, name: *const c_char, v: i32);
    fn AMediaFormat_setString(f: Format, name: *const c_char, v: *const c_char);
}

const MIME: &CStr = c"video/avc";
const NV12: i32 = 21; // COLOR_FormatYUV420SemiPlanar
const ENCODE: u32 = 1;
const TRY_AGAIN: isize = -1;
/// Pictures it may swallow before the first comes out.
const PATIENCE: u32 = 30;

pub struct Encoder {
    codec: Codec,
    size: [usize; 2],
    /// Pictures given in since one came out.
    silent: u32,
}

// SAFETY: a codec may be used from any thread, by one at a time.
unsafe impl Send for Encoder {}

impl Encoder {
    pub fn new([w, h]: [usize; 2], bits_per_second: u32, fps: u32) -> Result<Self, String> {
        // SAFETY: the calls in the order the interface wants; the format lives until it is deleted here.
        unsafe {
            let codec = AMediaCodec_createEncoderByType(MIME.as_ptr());
            if codec.is_null() {
                return Err("no H.264 encoder".into());
            }
            let e = Encoder { codec, size: [w, h], silent: 0 };
            let f = AMediaFormat_new();
            AMediaFormat_setString(f, c"mime".as_ptr(), MIME.as_ptr());
            for (name, v) in [
                (c"width", w as i32),
                (c"height", h as i32),
                (c"stride", w as i32),
                (c"slice-height", h as i32),
                (c"color-format", NV12),
                (c"bitrate", bits_per_second as i32),
                (c"frame-rate", fps as i32),
                (c"i-frame-interval", 3600), // asked for when needed
                (c"max-bframes", 0),
                (c"profile", 1), // baseline
                (c"level", 512), // 3.1
                (c"priority", 0), // live
                (c"color-range", 2), // limited
                (c"color-standard", 1), // BT.709
                (c"color-transfer", 3),
            ] {
                AMediaFormat_setInt32(f, name.as_ptr(), v);
            }
            let r = AMediaCodec_configure(codec, f, null_mut(), null_mut(), ENCODE);
            AMediaFormat_delete(f);
            if r != 0 {
                return Err(format!("encoder does not take {w}x{h}: {r}"));
            }
            match AMediaCodec_start(codec) {
                0 => Ok(e),
                r => Err(format!("encoder does not start: {r}")),
            }
        }
    }

    /// Give in a picture (brightness, then the two colors) and get what is ready: its number, and the units with their start codes.
    pub fn add(&mut self, [y, u, v]: [&[u8]; 3], n: u64, start: bool) -> Result<Vec<(u64, Vec<u8>)>, String> {
        // SAFETY: buffers are only used between getting them and giving them back, within the size they have.
        unsafe {
            if start {
                let f = AMediaFormat_new();
                AMediaFormat_setInt32(f, c"request-sync".as_ptr(), 0);
                AMediaCodec_setParameters(self.codec, f);
                AMediaFormat_delete(f);
            }
            let i = AMediaCodec_dequeueInputBuffer(self.codec, 20_000);
            if let Ok(i) = usize::try_from(i) {
                let mut room = 0;
                let to = AMediaCodec_getInputBuffer(self.codec, i, &mut room);
                let size = self.size[0] * self.size[1] * 3 / 2;
                if to.is_null() || room < size {
                    return Err(format!("encoder wants {room} bytes for {size}"));
                }
                let (bright, color) = std::slice::from_raw_parts_mut(to, size).split_at_mut(y.len());
                bright.copy_from_slice(y);
                for ((to, u), v) in color.as_chunks_mut::<2>().0.iter_mut().zip(u).zip(v) {
                    *to = [*u, *v];
                }
                if AMediaCodec_queueInputBuffer(self.codec, i, 0, size, n * 1_000_000 / 30, 0) != 0 {
                    return Err("encoder took no picture".into());
                }
            } else if i != TRY_AGAIN {
                return Err(format!("encoder input: {i}"));
            }
            self.silent += 1;
            let mut out = Vec::new();
            loop {
                let mut info = Info::default();
                let i = AMediaCodec_dequeueOutputBuffer(self.codec, &mut info, if out.is_empty() { 5_000 } else { 0 });
                let Ok(at) = usize::try_from(i) else {
                    match i {
                        TRY_AGAIN => break,
                        -2 | -3 => continue, // new format, new buffers
                        e => return Err(format!("encoder output: {e}")),
                    }
                };
                let from = AMediaCodec_getOutputBuffer(self.codec, at, null_mut());
                if !from.is_null() && info.size > 0 {
                    let data = std::slice::from_raw_parts(from.add(info.offset as usize), info.size as usize).to_vec();
                    out.push(((info.time as u64 * 30).div_ceil(1_000_000), data));
                    self.silent = 0;
                }
                AMediaCodec_releaseOutputBuffer(self.codec, at, false);
            }
            if self.silent > PATIENCE { Err("encoder gives nothing".into()) } else { Ok(out) }
        }
    }
}

impl Drop for Encoder {
    fn drop(&mut self) {
        // SAFETY: nothing uses it after this.
        unsafe {
            AMediaCodec_stop(self.codec);
            AMediaCodec_delete(self.codec);
        }
    }
}
