//! Audio routing config (HandyKaraoke bus groups, FX, SoundFont map, MIDI out) and the
//! runtime FX instances built from it. Persisted as JSON in the settings table.

use crate::fx;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum FxKind {
    Eq15,
    Eq31,
    Reverb,
    Chorus,
    Echo,
    Compressor,
    Distortion,
    AutoWah,
}

pub const FX_KINDS: [FxKind; 8] =
    [FxKind::Eq15, FxKind::Eq31, FxKind::Reverb, FxKind::Chorus, FxKind::Echo, FxKind::Compressor, FxKind::Distortion, FxKind::AutoWah];

/// (name, min, max, default) for each parameter of an effect.
pub type Param = (&'static str, f32, f32, f32);

impl FxKind {
    pub fn name(self) -> &'static str {
        match self {
            FxKind::Eq15 => "อีควอไลเซอร์ 15 ช่วง",
            FxKind::Eq31 => "อีควอไลเซอร์ 31 ช่วง",
            FxKind::Reverb => "เสียงก้อง",
            FxKind::Chorus => "เสียงประสาน",
            FxKind::Echo => "เสียงสะท้อน",
            FxKind::Compressor => "คอมเพรสเซอร์",
            FxKind::Distortion => "เสียงแตก",
            FxKind::AutoWah => "ออโต้วาว",
        }
    }

    pub fn params(self) -> Vec<Param> {
        match self {
            FxKind::Eq15 => fx::eq15_freqs().iter().map(|&f| (band_label(f), -12.0, 12.0, 0.0)).collect(),
            FxKind::Eq31 => fx::EQ31_FREQS.iter().map(|&f| (band_label(f), -12.0, 12.0, 0.0)).collect(),
            FxKind::Reverb => vec![("ขนาดห้อง", 0.0, 1.0, 0.6), ("ความทึบ", 0.0, 1.0, 0.4), ("ปริมาณก้อง", 0.0, 1.0, 0.25), ("ความกว้าง", 0.0, 1.0, 1.0)],
            FxKind::Chorus => vec![("ความเร็ว (Hz)", 0.05, 5.0, 0.8), ("ความลึก (ms)", 0.5, 10.0, 3.0), ("ผสม", 0.0, 1.0, 0.35)],
            FxKind::Echo => vec![("ระยะเวลา (ms)", 20.0, 2000.0, 350.0), ("ป้อนกลับ", 0.0, 0.9, 0.35), ("ผสม", 0.0, 1.0, 0.3)],
            FxKind::Compressor => vec![
                ("เริ่มกดที่ (dB)", -60.0, 0.0, -18.0),
                ("อัตราส่วน", 1.0, 20.0, 4.0),
                ("เข้า (ms)", 0.1, 200.0, 10.0),
                ("ปล่อย (ms)", 5.0, 1000.0, 120.0),
                ("ชดเชย (dB)", 0.0, 24.0, 4.0),
            ],
            FxKind::Distortion => vec![("ความแตก (dB)", 0.0, 40.0, 18.0), ("โทน (Hz)", 500.0, 12000.0, 5000.0), ("ผสม", 0.0, 1.0, 0.6)],
            FxKind::AutoWah => vec![("ความไว", 0.5, 20.0, 4.0), ("ต่ำสุด (Hz)", 100.0, 1000.0, 300.0), ("สูงสุด (Hz)", 800.0, 5000.0, 2500.0), ("ผสม", 0.0, 1.0, 0.7)],
        }
    }

    pub fn is_eq(self) -> bool {
        matches!(self, FxKind::Eq15 | FxKind::Eq31)
    }
}

fn band_label(f: f32) -> &'static str {
    // built once: 31 labels leaked for the life of the process
    static LABELS: std::sync::OnceLock<Vec<(f32, &'static str)>> = std::sync::OnceLock::new();
    let labels = LABELS.get_or_init(|| {
        fx::EQ31_FREQS
            .iter()
            .map(|&f| (f, &*Box::leak((if f >= 1000.0 { format!("{}k", f / 1000.0) } else { format!("{f}") }).into_boxed_str())))
            .collect()
    });
    labels.iter().find(|l| l.0 == f).map_or("?", |l| l.1)
}

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct FxSlot {
    pub kind: FxKind,
    pub on: bool,
    pub params: Vec<f32>,
}

impl FxSlot {
    pub fn new(kind: FxKind) -> Self {
        FxSlot { kind, on: true, params: kind.params().iter().map(|p| p.3).collect() }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub enum Speaker {
    #[default]
    Stereo,
    Mono,
    Left,
    Right,
}

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct BusCfg {
    pub name: String,
    /// Bit `ch` set = MIDI channel `ch` plays through this bus. Bus 0 also takes every
    /// channel no other bus claims.
    pub channels: u16,
    pub gain: f32,
    pub speaker: Speaker,
    pub fx: Vec<FxSlot>,
}

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct EngineCfg {
    pub buses: Vec<BusCfg>,
    /// Master chain: EQ 31, reverb, chorus (HandyKaraoke's main effects), each switchable.
    pub master: Vec<FxSlot>,
    /// Extra SoundFonts; index 0 is always the main SoundFont from the settings.
    pub extra_soundfonts: Vec<String>,
    /// SoundFont index per program 0..128, index 128 = drum channel.
    pub sf_map: Vec<u8>,
    /// Hardware MIDI out port name per channel (None = internal synth).
    pub midi_out: Vec<Option<String>>,
}

impl Default for EngineCfg {
    fn default() -> Self {
        let mut master = vec![FxSlot::new(FxKind::Eq31), FxSlot::new(FxKind::Reverb), FxSlot::new(FxKind::Chorus)];
        for m in &mut master {
            m.on = false;
        }
        EngineCfg {
            buses: vec![BusCfg { name: "Main".into(), channels: 0xFFFF, gain: 1.0, speaker: Speaker::Stereo, fx: Vec::new() }],
            master,
            extra_soundfonts: Vec::new(),
            sf_map: vec![0; 129],
            midi_out: vec![None; 16],
        }
    }
}

impl EngineCfg {
    /// Bus a channel plays through: the first non-main bus claiming it, else bus 0.
    pub fn bus_of(&self, ch: u8) -> usize {
        self.buses.iter().enumerate().skip(1).find(|(_, b)| b.channels & (1 << ch) != 0).map_or(0, |(i, _)| i)
    }

    /// SoundFont index for a channel's current patch.
    pub fn sf_of(&self, ch: u8, program: u8, n_soundfonts: usize) -> usize {
        let i = if ch == 9 { 128 } else { program as usize };
        (self.sf_map.get(i).copied().unwrap_or(0) as usize).min(n_soundfonts.saturating_sub(1))
    }

    /// Repair a config read from disk (missing/short vectors).
    pub fn sanitize(mut self) -> Self {
        if self.buses.is_empty() {
            self.buses = EngineCfg::default().buses;
        }
        self.sf_map.resize(129, 0);
        self.midi_out.resize(16, None);
        for s in self.buses.iter_mut().flat_map(|b| b.fx.iter_mut()).chain(self.master.iter_mut()) {
            let p = s.kind.params();
            s.params.resize(p.len(), 0.0);
            for (v, (_, lo, hi, _)) in s.params.iter_mut().zip(&p) {
                *v = v.clamp(*lo, *hi);
            }
        }
        self
    }
}

/// A live effect instance.
pub enum FxState {
    Eq(fx::Eq),
    Reverb(fx::Reverb),
    Chorus(fx::Chorus),
    Echo(fx::Echo),
    Compressor(fx::Compressor),
    Distortion(fx::Distortion),
    AutoWah(fx::AutoWah),
}

impl FxState {
    pub fn new(kind: FxKind, sr: f32) -> Self {
        match kind {
            FxKind::Eq15 => FxState::Eq(fx::Eq::new(sr, fx::eq15_freqs())),
            FxKind::Eq31 => FxState::Eq(fx::Eq::new(sr, fx::EQ31_FREQS.to_vec())),
            FxKind::Reverb => FxState::Reverb(fx::Reverb::new(sr)),
            FxKind::Chorus => FxState::Chorus(fx::Chorus::new(sr)),
            FxKind::Echo => FxState::Echo(fx::Echo::new(sr)),
            FxKind::Compressor => FxState::Compressor(fx::Compressor::new(sr)),
            FxKind::Distortion => FxState::Distortion(fx::Distortion::new(sr)),
            FxKind::AutoWah => FxState::AutoWah(fx::AutoWah::new(sr)),
        }
    }

    /// Apply the slot's parameters, then process the block.
    pub fn run(&mut self, p: &[f32], l: &mut [f32], r: &mut [f32]) {
        let v = |i: usize| p.get(i).copied().unwrap_or(0.0);
        match self {
            FxState::Eq(e) => {
                e.set_gains(p);
                e.process(l, r)
            }
            FxState::Reverb(e) => {
                (e.room, e.damp, e.wet, e.width) = (v(0), v(1), v(2), v(3));
                e.process(l, r)
            }
            FxState::Chorus(e) => {
                (e.rate, e.depth, e.mix) = (v(0), v(1), v(2));
                e.process(l, r)
            }
            FxState::Echo(e) => {
                (e.time, e.feedback, e.mix) = (v(0), v(1), v(2));
                e.process(l, r)
            }
            FxState::Compressor(e) => {
                (e.threshold, e.ratio, e.attack, e.release, e.makeup) = (v(0), v(1), v(2), v(3), v(4));
                e.process(l, r)
            }
            FxState::Distortion(e) => {
                e.drive = v(0);
                e.set_tone(v(1));
                e.mix = v(2);
                e.process(l, r)
            }
            FxState::AutoWah(e) => {
                (e.sensitivity, e.min_hz, e.max_hz, e.mix) = (v(0), v(1), v(2), v(3));
                e.process(l, r)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn routing_and_persistence() {
        let mut c = EngineCfg::default();
        c.buses.push(BusCfg { name: "Vocal".into(), channels: 1 << 8, gain: 1.0, speaker: Speaker::Left, fx: vec![FxSlot::new(FxKind::Echo)] });
        assert_eq!((c.bus_of(8), c.bus_of(0)), (1, 0));
        c.sf_map[33] = 1;
        c.sf_map[128] = 2;
        assert_eq!((c.sf_of(0, 33, 3), c.sf_of(9, 0, 3), c.sf_of(9, 0, 2), c.sf_of(0, 0, 3)), (1, 2, 1, 0));

        let json = serde_json::to_string(&c).unwrap();
        let back: EngineCfg = serde_json::from_str::<EngineCfg>(&json).unwrap().sanitize();
        assert_eq!(back, c);

        let mut broken = c.clone();
        broken.sf_map.truncate(3);
        broken.buses[1].fx[0].params = vec![99999.0];
        let fixed = broken.sanitize();
        assert_eq!((fixed.sf_map.len(), fixed.buses[1].fx[0].params.len(), fixed.buses[1].fx[0].params[0]), (129, 3, 2000.0));
        assert_eq!(FxKind::Eq15.params().len(), 15);
    }
}
