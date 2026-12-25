//! "Check for updates" against GitHub Releases (replaces HandyKaraoke's WinSparkle).
//! Installs a new release over the running program when the user agrees.

use std::path::{Path, PathBuf};

pub const REPO: &str = "nutthawutkongsopa/ultra-karaoke";
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

pub fn releases_page() -> String {
    format!("https://github.com/{REPO}/releases")
}

/// `1.10.0` > `1.9.3`; a leading `v` and pre-release suffixes are ignored.
pub fn newer(remote: &str, local: &str) -> bool {
    let parse = |v: &str| -> Vec<u64> {
        v.trim_start_matches(['v', 'V']).split(['.', '-', '+']).take(3).map(|x| x.parse().unwrap_or(0)).collect()
    };
    parse(remote) > parse(local)
}

/// The player's file name on this system.
const EXE: &str = if cfg!(windows) { "ultra-karaoke.exe" } else { "ultra-karaoke" };

#[derive(Clone)]
pub struct Release {
    pub tag: String,
    /// Release page.
    pub url: String,
    /// Archives to install: the player, plus Utils and Video when they are installed too.
    archives: Vec<String>,
}

fn exe_dir() -> Result<PathBuf, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    Ok(exe.parent().ok_or("no program folder")?.to_path_buf())
}

/// Work folder inside the program folder, so files move into place on the same disk.
fn staging(dir: &Path) -> PathBuf {
    dir.join(".ultra-karaoke-update")
}

/// Ask GitHub for the latest release, `None` = up to date (blocking; run it off the UI thread).
pub fn check() -> Result<Option<Release>, String> {
    let url = format!("https://api.github.com/repos/{REPO}/releases/latest");
    let mut resp = ureq::get(&url)
        .header("User-Agent", "ultra-karaoke-update-check")
        .header("Accept", "application/vnd.github+json")
        .call()
        .map_err(|e| match e {
            ureq::Error::StatusCode(404) => "no published release yet".to_string(),
            e => e.to_string(),
        })?;
    let body = resp.body_mut().read_to_string().map_err(|e| e.to_string())?;
    let v: serde_json::Value = serde_json::from_str(&body).map_err(|e| e.to_string())?;
    let has_tools = exe_dir()?.join(EXE.replace("karaoke", "karaoke-utils")).exists();
    parse_release(&v, has_tools)
}

fn parse_release(v: &serde_json::Value, has_tools: bool) -> Result<Option<Release>, String> {
    let tag = v["tag_name"].as_str().ok_or("no tag in release")?.to_string();
    if !newer(&tag, VERSION) {
        return Ok(None);
    }
    let ext = if cfg!(windows) { "zip" } else { "tar.gz" };
    let mut archives = Vec::new();
    for app in ["ultra-karaoke", "ultra-karaoke-tools"].into_iter().take(1 + has_tools as usize) {
        let name = format!("{app}-{}-{}.{ext}", std::env::consts::OS, std::env::consts::ARCH);
        // CI attaches the archives one by one, so a fresh release can miss some for a few minutes
        let asset = v["assets"].as_array().into_iter().flatten().find(|a| a["name"] == name.as_str());
        archives.push(asset.and_then(|a| a["browser_download_url"].as_str()).ok_or(format!("{tag}: no {name} yet"))?.to_string());
    }
    Ok(Some(Release { url: v["html_url"].as_str().map_or_else(releases_page, str::to_string), tag, archives }))
}

/// Download a release and put it in place of the running program (blocking).
/// Returns the program to start; the running copy is not affected.
pub fn install(rel: &Release) -> Result<PathBuf, String> {
    let dir = exe_dir()?;
    install_into(&dir, rel)?;
    // install.ps1 puts the uninstaller next to the program: keep the version in Settings > Apps right
    #[cfg(windows)]
    if dir.join("uninstall.ps1").exists() {
        let key = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\UltraKaraoke";
        let _ = system_tool("reg").args(["add", key, "/v", "DisplayVersion", "/d", rel.tag.trim_start_matches('v'), "/f"]).status();
    }
    Ok(dir.join(EXE))
}

fn install_into(dir: &Path, rel: &Release) -> Result<(), String> {
    let work = staging(dir);
    let _ = std::fs::remove_dir_all(&work);
    let r = fetch_and_swap(dir, &work, rel);
    let _ = std::fs::remove_dir_all(&work); // Windows keeps the running exe in there until `clean_up`
    r
}

fn fetch_and_swap(dir: &Path, work: &Path, rel: &Release) -> Result<(), String> {
    let (new, old, archive) = (work.join("new"), work.join("old"), work.join("archive"));
    for d in [&new, &old] {
        std::fs::create_dir_all(d).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    for url in &rel.archives {
        let mut resp = ureq::get(url).header("User-Agent", "ultra-karaoke-update-check").call().map_err(|e| e.to_string())?;
        let mut file = std::fs::File::create(&archive).map_err(|e| e.to_string())?;
        std::io::copy(&mut resp.body_mut().as_reader(), &mut file).map_err(|e| e.to_string())?;
        drop(file);
        // Windows 10+ ships bsdtar, which also reads zip
        let ok = system_tool("tar").arg("-xf").arg(&archive).arg("-C").arg(&new).status().map_err(|e| format!("tar: {e}"))?;
        if !ok.success() {
            return Err(format!("tar: {ok}"));
        }
    }
    if !new.join(EXE).exists() {
        return Err(format!("no {EXE} in the download"));
    }
    swap_in(&new, &old, dir).map_err(|e| e.to_string())
}

/// Move the files of `new` into `dir` and the ones they replace into `old`; all or nothing.
/// Moving works while the program runs, overwriting does not on Windows.
fn swap_in(new: &Path, old: &Path, dir: &Path) -> std::io::Result<()> {
    use std::fs::rename;
    let mut moved = Vec::new();
    let mut run = || {
        for f in std::fs::read_dir(new)? {
            let name = f?.file_name();
            let dest = dir.join(&name);
            // on Linux the archive also has menu files, which install.sh puts elsewhere
            if !(cfg!(windows) || name == EXE || dest.exists()) {
                continue;
            }
            if dest.exists() {
                rename(&dest, old.join(&name))?;
            }
            moved.push(name.clone());
            rename(new.join(&name), &dest)?;
        }
        Ok(())
    };
    let r = run();
    if r.is_err() {
        for name in moved {
            let _ = std::fs::remove_file(dir.join(&name));
            let _ = rename(old.join(&name), dir.join(&name));
        }
    }
    r
}

/// Delete what the last update left behind: Windows cannot delete an exe that is still running.
pub fn clean_up() {
    if cfg!(windows)
        && let Ok(dir) = exe_dir()
    {
        let _ = std::fs::remove_dir_all(staging(&dir));
    }
}

/// A command of the system itself; on Windows not whatever is first on PATH, and without a console window.
fn system_tool(name: &str) -> std::process::Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let root = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
        let mut c = std::process::Command::new(Path::new(&root).join("System32").join(name).with_extension("exe"));
        c.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        c
    }
    #[cfg(not(windows))]
    std::process::Command::new(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_compare() {
        assert!(newer("v0.3.0", "0.2.9"));
        assert!(newer("1.10.0", "1.9.3"));
        assert!(!newer("v0.2.0", "0.2.0"));
        assert!(!newer("0.1.9", "0.2.0"));
        assert!(newer("v1.0.0-beta", "0.9.9"));
    }

    #[test]
    fn release_needs_every_archive() {
        let name = |app: &str| format!("{app}-{}-{}.{}", std::env::consts::OS, std::env::consts::ARCH, if cfg!(windows) { "zip" } else { "tar.gz" });
        let v = |tag: &str| serde_json::json!({"tag_name": tag, "assets": [{"name": name("ultra-karaoke"), "browser_download_url": "u"}]});
        assert!(parse_release(&v("v0.0.1"), false).unwrap().is_none());
        assert_eq!(parse_release(&v("v999.0.0"), false).unwrap().unwrap().archives, ["u"]);
        assert!(parse_release(&v("v999.0.0"), true).is_err()); // tools archive not uploaded yet
    }

    #[test]
    fn swap_replaces_or_rolls_back() {
        use std::fs::{create_dir_all, read_to_string, write};
        let dir = std::env::temp_dir().join(format!("uk-update-{}", std::process::id()));
        let (new, old) = (dir.join("new"), dir.join("old"));
        create_dir_all(&new).unwrap();
        create_dir_all(&old).unwrap();
        write(dir.join(EXE), "1").unwrap();
        write(new.join(EXE), "2").unwrap();
        write(new.join("menu.desktop"), "x").unwrap();
        swap_in(&new, &old, &dir).unwrap();
        assert_eq!(read_to_string(dir.join(EXE)).unwrap(), "2");
        assert_eq!(dir.join("menu.desktop").exists(), cfg!(windows));

        // a second file that cannot be moved aside puts the first one back
        write(new.join(EXE), "3").unwrap();
        write(new.join("tool"), "3").unwrap();
        write(dir.join("tool"), "2").unwrap();
        create_dir_all(old.join("tool/in the way")).unwrap();
        assert!(swap_in(&new, &old, &dir).is_err());
        assert_eq!(read_to_string(dir.join(EXE)).unwrap(), "2");
        assert_eq!(read_to_string(dir.join("tool")).unwrap(), "2");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
