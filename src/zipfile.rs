//! Reads single files out of a `.zip` in place: nothing is extracted, and of the zip's directory only
//! the entries asked for are kept in memory.

use std::fs::File;
use std::io::{BufRead, BufReader, Error, ErrorKind, Read, Result, Seek, SeekFrom};
use std::path::Path;

/// No song file is near this size; a damaged or hostile zip must not fill the memory.
const MAX_FILE: u64 = 32 << 20;

pub struct Entry {
    /// Path inside the zip, with `/`.
    pub name: String,
    /// Where its local header starts.
    pub at: u64,
    pub packed: u64,
    pub size: u64,
}

fn bad(what: &str) -> Error {
    Error::new(ErrorKind::InvalidData, format!("zip: {what}"))
}

fn u16_at(b: &[u8], i: usize) -> u64 {
    b.get(i..i + 2).map_or(0, |b| u16::from_le_bytes(b.try_into().unwrap()) as u64)
}

fn u32_at(b: &[u8], i: usize) -> u64 {
    b.get(i..i + 4).map_or(0, |b| u32::from_le_bytes(b.try_into().unwrap()) as u64)
}

fn u64_at(b: &[u8], i: usize) -> u64 {
    b.get(i..i + 8).map_or(0, |b| u64::from_le_bytes(b.try_into().unwrap()))
}

/// UTF-8, also where the zip does not say so (Linux tools); else what Thai Windows writes.
fn name_of(b: &[u8]) -> String {
    std::str::from_utf8(b).map_or_else(|_| crate::ncn::thai(b), str::to_string).replace('\\', "/")
}

pub fn open(zip: &Path) -> Result<BufReader<File>> {
    Ok(BufReader::with_capacity(256 << 10, File::open(zip)?))
}

/// The files in the zip whose name `keep` wants, in the order of its directory. Encrypted ones and
/// those packed with anything but deflate are left out.
pub fn entries(f: &mut BufReader<File>, keep: impl Fn(&str) -> bool) -> Result<Vec<Entry>> {
    let len = f.seek(SeekFrom::End(0))?;
    // the end record is followed by a comment of up to 64 KB, and has the zip64 locator (20 bytes) before it
    let tail_at = len.saturating_sub(22 + 0xffff + 20);
    f.seek(SeekFrom::Start(tail_at))?;
    let mut tail = Vec::new();
    f.read_to_end(&mut tail)?;
    let end = tail.windows(4).rposition(|w| w == b"PK\x05\x06").ok_or_else(|| bad("no directory (incomplete file?)"))?;
    let (mut size, mut at) = (u32_at(&tail, end + 12), u32_at(&tail, end + 16));
    if let Some(l) = end.checked_sub(20).filter(|&l| tail[l..].starts_with(b"PK\x06\x07")) {
        f.seek(SeekFrom::Start(u64_at(&tail, l + 8)))?;
        let mut e = [0; 56];
        f.read_exact(&mut e)?;
        if !e.starts_with(b"PK\x06\x06") {
            return Err(bad("damaged directory"));
        }
        (size, at) = (u64_at(&e, 40), u64_at(&e, 48));
    }

    f.seek(SeekFrom::Start(at))?;
    let mut dir = f.take(size);
    let (mut out, mut rest) = (Vec::new(), Vec::new());
    while !dir.fill_buf()?.is_empty() {
        let mut h = [0; 46];
        dir.read_exact(&mut h)?;
        if !h.starts_with(b"PK\x01\x02") {
            return Err(bad("damaged directory"));
        }
        let (name_len, extra_len) = (u16_at(&h, 28) as usize, u16_at(&h, 30) as usize);
        rest.resize(name_len + extra_len + u16_at(&h, 32) as usize, 0);
        dir.read_exact(&mut rest)?;
        let name = name_of(&rest[..name_len]);
        if u16_at(&h, 8) & 1 != 0 || !matches!(u16_at(&h, 10), 0 | 8) || !keep(&name) {
            continue;
        }
        let mut e = Entry { name, at: u32_at(&h, 42), packed: u32_at(&h, 20), size: u32_at(&h, 24) };
        // zip64: the numbers that did not fit, in this order
        let mut extra = &rest[name_len..name_len + extra_len];
        while extra.len() >= 4 {
            let (id, body) = (u16_at(extra, 0), &extra[4..]);
            let (body, next) = body.split_at(body.len().min(u16_at(extra, 2) as usize));
            if id == 1 {
                let big = [&mut e.size, &mut e.packed, &mut e.at].into_iter().filter(|v| **v == u32::MAX as u64);
                big.enumerate().for_each(|(i, v)| *v = u64_at(body, i * 8));
            }
            extra = next;
        }
        out.push(e);
    }
    Ok(out)
}

/// The file found by `entries` at `at`, with its name: another one than expected if the zip was replaced since.
pub fn read(f: &mut BufReader<File>, at: u64, packed: u64) -> Result<(String, Vec<u8>)> {
    // keeps what is buffered, so files read in the order they lie in the zip come fast
    let here = f.stream_position()?;
    f.seek_relative(at as i64 - here as i64)?;
    let mut h = [0; 30];
    f.read_exact(&mut h)?;
    let mut rest = vec![0; (u16_at(&h, 26) + u16_at(&h, 28)) as usize];
    f.read_exact(&mut rest)?;
    if !h.starts_with(b"PK\x03\x04") {
        return Err(bad("no file here"));
    }
    let mut out = Vec::new();
    let data = f.take(packed);
    if u16_at(&h, 8) == 0 {
        data.take(MAX_FILE).read_to_end(&mut out)?;
    } else {
        flate2::bufread::DeflateDecoder::new(data).take(MAX_FILE).read_to_end(&mut out)?;
    }
    Ok((name_of(&rest[..u16_at(&h, 26) as usize]), out))
}
