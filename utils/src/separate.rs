//! Stem separation: a stereo 44.1 kHz mix into (instrumental, vocals).

use crate::models::{self, Progress};
use half::f16;
use ort::session::Session;
use ort::value::Tensor;
use realfft::RealFftPlanner;
use realfft::num_complex::Complex;

#[derive(Clone, Copy, PartialEq)]
pub enum Model {
    /// UVR MDX-Net Inst HQ 4: small and quick.
    Fast,
    /// Mel-Band RoFormer (Kim): cleaner, several times slower and needs a few GB of RAM.
    Best,
}

/// Planar stereo: `[left, right]`.
pub type Stereo = [Vec<f32>; 2];

/// Returns (music, vocals). Without `cut_chorus` only the lead counts as vocals: a second pass takes
/// the backing vocals out of the vocal stem and puts them back into the music.
pub fn separate(model: Model, mix: &Stereo, cut_chorus: bool, progress: Progress) -> Result<(Stereo, Stereo), String> {
    let (mut music, vocals) = first_pass(model, mix, progress)?;
    if cut_chorus {
        return Ok((music, vocals));
    }
    let session = models::session(&models::KARA, progress)?;
    // the model's "instrumental" is everything but the lead, which here is the backing vocals
    let (backing, lead) = mdx(&vocals, session, KARA2, "กำลังแยกคอรัส", progress)?;
    for (m, b) in music.iter_mut().zip(&backing) {
        m.iter_mut().zip(b).for_each(|(m, b)| *m += b);
    }
    Ok((music, lead))
}

fn first_pass(model: Model, mix: &Stereo, progress: Progress) -> Result<(Stereo, Stereo), String> {
    match model {
        Model::Fast => mdx(mix, models::session(&models::MDX, progress)?, HQ4, "กำลังแยกเสียงร้อง", progress),
        Model::Best => melband(mix, models::session(&models::MELBAND, progress)?, progress),
    }
}

/// Short-time Fourier transform as `torch.stft(center=True)` with a periodic Hann window.
struct Stft {
    n_fft: usize,
    hop: usize,
    window: Vec<f32>,
    fwd: std::sync::Arc<dyn realfft::RealToComplex<f32>>,
    inv: std::sync::Arc<dyn realfft::ComplexToReal<f32>>,
}

impl Stft {
    fn new(n_fft: usize, hop: usize) -> Self {
        let mut plan = RealFftPlanner::<f32>::new();
        let window = (0..n_fft).map(|i| 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / n_fft as f32).cos()).collect();
        Stft { n_fft, hop, window, fwd: plan.plan_fft_forward(n_fft), inv: plan.plan_fft_inverse(n_fft) }
    }

    /// `frames × (n_fft/2+1)` bins of a signal of `(frames-1) × hop` samples.
    fn forward(&self, x: &[f32]) -> Vec<Vec<Complex<f32>>> {
        let half = self.n_fft / 2;
        let n = x.len();
        let mut padded = Vec::with_capacity(n + self.n_fft);
        padded.extend((1..=half).rev().map(|i| x[i]));
        padded.extend_from_slice(x);
        padded.extend((1..=half).map(|i| x[n - 1 - i]));
        (0..=n / self.hop)
            .map(|t| {
                let mut frame: Vec<f32> = padded[t * self.hop..t * self.hop + self.n_fft].iter().zip(&self.window).map(|(a, w)| a * w).collect();
                let mut spec = self.fwd.make_output_vec();
                self.fwd.process(&mut frame, &mut spec).expect("fft sizes match");
                spec
            })
            .collect()
    }

    fn inverse(&self, frames: &[Vec<Complex<f32>>]) -> Vec<f32> {
        let len = (frames.len() - 1) * self.hop + self.n_fft;
        let (mut out, mut norm) = (vec![0.0f32; len], vec![0.0f32; len]);
        for (t, spec) in frames.iter().enumerate() {
            let mut spec = spec.clone();
            spec[0].im = 0.0;
            spec[self.n_fft / 2].im = 0.0;
            let mut frame = self.inv.make_output_vec();
            self.inv.process(&mut spec, &mut frame).expect("fft sizes match");
            for i in 0..self.n_fft {
                out[t * self.hop + i] += frame[i] / self.n_fft as f32 * self.window[i];
                norm[t * self.hop + i] += self.window[i] * self.window[i];
            }
        }
        let half = self.n_fft / 2;
        (half..len - half).map(|i| out[i] / norm[i].max(1e-8)).collect()
    }
}

const MDX_NFFT: usize = 5120;
const MDX_HOP: usize = 1024;
const MDX_FRAMES: usize = 256;
/// What differs between the MDX-Net models: frequency bins used and the output gain.
#[derive(Clone, Copy)]
struct Mdx {
    bins: usize,
    compensate: f32,
}
const HQ4: Mdx = Mdx { bins: 2560, compensate: 1.019 };
const KARA2: Mdx = Mdx { bins: 2048, compensate: 1.065 };

fn mdx(mix: &Stereo, mut session: Session, Mdx { bins, compensate }: Mdx, label: &str, progress: Progress) -> Result<(Stereo, Stereo), String> {
    let stft = Stft::new(MDX_NFFT, MDX_HOP);
    let chunk = MDX_HOP * (MDX_FRAMES - 1);
    // the edges of every window are thrown away (UVR's "trim")
    let trim = MDX_NFFT / 2;
    let gen_len = chunk - 2 * trim;
    let n = mix[0].len();
    let pad = gen_len - n % gen_len;
    let padded: Stereo = std::array::from_fn(|c| {
        let mut v = vec![0.0; trim];
        v.extend_from_slice(&mix[c]);
        v.resize(trim + n + pad + trim, 0.0);
        v
    });
    let mut inst: Stereo = [Vec::with_capacity(n + pad), Vec::with_capacity(n + pad)];
    let steps = (n + pad) / gen_len;
    for step in 0..steps {
        progress(label, step as f32 / steps as f32);
        let start = step * gen_len;
        // planes: left re, left im, right re, right im
        let mut input = vec![0.0f32; 4 * bins * MDX_FRAMES];
        for c in 0..2 {
            for (t, frame) in stft.forward(&padded[c][start..start + chunk]).iter().enumerate() {
                for f in 3..bins {
                    input[(2 * c * bins + f) * MDX_FRAMES + t] = frame[f].re;
                    input[((2 * c + 1) * bins + f) * MDX_FRAMES + t] = frame[f].im;
                }
            }
        }
        let tensor = Tensor::from_array(([1, 4, bins, MDX_FRAMES], input)).map_err(|e| e.to_string())?;
        let out = session.run(ort::inputs!["input" => tensor]).map_err(|e| e.to_string())?;
        let (_, data) = out["output"].try_extract_tensor::<f32>().map_err(|e| e.to_string())?;
        for c in 0..2 {
            let frames: Vec<Vec<Complex<f32>>> = (0..MDX_FRAMES)
                .map(|t| {
                    let mut v = vec![Complex::new(0.0, 0.0); MDX_NFFT / 2 + 1];
                    for f in 0..bins {
                        v[f] = Complex::new(data[(2 * c * bins + f) * MDX_FRAMES + t], data[((2 * c + 1) * bins + f) * MDX_FRAMES + t]);
                    }
                    v
                })
                .collect();
            let wave = stft.inverse(&frames);
            inst[c].extend(wave[trim..chunk - trim].iter().map(|s| s * compensate));
        }
    }
    inst.iter_mut().for_each(|c| c.truncate(n));
    let vocals = std::array::from_fn(|c| mix[c].iter().zip(&inst[c]).map(|(m, i)| m - i).collect());
    Ok((inst, vocals))
}

const MEL_CHUNK: usize = 352_800;

fn melband(mix: &Stereo, mut session: Session, progress: Progress) -> Result<(Stereo, Stereo), String> {
    let n = mix[0].len();
    let fade = MEL_CHUNK / 4;
    let step = MEL_CHUNK - fade;
    let total = n + 2 * fade;
    let steps = total.saturating_sub(fade).div_ceil(step).max(1);
    let len = steps * step + fade;
    let mut sum = [vec![0.0f32; len], vec![0.0; len], vec![0.0; len], vec![0.0; len]]; // vocal L R, other L R
    let mut weight = vec![0.0f32; len];
    for s in 0..steps {
        progress("กำลังแยกเสียงร้อง (โมเดลคุณภาพ ใช้เวลานาน)", s as f32 / steps as f32);
        let start = s * step;
        let mut input = vec![0.0f32; 2 * MEL_CHUNK];
        for c in 0..2 {
            for i in 0..MEL_CHUNK {
                // the signal sits `fade` samples in, so both ends get full-weight context
                if let Some(v) = (start + i).checked_sub(fade).and_then(|j| mix[c].get(j)) {
                    input[c * MEL_CHUNK + i] = *v;
                }
            }
        }
        let tensor = Tensor::from_array(([1, 2, MEL_CHUNK], input)).map_err(|e| e.to_string())?;
        let out = session.run(ort::inputs!["mix" => tensor]).map_err(|e| e.to_string())?;
        let (_, data) = out["sources"].try_extract_tensor::<f16>().map_err(|e| e.to_string())?;
        for i in 0..MEL_CHUNK {
            let w = ((i + 1).min(MEL_CHUNK - i) as f32 / fade as f32).min(1.0);
            for (k, plane) in sum.iter_mut().enumerate() {
                plane[start + i] += data[k * MEL_CHUNK + i].to_f32() * w;
            }
            weight[start + i] += w;
        }
    }
    let cut = |k: usize| (fade..fade + n).map(|i| sum[k][i] / weight[i]).collect::<Vec<f32>>();
    Ok(([cut(2), cut(3)], [cut(0), cut(1)]))
}

pub fn planar(interleaved: &[f32]) -> Stereo {
    std::array::from_fn(|c| interleaved.iter().skip(c).step_by(2).copied().collect())
}

pub fn interleave(s: &Stereo) -> Vec<f32> {
    s[0].iter().zip(&s[1]).flat_map(|(l, r)| [*l, *r]).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stft_roundtrip() {
        let stft = Stft::new(MDX_NFFT, MDX_HOP);
        let x: Vec<f32> = (0..MDX_HOP * 15).map(|i| (i as f32 * 0.03).sin() * 0.5).collect();
        let back = stft.inverse(&stft.forward(&x));
        assert_eq!(back.len(), x.len());
        assert!(x.iter().zip(&back).all(|(a, b)| (a - b).abs() < 1e-3));
    }
}
