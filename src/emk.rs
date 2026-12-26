//! eXtreme Karaoke `.emk` container.
//!
//! Layout (reverse-engineered, see RustyKaraoke/karalib `emk-spec.md`):
//! whole file XOR'd with an 8-byte key -> starts with `.SFDS`; u64 LE at 0x22/0x2A
//! bound a "header list" of `SFDS`-prefixed entries, each pointing at a zlib stream.

use flate2::read::ZlibDecoder;
use std::io::Read;

const KEY: [u8; 8] = [0xAF, 0xF2, 0x4C, 0x9C, 0xE9, 0xEA, 0x99, 0x43];

#[derive(Debug, Default)]
pub struct Emk {
    /// `SONG_INFO` as key/value pairs (CODE, TYPE, TITLE, ARTIST, KEY, ...).
    pub info: Vec<(String, String)>,
    pub midi: Vec<u8>,
    pub lyric: Vec<u8>,
    pub cursor: Vec<u8>,
}

impl Emk {
    pub fn info(&self, key: &str) -> &str {
        self.info.iter().find(|(k, _)| k == key).map_or("", |(_, v)| v.as_str())
    }
}

enum Val {
    Int(u64),
    Bytes(Vec<u8>),
}

struct Rd<'a> {
    b: &'a [u8],
    p: usize,
}

impl Rd<'_> {
    fn take(&mut self, n: usize) -> Result<&[u8], String> {
        let s = self.b.get(self.p..self.p + n).ok_or("EMK header truncated")?;
        self.p += n;
        Ok(s)
    }
    fn val(&mut self) -> Result<Val, String> {
        let t = self.take(1)?[0];
        Ok(match t {
            2 => Val::Int(self.take(1)?[0] as u64),
            3 => Val::Int(u16::from_le_bytes(self.take(2)?.try_into().unwrap()) as u64),
            4 => Val::Int(u32::from_le_bytes(self.take(4)?.try_into().unwrap()) as u64),
            6 => {
                let n = self.take(1)?[0] as usize;
                Val::Bytes(self.take(n)?.to_vec())
            }
            _ => return Err(format!("EMK: unknown value type {t:#x}")),
        })
    }
    fn int(&mut self) -> Result<usize, String> {
        match self.val()? {
            Val::Int(v) => Ok(v as usize),
            Val::Bytes(_) => Err("EMK: expected number".into()),
        }
    }
}

pub fn xor(data: &[u8]) -> Vec<u8> {
    data.iter().enumerate().map(|(i, b)| b ^ KEY[i % 8]).collect()
}

pub fn decode(raw: &[u8]) -> Result<Emk, String> {
    read(raw, false)
}

/// Only what the song is called, without unpacking the rest.
pub fn decode_info(raw: &[u8]) -> Result<Emk, String> {
    read(raw, true)
}

fn read(raw: &[u8], info_only: bool) -> Result<Emk, String> {
    let d = xor(raw);
    if !d.starts_with(b".SFDS") {
        return Err("not an EMK file (bad magic / unknown key)".into());
    }
    let u64_at = |o: usize| -> Result<usize, String> {
        Ok(u64::from_le_bytes(d.get(o..o + 8).ok_or("EMK truncated")?.try_into().unwrap()) as usize)
    };
    let (hs, he) = (u64_at(0x22)?, u64_at(0x2A)?);
    let mut r = Rd { b: d.get(hs..he).ok_or("EMK: bad header range")?, p: 0 };

    let mut emk = Emk::default();
    while r.p < r.b.len() {
        if r.take(4)? != b"SFDS" {
            return Err("EMK: bad entry magic".into());
        }
        let Val::Bytes(tag) = r.val()? else { return Err("EMK: expected tag".into()) };
        let _size = r.int()?;
        let _unk = r.val()?;
        let (begin, end) = (r.int()?, r.int()?);
        r.val()?;
        r.val()?;
        r.take(16)?; // md5
        r.val()?;
        r.val()?;
        if info_only && tag != b"SONG_INFO" {
            continue;
        }

        let mut out = Vec::new();
        ZlibDecoder::new(d.get(begin..end).ok_or("EMK: bad data range")?)
            .read_to_end(&mut out)
            .map_err(|e| format!("EMK: zlib: {e}"))?;
        match tag.as_slice() {
            b"SONG_INFO" => emk.info = crate::ncn::kv(&crate::ncn::thai(&out)),
            b"MIDI_DATA" => emk.midi = out,
            b"LYRIC_DATA" => emk.lyric = out,
            b"CURSOR_DATA" => emk.cursor = out,
            _ => {}
        }
    }
    Ok(emk)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use flate2::{Compression, write::ZlibEncoder};
    use std::io::Write;

    /// Build a minimal EMK in memory (inverse of `decode`), so tests need no copyrighted songs.
    pub fn encode(sections: &[(&str, &[u8])]) -> Vec<u8> {
        let mut body = Vec::new();
        let mut header = Vec::new();
        let base = 0x40;
        for (tag, data) in sections {
            let mut z = ZlibEncoder::new(Vec::new(), Compression::default());
            z.write_all(data).unwrap();
            let z = z.finish().unwrap();
            let begin = base + body.len();
            body.extend_from_slice(&z);
            header.extend_from_slice(b"SFDS");
            header.extend_from_slice(&[6, tag.len() as u8]);
            header.extend_from_slice(tag.as_bytes());
            for v in [data.len() as u32, 0, begin as u32, (begin + z.len()) as u32, 1, 0] {
                header.push(4);
                header.extend_from_slice(&v.to_le_bytes());
            }
            header.extend_from_slice(&[0; 16]);
            header.extend_from_slice(&[6, 0, 2, 0]);
        }
        let mut f = vec![0u8; base];
        f[..5].copy_from_slice(b".SFDS");
        let hs = base + body.len();
        f[0x22..0x2A].copy_from_slice(&(hs as u64).to_le_bytes());
        f[0x2A..0x32].copy_from_slice(&((hs + header.len()) as u64).to_le_bytes());
        f.extend(body);
        f.extend(header);
        xor(&f)
    }

    #[test]
    fn roundtrip() {
        let info = encoding_rs::WINDOWS_874.encode("CODE=12345\r\nTITLE=ทดสอบ\r\nTYPE=MIDI\r\n").0;
        let raw = encode(&[
            ("HEADER", b"SIGNATURE=EMK\r\nVERSION=2"),
            ("SONG_INFO", &info),
            ("MIDI_DATA", b"MThd"),
            ("LYRIC_DATA", b"lyr"),
            ("CURSOR_DATA", &[1, 0, 2, 0]),
        ]);
        let e = decode(&raw).unwrap();
        assert_eq!(e.info("CODE"), "12345");
        assert_eq!(e.info("TITLE"), "ทดสอบ");
        assert_eq!(e.midi, b"MThd");
        assert_eq!(e.cursor, [1, 0, 2, 0]);
        let i = decode_info(&raw).unwrap();
        assert!(i.info("TITLE") == "ทดสอบ" && i.midi.is_empty());
        assert!(decode(b"garbage that is long enough to index 0x32 ....................").is_err());
    }

    /// Real file check, only when a sample is present locally (testdata/ is gitignored).
    #[test]
    fn sample_file() {
        let Ok(raw) = std::fs::read("testdata/000001.emk") else { return };
        let e = decode(&raw).unwrap();
        assert_eq!(e.info("CODE"), "000001");
        assert!(e.midi.starts_with(b"MThd"));
        assert!(!e.lyric.is_empty() && !e.cursor.is_empty());
    }
}
