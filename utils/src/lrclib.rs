//! Lyrics from LRCLIB (lrclib.net): free, no key, sent in by its users.

use serde::Deserialize;

const URL: &str = "https://lrclib.net/api/search";

#[derive(Deserialize, Clone, Debug, PartialEq)]
pub struct Found {
    #[serde(rename = "trackName")]
    pub title: String,
    #[serde(rename = "artistName")]
    pub artist: String,
    #[serde(default)]
    pub duration: Option<f64>,
    #[serde(rename = "plainLyrics", default)]
    lyrics: Option<String>,
    /// With the second every line starts, `[mm:ss.xx] text`, if somebody timed them.
    #[serde(rename = "syncedLyrics", default)]
    pub synced: Option<String>,
    /// The lyrics as lines on screen, none of them empty.
    #[serde(skip)]
    pub text: String,
}

/// Songs with lyrics for `query`, best first: by `artist`, then as long as the file (`secs`, 0 if unknown).
pub fn search(query: &str, artist: &str, secs: f64) -> Result<Vec<Found>, String> {
    let body = ureq::get(URL)
        .query("q", query)
        .config()
        .timeout_global(Some(std::time::Duration::from_secs(20)))
        .build()
        .call()
        .and_then(|mut r| r.body_mut().read_to_string())
        .map_err(|e| format!("ค้นเนื้อร้องไม่สำเร็จ: {e}"))?;
    read(&body, artist, secs)
}

fn read(json: &str, artist: &str, secs: f64) -> Result<Vec<Found>, String> {
    let mut all: Vec<Found> = serde_json::from_str(json).map_err(|e| format!("LRCLIB ตอบกลับมาอ่านไม่ได้: {e}"))?;
    for f in &mut all {
        // ำ is often there as two characters, which the player's files cannot hold
        let lines = f.lyrics.take().unwrap_or_default().replace("\u{e4d}า", "ำ");
        f.synced = f.synced.take().map(|s| s.replace("\u{e4d}า", "ำ"));
        f.text = lines.lines().map(str::trim).filter(|l| !l.is_empty()).collect::<Vec<_>>().join("\n");
    }
    all.retain(|f| !f.text.is_empty());
    let plain = |s: &str| s.to_lowercase().split_whitespace().collect::<String>();
    let artist = plain(artist);
    let other = |f: &Found| {
        let a = plain(&f.artist);
        artist.is_empty() || !(a.contains(&artist) || !a.is_empty() && artist.contains(&a))
    };
    let off = |f: &Found| if secs > 0.0 { f.duration.map_or(f64::MAX, |d| (d - secs).abs()) } else { 0.0 };
    all.sort_by(|a, b| other(a).cmp(&other(b)).then(off(a).total_cmp(&off(b))));
    // the same words are often there many times, for every album they were on
    let mut seen = std::collections::HashSet::new();
    all.retain(|f| seen.insert(plain(&f.text)));
    Ok(all)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn best_first_without_repeats() {
        let json = r#"[
            {"trackName":"A","artistName":"Someone","duration":200.0,"plainLyrics":"other song"},
            {"trackName":"A","artistName":"THE TOYS","duration":160.0,"plainLyrics":"one  two\n\n three \n"},
            {"trackName":"A","artistName":"The Toys","duration":201.0,"plainLyrics":"one two\nthree four"},
            {"trackName":"A","artistName":"The Toys","duration":300.0,"plainLyrics":"one two\nthree"},
            {"trackName":"A","artistName":"The Toys","duration":null,"plainLyrics":null,"instrumental":true}]"#;
        let found = read(json, "The  Toys", 200.0).unwrap();
        assert_eq!(found.iter().map(|f| f.text.as_str()).collect::<Vec<_>>(), ["one two\nthree four", "one  two\nthree", "other song"]);
        assert_eq!(read(json, "", 0.0).unwrap().len(), 3);
        assert!(read("<html>", "", 0.0).is_err());
    }

    #[test]
    #[ignore = "uses the network"]
    fn finds_a_thai_song() {
        let found = search("ก่อนฤดูฝน The TOYS", "The TOYS", 223.0).unwrap();
        assert!(found[0].artist.eq_ignore_ascii_case("the toys") && found[0].text.lines().count() > 10);
    }
}
