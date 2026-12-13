//! Updates from this project's GitHub releases, done the way the ArtCraft apps'
//! launcher does them:
//!
//! - check the latest release and say when there is something new;
//! - "Update and restart" downloads what this copy needs, checks every file
//!   against the release's `SHA256SUMS.txt`, puts it where this copy is and starts
//!   the tray app again;
//! - a running program is never overwritten: the installer closes the tray app
//!   first, and a portable copy moves its running exes aside (`*.old`).
//!
//! The asset names come from `.github/workflows/build.yml`; renaming them there
//! breaks updating for every installed copy.

use std::cmp::Ordering;
use std::collections::HashMap;
use std::fmt;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::time::Duration;

use serde::Deserialize;
use sha2::{Digest, Sha256};
use windows::core::{HSTRING, PWSTR};
use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, WPARAM};
use windows::Win32::System::Registry::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};
use windows::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::WindowsAndMessaging::{FindWindowExW, GetWindowThreadProcessId, PostMessageW, WM_APP};

pub use crate::config::Channel;
use crate::error::{Error, Result};
use crate::transport::parse_fingerprint;
use crate::{registry, web};

macro_rules! repo {
    () => {
        "W1nt3rR/tizenctl"
    };
}

/// Where releases are published.
pub const REPO: &str = repo!();
pub const PROJECT_PAGE: &str = concat!("https://github.com/", repo!());
pub const RELEASES_PAGE: &str = concat!("https://github.com/", repo!(), "/releases");
const LATEST_API: &str = concat!("https://api.github.com/repos/", repo!(), "/releases/latest");
const RELEASES_API: &str = concat!("https://api.github.com/repos/", repo!(), "/releases?per_page=30");
/// Every download must come from this repository's releases.
const DOWNLOAD_PREFIX: &str = concat!("https://github.com/", repo!(), "/releases/download/");
const SUMS: &str = "SHA256SUMS.txt";
/// The files of a portable copy, each also a release asset of its own.
const PORTABLE_EXES: [&str; 2] = ["tizenctl.exe", "tizenctl-tray.exe"];
/// Inno Setup's uninstall key for the installer's AppId (installer/tizenctl.iss).
const UNINSTALL_KEY: &str =
    r"Software\Microsoft\Windows\CurrentVersion\Uninstall\{8C1F5E2A-4B7D-4E8A-9C3F-2D6B1A7E9F40}_is1";
const MAX_DOWNLOAD: u64 = 64 << 20;
const MAX_TEXT: u64 = 4 << 20;
const TIMEOUT: Duration = Duration::from_secs(30);

/// The tray app's main window class. The installer script finds the tray by it too.
pub const TRAY_WINDOW_CLASS: &str = "TizenCtlTrayMain";
/// Posted to the tray app: its exe was replaced, start the new one and quit.
pub const WM_TRAY_RESTART: u32 = WM_APP + 5;

/// A release version: `X.Y.Z`, or `X.Y.Z-beta.N` (also `alpha.N`, `rc.N`) for a
/// pre-release, which comes before `X.Y.Z` itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Version {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
    pub pre: Option<Pre>,
}

/// The `beta.2` in `1.2.3-beta.2`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Pre {
    pub stage: Stage,
    pub n: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Stage {
    Alpha,
    Beta,
    Rc,
}

impl Version {
    pub const fn new(major: u64, minor: u64, patch: u64) -> Version {
        Version { major, minor, patch, pre: None }
    }

    /// `1.2.3`, `v1.2.3` or `v1.2.3-beta.4`. Other suffixes are refused.
    pub fn parse(s: &str) -> Option<Version> {
        let s = s.strip_prefix('v').unwrap_or(s);
        let num = |p: &str| -> Option<u64> {
            if p.is_empty() || !p.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            p.parse().ok()
        };
        let (core, pre) = match s.split_once('-') {
            Some((core, pre)) => (core, Some(pre)),
            None => (s, None),
        };
        let mut parts = core.split('.');
        let (major, minor, patch) = (num(parts.next()?)?, num(parts.next()?)?, num(parts.next()?)?);
        if parts.next().is_some() {
            return None;
        }
        let pre = match pre {
            None => None,
            Some(p) => {
                let (stage, n) = p.split_once('.')?;
                let stage = match stage {
                    "alpha" => Stage::Alpha,
                    "beta" => Stage::Beta,
                    "rc" => Stage::Rc,
                    _ => return None,
                };
                Some(Pre { stage, n: num(n)? })
            }
        };
        Some(Version { major, minor, patch, pre })
    }

    pub fn is_prerelease(&self) -> bool {
        self.pre.is_some()
    }

    /// The version of this build.
    pub fn current() -> Version {
        Version::parse(env!("CARGO_PKG_VERSION")).expect("the workspace version is X.Y.Z or X.Y.Z-beta.N")
    }
}

impl Ord for Version {
    fn cmp(&self, other: &Self) -> Ordering {
        (self.major, self.minor, self.patch).cmp(&(other.major, other.minor, other.patch)).then_with(|| {
            match (self.pre, other.pre) {
                (None, None) => Ordering::Equal,
                (None, Some(_)) => Ordering::Greater,
                (Some(_), None) => Ordering::Less,
                (Some(a), Some(b)) => a.cmp(&b),
            }
        })
    }
}

impl PartialOrd for Version {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)?;
        if let Some(p) = self.pre {
            let stage = match p.stage {
                Stage::Alpha => "alpha",
                Stage::Beta => "beta",
                Stage::Rc => "rc",
            };
            write!(f, "-{stage}.{}", p.n)?;
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Release {
    pub version: Version,
    /// A pre-release (beta): its tag has a suffix, or GitHub marks it so.
    pub prerelease: bool,
    /// The release page, with notes and downloads.
    pub page: String,
    pub assets: Vec<Asset>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Asset {
    pub name: String,
    pub url: String,
    pub size: u64,
}

impl Release {
    pub fn is_newer(&self) -> bool {
        self.version > Version::current()
    }

    fn asset(&self, name: &str) -> Result<&Asset> {
        self.assets
            .iter()
            .find(|a| a.name == name)
            .ok_or_else(|| Error::Other(format!("release {} has no {name}", self.version)))
    }
}

/// The newest release on `channel`, newer than this build or not. Stable sees
/// final releases only; beta sees pre-releases too and takes the newest of all,
/// so a beta copy also gets the next final release.
pub fn latest(channel: Channel) -> Result<Release> {
    match channel {
        Channel::Stable => {
            let r = parse_release(&github(LATEST_API)?)?;
            if r.prerelease {
                return Err(Error::Other(format!("GitHub's latest release, {}, is a pre-release", r.version)));
            }
            Ok(r)
        }
        Channel::Beta => parse_releases(&github(RELEASES_API)?)?
            .into_iter()
            .max_by(|a, b| a.version.cmp(&b.version))
            .ok_or_else(|| Error::Other(format!("no published release found at github.com/{REPO}"))),
    }
}

fn github(url: &str) -> Result<String> {
    let r =
        web::get(url, &[("Accept", "application/vnd.github+json"), ("X-GitHub-Api-Version", "2022-11-28")], TIMEOUT)?;
    match r.status {
        200 => r.text(MAX_TEXT),
        404 => Err(Error::Other(format!("no published release found at github.com/{REPO}"))),
        403 | 429 => {
            Err(Error::Other("GitHub's rate limit for update checks was reached; try again in an hour".into()))
        }
        s => Err(Error::Other(format!("GitHub answered HTTP {s} to the update check"))),
    }
}

#[derive(Deserialize)]
struct GhRelease {
    tag_name: String,
    #[serde(default)]
    html_url: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    assets: Vec<GhAsset>,
}

#[derive(Deserialize)]
struct GhAsset {
    name: String,
    browser_download_url: String,
    #[serde(default)]
    size: u64,
}

/// Reads one release from GitHub's JSON. Assets hosted anywhere but this
/// repository's release downloads are ignored.
pub fn parse_release(json: &str) -> Result<Release> {
    let gh: GhRelease =
        serde_json::from_str(json).map_err(|e| Error::Other(format!("unexpected answer from GitHub: {e}")))?;
    release_from(gh)
}

/// Reads GitHub's list of releases: every published one with a version tag.
pub fn parse_releases(json: &str) -> Result<Vec<Release>> {
    let list: Vec<GhRelease> =
        serde_json::from_str(json).map_err(|e| Error::Other(format!("unexpected answer from GitHub: {e}")))?;
    Ok(list.into_iter().filter_map(|gh| release_from(gh).ok()).collect())
}

fn release_from(gh: GhRelease) -> Result<Release> {
    if gh.draft {
        return Err(Error::Other(format!("{} is a draft", gh.tag_name)));
    }
    let version = Version::parse(&gh.tag_name)
        .ok_or_else(|| Error::Other(format!("the release tag {:?} is not vX.Y.Z or vX.Y.Z-beta.N", gh.tag_name)))?;
    let page = if gh.html_url.starts_with(RELEASES_PAGE) { gh.html_url } else { RELEASES_PAGE.to_string() };
    let assets = gh
        .assets
        .into_iter()
        .filter(|a| a.browser_download_url.starts_with(DOWNLOAD_PREFIX))
        .map(|a| Asset { name: a.name, url: a.browser_download_url, size: a.size })
        .collect();
    Ok(Release { version, prerelease: gh.prerelease || version.is_prerelease(), page, assets })
}

/// `SHA256SUMS.txt`: `<hex>  <file name>` per line.
pub fn parse_sums(text: &str) -> HashMap<String, [u8; 32]> {
    text.trim_start_matches('\u{feff}')
        .lines()
        .filter_map(|line| {
            let (hash, name) = line.trim().split_once(char::is_whitespace)?;
            let name = name.trim_start().trim_start_matches('*');
            let hash = parse_fingerprint(hash).filter(|_| hash.len() == 64)?;
            Some((name.to_string(), hash))
        })
        .collect()
}

/// How this copy was installed, which decides how it is updated.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Install {
    /// By the setup program, for this user or (`all_users`) for everyone.
    Installer { all_users: bool },
    /// A folder holding the exes: the portable zip or the single exes.
    Portable { dir: PathBuf, exe: String },
    /// A development build in a cargo `target` folder; never replaced.
    Dev,
}

pub fn install_kind() -> Result<Install> {
    let exe = std::env::current_exe().map_err(|e| Error::Other(format!("cannot locate this program: {e}")))?;
    let (Some(dir), Some(name)) = (exe.parent(), exe.file_name()) else {
        return Err(Error::Other(format!("cannot locate this program ({})", exe.display())));
    };
    Ok(classify(
        dir,
        &name.to_string_lossy(),
        registry::read_string(HKEY_CURRENT_USER, UNINSTALL_KEY, "InstallLocation"),
        registry::read_string(HKEY_LOCAL_MACHINE, UNINSTALL_KEY, "InstallLocation"),
    ))
}

fn classify(dir: &Path, exe: &str, user: Option<String>, machine: Option<String>) -> Install {
    // Anywhere under a cargo `target` folder: `target\release`, `target\<triple>\release`,
    // and newer cargo's `target\debug\build\<crate>\<hash>\out` for test binaries.
    let is_target = dir.ancestors().any(|a| {
        a.file_name().is_some_and(|n| n.eq_ignore_ascii_case("target"))
            && a.parent().is_some_and(|p| p.join("Cargo.toml").exists())
    });
    if is_target {
        return Install::Dev;
    }
    if user.is_some_and(|l| same_dir(dir, Path::new(&l))) {
        return Install::Installer { all_users: false };
    }
    if machine.is_some_and(|l| same_dir(dir, Path::new(&l))) {
        return Install::Installer { all_users: true };
    }
    Install::Portable { dir: dir.to_path_buf(), exe: exe.to_string() }
}

fn same_dir(a: &Path, b: &Path) -> bool {
    match (fs::canonicalize(a), fs::canonicalize(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => {
            let norm = |p: &Path| p.to_string_lossy().trim_end_matches(['\\', '/']).to_lowercase();
            norm(a) == norm(b)
        }
    }
}

/// Downloaded installers go here (local, not roaming).
fn downloads_dir() -> PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("tizenctl")
        .join("updates")
}

/// Verified files, ready to be put in place.
#[derive(Debug)]
pub enum Prepared {
    /// Run this setup program over the installed copy (see [`run_installer`]).
    Installer { setup: PathBuf, all_users: bool },
    /// New exes saved in `dir` next to the old ones as `<name>.new`: (new, target)
    /// pairs for [`swap`].
    Portable { dir: PathBuf, files: Vec<(PathBuf, PathBuf)> },
}

/// Downloads what `install` needs from `release` and checks every file against
/// the release's `SHA256SUMS.txt`. `progress` gets (bytes done, bytes total).
pub fn prepare(release: &Release, install: &Install, progress: &mut dyn FnMut(u64, u64)) -> Result<Prepared> {
    let names: Vec<String> = match install {
        Install::Dev => {
            return Err(Error::Other(
                "this is a development build (in a cargo target folder); updates never replace it".into(),
            ))
        }
        Install::Installer { .. } => vec![format!("tizenctl-{}-x64-setup.exe", release.version)],
        Install::Portable { dir, exe } => {
            if !PORTABLE_EXES.contains(&exe.as_str()) {
                return Err(Error::Other(format!(
                    "this copy is named {exe}, not tizenctl.exe or tizenctl-tray.exe; download the new version from {}",
                    release.page
                )));
            }
            PORTABLE_EXES.iter().filter(|n| dir.join(n).exists()).map(|n| n.to_string()).collect()
        }
    };
    let sums_asset = release.asset(SUMS)?;
    let r = web::get(&sums_asset.url, &[], TIMEOUT)?;
    if r.status != 200 {
        return Err(Error::Other(format!("downloading {SUMS} failed: HTTP {}", r.status)));
    }
    let sums = parse_sums(&r.text(MAX_TEXT)?);
    let mut wanted = Vec::new();
    for name in &names {
        let asset = release.asset(name)?;
        let hash = sums.get(name).ok_or_else(|| Error::Other(format!("{SUMS} has no checksum for {name}")))?;
        wanted.push((asset, hash));
    }

    let total: u64 = wanted.iter().map(|(a, _)| a.size).sum();
    let mut done = 0u64;
    match install {
        Install::Installer { all_users } => {
            let (asset, hash) = wanted[0];
            let dir = downloads_dir();
            fs::create_dir_all(&dir).map_err(|e| io_error(&dir, e))?;
            let setup = dir.join(&asset.name);
            download(asset, hash, &setup, &mut |d| progress(d, total))?;
            Ok(Prepared::Installer { setup, all_users: *all_users })
        }
        Install::Portable { dir, .. } => {
            let mut files = Vec::new();
            for (asset, hash) in wanted {
                let new = dir.join(format!("{}.new", asset.name));
                if let Err(e) = download(asset, hash, &new, &mut |d| progress(done + d, total)) {
                    for (new, _) in &files {
                        let _ = fs::remove_file(new);
                    }
                    return Err(e);
                }
                done += asset.size;
                files.push((new, dir.join(&asset.name)));
            }
            Ok(Prepared::Portable { dir: dir.clone(), files })
        }
        Install::Dev => unreachable!("refused above"),
    }
}

/// Saves `asset` as `dest` (through `<dest>.part`), checking its size and SHA-256.
fn download(asset: &Asset, sha256: &[u8; 32], dest: &Path, progress: &mut dyn FnMut(u64)) -> Result<()> {
    let part = PathBuf::from(format!("{}.part", dest.display()));
    let result = (|| {
        let mut r = web::get(&asset.url, &[("Accept", "application/octet-stream")], TIMEOUT)?;
        if r.status != 200 {
            return Err(Error::Other(format!("downloading {} failed: HTTP {}", asset.name, r.status)));
        }
        if r.length.unwrap_or(asset.size).max(asset.size) > MAX_DOWNLOAD {
            return Err(Error::Other(format!("{} is unexpectedly large", asset.name)));
        }
        let mut file = File::create(&part).map_err(|e| io_error(&part, e))?;
        let mut hasher = Sha256::new();
        let mut buf = vec![0u8; 64 * 1024];
        let mut done = 0u64;
        loop {
            let n = r.read(&mut buf).map_err(|e| Error::Other(format!("downloading {}: {e}", asset.name)))?;
            if n == 0 {
                break;
            }
            done += n as u64;
            if done > MAX_DOWNLOAD {
                return Err(Error::Other(format!("{} is unexpectedly large", asset.name)));
            }
            hasher.update(&buf[..n]);
            file.write_all(&buf[..n]).map_err(|e| io_error(&part, e))?;
            progress(done);
        }
        file.sync_all().map_err(|e| io_error(&part, e))?;
        drop(file);
        if asset.size != 0 && done != asset.size {
            return Err(Error::Other(format!("{}: got {done} bytes, expected {}", asset.name, asset.size)));
        }
        let got: [u8; 32] = hasher.finalize().into();
        if &got != sha256 {
            return Err(Error::Other(format!("{} does not match its checksum in {SUMS}; not using it", asset.name)));
        }
        let _ = fs::remove_file(dest);
        fs::rename(&part, dest).map_err(|e| io_error(dest, e))
    })();
    if result.is_err() {
        let _ = fs::remove_file(&part);
    }
    result
}

/// Starts the setup program without its wizard (`/SILENT` shows only progress).
/// It closes a running tray app, installs over this copy and starts the tray app
/// again (`PrepareToInstall` and `RestartTray` in installer/tizenctl.iss). An
/// all-users install asks for administrator rights. A successful install closes
/// the tray app before the setup program exits.
pub fn run_installer(setup: &Path, all_users: bool) -> Result<Child> {
    let log = setup.with_file_name("setup.log");
    let mode = if all_users { "/ALLUSERS" } else { "/CURRENTUSER" };
    Command::new(setup)
        .raw_arg(format!("/SILENT /NORESTART {mode} /LOG=\"{}\"", log.display()))
        .spawn()
        .map_err(|e| Error::Other(format!("cannot start {}: {e}", setup.display())))
}

/// Puts downloaded exes in place. A running exe can't be overwritten but can be
/// renamed, so each old file first moves aside to `<name>.old` (deleted by
/// [`cleanup`] on a later start). If any step fails, everything is moved back.
pub fn swap(files: &[(PathBuf, PathBuf)]) -> Result<()> {
    let mut moved: Vec<(&Path, PathBuf)> = Vec::new();
    for (new, target) in files {
        let step = move_aside(target).and_then(|old| {
            moved.push((target.as_path(), old));
            fs::rename(new, target).map_err(|e| io_error(target, e))
        });
        if let Err(e) = step {
            for (target, old) in moved.iter().rev() {
                if target.exists() {
                    let _ = fs::remove_file(target);
                }
                let _ = fs::rename(old, target);
            }
            for (new, _) in files {
                let _ = fs::remove_file(new);
            }
            return Err(e);
        }
    }
    Ok(())
}

fn move_aside(target: &Path) -> Result<PathBuf> {
    for i in 0..10 {
        let old = PathBuf::from(if i == 0 {
            format!("{}.old", target.display())
        } else {
            format!("{}.{i}.old", target.display())
        });
        // An earlier `.old` can still be running (an old tray app that never restarted).
        if old.exists() && fs::remove_file(&old).is_err() {
            continue;
        }
        return fs::rename(target, &old).map(|_| old).map_err(|e| io_error(target, e));
    }
    Err(Error::Other(format!("cannot move {} aside", target.display())))
}

/// Deletes what earlier updates left: exes moved aside in this copy's folder and
/// downloaded installers. Files still in use stay until next time.
pub fn cleanup() {
    if let Some(dir) = std::env::current_exe().ok().and_then(|p| p.parent().map(Path::to_path_buf)) {
        remove_matching(&dir, |n| PORTABLE_EXES.iter().any(|x| n.starts_with(x)) && n.ends_with(".old"));
    }
    remove_matching(&downloads_dir(), |n| n.ends_with(".exe") || n.ends_with(".part"));
}

fn remove_matching(dir: &Path, f: impl Fn(&str) -> bool) {
    let Ok(entries) = fs::read_dir(dir) else { return };
    for e in entries.flatten() {
        if f(&e.file_name().to_string_lossy().to_ascii_lowercase()) {
            let _ = fs::remove_file(e.path());
        }
    }
}

/// Asks the tray app running from `dir` to restart from its replaced exe. False
/// if none runs from there.
pub fn restart_tray(dir: &Path) -> bool {
    let class = HSTRING::from(TRAY_WINDOW_CLASS);
    let mut after: Option<HWND> = None;
    unsafe {
        // Several copies can run side by side (a development instance), so look
        // at every tray window, not just the first.
        while let Ok(h) = FindWindowExW(None, after, &class, None) {
            // Only the copy that was updated: an installed tray app is another copy.
            // Its running exe may already be renamed to `*.old`, so compare folders.
            if process_exe(h).is_some_and(|exe| exe.parent().is_some_and(|d| same_dir(d, dir))) {
                return PostMessageW(Some(h), WM_TRAY_RESTART, WPARAM(0), LPARAM(0)).is_ok();
            }
            after = Some(h);
        }
    }
    false
}

/// The exe of the process that owns window `h`.
unsafe fn process_exe(h: HWND) -> Option<PathBuf> {
    let mut pid = 0u32;
    GetWindowThreadProcessId(h, Some(&mut pid));
    let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
    let mut buf = vec![0u16; 32768];
    let mut len = buf.len() as u32;
    let r = QueryFullProcessImageNameW(process, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len);
    let _ = CloseHandle(process);
    r.ok()?;
    Some(PathBuf::from(String::from_utf16_lossy(&buf[..len as usize])))
}

fn io_error(p: &Path, e: std::io::Error) -> Error {
    Error::Other(format!("{}: {e}", p.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    const HASH: &str = "8e0c2feb486f165f254ae6a0dbb0d79b77b543a2d1be3a9d150a0c98f3793d17";

    #[test]
    fn versions() {
        assert_eq!(Version::parse("v0.1.1"), Some(Version::new(0, 1, 1)));
        assert_eq!(Version::parse("10.20.30"), Some(Version::new(10, 20, 30)));
        let beta = Version::parse("v0.3.0-beta.2").unwrap();
        assert_eq!(beta.pre, Some(Pre { stage: Stage::Beta, n: 2 }));
        assert!(beta.is_prerelease());
        for bad in ["", "v", "1.2", "1.2.3.4", "1.2.3-rc1", "1.2.3-beta", "1.2.3-dev.1", "v1..3", "1.2.x", "+1.2.3"] {
            assert_eq!(Version::parse(bad), None, "{bad}");
        }
        for s in ["1.2.3", "0.3.0-alpha.1", "0.3.0-beta.12", "2.0.0-rc.3"] {
            assert_eq!(Version::parse(s).unwrap().to_string(), s);
        }
        assert_eq!(Version::current().to_string(), env!("CARGO_PKG_VERSION"));
    }

    #[test]
    fn prereleases_come_before_their_release() {
        let order = [
            "0.2.2",
            "0.3.0-alpha.1",
            "0.3.0-beta.1",
            "0.3.0-beta.2",
            "0.3.0-beta.10",
            "0.3.0-rc.1",
            "0.3.0",
            "0.3.1-beta.1",
            "0.10.0",
        ];
        let versions: Vec<Version> = order.iter().map(|s| Version::parse(s).unwrap()).collect();
        for pair in versions.windows(2) {
            assert!(pair[0] < pair[1], "{} < {}", pair[0], pair[1]);
        }
    }

    fn release_json(tag: &str, url_prefix: &str) -> String {
        format!(
            r#"{{"tag_name":"{tag}","html_url":"{RELEASES_PAGE}/tag/{tag}","draft":false,"prerelease":false,
            "body":"notes","assets":[
              {{"name":"SHA256SUMS.txt","size":300,"browser_download_url":"{url_prefix}{tag}/SHA256SUMS.txt"}},
              {{"name":"tizenctl.exe","size":1000,"browser_download_url":"{url_prefix}{tag}/tizenctl.exe"}}]}}"#
        )
    }

    #[test]
    fn release_from_github_json() {
        let r = parse_release(&release_json("v9.8.7", DOWNLOAD_PREFIX)).unwrap();
        assert_eq!(r.version, Version::new(9, 8, 7));
        assert!(r.is_newer());
        assert!(!r.prerelease);
        assert_eq!(r.page, format!("{RELEASES_PAGE}/tag/v9.8.7"));
        assert_eq!(r.assets.len(), 2);
        assert_eq!(r.asset("tizenctl.exe").unwrap().size, 1000);
        assert!(r.asset("tizenctl-tray.exe").is_err());

        // Assets from anywhere else are dropped.
        let r = parse_release(&release_json("v9.8.7", "https://example.com/x/")).unwrap();
        assert!(r.assets.is_empty());

        assert!(parse_release(&release_json("v1.2.3-beta", DOWNLOAD_PREFIX)).is_err());
        assert!(parse_release(&release_json("v1.2.3-beta.1", DOWNLOAD_PREFIX)).is_ok_and(|r| r.prerelease));
        assert!(parse_release(&release_json("v0.0.1", DOWNLOAD_PREFIX)).is_ok_and(|r| !r.is_newer()));
        let pre = release_json("v9.8.7", DOWNLOAD_PREFIX).replace(r#""prerelease":false"#, r#""prerelease":true"#);
        assert!(parse_release(&pre).is_ok_and(|r| r.prerelease));
        let draft = release_json("v9.8.7", DOWNLOAD_PREFIX).replace(r#""draft":false"#, r#""draft":true"#);
        assert!(parse_release(&draft).is_err());
        assert!(parse_release(r#"{"message":"Not Found"}"#).is_err());
    }

    #[test]
    fn release_list_skips_drafts_and_odd_tags() {
        let list = format!(
            "[{},{},{},{}]",
            release_json("v0.3.0-beta.1", DOWNLOAD_PREFIX),
            release_json("v0.4.0", DOWNLOAD_PREFIX).replace(r#""draft":false"#, r#""draft":true"#),
            release_json("nightly", DOWNLOAD_PREFIX),
            release_json("v0.2.2", DOWNLOAD_PREFIX),
        );
        let releases = parse_releases(&list).unwrap();
        let tags: Vec<String> = releases.iter().map(|r| r.version.to_string()).collect();
        assert_eq!(tags, ["0.3.0-beta.1", "0.2.2"]);
        let newest = releases.iter().max_by(|a, b| a.version.cmp(&b.version)).unwrap();
        assert!(newest.prerelease);
    }

    #[test]
    fn checksum_file() {
        // As written by the release workflow (pwsh Set-Content), plus variations.
        let text = format!(
            "\u{feff}{HASH}  tizenctl-0.2.0-x64-setup.exe\r\n{}  tizenctl.exe\r\n\r\n{HASH} *tizenctl-tray.exe\nnot a line\n{}  short.exe\n",
            HASH.to_uppercase(),
            &HASH[..40]
        );
        let sums = parse_sums(&text);
        assert_eq!(sums.len(), 3);
        let want = parse_fingerprint(HASH).unwrap();
        assert_eq!(sums["tizenctl-0.2.0-x64-setup.exe"], want);
        assert_eq!(sums["tizenctl.exe"], want);
        assert_eq!(sums["tizenctl-tray.exe"], want);
    }

    #[test]
    fn install_kinds() {
        let dir = Path::new(r"C:\nonexistent-tizenctl-test\tizenctl");
        let loc = Some(r"C:\NONEXISTENT-tizenctl-test\tizenctl\".to_string());
        assert_eq!(classify(dir, "tizenctl.exe", loc.clone(), None), Install::Installer { all_users: false });
        assert_eq!(classify(dir, "tizenctl.exe", None, loc.clone()), Install::Installer { all_users: true });
        let other = Some(r"C:\nonexistent-tizenctl-test\elsewhere\".to_string());
        assert_eq!(
            classify(dir, "tizenctl.exe", other, None),
            Install::Portable { dir: dir.to_path_buf(), exe: "tizenctl.exe".into() }
        );
    }

    #[test]
    fn dev_builds_are_recognised() {
        let root = std::env::temp_dir().join(format!("tizenctl-dev-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let target = root.join("project").join("target");
        let layouts = [
            target.join("release"),
            target.join("x86_64-pc-windows-msvc").join("release"),
            target.join("debug").join("deps"),
            target.join("debug").join("build").join("tizen-core").join("0123abcd").join("out"),
        ];
        for d in &layouts {
            fs::create_dir_all(d).unwrap();
        }
        // Without a Cargo.toml next to it, `target` is just a folder name.
        for d in &layouts {
            assert!(matches!(classify(d, "tizenctl.exe", None, None), Install::Portable { .. }), "{}", d.display());
        }
        fs::write(root.join("project").join("Cargo.toml"), "").unwrap();
        for d in &layouts {
            assert_eq!(classify(d, "tizenctl.exe", None, None), Install::Dev, "{}", d.display());
        }
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn swap_moves_old_files_aside_and_rolls_back() {
        let dir = std::env::temp_dir().join(format!("tizenctl-swap-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let (a, b) = (dir.join("tizenctl.exe"), dir.join("tizenctl-tray.exe"));
        let (a_new, b_new) = (dir.join("tizenctl.exe.new"), dir.join("tizenctl-tray.exe.new"));
        fs::write(&a, "old a").unwrap();
        fs::write(&b, "old b").unwrap();
        fs::write(&a_new, "new a").unwrap();
        fs::write(&b_new, "new b").unwrap();
        // A leftover `.old` from an earlier update is replaced.
        fs::write(dir.join("tizenctl.exe.old"), "older a").unwrap();

        swap(&[(a_new.clone(), a.clone()), (b_new.clone(), b.clone())]).unwrap();
        assert_eq!(fs::read_to_string(&a).unwrap(), "new a");
        assert_eq!(fs::read_to_string(&b).unwrap(), "new b");
        assert_eq!(fs::read_to_string(dir.join("tizenctl.exe.old")).unwrap(), "old a");
        assert!(!a_new.exists() && !b_new.exists());

        // The second file's download is missing: the first is moved back.
        fs::write(&a_new, "newer a").unwrap();
        let missing = dir.join("missing.new");
        assert!(swap(&[(a_new.clone(), a.clone()), (missing, b.clone())]).is_err());
        assert_eq!(fs::read_to_string(&a).unwrap(), "new a");
        assert_eq!(fs::read_to_string(&b).unwrap(), "new b");
        assert!(!a_new.exists());

        let _ = fs::remove_dir_all(&dir);
    }

    /// Download and verification against a real GitHub release (ripgrep's, whose
    /// `.sha256` files have the `SHA256SUMS.txt` line format). Needs the internet:
    /// `cargo test -p tizen-core update -- --ignored`.
    #[test]
    #[ignore]
    fn live_download_is_verified() {
        let base = "https://github.com/BurntSushi/ripgrep/releases/download/14.1.1/";
        let name = "ripgrep-14.1.1-x86_64-unknown-linux-musl.tar.gz";
        let sums = web::get(&format!("{base}{name}.sha256"), &[], TIMEOUT).unwrap().text(4096).unwrap();
        let hash = parse_sums(&sums)[name];
        let size = web::get(&format!("{base}{name}"), &[], TIMEOUT).unwrap().length.unwrap();
        let asset = Asset { name: name.into(), url: format!("{base}{name}"), size };

        let dir = std::env::temp_dir().join(format!("tizenctl-download-test-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let dest = dir.join(name);
        let mut last = 0;
        download(&asset, &hash, &dest, &mut |d| last = d).unwrap();
        assert_eq!(last, size);
        assert_eq!(fs::metadata(&dest).unwrap().len(), size);

        // A wrong checksum: nothing is kept.
        let _ = fs::remove_file(&dest);
        let mut wrong = hash;
        wrong[0] ^= 1;
        let e = download(&asset, &wrong, &dest, &mut |_| {}).unwrap_err();
        assert!(e.to_string().contains("does not match"), "{e}");
        assert!(!dest.exists());
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 0, "the .part file is removed");
        let _ = fs::remove_dir_all(&dir);
    }
}
