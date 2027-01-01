//! MIDI sequencer + SoundFont synth, driven from the audio callback.

use midly::{MetaMessage, MidiMessage, Smf, Timing, TrackEventKind};
use crate::engine::{EngineCfg, FxSlot, FxState, Speaker};
use crate::rhythm::{self, Hit, Rhythm};
use rustysynth::{SoundFont, Synthesizer, SynthesizerSettings};
use crate::vst::Plugin;
use std::sync::Arc;

const DRUMS: u8 = 9;
pub const BLOCK: usize = 64;

#[derive(Clone, Copy)]
enum Ev {
    Msg { ch: u8, cmd: u8, d1: u8, d2: u8 },
    Tempo(u32),
}

/// A parsed MIDI file: absolute-tick events + any KAR lyric syllables.
pub struct Midi {
    pub ppq: u32,
    events: Vec<(u32, Ev)>,
    pub syllables: Vec<(u32, Vec<u8>)>,
    pub end_tick: u32,
    /// Seconds at normal speed.
    pub duration: f64,
    /// First time signature (numerator, denominator), 4/4 when absent.
    pub time_sig: (u32, u32),
    /// Markers, e.g. the sections of a style file: `Main A`, `Fill In AA`.
    pub markers: Vec<(u32, String)>,
}

/// The song after the current one in a medley: the audio thread starts it itself, on the beat.
pub struct Next {
    pub midi: Midi,
    /// The cut, in ticks.
    pub start: u32,
    pub end: u32,
    pub transpose: i32,
    pub vocal_ch: u8,
}

impl Midi {
    /// No notes: a clock to play a rhythm alone.
    pub fn silent(bpm: f64) -> Self {
        Midi { ppq: rhythm::PPQ, events: vec![(0, Ev::Tempo((60e6 / bpm) as u32))], syllables: Vec::new(), end_tick: 0, duration: 0.0, time_sig: (4, 4), markers: Vec::new() }
    }

    /// Play the whole song at one tempo (medley), dropping its own tempo changes.
    pub fn single_tempo(&mut self, bpm: f64) {
        self.events.retain(|e| !matches!(e.1, Ev::Tempo(_)));
        self.events.insert(0, (0, Ev::Tempo((60e6 / bpm) as u32)));
        self.duration = self.secs_at(self.end_tick);
    }

    pub fn bar_ticks(&self) -> u32 {
        self.ppq * 4 * self.time_sig.0 / self.time_sig.1.max(1)
    }

    /// Notes on the drum channel: (tick, note, velocity).
    pub fn drum_hits(&self) -> Vec<(u32, u8, u8)> {
        let hit = |&(t, ev): &(u32, Ev)| match ev {
            Ev::Msg { ch: DRUMS, cmd: 0x90, d1, d2 } if d2 > 0 => Some((t, d1, d2)),
            _ => None,
        };
        self.events.iter().filter_map(hit).collect()
    }

    /// Drum kit and volume in force at `tick`.
    pub fn drum_setup(&self, tick: u32) -> (u8, u8) {
        let mut st = (0, SONG_CH.vol);
        for &(_, ev) in self.events.iter().take_while(|e| e.0 <= tick) {
            match ev {
                Ev::Msg { ch: DRUMS, cmd: 0xC0, d1, .. } => st.0 = d1,
                Ev::Msg { ch: DRUMS, cmd: 0xB0, d1: 7, d2 } => st.1 = d2,
                _ => {}
            }
        }
        st
    }

    pub fn bpm_at(&self, tick: u32) -> f64 {
        let tempo = |e: &(u32, Ev)| if let Ev::Tempo(us) = e.1 { Some(60e6 / us as f64) } else { None };
        self.events.iter().take_while(|e| e.0 <= tick).filter_map(tempo).last().unwrap_or(120.0)
    }

    /// Song-time seconds at `tick` (tempo map, normal speed).
    pub fn secs_at(&self, tick: u32) -> f64 {
        let (mut secs, mut last, mut us) = (0.0, 0u32, 500_000.0);
        for &(t, ev) in &self.events {
            if t >= tick {
                break;
            }
            if let Ev::Tempo(u) = ev {
                secs += (t - last) as f64 * us / self.ppq as f64 / 1e6;
                (last, us) = (t, u as f64);
            }
        }
        secs + (tick - last) as f64 * us / self.ppq as f64 / 1e6
    }
}

pub fn parse_midi(bytes: &[u8]) -> Result<Midi, String> {
    let smf = Smf::parse(bytes).map_err(|e| format!("MIDI: {e}"))?;
    let Timing::Metrical(ppq) = smf.header.timing else { return Err("MIDI: SMPTE timing not supported".into()) };
    let mut events = Vec::new();
    let (mut text, mut lyric) = (Vec::new(), Vec::new());
    let (mut time_sig, mut markers) = (None, Vec::new());
    for track in &smf.tracks {
        let mut t = 0u32;
        for e in track {
            t += e.delta.as_int();
            match e.kind {
                TrackEventKind::Midi { channel, message } => {
                    let ch = channel.as_int();
                    let (cmd, d1, d2) = match message {
                        MidiMessage::NoteOff { key, vel } => (0x80, key.as_int(), vel.as_int()),
                        MidiMessage::NoteOn { key, vel } => (0x90, key.as_int(), vel.as_int()),
                        MidiMessage::Aftertouch { key, vel } => (0xA0, key.as_int(), vel.as_int()),
                        MidiMessage::Controller { controller, value } => (0xB0, controller.as_int(), value.as_int()),
                        MidiMessage::ProgramChange { program } => (0xC0, program.as_int(), 0),
                        MidiMessage::ChannelAftertouch { vel } => (0xD0, vel.as_int(), 0),
                        MidiMessage::PitchBend { bend } => {
                            let v = bend.0.as_int();
                            (0xE0, (v & 0x7F) as u8, (v >> 7) as u8)
                        }
                    };
                    events.push((t, Ev::Msg { ch, cmd, d1, d2 }));
                }
                TrackEventKind::Meta(MetaMessage::Tempo(us)) => events.push((t, Ev::Tempo(us.as_int()))),
                TrackEventKind::Meta(MetaMessage::TimeSignature(n, d, ..)) if time_sig.is_none() && n > 0 => {
                    time_sig = Some((n as u32, 1u32 << d.min(6)));
                }
                TrackEventKind::Meta(MetaMessage::Marker(b)) => markers.push((t, String::from_utf8_lossy(b).trim().to_string())),
                TrackEventKind::Meta(MetaMessage::Text(b)) => text.push((t, b.to_vec())),
                TrackEventKind::Meta(MetaMessage::Lyric(b)) => lyric.push((t, b.to_vec())),
                _ => {}
            }
        }
    }
    events.sort_by_key(|e| e.0); // stable: keeps per-track order at equal ticks
    let end_tick = events.last().map_or(0, |e| e.0);
    let mut syllables = if lyric.len() > text.len() { lyric } else { text };
    syllables.sort_by_key(|s| s.0);
    let time_sig = time_sig.unwrap_or((4, 4));
    let mut m = Midi { ppq: ppq.as_int() as u32, events, syllables, end_tick, duration: 0.0, time_sig, markers };
    m.duration = m.secs_at(end_tick);
    Ok(m)
}

/// Presets of a SoundFont file as (bank, program, name), sorted. Reads only its header, not the samples.
pub fn presets(path: &str) -> std::io::Result<Vec<(u16, u8, String)>> {
    use std::io::{Read, Seek, SeekFrom};
    let mut f = std::io::BufReader::new(std::fs::File::open(path)?);
    let mut head = [0; 12];
    f.read_exact(&mut head)?; // RIFF, size, sfbk
    let mut v = Vec::new();
    let mut chunk = [0; 8];
    while f.read_exact(&mut chunk).is_ok() {
        let size = u32::from_le_bytes([chunk[4], chunk[5], chunk[6], chunk[7]]);
        match &chunk[..4] {
            b"LIST" => {
                let mut kind = [0; 4];
                f.read_exact(&mut kind)?;
                if &kind != b"pdta" {
                    f.seek(SeekFrom::Current(i64::from(size) - 4))?;
                }
            }
            b"phdr" => {
                let mut b = Vec::new();
                f.take(size.into()).read_to_end(&mut b)?;
                let recs = b.chunks_exact(38);
                let n = recs.len().saturating_sub(1); // the last one only marks the end
                v.extend(recs.take(n).map(|r| {
                    let name = crate::ncn::thai(r[..20].split(|c| *c == 0).next().unwrap_or_default());
                    (u16::from_le_bytes([r[22], r[23]]), r[20], name)
                }));
                break;
            }
            _ => {
                f.seek(SeekFrom::Current(size.into()))?;
            }
        }
    }
    v.sort();
    Ok(v)
}

/// Synth output gain. The vendored rustysynth lets loud presets reach +4 dB (as BASSMIDI does);
/// this pulls the whole mix back to HandyKaraoke's overall level (measured on the same song).
const SYNTH_GAIN: f32 = 0.37;

/// One mixer channel strip (HandyKaraoke channel mixer). `None` = follow the song.
#[derive(Clone, Copy, PartialEq, Default)]
pub struct Strip {
    /// Channel volume (CC7 0-127) that replaces the song's; `None` = the song's own level.
    pub vol: Option<u8>,
    pub pan: Option<u8>,
    pub mute: bool,
    pub solo: bool,
    pub program: Option<u8>,
    pub reverb: Option<u8>,
    pub chorus: Option<u8>,
}

/// Patch locks (eXtreme "BassPatchLocked" etc.): force a patch whatever the song asks for.
#[derive(Clone, Copy, Default, PartialEq)]
pub struct Locks {
    pub bass: Option<u8>,
    pub drums: Option<u8>,
    pub melody: Option<u8>,
    /// Drum note every snare hit (GM 38/40) is replaced with.
    pub snare: Option<u8>,
}

/// What the song itself set on a channel, before the mixer.
#[derive(Clone, Copy)]
struct SongCh {
    vol: u8,
    pan: u8,
    reverb: u8,
    chorus: u8,
    program: u8,
    bank: u8,
}

const SONG_CH: SongCh = SongCh { vol: 100, pan: 64, reverb: 40, chorus: 0, program: 0, bank: 0 };

/// A `Rhythm` ready to play.
struct Loop {
    kit: u8,
    vol: u8,
    len: f64,
    events: Vec<Hit>,
    fills: Vec<Vec<Hit>>,
}

/// One synthesizer instance: plays the channels routed to `bus` with SoundFont `sf`,
/// or only synth-mixer group `group`, which has effects of its own.
struct Slot {
    bus: usize,
    sf: usize,
    group: Option<usize>,
    fx: Vec<FxState>,
    /// Plays instead of `synth`, which stays as the fallback for a plugin that does not load.
    vsti: Option<Arc<Plugin>>,
    /// Channel of the plugin's latest note, and the left/right gain its volume, expression and pan gave last.
    vsti_from: (u8, [f32; 2]),
    synth: Synthesizer,
}

impl Slot {
    fn msg(&mut self, ch: u8, cmd: u8, d1: u8, d2: u8) {
        match &self.vsti {
            Some(p) => p.midi([cmd | ch, d1, d2]),
            None => self.synth.process_midi_message(ch as i32, cmd as i32, d1 as i32, d2 as i32),
        }
    }

    fn notes_off(&mut self, ch: u8, immediate: bool) {
        match &self.vsti {
            Some(p) => p.notes_off(ch),
            None => self.synth.note_off_all_channel(ch as i32, immediate),
        }
    }
}

struct BusRt {
    l: [f32; BLOCK],
    r: [f32; BLOCK],
    fx: Vec<FxState>,
}

/// Run the effects of a chain that are switched on.
fn run_fx(fx: &mut [FxState], slots: &[FxSlot], l: &mut [f32], r: &mut [f32]) {
    for (fx, slot) in fx.iter_mut().zip(slots) {
        if slot.on {
            fx.run(&slot.params, l, r);
        }
    }
}

/// Left/right gain of a channel's controllers, on the SoundFont synth's curves.
fn channel_gain(cc: &[u8; 120]) -> [f32; 2] {
    let v = |k: usize, unset: u8| if cc[k] == UNSET { unset } else { cc[k] } as f32 / 127.0;
    let (g, pan) = ((v(7, 100) * v(11, 127)).powi(2), v(10, 64) * std::f32::consts::FRAC_PI_2);
    [g * pan.cos() * std::f32::consts::SQRT_2, g * pan.sin() * std::f32::consts::SQRT_2]
}

/// While held, numbers too small to hear count as 0 on this thread: filters and plugins fading to
/// silence would otherwise run many times slower and make the sound drop out.
struct FlushDenormals(u32);

impl FlushDenormals {
    fn on() -> Self {
        let old = Self::swap(None);
        Self::swap(Some(old | 0x8040)); // flush-to-zero, denormals-are-zero
        FlushDenormals(old)
    }

    /// Set the SSE control register if given one; returns what it was.
    fn swap(_new: Option<u32>) -> u32 {
        let mut old = 0u32;
        #[cfg(target_arch = "x86_64")]
        unsafe {
            std::arch::asm!("stmxcsr [{}]", in(reg) &mut old, options(nostack, preserves_flags));
            if let Some(new) = _new {
                std::arch::asm!("ldmxcsr [{}]", in(reg) &new, options(nostack, preserves_flags, readonly));
            }
        }
        old
    }
}

impl Drop for FlushDenormals {
    fn drop(&mut self) {
        Self::swap(Some(self.0));
    }
}

const NO_SLOT: u8 = u8::MAX;
/// Controller not set by the song.
const UNSET: u8 = u8::MAX;

pub struct Player {
    soundfonts: Vec<Arc<SoundFont>>,
    cfg: EngineCfg,
    slots: Vec<Slot>,
    buses: Vec<BusRt>,
    master_fx: Vec<FxState>,
    /// Which slot a sounding note went to, so its note-off follows it.
    route: [[u8; 128]; 16],
    /// Controllers and pitch bend per channel, for a plugin instrument the channel changes to.
    cc: [[u8; 120]; 16],
    bend: [[u8; 2]; 16],
    /// Group whose plugin instrument a melodic channel plays now.
    vsti_ch: [Option<usize>; 16],
    midi_outs: Vec<(String, midir::MidiOutputConnection)>,
    volume: f32,
    pub strips: [Strip; 16],
    pub locks: Locks,
    /// Channel the melody lock applies to (the song's vocal/guide channel).
    pub melody_ch: u8,
    song: [SongCh; 16],
    /// Note activity per channel, 0..1, decaying (channel VU).
    pub levels: [f32; 16],
    /// Note activity per synth-mixer group (`EngineCfg::groups`), 0..1, decaying.
    pub inst_levels: Vec<f32>,
    /// Cached `EngineCfg::group_tables` (program → group, drum note → group).
    prog_group: [u8; 128],
    drum_group: [u8; 128],
    /// Output peak per bus, 0..1, decaying.
    pub bus_peaks: Vec<f32>,
    /// Output peak, 0..1, decaying (master VU).
    pub peak: f32,
    /// Bit per channel that has played a note in the current song.
    pub used: u16,
    #[cfg(test)]
    sent: Vec<[u8; 4]>,
    pub sample_rate: f64,
    midi: Option<Midi>,
    idx: usize,
    tick: f64,
    us_per_qn: f64,
    pub playing: bool,
    pub transpose: i32,
    /// BPM added to the song's own tempo, through all its tempo changes.
    pub bpm_add: f64,
    /// Song-time seconds played (follows seek; scaled by speed).
    pub elapsed: f64,
    /// Medley cut: treat the song as finished at this tick.
    pub stop_at: Option<u32>,
    /// Drum loop that replaces the song's own drums.
    rhythm: Option<Loop>,
    /// Tick the loop counts from: 0, or a medley cut's start.
    rhythm_from: u32,
    /// Loop position played so far, in rhythm ticks since `rhythm_from`.
    rhythm_pos: f64,
    /// Fill playing or waiting for the bar line: (which, first and last loop position).
    fill: Option<(usize, f64, f64)>,
    next: Option<Next>,
    /// `next` has started; cleared by `take_swapped`.
    swapped: bool,
    muted: Option<u8>,
    left: [f32; BLOCK],
    right: [f32; BLOCK],
    pos: usize,
    /// The newest sound that went out, for backgrounds that move with it; empty until somebody asks.
    heard: Vec<[f32; 2]>,
    heard_at: usize,
}

impl Player {
    /// `soundfonts[0]` is the main SoundFont; `cfg` routes channels to buses/SoundFonts.
    pub fn new(soundfonts: Vec<Arc<SoundFont>>, sample_rate: u32, cfg: EngineCfg) -> Result<Self, String> {
        if soundfonts.is_empty() {
            return Err("no SoundFont".into());
        }
        let mut p = Player {
            soundfonts,
            cfg: EngineCfg::default(),
            slots: Vec::new(),
            buses: Vec::new(),
            master_fx: Vec::new(),
            route: [[NO_SLOT; 128]; 16],
            cc: [[UNSET; 120]; 16],
            bend: [[0, 64]; 16],
            vsti_ch: [None; 16],
            midi_outs: Vec::new(),
            volume: 1.0,
            strips: [Strip::default(); 16],
            locks: Locks::default(),
            melody_ch: 8,
            song: [SONG_CH; 16],
            levels: [0.0; 16],
            inst_levels: Vec::new(),
            prog_group: [crate::engine::NO_GROUP; 128],
            drum_group: [crate::engine::NO_GROUP; 128],
            bus_peaks: Vec::new(),
            peak: 0.0,
            used: 0,
            #[cfg(test)]
            sent: Vec::new(),
            sample_rate: sample_rate as f64,
            midi: None,
            idx: 0,
            tick: 0.0,
            us_per_qn: 500_000.0,
            playing: false,
            transpose: 0,
            bpm_add: 0.0,
            elapsed: 0.0,
            stop_at: None,
            rhythm: None,
            rhythm_from: 0,
            rhythm_pos: 0.0,
            fill: None,
            next: None,
            swapped: false,
            muted: None,
            left: [0.0; BLOCK],
            right: [0.0; BLOCK],
            pos: BLOCK,
            heard: Vec::new(),
            heard_at: 0,
        };
        p.configure(cfg, None)?;
        Ok(p)
    }

    /// Rebuild synths/buses/FX for a new routing config (and optionally new SoundFonts),
    /// then re-seek so every synth gets the song's state.
    pub fn configure(&mut self, cfg: EngineCfg, soundfonts: Option<Vec<Arc<SoundFont>>>) -> Result<(), String> {
        if let Some(sfs) = soundfonts.filter(|s| !s.is_empty()) {
            self.soundfonts = sfs;
        }
        let sr = self.sample_rate as f32;
        let n_sf = self.soundfonts.len();
        let states = |fx: &[FxSlot]| fx.iter().map(|f| FxState::new(f, sr)).collect();
        let mut slots = Vec::new();
        for (bus, sf, group) in cfg.synths(n_sf) {
            let mut synth = Synthesizer::new(&self.soundfonts[sf], &SynthesizerSettings::new(sr as i32)).map_err(|e| e.to_string())?;
            synth.set_master_volume(SYNTH_GAIN); // overall level is applied once, after the mix
            let vsti = group.and_then(|g| cfg.groups[g].vsti.as_ref()).and_then(|v| crate::vst::get(v.id));
            slots.push(Slot { bus, sf, group, fx: group.map_or_else(Vec::new, |g| states(&cfg.groups[g].fx)), vsti, vsti_from: (0, [0.0; 2]), synth });
        }
        // plugins outlive their slots: release what the old ones hold
        self.slots.iter_mut().for_each(|s| (0..16).for_each(|ch| s.notes_off(ch, true)));
        self.buses = cfg
            .buses
            .iter()
            .map(|b| BusRt { l: [0.0; BLOCK], r: [0.0; BLOCK], fx: states(&b.fx) })
            .collect();
        self.master_fx = states(&cfg.master);
        self.slots = slots;
        self.bus_peaks = vec![0.0; cfg.buses.len()];
        self.cfg = cfg;
        self.group_tables();
        self.route = [[NO_SLOT; 128]; 16];
        let t = self.tick();
        self.seek(t);
        Ok(())
    }

    /// Update FX parameters / gains / speakers without rebuilding synths (same shape required).
    pub fn tweak(&mut self, cfg: EngineCfg) -> Result<(), String> {
        let n_sf = self.soundfonts.len();
        let same_fx = |a: &[FxSlot], b: &[FxSlot]| a.iter().map(FxSlot::shape).eq(b.iter().map(FxSlot::shape));
        let synths = cfg.synths(n_sf);
        let same_shape = cfg.buses.len() == self.cfg.buses.len()
            && cfg.buses.iter().zip(&self.cfg.buses).all(|(a, b)| a.channels == b.channels && same_fx(&a.fx, &b.fx))
            && same_fx(&cfg.master, &self.cfg.master)
            && synths == self.cfg.synths(n_sf)
            && synths.iter().filter_map(|s| s.2).all(|g| {
                let (a, b) = (&cfg.groups[g], &self.cfg.groups[g]);
                same_fx(&a.fx, &b.fx) && a.vsti.as_ref().map(|v| v.id) == b.vsti.as_ref().map(|v| v.id)
            })
            && cfg.extra_soundfonts == self.cfg.extra_soundfonts
            && cfg.midi_out == self.cfg.midi_out;
        if same_shape {
            self.cfg = cfg;
            self.group_tables();
            self.apply_all(); // synth-mixer gains/mutes act through each channel's CC7
            Ok(())
        } else {
            self.configure(cfg, None)
        }
    }

    /// Hardware MIDI outputs, by port name (channels choose one in `EngineCfg::midi_out`).
    pub fn set_midi_outs(&mut self, outs: Vec<(String, midir::MidiOutputConnection)>) {
        self.all_notes_off_hw();
        self.midi_outs = outs;
    }

    fn all_notes_off_hw(&mut self) {
        for (_, c) in &mut self.midi_outs {
            for ch in 0..16u8 {
                let _ = c.send(&[0xB0 | ch, 123, 0]);
            }
        }
    }

    fn reset_synths(&mut self) {
        for s in &mut self.slots {
            if s.vsti.is_some() {
                for ch in 0..16 {
                    s.notes_off(ch, true);
                    s.msg(ch, 0xB0, 121, 0); // controllers to their defaults
                    s.msg(ch, 0xE0, 0, 64);
                }
            }
            s.synth.reset();
            s.synth.set_master_volume(SYNTH_GAIN);
        }
        self.route = [[NO_SLOT; 128]; 16];
        self.all_notes_off_hw();
    }

    fn group_tables(&mut self) {
        (self.prog_group, self.drum_group) = self.cfg.group_tables();
        self.inst_levels.resize(self.cfg.groups.len(), 0.0);
    }

    /// Synth-mixer group of a melodic channel's patch, or of a drum note.
    fn group(&self, ch: u8, note: u8) -> Option<usize> {
        let g = if ch == DRUMS { self.drum_group[note as usize & 127] } else { self.prog_group[self.program(ch) as usize & 127] };
        (g != crate::engine::NO_GROUP).then_some(g as usize)
    }

    fn slot_for(&self, ch: u8, inst: Option<usize>) -> usize {
        if let Some(own) = self.slots.iter().position(|s| s.group.is_some() && s.group == inst) {
            return own;
        }
        let bus = self.cfg.bus_for(ch, inst);
        let sf = self.cfg.sf_for(inst, self.soundfonts.len());
        self.slots.iter().position(|s| s.group.is_none() && s.bus == bus && s.sf == sf).or_else(|| self.slots.iter().position(|s| s.bus == bus)).unwrap_or(0)
    }

    /// Synth-mixer level put into the notes themselves. A group with effects has its fader after
    /// them instead (`mix`), so turning it down does not change what the effects do.
    fn note_gain(&self, ch: u8, group: Option<usize>) -> f32 {
        let own = self.cfg.midi_out[ch as usize].is_none() && group.is_some_and(|g| self.slots.iter().any(|s| s.group == Some(g)));
        if own { 1.0 } else { self.cfg.inst_gain(group) }
    }

    pub fn load(&mut self, midi: Midi) {
        self.stop_at = None;
        self.rhythm_from = 0;
        self.next = None;
        self.swapped = false;
        self.used = 0;
        self.midi = Some(midi);
        self.seek(0);
        self.playing = true;
    }

    /// Pause or go on. Pausing releases the held notes, which would otherwise sound until the song goes on.
    pub fn set_playing(&mut self, on: bool) {
        if on == self.playing {
            return;
        }
        self.playing = on;
        for ch in 0..16 {
            // the sustain pedal holds released notes, so it is up while paused
            let pedal = self.cc[ch as usize][64];
            if on {
                if pedal != UNSET {
                    self.send(ch, 0xB0, 64, pedal);
                }
            } else {
                self.send(ch, 0xB0, 64, 0);
                self.cc[ch as usize][64] = pedal;
                for s in &mut self.slots {
                    s.notes_off(ch, false);
                }
            }
        }
        if !on {
            self.route = [[NO_SLOT; 128]; 16];
            self.all_notes_off_hw();
        }
    }

    pub fn stop(&mut self) {
        self.midi = None;
        self.next = None;
        self.swapped = false;
        self.playing = false;
        self.reset_synths();
    }

    /// Line up (or clear) the next medley song. False when the previous one has just started
    /// and `take_swapped` has not seen it yet.
    pub fn set_next(&mut self, next: Option<Next>) -> bool {
        if !self.swapped {
            self.next = next;
        }
        !self.swapped
    }

    /// True once after the lined-up song has started.
    pub fn take_swapped(&mut self) -> bool {
        std::mem::take(&mut self.swapped)
    }

    /// Drum loop to play instead of the songs' drums (None = theirs); takes effect at once.
    pub fn set_rhythm(&mut self, r: Option<&Rhythm>) {
        self.rhythm = r.map(|r| Loop { kit: r.kit, vol: r.vol, len: f64::from(r.len()), events: r.events(0), fills: (1..=rhythm::FILLS).map(|p| r.events(p)).collect() });
        self.switch_drums();
    }

    /// Count the drum loop's bars from tick `from` of the current song.
    pub fn rhythm_from(&mut self, from: u32) {
        self.rhythm_from = from;
        self.switch_drums();
    }

    /// The loop and where it counts from, if it plays in this song (4/4 only).
    fn active_loop(&self) -> Option<(&Loop, u32)> {
        let fits = self.midi.as_ref().is_some_and(|m| m.bar_ticks() == m.ppq * 4);
        self.rhythm.as_ref().filter(|_| fits).map(|l| (l, self.rhythm_from))
    }

    fn loop_pos(&self, from: u32, tick: f64) -> f64 {
        (tick - f64::from(from)) * f64::from(rhythm::PPQ) / f64::from(self.ppq())
    }

    /// Give channel 10 to the loop, or back to the song with the kit and controllers it has by now.
    fn switch_drums(&mut self) {
        for k in 0..128 {
            if self.route[DRUMS as usize][k] != NO_SLOT {
                self.send(DRUMS, 0x80, k as u8, 0);
            }
        }
        self.song[DRUMS as usize] = SONG_CH;
        self.fill = None;
        if let Some((l, from)) = self.active_loop() {
            let (kit, vol, pos) = (l.kit, l.vol, self.loop_pos(from, self.tick));
            (self.song[DRUMS as usize].program, self.song[DRUMS as usize].vol) = (kit, vol);
            self.rhythm_pos = pos;
        } else if let Some(m) = self.midi.take() {
            for &(_, ev) in &m.events[..self.idx] {
                if matches!(ev, Ev::Msg { ch: DRUMS, cmd, .. } if cmd != 0x80 && cmd != 0x90) {
                    self.dispatch(ev);
                }
            }
            self.midi = Some(m);
        }
        self.apply(DRUMS);
    }

    /// Play the loop's events up to `tick`.
    fn run_rhythm(&mut self, tick: f64) {
        let Some((l, from)) = self.active_loop() else { return };
        let (a, b) = (self.rhythm_pos, self.loop_pos(from, tick));
        let (start, end) = self.fill.map_or((f64::MAX, f64::MAX), |f| (f.1, f.2));
        let main = |e: &&Hit| {
            let t = f64::from(e.0);
            let at = t + ((a - t) / l.len).ceil() * l.len;
            at < b && (e.2 == 0 || !(start..end).contains(&at)) // silent under a fill
        };
        let mut due: Vec<_> = l.events.iter().filter(main).copied().collect();
        if let Some((n, ..)) = self.fill {
            let bar = end - f64::from(rhythm::BAR);
            let on = |e: &&Hit| (a.max(start)..b).contains(&(bar + f64::from(e.0)));
            due.extend(l.fills[n].iter().filter(on));
        }
        if a > end + f64::from(rhythm::CELL) {
            self.fill = None; // its last note-offs are out
        }
        self.rhythm_pos = b.max(a);
        for (_, d1, d2) in due {
            self.dispatch(Ev::Msg { ch: DRUMS, cmd: 0x90, d1, d2 });
        }
    }

    /// Play fill `n` (0-based) from here to the bar line, or through the next bar when less than a
    /// beat is left. An empty one plays the first that isn't. False when no drum loop is playing
    /// or it has no fills.
    pub fn play_fill(&mut self, n: usize) -> bool {
        let Some((l, _)) = self.active_loop().filter(|_| self.playing) else { return false };
        let filled = |i: &usize| !l.fills[*i].is_empty();
        let Some(n) = Some(n).filter(filled).or_else(|| (0..l.fills.len()).find(filled)) else { return false };
        let (pos, bar) = (self.rhythm_pos, f64::from(rhythm::BAR));
        let line = ((pos / bar).floor() + 1.0) * bar;
        self.fill = Some(if line - pos < f64::from(rhythm::PPQ) { (n, line, line + bar) } else { (n, pos, line) });
        true
    }

    /// `play_fill` would play something now.
    pub fn can_fill(&self) -> bool {
        self.playing && self.active_loop().is_some_and(|(l, _)| l.fills.iter().any(|f| !f.is_empty()))
    }

    /// Where the drum loop is: the fill being played, and ticks into the loop.
    pub fn rhythm_at(&self) -> (Option<usize>, u32) {
        let fill = self.fill.filter(|f| (f.1..f.2).contains(&self.rhythm_pos)).map(|f| f.0);
        (fill, self.rhythm_pos.max(0.0) as u32)
    }

    /// End the current song at the next bar line and go on with the lined-up one.
    /// False when that can't happen (nothing lined up, or paused).
    pub fn next_at_bar(&mut self) -> bool {
        let Some(m) = self.midi.as_ref().filter(|_| self.playing && self.next.is_some()) else { return false };
        let bar = m.bar_ticks().max(1);
        let end = (self.tick() / bar + 1) * bar;
        self.stop_at = Some(self.stop_at.map_or(end, |e| e.min(end)));
        true
    }

    /// Start the lined-up song without silencing the synths: held notes get their normal release.
    fn start_next(&mut self) {
        let (Some(n), Some(m), Some(end)) = (self.next.take(), &self.midi, self.stop_at) else { return };
        // the part of this block past the cut belongs to the new song
        let block = BLOCK as f64 / self.sample_rate;
        let over = ((self.tick - end as f64) * self.us_per_qn / 1e6 / m.ppq as f64 / self.speed()).clamp(0.0, block);
        for ch in 0..16 {
            for slot in &mut self.slots {
                slot.notes_off(ch, false);
            }
            // controllers (pedal, bend, expression), then RPN bend range and tuning, back to default
            for (cc, v) in [(121, 0), (0, 0), (101, 0), (100, 0), (6, 2), (38, 0), (100, 1), (6, 64), (38, 0), (100, 2), (6, 64), (101, 127), (100, 127)] {
                self.send(ch, 0xB0, cc, v);
            }
        }
        self.route = [[NO_SLOT; 128]; 16];
        self.all_notes_off_hw();
        self.used = 0;
        self.transpose = n.transpose.clamp(-12, 12);
        self.melody_ch = n.vocal_ch;
        self.muted = self.muted.map(|_| n.vocal_ch);
        self.bpm_add = 0.0;
        self.stop_at = Some(n.end);
        self.midi = Some(n.midi);
        // a fill waiting for this bar line opens the new song
        let cut = self.loop_pos(self.rhythm_from, end as f64);
        let fill = self.fill.filter(|f| f.1 >= cut - 0.5).map(|f| (f.0, 0.0, f.2 - f.1));
        self.rhythm_from = n.start;
        self.chase(n.start, false);
        self.fill = fill;
        self.elapsed += over;
        self.tick += over * 1e6 / self.us_per_qn * self.ppq() as f64;
        self.swapped = true;
    }

    pub fn tick(&self) -> u32 {
        self.tick as u32
    }

    pub fn ppq(&self) -> u32 {
        self.midi.as_ref().map_or(96, |m| m.ppq)
    }

    pub fn end_tick(&self) -> u32 {
        self.midi.as_ref().map_or(0, |m| m.end_tick)
    }

    /// Song-time seconds played since `start` (a medley cut's first tick).
    pub fn secs_since(&self, start: u32) -> f64 {
        self.elapsed - self.midi.as_ref().map_or(0.0, |m| m.secs_at(start))
    }

    pub fn duration(&self) -> f64 {
        self.midi.as_ref().map_or(0.0, |m| m.duration)
    }

    /// Silence (or restore) the guide-melody channel.
    pub fn set_mute(&mut self, ch: Option<u8>) {
        if let Some(c) = ch.or(self.muted) {
            for s in &mut self.slots {
                s.notes_off(c, false);
            }
        }
        self.muted = ch;
    }

    /// Current tempo, with what the user added.
    pub fn bpm(&self) -> f64 {
        let own = 60e6 / self.us_per_qn;
        if self.bpm_add == 0.0 { own } else { (own + self.bpm_add).clamp(20.0, 250.0) }
    }

    /// Song seconds per real second.
    fn speed(&self) -> f64 {
        self.bpm() * self.us_per_qn / 60e6
    }

    /// Go `d` BPM up or down, within 20 to 250 (as HandyKaraoke).
    pub fn change_bpm(&mut self, d: f64) {
        if (20.0..=250.0).contains(&(60e6 / self.us_per_qn + self.bpm_add + d)) {
            self.bpm_add += d;
        }
    }

    pub fn time_sig(&self) -> (u32, u32) {
        self.midi.as_ref().map_or((4, 4), |m| m.time_sig)
    }

    /// (bar, beat) at the current tick, both 0-based.
    pub fn bar_beat(&self) -> (u32, u32) {
        let Some(m) = &self.midi else { return (0, 0) };
        let beat = (m.ppq * 4 / m.time_sig.1.max(1)).max(1);
        let bar = m.bar_ticks().max(1);
        (self.tick() / bar, self.tick() % bar / beat)
    }

    /// A raw message from a MIDI input device, played through the synths and buses.
    pub fn live(&mut self, msg: &[u8]) {
        let (Some(&st), d1, d2) = (msg.first(), msg.get(1).copied().unwrap_or(0), msg.get(2).copied().unwrap_or(0)) else { return };
        if (0x80..0xF0).contains(&st) {
            self.send(st & 0x0F, st & 0xF0, d1, d2);
        }
    }

    /// Live note from the keyboard drum pads.
    pub fn note(&mut self, ch: u8, key: u8, on: bool) {
        self.send(ch, if on { 0x90 } else { 0x80 }, key, if on { 100 } else { 0 });
    }

    /// Past the end (or the medley cut) and the tail has rung out.
    pub fn done(&self) -> bool {
        match self.stop_at {
            Some(e) => self.midi.is_some() && self.tick() >= e,
            None => self.finished() && self.tick() > self.end_tick() + self.ppq() * 2,
        }
    }

    pub fn finished(&self) -> bool {
        self.midi.as_ref().is_some_and(|m| self.idx >= m.events.len())
    }

    pub fn set_volume(&mut self, v: f32) {
        self.volume = v;
    }

    pub fn set_transpose(&mut self, t: i32) {
        self.transpose = t.clamp(-12, 12);
        // held notes were started at the old pitch
        for s in &mut self.slots {
            (0..16).for_each(|ch| s.notes_off(ch, true));
        }
        self.route = [[NO_SLOT; 128]; 16];
        self.all_notes_off_hw();
    }

    fn send(&mut self, ch: u8, cmd: u8, d1: u8, d2: u8) {
        // synth mixer: drum pieces share channel 10, so their level is the note's velocity
        let d2 = if cmd == 0x90 && d2 > 0 && ch == DRUMS {
            let g = self.note_gain(ch, self.group(ch, d1));
            if g <= 0.0 {
                return; // muted / another strip soloed
            }
            (d2 as f32 * g).round().clamp(1.0, 127.0) as u8
        } else {
            d2
        };
        #[cfg(test)]
        self.sent.push([ch, cmd, d1, d2]);
        let c = ch as usize;
        if let Some(port) = &self.cfg.midi_out[c]
            && let Some((_, conn)) = self.midi_outs.iter_mut().find(|(n, _)| n == port)
        {
            let msg = [cmd | ch, d1, d2];
            let _ = conn.send(if matches!(cmd, 0xC0 | 0xD0) { &msg[..2] } else { &msg });
            return;
        }
        match cmd {
            0x90 if d2 > 0 => {
                let inst = self.group(ch, d1);
                let lv = d2 as f32 / 127.0 * if ch == DRUMS { 1.0 } else { self.eff_vol(ch) as f32 / 127.0 };
                let s = self.slot_for(ch, inst);
                if self.slots[s].group.is_some() {
                    // shortcut: one effect chain has one output, so a group playing on channels of different buses
                    // moves whole to the bus of its latest note; give it a chain per bus if that is ever heard
                    self.slots[s].bus = self.cfg.bus_for(ch, inst);
                }
                if self.slots[s].vsti.is_some() && self.eff_vol(ch) == 0 {
                    return;
                }
                // shortcut: a plugin has one output, so channels sharing it all get the volume and pan of the
                // latest note's channel; give each channel its own instance if that is ever heard
                self.slots[s].vsti_from.0 = ch;
                let lv = if self.slots[s].group.is_some() { lv * self.cfg.inst_gain(inst) } else { lv }; // its fader is not in the note
                if let Some(l) = inst.and_then(|g| self.inst_levels.get_mut(g)) {
                    *l = l.max(lv);
                }
                self.route[c][d1 as usize & 127] = s as u8;
                self.slots[s].msg(ch, cmd, d1, d2);
            }
            0x80 | 0x90 => {
                let s = std::mem::replace(&mut self.route[c][d1 as usize & 127], NO_SLOT);
                for (i, slot) in self.slots.iter_mut().enumerate() {
                    if s == NO_SLOT || i == s as usize {
                        slot.msg(ch, cmd, d1, d2);
                    }
                }
            }
            // programs: a mixer profile may give this channel's group its own preset in one SoundFont
            0xC0 => {
                for i in 0..self.slots.len() {
                    let (bank, prog) = self.preset_for(ch, self.slots[i].sf).unwrap_or((self.song[c].bank as u16, d1));
                    // rustysynth adds 128 to the bank on the drum channel itself
                    let bank = if ch == DRUMS { bank.saturating_sub(128) } else { bank }.min(127);
                    let synth = &mut self.slots[i].synth;
                    synth.process_midi_message(ch as i32, 0xB0, 0, bank as i32);
                    synth.process_midi_message(ch as i32, 0xC0, prog as i32, 0);
                }
                self.join_vsti(ch);
            }
            // controllers, bends: every synth keeps the same channel state
            _ => {
                if cmd == 0xB0 && d1 == 0 {
                    self.song[c].bank = d2;
                }
                match (cmd, d1) {
                    (0xB0, 121) => [1, 11, 64, 65, 66, 67].iter().for_each(|&k| self.cc[c][k] = UNSET),
                    (0xB0, k) if k < 120 => self.cc[c][k as usize] = d2,
                    (0xE0, _) => self.bend[c] = [d1, d2],
                    _ => {}
                }
                for slot in &mut self.slots {
                    // plugins get no program changes, so no banks either; many play all channels as
                    // one, so they get the controllers of only the channels that play them.
                    // Volume, pan and expression are done in `mix`: many plugins ignore them
                    let hears = if ch == DRUMS { slot.group.is_some_and(|g| self.cfg.groups[g].drum) } else { slot.group == self.vsti_ch[c] };
                    if slot.vsti.is_none() || (hears && !(cmd == 0xB0 && matches!(d1, 0 | 7 | 10 | 11 | 32))) {
                        slot.msg(ch, cmd, d1, d2);
                    }
                }
            }
        }
    }

    /// A melodic channel's program may have moved it to or from a plugin instrument: let go of the
    /// old one, and give the new one the channel's controllers.
    fn join_vsti(&mut self, ch: u8) {
        let c = ch as usize;
        let now = self.group(ch, 0).filter(|g| ch != DRUMS && self.slots.iter().any(|s| s.vsti.is_some() && s.group == Some(*g)));
        if now == self.vsti_ch[c] {
            return;
        }
        let old = std::mem::replace(&mut self.vsti_ch[c], now);
        for s in self.slots.iter_mut().filter(|s| s.vsti.is_some() && s.group.is_some()) {
            if s.group == old {
                s.msg(ch, 0xB0, 64, 0); // notes held by the pedal
            } else if s.group == now {
                for (k, &v) in self.cc[c].iter().enumerate() {
                    if v != UNSET && !matches!(k, 0 | 7 | 10 | 11 | 32 | 6 | 38 | 96..=101) {
                        s.msg(ch, 0xB0, k as u8, v);
                    }
                }
                s.msg(ch, 0xE0, self.bend[c][0], self.bend[c][1]);
            }
        }
    }

    /// Preset the active mixer profile puts on `ch` in SoundFont `sf`, if any.
    fn preset_for(&self, ch: u8, sf: usize) -> Option<(u16, u8)> {
        let n = self.soundfonts.len();
        let hit = |g: usize| self.cfg.patch(Some(g)).filter(|_| self.cfg.sf_for(Some(g), n) == sf).and_then(|p| p.preset);
        if ch == DRUMS {
            // shortcut: one kit per SoundFont on channel 10 (the first drum group with one wins); split kits need separate synths per group
            (0..self.cfg.groups.len()).filter(|&g| self.cfg.groups[g].drum).find_map(hit)
        } else {
            self.group(ch, 0).and_then(hit)
        }
    }

    fn audible(&self, ch: usize) -> bool {
        let s = &self.strips[ch];
        !s.mute && (s.solo || !self.strips.iter().any(|x| x.solo))
    }

    /// Patch actually used on `ch`: mixer override, then locks, then the song's own.
    pub fn program(&self, ch: u8) -> u8 {
        let song = self.song[ch as usize].program;
        let lock = if ch == DRUMS {
            self.locks.drums
        } else if ch == self.melody_ch {
            self.locks.melody
        } else if crate::gm::is_bass(song) {
            self.locks.bass
        } else {
            None
        };
        self.strips[ch as usize].program.or(lock).unwrap_or(song)
    }

    fn eff_vol(&self, ch: u8) -> u8 {
        if !self.audible(ch as usize) {
            return 0;
        }
        // melodic synth-mixer strips scale the channel; drum pieces are scaled per note in `send`
        let g = if ch == DRUMS { 1.0 } else { self.note_gain(ch, self.group(ch, 0)) };
        (self.strips[ch as usize].vol.unwrap_or(self.song[ch as usize].vol) as f32 * g).round().clamp(0.0, 127.0) as u8
    }

    /// Push the mixer state of one channel to the synth.
    pub fn apply(&mut self, ch: u8) {
        let (s, st) = (self.song[ch as usize], self.strips[ch as usize]);
        self.send(ch, 0xC0, self.program(ch), 0);
        self.send(ch, 0xB0, 7, self.eff_vol(ch));
        self.send(ch, 0xB0, 10, st.pan.unwrap_or(s.pan));
        self.send(ch, 0xB0, 91, st.reverb.unwrap_or(s.reverb));
        self.send(ch, 0xB0, 93, st.chorus.unwrap_or(s.chorus));
    }

    pub fn apply_all(&mut self) {
        for ch in 0..16 {
            self.apply(ch);
        }
    }

    /// The song's own (pan, reverb, chorus) on `ch`, for the mixer display.
    /// What the song set on a channel: volume, pan, reverb, chorus.
    pub fn song_fx(&self, ch: u8) -> [u8; 4] {
        let s = self.song[ch as usize];
        [s.vol, s.pan, s.reverb, s.chorus]
    }


    /// Jump to `target`: replay every non-note event before it so programs/CCs/tempo match.
    pub fn seek(&mut self, target: u32) {
        self.reset_synths();
        self.chase(target, true);
    }

    /// `pedal`: replay the sustain pedal too (it would hold the previous medley song's notes).
    fn chase(&mut self, target: u32, pedal: bool) {
        self.song = [SONG_CH; 16];
        (self.cc, self.bend) = ([[UNSET; 120]; 16], [[0, 64]; 16]);
        self.vsti_ch = [None; 16];
        self.us_per_qn = 500_000.0;
        self.idx = 0;
        let Some(m) = self.midi.take() else { return };
        while let Some(&(t, ev)) = m.events.get(self.idx) {
            if t >= target {
                break;
            }
            match ev {
                Ev::Tempo(us) => self.us_per_qn = us as f64,
                Ev::Msg { cmd, .. } if cmd == 0x80 || cmd == 0x90 => {}
                Ev::Msg { cmd: 0xB0, d1: 64, .. } if !pedal => {}
                ev => self.dispatch(ev),
            }
            self.idx += 1;
        }
        self.elapsed = m.secs_at(target);
        self.midi = Some(m);
        self.tick = target as f64;
        if self.active_loop().is_some() {
            self.switch_drums();
        }
        self.apply_all();
    }

    fn dispatch(&mut self, ev: Ev) {
        match ev {
            Ev::Tempo(us) => self.us_per_qn = us as f64,
            Ev::Msg { ch, cmd: 0x90, .. } if self.muted == Some(ch) => {}
            Ev::Msg { ch, cmd, d1, d2 } => {
                let (c, st) = (ch as usize, self.strips[ch as usize]);
                match (cmd, d1) {
                    (0xB0, 7) => {
                        self.song[c].vol = d2;
                        self.send(ch, 0xB0, 7, self.eff_vol(ch));
                    }
                    (0xB0, 10) => {
                        self.song[c].pan = d2;
                        self.send(ch, 0xB0, 10, st.pan.unwrap_or(d2));
                    }
                    (0xB0, 91) => {
                        self.song[c].reverb = d2;
                        self.send(ch, 0xB0, 91, st.reverb.unwrap_or(d2));
                    }
                    (0xB0, 93) => {
                        self.song[c].chorus = d2;
                        self.send(ch, 0xB0, 93, st.chorus.unwrap_or(d2));
                    }
                    (0xC0, _) => {
                        self.song[c].program = d1;
                        self.send(ch, 0xC0, self.program(ch), 0);
                        self.send(ch, 0xB0, 7, self.eff_vol(ch)); // the family gain may differ
                    }
                    (0x80 | 0x90, _) => {
                        if cmd == 0x90 && d2 > 0 {
                            self.used |= 1 << ch;
                            let lv = d2 as f32 / 127.0 * self.eff_vol(ch) as f32 / 127.0;
                            self.levels[c] = self.levels[c].max(lv);
                        }
                        let k = if ch != DRUMS {
                            (d1 as i32 + self.transpose).clamp(0, 127) as u8
                        } else if let (Some(s), 38 | 40) = (self.locks.snare, d1) {
                            s
                        } else {
                            d1
                        };
                        self.send(ch, cmd, k, d2);
                    }
                    _ => self.send(ch, cmd, d1, d2),
                }
            }
        }
    }

    fn render_block(&mut self) {
        if self.playing && self.midi.is_some() {
            let ppq = self.ppq() as f64;
            let dt = BLOCK as f64 / self.sample_rate * self.speed();
            self.tick += dt * 1e6 / self.us_per_qn * ppq;
            self.elapsed += dt;
            let looped = self.active_loop().is_some();
            while let Some(&(t, ev)) = self.midi.as_ref().and_then(|m| m.events.get(self.idx)) {
                if t as f64 > self.tick || self.stop_at.is_some_and(|e| t >= e) {
                    break;
                }
                if !(looped && matches!(ev, Ev::Msg { ch: DRUMS, .. })) {
                    self.dispatch(ev);
                }
                self.idx += 1;
            }
            self.run_rhythm(self.stop_at.map_or(self.tick, |e| self.tick.min(e as f64)));
            // its first events go out with the next block, so this one can release the old notes
            if self.stop_at.is_some_and(|e| self.tick >= e as f64) {
                self.start_next();
            }
        }
        self.mix();
        self.pos = 0;
        // meters fall 20 dB per second, like a VU ballistic
        let decay = (-(BLOCK as f64) / self.sample_rate * std::f64::consts::LN_10).exp() as f32;
        for l in self.levels.iter_mut().chain(self.inst_levels.iter_mut()).chain(self.bus_peaks.iter_mut()) {
            *l *= decay;
        }
        let blk = self.left.iter().chain(&self.right).fold(0f32, |m, s| m.max(s.abs()));
        self.peak = (self.peak * decay).max(blk);
    }

    /// Render every synth into its bus, run bus FX + speaker routing, then the master chain.
    fn mix(&mut self) {
        crate::vst::set_tempo(self.bpm());
        for b in &mut self.buses {
            b.l = [0.0; BLOCK];
            b.r = [0.0; BLOCK];
        }
        let (mut tl, mut tr) = ([0f32; BLOCK], [0f32; BLOCK]);
        for s in &mut self.slots {
            match &s.vsti {
                Some(p) => {
                    (tl, tr) = ([0.0; BLOCK], [0.0; BLOCK]);
                    p.process(&mut tl, &mut tr);
                    let (ch, was) = s.vsti_from;
                    let now = channel_gain(&self.cc[ch as usize]);
                    for i in 0..BLOCK {
                        let t = (i + 1) as f32 / BLOCK as f32; // no steps in the sound when a fader moves
                        tl[i] *= was[0] + (now[0] - was[0]) * t;
                        tr[i] *= was[1] + (now[1] - was[1]) * t;
                    }
                    s.vsti_from.1 = now;
                }
                None => s.synth.render(&mut tl, &mut tr),
            }
            let mut gain = 1.0;
            if let Some(g) = s.group {
                run_fx(&mut s.fx, &self.cfg.groups[g].fx, &mut tl, &mut tr);
                gain = self.cfg.inst_gain(s.group);
            }
            let b = &mut self.buses[s.bus];
            for i in 0..BLOCK {
                b.l[i] += tl[i] * gain;
                b.r[i] += tr[i] * gain;
            }
        }
        let (mut ml, mut mr) = ([0f32; BLOCK], [0f32; BLOCK]);
        let mut bus_peak_max = Vec::with_capacity(self.buses.len());
        for (b, cfg) in self.buses.iter_mut().zip(&self.cfg.buses) {
            run_fx(&mut b.fx, &cfg.fx, &mut b.l, &mut b.r);
            let mut peak = 0f32;
            for i in 0..BLOCK {
                let (l, r) = (b.l[i] * cfg.gain, b.r[i] * cfg.gain);
                peak = peak.max(l.abs()).max(r.abs());
                let m = (l + r) * 0.5;
                let (l, r) = match cfg.speaker {
                    Speaker::Stereo => (l, r),
                    Speaker::Mono => (m, m),
                    Speaker::Left => (m, 0.0),
                    Speaker::Right => (0.0, m),
                };
                ml[i] += l;
                mr[i] += r;
            }
            bus_peak_max.push(peak);
        }
        for (p, b) in self.bus_peaks.iter_mut().zip(bus_peak_max) {
            *p = p.max(b);
        }
        run_fx(&mut self.master_fx, &self.cfg.master, &mut ml, &mut mr);
        // the profile's level comes last, so that it does not change what the effects do
        let gain = self.volume * self.cfg.profile_gain();
        for i in 0..BLOCK {
            self.left[i] = ml[i] * gain;
            self.right[i] = mr[i] * gain;
        }
    }

    /// The last `frames` frames that went out, oldest first. Kept from the first call on.
    #[allow(dead_code)] // only the computer's player
    pub fn heard(&mut self, frames: usize) -> Vec<[f32; 2]> {
        if self.heard.len() != frames {
            (self.heard, self.heard_at) = (vec![[0.0; 2]; frames], 0);
        }
        [&self.heard[self.heard_at..], &self.heard[..self.heard_at]].concat()
    }

    /// Fill an interleaved output buffer.
    pub fn fill(&mut self, out: &mut [f32], channels: usize) {
        let _fast = FlushDenormals::on();
        for frame in out.chunks_mut(channels) {
            if self.pos == BLOCK {
                self.render_block();
            }
            let (l, r) = (self.left[self.pos], self.right[self.pos]);
            self.pos += 1;
            if let Some(h) = self.heard.get_mut(self.heard_at) {
                *h = [l, r];
                self.heard_at = (self.heard_at + 1) % self.heard.len();
            }
            for (i, s) in frame.iter_mut().enumerate() {
                *s = if i % 2 == 0 { l } else { r };
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Tiny SMF: tempo, program change, one note, one KAR syllable.
    fn smf() -> Vec<u8> {
        let trk: Vec<u8> = [
            &[0x00, 0xFF, 0x51, 0x03, 0x07, 0xA1, 0x20][..], // 500000 us
            &[0x00, 0xC0, 0x05],
            &[0x00, 0xFF, 0x01, 0x02, b'\\', b'A'],
            &[0x00, 0x90, 60, 100],
            &[0x60, 0x80, 60, 0],
            &[0x00, 0xFF, 0x2F, 0x00],
        ]
        .concat();
        let mut f = b"MThd\0\0\0\x06\0\0\0\x01\0\x60MTrk".to_vec();
        f.extend((trk.len() as u32).to_be_bytes());
        f.extend(trk);
        f
    }

    /// Samples left in the file sound the same as samples read into memory (needs a system SoundFont).
    #[test]
    fn mapped_soundfont() {
        let path = "/usr/share/sounds/sf2/default-GM.sf2";
        let Ok(mut f) = std::fs::File::open(path) else { return };
        let render = |sf: SoundFont| {
            let mut p = Player::new(vec![Arc::new(sf)], 44100, EngineCfg::default()).unwrap();
            p.load(parse_midi(&smf()).unwrap());
            let mut buf = vec![0f32; 44100];
            p.fill(&mut buf, 2);
            buf
        };
        let map = unsafe { memmap2::Mmap::map(&f) }.unwrap();
        let read = render(SoundFont::new(&mut f).unwrap());
        assert!(read.iter().any(|s| s.abs() > 0.01));
        assert!(read == render(SoundFont::mapped(map).unwrap()));
    }

    /// Thai SoundFonts name their presets in TIS-620.
    #[test]
    fn thai_preset_names() {
        let mut rec = [0u8; 76]; // one preset and the end marker
        rec[..3].copy_from_slice(b"\xe1\xa4\xb9");
        rec[20] = 23;
        let mut b = b"RIFF\0\0\0\0sfbkLIST\x58\0\0\0pdtaphdr\x4c\0\0\0".to_vec();
        b.extend(rec);
        let f = std::env::temp_dir().join(format!("uk-thai-{}.sf2", std::process::id()));
        std::fs::write(&f, b).unwrap();
        let got = presets(f.to_str().unwrap());
        std::fs::remove_file(&f).unwrap();
        assert_eq!(got.unwrap(), [(0, 23, "แคน".to_string())]);
    }

    /// Muting the vocal channel silences its notes but not the rest (needs a system SoundFont).
    #[test]
    fn mute_vocal_channel() {
        let Ok(mut f) = std::fs::File::open("/usr/share/sounds/sf2/default-GM.sf2") else { return };
        let sf = Arc::new(SoundFont::new(&mut f).unwrap());
        let energy = |mute: Option<u8>| {
            let mut p = Player::new(vec![sf.clone()], 44100, EngineCfg::default()).unwrap();
            p.load(parse_midi(&smf()).unwrap()); // the note is on channel 0
            p.set_mute(mute);
            let mut buf = vec![0f32; 44100 / 2];
            p.fill(&mut buf, 2);
            buf.iter().map(|s| s * s).sum::<f32>()
        };
        assert!(energy(None) > 1.0);
        assert_eq!(energy(Some(0)), 0.0);
        assert!(energy(Some(8)) > 1.0);
    }

    /// Pausing releases held notes even with the pedal down; the pedal is back when the song goes on.
    #[test]
    fn pause_releases_notes() {
        let Ok(mut f) = std::fs::File::open("/usr/share/sounds/sf2/default-GM.sf2") else { return };
        let mut p = Player::new(vec![Arc::new(SoundFont::new(&mut f).unwrap())], 44100, EngineCfg::default()).unwrap();
        // an organ note held for 8 bars, and another at bar 5
        p.load(parse_midi(&smf_of(&[&[0, 0xC0, 16], &[0, 0xB0, 64, 127], &[0, 0x90, 60, 100], &[0x8C, 0x00, 0x90, 64, 100], &[0x8C, 0x00, 0x80, 60, 0]])).unwrap());
        let mut half = vec![0f32; 44100];
        let mut loudest = |p: &mut Player| {
            p.fill(&mut half, 2);
            half.iter().fold(0f32, |m, s| m.max(s.abs()))
        };
        assert!(loudest(&mut p) > 0.01);
        p.set_playing(false);
        let at = p.tick();
        (0..4).for_each(|_| _ = loudest(&mut p)); // release and reverb tail
        assert!(loudest(&mut p) < 1e-3, "a held note sounds while paused");
        assert_eq!(p.tick(), at);
        p.sent.clear();
        p.set_playing(true);
        assert_eq!(p.sent, [[0, 0xB0, 64, 127]]);
        assert!((0..20).any(|_| loudest(&mut p) > 0.01), "no sound after going on");
    }

    /// Single-track SMF with `events` as raw track bytes, 96 ticks per quarter.
    fn smf_of(events: &[&[u8]]) -> Vec<u8> {
        let trk = [events.concat(), vec![0x00, 0xFF, 0x2F, 0x00]].concat();
        let mut f = b"MThd\0\0\0\x06\0\0\0\x01\0\x60MTrk".to_vec();
        f.extend((trk.len() as u32).to_be_bytes());
        f.extend(trk);
        f
    }

    #[test]
    fn medley_single_tempo() {
        // tempo doubles at beat 1; the note ends at beat 2
        let mut m = parse_midi(&smf_of(&[&[0x60, 0xFF, 0x51, 0x03, 0x03, 0xD0, 0x90], &[0x60, 0x90, 60, 100]])).unwrap();
        assert!((m.duration - 0.75).abs() < 1e-9);
        m.single_tempo(60.0);
        assert!((m.duration - 2.0).abs() < 1e-9);
    }

    /// The next song starts on the beat, the old notes ring out, and its state is the song's own.
    #[test]
    fn medley_seam() {
        let Ok(mut f) = std::fs::File::open("/usr/share/sounds/sf2/default-GM.sf2") else { return };
        let sf = Arc::new(SoundFont::new(&mut f).unwrap());
        let mut p = Player::new(vec![sf], 44100, EngineCfg::default()).unwrap();
        // pedal down, bent, note 60 held past the cut; note 61 lies exactly on the cut (bar 1)
        let mut a = parse_midi(&smf_of(&[&[0x00, 0xB0, 64, 127], &[0x00, 0xE0, 0, 100], &[0x00, 0x90, 60, 100], &[0x83, 0x00, 0x90, 61, 100]])).unwrap();
        a.single_tempo(120.0);
        let next = || {
            // program 40 and a pedal before the cut at bar 1; note 72 on it
            let mut b = parse_midi(&smf_of(&[&[0x00, 0xC0, 40], &[0x00, 0xB0, 64, 127], &[0x83, 0x00, 0x90, 72, 100], &[0x60, 0x80, 72, 0]])).unwrap();
            b.single_tempo(120.0);
            Next { midi: b, start: 384, end: 768, transpose: 2, vocal_ch: 3 }
        };
        // BPM added stays through a tempo change (120 to 60 BPM), and keeps to 20-250
        p.load(parse_midi(&smf_of(&[&[0, 0xFF, 0x51, 0x03, 0x07, 0xA1, 0x20], &[0x60, 0xFF, 0x51, 0x03, 0x0F, 0x42, 0x40]])).unwrap());
        p.change_bpm(30.0);
        assert_eq!(p.bpm(), 150.0);
        p.seek(200);
        assert_eq!((p.bpm(), p.speed()), (90.0, 1.5));
        (0..200).for_each(|_| p.change_bpm(-1.0));
        assert_eq!(p.bpm(), 20.0);
        p.bpm_add = 0.0;
        p.load(a);
        p.stop_at = Some(384);
        p.set_mute(Some(8));
        assert!(p.set_next(Some(next())));
        let has = |p: &Player, k: u8| p.sent.iter().any(|m| m[1] == 0x90 && m[2] == k);
        let mut buf = [0f32; 2 * BLOCK];
        let mut blocks = 0;
        while !has(&p, 74) {
            // transposed by 2
            p.fill(&mut buf, 2);
            blocks += 1;
            assert!(blocks < 2000);
            if p.swapped && !has(&p, 74) {
                assert!(buf.iter().any(|s| s.abs() > 1e-4), "tail was cut off");
            }
        }
        let expect = 2.0 * 44100.0 / BLOCK as f64; // one bar at 120 BPM
        assert!((blocks as f64 - expect).abs() <= 2.0, "{blocks} blocks, expected {expect}");
        assert!(!has(&p, 61), "a note on the cut line was played");
        assert_eq!((p.program(0), p.melody_ch, p.muted, p.stop_at), (40, 3, Some(3), Some(768)));
        assert!(!p.set_next(None)); // the app has not noticed yet
        assert!(p.take_swapped() && !p.take_swapped());

        // skipping waits for the bar line, and needs a song lined up and playing
        assert!(!p.next_at_bar());
        p.set_next(Some(next()));
        p.stop_at = Some(384 * 4);
        assert!(p.next_at_bar());
        assert_eq!(p.stop_at, Some(768));
        p.playing = false;
        assert!(!p.next_at_bar());
    }

    /// A rhythm takes over the drums of a song and nothing else; off, the song's drums return.
    #[test]
    fn rhythm_replaces_drums() {
        let Ok(mut f) = std::fs::File::open("/usr/share/sounds/sf2/default-GM.sf2") else { return };
        let sf = Arc::new(SoundFont::new(&mut f).unwrap());
        let mut p = Player::new(vec![sf], 44100, EngineCfg::default()).unwrap();
        // kit 8, then a snare and a piano note on every beat of 2 bars
        let beat: &[&[u8]] = &[&[0, 0x99, 38, 100], &[0, 0x90, 60, 100], &[0x60, 0x99, 38, 0]];
        let song = |head: &[u8]| {
            let mut ev = vec![head, &[0, 0xC9, 8][..]];
            (0..8).for_each(|_| ev.extend(beat));
            parse_midi(&smf_of(&ev)).unwrap()
        };
        let mut r = Rhythm::of("t", [0, 6, 8, 14].map(|c| (c * rhythm::CELL, 36, 100)).to_vec());
        r.kit = 16;
        r.fills[1] = (0..16).map(|c| (c * rhythm::CELL, 47, 100)).collect(); // fill 2: a tom on every 16th
        let count = |p: &Player, ch: u8, k: u8| p.sent.iter().filter(|m| m[0] == ch && m[1] == 0x90 && m[2] == k && m[3] > 0).count();
        let mut one_bar = vec![0f32; 2 * 44100 * 2 - 2 * BLOCK * 4]; // a hair under 2 s: one bar at 120 BPM

        p.set_rhythm(Some(&r));
        p.load(song(&[]));
        p.fill(&mut one_bar, 2);
        assert_eq!((count(&p, 9, 36), count(&p, 9, 38), count(&p, 0, 60), p.program(9)), (4, 0, 4, 16));

        // a fill pressed half-way through the bar takes the rest of it, then the loop is back
        p.load(song(&[]));
        let mut half = vec![0f32; 2 * 44100];
        p.fill(&mut half, 2);
        assert!(p.play_fill(3)); // empty: plays the first one there is, fill 2
        assert_eq!(p.fill.unwrap().0, 1);
        p.sent.clear();
        p.fill(&mut half, 2);
        assert_eq!((count(&p, 9, 47), count(&p, 9, 36)), (8, 0));
        p.sent.clear();
        p.fill(&mut half, 2);
        assert_eq!((count(&p, 9, 47), count(&p, 9, 36)), (0, 2));
        assert_eq!(p.rhythm_at().0, None);
        // pressed in the last beat it waits, and plays the whole next bar
        p.fill(&mut vec![0f32; 2 * 33000], 2);
        assert!(p.play_fill(1));
        assert_eq!(p.rhythm_at().0, None);
        p.sent.clear();
        p.fill(&mut one_bar, 2);
        assert!(count(&p, 9, 47) >= 12);

        p.load(song(&[]));
        p.fill(&mut one_bar, 2);
        p.set_rhythm(None); // switched off while playing
        p.sent.clear();
        p.fill(&mut one_bar, 2);
        assert_eq!((count(&p, 9, 36), count(&p, 9, 38), p.program(9)), (0, 4, 8));

        // seeking keeps the loop on the beat; 3/4 songs keep their own drums
        p.set_rhythm(Some(&r));
        p.seek(384);
        p.sent.clear();
        p.fill(&mut one_bar, 2);
        assert_eq!((count(&p, 9, 36), p.program(9)), (4, 16));
        // alone, without a song
        p.load(Midi::silent(120.0));
        p.sent.clear();
        p.fill(&mut one_bar, 2);
        assert_eq!((count(&p, 9, 36), count(&p, 0, 60), p.program(9)), (4, 0, 16));
        p.load(song(&[0, 0xFF, 0x58, 4, 3, 2, 24, 8]));
        p.sent.clear();
        p.fill(&mut one_bar, 2);
        assert_eq!((count(&p, 9, 36), count(&p, 9, 38)), (0, 4));
    }

    #[test]
    fn mixer_overrides() {
        let Ok(mut f) = std::fs::File::open("/usr/share/sounds/sf2/default-GM.sf2") else { return };
        let sf = Arc::new(SoundFont::new(&mut f).unwrap());
        let mut p = Player::new(vec![sf.clone()], 44100, EngineCfg::default()).unwrap();
        p.load(parse_midi(&smf()).unwrap()); // ch0 program 5, no CC7 (song volume defaults to 100)
        p.fill(&mut [0f32; 2 * BLOCK], 2); // play the tick-0 events
        let last = |p: &Player, ch: u8, cmd: u8, d1: u8| p.sent.iter().rev().find(|m| m[0] == ch && m[1] == cmd && (cmd == 0xC0 || m[2] == d1)).copied();
        assert_eq!(last(&p, 0, 0xC0, 0).unwrap()[2], 5);

        assert_eq!(last(&p, 0, 0xB0, 7).unwrap()[3], 100); // follows the song
        p.strips[0].vol = Some(50);
        p.apply(0);
        assert_eq!(last(&p, 0, 0xB0, 7).unwrap()[3], 50);

        p.cfg.groups[0].strip.gain = 0.5; // synth mixer: Piano
        p.apply(0);
        assert_eq!(last(&p, 0, 0xB0, 7).unwrap()[3], 25);

        p.strips[1].solo = true; // soloing another channel silences ch0
        p.apply(0);
        assert_eq!(last(&p, 0, 0xB0, 7).unwrap()[3], 0);
        p.strips[1].solo = false;

        p.strips[0].program = Some(40);
        p.apply(0);
        assert_eq!((p.program(0), last(&p, 0, 0xC0, 0).unwrap()[2]), (40, 40));

        // bass lock replaces a bass patch the song selects, live
        p.locks.bass = Some(38);
        p.dispatch(Ev::Msg { ch: 2, cmd: 0xC0, d1: 33, d2: 0 });
        assert_eq!(last(&p, 2, 0xC0, 0).unwrap()[2], 38);
        p.dispatch(Ev::Msg { ch: 3, cmd: 0xC0, d1: 0, d2: 0 }); // not a bass: untouched
        assert_eq!(last(&p, 3, 0xC0, 0).unwrap()[2], 0);

        // snare lock rewrites snare hits on the drum channel only
        p.locks.snare = Some(39);
        p.dispatch(Ev::Msg { ch: 9, cmd: 0x90, d1: 38, d2: 100 });
        assert_eq!(last(&p, 9, 0x90, 39).unwrap()[2], 39);
        p.dispatch(Ev::Msg { ch: 9, cmd: 0x90, d1: 36, d2: 100 });
        assert!(last(&p, 9, 0x90, 36).is_some());
        // synth mixer on drum pieces: velocity scaling and mute, per note
        p.locks.snare = None;
        p.cfg.groups[crate::gm::inst_of_drum(42)].strip.gain = 0.5;
        p.dispatch(Ev::Msg { ch: 9, cmd: 0x90, d1: 42, d2: 100 });
        assert_eq!(last(&p, 9, 0x90, 42).unwrap()[3], 50);
        p.cfg.groups[crate::gm::inst_of_drum(49)].strip.mute = true;
        let n = p.sent.len();
        p.dispatch(Ev::Msg { ch: 9, cmd: 0x90, d1: 49, d2: 100 });
        assert!(p.sent[n..].iter().all(|m| !(m[1] == 0x90 && m[2] == 49)));

        // a MIDI keyboard's note goes straight to the synth
        p.live(&[0x93, 64, 90]);
        assert!(last(&p, 3, 0x90, 64).is_some());

        // a fader set in the mixer holds against the song's CC7; untouched it follows the song
        p.dispatch(Ev::Msg { ch: 0, cmd: 0xB0, d1: 7, d2: 80 });
        assert_eq!(last(&p, 0, 0xB0, 7).unwrap()[3], 50);
        p.strips[0].vol = None;
        p.dispatch(Ev::Msg { ch: 0, cmd: 0xB0, d1: 7, d2: 80 });
        // ch0 now plays strings (program 40), so the piano-family gain no longer applies
        assert_eq!(last(&p, 0, 0xB0, 7).unwrap()[3], 80);
    }

    #[test]
    fn buses_soundfonts_and_speakers() {
        let Ok(mut f) = std::fs::File::open("/usr/share/sounds/sf2/default-GM.sf2") else { return };
        let sf = Arc::new(SoundFont::new(&mut f).unwrap());
        let mut cfg = EngineCfg::default();
        // the test song's patch (program 5, the Piano strip) plays a violin from the second SoundFont
        cfg.extra_soundfonts = vec!["second.sf2".into()];
        cfg.groups[0].patch = Some(crate::engine::Patch { sf: "second.sf2".into(), preset: Some((0, 40)), name: "Violin".into() });
        cfg.buses.push(crate::engine::BusCfg {
            name: "Left only".into(),
            channels: 1, // ch0
            gain: 1.0,
            speaker: Speaker::Left,
            fx: vec![crate::engine::FxSlot::new(crate::engine::FxKind::Echo)],
        });
        let mut p = Player::new(vec![sf.clone(), sf.clone()], 44100, cfg).unwrap();
        assert_eq!(p.slots.len(), 4); // 2 buses × 2 SoundFonts
        p.load(parse_midi(&smf()).unwrap());
        let mut buf = vec![0f32; 2 * 4410];
        p.fill(&mut buf, 2);
        let s = p.route[0][60] as usize;
        assert_eq!((p.slots[s].bus, p.slots[s].sf), (1, 1));
        assert_eq!((p.preset_for(0, 1), p.preset_for(0, 0), p.preset_for(9, 1)), (Some((0, 40)), None, None));
        // the header alone lists the same presets, drum kits too
        let mut own: Vec<_> = sf.get_presets().iter().map(|p| (p.get_bank_number() as u16, p.get_patch_number() as u8, p.get_name().to_string())).collect();
        own.sort();
        let read = presets("/usr/share/sounds/sf2/default-GM.sf2").unwrap();
        assert!(read == own && read.iter().any(|x| x.0 == 128));
        let (l, r): (f32, f32) = buf.chunks(2).fold((0.0, 0.0), |a, x| (a.0 + x[0] * x[0], a.1 + x[1] * x[1]));
        assert!(l > 0.1 && r == 0.0, "left {l} right {r}");
        // an effect on the strip does not move it to another bus: it follows the channel it plays on
        let mut cfg = p.cfg.clone();
        cfg.groups[0].fx.push(crate::engine::FxSlot::new(crate::engine::FxKind::Echo));
        p.tweak(cfg).unwrap();
        for (ch, bus) in [(0u8, 1), (3, 0), (0, 1)] {
            p.dispatch(Ev::Msg { ch, cmd: 0xC0, d1: 5, d2: 0 });
            p.dispatch(Ev::Msg { ch, cmd: 0x90, d1: 60, d2: 100 });
            let s = &p.slots[p.route[ch as usize][60] as usize];
            assert_eq!((s.group, s.bus), (Some(0), bus));
        }
    }

    /// A synth-mixer group's own effects change only that group, and its fader comes after them.
    #[test]
    fn group_effects() {
        use crate::engine::{FxKind, FxSlot};
        let Ok(mut f) = std::fs::File::open("/usr/share/sounds/sf2/default-GM.sf2") else { return };
        let sf = Arc::new(SoundFont::new(&mut f).unwrap());
        let render = |edit: &dyn Fn(&mut EngineCfg)| {
            let mut cfg = EngineCfg::default();
            edit(&mut cfg);
            let mut p = Player::new(vec![sf.clone()], 44100, EngineCfg::default()).unwrap();
            p.load(parse_midi(&smf()).unwrap());
            p.tweak(cfg).unwrap(); // the way the mixer applies it
            let mut buf = vec![0f32; 44100];
            p.fill(&mut buf, 2);
            buf
        };
        let rms = |b: &[f32]| (b.iter().map(|s| s * s).sum::<f32>() / b.len() as f32).sqrt();
        let hot = |c: &mut EngineCfg, g: usize| c.groups[g].fx.push(FxSlot { params: vec![40.0, 12000.0, 1.0], ..FxSlot::new(FxKind::Distortion) });
        let g = EngineCfg::default().group_tables().0[5] as usize; // the song plays program 5
        let dry = render(&|_| {});
        let wet = render(&|c| hot(c, g));
        assert!(rms(&dry) > 1e-4 && rms(&wet) > rms(&dry) * 1.5, "{} {}", rms(&dry), rms(&wet));
        // another instrument's effects do not touch it
        let other = render(&|c| hot(c, g + 1));
        assert!(dry.iter().zip(&other).all(|(a, b)| (a - b).abs() < 1e-5));
        // half fader = exactly half the distorted sound; muted = silent
        let half = render(&|c| { hot(c, g); c.groups[g].strip.gain = 0.5 });
        assert!(wet.iter().zip(&half).all(|(a, b)| (a * 0.5 - b).abs() < 1e-5));
        assert_eq!(rms(&render(&|c| { hot(c, g); c.groups[g].strip.mute = true })), 0.0);
    }

    /// A plugin instrument gets its group's notes and its channels' controllers, and nothing else.
    #[test]
    fn plugin_instrument() {
        use crate::vst::{Backend, VstSlot};
        use std::sync::{Mutex, atomic::AtomicU64};
        #[derive(Default)]
        struct Fake(Arc<Mutex<Vec<[u8; 3]>>>, AtomicU64);
        impl Backend for Fake {
            fn name(&self) -> (String, String) {
                Default::default()
            }
            fn instrument(&self) -> bool {
                true
            }
            fn set_sample_rate(&self, _: f32) {}
            fn restart(&self) {}
            fn process(&self, l: &mut [f32], r: &mut [f32], midi: &[[u8; 3]]) -> Option<bool> {
                self.0.lock().unwrap().extend(midi);
                l.fill(0.25);
                r.fill(0.25);
                Some(true)
            }
            fn changed_at(&self) -> &AtomicU64 {
                &self.1
            }
            fn param_count(&self) -> i32 {
                0
            }
            fn param(&self, _: i32) -> (String, f32, String) {
                Default::default()
            }
            fn set_param(&self, _: i32, _: f32) {}
            fn state(&self) -> String {
                String::new()
            }
            fn set_state(&self, _: &str) {}
            fn has_editor(&self) -> bool {
                false
            }
            fn editor_size(&self) -> Option<(u32, u32)> {
                None
            }
            fn open_editor(&self, _: *mut std::ffi::c_void) -> Result<(), String> {
                Ok(())
            }
            fn close_editor(&self) {}
            fn idle_editor(&self) -> Option<(u32, u32)> {
                None
            }
        }
        let Ok(mut f) = std::fs::File::open("/usr/share/sounds/sf2/default-GM.sf2") else { return };
        let sf = Arc::new(SoundFont::new(&mut f).unwrap());
        let got = Arc::new(Mutex::new(Vec::new()));
        crate::vst::install(77, Box::new(Fake(got.clone(), AtomicU64::new(0))));
        let mut cfg = EngineCfg::default();
        let g = cfg.group_tables().0[5] as usize;
        cfg.groups[g].vsti = Some(VstSlot { id: 77, ..Default::default() });
        let mut p = Player::new(vec![sf], 44100, EngineCfg::default()).unwrap();
        p.tweak(cfg.clone()).unwrap(); // the way the mixer applies it
        let mut buf = [0f32; BLOCK * 2];
        let mut take = |p: &mut Player| {
            p.fill(&mut buf, 2);
            std::mem::take(&mut *got.lock().unwrap())
        };
        p.send(0, 0xB0, 1, 90); // set before the program that brings the channel here
        p.song[0].program = 30;
        p.send(0, 0xC0, 30, 0);
        take(&mut p);
        p.send(0, 0x90, 60, 100);
        assert!(!take(&mut p).contains(&[0x90, 60, 100]), "another group's note");
        p.song[0].program = 5;
        p.send(0, 0xC0, 5, 0);
        p.send(0, 0x90, 62, 100);
        p.send(3, 0xB0, 7, 1); // a channel that plays something else
        let m = take(&mut p);
        assert!(m.contains(&[0xB0, 1, 90]) && m.contains(&[0x90, 62, 100]), "{m:?}");
        assert!(m.iter().all(|m| m[0] & 0xF0 != 0xC0 && m[0] & 15 == 0), "{m:?}");
        // leaving: the note is still released, the pedal let go
        p.song[0].program = 30;
        p.send(0, 0xC0, 30, 0);
        p.send(0, 0x80, 62, 0);
        let m = take(&mut p);
        assert!(m.contains(&[0xB0, 64, 0]) && m.contains(&[0x80, 62, 0]), "{m:?}");
        // a muted channel sends no notes; seeking releases what is held
        p.song[0].program = 5;
        p.send(0, 0xC0, 5, 0);
        p.send(0, 0x90, 64, 100);
        p.strips[0].mute = true;
        p.send(0, 0x90, 65, 100);
        p.seek(0);
        let m = take(&mut p);
        assert!(m.contains(&[0x80, 64, 0]) && !m.contains(&[0x90, 65, 100]), "{m:?}");
        // the channel's volume and expression are applied after the plugin, which never sees them
        let mut level = |p: &mut Player, vol: u8, expr: u8| {
            p.send(0, 0xB0, 7, vol);
            p.send(0, 0xB0, 11, expr);
            assert!(!take(p).iter().any(|m| m[0] == 0xB0 && matches!(m[1], 7 | 11)));
            p.peak = 0.0;
            take(p);
            p.peak
        };
        p.strips[0].mute = false;
        p.send(0, 0x90, 66, 100);
        let full = level(&mut p, 127, 127);
        assert!((level(&mut p, 64, 127) / full - 0.254).abs() < 0.01 && level(&mut p, 127, 0) == 0.0);
        level(&mut p, 127, 127);
        // the fader is after the plugin
        assert!(p.slots.iter().any(|s| s.vsti.is_some()) && p.peak > 0.05);
        cfg.groups[g].strip.mute = true;
        p.tweak(cfg.clone()).unwrap();
        p.peak = 0.0;
        take(&mut p);
        assert_eq!(p.peak, 0.0);
        // back to the SoundFont
        cfg.groups[g].vsti = None;
        p.tweak(cfg).unwrap();
        assert!(p.slots.iter().all(|s| s.vsti.is_none()));
    }

    /// A profile's level scales all that comes out, also right after switching to it (needs a system SoundFont).
    #[test]
    fn profile_level() {
        let Ok(mut f) = std::fs::File::open("/usr/share/sounds/sf2/default-GM.sf2") else { return };
        let mut cfg = EngineCfg::default();
        cfg.add_profile("b".into());
        cfg.profiles[1].gain = 0.5;
        cfg.set_profile(0);
        let sf = Arc::new(SoundFont::new(&mut f).unwrap());
        let peak = |profile: usize| {
            let mut p = Player::new(vec![sf.clone()], 44100, cfg.clone()).unwrap();
            let mut to = cfg.clone();
            to.set_profile(profile);
            p.tweak(to).unwrap(); // the way the mixer switches
            p.load(parse_midi(&smf()).unwrap());
            let mut buf = vec![0f32; 22050];
            p.fill(&mut buf, 2);
            buf.iter().fold(0f32, |a, b| a.max(b.abs()))
        };
        let (full, half) = (peak(0), peak(1));
        assert!(full > 0.01 && (half / full - 0.5).abs() < 0.001, "{full} {half}");
    }

    #[test]
    #[cfg(target_arch = "x86_64")]
    fn denormals_flushed() {
        let tiny = || std::hint::black_box(1e-30f32) * std::hint::black_box(1e-10f32);
        {
            let _fast = FlushDenormals::on();
            assert_eq!(tiny(), 0.0);
        }
        assert!(tiny() > 0.0);
    }

    #[test]
    fn parse() {
        let m = parse_midi(&smf()).unwrap();
        assert_eq!(m.ppq, 96);
        assert_eq!(m.end_tick, 96);
        assert_eq!(m.syllables, [(0, b"\\A".to_vec())]);
        assert_eq!(m.events.len(), 4);
        assert!((m.duration - 0.5).abs() < 1e-9); // 96 ticks @ 120 BPM
        assert!((m.secs_at(48) - 0.25).abs() < 1e-9);
        assert_eq!((m.time_sig, m.bar_ticks()), ((4, 4), 384));
    }

    /// Loudness reference for tuning against HandyKaraoke (BASSMIDI); run by hand:
    /// `UK_REF_DIR=dir UK_REF_SF=file.sf2 [UK_REF_SONG=song.emk] cargo test --release reference_render -- --ignored --nocapture`.
    /// Exports the song's SMF to `dir/song.mid` (EMK), then renders every `dir/*.mid` and prints
    /// `name<TAB>rms_db` (60 s) and writes `dir/<name>.rust.wav`.
    #[test]
    #[ignore]
    fn reference_render() {
        let (Ok(dir), Ok(sf)) = (std::env::var("UK_REF_DIR"), std::env::var("UK_REF_SF")) else { return };
        let dir = std::path::PathBuf::from(dir);
        if let Ok(song) = std::env::var("UK_REF_SONG") {
            let e = crate::emk::decode(&std::fs::read(&song).unwrap()).unwrap();
            std::fs::write(dir.join("song.mid"), &e.midi).unwrap();
        }
        let sf = Arc::new(SoundFont::new(&mut std::fs::File::open(sf).unwrap()).unwrap());
        let secs: f32 = std::env::var("UK_REF_SECS").ok().and_then(|v| v.parse().ok()).unwrap_or(60.0);
        let mut names: Vec<_> = std::fs::read_dir(&dir).unwrap().flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "mid")).collect();
        names.sort();
        for path in names {
            let mut p = Player::new(vec![sf.clone()], 44100, EngineCfg::default()).unwrap();
            p.load(parse_midi(&std::fs::read(&path).unwrap()).unwrap());
            p.playing = true;
            let mut buf = vec![0f32; (44100.0 * secs) as usize * 2];
            p.fill(&mut buf, 2);
            let rms = (buf.iter().map(|x| x * x).sum::<f32>() / buf.len() as f32).sqrt();
            println!("{}\t{:.2}", path.file_stem().unwrap().to_string_lossy(), 20.0 * rms.max(1e-9).log10());
            let mut wav = Vec::new();
            for (tag, v) in [(&b"RIFF"[..], 36 + buf.len() as u32 * 4)] {
                wav.extend(tag);
                wav.extend(v.to_le_bytes());
            }
            wav.extend(b"WAVEfmt ");
            wav.extend(16u32.to_le_bytes());
            wav.extend(3u16.to_le_bytes()); // float
            wav.extend(2u16.to_le_bytes());
            wav.extend(44100u32.to_le_bytes());
            wav.extend((44100u32 * 8).to_le_bytes());
            wav.extend(8u16.to_le_bytes());
            wav.extend(32u16.to_le_bytes());
            wav.extend(b"data");
            wav.extend((buf.len() as u32 * 4).to_le_bytes());
            wav.extend(buf.iter().flat_map(|x| x.to_le_bytes()));
            std::fs::write(path.with_extension("rust.wav"), wav).unwrap();
        }
    }

}
