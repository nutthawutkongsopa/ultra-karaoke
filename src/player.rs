//! MIDI sequencer + SoundFont synth, driven from the audio callback.

use midly::{MetaMessage, MidiMessage, Smf, Timing, TrackEventKind};
use crate::engine::{EngineCfg, FxState, Speaker};
use rustysynth::{SoundFont, Synthesizer, SynthesizerSettings};
use std::sync::Arc;

const DRUMS: u8 = 9;
const BLOCK: usize = 64;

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
    /// Tempo at the start of the song.
    pub initial_bpm: f64,
}

impl Midi {
    pub fn bar_ticks(&self) -> u32 {
        self.ppq * 4 * self.time_sig.0 / self.time_sig.1.max(1)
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
    let mut time_sig = None;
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
    let initial_bpm = events
        .iter()
        .take_while(|e| e.0 == 0)
        .find_map(|e| if let Ev::Tempo(us) = e.1 { Some(60e6 / us as f64) } else { None })
        .unwrap_or(120.0);
    let time_sig = time_sig.unwrap_or((4, 4));
    let mut m = Midi { ppq: ppq.as_int() as u32, events, syllables, end_tick, duration: 0.0, time_sig, initial_bpm };
    m.duration = m.secs_at(end_tick);
    Ok(m)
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

/// One synthesizer instance: plays the channels routed to `bus` with SoundFont `sf`.
struct Slot {
    bus: usize,
    sf: usize,
    synth: Synthesizer,
}

struct BusRt {
    l: [f32; BLOCK],
    r: [f32; BLOCK],
    fx: Vec<FxState>,
}

const NO_SLOT: u8 = u8::MAX;

pub struct Player {
    soundfonts: Vec<Arc<SoundFont>>,
    cfg: EngineCfg,
    slots: Vec<Slot>,
    buses: Vec<BusRt>,
    master_fx: Vec<FxState>,
    /// Which slot a sounding note went to, so its note-off follows it.
    route: [[u8; 128]; 16],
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
    sample_rate: f64,
    midi: Option<Midi>,
    idx: usize,
    tick: f64,
    us_per_qn: f64,
    pub playing: bool,
    pub transpose: i32,
    pub speed: f64,
    /// Song-time seconds played (follows seek; scaled by speed).
    pub elapsed: f64,
    /// Medley cut: treat the song as finished at this tick.
    pub stop_at: Option<u32>,
    muted: Option<u8>,
    left: [f32; BLOCK],
    right: [f32; BLOCK],
    pos: usize,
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
            speed: 1.0,
            elapsed: 0.0,
            stop_at: None,
            muted: None,
            left: [0.0; BLOCK],
            right: [0.0; BLOCK],
            pos: BLOCK,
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
        let used = cfg.used_soundfonts(n_sf);
        let mut slots = Vec::new();
        for bus in 0..cfg.buses.len() {
            for &sf in &used {
                let mut synth = Synthesizer::new(&self.soundfonts[sf], &SynthesizerSettings::new(sr as i32)).map_err(|e| e.to_string())?;
                synth.set_master_volume(SYNTH_GAIN); // overall level is applied once, after the mix
                slots.push(Slot { bus, sf, synth });
            }
        }
        self.buses = cfg
            .buses
            .iter()
            .map(|b| BusRt { l: [0.0; BLOCK], r: [0.0; BLOCK], fx: b.fx.iter().map(|f| FxState::new(f.kind, sr)).collect() })
            .collect();
        self.master_fx = cfg.master.iter().map(|f| FxState::new(f.kind, sr)).collect();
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
        let same_shape = cfg.buses.len() == self.cfg.buses.len()
            && cfg.buses.iter().zip(&self.cfg.buses).all(|(a, b)| a.channels == b.channels && a.fx.iter().map(|f| f.kind).eq(b.fx.iter().map(|f| f.kind)))
            && cfg.master.iter().map(|f| f.kind).eq(self.cfg.master.iter().map(|f| f.kind))
            && cfg.used_soundfonts(self.soundfonts.len()) == self.cfg.used_soundfonts(self.soundfonts.len())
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
        let bus = self.cfg.bus_for(ch, inst);
        let sf = self.cfg.sf_for(inst, self.soundfonts.len());
        self.slots.iter().position(|s| s.bus == bus && s.sf == sf).or_else(|| self.slots.iter().position(|s| s.bus == bus)).unwrap_or(0)
    }

    pub fn load(&mut self, midi: Midi) {
        self.stop_at = None;
        self.used = 0;
        self.midi = Some(midi);
        self.seek(0);
        self.playing = true;
    }

    pub fn stop(&mut self) {
        self.midi = None;
        self.playing = false;
        self.reset_synths();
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
                s.synth.note_off_all_channel(c as i32, false);
            }
        }
        self.muted = ch;
    }

    /// Current tempo including the speed factor.
    pub fn bpm(&self) -> f64 {
        60e6 / self.us_per_qn * self.speed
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
            s.synth.note_off_all(true);
        }
        self.route = [[NO_SLOT; 128]; 16];
        self.all_notes_off_hw();
    }

    fn send(&mut self, ch: u8, cmd: u8, d1: u8, d2: u8) {
        // synth mixer: drum pieces share channel 10, so their level is the note's velocity
        let d2 = if cmd == 0x90 && d2 > 0 && ch == DRUMS {
            let g = self.cfg.inst_gain(self.group(ch, d1));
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
                if let Some(l) = inst.and_then(|g| self.inst_levels.get_mut(g)) {
                    *l = l.max(lv);
                }
                let s = self.slot_for(ch, inst);
                self.route[c][d1 as usize & 127] = s as u8;
                self.slots[s].synth.process_midi_message(ch as i32, cmd as i32, d1 as i32, d2 as i32);
            }
            0x80 | 0x90 => {
                let s = std::mem::replace(&mut self.route[c][d1 as usize & 127], NO_SLOT);
                for (i, slot) in self.slots.iter_mut().enumerate() {
                    if s == NO_SLOT || i == s as usize {
                        slot.synth.process_midi_message(ch as i32, cmd as i32, d1 as i32, d2 as i32);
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
            }
            // controllers, bends: every synth keeps the same channel state
            _ => {
                if cmd == 0xB0 && d1 == 0 {
                    self.song[c].bank = d2;
                }
                for slot in &mut self.slots {
                    slot.synth.process_midi_message(ch as i32, cmd as i32, d1 as i32, d2 as i32);
                }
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

    /// Presets in SoundFont `sf` as (bank, program, name), sorted.
    pub fn presets(&self, sf: usize) -> Vec<(u16, u8, String)> {
        let mut v: Vec<_> = self.soundfonts.get(sf).map_or(&[][..], |s| s.get_presets()).iter()
            .map(|p| (p.get_bank_number() as u16, p.get_patch_number() as u8, p.get_name().to_string()))
            .collect();
        v.sort();
        v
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
        let g = if ch == DRUMS { 1.0 } else { self.cfg.inst_gain(self.group(ch, 0)) };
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
        self.song = [SONG_CH; 16];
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
                ev => self.dispatch(ev),
            }
            self.idx += 1;
        }
        self.elapsed = m.secs_at(target);
        self.midi = Some(m);
        self.tick = target as f64;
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
            let dt = BLOCK as f64 / self.sample_rate * self.speed;
            self.tick += dt * 1e6 / self.us_per_qn * ppq;
            self.elapsed += dt;
            while let Some(&(t, ev)) = self.midi.as_ref().and_then(|m| m.events.get(self.idx)) {
                if t as f64 > self.tick {
                    break;
                }
                self.dispatch(ev);
                self.idx += 1;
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
        for b in &mut self.buses {
            b.l = [0.0; BLOCK];
            b.r = [0.0; BLOCK];
        }
        let (mut tl, mut tr) = ([0f32; BLOCK], [0f32; BLOCK]);
        for s in &mut self.slots {
            s.synth.render(&mut tl, &mut tr);
            let b = &mut self.buses[s.bus];
            for i in 0..BLOCK {
                b.l[i] += tl[i];
                b.r[i] += tr[i];
            }
        }
        let (mut ml, mut mr) = ([0f32; BLOCK], [0f32; BLOCK]);
        let mut bus_peak_max = Vec::with_capacity(self.buses.len());
        for (b, cfg) in self.buses.iter_mut().zip(&self.cfg.buses) {
            for (fx, slot) in b.fx.iter_mut().zip(&cfg.fx) {
                if slot.on {
                    fx.run(&slot.params, &mut b.l, &mut b.r);
                }
            }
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
        for (fx, slot) in self.master_fx.iter_mut().zip(&self.cfg.master) {
            if slot.on {
                fx.run(&slot.params, &mut ml, &mut mr);
            }
        }
        for i in 0..BLOCK {
            self.left[i] = ml[i] * self.volume;
            self.right[i] = mr[i] * self.volume;
        }
    }

    /// Fill an interleaved output buffer.
    pub fn fill(&mut self, out: &mut [f32], channels: usize) {
        for frame in out.chunks_mut(channels) {
            if self.pos == BLOCK {
                self.render_block();
            }
            let (l, r) = (self.left[self.pos], self.right[self.pos]);
            self.pos += 1;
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
        assert!(p.presets(1).iter().any(|x| x.0 == 128)); // drum kits are listed too
        let (l, r): (f32, f32) = buf.chunks(2).fold((0.0, 0.0), |a, x| (a.0 + x[0] * x[0], a.1 + x[1] * x[1]));
        assert!(l > 0.1 && r == 0.0, "left {l} right {r}");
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
        assert!((m.initial_bpm - 120.0).abs() < 1e-9);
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
