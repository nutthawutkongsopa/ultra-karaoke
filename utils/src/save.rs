//! Putting a finished song into the player's folders and library, or its three files into a folder.

use crate::models::Progress;
use crate::project::{self, Info, Kind};
use crate::{audio, data_dir, library};
use std::path::{Path, PathBuf};

/// Where an export goes.
#[derive(Clone)]
pub enum Dest {
    /// The player's folder layout under the root, and into its library.
    Library,
    /// Song, `.lyr` and `.cur` side by side in a folder.
    Files(PathBuf),
}

fn target(dest: &Dest, root: &Path, kind: Kind, folder: &str, code: &str, ext: &str) -> PathBuf {
    match dest {
        Dest::Library => project::target(root, kind, folder, code, ext),
        Dest::Files(dir) => dir.join(format!("{code}.{ext}")),
    }
}

/// The next free code of a template (`YT#####`). `None` if it cannot be used.
pub fn next_code(template: &str, root: &Path, kind: Kind, dest: &Dest) -> Option<String> {
    // without a library only the files count
    let db = library::open(&data_dir().join("library.db")).or_else(|_| rusqlite::Connection::open_in_memory().map_err(|e| e.to_string())).ok()?;
    let exts: &[&str] = match kind {
        Kind::Audio => &crate::media::AUDIO_EXTS,
        Kind::Video => &crate::media::VIDEO_EXTS,
        Kind::Midi => &["mid"],
    };
    let free = |code: &str| !target(dest, root, kind, "Lyrics", code, "lyr").exists() && !exts.iter().any(|e| target(dest, root, kind, "Song", code, e).exists());
    Some(crate::codes::Codes::new(&db, template, &Default::default())?.next(free))
}

fn same(a: &Path, b: &Path) -> bool {
    a.canonicalize().ok().is_some_and(|a| b.canonicalize().ok() == Some(a))
}

/// A song on its way to its files.
pub struct Save {
    input: PathBuf,
    kind: Kind,
    code: String,
    library: bool,
    ext: String,
    song_ext: String,
    pub song: PathBuf,
    pub vocal: PathBuf,
    lyr: PathBuf,
    cur: PathBuf,
    /// Instrumental and vocals, when the vocals were removed.
    stems: Option<(PathBuf, PathBuf)>,
    /// A vocal track the song had before, and where it goes.
    carried: Option<(PathBuf, PathBuf)>,
}

impl Save {
    /// `stems`: the song's instrumental and vocal tracks; `separated`: they come from vocal removal.
    pub fn new(input: &Path, kind: Kind, code: &str, root: &Path, dest: &Dest, stems: Option<&(PathBuf, PathBuf)>, separated: bool) -> Self {
        let ext = input.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
        let song_ext = match kind {
            Kind::Midi => "mid".to_string(),
            Kind::Audio if separated || ext == "wav" => "mp3".to_string(),
            // containers that cannot take an mp3 track move to mkv
            Kind::Video if separated && !["mp4", "mkv", "mov", "avi", "mpg", "mpeg"].contains(&ext.as_str()) => "mkv".to_string(),
            _ => ext.clone(),
        };
        let file = |folder: &str, ext: &str| target(dest, root, kind, folder, code, ext);
        // the three files of an export have no place for the vocal track
        let library = matches!(dest, Dest::Library);
        let carried = stems.filter(|_| !separated).map(|s| {
            let ext = s.1.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
            (s.1.clone(), file("Vocal", &ext))
        });
        Save {
            input: input.into(),
            kind,
            code: code.into(),
            library,
            song: file("Song", &song_ext),
            vocal: file("Vocal", "mp3"),
            lyr: file("Lyrics", "lyr"),
            cur: file("Cursor", "cur"),
            ext,
            song_ext,
            stems: stems.cloned().filter(|_| separated),
            carried: carried.filter(|(from, to)| library && !same(from, to)),
        }
    }

    /// The files already there that `write` replaces.
    pub fn replaces(&self) -> Vec<String> {
        [Some(&self.song).filter(|s| self.stems.is_some() || !same(&self.input, s)), self.stems.as_ref().filter(|_| self.library).map(|_| &self.vocal), self.carried.as_ref().map(|c| &c.1), Some(&self.lyr), Some(&self.cur)]
            .into_iter()
            .flatten()
            .filter(|p| p.exists())
            .map(|p| p.display().to_string())
            .collect()
    }

    /// Whether the song that was opened becomes the instrumental.
    pub fn overwrites_input(&self) -> bool {
        self.library && self.stems.is_some() && same(&self.input, &self.song)
    }

    /// `lyr` and `cur`: what `project::encode` made.
    pub fn write(&self, info: &Info, lyr: &[u8], cur: &[u8], progress: Progress) -> Result<(), String> {
        progress("กำลังบันทึก", 0.5);
        let Save { input, song, vocal, .. } = self;
        let mkdir = |p: &Path| std::fs::create_dir_all(p.parent().expect("has a folder")).map_err(|e| e.to_string());
        let copy = |from: &Path, to: &Path| {
            mkdir(to)?;
            std::fs::copy(from, to).map(drop).map_err(|e| format!("{}: {e}", to.display()))
        };
        let write = |to: &Path, data: &[u8]| {
            mkdir(to)?;
            std::fs::write(to, data).map_err(|e| format!("{}: {e}", to.display()))
        };
        match (&self.stems, self.kind) {
            (Some((inst, voc)), Kind::Video) => {
                mkdir(song)?;
                // written beside and renamed: the source may be the target itself
                let part = song.with_extension(format!("part.{}", self.song_ext));
                audio::replace_audio(input, inst, &part)?;
                std::fs::rename(&part, song).map_err(|e| e.to_string())?;
                if self.library {
                    copy(voc, vocal)?;
                }
            }
            (Some((inst, voc)), _) => {
                copy(inst, song)?;
                if self.library {
                    copy(voc, vocal)?;
                }
            }
            (None, _) if same(input, song) => {}
            (None, Kind::Audio) if self.ext == "wav" => {
                mkdir(song)?;
                audio::encode(&audio::decode(input, 44100, 2)?, song)?;
            }
            (None, _) => copy(input, song)?,
        }
        if let Some((from, to)) = &self.carried {
            copy(from, to)?;
        }
        write(&self.lyr, lyr)?;
        write(&self.cur, cur)?;
        if self.library {
            let kind = match self.kind {
                Kind::Audio => "MP3",
                Kind::Video => "VIDEO",
                Kind::Midi => "NCN",
            };
            let entry = library::Song { kind: kind.into(), code: self.code.clone(), title: info.title.clone(), artist: info.artist.clone(), key: info.key.clone(), path: song.to_string_lossy().into_owned() };
            library::add(&data_dir().join("library.db"), &entry)?;
        }
        Ok(())
    }
}
