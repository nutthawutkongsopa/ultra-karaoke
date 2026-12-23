//! The project file (`.ukproj`): unfinished work, to carry on later. Separated tracks sit in
//! `<file>.files/` beside it, since the working copies are temporary.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

pub const EXT: &str = "ukproj";

#[derive(Serialize, Deserialize, Default, PartialEq, Debug)]
pub struct Work {
    /// The song that was opened.
    pub source: PathBuf,
    /// Library root to export into.
    pub root: String,
    pub code: String,
    pub title: String,
    pub artist: String,
    pub key: String,
    /// Lyrics, with the `|` word marks.
    pub text: String,
    /// Start and end of every word, negative while not timed.
    pub times: Vec<(f64, f64)>,
    /// MIDI melody channel, 0-based.
    pub channel: usize,
    /// The tracks in `.files/` come from vocal removal.
    pub separated: bool,
}

pub fn is(path: &Path) -> bool {
    path.extension().is_some_and(|e| e.eq_ignore_ascii_case(EXT))
}

/// Where the instrumental and vocal tracks of a project are kept.
pub fn tracks(path: &Path) -> (PathBuf, PathBuf) {
    let mut dir = path.as_os_str().to_owned();
    dir.push(".files");
    let dir = PathBuf::from(dir);
    (dir.join("instrumental.mp3"), dir.join("vocals.mp3"))
}

pub fn write(path: &Path, work: &Work, stems: Option<&(PathBuf, PathBuf)>) -> Result<(), String> {
    let fail = |p: &Path, e: std::io::Error| format!("{}: {e}", p.display());
    if let Some((inst, voc)) = stems {
        let to = tracks(path);
        std::fs::create_dir_all(to.0.parent().expect("has a folder")).map_err(|e| fail(&to.0, e))?;
        for (from, to) in [(inst, &to.0), (voc, &to.1)] {
            std::fs::copy(from, to).map_err(|e| fail(to, e))?;
        }
    }
    // written beside and renamed: a failed save keeps the last good one
    let part = path.with_extension("part");
    let json = serde_json::to_vec_pretty(work).map_err(|e| e.to_string())?;
    std::fs::write(&part, json).and_then(|()| std::fs::rename(&part, path)).map_err(|e| fail(path, e))
}

pub fn read(path: &Path) -> Result<Work, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let work: Work = serde_json::from_slice(&bytes).map_err(|e| format!("ไฟล์โปรเจกต์เสีย: {e}"))?;
    if !work.source.is_file() {
        return Err(format!("ไม่พบไฟล์เพลงต้นฉบับ: {}", work.source.display()));
    }
    Ok(work)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_with_tracks() {
        let dir = std::env::temp_dir().join(format!("uk-work-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let source = dir.join("a.mp3");
        std::fs::write(&source, b"song").unwrap();
        let path = dir.join("a.ukproj");
        let work = Work { source: source.clone(), text: "ฝน|ตก".into(), times: vec![(1.0, 2.0), (-1.0, -1.0)], separated: true, ..Default::default() };
        write(&path, &work, Some(&(source.clone(), source.clone()))).unwrap();
        assert_eq!(read(&path).unwrap(), work);
        assert_eq!(std::fs::read(tracks(&path).1).unwrap(), b"song");
        std::fs::remove_file(&source).unwrap();
        assert!(read(&path).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
