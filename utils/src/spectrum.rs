//! What Wallpaper Engine gives a page that listens to the music: 64 levels of the left channel and
//! 64 of the right, from bass to treble, mostly 0..1.

use std::path::PathBuf;

const RATE: u32 = 44100;
/// Samples looked at for one moment (93 ms).
const WINDOW: usize = 4096;
const BANDS: usize = 64;
const LOW: f32 = 40.0;
const HIGH: f32 = 16000.0;

pub type Levels = [f32; 2 * BANDS];

/// The levels at every video frame of the song; several files sound together.
pub fn of(sound: &[PathBuf], fps: usize) -> Result<Vec<Levels>, String> {
    let mut mix: Vec<f32> = Vec::new();
    for s in sound {
        let one = crate::audio::decode(s, RATE, 2)?;
        mix.resize(mix.len().max(one.len()), 0.0);
        mix.iter_mut().zip(one).for_each(|(m, s)| *m += s);
    }
    Ok(levels(&mix, fps))
}

fn levels(stereo: &[f32], fps: usize) -> Vec<Levels> {
    let fft = realfft::RealFftPlanner::<f32>::new().plan_fft_forward(WINDOW);
    let (mut input, mut output) = (fft.make_input_vec(), fft.make_output_vec());
    let hann: Vec<f32> = (0..WINDOW).map(|i| 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / WINDOW as f32).cos()).collect();
    let edge = |b: usize| LOW * (HIGH / LOW).powf(b as f32 / BANDS as f32);
    let bin = |hz: f32| hz * WINDOW as f32 / RATE as f32;
    let samples = stereo.len() / 2;
    let mut out = vec![[0.0; 2 * BANDS]; samples * fps / RATE as usize + 1];
    for (n, frame) in out.iter_mut().enumerate() {
        // the moment is in the middle of the window
        let from = (n * RATE as usize / fps) as isize - WINDOW as isize / 2;
        for channel in 0..2 {
            for (i, v) in input.iter_mut().enumerate() {
                let at = from + i as isize;
                *v = if (0..samples as isize).contains(&at) { stereo[at as usize * 2 + channel] * hann[i] } else { 0.0 };
            }
            if fft.process(&mut input, &mut output).is_err() {
                continue;
            }
            for b in 0..BANDS {
                let (a, z) = (bin(edge(b)), bin(edge(b + 1)));
                // the lowest bands are narrower than a bin: in between two of them
                let between = |x: f32| output[x as usize].norm() * (1.0 - x.fract()) + output[x as usize + 1].norm() * x.fract();
                let peak = (a.ceil() as usize..=z as usize).map(|i| output[i].norm()).fold(between((a + z) / 2.0), f32::max);
                // music gets weaker towards the treble; this brings it level
                frame[channel * BANDS + b] = peak * edge(b).sqrt();
            }
        }
    }
    // a quiet song moves as much as a loud one; short peaks may go over 1
    let mut peaks: Vec<f32> = out.iter().map(|f| f.iter().fold(0.0, |m: f32, &v| m.max(v))).collect();
    peaks.sort_by(f32::total_cmp);
    let full = peaks[(peaks.len() - 1) * 9 / 10].max(1e-3);
    let mut last = [0.0; 2 * BANDS];
    for frame in &mut out {
        for (v, last) in frame.iter_mut().zip(&mut last) {
            // up at once, down over a few frames
            *v = (*v / full).sqrt().min(1.5).max(*last * 0.8);
            *last = *v;
        }
    }
    out
}

/// Made up, for a still picture of a page.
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
        let sound: Vec<f32> = (0..RATE as usize * 3).flat_map(|i| [if i < RATE as usize { 0.0 } else { (i as f32 * 1000.0 * std::f32::consts::TAU / RATE as f32).sin() * 0.1 }, 0.0]).collect();
        let l = levels(&sound, 30);
        assert!(l.len() == 91 && l[20].iter().all(|&v| v < 0.01));
        let top = (0..128).max_by(|&a, &b| l[60][a].total_cmp(&l[60][b])).unwrap();
        let band = ((1000.0 / LOW).ln() / (HIGH / LOW).ln() * BANDS as f32) as usize;
        assert!(top.abs_diff(band) <= 1 && l[60][top] > 0.9, "{top} {band} {}", l[60][top]);
        assert!(l[60][64..].iter().all(|&v| v < 0.01));
        assert!(levels(&[], 30).iter().flatten().all(|v| *v == 0.0));
    }
}
