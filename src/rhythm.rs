//! Drum loops (สามช่า, กลองยาว, …) that replace the songs' own drums in a medley.

use crate::player::Midi;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

/// Ticks per quarter note of a loop.
pub const PPQ: u32 = 480;
/// Patterns are compared on a grid of 16th notes.
pub const CELL: u32 = PPQ / 4;
/// Loops are in 4/4; songs in another meter keep their own drums.
pub const BAR: u32 = PPQ * 4;
pub const CELLS: u32 = BAR / CELL;
pub const MAX_BARS: u32 = 4;
/// Fills (ท่อนส่ง) per rhythm, one bar each, on Ctrl+1 to Ctrl+4.
pub const FILLS: usize = 4;

/// (tick, GM drum note, velocity)
pub type Hit = (u32, u8, u8);
type Cells = HashSet<(u32, u8)>;

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct Rhythm {
    pub name: String,
    /// Loop length. Hits past it are kept, so shortening a loop loses nothing.
    pub bars: u32,
    /// Tempo it was made at: used when it plays alone, songs set their own.
    pub bpm: f64,
    /// Drum kit (program on channel 10) and channel volume.
    pub kit: u8,
    pub vol: u8,
    pub hits: Vec<Hit>,
    /// Always `FILLS` long once loaded; missing in files written before fills existed.
    #[serde(default)]
    pub fills: Vec<Vec<Hit>>,
}

/// Grid cell nearest to a tick.
pub fn cell(tick: u32) -> u32 {
    (tick + CELL / 2) / CELL
}

impl Rhythm {
    #[cfg(test)]
    pub fn of(name: &str, hits: Vec<Hit>) -> Self {
        Rhythm { name: name.into(), bars: 1, bpm: 120.0, kit: 0, vol: 100, hits, fills: vec![Vec::new(); FILLS] }
    }

    pub fn len(&self) -> u32 {
        self.bars * BAR
    }

    fn sanitize(mut self) -> Self {
        self.bars = self.bars.clamp(1, MAX_BARS);
        self.bpm = if self.bpm.is_finite() { self.bpm.clamp(40.0, 240.0) } else { 120.0 };
        (self.kit, self.vol) = (self.kit.min(127), self.vol.min(127));
        self.hits.retain(|h| h.0 < MAX_BARS * BAR && h.1 < 128 && (1..128).contains(&h.2));
        self.fills.resize(FILLS, Vec::new());
        for f in &mut self.fills {
            f.retain(|h| h.0 < BAR && h.1 < 128 && (1..128).contains(&h.2));
        }
        self
    }

    /// Hits of a part (0 = the main loop, 1.. = fills) and its length in ticks.
    fn part(&self, part: usize) -> (&Vec<Hit>, u32) {
        if part == 0 { (&self.hits, self.len()) } else { (&self.fills[part - 1], BAR) }
    }

    #[cfg(test)]
    fn cells(&self, part: usize) -> u32 {
        self.part(part).1 / CELL
    }

    /// Copy the drums of `bars` bars of a song, from bar `start` (0-based), with the song's own fills.
    pub fn from_song(midi: &Midi, name: String, start: u32, bars: u32) -> Self {
        let bars = bars.clamp(1, MAX_BARS);
        let (from, bar) = (start * midi.bar_ticks(), midi.ppq * 4);
        let (kit, vol) = midi.drum_setup(from);
        let early = midi.ppq / 8; // a hit played just before the bar line belongs to the bar after it
        let hits = midi
            .drum_hits()
            .into_iter()
            .filter(|h| (from..from + bars * bar).contains(&(h.0 + early)))
            .map(|(t, n, v)| (to_ppq((t + bars * bar - from) % (bars * bar), midi.ppq), n, v))
            .collect();
        let mut fills = style_fills(midi);
        if fills.is_empty() {
            fills = pick_fills(song_fills(midi, start, bars).into_iter().map(|f| (1, f)).collect());
        }
        Rhythm { name, bars, bpm: midi.bpm_at(from), kit, vol, hits, fills }.sanitize()
    }

    /// One bar of a song as a fill.
    pub fn fill_from_song(midi: &Midi, start: u32) -> Vec<Hit> {
        let (from, early) = (start * midi.bar_ticks(), midi.ppq / 8);
        let hits = midi.drum_hits().into_iter().filter(|h| (from..from + midi.ppq * 4).contains(&(h.0 + early)));
        hits.map(|(t, n, v)| (to_ppq(t.saturating_sub(from), midi.ppq), n, v)).collect()
    }

    /// Bars to make a loop from, (start, count): a style file's `Main A`, or a song's main groove.
    pub fn main_part(midi: &Midi) -> (u32, u32) {
        let bar = midi.bar_ticks().max(1);
        let Some(i) = midi.markers.iter().position(|m| m.1.eq_ignore_ascii_case("Main A")) else {
            return (Self::main_bar(midi, 2), 2);
        };
        let from = midi.markers[i].0;
        let end = midi.markers.get(i + 1).map_or(midi.end_tick, |m| m.0);
        if !midi.drum_hits().iter().any(|h| (from..end.min(from + bar * MAX_BARS)).contains(&h.0)) {
            return (Self::main_bar(midi, 2), 2);
        }
        (from / bar, ((end - from) / bar).clamp(1, MAX_BARS))
    }

    /// Where the song's main groove is: the first bar of its most repeated `bars`-bar drum pattern.
    pub fn main_bar(midi: &Midi, bars: u32) -> u32 {
        let bar = midi.bar_ticks().max(1);
        let cell = (midi.ppq / 4).max(1);
        let mut by_bar: HashMap<u32, Vec<(u32, u8)>> = HashMap::new();
        for (t, n, _) in midi.drum_hits() {
            let t = t + cell / 2; // a hit just before the bar line belongs to the next bar
            by_bar.entry(t / bar).or_default().push((t % bar / cell, n));
        }
        let last = by_bar.keys().max().copied().unwrap_or(0);
        let mut seen: HashMap<Vec<Vec<(u32, u8)>>, (u32, u32)> = HashMap::new();
        for b in 0..=last {
            let mut pat = Vec::new();
            for i in b..b + bars {
                let mut v = by_bar.get(&i).cloned().unwrap_or_default();
                v.sort_unstable();
                v.dedup();
                pat.push(v);
            }
            if pat.iter().all(|v| v.len() >= 4) {
                seen.entry(pat).or_insert((0, b)).0 += 1;
            }
        }
        seen.values().max_by_key(|(n, b)| (*n, std::cmp::Reverse(*b))).map_or(0, |x| x.1)
    }

    /// Drum notes in use, highest first.
    #[cfg(test)]
    fn notes(&self, part: usize) -> Vec<u8> {
        let mut v: Vec<u8> = self.part(part).0.iter().map(|h| h.1).collect::<HashSet<_>>().into_iter().collect();
        v.sort_unstable_by(|a, b| b.cmp(a));
        v
    }

    /// Loudest hit of `note` in a grid cell.
    #[cfg(test)]
    fn at(&self, part: usize, note: u8, c: u32) -> Option<u8> {
        let (hits, len) = self.part(part);
        hits.iter().filter(|h| h.1 == note && cell(h.0) % (len / CELL) == c && h.0 < len).map(|h| h.2).max()
    }

    /// To listen to a fill: one bar of the main loop, then the fill.
    pub fn with_fill(&self, i: usize) -> Self {
        let main = self.hits.iter().filter(|h| h.0 < BAR).copied();
        let hits = main.chain(self.fills[i].iter().map(|h| (h.0 + BAR, h.1, h.2))).collect();
        Rhythm { bars: 2, hits, fills: vec![Vec::new(); FILLS], ..self.clone() }
    }

    /// One pass of a part, with note-offs (velocity 0) a cell after each hit. In the loop they
    /// wrap around; a fill's may fall just past its end.
    pub fn events(&self, part: usize) -> Vec<Hit> {
        let (hits, len) = self.part(part);
        let off = |t: u32| if part == 0 { (t + CELL) % len } else { t + CELL };
        let hits = hits.iter().filter(|h| h.0 < len);
        let mut v: Vec<_> = hits.flat_map(|&(t, n, vel)| [(t, n, vel), (off(t), n, 0)]).collect();
        v.sort_unstable_by_key(|e| (e.0, e.2)); // offs before ons
        v
    }
}

/// The fills a style file marks (`Fill In AA`, `Fill In BB`, …), in its order.
fn style_fills(midi: &Midi) -> Vec<Vec<Hit>> {
    let marked = midi.markers.iter().filter(|m| m.1.to_lowercase().starts_with("fill"));
    let fills = marked.map(|m| Rhythm::fill_from_song(midi, m.0 / midi.bar_ticks().max(1)));
    fills.filter(|f| !f.is_empty()).take(FILLS).collect()
}

fn to_ppq(t: u32, ppq: u32) -> u32 {
    (u64::from(t) * u64::from(PPQ) / u64::from(ppq)) as u32
}

fn cells_of(hits: &[Hit]) -> Cells {
    hits.iter().map(|h| (cell(h.0) % CELLS, h.1)).collect()
}

/// Shared share of two patterns, 0 to 1.
fn alike(a: &Cells, b: &Cells) -> f64 {
    a.intersection(b).count() as f64 / a.union(b).count().max(1) as f64
}

/// Bars that break out of the groove at `start` with snares, toms or hand drums and then return to it.
fn song_fills(midi: &Midi, start: u32, bars: u32) -> Vec<Vec<Hit>> {
    let bar = |b: u32| Rhythm::fill_from_song(midi, b);
    let groove: Vec<Cells> = (start..start + bars).map(|b| cells_of(&bar(b))).collect();
    let all: Vec<Vec<Hit>> = (0..=midi.end_tick / midi.bar_ticks().max(1)).map(bar).collect();
    let sets: Vec<Cells> = all.iter().map(|h| cells_of(h)).collect();
    let near = |i: usize| groove.iter().map(|g| alike(g, &sets[i])).fold(0.0, f64::max);
    let drums = |i: usize| {
        let new = sets[i].iter().filter(|c| matches!(c.1, 38 | 40 | 41 | 43 | 45 | 47 | 48 | 50 | 60..=66) && !groove.iter().any(|g| g.contains(c)));
        new.count()
    };
    (1..sets.len().saturating_sub(1)).filter(|&i| near(i - 1) >= 0.8 && near(i + 1) >= 0.6 && near(i) < 0.8 && drums(i) >= 4).map(|i| all[i].clone()).collect()
}

/// The most used fills that differ from each other, lightest first. Candidates come with a weight.
fn pick_fills(found: Vec<(usize, Vec<Hit>)>) -> Vec<Vec<Hit>> {
    let mut kinds: Vec<(usize, Cells, Vec<Hit>)> = Vec::new();
    for (n, hits) in found {
        let c = cells_of(&hits);
        match kinds.iter_mut().find(|k| k.1 == c) {
            Some(k) => k.0 += n,
            None => kinds.push((n, c, hits)),
        }
    }
    kinds.sort_by_key(|k| std::cmp::Reverse(k.0)); // stable: the song's order within a count
    let mut out: Vec<(Cells, Vec<Hit>)> = Vec::new();
    for (_, c, hits) in kinds {
        if out.len() < FILLS && out.iter().all(|o| alike(&o.0, &c) < 0.65) {
            out.push((c, hits));
        }
    }
    out.sort_by_key(|o| o.0.len());
    out.into_iter().map(|o| o.1).collect()
}

/// The built-in loops, taken from real songs and style files.
pub fn builtin() -> Vec<Rhythm> {
    serde_json::from_str(include_str!("../assets/rhythms.json")).expect("assets/rhythms.json")
}

pub fn parse(json: &str) -> Result<Vec<Rhythm>, String> {
    let v: Vec<Rhythm> = serde_json::from_str(json).map_err(|e| e.to_string())?;
    let add_fills = |mut r: Rhythm| {
        // saved before fills existed: a standard rhythm gets the standard fills
        if r.fills.is_empty() && let Some(b) = builtin().into_iter().find(|b| b.name == r.name) {
            r.fills = b.fills;
        }
        r.sanitize()
    };
    Ok(v.into_iter().map(add_fills).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loop_events() {
        let last = 15 * CELL;
        let mut r = Rhythm::of("x", vec![(last, 36, 90), (BAR, 38, 90)]);
        r.fills[0] = vec![(last, 47, 100)];
        assert_eq!(r.events(0), [(0, 36, 0), (last, 36, 90)]); // wraps; hits past the loop are silent
        assert_eq!(r.events(1), [(last, 47, 100), (BAR, 47, 0)]); // a fill's last note-off doesn't
        assert_eq!(r.with_fill(0).hits, [(last, 36, 90), (BAR + last, 47, 100)]);
    }

    #[test]
    fn builtins_are_usable() {
        let v = builtin();
        assert!(v.iter().any(|r| r.name == "สามช่า") && v.iter().any(|r| r.name == "ลำซิ่ง 1") && v.iter().any(|r| r.name == "กลองยาว"));
        for r in &v {
            assert_eq!(*r, r.clone().sanitize());
            assert!(r.events(0).len() >= 16, "{}", r.name);
        }
        assert!(v.iter().all(|r| r.fills.iter().all(|f| f.len() >= 4)), "a standard rhythm lacks fills");
        // a list saved before fills existed
        let mut old = serde_json::to_value(&v).unwrap();
        old[0].as_object_mut().unwrap().remove("fills");
        assert_eq!(parse(&old.to_string()).unwrap(), v);
        assert!(parse("[{}]").is_err());
        assert_eq!(parse(&serde_json::to_string(&v).unwrap()).unwrap(), v);
    }

    #[test]
    fn style_file() {
        // ppq 96: bar 1 = Main A (2 bars), bar 3 = Fill In AA, bar 4 = Fillin BB, bar 5 = Ending A
        let mut trk: Vec<u8> = Vec::new();
        let marks = ["SInt", "Main A", "", "Fill In AA", "Fillin BB", "Ending A"];
        for (b, m) in marks.iter().enumerate() {
            if !m.is_empty() {
                trk.extend([0, 0xFF, 6, m.len() as u8]);
                trk.extend(m.as_bytes());
            }
            trk.extend([0, 0x99, 40 + b as u8, 100, 0x83, 0x00, 0x89, 40 + b as u8, 0]); // one hit a bar
        }
        trk.extend([0, 0xFF, 0x2F, 0]);
        let mut f = b"MThd\0\0\0\x06\0\0\0\x01\0\x60MTrk".to_vec();
        f.extend((trk.len() as u32).to_be_bytes());
        f.extend(trk);
        let midi = crate::player::parse_midi(&f).unwrap();
        let (start, bars) = Rhythm::main_part(&midi);
        assert_eq!((start, bars), (1, 2));
        let r = Rhythm::from_song(&midi, "x".into(), start, bars);
        assert_eq!(r.hits, [(0, 41, 100), (BAR, 42, 100)]);
        assert_eq!(r.fills, [vec![(0, 43, 100)], vec![(0, 44, 100)], vec![], vec![]]);
        // real files by hand: UK_STYLES=folder cargo test --release style_file -- --nocapture
        for p in std::env::var("UK_STYLES").iter().flat_map(|d| std::fs::read_dir(d).unwrap()) {
            let p = p.unwrap().path();
            let m = crate::player::parse_midi(&std::fs::read(&p).unwrap()).unwrap();
            let (s, b) = Rhythm::main_part(&m);
            let r = Rhythm::from_song(&m, "x".into(), s, b);
            println!("{} bar {} x{b} bpm {:.0} kit {} vol {} main {} fills {:?}", p.display(), s + 1, r.bpm, r.kit, r.vol, r.hits.len(), r.fills.iter().map(Vec::len).collect::<Vec<_>>());
        }
    }

    /// Rebuild `assets/rhythms.json` by hand: `UK_RHYTHMS=list.tsv cargo test --release extract -- --ignored --nocapture`,
    /// each line `rhythm<TAB>path of a song labelled with it`. Each rhythm is the main groove of the
    /// song most like the others with that label. A style file is taken as it is marked.
    #[test]
    #[ignore]
    fn extract() {
        let list = std::fs::read_to_string(std::env::var("UK_RHYTHMS").unwrap()).unwrap();
        let mut styles: Vec<(String, Vec<(Rhythm, Cells, String, Vec<Vec<Hit>>)>)> = Vec::new();
        let mut styled = Vec::new();
        for l in list.lines() {
            let (style, path) = l.split_once('\t').unwrap();
            let kind = if path.to_lowercase().ends_with("emk") { "EMK" } else { "KAR" };
            let song = crate::library::Song { kind: kind.into(), path: path.into(), ..Default::default() };
            let Ok(l) = crate::library::load(&song) else { continue };
            if l.midi.bar_ticks() != l.midi.ppq * 4 {
                continue;
            }
            if l.midi.markers.iter().any(|m| m.1 == "Main A") {
                let (start, bars) = Rhythm::main_part(&l.midi);
                styled.push(Rhythm::from_song(&l.midi, style.into(), start, bars));
                continue;
            }
            let start = Rhythm::main_bar(&l.midi, 2);
            let mut r = Rhythm::from_song(&l.midi, style.into(), start, 2);
            let fills = song_fills(&l.midi, start, 2);
            r.hits.sort_unstable();
            let cells: HashSet<_> = r.hits.iter().map(|h| (cell(h.0), h.1)).collect();
            // กลองยาว is played on hand drums and toms; double-time files don't fit a medley's tempo
            let hand = cells.iter().filter(|c| matches!(c.1, 41 | 43 | 45 | 47 | 48 | 50 | 60..=66)).count();
            if cells.len() < 12 || r.bpm > 165.0 || style == "กลองยาว" && hand < 8 {
                continue;
            }
            match styles.iter_mut().find(|s| s.0 == style) {
                Some(s) => s.1.push((r, cells, path.into(), fills)),
                None => styles.push((style.into(), vec![(r, cells, path.into(), fills)])),
            }
        }
        let mut out = Vec::new();
        for (style, v) in styles {
            let score = |i: usize| (0..v.len()).filter(|&j| j != i && v[j].1 != v[i].1).map(|j| alike(&v[i].1, &v[j].1)).sum::<f64>() / v.len() as f64;
            let best = (0..v.len()).max_by(|&a, &b| score(a).total_cmp(&score(b))).unwrap();
            let mut r = v[best].0.clone();
            // fills of the songs with a similar groove, each song voting once per fill
            // looking further out when the closest songs don't have enough
            for near in [0.5, 0.35, 0.2, 0.0] {
                let mut found = Vec::new();
                for x in v.iter().filter(|x| alike(&x.1, &v[best].1) >= near) {
                    let mut seen: Vec<Cells> = Vec::new();
                    for f in &x.3 {
                        if !seen.contains(&cells_of(f)) {
                            seen.push(cells_of(f));
                            let level = f64::from(x.0.vol) / f64::from(r.vol); // as loud as in its own song
                            found.push((1, f.iter().map(|h| (h.0, h.1, (f64::from(h.2) * level).clamp(1.0, 127.0) as u8)).collect()));
                        }
                    }
                }
                println!("{} fills found at {near}", found.len());
                r.fills = pick_fills(found);
                if r.fills.len() == FILLS {
                    break;
                }
            }
            println!("{style}: {} songs, {:.2} {} bpm {:.0} kit {} vol {}", v.len(), score(best), v[best].2, r.bpm, r.kit, r.vol);
            for (part, n) in (0..=r.fills.len()).flat_map(|p| r.notes(p).into_iter().map(move |n| (p, n))) {
                let row: String = (0..r.cells(part)).map(|c| if c % 16 == 0 { "|" } else { "" }.to_string() + r.at(part, n, c).map_or(".", |x| if x > 90 { "X" } else { "x" })).collect();
                println!("  {part} {n:>3} {:<20} {row}", crate::gm::drum_note_name(n));
            }
            out.push(r);
        }
        out.extend(styled);
        std::fs::write("assets/rhythms.json", serde_json::to_string(&out).unwrap().replace("{\"name\"", "\n{\"name\"") + "\n").unwrap();
    }
}
