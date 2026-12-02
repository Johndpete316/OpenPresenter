//! Updates from GitHub Releases: ask for the latest release, download its installer
//! (checked against the `.sha256` file the release workflow publishes beside it), and
//! start it. Every call here blocks on the network, so run them on a worker thread.
//!
//! The installer is started with `/SILENT`: it shows only a progress bar, closes this
//! program if it's still running, upgrades in place, and opens OpenPresenter again
//! (`packaging/openpresenter.iss`, the `WizardSilent` [Run] entry).

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use sha2::{Digest, Sha256};

const LATEST: &str = "https://api.github.com/repos/Johndpete316/OpenPresenter/releases/latest";
const INSTALLER_PREFIX: &str = "OpenPresenter-Setup-";

/// A release newer than this build.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    /// Without the `v`, e.g. "0.11.0".
    pub version: String,
    /// Release notes (Markdown, shown as plain text).
    pub notes: String,
    pub installer_name: String,
    pub installer_url: String,
    pub installer_size: u64,
    pub sha256_url: String,
}

/// From the worker threads to the UI.
#[derive(Debug)]
pub enum Msg {
    /// `Ok(None)`: this build is the latest. `manual`: the operator asked (so "up to
    /// date" and errors are worth saying; at start-up they're only logged).
    Checked {
        result: Result<Option<Release>, String>,
        manual: bool,
    },
    Progress {
        done: u64,
        total: u64,
    },
    /// The verified installer, ready to run.
    Downloaded(Result<PathBuf, String>),
}

fn agent(timeout: Duration) -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(timeout))
        .http_status_as_error(false)
        .user_agent(concat!("OpenPresenter/", env!("CARGO_PKG_VERSION")))
        .build()
        .into()
}

/// Ask GitHub for the latest release; `Some` if it's newer than this build.
pub fn check() -> Result<Option<Release>, String> {
    let mut resp = agent(Duration::from_secs(15))
        .get(LATEST)
        .header("Accept", "application/vnd.github+json")
        .call()
        .map_err(|e| format!("Couldn't reach GitHub to check for updates ({e})."))?;
    let status = resp.status().as_u16();
    let body = resp
        .body_mut()
        .read_to_string()
        .map_err(|e| format!("GitHub's answer couldn't be read ({e})."))?;
    match status {
        200 => {}
        404 => return Ok(None), // no releases yet
        403 | 429 => {
            return Err(
                "GitHub is limiting requests from this network. Try again in an hour.".into(),
            );
        }
        s => {
            return Err(format!(
                "GitHub answered the update check with an error ({s})."
            ));
        }
    }
    parse_latest(&body, env!("CARGO_PKG_VERSION"))
}

/// The release in GitHub's `releases/latest` JSON, if it's newer than `current`.
fn parse_latest(body: &str, current: &str) -> Result<Option<Release>, String> {
    let v: serde_json::Value = serde_json::from_str(body)
        .map_err(|e| format!("GitHub's release information couldn't be read ({e})."))?;
    let tag = v["tag_name"].as_str().unwrap_or_default();
    let version = tag.trim_start_matches('v');
    if !is_newer(version, current) {
        return Ok(None);
    }
    let assets = v["assets"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    let asset =
        |pred: &dyn Fn(&str) -> bool| assets.iter().find(|a| a["name"].as_str().is_some_and(pred));
    let installer = asset(&|n| n.starts_with(INSTALLER_PREFIX) && n.ends_with(".exe"))
        .ok_or_else(|| format!("Release {tag} has no installer to download."))?;
    let installer_name = installer["name"].as_str().unwrap_or_default().to_owned();
    let sha = asset(&|n| n == format!("{installer_name}.sha256"))
        .ok_or_else(|| format!("Release {tag} has no checksum for its installer, so it can't be checked. Download it from GitHub instead."))?;
    let url = |a: &serde_json::Value| {
        a["browser_download_url"]
            .as_str()
            .unwrap_or_default()
            .to_owned()
    };
    Ok(Some(Release {
        version: version.to_owned(),
        notes: v["body"].as_str().unwrap_or_default().trim().to_owned(),
        installer_url: url(installer),
        installer_size: installer["size"].as_u64().unwrap_or(0),
        sha256_url: url(sha),
        installer_name,
    }))
}

/// Whether dotted version `a` is newer than `b` ("0.10.0" > "0.9.1"). Anything after a
/// `-` (a pre-release) is ignored; an unreadable version is never newer.
fn is_newer(a: &str, b: &str) -> bool {
    fn parts(v: &str) -> Option<Vec<u64>> {
        let core = v.split(['-', '+']).next()?;
        core.split('.').map(|p| p.parse().ok()).collect()
    }
    match (parts(a), parts(b)) {
        (Some(mut a), Some(mut b)) => {
            let n = a.len().max(b.len());
            a.resize(n, 0);
            b.resize(n, 0);
            a > b
        }
        _ => false,
    }
}

/// Download the installer into the temp folder and check its SHA-256. `progress` is
/// called as it arrives; `cancel` stops it.
pub fn download(
    rel: &Release,
    cancel: &Arc<AtomicBool>,
    mut progress: impl FnMut(u64, u64),
) -> Result<PathBuf, String> {
    let agent = agent(Duration::from_secs(30 * 60));
    let expected = {
        let mut r = agent
            .get(&rel.sha256_url)
            .call()
            .map_err(|e| format!("Couldn't download the installer's checksum ({e})."))?;
        if r.status().as_u16() != 200 {
            return Err(format!(
                "Couldn't download the installer's checksum (error {}).",
                r.status().as_u16()
            ));
        }
        let text = r
            .body_mut()
            .read_to_string()
            .map_err(|e| format!("The installer's checksum couldn't be read ({e})."))?;
        parse_sha256(&text).ok_or("The installer's checksum file isn't readable.")?
    };

    let dir = std::env::temp_dir().join("OpenPresenter-update");
    std::fs::create_dir_all(&dir)
        .map_err(|e| format!("Couldn't make a folder for the download ({e})."))?;
    let target = dir.join(&rel.installer_name);
    let part = dir.join(format!("{}.part", rel.installer_name));

    let mut resp = agent.get(&rel.installer_url).call().map_err(|e| {
        format!("Couldn't download the update ({e}). Check the internet connection.")
    })?;
    if resp.status().as_u16() != 200 {
        return Err(format!(
            "Couldn't download the update (error {}).",
            resp.status().as_u16()
        ));
    }
    let total = resp.body().content_length().unwrap_or(rel.installer_size);
    let mut reader = resp.body_mut().with_config().limit(1 << 30).reader();
    let mut file =
        std::fs::File::create(&part).map_err(|e| format!("Couldn't save the download ({e})."))?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 256 * 1024];
    let mut done = 0u64;
    loop {
        if cancel.load(Ordering::Relaxed) {
            drop(file);
            let _ = std::fs::remove_file(&part);
            return Err("Update cancelled.".into());
        }
        let n = reader
            .read(&mut buf)
            .map_err(|e| format!("The download stopped ({e}). Check the internet connection."))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        file.write_all(&buf[..n])
            .map_err(|e| format!("Couldn't save the download ({e})."))?;
        done += n as u64;
        progress(done, total);
    }
    file.sync_all()
        .map_err(|e| format!("Couldn't save the download ({e})."))?;
    drop(file);
    let got = hex(&hasher.finalize());
    if got != expected {
        let _ = std::fs::remove_file(&part);
        tracing::error!(%expected, %got, "update installer checksum mismatch");
        return Err("The downloaded installer doesn't match its checksum, so it wasn't run. Try again, or download it from GitHub.".into());
    }
    std::fs::rename(&part, &target).map_err(|e| format!("Couldn't save the download ({e})."))?;
    tracing::info!(path = %target.display(), bytes = done, "update downloaded and verified");
    Ok(target)
}

/// The hash in a `sha256sum`-style line ("<hex>  <file name>").
fn parse_sha256(text: &str) -> Option<String> {
    let h = text.split_whitespace().next()?.to_ascii_lowercase();
    (h.len() == 64 && h.bytes().all(|b| b.is_ascii_hexdigit())).then_some(h)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Start the installer (Windows asks for administrator approval). The caller quits
/// right after, so the installer can replace the program files.
pub fn launch(installer: &Path) -> Result<(), String> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        // `start` goes through the shell, which shows the UAC prompt the installer
        // needs (a plain spawn of an elevated program fails).
        std::process::Command::new("cmd")
            .args(["/C", "start", ""])
            .arg(installer)
            .args([
                "/SILENT",
                "/SP-",
                "/SUPPRESSMSGBOXES",
                "/NORESTART",
                "/CLOSEAPPLICATIONS",
            ])
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .map(|_| ())
            .map_err(|e| format!("Couldn't start the installer ({e})."))
    }
    #[cfg(not(windows))]
    {
        let _ = installer;
        Err("Installing updates from inside OpenPresenter works on Windows only.".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_compare_by_number() {
        assert!(is_newer("0.10.0", "0.9.1"));
        assert!(is_newer("1.0", "0.99.99"));
        assert!(is_newer("0.10.1", "0.10.0"));
        assert!(!is_newer("0.10.0", "0.10.0"));
        assert!(!is_newer("0.10", "0.10.0"));
        assert!(!is_newer("0.9.9", "0.10.0"));
        assert!(!is_newer("deps-libmpv-0.42.0-38", "0.10.0"));
        assert!(!is_newer("", "0.10.0"));
    }

    fn release_json(tag: &str, with_sha: bool) -> String {
        let name = format!(
            "OpenPresenter-Setup-{}-abc1234.exe",
            tag.trim_start_matches('v')
        );
        let mut assets = vec![serde_json::json!({
            "name": name,
            "size": 1234,
            "browser_download_url": format!("https://example.invalid/{name}"),
        })];
        if with_sha {
            assets.push(serde_json::json!({
                "name": format!("{name}.sha256"),
                "size": 90,
                "browser_download_url": format!("https://example.invalid/{name}.sha256"),
            }));
        }
        serde_json::json!({ "tag_name": tag, "body": " Notes. ", "assets": assets }).to_string()
    }

    #[test]
    fn newer_release_finds_installer_and_checksum() {
        let r = parse_latest(&release_json("v0.11.0", true), "0.10.0")
            .unwrap()
            .unwrap();
        assert_eq!(r.version, "0.11.0");
        assert_eq!(r.installer_name, "OpenPresenter-Setup-0.11.0-abc1234.exe");
        assert!(r.sha256_url.ends_with(".exe.sha256"));
        assert_eq!((r.installer_size, r.notes.as_str()), (1234, "Notes."));
    }

    #[test]
    fn same_or_older_release_is_no_update() {
        assert_eq!(
            parse_latest(&release_json("v0.10.0", true), "0.10.0"),
            Ok(None)
        );
        assert_eq!(
            parse_latest(&release_json("v0.9.0", true), "0.10.0"),
            Ok(None)
        );
    }

    #[test]
    fn release_without_checksum_is_refused() {
        assert!(parse_latest(&release_json("v0.11.0", false), "0.10.0").is_err());
    }

    #[test]
    fn checksum_line_is_read() {
        let h = "a".repeat(64);
        assert_eq!(
            parse_sha256(&format!("{h}  OpenPresenter-Setup.exe\n")),
            Some(h)
        );
        assert_eq!(parse_sha256("nope  file"), None);
    }
}
