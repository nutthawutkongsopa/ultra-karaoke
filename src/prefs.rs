//! User preferences, persisted in the library's `settings` table.

use crate::library::{get_setting, set_setting};
use crate::lyrics::Style;
use crate::engine::EngineCfg;
use crate::player::Locks;
use crate::rhythm::{self, Rhythm};
use rusqlite::Connection;
use std::collections::BTreeMap;

/// A YouTube channel whose karaoke videos count as official.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Channel {
    pub id: String,
    pub name: String,
}

/// Thai Music Copyright, whose videos a search of all YouTube often leaves out.
pub const TMC: &str = "UCtsBu3xKUht4PVQFDHgQ5Sg";

/// Labels, broadcasters and licensed karaoke publishers whose videos often don't say "official",
/// or which have no verified mark (as of 2026-12).
pub fn default_channels() -> Vec<Channel> {
    [
        ("UCHmKRqvKPYVx23RJ8uF6AtA", "GMM Karaoke"),
        ("UCwZaloMTV487ucydmX53lfw", "RS KARAOKE"),
        ("UC8GkZ5dlOrw-yN_nkOAIzPA", "RSMUSIC-X"),
        ("UCjqZeIIXmNj3WS7auJjJFpg", "Kamikaze"),
        ("UC1I-0K9-1HlGoGcUS8iMFNw", "Muzik Move Karaoke"),
        ("UCwgNL4LqRPeDlrNVNClIfmA", "SMALLROOM Karaoke"),
        ("UCL8S9ONDLDRqz7s0wljA5Ug", "Sure Karaoke"),
        ("UCaUDsh66l8LOXZiEKiLTlJQ", "Sure Entertainment"),
        ("UCnm6ohF4dI3h9GiIUTtKxfg", "Rose Media & Entertainment"),
        ("UC0yQ9AFdAp-18aEJWtXFY0Q", "PiXXiE"),
        ("UC8f7MkX4MFOOJ2SerXLInCA", "one31"),
        ("UCKRp5dNEBko_xLYf_kHuZcw", "Ch3Thailand Music"),
        ("UCwTRjvjVge51X-ILJ4i22ew", "Sing King"),
        ("UCbqcG1rdt9LMwOJN4PyGTKg", "KaraFun Karaoke"),
        ("UCrk8mp-ugqtAbjif6JARjlw", "Zoom Karaoke Official"),
        (TMC, "TMC บริษัท ลิขสิทธิ์เพลงไทย จำกัด"),
    ]
    .map(|(id, name)| Channel { id: id.into(), name: name.into() })
    .into()
}

#[derive(Clone, PartialEq)]
pub struct Prefs {
    pub english: bool,
    /// Seconds before the search/playlist overlays hide themselves.
    pub overlay_secs: f64,
    pub auto_next: bool,
    pub on_top: bool,
    /// Background image file, or a folder for a slideshow ("" = gradient).
    pub bg_path: String,
    pub bg_secs: f64,
    pub medley_bpm: f64,
    /// MIDI songs play `rhythms[rhythm]` instead of the songs' own drums.
    pub rhythm_on: bool,
    pub rhythm: usize,
    /// Never empty.
    pub rhythms: Vec<Rhythm>,
    /// Android: size of the menus and windows, 0.6-1. At 1 they just fit a phone's screen.
    pub ui_scale: f32,
    /// Multiplier on the automatic lyric size.
    pub lyric_scale: f32,
    /// Lyric lines on stage: 1 or 2.
    pub lyric_lines: u8,
    /// Lyric alignment: 0 alternate left/right (2 lines), 1 left, 2 center, 3 right.
    pub lyric_align: u8,
    pub style: Style,
    pub locks: Locks,
    pub show_vu: bool,
    /// Seek bar and time along the bottom of the stage.
    pub show_progress: bool,
    /// Seconds the VU peak marker holds.
    pub vu_hold: f64,
    /// Buses, FX, SoundFont map and MIDI out (JSON in the settings table).
    pub engine: EngineCfg,
    /// Output device name ("" = system default).
    pub audio_device: String,
    /// Mirror the stage in a second window (for a second monitor / projector).
    pub second_screen: bool,
    /// Let browsers on the local network watch the stage (`crate::share`).
    pub share: bool,
    pub share_password: String,
    pub show_clock: bool,
    /// Song info over MP3 / video, for this many seconds from the start.
    /// Title and key hints on the stage while nothing plays.
    pub show_welcome: bool,
    pub show_info: bool,
    pub info_secs: f64,
    /// MIDI input port played live through the synth ("" = none).
    pub midi_in: String,
    /// Output buffer in ms (0 = device default).
    pub latency_ms: u32,
    /// Show played songs in the queue so they can be played again.
    pub keep_played: bool,
    /// Check GitHub for a new release every N hours (0 = only when asked).
    pub update_on_start: bool,
    /// Synth mixer in its own OS window (else a window inside the stage).
    pub synth_separate: bool,
    /// A new song leaves the mixer profile as it is, instead of switching to the song's own.
    pub synth_keep: bool,
    /// Keep the separate synth-mixer window above other windows.
    pub synth_on_top: bool,
    /// Mixer profile (its name) for songs of a genre (`genre::GENRES`) that are not tied to one.
    pub genre_profiles: BTreeMap<String, String>,
    /// Song types listed first in search results (`library::TYPES`), best first; empty = by code only.
    pub search_order: Vec<&'static str>,
    /// Search YouTube too. Off: no online search, songs already queued still play.
    pub yt_enabled: bool,
    /// Channels the YouTube search shows; may be empty.
    pub yt_channels: Vec<Channel>,
    /// The YouTube search also shows verified channels that say "official".
    pub yt_verified: bool,
    /// Keep played YouTube songs on disk, up to this many GB.
    pub yt_cache: bool,
    pub yt_cache_gb: u32,
    /// Let phones that know the PIN control the player over the local network.
    pub remote: bool,
    /// Six digits, made when the remote is first turned on.
    pub remote_pin: String,
}

impl Default for Prefs {
    fn default() -> Self {
        Prefs {
            english: false,
            overlay_secs: 5.0,
            auto_next: true,
            on_top: false,
            bg_path: String::new(),
            bg_secs: 15.0,
            medley_bpm: 120.0,
            rhythm_on: false,
            rhythm: 0,
            rhythms: rhythm::builtin(),
            ui_scale: 1.0,
            lyric_scale: 1.0,
            lyric_lines: 2,
            lyric_align: 0,
            style: Style::default(),
            locks: Locks::default(),
            show_vu: true,
            show_progress: true,
            vu_hold: 1.5,
            engine: EngineCfg::default(),
            audio_device: String::new(),
            second_screen: false,
            share: false,
            share_password: String::new(),
            show_clock: true,
            show_welcome: true,
            show_info: true,
            info_secs: 10.0,
            midi_in: String::new(),
            latency_ms: 0,
            keep_played: false,
            update_on_start: true,
            synth_separate: true,
            synth_keep: false,
            synth_on_top: false,
            genre_profiles: BTreeMap::new(),
            search_order: Vec::new(),
            yt_enabled: true,
            yt_channels: default_channels(),
            yt_verified: true,
            yt_cache: false,
            yt_cache_gb: 5,
            remote: false,
            remote_pin: String::new(),
        }
    }
}

fn hex(c: [u8; 3]) -> String {
    format!("#{:02x}{:02x}{:02x}", c[0], c[1], c[2])
}

fn unhex(s: &str) -> Option<[u8; 3]> {
    let s = s.strip_prefix('#').unwrap_or(s);
    let v = u32::from_str_radix(s, 16).ok().filter(|_| s.len() == 6)?;
    Some([(v >> 16) as u8, (v >> 8) as u8, v as u8])
}

impl Prefs {
    /// The mixer profile a song plays with: the one it is tied to, else the one for its genre ("" = the default one).
    pub fn profile_for(&self, db: &Connection, path: &str) -> String {
        let tied = crate::library::song_profile(db, path);
        if !tied.is_empty() || self.genre_profiles.is_empty() {
            return tied;
        }
        self.genre_profiles.get(&crate::genre::of_song(db, path)).cloned().unwrap_or_default()
    }

    pub fn load(db: &Connection) -> Self {
        let d = Prefs::default();
        let g = |k: &str| get_setting(db, k);
        let num = |k: &str, def: f64| g(k).parse().unwrap_or(def);
        let flag = |k: &str, def: bool| match g(k).as_str() {
            "1" => true,
            "0" => false,
            _ => def,
        };
        // Android has one window; settings from a computer may ask for more
        let windows = !cfg!(target_os = "android");
        let col = |k: &str, def: [u8; 3]| unhex(&g(k)).unwrap_or(def);
        let patch = |k: &str| g(k).parse::<u8>().ok().filter(|&p| p < 128);
        let mut search_order = Vec::new();
        for k in g("search_order").split(',') {
            if let Some(&k) = crate::library::TYPES.iter().find(|x| x.eq_ignore_ascii_case(k.trim())) && !search_order.contains(&k) {
                search_order.push(k);
            }
        }
        let rhythms = rhythm::parse(&g("rhythms")).ok().filter(|v| !v.is_empty()).unwrap_or(d.rhythms);
        Prefs {
            english: flag("lang_en", d.english),
            overlay_secs: num("overlay_secs", d.overlay_secs).clamp(2.0, 30.0),
            auto_next: flag("auto_next", d.auto_next),
            on_top: flag("on_top", d.on_top),
            bg_path: g("bg_path"),
            bg_secs: num("bg_secs", d.bg_secs).clamp(3.0, 600.0),
            medley_bpm: num("medley_bpm", d.medley_bpm).clamp(40.0, 240.0),
            rhythm_on: flag("rhythm_on", d.rhythm_on),
            rhythm: (num("rhythm", 0.0) as usize).min(rhythms.len() - 1),
            rhythms,
            ui_scale: num("ui_scale", d.ui_scale as f64).clamp(0.6, 1.0) as f32,
            lyric_scale: num("lyric_scale", d.lyric_scale as f64).clamp(0.5, 2.0) as f32,
            lyric_lines: num("lyric_lines", d.lyric_lines as f64).clamp(1.0, 2.0) as u8,
            lyric_align: num("lyric_align", d.lyric_align as f64).clamp(0.0, 3.0) as u8,
            style: Style {
                family: g("lyric_font"),
                fill: col("lyric_fill", d.style.fill),
                outline: col("lyric_outline", d.style.outline),
                sung_fill: col("lyric_sung_fill", d.style.sung_fill),
                sung_outline: col("lyric_sung_outline", d.style.sung_outline),
            },
            locks: Locks { bass: patch("lock_bass"), drums: patch("lock_drums"), melody: patch("lock_melody"), snare: patch("lock_snare") },
            show_vu: flag("show_vu", d.show_vu),
            show_progress: flag("show_progress", d.show_progress),
            vu_hold: num("vu_hold", d.vu_hold).clamp(0.0, 10.0),
            engine: serde_json::from_str::<EngineCfg>(&g("engine")).map(EngineCfg::sanitize).unwrap_or_default(),
            audio_device: g("audio_device"),
            second_screen: windows && flag("second_screen", d.second_screen),
            share: flag("share", d.share),
            share_password: g("share_password"),
            show_clock: flag("show_clock", d.show_clock),
            show_welcome: flag("show_welcome", d.show_welcome),
            show_info: flag("show_info", d.show_info),
            info_secs: num("info_secs", d.info_secs).clamp(3.0, 60.0),
            midi_in: g("midi_in"),
            latency_ms: num("latency_ms", 0.0).clamp(0.0, 500.0) as u32,
            keep_played: flag("keep_played", d.keep_played),
            update_on_start: flag("update_on_start", d.update_on_start),
            synth_separate: windows && flag("synth_separate", d.synth_separate),
            synth_keep: flag("synth_keep", d.synth_keep),
            synth_on_top: flag("synth_on_top", d.synth_on_top),
            genre_profiles: serde_json::from_str(&g("genre_profiles")).unwrap_or_default(),
            search_order,
            yt_enabled: flag("yt_enabled", d.yt_enabled),
            yt_channels: serde_json::from_str(&g("yt_channels")).unwrap_or(d.yt_channels),
            yt_verified: flag("yt_verified", d.yt_verified),
            yt_cache: flag("yt_cache", d.yt_cache),
            yt_cache_gb: num("yt_cache_gb", d.yt_cache_gb as f64).clamp(1.0, 200.0) as u32,
            remote: flag("remote", d.remote),
            remote_pin: g("remote_pin"),
        }
    }

    pub fn save(&self, db: &Connection) {
        let b = |v: bool| if v { "1" } else { "0" };
        let tx = db.unchecked_transaction().ok(); // one disk sync for all of them, not one each
        for (k, v) in [
            ("lang_en", b(self.english).to_string()),
            ("overlay_secs", self.overlay_secs.to_string()),
            ("auto_next", b(self.auto_next).to_string()),
            ("on_top", b(self.on_top).to_string()),
            ("bg_path", self.bg_path.clone()),
            ("bg_secs", self.bg_secs.to_string()),
            ("medley_bpm", self.medley_bpm.to_string()),
            ("rhythm_on", b(self.rhythm_on).to_string()),
            ("rhythm", self.rhythm.to_string()),
            ("rhythms", serde_json::to_string(&self.rhythms).unwrap_or_default()),
            ("ui_scale", self.ui_scale.to_string()),
            ("lyric_scale", self.lyric_scale.to_string()),
            ("lyric_lines", self.lyric_lines.to_string()),
            ("lyric_align", self.lyric_align.to_string()),
            ("lyric_font", self.style.family.clone()),
            ("lyric_fill", hex(self.style.fill)),
            ("lyric_outline", hex(self.style.outline)),
            ("lyric_sung_fill", hex(self.style.sung_fill)),
            ("lyric_sung_outline", hex(self.style.sung_outline)),
            ("lock_bass", self.locks.bass.map_or(String::new(), |p| p.to_string())),
            ("lock_drums", self.locks.drums.map_or(String::new(), |p| p.to_string())),
            ("lock_melody", self.locks.melody.map_or(String::new(), |p| p.to_string())),
            ("show_vu", b(self.show_vu).to_string()),
            ("show_progress", b(self.show_progress).to_string()),
            ("vu_hold", self.vu_hold.to_string()),
            ("engine", serde_json::to_string(&self.engine).unwrap_or_default()),
            ("audio_device", self.audio_device.clone()),
            ("second_screen", b(self.second_screen).to_string()),
            ("share", b(self.share).to_string()),
            ("share_password", self.share_password.clone()),
            ("show_clock", b(self.show_clock).to_string()),
            ("show_welcome", b(self.show_welcome).to_string()),
            ("show_info", b(self.show_info).to_string()),
            ("info_secs", self.info_secs.to_string()),
            ("midi_in", self.midi_in.clone()),
            ("latency_ms", self.latency_ms.to_string()),
            ("keep_played", b(self.keep_played).to_string()),
            ("update_on_start", b(self.update_on_start).to_string()),
            ("synth_separate", b(self.synth_separate).to_string()),
            ("synth_keep", b(self.synth_keep).to_string()),
            ("synth_on_top", b(self.synth_on_top).to_string()),
            ("genre_profiles", serde_json::to_string(&self.genre_profiles).unwrap_or_default()),
            ("search_order", self.search_order.join(",")),
            ("yt_enabled", b(self.yt_enabled).to_string()),
            ("yt_channels", serde_json::to_string(&self.yt_channels).unwrap_or_default()),
            ("yt_verified", b(self.yt_verified).to_string()),
            ("yt_cache", b(self.yt_cache).to_string()),
            ("yt_cache_gb", self.yt_cache_gb.to_string()),
            ("remote", b(self.remote).to_string()),
            ("remote_pin", self.remote_pin.clone()),
            ("lock_snare", self.locks.snare.map_or(String::new(), |p| p.to_string())),
        ] {
            set_setting(db, k, &v);
        }
        if let Some(tx) = tx {
            let _ = tx.commit();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip() {
        let db = crate::library::open(std::path::Path::new(":memory:")).unwrap();
        assert!(Prefs::load(&db) == Prefs::default());
        let mut p = Prefs { english: true, overlay_secs: 8.0, bg_path: "/pics".into(), medley_bpm: 132.0, ..Default::default() };
        p.style.fill = [1, 2, 255];
        p.rhythm_on = true;
        p.rhythms[0].hits.push((360, 36, 90));
        p.rhythms.push(Rhythm::of("ของฉัน", Vec::new()));
        p.rhythm = p.rhythms.len() - 1;
        p.style.family = "Noto Sans Thai".into();
        p.engine.groups[4].strip.gain = 0.5;
        p.engine.groups[0].icon = "piano.png".into();
        p.engine.add_profile("ลูกทุ่ง".into());
        p.engine.groups[3].strip.mute = true;
        p.locks.drums = Some(25);
        p.locks.snare = Some(40);
        p.midi_in = "USB MIDI".into();
        p.latency_ms = 40;
        p.keep_played = true;
        p.ui_scale = 0.8;
        p.lyric_lines = 1;
        p.lyric_align = 2;
        p.update_on_start = false;
        p.show_vu = false;
        p.show_progress = false;
        p.show_welcome = false;
        p.show_info = false;
        p.info_secs = 20.0;
        p.synth_separate = false;
        p.synth_keep = true;
        p.synth_on_top = true;
        p.genre_profiles.insert("isan".into(), "หมอลำ".into());
        p.search_order = vec!["MP3", "VIDEO"];
        p.yt_enabled = false;
        p.yt_channels.clear(); // an emptied list stays empty
        p.yt_verified = false;
        p.yt_cache = true;
        p.yt_cache_gb = 40;
        p.remote = true;
        p.share = true;
        p.share_password = "012345678901".into();
        p.remote_pin = "012345".into();
        p.engine.master[1].on = true;
        p.engine.extra_soundfonts.push("/sf/b.sf2".into());
        p.audio_device = "USB Audio".into();
        p.save(&db);
        assert!(Prefs::load(&db) == p);
        set_setting(&db, "lyric_fill", "nonsense");
        assert_eq!(Prefs::load(&db).style.fill, Style::default().fill);
        set_setting(&db, "search_order", "midi, nonsense,MIDI,video");
        assert_eq!(Prefs::load(&db).search_order, ["MIDI", "VIDEO"]);
        set_setting(&db, "rhythms", "[]");
        assert_eq!(Prefs::load(&db).rhythms, rhythm::builtin());
    }
}
