//! NCN karaoke data (`.lyr` + `.cur` beside a `.mid`) and KAR lyrics, turned into timed lines.

/// One lyric line with a start tick per char plus one extra for the line end
/// (`u32::MAX` = never reached, e.g. trailing credits without cursor data).
#[derive(Debug, Clone, PartialEq)]
pub struct Line {
    pub text: String,
    pub ticks: Vec<u32>,
}

impl Line {
    pub fn start(&self) -> u32 {
        self.ticks.first().copied().unwrap_or(u32::MAX)
    }
}

/// Thai karaoke files are TIS-620; windows-874 is its superset.
pub fn thai(b: &[u8]) -> String {
    encoding_rs::WINDOWS_874.decode(b).0.into_owned()
}

pub fn kv(s: &str) -> Vec<(String, String)> {
    s.lines()
        .filter_map(|l| l.split_once('='))
        .map(|(k, v)| (k.trim().to_string(), v.trim().to_string()))
        .collect()
}

fn split_lines(s: &str) -> Vec<&str> {
    s.split("\r\n").flat_map(|l| l.split(['\n', '\r'])).collect()
}

/// `.lyr`: 4 header lines (title, artist, key, blank) then the lyrics.
pub struct Lyr {
    pub title: String,
    pub artist: String,
    pub key: String,
    pub lines: Vec<String>,
}

pub fn parse_lyr(b: &[u8]) -> Lyr {
    let text = thai(b);
    let mut it = split_lines(&text).into_iter().map(str::to_string);
    let mut next = || it.next().unwrap_or_default().trim().to_string();
    let (title, artist, key) = (next(), next(), next());
    next();
    let mut lines: Vec<String> = it.collect();
    while lines.last().is_some_and(|l| l.trim().is_empty()) {
        lines.pop();
    }
    Lyr { title, artist, key, lines }
}

/// `.cur`: u16 LE per lyric char (line breaks count as one char), in 1/24 beat.
pub fn parse_cur(b: &[u8], ppq: u32) -> Vec<u32> {
    b.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c) as u32 * ppq / 24).collect()
}

/// Pair each lyric char with its cursor tick (same indexing as HandyKaraoke's LyricsWidget).
pub fn time_lines(lines: &[String], cur: &[u32]) -> Vec<Line> {
    let mut o = 0;
    lines
        .iter()
        .map(|text| {
            let n = text.chars().count();
            let ticks = (0..=n).map(|j| cur.get(o + j).copied().unwrap_or(u32::MAX)).collect();
            o += n + 1;
            Line { text: text.clone(), ticks }
        })
        .collect()
}

/// KAR: lyric syllables are text (or lyric) meta events; `/` or `\` starts a new line,
/// `@` marks info. Chars inside a syllable are spread linearly up to the next syllable.
pub fn kar_lines(syllables: &[(u32, Vec<u8>)]) -> Vec<Line> {
    let syl: Vec<(u32, String)> = syllables
        .iter()
        .filter(|(_, t)| !t.starts_with(b"@"))
        .map(|(tick, t)| (*tick, thai(t)))
        .collect();
    let mut lines: Vec<Line> = Vec::new();
    let mut cur = Line { text: String::new(), ticks: Vec::new() };
    for (i, (t0, s)) in syl.iter().enumerate() {
        let t1 = syl.get(i + 1).map_or(t0 + 1, |n| n.0).max(*t0);
        let mut s = s.as_str();
        if let Some(rest) = s.strip_prefix(['/', '\\']) {
            if !cur.text.is_empty() {
                cur.ticks.push(*t0);
                lines.push(std::mem::replace(&mut cur, Line { text: String::new(), ticks: Vec::new() }));
            }
            s = rest;
        }
        let s = s.trim_end_matches(['\r', '\n']);
        let n = s.chars().count() as u32;
        for (k, c) in s.chars().enumerate() {
            cur.text.push(c);
            cur.ticks.push(t0 + (t1 - t0) * k as u32 / n.max(1));
        }
    }
    if !cur.text.is_empty() {
        let end = cur.ticks.last().copied().unwrap_or(0) + 1;
        cur.ticks.push(end);
        lines.push(cur);
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lyr_and_cursor() {
        let raw = encoding_rs::WINDOWS_874.encode("เพลง\r\nนักร้อง\r\nC\r\n\r\nกา ไก่\r\n\r\nขี้\r\n\r\n").0;
        let l = parse_lyr(&raw);
        assert_eq!((l.title.as_str(), l.artist.as_str(), l.key.as_str()), ("เพลง", "นักร้อง", "C"));
        assert_eq!(l.lines, ["กา ไก่", "", "ขี้"]);
        // 6 chars + nl, 0 + nl, 3 chars + nl
        let cur: Vec<u8> = (1..=10u16).flat_map(|v| (v * 24).to_le_bytes()).collect();
        let ticks = parse_cur(&cur, 96);
        assert_eq!(ticks[0], 96);
        let lines = time_lines(&l.lines, &ticks);
        assert_eq!(lines[0].ticks, [96, 192, 288, 384, 480, 576, 672]);
        assert_eq!(lines[1].ticks, [768]);
        assert_eq!(lines[2].ticks, [864, 960, u32::MAX, u32::MAX]);
    }

    #[test]
    fn kar() {
        let s = |t: u32, x: &str| (t, x.as_bytes().to_vec());
        let lines = kar_lines(&[s(0, "@Ttitle"), s(0, "\\Hel"), s(30, "lo"), s(60, "/wor"), s(90, "ld")]);
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].text, "Hello");
        assert_eq!(lines[0].ticks, [0, 10, 20, 30, 45, 60]);
        assert_eq!(lines[1].text, "world");
        assert_eq!(lines[1].start(), 60);
    }
}
