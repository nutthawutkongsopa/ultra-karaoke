//! What Wallpaper Engine gives a page that listens to the music: 64 levels of the left channel and
//! 64 of the right, from bass to treble, mostly 0..1.

use realfft::{RealFftPlanner, RealToComplex};
use std::sync::Arc;

pub const RATE: u32 = 44100;
/// Samples looked at for one moment (93 ms).
pub const WINDOW: usize = 4096;
const BANDS: usize = 64;
const LOW: f32 = 40.0;
const HIGH: f32 = 16000.0;

pub type Levels = [f32; 2 * BANDS];

/// The frequencies in a window of sound, before the loudness is evened out.
struct Bands {
    fft: Arc<dyn RealToComplex<f32>>,
    hann: Vec<f32>,
    rate: f32,
}

impl Bands {
    fn new(rate: u32) -> Self {
        let hann = (0..WINDOW).map(|i| 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / WINDOW as f32).cos()).collect();
        Bands { fft: RealFftPlanner::<f32>::new().plan_fft_forward(WINDOW), hann, rate: rate as f32 }
    }

    /// `sound`: `WINDOW` frames, in order.
    fn of<'a>(&self, sound: impl Iterator<Item = &'a [f32; 2]> + Clone) -> Levels {
        let (mut input, mut output) = (self.fft.make_input_vec(), self.fft.make_output_vec());
        let edge = |b: usize| LOW * (HIGH / LOW).powf(b as f32 / BANDS as f32);
        let bin = |hz: f32| hz * WINDOW as f32 / self.rate;
        let mut out = [0.0; 2 * BANDS];
        for channel in 0..2 {
            for ((v, s), h) in input.iter_mut().zip(sound.clone()).zip(&self.hann) {
                *v = s[channel] * h;
            }
            if self.fft.process(&mut input, &mut output).is_err() {
                continue;
            }
            for b in 0..BANDS {
                let (a, z) = (bin(edge(b)), bin(edge(b + 1)));
                // the lowest bands are narrower than a bin: in between two of them
                let between = |x: f32| output[x as usize].norm() * (1.0 - x.fract()) + output[x as usize + 1].norm() * x.fract();
                let peak = (a.ceil() as usize..=z as usize).map(|i| output[i].norm()).fold(between((a + z) / 2.0), f32::max);
                // music gets weaker towards the treble; this brings it level
                out[channel * BANDS + b] = peak * edge(b).sqrt();
            }
        }
        out
    }
}

fn peak(l: &Levels) -> f32 {
    l.iter().fold(0.0, |m, &v| m.max(v))
}

/// Up at once, down over a few frames; short peaks may go over 1.
fn settle(now: &mut Levels, last: &mut Levels, full: f32) {
    for (v, last) in now.iter_mut().zip(last) {
        *v = (*v / full).sqrt().min(1.5).max(*last * 0.8);
        *last = *v;
    }
}

/// The levels of a whole song (at `RATE`), `fps` times a second.
pub fn levels(sound: impl Iterator<Item = [f32; 2]>, fps: usize) -> Vec<Levels> {
    let bands = Bands::new(RATE);
    // the moment is in the middle of the window
    let mut ring = vec![[0.0; 2]; WINDOW];
    let (mut at, mut n, mut out) = (0, 0, Vec::new());
    let mut samples = None;
    let mut sound = sound.fuse();
    loop {
        let s = sound.next();
        if s.is_none() && samples.is_none() {
            samples = Some(n);
        }
        if n == out.len() * RATE as usize / fps + WINDOW / 2 {
            if samples.is_some_and(|all| out.len() > all * fps / RATE as usize) {
                break;
            }
            out.push(bands.of(ring[at..].iter().chain(&ring[..at])));
        }
        ring[at] = s.unwrap_or_default();
        at = (at + 1) % WINDOW;
        n += 1;
    }
    // a quiet song moves as much as a loud one
    let mut peaks: Vec<f32> = out.iter().map(peak).collect();
    peaks.sort_by(f32::total_cmp);
    let full = peaks[(peaks.len() - 1) * 9 / 10].max(1e-3);
    let mut last = [0.0; 2 * BANDS];
    out.iter_mut().for_each(|f| settle(f, &mut last, full));
    out
}

/// The levels of sound as it is played, when what comes is not known yet.
pub struct Live {
    bands: Bands,
    full: f32,
    last: Levels,
}

/// Weaker than this is the end of a reverb, not music (about -50 dB).
const QUIET: f32 = 100.0;

impl Live {
    pub fn new(rate: u32) -> Self {
        Live { bands: Bands::new(rate), full: QUIET, last: [0.0; 2 * BANDS] }
    }

    /// For the newest `WINDOW` frames, about 30 times a second.
    pub fn levels(&mut self, sound: &[[f32; 2]]) -> Levels {
        let mut now = self.bands.of(sound.iter());
        // follows a louder song at once and a quieter one in half a minute
        self.full = (self.full * 0.998).max(peak(&now) * 0.8).max(QUIET);
        settle(&mut now, &mut self.last, self.full);
        now
    }
}

/// As a JavaScript array.
pub fn json(l: &Levels) -> String {
    format!("[{}]", l.iter().map(|v| format!("{v:.3}")).collect::<Vec<_>>().join(","))
}

/// Made up, for a still picture of a page.
#[allow(dead_code)] // not the player's
pub fn example() -> Levels {
    std::array::from_fn(|i| {
        let b = (i % BANDS) as f32;
        (0.85 - b * 0.009) * (0.65 + 0.35 * (b * 0.9).sin() * (b * 0.37).cos())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tone_is_in_its_band_and_channel_at_its_time() {
        // 1 s of silence, then 1000 Hz on the left only
        let sound: Vec<[f32; 2]> = (0..RATE as usize * 3).map(|i| [if i < RATE as usize { 0.0 } else { (i as f32 * 1000.0 * std::f32::consts::TAU / RATE as f32).sin() * 0.1 }, 0.0]).collect();
        let l = levels(sound.iter().copied(), 30);
        assert!(l.len() == 91 && l[20].iter().all(|&v| v < 0.01));
        let top = (0..128).max_by(|&a, &b| l[60][a].total_cmp(&l[60][b])).unwrap();
        let band = ((1000.0 / LOW).ln() / (HIGH / LOW).ln() * BANDS as f32) as usize;
        assert!(top.abs_diff(band) <= 1 && l[60][top] > 0.9, "{top} {band} {}", l[60][top]);
        assert!(l[60][64..].iter().all(|&v| v < 0.01));
        assert!(levels(std::iter::empty(), 30).iter().flatten().all(|v| *v == 0.0));
    }

    #[test]
    fn live_levels_follow_the_loudness() {
        let tone = |gain: f32| -> Vec<[f32; 2]> { (0..WINDOW).map(|i| [(i as f32 * 1000.0 * std::f32::consts::TAU / 48000.0).sin() * gain; 2]).collect() };
        let (loud, soft) = (tone(0.5), tone(0.05));
        let mut live = Live::new(48000);
        let first = peak(&live.levels(&loud));
        assert!((1.0..1.5).contains(&first), "{first}");
        let dropped = (0..30).map(|_| peak(&live.levels(&soft))).last().unwrap();
        let later = (0..1500).map(|_| peak(&live.levels(&soft))).last().unwrap();
        assert!(dropped < 0.5 && later > 0.9, "{dropped} {later}");
        let silent = (0..60).map(|_| peak(&live.levels(&tone(0.0)))).last().unwrap();
        assert!(silent < 0.01);
    }
}
