//! Packages (`.ukpack`): songs and mixer profiles, with the SoundFonts and pictures those need, in one
//! file to install elsewhere. A zip laid out like a main folder, plus `package.json`. Installing only
//! adds: a file, code or profile name that is taken by something else gets a number, and what is there
//! already is used as it is.

use crate::engine::{EngineCfg, Profile, sf_name};
use crate::library::{self, Place, Song};
use crate::{genre, vst};
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::File;
use std::io::{BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

pub const EXT: &str = "ukpack";
const APP: &str = "ultra-karaoke-package";
const VERSION: u32 = 1;
const MANIFEST: &str = "package.json";
/// The error of a job that was stopped.
pub const STOPPED: &str = "stopped";
/// Counted for a small file: finding it costs more than copying it.
pub const SMALL: u64 = 50_000;

type Zip = ZipArchive<BufReader<File>>;

#[derive(Serialize, Deserialize)]
struct Manifest {
    app: String,
    version: u32,
    songs: Vec<PackSong>,
    profiles: Vec<Profile>,
}

#[derive(Serialize, Deserialize)]
struct PackSong {
    kind: String,
    code: String,
    title: String,
    artist: String,
    key: String,
    cut: Option<(u32, u32)>,
    /// Name of the mixer profile it is tied to, "" = none.
    profile: String,
    /// Chosen by hand.
    genre: Option<String>,
    /// (folder in the layout, path in the zip), the song itself first.
    files: Vec<(String, String)>,
}

/// How far a job is, in bytes, and whether it should stop.
#[derive(Default)]
pub struct Job {
    done: AtomicU64,
    total: AtomicU64,
    pub stop: AtomicBool,
}

impl Job {
    pub fn progress(&self) -> f32 {
        self.done.load(Ordering::Relaxed) as f32 / self.total.load(Ordering::Relaxed).max(1) as f32
    }

    fn step(&self, bytes: u64) {
        self.done.fetch_add(bytes, Ordering::Relaxed);
    }

    fn stopped(&self) -> bool {
        self.stop.load(Ordering::Relaxed)
    }

    fn copy(&self, from: &mut impl Read, to: &mut impl Write) -> Result<(), String> {
        let mut buf = vec![0; 256 << 10];
        loop {
            if self.stopped() {
                return Err(STOPPED.into());
            }
            match from.read(&mut buf).map_err(|e| e.to_string())? {
                0 => return Ok(()),
                n => {
                    to.write_all(&buf[..n]).map_err(|e| e.to_string())?;
                    self.step(n as u64);
                }
            }
        }
    }
}

/// `name`, then `name (2)`, `name (3)`…, before the extension of a file.
fn numbered(name: &str, n: usize, file: bool) -> String {
    match name.rsplit_once('.').filter(|_| file) {
        _ if n == 1 => name.into(),
        Some((stem, e)) => format!("{stem} ({n}).{e}"),
        None => format!("{name} ({n})"),
    }
}

/// A name from another system as a file name that works on all of them.
fn file_safe(name: &str) -> String {
    let s: String = name.chars().map(|c| if c.is_control() || "/\\:*?\"<>|".contains(c) { '_' } else { c }).collect();
    let s = s.trim().trim_start_matches('.');
    if s.is_empty() { "_".into() } else { s.into() }
}

fn builtin(icon: &str) -> bool {
    icon.starts_with(crate::icons::PREFIX)
}

/// Profile `i` as it goes into a package: files by their name, the SoundFonts that are only the default here
/// named too, nothing that points into the rest of this machine's settings.
fn portable(cfg: &EngineCfg, main: &str, i: usize) -> Profile {
    let mut p = cfg.profiles[i].clone();
    if i == cfg.profile {
        p.groups.clone_from(&cfg.groups);
    }
    let sf = |name: &str| match cfg.sf_index(name) {
        0 => sf_name(main).to_string(),
        k => sf_name(&cfg.extra_soundfonts[k - 1]).to_string(),
    };
    p.sf = sf(&p.sf);
    for g in &mut p.groups {
        if let Some(patch) = &mut g.patch {
            patch.sf = sf(&patch.sf);
        }
        if !builtin(&g.icon) {
            g.icon = sf_name(&g.icon).into();
        }
        g.strip.bus = g.strip.bus.filter(|b| *b == 0); // the other buses are this mixer's own
    }
    p.vst_mut().for_each(|v| v.id = 0);
    p
}

fn fonts_of(p: &Profile) -> impl Iterator<Item = &str> {
    std::iter::once(p.sf.as_str()).chain(p.groups.iter().filter_map(|g| Some(g.patch.as_ref()?.sf.as_str()))).filter(|n| !n.is_empty())
}

/// The SoundFont files the profiles `which` play from, by name, with their sizes (`None` = not there).
pub fn fonts(cfg: &EngineCfg, main: &str, which: &[usize]) -> Vec<(PathBuf, Option<u64>)> {
    let mut names = BTreeMap::new();
    for &i in which {
        for name in fonts_of(&portable(cfg, main, i)) {
            let k = cfg.sf_index(name);
            names.entry(name.to_string()).or_insert_with(|| PathBuf::from(if k == 0 { main } else { &cfg.extra_soundfonts[k - 1] }));
        }
    }
    names.into_values().map(|p| { let size = p.metadata().ok().filter(|m| m.is_file()).map(|m| m.len()); (p, size) }).collect()
}

pub struct Made {
    pub songs: usize,
    pub failed: Vec<String>,
}

/// Write `songs` and the profiles `which` of `cfg` into the package `out`.
pub fn export(db: &Connection, cfg: &EngineCfg, main: &str, songs: &[Song], which: &[usize], out: &Path, job: &Job) -> Result<Made, String> {
    let part = part_of(out);
    let made = write(db, cfg, main, songs, which, &part, job).and_then(|m| std::fs::rename(&part, out).map(|()| m).map_err(|e| format!("{}: {e}", out.display())));
    if made.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    made
}

/// The name a file has until it is whole.
fn part_of(f: &Path) -> PathBuf {
    let mut name = f.file_name().unwrap_or_default().to_os_string();
    name.push(".part");
    f.with_file_name(name)
}

fn write(db: &Connection, cfg: &EngineCfg, main: &str, songs: &[Song], which: &[usize], out: &Path, job: &Job) -> Result<Made, String> {
    let fonts = fonts(cfg, main, which);
    if let Some((p, _)) = fonts.iter().find(|f| f.1.is_none()) {
        return Err(format!("{}: {}", crate::i18n::t("ไม่พบไฟล์"), p.display()));
    }
    let size = |s: &Song| if library::is_media(s) { Path::new(&s.path).metadata().map_or(SMALL, |m| m.len()) } else { SMALL };
    job.total.store(fonts.iter().filter_map(|f| f.1).sum::<u64>() + songs.iter().map(size).sum::<u64>(), Ordering::Relaxed);

    let mut zip = ZipWriter::new(BufWriter::new(File::create(out).map_err(|e| format!("{}: {e}", out.display()))?));
    let packed = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    // sound and video hardly shrink; `large_file`: may be over 4 GB
    let stored = SimpleFileOptions::default().compression_method(CompressionMethod::Stored).large_file(true);
    let fail = |e: zip::result::ZipError| e.to_string();

    for (path, _) in &fonts {
        let mut f = File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
        zip.start_file(format!("SoundFont/{}", sf_name(&path.to_string_lossy())), stored).map_err(fail)?;
        job.copy(&mut f, &mut zip)?;
    }
    let mut profiles = Vec::new();
    let mut icons = HashSet::new();
    for &i in which {
        let mut p = portable(cfg, main, i);
        let from = if i == cfg.profile { &cfg.groups } else { &cfg.profiles[i].groups };
        for (g, from) in p.groups.iter_mut().zip(from) {
            if g.icon.is_empty() || builtin(&g.icon) || icons.contains(&g.icon) {
                continue;
            }
            match std::fs::read(&from.icon) {
                Ok(b) => {
                    zip.start_file(format!("Icons/{}", g.icon), stored).map_err(fail)?;
                    zip.write_all(&b).map_err(|e| e.to_string())?;
                    icons.insert(g.icon.clone());
                }
                Err(_) => g.icon.clear(), // the picture is gone here too
            }
        }
        profiles.push(p);
    }

    let (mut list, mut failed, mut codes) = (Vec::new(), Vec::new(), HashSet::new());
    for song in songs {
        if job.stopped() {
            return Err(STOPPED.into());
        }
        let mut s = song.clone();
        let code = file_safe(&s.code);
        // two songs of the library may have the same code
        s.code = (1..).map(|n| if n == 1 { code.clone() } else { format!("{code}-{n}") }).find(|c| codes.insert(c.to_lowercase())).expect("endless");
        let p = Path::new(&song.path);
        let name = |folder: &str, e: &str| library::layout_in(&s, folder, e).join("/");
        let mut files = Vec::new();
        if library::is_media(song) {
            let all = std::iter::once(("Song", p.to_path_buf())).chain(library::companions(song));
            let opened: Result<Vec<_>, String> = all.map(|(folder, f)| File::open(&f).map(|r| (folder, library::ext(&f), r)).map_err(|e| format!("{}: {e}", f.display()))).collect();
            match opened {
                Err(e) => {
                    failed.push(e);
                    continue;
                }
                Ok(opened) => {
                    for (folder, e, mut f) in opened {
                        let name = name(folder, &e);
                        zip.start_file(&name, stored).map_err(fail)?;
                        job.copy(&mut f, &mut zip)?;
                        files.push((folder.into(), name));
                    }
                }
            }
        } else {
            // a library has songs whose files are damaged
            match library::load(song).and_then(|_| library::song_files(song)) {
                Err(e) => {
                    failed.push(format!("{} {}: {e}", song.code, song.title));
                    continue;
                }
                Ok(all) => {
                    for (data, (folder, e)) in all.iter().zip([("Song", library::ext(p)), ("Lyrics", "lyr".into()), ("Cursor", "cur".into())]) {
                        let name = name(folder, &e);
                        zip.start_file(&name, packed).map_err(fail)?;
                        zip.write_all(data).map_err(|e| e.to_string())?;
                        files.push((folder.into(), name));
                    }
                    job.step(SMALL);
                }
            }
        }
        list.push(PackSong {
            cut: song.cut.or_else(|| library::song_cut(db, &song.path)),
            profile: library::song_profile(db, &song.path),
            genre: genre::chosen(db, &song.path),
            kind: s.kind,
            code: s.code,
            title: s.title,
            artist: s.artist,
            key: s.key,
            files,
        });
    }
    let made = Made { songs: list.len(), failed };
    zip.start_file(MANIFEST, packed.large_file(true)).map_err(fail)?;
    let manifest = Manifest { app: APP.into(), version: VERSION, songs: list, profiles };
    serde_json::to_writer(&mut zip, &manifest).map_err(|e| e.to_string())?;
    let f = zip.finish().map_err(fail)?.into_inner().map_err(|e| e.to_string())?;
    f.sync_all().map_err(|e| e.to_string())?;
    Ok(made)
}

/// How something in a package compares with what is here.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Here {
    New,
    /// The same is here already.
    Same,
    /// Something else has its code or name.
    Other,
}

/// What is in a package and what of it is here, to ask about before installing it.
pub struct Contents {
    pub file: PathBuf,
    /// Compared with what is in this main folder.
    pub home: PathBuf,
    /// Number and bytes of the songs that are `Here::New`, `Same` and `Other`.
    pub songs: [(usize, u64); 3],
    pub profiles: Vec<PackProfile>,
    /// Name, size, and whether it is here.
    pub fonts: Vec<(String, u64, bool)>,
}

pub struct PackProfile {
    pub name: String,
    pub here: Here,
    fonts: HashSet<String>,
}

impl Contents {
    /// Songs and profiles that would be added or replaced, and the bytes to copy.
    pub fn adds(&self, o: &Options) -> (usize, usize, u64) {
        let [new, _, other] = self.songs;
        let other = if o.new_codes { other } else { (0, 0) };
        let add: Vec<_> = self.profiles.iter().filter(|p| p.here == Here::New || p.here == Here::Other && o.profiles != Same::Skip).collect();
        let fonts: u64 = self.fonts.iter().filter(|f| !f.2 && add.iter().any(|p| p.fonts.contains(&f.0))).map(|f| f.1).sum();
        (new.0 + other.0, add.len(), new.1 + other.1 + fonts)
    }
}

fn open(file: &Path) -> Result<(Zip, Manifest), String> {
    let f = File::open(file).map_err(|e| e.to_string())?;
    let not_one = || crate::i18n::t("ไม่ใช่แพ็กเกจของ Ultra Karaoke").to_string();
    let mut zip = ZipArchive::new(BufReader::new(f)).map_err(|_| not_one())?;
    let v: serde_json::Value = serde_json::from_reader(BufReader::new(zip.by_name(MANIFEST).map_err(|_| not_one())?)).map_err(|e| e.to_string())?;
    if v["app"] != APP {
        return Err(not_one());
    }
    if v["version"].as_u64().is_none_or(|n| n > VERSION as u64) {
        return Err(crate::i18n::t("แพ็กเกจนี้สร้างจากรุ่นที่ใหม่กว่า กรุณาอัปเดตโปรแกรมก่อน").into());
    }
    Ok((zip, serde_json::from_value(v).map_err(|e| e.to_string())?))
}

/// Look into a package. Reads the files here that may be the same as those in it.
pub fn read(db: &Connection, cfg: &EngineCfg, main: &str, file: &Path, home: &Path, job: &Job) -> Result<Contents, String> {
    let (mut zip, m) = open(file)?;
    let mut sizes = Vec::new();
    for i in 0..zip.len() {
        let e = zip.by_index_raw(i).map_err(|e| e.to_string())?;
        let name = e.name().map_err(|e| e.to_string())?;
        sizes.extend(name.strip_prefix("SoundFont/").filter(|n| !n.is_empty()).map(|n| (n.to_string(), e.size())));
    }
    job.total.store(m.songs.len() as u64 + 1, Ordering::Relaxed);

    // installed without writing anything, which tells what is new
    let packed: Vec<(String, HashSet<String>)> = m.profiles.iter().map(|p| (p.name.clone(), fonts_of(p).map(str::to_string).collect())).collect();
    let (mut out, mut new_files) = (Installed::default(), Vec::new());
    let names = install_profiles(&mut zip, m.profiles, cfg, main, home, &Options { profiles: Same::Rename, new_codes: true }, None, &mut out, &mut new_files)?;
    let profiles = packed.into_iter().map(|(name, fonts)| {
        let to = names.get(&name).unwrap_or(&name);
        let here = match out.merge.profiles.iter().any(|p| p.name == *to) {
            false => Here::Same,
            true if *to == name => Here::New,
            true => Here::Other,
        };
        PackProfile { name, here, fonts }
    }).collect();
    let fonts = sizes.into_iter().map(|(name, size)| { let here = !out.new_fonts.contains(&name); (name, size, here) }).collect();
    job.step(1);

    let codes = codes_of(&m.songs);
    let mut songs = [(0, 0); 3];
    for s in &m.songs {
        if job.stopped() {
            return Err(STOPPED.into());
        }
        let is = entries(&mut zip, s).unwrap_or_default(); // a damaged one is told of when it is installed
        let here = match find_place(db, s, &is, home, &codes)? {
            Spot::Have(_) => Here::Same,
            Spot::At { renamed: true, .. } => Here::Other,
            Spot::At { .. } => Here::New,
        };
        let of = &mut songs[here as usize];
        *of = (of.0 + 1, of.1 + is.iter().map(|e| e.0).sum::<u64>());
        job.step(1);
    }
    Ok(Contents { file: file.into(), home: home.into(), songs, profiles, fonts })
}

/// What to do with a profile whose name is taken by one that is not the same.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Same {
    Rename,
    Replace,
    Skip,
}

pub struct Options {
    pub profiles: Same,
    /// A song whose code another song has gets a new one; else it is left out.
    pub new_codes: bool,
}

/// Profiles and SoundFonts to add to the settings. The files are in place already.
#[derive(Default)]
pub struct Merge {
    fonts: Vec<String>,
    profiles: Vec<Profile>,
}

impl Merge {
    pub fn is_empty(&self) -> bool {
        self.fonts.is_empty() && self.profiles.is_empty()
    }

    /// Into the settings as they are now: the song playing may have switched the profile meanwhile.
    pub fn apply(self, cfg: &mut EngineCfg, main: &mut String) {
        for f in self.fonts {
            add_font(cfg, main, f);
        }
        for p in self.profiles {
            add_profile(cfg, p);
        }
    }
}

fn add_font(cfg: &mut EngineCfg, main: &mut String, path: String) {
    if main.is_empty() || (sf_name(main) == sf_name(&path) && !Path::new(main).is_file()) {
        *main = path;
    } else if *main != path {
        cfg.add_soundfont(path);
    }
}

/// Add a profile, or put it in place of the one of its name.
fn add_profile(cfg: &mut EngineCfg, mut p: Profile) {
    p.vst_mut().for_each(|v| v.id = vst::new_id());
    match cfg.profiles.iter().position(|x| x.name == p.name) {
        Some(i) => {
            if i == cfg.profile {
                cfg.groups = std::mem::take(&mut p.groups);
            }
            cfg.profiles[i] = p;
        }
        None => cfg.profiles.push(p),
    }
}

#[derive(Default)]
pub struct Installed {
    pub merge: Merge,
    /// Songs added, found here already, and not reached before it was stopped.
    pub songs: usize,
    pub had: usize,
    pub left: usize,
    pub profiles: usize,
    pub fonts: usize,
    /// Those, by their name in the package.
    new_fonts: Vec<String>,
    pub failed: Vec<String>,
    /// Songs left out, and what got another name.
    pub notes: Vec<String>,
}

fn crc_of(f: &Path) -> std::io::Result<u32> {
    let mut r = flate2::CrcReader::new(File::open(f)?);
    std::io::copy(&mut r, &mut std::io::sink())?;
    Ok(r.crc().sum())
}

fn crc(data: &[u8]) -> u32 {
    let mut c = flate2::Crc::new();
    c.update(data);
    c.sum()
}

fn same_file(f: &Path, (size, sum): (u64, u32)) -> bool {
    f.metadata().is_ok_and(|m| m.is_file() && m.len() == size) && crc_of(f).is_ok_and(|c| c == sum)
}

/// Size and checksum of a file in the package.
fn entry(zip: &mut Zip, name: &str) -> Result<(u64, u32), String> {
    let e = zip.by_name(name).map_err(|e| format!("{name}: {e}"))?;
    Ok((e.size(), e.crc32()))
}

/// Unpack a file, which has its name once it is whole (the reader checks it).
fn unpack(zip: &mut Zip, name: &str, to: &Path, job: &Job) -> Result<(), String> {
    let part = part_of(to);
    let mut run = || {
        std::fs::create_dir_all(to.parent().unwrap_or(Path::new("."))).map_err(|e| format!("{}: {e}", to.display()))?;
        let mut from = zip.by_name(name).map_err(|e| format!("{name}: {e}"))?;
        let mut f = File::create(&part).map_err(|e| format!("{}: {e}", to.display()))?;
        job.copy(&mut from, &mut f)?;
        drop(f); // Windows does not rename an open file
        std::fs::rename(&part, to).map_err(|e| format!("{}: {e}", to.display()))
    };
    run().inspect_err(|_| _ = std::fs::remove_file(&part))
}

/// Put a SoundFont or picture of the package in `dir`, unless it is there or in `listed` (files known by
/// their name). Returns where it is, and whether it is new. With no `job` nothing is written.
fn put(zip: &mut Zip, folder: &str, name: &str, dir: &Path, listed: &[&str], job: Option<&Job>) -> Result<(PathBuf, bool), String> {
    let from = format!("{folder}/{name}");
    let is = entry(zip, &from)?;
    let safe = file_safe(name);
    for n in 1.. {
        let name = numbered(&safe, n, true);
        let here = dir.join(&name);
        let there = listed.iter().map(Path::new).find(|p| sf_name(&p.to_string_lossy()) == name && p.is_file());
        if let Some(p) = there.into_iter().chain([here.as_path()]).find(|p| same_file(p, is)) {
            return Ok((p.into(), false));
        }
        if there.is_none() && !here.exists() {
            if let Some(job) = job {
                unpack(zip, &from, &here, job)?;
            }
            return Ok((here, true));
        }
    }
    unreachable!()
}

/// Install a package: files go into `home`, songs into the library; the caller applies `Installed::merge`.
pub fn install(db: &Connection, cfg: &EngineCfg, main: &str, file: &Path, home: &Path, options: &Options, job: &Job) -> Result<Installed, String> {
    let (mut zip, m) = open(file)?;
    let mut total = m.songs.len() as u64 * SMALL;
    for i in 0..zip.len() {
        total += zip.by_index_raw(i).map_or(0, |e| e.size());
    }
    job.total.store(total, Ordering::Relaxed);

    let mut new_files = Vec::new();
    let mut out = Installed::default();
    let names = install_profiles(&mut zip, m.profiles, cfg, main, home, options, Some(job), &mut out, &mut new_files).inspect_err(|_| {
        // nothing of it is in the settings
        for f in new_files {
            let _ = std::fs::remove_file(f);
        }
    })?;
    let known = |name: &str| cfg.profiles.iter().any(|p| p.name == name).then(|| name.to_string());

    let codes = codes_of(&m.songs);
    let songs = m.songs.len();
    for (i, s) in m.songs.into_iter().enumerate() {
        if job.stopped() {
            out.left = songs - i;
            break;
        }
        let label = format!("{} {}", s.code, s.title);
        let profile = names.get(&s.profile).cloned().or_else(|| known(&s.profile));
        match install_song(db, &mut zip, s, profile, home, options, &codes, job) {
            Ok(Done::Added(None)) => out.songs += 1,
            Ok(Done::Added(Some(code))) => {
                out.songs += 1;
                out.notes.push(format!("{label}: {} {code}", crate::i18n::t("รหัสซ้ำ เปลี่ยนเป็น")));
            }
            Ok(Done::Had) => out.had += 1,
            Ok(Done::Skipped) => out.notes.push(format!("{label}: {}", crate::i18n::t("ข้าม รหัสซ้ำกับเพลงอื่น"))),
            Err(e) if e == STOPPED => {
                out.left = songs - i;
                break;
            }
            Err(e) => out.failed.push(format!("{label}: {e}")),
        }
        job.step(SMALL);
    }
    Ok(out)
}

/// Returns the names the package's profiles have here. With no `job` nothing is written.
#[allow(clippy::too_many_arguments)]
fn install_profiles(zip: &mut Zip, profiles: Vec<Profile>, cfg: &EngineCfg, main: &str, home: &Path, options: &Options, job: Option<&Job>, out: &mut Installed, new_files: &mut Vec<PathBuf>) -> Result<HashMap<String, String>, String> {
    use crate::i18n::t;
    // repaired like settings from the disk
    let mut read = EngineCfg::default();
    read.profiles.extend(profiles);
    let mut profiles = read.sanitize().profiles.split_off(1);
    let mut names = HashMap::new();
    profiles.retain(|p| {
        let skip = options.profiles == Same::Skip && cfg.profiles.iter().any(|x| x.name == p.name);
        if skip {
            names.insert(p.name.clone(), p.name.clone());
        }
        !skip
    });

    // as the settings will be
    let (mut cfg, mut main) = (cfg.clone(), main.to_string());
    let needed: std::collections::BTreeSet<String> = profiles.iter().flat_map(fonts_of).map(str::to_string).collect();
    let mut fonts = HashMap::new();
    for name in needed {
        let listed: Vec<&str> = std::iter::once(main.as_str()).chain(cfg.extra_soundfonts.iter().map(String::as_str)).collect();
        let (path, new) = put(zip, "SoundFont", &name, &home.join("SoundFont"), &listed, job)?;
        let is_listed = listed.contains(&path.to_string_lossy().as_ref());
        if new {
            out.fonts += 1;
            out.new_fonts.push(name.clone());
            new_files.push(path.clone());
        }
        let path = path.to_string_lossy().into_owned();
        let here = sf_name(&path).to_string();
        if here != name {
            out.notes.push(format!("{name}: {} {here}", t("ชื่อซ้ำ เปลี่ยนเป็น")));
        }
        if !is_listed {
            add_font(&mut cfg, &mut main, path.clone());
            out.merge.fonts.push(path);
        }
        fonts.insert(name, here);
    }
    let mut icons: HashMap<String, String> = HashMap::new();
    for mut p in profiles {
        for g in &mut p.groups {
            if !g.icon.is_empty() && !builtin(&g.icon) {
                if !icons.contains_key(&g.icon) {
                    let there = zip.index_for_name(&format!("Icons/{}", g.icon)).is_some();
                    let path = if there {
                        let (path, new) = put(zip, "Icons", &g.icon, &home.join("Icons"), &[], job)?;
                        if new {
                            new_files.push(path.clone());
                        }
                        path.to_string_lossy().into_owned()
                    } else {
                        String::new()
                    };
                    icons.insert(g.icon.clone(), path);
                }
                g.icon.clone_from(&icons[&g.icon]);
            }
            if let Some(patch) = &mut g.patch
                && let Some(n) = fonts.get(&patch.sf)
            {
                patch.sf.clone_from(n);
            }
        }
        if let Some(n) = fonts.get(&p.sf) {
            p.sf.clone_from(n);
        }
        let mut plugins = std::collections::BTreeSet::new();
        for v in p.vst_mut() {
            v.id = 0; // to compare; `add_profile` gives them new ones
            if !Path::new(&v.path).exists() {
                plugins.insert(v.name.clone());
            }
        }
        out.notes.extend(plugins.iter().map(|v| format!("{}: {} {v}", p.name, t("ไม่พบปลั๊กอิน"))));
        let mut as_exported = p.clone();
        as_exported.groups.iter_mut().filter(|g| !builtin(&g.icon)).for_each(|g| g.icon = sf_name(&g.icon).into());
        let original = p.name.clone();
        for n in 1.. {
            p.name = numbered(&original, n, false);
            as_exported.name.clone_from(&p.name);
            let there = cfg.profiles.iter().position(|x| x.name == p.name);
            if there.is_some_and(|i| portable(&cfg, &main, i) == as_exported) {
                break;
            }
            if there.is_none() || options.profiles == Same::Replace {
                if n > 1 {
                    out.notes.push(format!("{original}: {} {}", t("ชื่อซ้ำ เปลี่ยนเป็น"), p.name));
                }
                add_profile(&mut cfg, p.clone());
                out.merge.profiles.push(p.clone());
                out.profiles += 1;
                break;
            }
        }
        names.insert(original, p.name);
    }
    Ok(names)
}

enum Done {
    /// Under this code, if not its own.
    Added(Option<String>),
    Had,
    Skipped,
}

/// Codes in lower case, which a song that needs a new one leaves to their own songs.
fn codes_of(songs: &[PackSong]) -> HashSet<String> {
    songs.iter().map(|s| s.code.to_lowercase()).collect()
}

fn entries(zip: &mut Zip, s: &PackSong) -> Result<Vec<(u64, u32)>, String> {
    s.files.iter().map(|f| entry(zip, &f.1)).collect()
}

enum Spot {
    /// It is in the library, in this file.
    Have(String),
    /// Where it can go; `whole` = its files are there without being in the library.
    At { song: Song, whole: bool, renamed: bool },
}

/// A song of the package, whose files have the sizes and checksums `is`, in the library or a free place for it.
fn find_place(db: &Connection, s: &PackSong, is: &[(u64, u32)], home: &Path, codes: &HashSet<String>) -> Result<Spot, String> {
    let same = |song: &Song| {
        if song.kind != s.kind || is.is_empty() {
            false
        } else if library::is_media(song) {
            same_file(Path::new(&song.path), is[0])
        } else {
            // the lyrics too: a corrected song is another one
            library::song_files(song).is_ok_and(|f| f.len() == is.len() && f.iter().zip(is).all(|(f, is)| (f.len() as u64, crc(f)) == *is))
        }
    };
    let mut song = Song { kind: s.kind.clone(), title: s.title.clone(), artist: s.artist.clone(), key: s.key.clone(), ..Default::default() };
    let code = if library::valid_code(&s.code) { s.code.clone() } else { file_safe(&s.code) };
    let e = s.files.first().map(|f| library::ext(Path::new(&f.1))).unwrap_or_default();
    let with_code = |code: &str| -> rusqlite::Result<Vec<Song>> {
        let mut q = db.prepare_cached("SELECT kind, path, at FROM songs WHERE code = ? COLLATE NOCASE")?;
        q.query_map([code], |r| Ok(Song { kind: r.get(0)?, path: r.get(1)?, at: r.get(2)?, ..Default::default() }))?.collect()
    };
    let fail = |e: rusqlite::Error| e.to_string();
    // `export` numbers songs of one code: here it may have the code without the number
    if let Some((base, _)) = code.rsplit_once('-').filter(|(_, n)| n.parse::<u32>().is_ok())
        && let Some(have) = with_code(base).map_err(fail)?.iter().find(|x| same(x))
    {
        return Ok(Spot::Have(have.path.clone()));
    }
    for n in 1.. {
        song.code = if n == 1 { code.clone() } else { format!("{code}-{n}") };
        let there = with_code(&song.code).map_err(fail)?;
        if let Some(have) = there.iter().find(|x| same(x)) {
            return Ok(Spot::Have(have.path.clone()));
        }
        if !there.is_empty() || n > 1 && codes.contains(&song.code.to_lowercase()) {
            continue;
        }
        let dest = place_of(home, &song, "Song", &e);
        song.path = dest.to_string_lossy().into_owned();
        let on_disk = library::taken(&song, &dest);
        let whole = on_disk && dest.is_file() && same(&song);
        if !on_disk || whole {
            return Ok(Spot::At { song, whole, renamed: n > 1 });
        }
    }
    unreachable!()
}

fn place_of(home: &Path, song: &Song, folder: &str, e: &str) -> PathBuf {
    library::layout_in(song, folder, e).iter().fold(home.to_path_buf(), |dir, part| dir.join(part))
}

#[allow(clippy::too_many_arguments)]
fn install_song(db: &Connection, zip: &mut Zip, s: PackSong, profile: Option<String>, home: &Path, options: &Options, codes: &HashSet<String>, job: &Job) -> Result<Done, String> {
    let bad = || crate::i18n::t("ข้อมูลเพลงในแพ็กเกจไม่ถูกต้อง").to_string();
    let e = |name: &str| library::ext(Path::new(name));
    let main = s.files.first().filter(|f| f.0 == "Song").ok_or_else(bad)?.1.clone();
    let fits = match s.kind.as_str() {
        "EMK" => e(&main) == "emk",
        "NCN" => matches!(e(&main).as_str(), "mid" | "midi"),
        "KAR" => matches!(e(&main).as_str(), "mid" | "midi" | "kar"),
        k => library::media_kind(Path::new(&main)) == Some(k),
    };
    let companion = |(folder, name): &(String, String)| match folder.as_str() {
        "Lyrics" => e(name) == "lyr",
        "Cursor" => e(name) == "cur",
        "Vocal" => library::media_kind(Path::new(name)) == Some("MP3"),
        _ => false,
    };
    if !fits || !s.files[1..].iter().all(companion) {
        return Err(bad());
    }
    let is = entries(zip, &s)?;
    let fail = |e: rusqlite::Error| e.to_string();
    let (song, whole) = match find_place(db, &s, &is, home, codes)? {
        Spot::Have(path) => {
            link(db, &path, &s, profile.as_deref()).map_err(fail)?;
            return Ok(Done::Had);
        }
        Spot::At { renamed: true, .. } if !options.new_codes => return Ok(Done::Skipped),
        Spot::At { song, whole, .. } => (song, whole),
    };
    let mut written = Vec::new();
    let mut run = || {
        if !whole {
            // the song last: without it the others are nothing
            for (folder, name) in s.files.iter().rev() {
                let to = place_of(home, &song, folder, &e(name));
                unpack(zip, name, &to, job)?;
                written.push(to);
            }
        }
        let file = library::song_of(Path::new(&song.path)).ok_or_else(bad)?;
        let tx = db.unchecked_transaction().map_err(fail)?; // one write to the disk instead of many
        library::add_song(&tx, &song, &Place::Keep)?;
        // a scan reads the names from the file
        if (&file.title, &file.artist, &file.key) != (&s.title, &s.artist, &s.key) {
            library::edit_song(&tx, &song.path, &s.title, &s.artist, &s.key).map_err(fail)?;
        }
        link(&tx, &song.path, &s, profile.as_deref()).map_err(fail)?;
        tx.commit().map_err(fail)
    };
    let r: Result<(), String> = run();
    if let Err(e) = r {
        for f in written {
            let _ = std::fs::remove_file(f);
        }
        return Err(e);
    }
    Ok(Done::Added((song.code != s.code).then_some(song.code)))
}

/// What was set for the song elsewhere, where nothing is set for it here.
fn link(db: &Connection, path: &str, s: &PackSong, profile: Option<&str>) -> rusqlite::Result<()> {
    if let Some((a, b)) = s.cut.filter(|(a, b)| a < b)
        && library::song_cut(db, path).is_none()
    {
        library::set_song_cut(db, path, Some((a, b)))?;
    }
    if let Some(p) = profile
        && library::song_profile(db, path).is_empty()
    {
        library::set_song_profile(db, path, p);
    }
    if let Some(g) = s.genre.as_deref().filter(|g| g.is_empty() || genre::GENRES.iter().any(|x| x.0 == *g))
        && genre::chosen(db, path).is_none()
    {
        genre::choose(db, path, Some(g))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::{InstGroup, Patch};

    const MID: &[u8] = b"MThd\0\0\0\x06\0\0\0\x01\0\x60MTrk\0\0\0\x11\0\xff\x05\x02la\0\x90\x3c\x40\x60\x80\x3c\0\0\xff\x2f\0";

    struct Machine {
        dir: PathBuf,
        db: Connection,
        cfg: EngineCfg,
        main: String,
    }

    impl Machine {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("uk-package-{}-{name}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            library::make_layout(&dir);
            Machine { db: library::open(Path::new(":memory:")).unwrap(), cfg: EngineCfg::default(), main: String::new(), dir }
        }

        fn file(&self, name: &str, data: &[u8]) -> String {
            let f = self.dir.join(name);
            std::fs::create_dir_all(f.parent().unwrap()).unwrap();
            std::fs::write(&f, data).unwrap();
            f.to_string_lossy().into_owned()
        }

        /// A MIDI song with lyrics of its own, in the library.
        fn song(&self, code: &str, title: &str, note: u8) -> Song {
            let mut mid = MID.to_vec();
            mid[31] = note;
            let song = Song { kind: "KAR".into(), code: code.into(), title: title.into(), artist: "ศิลปิน".into(), path: self.file(&format!("own/{title}.kar"), &mid), ..Default::default() };
            library::add_song(&self.db, &song, &Place::Keep).unwrap().unwrap();
            library::edit_song(&self.db, &song.path, title, &song.artist, "").unwrap();
            song
        }

        fn install(&mut self, file: &Path, profiles: Same, new_codes: bool) -> Installed {
            let mut r = install(&self.db, &self.cfg, &self.main, file, &self.dir, &Options { profiles, new_codes }, &Job::default()).unwrap();
            std::mem::take(&mut r.merge).apply(&mut self.cfg, &mut self.main);
            assert!(r.failed.is_empty(), "{:?}", r.failed);
            r
        }

        fn by_code(&self, code: &str) -> Song {
            library::search(&self.db, code, library::Mode::Code, 9).into_iter().find(|s| s.code == code).unwrap()
        }

        fn names(&self) -> Vec<&str> {
            self.cfg.profiles.iter().map(|p| p.name.as_str()).collect()
        }
    }

    impl Drop for Machine {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    #[test]
    fn pack_and_merge() {
        let mut a = Machine::new("a");
        a.main = a.file("fonts/main.sf2", b"main font");
        a.cfg.extra_soundfonts = vec![a.file("fonts/live.sf2", b"live font"), a.file("fonts/unused.sf2", b"unused")];
        a.cfg.add_profile("ดนตรีสด".into());
        a.cfg.profiles[1].sf = "live.sf2".into();
        a.cfg.profiles[1].gain = 1.25;
        a.cfg.groups = vec![
            InstGroup { name: "g".into(), icon: a.file("pics/face.png", b"png"), members: vec![1], ..Default::default() },
            InstGroup { name: "h".into(), members: vec![2], patch: Some(Patch { sf: String::new(), preset: Some((0, 5)), name: "x".into() }), ..Default::default() },
        ];
        a.cfg.groups[1].strip.bus = Some(2);
        let songs = [a.song("K1", "หนึ่ง", 60), a.song("K2", "สอง", 61)];
        library::set_song_cut(&a.db, &songs[0].path, Some((4, 20))).unwrap();
        library::set_song_profile(&a.db, &songs[0].path, "ดนตรีสด");
        let out = a.dir.join("p.ukpack");
        let made = export(&a.db, &a.cfg, &a.main, &songs, &[1], &out, &Job::default()).unwrap();
        assert_eq!((made.songs, made.failed.len()), (2, 0));

        // the other machine has a font of that name with other sound, another song K1, and song K2 under its code
        let mut b = Machine::new("b");
        b.main = b.file("SoundFont/live.sf2", b"other font");
        b.song("K1", "คนละเพลง", 70);
        b.song("K2", "สอง", 61);
        let look = |b: &Machine| {
            let c = read(&b.db, &b.cfg, &b.main, &out, &b.dir, &Job::default()).unwrap();
            (c.songs.map(|s| s.0), c.profiles[0].here, c.fonts.iter().filter(|f| !f.2).count(), c.adds(&Options { profiles: Same::Skip, new_codes: false }))
        };
        let (songs, here, fonts, adds) = look(&b);
        assert_eq!((songs, here, fonts, adds), ([0, 1, 1], Here::New, 2, (0, 1, 18)));
        assert_eq!(std::fs::read_dir(b.dir.join("SoundFont")).unwrap().count(), 1); // nothing is written
        let r = b.install(&out, Same::Rename, true);
        assert_eq!((r.songs, r.had, r.profiles, r.fonts), (1, 1, 1, 2));
        assert_eq!(b.names(), [crate::engine::DEFAULT_PROFILE, "ดนตรีสด"]);
        let p = &b.cfg.profiles[1];
        assert_eq!((p.sf.as_str(), p.gain, p.groups[1].patch.as_ref().unwrap().sf.as_str(), p.groups[1].strip.bus), ("live (2).sf2", 1.25, "main.sf2", None));
        assert_eq!(std::fs::read(&p.groups[0].icon).unwrap(), b"png");
        assert_eq!(std::fs::read(&b.main).unwrap(), b"other font");
        assert_eq!(b.cfg.extra_soundfonts.len(), 2);
        assert!(b.cfg.extra_soundfonts.iter().all(|f| Path::new(f).starts_with(b.dir.join("SoundFont")) && Path::new(f).is_file()));
        let s = b.by_code("K1-2");
        assert_eq!((s.title.as_str(), s.artist.as_str(), library::song_cut(&b.db, &s.path), library::song_profile(&b.db, &s.path).as_str()), ("หนึ่ง", "ศิลปิน", Some((4, 20)), "ดนตรีสด"));
        assert!(library::load(&s).is_ok() && Path::new(&s.path).starts_with(b.dir.join("Songs")));

        // names and codes stay after a rescan
        let progress = std::sync::atomic::AtomicUsize::new(0);
        library::scan(&mut b.db, &[library::home_songs(&b.dir)], &progress).unwrap();
        assert_eq!(b.by_code("K1-2").title, "หนึ่ง");

        // once more: nothing is new
        assert_eq!(look(&b), ([0, 2, 0], Here::Same, 0, (0, 0, 0)));
        let r = b.install(&out, Same::Rename, true);
        assert_eq!((r.songs, r.had, r.profiles, r.fonts, r.merge.is_empty()), (0, 2, 0, 0, true));

        // changed here since: under a new name, kept, or replaced also while it is in use
        b.cfg.set_profile(1);
        b.cfg.groups[0].strip.gain = 0.5;
        assert_eq!(look(&b), ([0, 2, 0], Here::Other, 0, (0, 0, 0)));
        let r = b.install(&out, Same::Skip, true);
        assert_eq!((r.profiles, b.cfg.groups[0].strip.gain), (0, 0.5));
        b.install(&out, Same::Rename, true);
        assert_eq!(b.names()[1..], ["ดนตรีสด", "ดนตรีสด (2)"]);
        b.install(&out, Same::Replace, true);
        assert_eq!((b.cfg.groups[0].strip.gain, b.cfg.groups.len(), b.names().len()), (1.0, 2, 3));

        // a machine with nothing: its first SoundFont becomes the default
        let mut c = Machine::new("c");
        c.song("K1", "คนละเพลง", 70);
        let r = c.install(&out, Same::Rename, false);
        assert_eq!((r.songs, r.notes.len(), r.fonts), (1, 1, 2));
        assert!(Path::new(&c.main).is_file() && c.cfg.extra_soundfonts.len() == 1);
    }

    /// A new code is not one that another song of the package has.
    #[test]
    fn codes_of_the_package() {
        let a = Machine::new("f");
        let songs = [a.song("K1", "หนึ่ง", 60), a.song("K1-2", "สอง", 61)];
        let out = a.dir.join("p.ukpack");
        export(&a.db, &a.cfg, "", &songs, &[], &out, &Job::default()).unwrap();
        // two songs of one code are both found where they come from
        let mut d = Machine::new("h");
        let twice = [d.song("K1", "หนึ่ง", 60), d.song("K1", "สอง", 61)];
        let both = d.dir.join("p.ukpack");
        export(&d.db, &d.cfg, "", &twice, &[], &both, &Job::default()).unwrap();
        assert_eq!(d.install(&both, Same::Rename, true).had, 2);

        let mut b = Machine::new("g");
        b.song("K1", "คนละเพลง", 70);
        for (songs, had) in [(2, 0), (0, 2)] {
            let r = b.install(&out, Same::Rename, true);
            assert_eq!((r.songs, r.had), (songs, had));
        }
        assert_eq!((b.by_code("K1-2").title.as_str(), b.by_code("K1-3").title.as_str()), ("สอง", "หนึ่ง"));
    }

    #[test]
    fn stopped_or_broken() {
        let mut a = Machine::new("d");
        a.main = a.file("fonts/main.sf2", &[7; 5000]);
        let song = a.song("K1", "หนึ่ง", 60);
        let out = a.dir.join("p.ukpack");
        let stop = Job { stop: true.into(), ..Default::default() };
        assert!(export(&a.db, &a.cfg, &a.main, std::slice::from_ref(&song), &[0], &out, &stop).is_err_and(|e| e == STOPPED));
        assert!(!out.exists() && !part_of(&out).exists());
        export(&a.db, &a.cfg, &a.main, &[song], &[0], &out, &Job::default()).unwrap();

        // a damaged SoundFont: nothing of the package stays
        let mut bytes = std::fs::read(&out).unwrap();
        let at = bytes.windows(9).position(|w| w == [7; 9]).unwrap();
        bytes[at + 100] = 8;
        std::fs::write(&out, bytes).unwrap();
        let b = Machine::new("e");
        assert!(install(&b.db, &b.cfg, "", &out, &b.dir, &Options { profiles: Same::Rename, new_codes: true }, &Job::default()).is_err());
        assert_eq!(std::fs::read_dir(b.dir.join("SoundFont")).unwrap().count(), 0);
        assert!(read(&b.db, &b.cfg, "", Path::new(&a.main), &b.dir, &Job::default()).is_err());
    }

    /// `UK_PACK_DB=<copy of library.db> cargo test pack_real -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn pack_real() {
        let db = library::open(Path::new(&std::env::var("UK_PACK_DB").unwrap())).unwrap();
        let (cfg, main) = (crate::prefs::Prefs::load(&db).engine, library::get_setting(&db, "soundfont"));
        let songs = library::sample_midi(&db, 100);
        let songs: Vec<Song> = songs.iter().flat_map(|s| {
            let code: String = db.query_row("SELECT code FROM songs WHERE path = ?", [&s.path], |r| r.get(0)).unwrap();
            library::search(&db, &code, library::Mode::Code, 1)
        }).collect();
        let mut b = Machine::new("real");
        let out = b.dir.join("real.ukpack");
        let t = std::time::Instant::now();
        let all: Vec<usize> = (0..cfg.profiles.len()).collect();
        let made = export(&db, &cfg, &main, &songs, &all, &out, &Job::default()).unwrap();
        println!("export {} songs, failed {:?}, {} MB, {:?}", made.songs, made.failed, out.metadata().unwrap().len() / 1_000_000, t.elapsed());
        for _ in 0..2 {
            let t = std::time::Instant::now();
            let r = b.install(&out, Same::Rename, true);
            println!("install: {} songs, {} had, {} profiles, {} fonts, {:?}, {:?}", r.songs, r.had, r.profiles, r.fonts, r.notes, t.elapsed());
        }
        println!("{:?}\n{} {:?}", b.names(), b.main, b.cfg.extra_soundfonts);
        assert!(library::search(&b.db, "", library::Mode::All, 9999).iter().all(|s| library::load(s).is_ok()));
    }
}
