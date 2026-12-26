//! "Check for updates" against GitHub Releases (replaces HandyKaraoke's WinSparkle).
//! Installs a new release over the running program when the user agrees.

use std::path::{Path, PathBuf};

pub const REPO: &str = if cfg!(target_os = "android") { "nutthawutkongsopa/ultra-karaoke-mobile" } else { "nutthawutkongsopa/ultra-karaoke" };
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
    /// Download link of the archive with the player, Utils and Video, or of the Windows setup (see `setup_mode`).
    download: String,
}

fn exe_dir() -> Result<PathBuf, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    Ok(exe.parent().ok_or("no program folder")?.to_path_buf())
}

/// Work folder inside the program folder, so files move into place on the same disk.
fn staging(dir: &Path) -> PathBuf {
    dir.join(".ultra-karaoke-update")
}

/// Which mode the Windows setup (packaging/setup.iss) must run in to update the copy in `dir`;
/// `None` = unpacked from the zip, which is updated file by file.
fn setup_mode(dir: &Path) -> Option<&'static str> {
    if let Ok(ini) = std::fs::read_to_string(dir.join("setup.ini")) {
        return Some(if ini.lines().any(|l| l.trim() == "mode=allusers") { "/ALLUSERS" } else { "/CURRENTUSER" });
    }
    // installed by install.ps1 up to 0.14.0: the setup takes that copy over
    dir.join("uninstall.ps1").exists().then_some("/CURRENTUSER")
}

/// Name of the release file that updates the copy in `dir`.
fn asset_name(dir: &Path) -> String {
    if cfg!(target_os = "android") {
        return "ultra-karaoke.apk".into();
    }
    let arch = std::env::consts::ARCH;
    match cfg!(windows) {
        true if setup_mode(dir).is_some() => format!("ultra-karaoke-setup-{arch}.exe"),
        true => format!("ultra-karaoke-windows-{arch}.zip"),
        false => format!("ultra-karaoke-{}-{arch}.tar.gz", std::env::consts::OS),
    }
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
    parse_release(&v, &asset_name(&exe_dir()?))
}

fn parse_release(v: &serde_json::Value, name: &str) -> Result<Option<Release>, String> {
    let tag = v["tag_name"].as_str().ok_or("no tag in release")?.to_string();
    if !newer(&tag, VERSION) {
        return Ok(None);
    }
    let asset = v["assets"].as_array().into_iter().flatten().find(|a| a["name"] == name);
    let download = asset.and_then(|a| a["browser_download_url"].as_str()).ok_or(format!("{tag}: no {name}"))?.to_string();
    Ok(Some(Release { url: v["html_url"].as_str().map_or_else(releases_page, str::to_string), tag, download }))
}

/// Download a release and put it in place of the running program (blocking).
/// Returns the program to start; the running copy is not affected.
/// On Android the system asks the user, then replaces and restarts the app itself.
pub fn install(rel: &Release) -> Result<PathBuf, String> {
    #[cfg(target_os = "android")]
    {
        let apk = std::env::temp_dir().join("update.apk");
        let r = download(&rel.download, &apk).and_then(|()| rfd::activity("installApk", &[&apk.to_string_lossy()]).filter(|e| !e.is_empty()).map_or(Ok(()), Err));
        let _ = std::fs::remove_file(&apk); // the installer has its own copy
        return r.map(|()| apk);
    }
    #[cfg(not(target_os = "android"))]
    install_program(rel)
}

#[cfg(not(target_os = "android"))]
fn install_program(rel: &Release) -> Result<PathBuf, String> {
    let dir = exe_dir()?;
    match setup_mode(&dir).filter(|_| cfg!(windows)) {
        Some(mode) => run_setup(&dir, mode, rel)?,
        None => install_into(&dir, rel)?,
    }
    Ok(dir.join(EXE))
}

/// The setup moves the running programs aside, like `swap_in`. For all users Windows asks for permission first.
fn run_setup(dir: &Path, mode: &str, rel: &Release) -> Result<(), String> {
    let setup = std::env::temp_dir().join(format!("ultra-karaoke-setup-{}.exe", std::process::id()));
    let r = download(&rel.download, &setup).and_then(|()| {
        let mut dir_arg = std::ffi::OsString::from("/DIR=");
        dir_arg.push(dir);
        let mut c = std::process::Command::new(&setup);
        c.args([mode, "/VERYSILENT", "/SUPPRESSMSGBOXES", "/NORESTART"]).arg(dir_arg);
        let s = c.status().map_err(|e| format!("setup: {e}"))?;
        if s.success() { Ok(()) } else { Err(format!("setup: {s}")) }
    });
    let _ = std::fs::remove_file(&setup);
    r
}

fn download(url: &str, to: &Path) -> Result<(), String> {
    let mut resp = ureq::get(url).header("User-Agent", "ultra-karaoke-update-check").call().map_err(|e| e.to_string())?;
    let mut file = std::fs::File::create(to).map_err(|e| e.to_string())?;
    std::io::copy(&mut resp.body_mut().as_reader(), &mut file).map_err(|e| e.to_string())?;
    Ok(())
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
    download(&rel.download, &archive)?;
    // Windows 10+ ships bsdtar, which also reads zip
    let ok = system_tool("tar").arg("-xf").arg(&archive).arg("-C").arg(&new).status().map_err(|e| format!("tar: {e}"))?;
    if !ok.success() {
        return Err(format!("tar: {ok}"));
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
            // on Linux only update what install.sh put here: it keeps menu files elsewhere, and leaves out
            // Utils and Video when the system is too old for them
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
    fn release_needs_an_archive_for_this_system() {
        let name = asset_name(Path::new("no such folder"));
        let v = |tag: &str, name: &str| serde_json::json!({"tag_name": tag, "assets": [{"name": name, "browser_download_url": "u"}]});
        assert!(parse_release(&v("v0.0.1", &name), &name).unwrap().is_none());
        assert_eq!(parse_release(&v("v999.0.0", &name), &name).unwrap().unwrap().download, "u");
        assert!(parse_release(&v("v999.0.0", "other.zip"), &name).is_err());
    }

    #[test]
    fn setup_mode_follows_how_it_was_installed() {
        let dir = std::env::temp_dir().join(format!("uk-setup-mode-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(setup_mode(&dir), None); // the zip
        std::fs::write(dir.join("uninstall.ps1"), "").unwrap();
        assert_eq!(setup_mode(&dir), Some("/CURRENTUSER"));
        std::fs::write(dir.join("setup.ini"), "[setup]\r\nmode=allusers\r\n").unwrap();
        assert_eq!(setup_mode(&dir), Some("/ALLUSERS"));
        std::fs::write(dir.join("setup.ini"), "[setup]\r\nmode=currentuser\r\n").unwrap();
        assert_eq!(setup_mode(&dir), Some("/CURRENTUSER"));
        assert_eq!(asset_name(&dir).ends_with(".exe"), cfg!(windows));
        std::fs::remove_dir_all(&dir).unwrap();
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
