//! Timed words of a song, and the karaoke files made from them (`.lyr` + `.cur`, NCN style).

pub use crate::codes::valid_code;
use crate::ncn;
use midly::{MetaMessage, MidiMessage, Smf, Timing, TrackEventKind};
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind {
    Audio,
    Video,
    Midi,
}

impl Kind {
    pub fn of(path: &Path) -> Option<Kind> {
        let ext = path.extension()?.to_string_lossy().to_lowercase();
        if matches!(ext.as_str(), "mid" | "midi" | "kar" | "emk") {
            Some(Kind::Midi)
        } else if crate::media::AUDIO_EXTS.contains(&ext.as_str()) || ext == "wav" {
            Some(Kind::Audio)
        } else {
            crate::media::VIDEO_EXTS.contains(&ext.as_str()).then_some(Kind::Video)
        }
    }

    /// Where the player looks for this kind, under its root folder.
    fn folder(self) -> &'static str {
        match self {
            Kind::Audio => "Songs/AUDIO/MP3",
            Kind::Video => "Songs/VIDEO",
            Kind::Midi => "Songs/MIDI/NCN",
        }
    }
}

/// `<root>/Songs/…/<folder>/<first char of code>/<code>.<ext>`
pub fn target(root: &Path, kind: Kind, folder: &str, code: &str, ext: &str) -> PathBuf {
    let first: String = code.chars().take(1).collect();
    root.join(kind.folder()).join(folder).join(first).join(format!("{code}.{ext}"))
}

#[derive(Clone, Debug, PartialEq)]
pub struct Word {
    pub text: String,
    pub line: usize,
    /// Seconds; negative while not timed.
    pub start: f64,
    pub end: f64,
}

/// Lyric lines as shown (without `|`) and their words. Words are separated by `|` or spaces.
pub fn words_of(text: &str) -> (Vec<String>, Vec<Word>) {
    let mut lines = Vec::new();
    let mut words = Vec::new();
    for raw in text.trim_end().lines() {
        for w in raw.split(['|', ' ']).filter(|w| !w.is_empty()) {
            words.push(Word { text: w.to_string(), line: lines.len(), start: -1.0, end: -1.0 });
        }
        lines.push(raw.replace('|', "").trim_end().to_string());
    }
    (lines, words)
}

/// Aligned words of one line that nearly touch run into each other, as tapped ones do.
pub fn join_near(words: &mut [Word]) {
    for i in 1..words.len() {
        let (line, start) = (words[i].line, words[i].start);
        let p = &mut words[i - 1];
        if p.end > start || (p.line == line && start - p.end < 0.3) {
            p.end = start.max(p.start);
        }
    }
}

/// Keep the times of words that survived an edit of the text (longest common subsequence).
pub fn carry_times(old: &[Word], new: &mut [Word]) {
    let (n, m) = (old.len(), new.len());
    let mut best = vec![0u32; (n + 1) * (m + 1)];
    let at = |i: usize, j: usize| i * (m + 1) + j;
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            best[at(i, j)] = if old[i].text == new[j].text { best[at(i + 1, j + 1)] + 1 } else { best[at(i + 1, j)].max(best[at(i, j + 1)]) };
        }
    }
    let (mut i, mut j) = (0, 0);
    while i < n && j < m {
        if old[i].text == new[j].text {
            (new[j].start, new[j].end) = (old[i].start, old[i].end);
            (i, j) = (i + 1, j + 1);
        } else if best[at(i + 1, j)] >= best[at(i, j + 1)] {
            i += 1;
        } else {
            j += 1;
        }
    }
}

/// Move the words of a song to where they are after cuts left only `kept`. Those cut away are untimed again.
pub fn follow_cuts(words: &mut [Word], kept: &[crate::cut::Span]) {
    for w in words.iter_mut().filter(|w| w.start >= 0.0) {
        let (start, end) = (crate::cut::moved(kept, w.start), crate::cut::moved(kept, w.end));
        let gone = end - start < 0.02 && w.end - w.start >= 0.02;
        (w.start, w.end) = if gone { (-1.0, -1.0) } else { (start, end) };
    }
}

/// Move a word's start (tapping, dragging, nudging), keeping the order of its neighbours.
pub fn set_start(words: &mut [Word], i: usize, secs: f64) {
    let low = if i > 0 { words[i - 1].start.max(0.0) } else { 0.0 };
    let high = words.get(i + 1).map(|w| w.start).filter(|&s| s >= 0.0).unwrap_or(f64::MAX);
    let start = secs.clamp(low, high.max(low));
    words[i].end = words[i].end.max(start + 0.05).min(high.max(start));
    words[i].start = start;
    if i > 0 && words[i - 1].start >= 0.0 {
        let line = words[i].line;
        let p = &mut words[i - 1];
        // words of one line that nearly touch stay joined
        if p.end > start || (p.line == line && start - p.end < 0.3) {
            p.end = start;
        }
    }
}

/// Move a word's end, between its own start and the next word's.
pub fn set_end(words: &mut [Word], i: usize, secs: f64) {
    let start = words[i].start;
    let high = words.get(i + 1).map(|w| w.start).filter(|&s| s >= 0.0).unwrap_or(f64::MAX);
    words[i].end = secs.clamp((start + 0.05).min(high.max(start)), high.max(start));
}

/// Stretch each picked word's end to where the next word starts; words without both times are
/// skipped. Returns how many changed.
pub fn join_next(words: &mut [Word], picked: &[usize]) -> usize {
    let mut changed = 0;
    for &i in picked {
        let Some(next) = words.get(i + 1).map(|w| w.start).filter(|&s| s >= 0.0) else { continue };
        if let Some(w) = words.get_mut(i).filter(|w| w.start >= 0.0 && w.end != next) {
            w.end = next.max(w.start);
            changed += 1;
        }
    }
    changed
}

/// Tap mode: the word a tap at `now` records. Words already timed are left alone, so it is the first
/// untimed word of the gap that `now` falls in; `None` inside a recorded stretch.
pub fn next_tap(words: &[Word], now: f64) -> Option<usize> {
    (0..words.len()).find(|&i| {
        words[i].start < 0.0
            && (i == 0 || (words[i - 1].start >= 0.0 && words[i - 1].start < now))
            && words[i..].iter().find(|w| w.start >= 0.0).is_none_or(|w| now < w.start)
    })
}

/// Tap mode: word `i` starts now.
/// `held`: the word before was the last one tapped, so it lasted right up to this tap.
pub fn tap(words: &mut [Word], i: usize, now: f64, held: bool) {
    set_start(words, i, now);
    let next = words.get(i + 1).map(|w| w.start).filter(|&s| s >= 0.0).unwrap_or(f64::MAX);
    words[i].end = words[i].end.max(now + 0.4).min(next.max(words[i].start));
    if held && i > 0 {
        words[i - 1].end = words[i].start;
    }
}

/// Where to pretend a still-held word ends, so its color runs at singing speed while the next tap
/// is unknown: 0.18 s per letter up to nine tenths, then ever slower until the tap fills it.
pub fn held_end(word: &str, start: f64, now: f64) -> f64 {
    // combining marks take no time of their own
    let letters = word.chars().filter(|c| !matches!(c, '\u{e31}' | '\u{e34}'..='\u{e3a}' | '\u{e47}'..='\u{e4e}')).count();
    let guess = (0.18 * letters as f64).max(0.3);
    let t = now - start;
    if t <= 0.9 * guess {
        return start + guess;
    }
    start + t / (1.0 - 0.1 * (-(t - 0.9 * guess)).exp())
}

/// The file beside a `<root>/Song/**` song in `<root>/<folder>`, if it exists.
pub fn companion(song: &Path, folder: &str, exts: &[&str]) -> Option<PathBuf> {
    let parts: Vec<_> = song.components().collect();
    let i = parts.iter().rposition(|c| c.as_os_str().eq_ignore_ascii_case("song"))?;
    let mut dir: PathBuf = parts[..i].iter().collect();
    dir.push(folder);
    dir.extend(&parts[i + 1..parts.len() - 1]);
    let stem = song.file_stem()?.to_string_lossy();
    exts.iter().flat_map(|e| [e.to_string(), e.to_uppercase()]).map(|e| dir.join(format!("{stem}.{e}"))).find(|p| p.is_file())
}

/// Seconds of every char of every line plus its line end, in `.cur` order.
/// Chars inside a word are spread over it; spaces wait at the end of the previous word.
pub fn char_times(lines: &[String], words: &[Word]) -> Vec<Vec<f64>> {
    let mut next = 0;
    let mut now: f64 = 0.0;
    lines
        .iter()
        .enumerate()
        .map(|(li, line)| {
            let chars: Vec<char> = line.chars().collect();
            let mut times = Vec::with_capacity(chars.len() + 1);
            let mut i = 0;
            while let Some(w) = words.get(next).filter(|w| w.line == li) {
                let len = w.text.chars().count();
                while i < chars.len() && chars[i] == ' ' {
                    times.push(now);
                    i += 1;
                }
                let (start, end) = (w.start.max(now), w.end.max(w.start).max(now));
                for k in 0..len {
                    times.push(start + (end - start) * k as f64 / len as f64);
                }
                (now, i, next) = (end, i + len, next + 1);
            }
            times.resize(chars.len() + 1, now);
            times
        })
        .collect()
}

/// Tempo map and channel note onsets of a MIDI song.
pub struct Midi {
    pub ppq: u32,
    /// (tick, seconds, microseconds per quarter) at every tempo change.
    tempo: Vec<(u32, f64, f64)>,
    /// Note onset ticks per channel.
    pub notes: [Vec<u32>; 16],
}

impl Midi {
    pub fn parse(bytes: &[u8]) -> Result<Midi, String> {
        let smf = Smf::parse(bytes).map_err(|e| format!("MIDI: {e}"))?;
        let Timing::Metrical(ppq) = smf.header.timing else { return Err("MIDI: SMPTE timing not supported".into()) };
        let ppq = ppq.as_int() as u32;
        let mut changes = Vec::new();
        let mut notes: [Vec<u32>; 16] = Default::default();
        for track in &smf.tracks {
            let mut t = 0u32;
            for e in track {
                t += e.delta.as_int();
                match e.kind {
                    TrackEventKind::Meta(MetaMessage::Tempo(us)) => changes.push((t, us.as_int() as f64)),
                    TrackEventKind::Midi { channel, message: MidiMessage::NoteOn { vel, .. } } if vel > 0 => {
                        notes[channel.as_int() as usize].push(t)
                    }
                    _ => {}
                }
            }
        }
        changes.sort_by_key(|c| c.0);
        notes.iter_mut().for_each(|n| {
            n.sort_unstable();
            n.dedup();
        });
        let mut tempo = vec![(0, 0.0, 500_000.0)];
        for (tick, us) in changes {
            let &(t0, s0, us0) = tempo.last().expect("starts with one entry");
            tempo.push((tick, s0 + (tick - t0) as f64 * us0 / ppq as f64 / 1e6, us));
        }
        Ok(Midi { ppq, tempo, notes })
    }

    pub fn secs(&self, tick: u32) -> f64 {
        let &(t, s, us) = self.tempo.iter().rev().find(|c| c.0 <= tick).expect("tick 0 entry");
        s + (tick - t) as f64 * us / self.ppq as f64 / 1e6
    }

    pub fn tick(&self, secs: f64) -> u32 {
        let &(t, s, us) = self.tempo.iter().rev().find(|c| c.1 <= secs.max(0.0)).expect("second 0 entry");
        t + ((secs.max(0.0) - s) * 1e6 * self.ppq as f64 / us).round() as u32
    }

    /// First guess for a MIDI song: words take the melody notes in order, long words more of them.
    pub fn align_to_melody(&self, channel: usize, words: &mut [Word]) -> Result<(), String> {
        let notes = &self.notes[channel];
        if notes.is_empty() {
            return Err(format!("ช่อง {} ไม่มีโน้ต เลือกช่องทำนองใหม่", channel + 1));
        }
        // rough syllable count: Thai averages about three letters each, combining marks aside
        let weight = |w: &Word| {
            let n = w.text.chars().filter(|c| !matches!(c, '\u{e31}' | '\u{e34}'..='\u{e3a}' | '\u{e47}'..='\u{e4e}')).count();
            n.div_ceil(3).max(1)
        };
        let total: usize = words.iter().map(weight).sum();
        let mut done = 0;
        for w in words.iter_mut() {
            let first = (done * notes.len() / total).min(notes.len() - 1);
            done += weight(w);
            let after = (done * notes.len() / total).max(first + 1);
            w.start = self.secs(notes[first]);
            w.end = notes.get(after).map_or(w.start + 0.5, |&t| self.secs(t)).min(w.start + 3.0);
        }
        Ok(())
    }
}

/// `.cur` units per second for audio and video (NCN at a fixed 120 BPM).
const MEDIA_UNITS: f64 = 48.0;

fn cur_unit(midi: Option<&Midi>, secs: f64) -> u16 {
    let units = match midi {
        Some(m) => m.tick(secs) as f64 * 24.0 / m.ppq as f64,
        None => secs.max(0.0) * MEDIA_UNITS,
    };
    units.round().min(u16::MAX as f64) as u16
}

#[derive(Clone)]
pub struct Info {
    pub title: String,
    pub artist: String,
    pub key: String,
}

/// Contents of the `.lyr` (TIS-620) and `.cur` files.
pub fn encode(info: &Info, lines: &[String], words: &[Word], midi: Option<&Midi>) -> Result<(Vec<u8>, Vec<u8>), String> {
    if let Some(w) = words.iter().find(|w| w.start < 0.0) {
        return Err(format!("บรรทัด {} คำว่า \"{}\" ยังไม่มีจังหวะ", w.line + 1, w.text));
    }
    if words.is_empty() {
        return Err("ยังไม่มีเนื้อเพลง".into());
    }
    let mut text = format!("{}\r\n{}\r\n{}\r\n\r\n", info.title, info.artist, info.key);
    for l in lines {
        text.push_str(l);
        text.push_str("\r\n");
    }
    // one byte per char, or the cursor would drift
    let lyr: Vec<u8> = text
        .chars()
        .map(|c| {
            let mut buf = [0; 4];
            let (bytes, _, bad) = encoding_rs::WINDOWS_874.encode(c.encode_utf8(&mut buf));
            if bad { b'?' } else { bytes[0] }
        })
        .collect();
    let cur = char_times(lines, words).into_iter().flatten().flat_map(|s| cur_unit(midi, s).to_le_bytes()).collect();
    Ok((lyr, cur))
}

/// Read an existing `.lyr` + `.cur` back into lines and timed words; `split` marks word boundaries.
pub fn decode(lyr: &[u8], cur: &[u8], midi: Option<&Midi>, mut split: impl FnMut(&str) -> Result<String, String>) -> Result<(Info, String, Vec<Word>), String> {
    let l = ncn::parse_lyr(lyr);
    let ppq = midi.map_or(crate::media::PPQ, |m| m.ppq);
    let timed = ncn::time_lines(&l.lines, &ncn::parse_cur(cur, ppq));
    let secs = |tick: u32| match midi {
        Some(m) => m.secs(tick),
        None => tick as f64 / (crate::media::PPQ as f64 * 2.0),
    };
    let text = split(&l.lines.join("\n"))?;
    let (_, mut words) = words_of(&text);
    let mut at = (usize::MAX, 0); // (line, next char)
    for w in &mut words {
        if at.0 != w.line {
            at = (w.line, 0);
        }
        let Some(line) = timed.get(w.line) else { continue };
        let chars: Vec<char> = line.text.chars().collect();
        while chars.get(at.1) == Some(&' ') {
            at.1 += 1;
        }
        let end = at.1 + w.text.chars().count();
        if let (Some(&a), Some(&b)) = (line.ticks.get(at.1), line.ticks.get(end))
            && a != u32::MAX
        {
            w.start = secs(a);
            w.end = if b == u32::MAX { w.start + 0.5 } else { secs(b) };
        }
        at.1 = end;
    }
    // words without cursor data (trailing credits) sit where the one before them ended
    let mut last = 0.0;
    for w in &mut words {
        if w.start < 0.0 {
            (w.start, w.end) = (last, last);
        }
        last = w.end;
    }
    Ok((Info { title: l.title, artist: l.artist, key: l.key }, text, words))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn timed(text: &str, spans: &[(f64, f64)]) -> (Vec<String>, Vec<Word>) {
        let (lines, mut words) = words_of(text);
        for (w, &(a, b)) in words.iter_mut().zip(spans) {
            (w.start, w.end) = (a, b);
        }
        (lines, words)
    }

    #[test]
    fn words_and_char_times() {
        let (lines, words) = timed("กา|ไก่ ab\ncd", &[(1.0, 2.0), (2.0, 3.5), (4.0, 5.0), (6.0, 7.0)]);
        assert_eq!(lines, ["กาไก่ ab", "cd"]);
        assert_eq!(words.iter().map(|w| w.text.as_str()).collect::<Vec<_>>(), ["กา", "ไก่", "ab", "cd"]);
        let t = char_times(&lines, &words);
        assert_eq!(t[0], [1.0, 1.5, 2.0, 2.5, 3.0, 3.5, 4.0, 4.5, 5.0]);
        assert_eq!(t[1], [6.0, 6.5, 7.0]);
    }

    #[test]
    fn moving_a_word() {
        let (_, mut w) = timed("a b c", &[(1.0, 2.0), (2.0, 3.0), (3.0, 4.0)]);
        set_start(&mut w, 1, 1.5);
        assert_eq!((w[0].end, w[1].start, w[1].end), (1.5, 1.5, 3.0));
        set_start(&mut w, 1, 9.0); // cannot pass the next word
        assert_eq!((w[1].start, w[1].end, w[0].end), (3.0, 3.0, 1.5));
        set_start(&mut w, 0, -1.0);
        assert_eq!(w[0].start, 0.0);
        assert!(valid_code("00001") && valid_code("เพลง 1") && !valid_code("../x") && !valid_code("a|b") && !valid_code(""));
    }

    #[test]
    fn end_stays_between_its_start_and_the_next_word() {
        let (_, mut w) = timed("a b", &[(1.0, 2.0), (3.0, 4.0)]);
        set_end(&mut w, 0, 2.5);
        assert_eq!(w[0].end, 2.5);
        set_end(&mut w, 0, 9.0);
        assert_eq!(w[0].end, 3.0);
        set_end(&mut w, 0, 0.0);
        assert_eq!(w[0].end, 1.05);
        set_end(&mut w, 1, 9.0);
        assert_eq!(w[1].end, 9.0);
    }

    #[test]
    fn joining_picked_words_to_the_next() {
        let (_, mut w) = timed("a b c", &[(1.0, 1.5), (3.0, 3.5), (5.0, 5.5)]);
        assert_eq!(join_next(&mut w, &[0, 1, 2, 9]), 2);
        assert_eq!(w.iter().map(|w| w.end).collect::<Vec<_>>(), [3.0, 5.0, 5.5]);
        w[1].start = -1.0;
        w[0].end = 2.0;
        assert_eq!(join_next(&mut w, &[0, 1]), 0);
    }

    #[test]
    fn tapping_fills_gaps_only() {
        let w = |start: f64| Word { text: "a".into(), line: 0, start, end: if start < 0.0 { -1.0 } else { start + 0.5 } };
        // two gaps: word 1, and words 3..5
        let mut words = vec![w(1.0), w(-1.0), w(5.0), w(-1.0), w(-1.0)];
        assert_eq!(next_tap(&words, 0.5), None); // before the first recorded word
        assert_eq!(next_tap(&words, 3.0), Some(1));
        assert_eq!(next_tap(&words, 5.2), Some(3));
        tap(&mut words, 3, 7.0, false);
        assert_eq!(next_tap(&words, 6.0), None); // behind what was just recorded
        assert_eq!(next_tap(&words, 8.0), Some(4));
        tap(&mut words, 4, 8.0, true);
        assert_eq!((words[3].end, words[2].start), (8.0, 5.0));
        assert_eq!(next_tap(&[w(-1.0)], 0.0), Some(0));
    }

    #[test]
    fn held_word_color() {
        let filled = |t: f64| t / (held_end("กขคงจ", 10.0, 10.0 + t) - 10.0);
        assert!((filled(0.45) - 0.5).abs() < 1e-9); // half way through a 0.9 s guess
        let steps: Vec<f64> = (1..100).map(|i| filled(i as f64 * 0.1)).collect();
        assert!(steps.windows(2).all(|p| p[0] <= p[1]) && *steps.last().unwrap() < 1.0);
    }

    #[test]
    fn files_roundtrip() {
        let (lines, words) = timed("กา|ไก่ ab\ncd", &[(1.0, 2.0), (2.0, 3.5), (4.0, 5.0), (6.0, 7.0)]);
        let info = Info { title: "เพลง".into(), artist: "x".into(), key: "C".into() };
        let (lyr, cur) = encode(&info, &lines, &words, None).unwrap();
        let (got, text, back) = decode(&lyr, &cur, None, |_| Ok("กา|ไก่ ab\ncd".into())).unwrap();
        assert_eq!((got.title.as_str(), text.as_str()), ("เพลง", "กา|ไก่ ab\ncd"));
        assert_eq!(back, words);
        // a cursor file that stops early still loads fully timed
        let (_, _, short) = decode(&lyr, &cur[..10], None, |t| Ok(t.into())).unwrap();
        assert!(short.iter().all(|w| w.start >= 0.0));
        let (_, untimed) = words_of("a");
        assert!(encode(&info, &["a".into()], &untimed, None).is_err());
    }

    #[test]
    fn edits_keep_times() {
        let (_, old) = timed("a b c", &[(1.0, 2.0), (2.0, 3.0), (3.0, 4.0)]);
        let (_, mut new) = words_of("a x c");
        carry_times(&old, &mut new);
        assert_eq!(new.iter().map(|w| w.start).collect::<Vec<_>>(), [1.0, -1.0, 3.0]);
    }

    #[test]
    fn midi_tempo_and_melody() {
        // ppq 96; 120 BPM, then 60 BPM from tick 192; notes on channel 1 at 0, 96, 192, 288
        let mut t: Vec<u8> = vec![0, 0x90, 60, 100, 96, 0x90, 62, 100, 96, 0xFF, 0x51, 3, 0x0F, 0x42, 0x40, 0, 0x90, 64, 100, 96, 0x90, 65, 100, 0, 0xFF, 0x2F, 0];
        let mut smf = b"MThd\0\0\0\x06\0\0\0\x01\0\x60MTrk".to_vec();
        smf.extend((t.len() as u32).to_be_bytes());
        smf.append(&mut t);
        let m = Midi::parse(&smf).unwrap();
        assert_eq!((m.secs(96), m.secs(288)), (0.5, 2.0));
        assert_eq!((m.tick(0.5), m.tick(2.0)), (96, 288));
        let (_, mut words) = words_of("กา มา");
        m.align_to_melody(0, &mut words).unwrap();
        assert_eq!((words[0].start, words[1].start), (0.0, 1.0));
        assert!(m.align_to_melody(5, &mut words).is_err());
    }

    #[test]
    fn words_follow_cuts() {
        let word = |start, end| Word { text: "ก".into(), line: 0, start, end };
        let mut w = [word(5.0, 6.0), word(9.5, 10.5), word(12.0, 12.0), word(-1.0, -1.0), word(21.0, 22.0)];
        follow_cuts(&mut w, &[(2.0, 10.0), (20.0, 30.0)]);
        assert_eq!(w.map(|w| (w.start, w.end)), [(3.0, 4.0), (7.5, 8.0), (8.0, 8.0), (-1.0, -1.0), (9.0, 10.0)]);
        let mut w = [word(12.0, 13.0)];
        follow_cuts(&mut w, &[(2.0, 10.0), (20.0, 30.0)]);
        assert_eq!(w[0].start, -1.0);
    }
}
