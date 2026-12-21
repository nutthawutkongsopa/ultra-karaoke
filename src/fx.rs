//! Audio effects (replacing BASS FX): graphic EQ, reverb, chorus, echo, compressor,
//! distortion, auto-wah. All process stereo blocks in place.

use std::f32::consts::PI;

/// ISO 1/3-octave centres (31-band EQ); every other one gives the 15-band EQ.
pub const EQ31_FREQS: [f32; 31] = [
    20.0, 25.0, 31.5, 40.0, 50.0, 63.0, 80.0, 100.0, 125.0, 160.0, 200.0, 250.0, 315.0, 400.0, 500.0, 630.0, 800.0,
    1000.0, 1250.0, 1600.0, 2000.0, 2500.0, 3150.0, 4000.0, 5000.0, 6300.0, 8000.0, 10000.0, 12500.0, 16000.0, 20000.0,
];

pub fn eq15_freqs() -> Vec<f32> {
    EQ31_FREQS.iter().skip(1).step_by(2).copied().collect() // ISO 2/3-octave: 25 Hz … 16 kHz
}

#[derive(Clone, Copy, Default)]
struct Biquad {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
    z1: [f32; 2],
    z2: [f32; 2],
}

impl Biquad {
    /// RBJ peaking EQ.
    fn peaking(sr: f32, f: f32, q: f32, db: f32) -> Self {
        let f = f.min(sr * 0.45);
        let a = 10f32.powf(db / 40.0);
        let w = 2.0 * PI * f / sr;
        let alpha = w.sin() / (2.0 * q);
        let a0 = 1.0 + alpha / a;
        Biquad {
            b0: (1.0 + alpha * a) / a0,
            b1: -2.0 * w.cos() / a0,
            b2: (1.0 - alpha * a) / a0,
            a1: -2.0 * w.cos() / a0,
            a2: (1.0 - alpha / a) / a0,
            ..Default::default()
        }
    }

    fn set_bandpass(&mut self, sr: f32, f: f32, q: f32) {
        let w = 2.0 * PI * f.clamp(20.0, sr * 0.45) / sr;
        let alpha = w.sin() / (2.0 * q);
        let a0 = 1.0 + alpha;
        self.b0 = alpha / a0;
        self.b1 = 0.0;
        self.b2 = -alpha / a0;
        self.a1 = -2.0 * w.cos() / a0;
        self.a2 = (1.0 - alpha) / a0;
    }

    fn lowpass(sr: f32, f: f32) -> Self {
        let w = 2.0 * PI * f.clamp(20.0, sr * 0.45) / sr;
        let alpha = w.sin() / (2.0 * 0.707);
        let a0 = 1.0 + alpha;
        Biquad {
            b0: (1.0 - w.cos()) / 2.0 / a0,
            b1: (1.0 - w.cos()) / a0,
            b2: (1.0 - w.cos()) / 2.0 / a0,
            a1: -2.0 * w.cos() / a0,
            a2: (1.0 - alpha) / a0,
            ..Default::default()
        }
    }

    #[inline]
    fn run(&mut self, c: usize, x: f32) -> f32 {
        // transposed direct form II
        let y = self.b0 * x + self.z1[c];
        self.z1[c] = self.b1 * x - self.a1 * y + self.z2[c];
        self.z2[c] = self.b2 * x - self.a2 * y;
        y
    }
}

/// Graphic EQ: one peaking filter per band, gains in dB (±12).
pub struct Eq {
    freqs: Vec<f32>,
    q: f32,
    sr: f32,
    gains: Vec<f32>,
    bands: Vec<Biquad>,
}

impl Eq {
    pub fn new(sr: f32, freqs: Vec<f32>) -> Self {
        // bandwidth = band spacing: 1/3 octave for 31 bands, 2/3 for 15
        let q = if freqs.len() > 20 { 4.32 } else { 2.15 };
        let n = freqs.len();
        Eq { freqs, q, sr, gains: vec![0.0; n], bands: vec![Biquad::default(); n] }
    }

    pub fn set_gains(&mut self, gains: &[f32]) {
        if gains == self.gains.as_slice() {
            return;
        }
        for (i, (&f, &g)) in self.freqs.iter().zip(gains).enumerate() {
            if self.gains[i] != g {
                let z = (self.bands[i].z1, self.bands[i].z2);
                self.bands[i] = Biquad::peaking(self.sr, f, self.q, g.clamp(-12.0, 12.0));
                (self.bands[i].z1, self.bands[i].z2) = z;
                self.gains[i] = g;
            }
        }
    }

    pub fn process(&mut self, l: &mut [f32], r: &mut [f32]) {
        for (i, b) in self.bands.iter_mut().enumerate() {
            if self.gains[i] == 0.0 {
                continue;
            }
            for (x, y) in l.iter_mut().zip(r.iter_mut()) {
                *x = b.run(0, *x);
                *y = b.run(1, *y);
            }
        }
    }
}

// ---------- reverb (Freeverb) ----------

struct Comb {
    buf: Vec<f32>,
    i: usize,
    store: f32,
}

impl Comb {
    fn new(n: usize) -> Self {
        Comb { buf: vec![0.0; n.max(1)], i: 0, store: 0.0 }
    }
    #[inline]
    fn run(&mut self, x: f32, feedback: f32, damp: f32) -> f32 {
        let y = self.buf[self.i];
        self.store = y * (1.0 - damp) + self.store * damp;
        self.buf[self.i] = x + self.store * feedback;
        self.i = (self.i + 1) % self.buf.len();
        y
    }
}

struct Allpass {
    buf: Vec<f32>,
    i: usize,
}

impl Allpass {
    fn new(n: usize) -> Self {
        Allpass { buf: vec![0.0; n.max(1)], i: 0 }
    }
    #[inline]
    fn run(&mut self, x: f32) -> f32 {
        let b = self.buf[self.i];
        self.buf[self.i] = x + b * 0.5;
        self.i = (self.i + 1) % self.buf.len();
        b - x
    }
}

pub struct Reverb {
    combs: [Vec<Comb>; 2],
    alls: [Vec<Allpass>; 2],
    /// 0..1
    pub room: f32,
    pub damp: f32,
    pub wet: f32,
    pub width: f32,
}

impl Reverb {
    pub fn new(sr: f32) -> Self {
        let k = sr / 44100.0;
        let combs = [1116, 1188, 1277, 1356, 1422, 1491, 1557, 1617];
        let alls = [556, 441, 341, 225];
        let mk = |spread: usize| -> (Vec<Comb>, Vec<Allpass>) {
            (
                combs.iter().map(|&n| Comb::new(((n + spread) as f32 * k) as usize)).collect(),
                alls.iter().map(|&n| Allpass::new(((n + spread) as f32 * k) as usize)).collect(),
            )
        };
        let (cl, al) = mk(0);
        let (cr, ar) = mk(23);
        Reverb { combs: [cl, cr], alls: [al, ar], room: 0.6, damp: 0.4, wet: 0.25, width: 1.0 }
    }

    pub fn process(&mut self, l: &mut [f32], r: &mut [f32]) {
        let fb = 0.7 + self.room.clamp(0.0, 1.0) * 0.28;
        let damp = self.damp.clamp(0.0, 1.0) * 0.4;
        let (w1, w2) = (self.wet * (self.width / 2.0 + 0.5), self.wet * ((1.0 - self.width) / 2.0));
        for (x, y) in l.iter_mut().zip(r.iter_mut()) {
            let input = (*x + *y) * 0.015;
            let out = [0, 1].map(|c| {
                let mut s = 0.0;
                for comb in &mut self.combs[c] {
                    s += comb.run(input, fb, damp);
                }
                for a in &mut self.alls[c] {
                    s = a.run(s);
                }
                s
            });
            *x += out[0] * w1 + out[1] * w2;
            *y += out[1] * w1 + out[0] * w2;
        }
    }
}

// ---------- delay-based: chorus, echo ----------

struct Delay {
    buf: Vec<[f32; 2]>,
    w: usize,
}

impl Delay {
    fn new(len: usize) -> Self {
        Delay { buf: vec![[0.0; 2]; len.max(2)], w: 0 }
    }
    fn push(&mut self, s: [f32; 2]) {
        self.buf[self.w] = s;
        self.w = (self.w + 1) % self.buf.len();
    }
    /// Sample `d` (fractional, >= 1) behind the most recent write.
    fn tap(&self, c: usize, d: f32) -> f32 {
        let n = self.buf.len();
        let d = d.clamp(1.0, (n - 2) as f32);
        let p = (self.w + n) as f32 - d;
        let (i, f) = (p.floor() as usize, p.fract());
        let a = self.buf[(i + n - 1) % n][c];
        let b = self.buf[i % n][c];
        a + (b - a) * f
    }
}

pub struct Chorus {
    sr: f32,
    d: Delay,
    phase: f32,
    pub rate: f32,
    /// depth in ms
    pub depth: f32,
    pub mix: f32,
}

impl Chorus {
    pub fn new(sr: f32) -> Self {
        Chorus { sr, d: Delay::new((sr * 0.05) as usize), phase: 0.0, rate: 0.8, depth: 3.0, mix: 0.35 }
    }
    pub fn process(&mut self, l: &mut [f32], r: &mut [f32]) {
        let base = 0.012 * self.sr;
        for (x, y) in l.iter_mut().zip(r.iter_mut()) {
            self.d.push([*x, *y]);
            self.phase = (self.phase + self.rate / self.sr) % 1.0;
            let m = self.depth * 0.001 * self.sr;
            let dl = base + m * (2.0 * PI * self.phase).sin();
            let dr = base + m * (2.0 * PI * self.phase + PI / 2.0).sin();
            *x = *x * (1.0 - self.mix) + self.d.tap(0, dl) * self.mix;
            *y = *y * (1.0 - self.mix) + self.d.tap(1, dr) * self.mix;
        }
    }
}

pub struct Echo {
    sr: f32,
    d: Delay,
    /// ms
    pub time: f32,
    pub feedback: f32,
    pub mix: f32,
}

impl Echo {
    pub fn new(sr: f32) -> Self {
        Echo { sr, d: Delay::new((sr * 2.1) as usize), time: 350.0, feedback: 0.35, mix: 0.3 }
    }
    pub fn process(&mut self, l: &mut [f32], r: &mut [f32]) {
        let dt = (self.time.clamp(10.0, 2000.0) * 0.001 * self.sr).max(1.0);
        for (x, y) in l.iter_mut().zip(r.iter_mut()) {
            let (el, er) = (self.d.tap(0, dt), self.d.tap(1, dt));
            self.d.push([*x + el * self.feedback, *y + er * self.feedback]);
            *x += el * self.mix;
            *y += er * self.mix;
        }
    }
}

// ---------- dynamics / colour ----------

pub struct Compressor {
    sr: f32,
    env: f32,
    pub threshold: f32, // dB
    pub ratio: f32,
    pub attack: f32,  // ms
    pub release: f32, // ms
    pub makeup: f32,  // dB
}

impl Compressor {
    pub fn new(sr: f32) -> Self {
        Compressor { sr, env: 0.0, threshold: -18.0, ratio: 4.0, attack: 10.0, release: 120.0, makeup: 4.0 }
    }
    pub fn process(&mut self, l: &mut [f32], r: &mut [f32]) {
        let ca = (-1.0 / (self.attack.max(0.1) * 0.001 * self.sr)).exp();
        let cr = (-1.0 / (self.release.max(1.0) * 0.001 * self.sr)).exp();
        let mk = 10f32.powf(self.makeup / 20.0);
        for (x, y) in l.iter_mut().zip(r.iter_mut()) {
            let lvl = x.abs().max(y.abs());
            let c = if lvl > self.env { ca } else { cr };
            self.env = lvl + c * (self.env - lvl);
            let db = 20.0 * self.env.max(1e-9).log10();
            let over = db - self.threshold;
            let gain_db = if over > 0.0 { -over * (1.0 - 1.0 / self.ratio.max(1.0)) } else { 0.0 };
            let g = 10f32.powf(gain_db / 20.0) * mk;
            *x *= g;
            *y *= g;
        }
    }
}

pub struct Distortion {
    tone: Biquad,
    tone_hz: f32,
    sr: f32,
    pub drive: f32, // dB
    pub mix: f32,
}

impl Distortion {
    pub fn new(sr: f32) -> Self {
        Distortion { tone: Biquad::lowpass(sr, 5000.0), tone_hz: 5000.0, sr, drive: 18.0, mix: 0.6 }
    }
    pub fn set_tone(&mut self, hz: f32) {
        if hz != self.tone_hz {
            self.tone = Biquad::lowpass(self.sr, hz);
            self.tone_hz = hz;
        }
    }
    pub fn process(&mut self, l: &mut [f32], r: &mut [f32]) {
        let g = 10f32.powf(self.drive / 20.0);
        let norm = 1.0 / g.tanh().max(1e-3);
        for (x, y) in l.iter_mut().zip(r.iter_mut()) {
            let dx = self.tone.run(0, (*x * g).tanh() * norm * 0.5);
            let dy = self.tone.run(1, (*y * g).tanh() * norm * 0.5);
            *x = *x * (1.0 - self.mix) + dx * self.mix;
            *y = *y * (1.0 - self.mix) + dy * self.mix;
        }
    }
}

pub struct AutoWah {
    sr: f32,
    env: f32,
    bp: Biquad,
    n: usize,
    pub sensitivity: f32,
    pub min_hz: f32,
    pub max_hz: f32,
    pub mix: f32,
}

impl AutoWah {
    pub fn new(sr: f32) -> Self {
        AutoWah { sr, env: 0.0, bp: Biquad::default(), n: 0, sensitivity: 4.0, min_hz: 300.0, max_hz: 2500.0, mix: 0.7 }
    }
    pub fn process(&mut self, l: &mut [f32], r: &mut [f32]) {
        let rel = (-1.0 / (0.08 * self.sr)).exp();
        for (x, y) in l.iter_mut().zip(r.iter_mut()) {
            let lvl = (x.abs() + y.abs()) * 0.5;
            self.env = if lvl > self.env { lvl } else { lvl + rel * (self.env - lvl) };
            if self.n.is_multiple_of(16) {
                let f = self.min_hz + (self.max_hz - self.min_hz) * (self.env * self.sensitivity).min(1.0);
                self.bp.set_bandpass(self.sr, f, 2.5);
            }
            self.n += 1;
            let (wx, wy) = (self.bp.run(0, *x) * 2.0, self.bp.run(1, *y) * 2.0);
            *x = *x * (1.0 - self.mix) + wx * self.mix;
            *y = *y * (1.0 - self.mix) + wy * self.mix;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const SR: f32 = 48000.0;

    fn sine(f: f32, n: usize, amp: f32) -> Vec<f32> {
        (0..n).map(|i| amp * (2.0 * PI * f * i as f32 / SR).sin()).collect()
    }
    fn rms(x: &[f32]) -> f32 {
        (x.iter().map(|s| s * s).sum::<f32>() / x.len() as f32).sqrt()
    }
    fn db(a: f32, b: f32) -> f32 {
        20.0 * (a / b).log10()
    }

    #[test]
    fn eq_boosts_its_band_only() {
        let mut eq = Eq::new(SR, EQ31_FREQS.to_vec());
        let mut g = vec![0.0; 31];
        g[17] = 12.0; // 1 kHz
        eq.set_gains(&g);
        for (f, want) in [(1000.0, 12.0), (100.0, 0.0), (10000.0, 0.0)] {
            let (mut l, mut r) = (sine(f, 48000, 0.1), sine(f, 48000, 0.1));
            let before = rms(&l[24000..]);
            eq.process(&mut l, &mut r);
            let got = db(rms(&l[24000..]), before);
            assert!((got - want).abs() < 1.0, "{f} Hz: {got:.2} dB, want {want}");
        }
        assert_eq!(eq15_freqs().len(), 15);
    }

    #[test]
    fn compressor_reduces_loud_signal() {
        let mut c = Compressor::new(SR);
        c.makeup = 0.0;
        let (mut l, mut r) = (sine(440.0, 48000, 0.9), sine(440.0, 48000, 0.9));
        c.process(&mut l, &mut r);
        let reduction = db(rms(&l[24000..]), 0.9 / 2f32.sqrt());
        assert!(reduction < -6.0, "{reduction}");
        let (mut q, mut q2) = (sine(440.0, 48000, 0.01), sine(440.0, 48000, 0.01));
        c.env = 0.0;
        c.process(&mut q, &mut q2);
        assert!(db(rms(&q[24000..]), 0.01 / 2f32.sqrt()).abs() < 0.5); // below threshold: untouched
    }

    #[test]
    fn echo_repeats_after_its_time() {
        let mut e = Echo::new(SR);
        e.time = 100.0;
        e.mix = 1.0;
        e.feedback = 0.0;
        let mut l = vec![0f32; 9600];
        l[0] = 1.0;
        let mut r = l.clone();
        e.process(&mut l, &mut r);
        let at = l.iter().enumerate().skip(1).max_by(|a, b| a.1.abs().total_cmp(&b.1.abs())).unwrap().0;
        assert!((at as i32 - 4800).abs() <= 1, "{at}");
    }

    #[test]
    fn effects_stay_finite_and_bounded() {
        let mut l = sine(220.0, 48000, 0.8);
        let mut r = sine(330.0, 48000, 0.8);
        Reverb::new(SR).process(&mut l, &mut r);
        Chorus::new(SR).process(&mut l, &mut r);
        Distortion::new(SR).process(&mut l, &mut r);
        AutoWah::new(SR).process(&mut l, &mut r);
        assert!(l.iter().chain(&r).all(|s| s.is_finite() && s.abs() < 4.0));
        assert!(rms(&l) > 0.05);
    }
}
