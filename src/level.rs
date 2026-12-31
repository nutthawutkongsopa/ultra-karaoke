//! Mixer profiles at the same loudness: plays the same songs with every profile, in the background
//! and without a sound device, and works out the level each needs to sound as loud as the default one.

use crate::engine::EngineCfg;
use crate::library::Song;
use crate::player::{Midi, Player};
use rustysynth::SoundFont;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

const RATE: u32 = 44100;
/// Songs to listen to, and seconds of each. Songs differ more than parts of one song do.
pub const SONGS: usize = 32;
const SECS: f64 = 10.0;
/// Highest level of a profile (its fader ends there too).
pub const MAX_GAIN: f32 = 2.0;

/// A job in the background.
pub struct Matching {
    /// Started in the synth mixer: used at once, not put in the settings' draft.
    pub live: bool,
    /// Profiles × songs heard, out of `total`.
    done: Arc<AtomicUsize>,
    total: usize,
    stop: Arc<AtomicBool>,
    /// (profile name, level) of those that could be measured.
    job: Option<std::thread::JoinHandle<Result<Vec<(String, f32)>, String>>>,
}

impl Matching {
    /// 0..1
    pub fn progress(&self) -> f32 {
        self.done.load(Ordering::Relaxed) as f32 / self.total as f32
    }

    /// What it found, once, when it is through.
    pub fn result(&mut self) -> Option<Result<Vec<(String, f32)>, String>> {
        self.job.take_if(|j| j.is_finished()).map(|j| j.join().unwrap_or_else(|_| Err("stopped".into())))
    }
}

/// Letting go of it ends the work.
impl Drop for Matching {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// Plugins cannot be measured: the one running instance of each is playing the song now.
pub fn has_plugins(cfg: &EngineCfg, profile: usize) -> bool {
    let groups = if profile == cfg.profile { &cfg.groups } else { &cfg.profiles[profile].groups };
    groups.iter().any(|g| g.vsti.is_some() || g.fx.iter().any(|f| f.on && f.vst.is_some()))
}

/// `cfg` with only `profile` in it, at 100%, and nothing that reaches out of this process or belongs to the player.
fn alone(cfg: &EngineCfg, profile: usize) -> EngineCfg {
    let mut c = cfg.clone();
    c.set_profile(profile);
    c.profiles[profile].gain = 1.0;
    c.midi_out.fill(None);
    c.groups.iter_mut().for_each(|g| g.strip.solo = false);
    let shared = c.buses.iter_mut().flat_map(|b| b.fx.iter_mut()).chain(c.master.iter_mut());
    shared.chain(c.groups.iter_mut().flat_map(|g| g.fx.iter_mut())).for_each(|f| f.vst = None);
    c
}

/// Loudness (LUFS) of `SECS` seconds from a third into the song. None = silence.
fn listen(sfs: &[Arc<SoundFont>], cfg: EngineCfg, midi: Midi) -> Result<Option<f64>, String> {
    let mut p = Player::new(sfs.to_vec(), RATE, cfg)?;
    let start = midi.end_tick / 3;
    p.load(midi);
    p.seek(start);
    let mut buf = vec![0f32; (RATE as f64 * SECS) as usize * 2];
    p.fill(&mut buf, 2);
    Ok(loudness(&buf, RATE as f64))
}

/// Level of every profile that makes it as loud as the default one. `load` reads a song.
pub fn measure(sfs: &[Arc<SoundFont>], cfg: &EngineCfg, songs: &[Song], load: impl Fn(&Song) -> Option<Midi> + Sync, done: &AtomicUsize, stop: &AtomicBool) -> Result<Vec<(String, f32)>, String> {
    let n = cfg.profiles.len();
    let heard: Mutex<Vec<Vec<Option<f64>>>> = Mutex::new(vec![vec![None; n]; songs.len()]);
    let (next, failed) = (AtomicUsize::new(0), Mutex::new(None));
    // half the cores: the song goes on meanwhile
    let threads = std::thread::available_parallelism().map_or(1, |c| c.get() / 2).max(1);
    std::thread::scope(|s| {
        for _ in 0..threads {
            s.spawn(|| {
                loop {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    if i >= songs.len() * n || stop.load(Ordering::Relaxed) {
                        break;
                    }
                    let (song, profile) = (i / n, i % n);
                    if !has_plugins(cfg, profile) && let Some(midi) = load(&songs[song]) {
                        match listen(sfs, alone(cfg, profile), midi) {
                            Ok(l) => heard.lock().unwrap()[song][profile] = l,
                            Err(e) => *failed.lock().unwrap() = Some(e),
                        }
                    }
                    done.fetch_add(1, Ordering::Relaxed);
                }
            });
        }
    });
    if let Some(e) = failed.into_inner().unwrap() {
        return Err(e);
    }
    let heard = heard.into_inner().unwrap();
    // the default profile sets the level; when it cannot be measured, the first that can
    let reference = (0..n).find(|&p| heard.iter().any(|s| s[p].is_some()));
    let Some(reference) = reference.filter(|_| !stop.load(Ordering::Relaxed)) else { return Ok(Vec::new()) };
    let base = if reference == 0 { 1.0 } else { cfg.profiles[reference].gain };
    Ok((0..n)
        .filter_map(|p| {
            // same song by song, and the middle one: a song may lean on one instrument
            let mut diff: Vec<f64> = heard.iter().filter_map(|s| Some(s[reference]? - s[p]?)).collect();
            diff.sort_by(f64::total_cmp);
            let mid = (diff.get(diff.len().checked_sub(1)? / 2)? + diff[diff.len() / 2]) / 2.0;
            let gain = base * 10f32.powf(mid as f32 / 20.0);
            Some((cfg.profiles[p].name.clone(), ((gain * 100.0).round() / 100.0).clamp(0.1, MAX_GAIN)))
        })
        .collect())
}

/// `measure` in the background, with songs of the library at `db`.
pub fn start(sfs: impl FnOnce() -> Result<Vec<Arc<SoundFont>>, String> + Send + 'static, cfg: EngineCfg, db: std::path::PathBuf, live: bool) -> Matching {
    let (done, stop) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicBool::new(false)));
    let (d, s, total) = (done.clone(), stop.clone(), SONGS * cfg.profiles.len());
    let job = std::thread::spawn(move || {
        let songs = crate::library::sample_midi(&crate::library::open(&db).map_err(|e| e.to_string())?, SONGS);
        measure(&sfs()?, &cfg, &songs, |s| crate::library::load(s).ok().map(|l| l.midi), &d, &s)
    });
    Matching { live, done, total, stop, job: Some(job) }
}

/// Integrated loudness of interleaved stereo (ITU-R BS.1770: K-weighting, gated 400 ms blocks). None = silence.
fn loudness(buf: &[f32], rate: f64) -> Option<f64> {
    let (shelf, high) = k_weighting(rate);
    let mut state = [[[0f64; 2]; 2]; 2];
    let hop = (rate / 10.0) as usize;
    // energy per 100 ms, both channels
    let steps: Vec<f64> = buf
        .chunks_exact(hop * 2)
        .map(|c| {
            let mut sum = 0.0;
            for frame in c.chunks_exact(2) {
                for (x, st) in frame.iter().zip(&mut state) {
                    let x = biquad(&shelf, &mut st[0], *x as f64);
                    let y = biquad(&high, &mut st[1], x);
                    sum += y * y;
                }
            }
            sum / hop as f64
        })
        .collect();
    let blocks: Vec<f64> = steps.windows(4).map(|w| w.iter().sum::<f64>() / 4.0).collect();
    let lufs = |e: f64| -0.691 + 10.0 * e.log10();
    let mean = |gate: f64| {
        let v: Vec<f64> = blocks.iter().copied().filter(|&e| e > 0.0 && lufs(e) > gate).collect();
        (!v.is_empty()).then(|| lufs(v.iter().sum::<f64>() / v.len() as f64))
    };
    mean(mean(-70.0)? - 10.0)
}

/// b0 b1 b2 a1 a2
type Coef = [f64; 5];

/// Transposed direct form II.
fn biquad(c: &Coef, s: &mut [f64; 2], x: f64) -> f64 {
    let y = c[0] * x + s[0];
    s[0] = c[1] * x - c[3] * y + s[1];
    s[1] = c[2] * x - c[4] * y;
    y
}

/// The standard's two filters (given there for 48 kHz only) at any rate: treble shelf, then low cut.
fn k_weighting(rate: f64) -> (Coef, Coef) {
    let (k, q) = ((std::f64::consts::PI * 1681.974450955533 / rate).tan(), 0.7071752369554196);
    let vh = 10f64.powf(3.999843853973347 / 20.0);
    let vb = vh.powf(0.4996667741545416);
    let a0 = 1.0 + k / q + k * k;
    let shelf = [(vh + vb * k / q + k * k) / a0, 2.0 * (k * k - vh) / a0, (vh - vb * k / q + k * k) / a0, 2.0 * (k * k - 1.0) / a0, (1.0 - k / q + k * k) / a0];
    let (k, q) = ((std::f64::consts::PI * 38.13547087602444 / rate).tan(), 0.5003270373238773);
    let a0 = 1.0 + k / q + k * k;
    (shelf, [1.0, -2.0, 1.0, 2.0 * (k * k - 1.0) / a0, (1.0 - k / q + k * k) / a0])
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The standard's own check: a 997 Hz tone at full scale in one channel reads -3.01 LUFS.
    #[test]
    fn standard_tone() {
        for rate in [44100.0, 48000.0] {
            let tone = |gain: f64| -> Vec<f32> { (0..rate as usize * 3).flat_map(|i| [(gain * (std::f64::consts::TAU * 997.0 * i as f64 / rate).sin()) as f32, 0.0]).collect() };
            assert!((loudness(&tone(1.0), rate).unwrap() + 3.01).abs() < 0.02);
            assert!((loudness(&tone(0.1), rate).unwrap() + 23.01).abs() < 0.02);
        }
        assert_eq!(loudness(&[0.0; 88200], 44100.0), None);
    }

    /// The profiles of a real library, by hand: `UK_DB=copy-of-library.db cargo test --release real_library -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn real_library() {
        let Ok(path) = std::env::var("UK_DB") else { return };
        let db = crate::library::open(path.as_ref()).unwrap();
        let cfg = crate::prefs::Prefs::load(&db).engine;
        let main = crate::library::get_setting(&db, "soundfont");
        let sfs: Vec<_> = std::iter::once(&main).chain(&cfg.extra_soundfonts).map(|p| Arc::new(SoundFont::new(&mut std::io::BufReader::new(std::fs::File::open(p).unwrap())).unwrap())).collect();
        let load = |s: &Song| crate::library::load(s).ok().map(|l| l.midi);
        let n: usize = std::env::var("UK_N").map_or(SONGS, |v| v.parse().unwrap());
        // twice, with other songs: how much the answers differ is the error
        let all = crate::library::sample_midi(&db, n * 2);
        for part in [0, 1] {
            let songs: Vec<_> = all.iter().skip(part).step_by(2).cloned().collect();
            let t = std::time::Instant::now();
            let levels = measure(&sfs, &cfg, &songs, load, &AtomicUsize::new(0), &AtomicBool::new(false)).unwrap();
            println!("{} songs, {:?}", songs.len(), t.elapsed());
            for (name, g) in &levels {
                println!("{:>6.2} {:>6.1} dB  {name}", g, 20.0 * g.log10());
            }
        }
    }
}
