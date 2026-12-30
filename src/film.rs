//! The shared stage as H.264 for the browser's own player: the encoder, and the pieces of MP4 it wants around each picture.

use egui::ColorImage;
use openh264::encoder::{BitRate, Complexity, Encoder, EncoderConfig, FrameRate, IntraFramePeriod, RateControlMode, UsageType, VuiConfig};
use openh264::formats::YUVBuffer;

/// Units of time in a second, and how many a picture lasts.
const SECOND: u32 = 30_000;
const PICTURE: u32 = 1000;

enum Coder {
    Soft(Box<Encoder>),
    /// The phone's or TV's own.
    #[cfg(target_os = "android")]
    Chip(crate::codec::Encoder),
}

/// Set for good when the chip's encoder fails.
#[cfg(target_os = "android")]
static NO_CHIP: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// One picture as a piece of MP4: its place on the time line, whether a viewer can start with it, and the bytes.
pub type Piece = (u64, bool, Vec<u8>);

pub struct Film {
    encoder: Coder,
    size: [usize; 2],
    /// Starts a viewer's stream: how to decode what follows.
    pub head: Vec<u8>,
    /// Where the last picture ends.
    end: Option<u64>,
}

impl Film {
    pub fn new(size: [usize; 2], bits_per_second: u32) -> Result<Self, openh264::Error> {
        #[cfg(target_os = "android")]
        if !NO_CHIP.load(std::sync::atomic::Ordering::Relaxed) {
            match crate::codec::Encoder::new(size, bits_per_second, SECOND / PICTURE) {
                Ok(e) => return Ok(Film { encoder: Coder::Chip(e), size, head: Vec::new(), end: None }),
                Err(e) => eprintln!("H.264: {e}"),
            }
        }
        let cfg = EncoderConfig::new()
            .bitrate(BitRate::from_bps(bits_per_second))
            .max_frame_rate(FrameRate::from_hz((SECOND / PICTURE) as f32))
            .rate_control_mode(RateControlMode::Bitrate)
            .skip_frames(false)
            .usage_type(UsageType::CameraVideoRealTime)
            .complexity(Complexity::Low)
            .scene_change_detect(false)
            .intra_frame_period(IntraFramePeriod::from_num_frames(600)) // new viewers ask for one
            .vui(VuiConfig::bt709());
        Ok(Film { encoder: Coder::Soft(Box::new(Encoder::with_api_config(openh264::OpenH264API::from_source(), cfg)?)), size, head: Vec::new(), end: None })
    }

    /// Add the picture for the place `n` on the time line, and get the pieces that are ready: a chip hands them out later.
    /// `None` when the encoder is broken: make a new one.
    pub fn add(&mut self, yuv: &YUVBuffer, n: u64, start: bool) -> Option<Vec<Piece>> {
        match &mut self.encoder {
            Coder::Soft(e) => {
                if start {
                    e.force_intra_frame();
                }
                let raw = e.encode(yuv).map_or(Vec::new(), |b| b.to_vec());
                Some(self.wrap(&raw, n).into_iter().collect())
            }
            #[cfg(target_os = "android")]
            Coder::Chip(e) => {
                use openh264::formats::YUVSource;
                match e.add([yuv.y(), yuv.u(), yuv.v()], n, start) {
                    Ok(raw) => Some(raw.into_iter().filter_map(|(n, raw)| self.wrap(&raw, n)).collect()),
                    Err(e) => {
                        eprintln!("H.264: {e}");
                        NO_CHIP.store(true, std::sync::atomic::Ordering::Relaxed);
                        None
                    }
                }
            }
        }
    }

    fn wrap(&mut self, raw: &[u8], n: u64) -> Option<Piece> {
        let (mut sps, mut pps, mut data, mut key) = (None, None, Vec::new(), false);
        for unit in units(raw) {
            match unit[0] & 0x1f {
                7 => sps = Some(unit),
                8 => pps = Some(unit),
                kind => {
                    key |= kind == 5;
                    data.extend((unit.len() as u32).to_be_bytes());
                    data.extend(unit);
                }
            }
        }
        if let (Some(sps), Some(pps)) = (sps, pps) {
            self.head = head(self.size, sps, pps);
        }
        if data.is_empty() {
            return None;
        }
        // when some were left out this one lasts longer: after a gap, players ignore all up to the next complete picture
        let from = self.end.replace(n + 1).unwrap_or(n);
        Some((n, key, piece(from, (n + 1).saturating_sub(from).max(1), key, &data)))
    }
}

/// What lies between the start codes (00 00 01).
fn units(raw: &[u8]) -> impl Iterator<Item = &[u8]> {
    let mut starts: Vec<usize> = raw.windows(3).enumerate().filter(|(_, w)| *w == [0, 0, 1]).map(|(i, _)| i + 3).collect();
    starts.push(raw.len() + 3);
    (0..starts.len() - 1).filter_map(move |i| {
        let mut unit = &raw[starts[i]..starts[i + 1] - 3];
        while let [rest @ .., 0] = unit {
            unit = rest;
        }
        (!unit.is_empty()).then_some(unit)
    })
}

/// For the encoder: brightness, then the two colors at half the size (BT.709).
pub fn yuv(img: &ColorImage) -> YUVBuffer {
    let ([w, h], px) = (img.resolution(), img.pixels());
    let mut out = Vec::with_capacity(w * h * 3 / 2);
    out.extend(px.iter().map(|c| ((47 * i32::from(c.r()) + 157 * i32::from(c.g()) + 16 * i32::from(c.b()) + 128 >> 8) + 16) as u8));
    let four: Vec<[i32; 3]> = px
        .chunks_exact(w * 2)
        .map(|two| two.split_at(w))
        .flat_map(|(up, down)| up.as_chunks::<2>().0.iter().zip(down.as_chunks::<2>().0))
        .map(|(p, q)| {
            let p = [p[0], p[1], q[0], q[1]].map(|c| c.to_array().map(i32::from));
            std::array::from_fn(|i| p[0][i] + p[1][i] + p[2][i] + p[3][i])
        })
        .collect();
    for [r, g, b] in [[-26, -86, 112], [112, -102, -10]] {
        out.extend(four.iter().map(|c| ((r * c[0] + g * c[1] + b * c[2] + 512 >> 10) + 128) as u8));
    }
    YUVBuffer::from_vec(out, w, h)
}

// ---------- MP4 (ISO 14496-12 and -15) ----------

fn part(name: &[u8; 4], inside: &[&[u8]]) -> Vec<u8> {
    let len = 8 + inside.iter().map(|i| i.len()).sum::<usize>();
    [&(len as u32).to_be_bytes()[..], name, &inside.concat()].concat()
}

fn nums(n: &[u32]) -> Vec<u8> {
    n.iter().flat_map(|n| n.to_be_bytes()).collect()
}

fn head([w, h]: [usize; 2], sps: &[u8], pps: &[u8]) -> Vec<u8> {
    const ONE: u32 = 0x10000;
    let matrix = [ONE, 0, 0, 0, ONE, 0, 0, 0, 0x4000_0000];
    let size = nums(&[(w as u32) << 16 | h as u32]);
    let len = |b: &[u8]| (b.len() as u16).to_be_bytes();
    let avcc = part(b"avcC", &[&[1, sps[1], sps[2], sps[3], 0xff, 0xe1], &len(sps), sps, &[1], &len(pps), pps]);
    let colr = part(b"colr", &[b"nclx", &[0, 1, 0, 1, 0, 1, 0]]);
    let avc1 = part(b"avc1", &[&nums(&[0, 1, 0, 0, 0, 0]), &size, &nums(&[72 << 16, 72 << 16, 0, ONE]), &[0; 30], &[0, 24, 0xff, 0xff], &avcc, &colr]);
    let stbl = part(b"stbl", &[
        &part(b"stsd", &[&nums(&[0, 1]), &avc1]),
        &part(b"stts", &[&nums(&[0, 0])]),
        &part(b"stsc", &[&nums(&[0, 0])]),
        &part(b"stsz", &[&nums(&[0, 0, 0])]),
        &part(b"stco", &[&nums(&[0, 0])]),
    ]);
    let dinf = part(b"dinf", &[&part(b"dref", &[&nums(&[0, 1]), &part(b"url ", &[&nums(&[1])])])]);
    let minf = part(b"minf", &[&part(b"vmhd", &[&nums(&[1, 0, 0])]), &dinf, &stbl]);
    let mdia = part(b"mdia", &[
        &part(b"mdhd", &[&nums(&[0, 0, 0, SECOND, 0, 0x55c4_0000])]),
        &part(b"hdlr", &[&nums(&[0, 0]), b"vide", &[0; 13]]),
        &minf,
    ]);
    let tkhd = part(b"tkhd", &[&nums(&[3, 0, 0, 1, 0, 0, 0, 0, 0, 0]), &nums(&matrix), &nums(&[(w as u32) << 16, (h as u32) << 16])]);
    let mvhd = part(b"mvhd", &[&nums(&[0, 0, 0, SECOND, 0, ONE, 0x0100_0000, 0, 0]), &nums(&matrix), &[0; 24], &nums(&[2])]);
    let mvex = part(b"mvex", &[&part(b"trex", &[&nums(&[0, 1, 1, 0, 0, 0])])]);
    [part(b"ftyp", &[b"iso5", &nums(&[0]), b"iso5iso6mp41"]), part(b"moov", &[&mvhd, &part(b"trak", &[&tkhd, &mdia]), &mvex])].concat()
}

fn piece(from: u64, pictures: u64, key: bool, data: &[u8]) -> Vec<u8> {
    let moof = |offset: usize| {
        let kind = if key { 0x0200_0000 } else { 0x0101_0000 }; // needs no other picture / does
        let trun = part(b"trun", &[&nums(&[0x0000_0701, 1, offset as u32, pictures as u32 * PICTURE, data.len() as u32, kind])]);
        let tfdt = part(b"tfdt", &[&nums(&[0x0100_0000]), &(from * u64::from(PICTURE)).to_be_bytes()]);
        part(b"moof", &[&part(b"mfhd", &[&nums(&[0, from as u32])]), &part(b"traf", &[&part(b"tfhd", &[&nums(&[0x0002_0000, 1])]), &tfdt, &trun])])
    };
    let offset = moof(0).len() + 8;
    [moof(offset), part(b"mdat", &[data])].concat()
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::Color32;

    #[test]
    fn splits_units() {
        assert_eq!(units(&[0, 0, 0, 1, 7, 9, 0, 0, 1, 8, 0, 0, 0, 1, 5]).collect::<Vec<_>>(), [&[7, 9][..], &[8], &[5]]);
    }

    #[test]
    fn leaves_no_gap() {
        let mut f = Film::new([64, 64], 100_000).unwrap();
        let y = yuv(&ColorImage::filled([64, 64], Color32::RED));
        let mut times = |n| {
            let (_, _, p) = f.add(&y, n, false).unwrap().remove(0);
            let after = |name: &[u8], skip: usize| p.windows(4).position(|w| w == name).unwrap() + 4 + skip;
            let (from, long) = (after(b"tfdt", 4), after(b"trun", 12));
            (u64::from_be_bytes(p[from..from + 8].try_into().unwrap()), u32::from_be_bytes(p[long..long + 4].try_into().unwrap()))
        };
        assert_eq!([times(7), times(8), times(12), times(13)], [(7000, 1000), (8000, 1000), (9000, 4000), (13000, 1000)]);
    }

    /// cargo test --release film_file -- --ignored --nocapture, then play or probe the file it names.
    #[test]
    #[ignore]
    fn film_file() {
        let (w, h) = (1280, 720);
        let mut f = Film::new([w, h], 3_000_000).unwrap();
        let (mut out, mut worst, mut conv, mut enc) = (Vec::new(), 0, 0.0, 0.0);
        for n in 0..90 {
            // left red, right blue, a white bar moving over a pattern
            let px = (0..w * h).map(|i| {
                let (x, y) = (i % w, i / w);
                if x / 40 == n % 32 { Color32::WHITE } else if y > 500 { Color32::from_gray(((x + n * 4) * y % 251) as u8) } else if x < w / 2 { Color32::RED } else { Color32::BLUE }
            });
            let img = ColorImage::new([w, h], px.collect());
            let t = std::time::Instant::now();
            let y = yuv(&img);
            conv += t.elapsed().as_secs_f64();
            let t = std::time::Instant::now();
            let (_, key, piece) = f.add(&y, n as u64, n == 45).unwrap().remove(0);
            enc += t.elapsed().as_secs_f64();
            assert_eq!(key, n == 0 || n == 45);
            if n == 0 {
                out.extend(&f.head);
            }
            worst = worst.max(piece.len());
            out.extend(piece);
        }
        let path = std::env::temp_dir().join("uk-film.mp4");
        std::fs::write(&path, &out).unwrap();
        println!("film {} KB, biggest picture {} KB, convert {:.1} ms, encode {:.1} ms: {}", out.len() / 1024, worst / 1024, conv / 0.09, enc / 0.09, path.display());
    }
}
