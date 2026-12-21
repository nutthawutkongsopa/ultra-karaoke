//! MIDI sequencer + SoundFont synth, driven from the audio callback.

use midly::{MetaMessage, MidiMessage, Smf, Timing, TrackEventKind};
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

pub struct Player {
    synth: Synthesizer,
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
    pub fn new(sf: &Arc<SoundFont>, sample_rate: u32) -> Result<Self, String> {
        let synth = Synthesizer::new(sf, &SynthesizerSettings::new(sample_rate as i32)).map_err(|e| e.to_string())?;
        Ok(Player {
            synth,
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
        })
    }

    pub fn load(&mut self, midi: Midi) {
        self.stop_at = None;
        self.midi = Some(midi);
        self.seek(0);
        self.playing = true;
    }

    pub fn stop(&mut self) {
        self.midi = None;
        self.playing = false;
        self.synth.reset();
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

    pub fn duration(&self) -> f64 {
        self.midi.as_ref().map_or(0.0, |m| m.duration)
    }

    /// Silence (or restore) the guide-melody channel.
    pub fn set_mute(&mut self, ch: Option<u8>) {
        if let Some(c) = ch.or(self.muted) {
            self.synth.note_off_all_channel(c as i32, false);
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

    /// Live note from the keyboard drum pads.
    pub fn note(&mut self, ch: u8, key: u8, on: bool) {
        if on {
            self.synth.note_on(ch as i32, key as i32, 100);
        } else {
            self.synth.note_off(ch as i32, key as i32);
        }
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
        self.synth.set_master_volume(v);
    }

    pub fn set_transpose(&mut self, t: i32) {
        self.transpose = t.clamp(-12, 12);
        self.synth.note_off_all(true); // held notes were started at the old pitch
    }

    /// Jump to `target`: replay every non-note event before it so programs/CCs/tempo match.
    pub fn seek(&mut self, target: u32) {
        self.synth.reset();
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
    }

    fn dispatch(&mut self, ev: Ev) {
        match ev {
            Ev::Tempo(us) => self.us_per_qn = us as f64,
            Ev::Msg { ch, cmd: 0x90, .. } if self.muted == Some(ch) => {}
            Ev::Msg { ch, cmd, d1, d2 } => {
                let d1 = if (cmd == 0x80 || cmd == 0x90) && ch != DRUMS {
                    (d1 as i32 + self.transpose).clamp(0, 127)
                } else {
                    d1 as i32
                };
                self.synth.process_midi_message(ch as i32, cmd as i32, d1, d2 as i32);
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
        self.synth.render(&mut self.left, &mut self.right);
        self.pos = 0;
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
            let mut p = Player::new(&sf, 44100).unwrap();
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
}
