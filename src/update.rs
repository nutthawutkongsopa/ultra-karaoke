//! "Check for updates" against GitHub Releases (replaces HandyKaraoke's WinSparkle).
//! Shows the release page; the user downloads it — no self-replacing binary.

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

pub enum Check {
    UpToDate,
    Newer { tag: String, url: String },
}

/// Ask GitHub for the latest release (blocking; run it off the UI thread).
pub fn check() -> Result<Check, String> {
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
    let tag = v["tag_name"].as_str().ok_or("no tag in release")?.to_string();
    let url = v["html_url"].as_str().map_or_else(releases_page, str::to_string);
    Ok(if newer(&tag, VERSION) { Check::Newer { tag, url } } else { Check::UpToDate })
}

/// Open a URL in the default browser.
pub fn open_url(url: &str) {
    #[cfg(windows)]
    let r = std::process::Command::new("cmd").args(["/C", "start", "", url]).spawn();
    #[cfg(target_os = "macos")]
    let r = std::process::Command::new("open").arg(url).spawn();
    #[cfg(all(unix, not(target_os = "macos")))]
    let r = std::process::Command::new("xdg-open").arg(url).spawn();
    if let Err(e) = r {
        eprintln!("open {url}: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::newer;

    #[test]
    fn version_compare() {
        assert!(newer("v0.3.0", "0.2.9"));
        assert!(newer("1.10.0", "1.9.3"));
        assert!(!newer("v0.2.0", "0.2.0"));
        assert!(!newer("0.1.9", "0.2.0"));
        assert!(newer("v1.0.0-beta", "0.9.9"));
    }
}
