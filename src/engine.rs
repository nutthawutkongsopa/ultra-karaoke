//! Audio routing config (HandyKaraoke bus groups, FX, SoundFont map, MIDI out) and the
//! runtime FX instances built from it. Persisted as JSON in the settings table.

use crate::fx;
use crate::vst::{self, VstInfo, VstSlot};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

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
    /// A plugin (`FxSlot::vst`).
    Vst,
}

/// The built-in effects.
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
            FxKind::Vst => "VST",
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
            FxKind::Vst => Vec::new(), // the plugin keeps its own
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vst: Option<VstSlot>,
}

impl FxSlot {
    pub fn new(kind: FxKind) -> Self {
        FxSlot { kind, on: true, params: kind.params().iter().map(|p| p.3).collect(), vst: None }
    }

    pub fn plugin(info: &VstInfo) -> Self {
        FxSlot { vst: Some(info.slot()), ..FxSlot::new(FxKind::Vst) }
    }

    /// Slots with the same shape can share a running effect.
    pub fn shape(&self) -> (FxKind, Option<u64>) {
        (self.kind, self.vst.as_ref().map(|v| v.id))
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

/// Mixer settings of one synth-mixer strip.
#[derive(Clone, Copy, PartialEq, Debug, Serialize, Deserialize)]
pub struct InstStrip {
    pub gain: f32,
    pub mute: bool,
    pub solo: bool,
    /// Route this instrument's notes to a bus (None = by channel).
    pub bus: Option<u8>,
}

impl Default for InstStrip {
    fn default() -> Self {
        InstStrip { gain: 1.0, mute: false, solo: false, bus: None }
    }
}

/// A user-defined instrument group (one synth-mixer strip): GM programs (melodic) or
/// drum notes on channel 10 (`drum`). A program/note belongs to at most one group of its kind.
#[derive(Clone, PartialEq, Debug, Default, Serialize, Deserialize)]
pub struct InstGroup {
    pub name: String,
    #[serde(default)]
    pub drum: bool,
    /// Programs 0..=127, or drum notes 0..=127 when `drum`.
    pub members: Vec<u8>,
    /// Picture file (in the app's icons folder), "" = none.
    #[serde(default)]
    pub icon: String,
    #[serde(default)]
    pub strip: InstStrip,
    /// Its own effects, before the fader.
    #[serde(default)]
    pub fx: Vec<FxSlot>,
    /// Its sound: None = the default SoundFont, playing the song's own program.
    #[serde(default)]
    pub patch: Option<Patch>,
    /// A plugin instrument that plays it instead of the SoundFont.
    #[serde(default)]
    pub vsti: Option<VstSlot>,
    /// Per-profile sounds from the first profiles version (SoundFont by index); read once to migrate.
    #[serde(default, skip_serializing)]
    pub patches: Vec<Option<OldPatch>>,
}

impl InstGroup {
    /// Plays through a synth (or plugin) of its own, with its fader after it.
    pub fn own_synth(&self) -> bool {
        !self.fx.is_empty() || self.vsti.is_some()
    }
}

/// A group's sound: a whole SoundFont, or one preset in it.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct Patch {
    /// Name of the SoundFont file, without its folder, which differs between machines; one that is not in
    /// the list plays from the default SoundFont.
    pub sf: String,
    /// (bank, program) in that SoundFont; None = the song's own program.
    pub preset: Option<(u16, u8)>,
    /// Shown on the strip.
    pub name: String,
}

#[derive(Clone, PartialEq, Debug, Deserialize)]
pub struct OldPatch {
    sf: u8,
    preset: Option<(u16, u8)>,
    name: String,
}

/// A mixer profile: its own instrument groups (with their sounds and mixer settings).
/// The active profile's groups live in `EngineCfg::groups`; its entry here stays empty.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(from = "ProfileIn")]
pub struct Profile {
    pub name: String,
    pub groups: Vec<InstGroup>,
    /// Name of the SoundFont file the profile's groups play from unless a group picks its own ("" = the default).
    pub sf: String,
    /// Level of all its sound, on top of the groups' and buses' faders; `level::measure` can set it.
    pub gain: f32,
}

impl Profile {
    /// The plugins of its groups.
    pub fn vst_mut(&mut self) -> impl Iterator<Item = &mut VstSlot> {
        self.groups.iter_mut().flat_map(|g| g.fx.iter_mut().filter_map(|f| f.vst.as_mut()).chain(g.vsti.as_mut()))
    }
}

/// The first profiles version stored only names.
#[derive(Deserialize)]
#[serde(untagged)]
enum ProfileIn {
    Name(String),
    Full {
        name: String,
        #[serde(default)]
        groups: Vec<InstGroup>,
        #[serde(default)]
        sf: String,
        #[serde(default = "full")]
        gain: f32,
    },
}

fn full() -> f32 {
    1.0
}

impl From<ProfileIn> for Profile {
    fn from(p: ProfileIn) -> Self {
        match p {
            ProfileIn::Name(name) => Profile { name, groups: Vec::new(), sf: String::new(), gain: 1.0 },
            ProfileIn::Full { name, groups, sf, gain } => Profile { name, groups, sf, gain },
        }
    }
}

/// The name profiles know a SoundFont file by (the path may come from another system).
pub fn sf_name(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

/// Name of the fixed first mixer profile.
pub const DEFAULT_PROFILE: &str = "ทั่วไป";

/// HandyKaraoke's grouping: 26 melodic types + 16 drum pieces (`gm::INST`).
pub fn default_groups() -> Vec<InstGroup> {
    crate::gm::INST
        .iter()
        .enumerate()
        .map(|(i, (name, _))| {
            let drum = i >= crate::gm::DRUM_INST;
            let members = (0..=127u8)
                .filter(|&m| if drum { crate::gm::inst_of_drum(m) == i } else { crate::gm::inst_of_program(m) == i })
                .collect();
            let icon = format!("{}{}", crate::icons::PREFIX, crate::icons::DEFAULT[i]);
            InstGroup { name: name.to_string(), drum, members, icon, ..Default::default() }
        })
        .collect()
}

/// Group index per program and per drum note (`NO_GROUP` = none).
pub const NO_GROUP: u8 = u8::MAX;

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct EngineCfg {
    pub buses: Vec<BusCfg>,
    /// Master chain: EQ 31, reverb, chorus (HandyKaraoke's main effects), each switchable.
    pub master: Vec<FxSlot>,
    /// Paths of the extra SoundFonts, each with a name of its own (`sf_name`); index 0 is always the main SoundFont from the settings.
    pub extra_soundfonts: Vec<String>,
    /// Mixer profiles; [0] is the fixed default profile.
    pub profiles: Vec<Profile>,
    /// Active profile (its groups are `groups`).
    pub profile: usize,
    /// The active profile's synth-mixer groups (user-editable; defaults to HandyKaraoke's layout).
    #[serde(default)]
    pub groups: Vec<InstGroup>,
    /// Pre-groups configs stored one strip per `gm::INST`; read once to migrate.
    #[serde(default, skip_serializing)]
    pub inst: Vec<InstStrip>,
    /// Built-in pictures were given to the default-named groups (done once).
    #[serde(default)]
    pub icons_seeded: bool,
    /// Which built-in picture set the defaults came from (2 = generated instrument set).
    #[serde(default)]
    pub icons_set: u8,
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
            profiles: vec![Profile { name: DEFAULT_PROFILE.into(), groups: Vec::new(), sf: String::new(), gain: 1.0 }],
            profile: 0,
            groups: default_groups(),
            inst: Vec::new(),
            icons_seeded: true,
            icons_set: 2,
            midi_out: vec![None; 16],
        }
    }
}

impl EngineCfg {
    /// (program → group, drum note → group) lookup tables, for the audio thread.
    pub fn group_tables(&self) -> ([u8; 128], [u8; 128]) {
        let (mut prog, mut drum) = ([NO_GROUP; 128], [NO_GROUP; 128]);
        for (gi, g) in self.groups.iter().enumerate() {
            let t = if g.drum { &mut drum } else { &mut prog };
            for &m in &g.members {
                if t[m as usize & 127] == NO_GROUP {
                    t[m as usize & 127] = gi as u8;
                }
            }
        }
        (prog, drum)
    }

    /// Put `member` in `group` only (removing it from other groups of the same kind).
    pub fn assign(&mut self, group: usize, member: u8) {
        let drum = self.groups[group].drum;
        for (gi, g) in self.groups.iter_mut().enumerate() {
            if g.drum == drum && gi != group {
                g.members.retain(|&m| m != member);
            }
        }
        let g = &mut self.groups[group];
        if !g.members.contains(&member) {
            g.members.push(member);
            g.members.sort();
        }
    }

    /// Bus for a note: its group's own bus if set, else by channel.
    pub fn bus_for(&self, ch: u8, group: Option<usize>) -> usize {
        group
            .and_then(|g| self.groups.get(g))
            .and_then(|g| g.strip.bus)
            .map(usize::from)
            .filter(|&b| b < self.buses.len())
            .unwrap_or_else(|| self.bus_of(ch))
    }

    /// The synths this config needs, as (bus, SoundFont, group). Groups with effects or a plugin instrument get their own;
    /// the rest share one per bus and SoundFont.
    pub fn synths(&self, n_soundfonts: usize) -> Vec<(usize, usize, Option<usize>)> {
        let used = self.used_soundfonts(n_soundfonts);
        let shared = (0..self.buses.len()).flat_map(|b| used.iter().map(move |&sf| (b, sf, None)));
        let own = (0..self.groups.len()).filter(|&g| self.groups[g].own_synth());
        shared.chain(own.map(|g| (self.bus_for(0, Some(g)), self.sf_for(Some(g), n_soundfonts), Some(g)))).collect()
    }

    /// Effects heard now: the active profile's groups, the buses, the master chain.
    pub fn active_fx(&self) -> impl Iterator<Item = &FxSlot> {
        self.groups.iter().flat_map(|g| &g.fx).chain(self.buses.iter().flat_map(|b| &b.fx)).chain(&self.master)
    }

    /// Those plus the other profiles'.
    pub fn all_fx(&self) -> impl Iterator<Item = &FxSlot> {
        self.active_fx().chain(self.profiles.iter().flat_map(|p| &p.groups).flat_map(|g| &g.fx))
    }

    fn all_vst_mut(&mut self) -> impl Iterator<Item = &mut VstSlot> {
        let groups = self.groups.iter_mut().chain(self.profiles.iter_mut().flat_map(|p| p.groups.iter_mut()));
        let fx = self.buses.iter_mut().flat_map(|b| b.fx.iter_mut()).chain(self.master.iter_mut()).filter_map(|f| f.vst.as_mut());
        groups.flat_map(|g| g.fx.iter_mut().filter_map(|f| f.vst.as_mut()).chain(g.vsti.as_mut())).chain(fx)
    }

    /// The plugins of `active_fx`, and the instruments that play.
    pub fn active_vst(&self) -> impl Iterator<Item = &VstSlot> {
        self.active_fx().filter_map(|f| f.vst.as_ref()).chain(self.groups.iter().filter_map(|g| g.vsti.as_ref()))
    }

    /// Every plugin, also of the profiles not in use.
    pub fn all_vst(&self) -> impl Iterator<Item = &VstSlot> {
        let groups = self.groups.iter().chain(self.profiles.iter().flat_map(|p| &p.groups));
        self.all_fx().filter_map(|f| f.vst.as_ref()).chain(groups.filter_map(|g| g.vsti.as_ref()))
    }

    /// Store what plugins report about their settings (`vst::changed`).
    pub fn set_vst_states(&mut self, states: &[(u64, String)]) {
        for v in self.all_vst_mut() {
            if let Some((_, s)) = states.iter().find(|s| s.0 == v.id) {
                v.state.clone_from(s);
            }
        }
    }

    /// Copied plugin slots (a duplicated profile, an edited settings file) get instances of their own.
    fn unique_vst_ids(&mut self) {
        let mut seen = std::collections::HashSet::new();
        for v in self.all_vst_mut() {
            while !seen.insert(v.id) {
                v.id = vst::new_id();
            }
        }
    }

    /// Synth-mixer gain for a group: 0 when muted or another strip is soloed; 1 for ungrouped.
    pub fn inst_gain(&self, group: Option<usize>) -> f32 {
        let Some(s) = group.and_then(|g| self.groups.get(g)).map(|g| g.strip) else { return 1.0 };
        let solo = self.groups.iter().any(|x| x.strip.solo);
        if s.mute || (solo && !s.solo) { 0.0 } else { s.gain }
    }

    /// Level of the active profile.
    pub fn profile_gain(&self) -> f32 {
        self.profiles.get(self.profile).map_or(1.0, |p| p.gain)
    }

    /// Every strip back to 100%, not muted or soloed; bus routing stays.
    pub fn reset_strips(&mut self) {
        for g in &mut self.groups {
            g.strip = InstStrip { bus: g.strip.bus, ..Default::default() };
        }
    }

    /// A group's sound (None = default SoundFont, song's program).
    pub fn patch(&self, group: Option<usize>) -> Option<&Patch> {
        self.groups.get(group?)?.patch.as_ref()
    }

    /// Make profile `i` active: park the current groups in their profile, take out `i`'s.
    pub fn set_profile(&mut self, i: usize) {
        if i == self.profile || i >= self.profiles.len() {
            return;
        }
        self.profiles[self.profile].groups = std::mem::take(&mut self.groups);
        self.groups = std::mem::take(&mut self.profiles[i].groups);
        self.profile = i;
    }

    /// New profile starting as a copy of the active one, and switch to it.
    pub fn add_profile(&mut self, name: String) {
        let from = &self.profiles[self.profile];
        self.profiles.push(Profile { name, groups: self.groups.clone(), sf: from.sf.clone(), gain: from.gain });
        self.set_profile(self.profiles.len() - 1);
        self.unique_vst_ids();
    }

    /// Delete profile `i` (never the default).
    pub fn remove_profile(&mut self, i: usize) {
        if i == 0 || i >= self.profiles.len() {
            return;
        }
        if i == self.profile {
            self.set_profile(0);
        }
        self.profiles.remove(i);
        if self.profile > i {
            self.profile -= 1;
        }
    }

    /// Every group of every profile (for repairs and SoundFont removal).
    fn all_groups(&mut self) -> impl Iterator<Item = &mut InstGroup> {
        self.groups.iter_mut().chain(self.profiles.iter_mut().flat_map(|p| p.groups.iter_mut()))
    }

    /// Forget an extra SoundFont; groups and profiles on it go back to the default.
    pub fn remove_soundfont(&mut self, path: &str) {
        self.extra_soundfonts.retain(|p| p != path);
        let name = sf_name(path);
        for p in self.profiles.iter_mut().filter(|p| p.sf == name) {
            p.sf.clear();
        }
        for g in self.all_groups() {
            if g.patch.as_ref().is_some_and(|p| p.sf == name) {
                g.patch = None;
            }
        }
    }

    /// How many profiles and groups (of all profiles) are set to this SoundFont.
    pub fn soundfont_uses(&self, path: &str) -> usize {
        let groups = self.groups.iter().chain(self.profiles.iter().flat_map(|p| &p.groups));
        let name = sf_name(path);
        self.profiles.iter().filter(|p| p.sf == name).count() + groups.filter(|g| g.patch.as_ref().is_some_and(|p| p.sf == name)).count()
    }

    /// List a SoundFont; one of the same name gives way to it.
    pub fn add_soundfont(&mut self, path: String) {
        match self.extra_soundfonts.iter_mut().find(|p| sf_name(p) == sf_name(&path)) {
            Some(p) => *p = path,
            None => self.extra_soundfonts.push(path),
        }
    }

    /// Settings came from another machine: find the SoundFont files by name in the lists and folders of
    /// this one. `old`: the files listed before, the default one first. Returns the names not found.
    pub fn find_soundfonts(&mut self, main: &mut String, old: &[String], dirs: &[PathBuf]) -> Vec<String> {
        let find = |p: &str| {
            let there = |f: &Path| f.is_file().then(|| f.to_string_lossy().into_owned());
            let listed = || old.iter().filter(|o| sf_name(o) == sf_name(p)).find_map(|o| there(Path::new(o)));
            there(Path::new(p)).or_else(listed).or_else(|| dirs.iter().find_map(|d| there(&d.join(sf_name(p)))))
        };
        for p in &mut self.extra_soundfonts {
            *p = find(p).unwrap_or_else(|| std::mem::take(p));
        }
        if !main.is_empty() {
            match find(main) {
                Some(p) => *main = p,
                // without its default SoundFont the player is silent: keep the one here
                None => {
                    let here = old.first().filter(|o| Path::new(o).is_file()).cloned().unwrap_or_default();
                    self.add_soundfont(std::mem::replace(main, here));
                }
            }
        }
        let mut names: Vec<String> = self.profiles.iter().map(|p| p.sf.clone()).collect();
        names.extend(self.all_groups().filter_map(|g| g.patch.as_ref()).map(|p| p.sf.clone()));
        for n in names {
            // listed even when not found, so that the settings show what is missing
            if !n.is_empty() && n != sf_name(main) && self.sf_index(&n) == 0 {
                self.extra_soundfonts.push(find(&n).unwrap_or(n));
            }
        }
        let main: &String = main;
        let all = std::iter::once(main).chain(&self.extra_soundfonts);
        all.filter(|p| !p.is_empty() && !Path::new(p).is_file()).map(|p| sf_name(p).to_string()).collect()
    }

    /// Loaded-SoundFont index of a file name: 0 = default (also for files not in the list).
    pub fn sf_index(&self, name: &str) -> usize {
        self.extra_soundfonts.iter().position(|p| sf_name(p) == name).map_or(0, |i| i + 1)
    }

    /// SoundFont a group plays from in the active profile: its own pick, else the profile's.
    pub fn sf_for(&self, group: Option<usize>, n_soundfonts: usize) -> usize {
        let profile_sf = self.profiles.get(self.profile).map_or(0, |p| self.sf_index(&p.sf));
        self.patch(group).map_or(profile_sf, |p| self.sf_index(&p.sf)).min(n_soundfonts.saturating_sub(1))
    }

    /// SoundFonts the active profile plays from (always includes the main one), sorted.
    pub fn used_soundfonts(&self, n_soundfonts: usize) -> Vec<usize> {
        let mut v: Vec<usize> = (0..self.groups.len()).map(|g| self.sf_for(Some(g), n_soundfonts)).collect();
        v.push(0);
        v.sort();
        v.dedup();
        v
    }

    /// Bus a channel plays through: the first non-main bus claiming it, else bus 0.
    pub fn bus_of(&self, ch: u8) -> usize {
        self.buses.iter().enumerate().skip(1).find(|(_, b)| b.channels & (1 << ch) != 0).map_or(0, |(i, _)| i)
    }

    /// Profiles saved as names only (groups shared, sounds per profile): give every profile
    /// its own copy of the groups with that profile's sound (else the default profile's).
    fn migrate_profiles(&mut self) {
        let extra = self.extra_soundfonts.clone();
        let convert = |old: &Vec<Option<OldPatch>>, k: usize| {
            old.get(k).cloned().flatten().or_else(|| old.first().cloned().flatten()).map(|o| Patch {
                sf: if o.sf == 0 { String::new() } else { extra.get(o.sf as usize - 1).cloned().unwrap_or_default() },
                preset: o.preset,
                name: o.name,
            })
        };
        let active = self.profile;
        for k in 0..self.profiles.len() {
            if k != active && self.profiles[k].groups.is_empty() {
                self.profiles[k].groups = self.groups.iter().map(|g| InstGroup { patch: convert(&g.patches, k), patches: Vec::new(), ..g.clone() }).collect();
            }
        }
        self.profiles[active].groups.clear();
        for g in &mut self.groups {
            if !g.patches.is_empty() {
                g.patch = convert(&g.patches, active);
                g.patches.clear();
            }
        }
    }

    /// Repair a config read from disk (missing/short vectors).
    pub fn sanitize(mut self) -> Self {
        if self.buses.is_empty() {
            self.buses = EngineCfg::default().buses;
        }
        if self.profiles.is_empty() {
            self.profiles.push(Profile { name: DEFAULT_PROFILE.into(), groups: Vec::new(), sf: String::new(), gain: 1.0 });
        }
        self.profiles[0].name = DEFAULT_PROFILE.into();
        self.profile = self.profile.min(self.profiles.len() - 1);
        if self.groups.is_empty() {
            self.groups = default_groups();
            // configs from before editable groups: keep their fader/mute/solo/bus per strip
            for (g, s) in self.groups.iter_mut().zip(std::mem::take(&mut self.inst)) {
                g.strip = s;
            }
        }
        self.inst.clear();
        if !self.icons_seeded {
            // groups made before built-in pictures: give default-named, picture-less groups theirs
            for g in &mut self.groups {
                if g.icon.is_empty()
                    && let Some(i) = crate::gm::INST.iter().position(|(n, _)| *n == g.name)
                {
                    g.icon = format!("{}{}", crate::icons::PREFIX, crate::icons::DEFAULT[i]);
                }
            }
            self.icons_seeded = true;
        }
        if self.icons_set < 2 {
            // move groups still on the old default pictures to the new set; user picks stay
            for g in &mut self.groups {
                if let Some(i) = crate::gm::INST.iter().position(|(n, _)| *n == g.name) {
                    let old = [crate::icons::key(crate::icons::OLD_DEFAULT[i]), crate::icons::key(&crate::icons::OLD_DEFAULT[i][7..])];
                    if g.icon.is_empty() || old.contains(&g.icon) {
                        g.icon = crate::icons::key(crate::icons::DEFAULT[i]);
                    }
                }
            }
            self.icons_set = 2;
        }
        self.migrate_profiles();
        // up to 0.21 the SoundFonts were kept as paths
        let name = |sf: &mut String| *sf = sf_name(sf).to_string();
        self.profiles.iter_mut().for_each(|p| {
            name(&mut p.sf);
            p.gain = p.gain.clamp(0.0, 2.0);
        });
        for g in self.all_groups() {
            g.patch.iter_mut().for_each(|p| name(&mut p.sf));
            g.members.retain(|&m| m < 128);
            g.members.sort();
            g.members.dedup();
        }
        self.midi_out.resize(16, None);
        self.unique_vst_ids();
        let groups = self.groups.iter_mut().chain(self.profiles.iter_mut().flat_map(|p| p.groups.iter_mut()));
        for s in groups.flat_map(|g| g.fx.iter_mut()).chain(self.buses.iter_mut().flat_map(|b| b.fx.iter_mut())).chain(self.master.iter_mut()) {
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
    /// None = the plugin could not be loaded; the sound passes unchanged.
    Vst(Option<std::sync::Arc<vst::Plugin>>),
}

impl FxState {
    pub fn new(slot: &FxSlot, sr: f32) -> Self {
        match slot.kind {
            FxKind::Eq15 => FxState::Eq(fx::Eq::new(sr, fx::eq15_freqs())),
            FxKind::Eq31 => FxState::Eq(fx::Eq::new(sr, fx::EQ31_FREQS.to_vec())),
            FxKind::Reverb => FxState::Reverb(fx::Reverb::new(sr)),
            FxKind::Chorus => FxState::Chorus(fx::Chorus::new(sr)),
            FxKind::Echo => FxState::Echo(fx::Echo::new(sr)),
            FxKind::Compressor => FxState::Compressor(fx::Compressor::new(sr)),
            FxKind::Distortion => FxState::Distortion(fx::Distortion::new(sr)),
            FxKind::AutoWah => FxState::AutoWah(fx::AutoWah::new(sr)),
            FxKind::Vst => FxState::Vst(slot.vst.as_ref().and_then(|v| vst::get(v.id))),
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
            FxState::Vst(p) => {
                if let Some(p) = p {
                    p.process(l, r)
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn soundfonts_of_another_machine() {
        let dir = std::env::temp_dir().join(format!("uk-sf-names-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("own")).unwrap();
        let here = |f: &str| dir.join(f).to_string_lossy().into_owned();
        for f in ["main.sf2", "own/listed.sf2", "folder.sf2"] {
            std::fs::write(here(f), "").unwrap();
        }
        let patch = |sf: &str| Some(Patch { sf: sf.into(), preset: None, name: String::new() });
        let mut c = EngineCfg { extra_soundfonts: vec![r"C:\sf\listed.sf2".into()], ..Default::default() };
        c.profiles[0].sf = r"C:\sf\listed.sf2".into(); // as 0.21 saved it
        c.groups[0].patch = patch("/there/folder.sf2");
        c.groups[1].patch = patch("gone.sf2");
        let mut c = c.sanitize();
        let (mut main, old) = ("/there/other.sf2".to_string(), [here("main.sf2"), here("own/listed.sf2")]);
        let missing = c.find_soundfonts(&mut main, &old, std::slice::from_ref(&dir));
        assert_eq!(main, here("main.sf2"));
        assert_eq!(c.extra_soundfonts, [here("own/listed.sf2"), "/there/other.sf2".into(), here("folder.sf2"), "gone.sf2".into()]);
        assert_eq!(missing, ["other.sf2", "gone.sf2"]);
        assert_eq!((c.sf_for(None, 5), c.sf_for(Some(0), 5), c.sf_for(Some(1), 5)), (1, 3, 4));
        // the missing file is picked later: it takes the place of its name
        c.add_soundfont("/found/gone.sf2".into());
        assert_eq!((c.extra_soundfonts.len(), c.extra_soundfonts[3].as_str()), (4, "/found/gone.sf2"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn routing_and_persistence() {
        let mut c = EngineCfg::default();
        c.buses.push(BusCfg { name: "Vocal".into(), channels: 1 << 8, gain: 1.0, speaker: Speaker::Left, fx: vec![FxSlot::new(FxKind::Echo)] });
        assert_eq!((c.bus_of(8), c.bus_of(0)), (1, 0));
        c.extra_soundfonts = vec!["/sf/a.sf2".into(), "/sf/b.sf2".into()];
        let pat = |sf: &str, preset: Option<(u16, u8)>| Some(Patch { sf: sf.into(), preset, name: String::new() });
        c.groups[5].patch = pat("a.sf2", None); // Bass: whole extra SoundFont 1

        let json = serde_json::to_string(&c).unwrap();
        let back: EngineCfg = serde_json::from_str::<EngineCfg>(&json).unwrap().sanitize();
        assert_eq!(back, c);

        let mut broken = c.clone();
        broken.buses[1].fx[0].params = vec![99999.0];
        broken.profile = 7;
        let fixed = broken.sanitize();
        assert_eq!((fixed.profile, fixed.buses[1].fx[0].params.len(), fixed.buses[1].fx[0].params[0]), (0, 3, 2000.0));
        assert_eq!(FxKind::Eq15.params().len(), 15);

        // SoundFonts by file: unknown files and "no sound" play from the default one
        assert_eq!((c.sf_for(Some(5), 3), c.sf_for(Some(0), 3), c.sf_for(None, 3), c.sf_for(Some(5), 1)), (1, 0, 0, 0));
        // a profile SoundFont applies to groups without their own pick (and to ungrouped notes)
        c.profiles[0].sf = "b.sf2".into();
        assert_eq!((c.sf_for(Some(5), 3), c.sf_for(Some(0), 3), c.sf_for(None, 3)), (1, 2, 2));
        assert_eq!(c.used_soundfonts(3), vec![0, 1, 2]);
        let p = c.extra_soundfonts[1].clone();
        let uses = c.soundfont_uses(&p);
        c.remove_soundfont(&p);
        assert!(uses > 0 && c.soundfont_uses(&p) == 0);
        assert_eq!((c.profiles[0].sf.as_str(), c.sf_for(Some(0), 3)), ("", 0));
        c.extra_soundfonts.push("/sf/b.sf2".into());
        c.groups[0].patch = pat("gone.sf2", Some((0, 3)));
        assert_eq!(c.sf_for(Some(0), 3), 0);
        // profiles: a new one copies the active groups; each keeps its own groups, sounds and faders
        c.add_profile("ลูกทุ่ง".into());
        assert_eq!((c.profile, c.groups[5].patch.clone(), c.profiles[1].groups.len()), (1, pat("a.sf2", None), 0));
        c.groups[5].patch = pat("b.sf2", Some((0, 33)));
        c.groups[5].strip.gain = 0.3;
        c.groups.pop();
        assert_eq!(c.used_soundfonts(3), vec![0, 2]);
        c.set_profile(0);
        assert_eq!((c.groups.len(), c.groups[5].strip.gain, c.sf_for(Some(5), 3)), (42, 1.0, 1));
        assert_eq!(c.profiles[1].groups.len(), 41);
        // the level belongs to the profile; files from before it was there mean 100%
        c.profiles[1].gain = 0.5;
        assert_eq!((c.profile_gain(), serde_json::from_str::<Profile>(r#"{"name":"a","groups":[],"sf":""}"#).unwrap().gain), (1.0, 1.0));
        let json = serde_json::to_string(&c).unwrap();
        assert_eq!(serde_json::from_str::<EngineCfg>(&json).unwrap().sanitize(), c);
        c.add_profile("สากล".into());
        c.remove_profile(1);
        assert_eq!((c.profiles.len(), c.profile, c.profiles[1].name.as_str()), (2, 1, "สากล"));
        c.remove_profile(1); // deleting the active one falls back to the default
        assert_eq!((c.profiles.len(), c.profile, c.groups.len()), (1, 0, 42));
        c.remove_profile(0); // the default stays
        assert_eq!(c.profiles[0].name, DEFAULT_PROFILE);
        let p = c.extra_soundfonts[0].clone();
        c.remove_soundfont(&p);
        assert_eq!((c.groups[5].patch.clone(), c.extra_soundfonts.len()), (None, 1));
        // the first profiles version (names + per-profile sounds by SoundFont index) migrates
        let v1: EngineCfg = serde_json::from_str(
            r#"{"extra_soundfonts":["/x.sf2"],"profiles":["ค่าเริ่มต้น","ลูกทุ่ง"],"profile":1,
                "groups":[{"name":"Piano","members":[0],"patches":[{"sf":1,"preset":null,"name":"x"},{"sf":0,"preset":[0,4],"name":"EP"}]},
                          {"name":"Bass","members":[33],"patches":[{"sf":1,"preset":null,"name":"x"}]}]}"#,
        )
        .unwrap();
        let v1 = v1.sanitize();
        assert_eq!((v1.profile, v1.groups[0].patch.as_ref().map(|p| p.preset), v1.groups[1].patch.as_ref().map(|p| p.sf.as_str())), (1, Some(Some((0, 4))), Some("x.sf2")));
        assert_eq!(v1.profiles[0].groups[0].patch.as_ref().map(|p| p.sf.as_str()), Some("x.sf2"));
        // configs from before profiles drop the old SoundFont map and get the default profile
        let old: EngineCfg = serde_json::from_str(r#"{"sf_map":[2],"sf_maps":[[1]],"sf_preset":3}"#).unwrap();
        let old = old.sanitize();
        assert_eq!((old.profiles.len(), old.profile, old.groups.len()), (1, 0, 42));
        // strips saved before editable groups carry over by position
        let older: EngineCfg = serde_json::from_str(r#"{"inst":[{"gain":0.5,"mute":true,"solo":false,"bus":null}]}"#).unwrap();
        let older = older.sanitize();
        assert_eq!((older.groups[0].name.as_str(), older.groups[0].strip.gain, older.groups[0].strip.mute), ("Piano", 0.5, true));
        assert_eq!(older.groups[0].icon, "builtin:grand_piano");
        // a config with groups but no pictures yet gets them once; a cleared picture then stays cleared
        let mut plain = EngineCfg::default();
        plain.groups[5].icon.clear();
        plain.icons_seeded = false;
        let mut seeded = plain.sanitize();
        assert_eq!(seeded.groups[5].icon, "builtin:electric_bass");
        seeded.groups[5].icon.clear();
        assert_eq!(seeded.sanitize().groups[5].icon, "");
        // configs on the old (Fluent) defaults move to the new pictures; a user's own pick stays
        let mut old = EngineCfg::default();
        old.icons_set = 0;
        old.groups[0].icon = "builtin:musical_keyboard".into();
        old.groups[1].icon = "/home/me/organ.png".into();
        let up = old.sanitize();
        assert_eq!((up.groups[0].icon.as_str(), up.groups[1].icon.as_str()), ("builtin:grand_piano", "/home/me/organ.png"));

        // instrument routing, mute and solo
        let mut c = EngineCfg::default();
        c.buses.push(BusCfg { name: "Gtr".into(), channels: 0, gain: 1.0, speaker: Speaker::Stereo, fx: Vec::new() });
        c.groups[10].strip.bus = Some(1);
        assert_eq!((c.bus_for(3, Some(10)), c.bus_for(3, Some(0)), c.bus_for(3, None)), (1, 0, 0));
        c.groups[5].strip.solo = true;
        assert_eq!((c.inst_gain(Some(5)), c.inst_gain(Some(0)), c.inst_gain(None)), (1.0, 0.0, 1.0));

        // a group with effects gets its own synth, and stays on its channel's bus
        c.buses[1].channels = 1 << 3;
        assert_eq!((c.synths(1).len(), c.bus_for(3, Some(0))), (2, 1));
        c.groups[0].fx.push(FxSlot::plugin(&VstInfo { path: "/x.so".into(), name: "X".into(), ..Default::default() }));
        assert_eq!((c.synths(1).last(), c.bus_for(3, Some(0))), (Some(&(0, 0, Some(0))), 1));
        // a copied profile runs its own plugin instance, and states go to the right one
        let id = |c: &EngineCfg| c.groups[0].fx[0].vst.as_ref().unwrap().id;
        let first = id(&c);
        c.add_profile("b".into());
        let ids: Vec<u64> = c.all_fx().filter_map(|f| f.vst.as_ref()).map(|v| v.id).collect();
        assert!(ids.len() == 2 && ids[0] != ids[1] && ids.contains(&first));
        let mine = id(&c);
        c.set_vst_states(&[(mine, "p0:1".into())]);
        let states: Vec<&str> = c.all_fx().filter_map(|f| f.vst.as_ref()).map(|v| v.state.as_str()).collect();
        assert_eq!(states, ["p0:1", ""]);
        let json = serde_json::to_string(&c).unwrap();
        assert_eq!(serde_json::from_str::<EngineCfg>(&json).unwrap().sanitize(), c);

        // default grouping covers every program and drum note exactly once
        let d = EngineCfg::default();
        let (prog, drum) = d.group_tables();
        assert!(prog.iter().chain(drum.iter()).all(|&g| g != NO_GROUP));
        assert_eq!(d.groups[prog[29] as usize].name, "Overdrive");
        assert_eq!(d.groups[drum[82] as usize].name, "ฉาบ");
        let total: usize = d.groups.iter().map(|g| g.members.len()).sum();
        assert_eq!(total, 256);

        // moving a program into another group takes it out of the old one
        let mut e = EngineCfg::default();
        let thai = e.groups.len();
        e.groups.push(InstGroup { name: "ระนาด".into(), ..Default::default() });
        e.assign(thai, 13); // Xylophone
        let (prog, _) = e.group_tables();
        assert_eq!(prog[13] as usize, thai);
        assert!(!e.groups[3].members.contains(&13));
    }
}
