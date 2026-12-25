//! `%APPDATA%\tizenctl\config.toml`, shared by the CLI and the tray app.

use std::fs;
use std::path::PathBuf;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::device::{Device, DEFAULT_PORT};
use crate::discovery::Found;
use crate::error::{Error, Result};
use crate::lock::NamedLock;
use crate::schedule::Schedule;
use crate::secret;
use crate::transport::{fingerprint_hex, parse_fingerprint};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub struct Config {
    pub general: General,
    #[serde(rename = "monitor")]
    pub monitors: Vec<Monitor>,
    pub schedule: Schedule,
    /// Names for DDC/CI monitors and laptop screens, and which to hide. They are found by themselves;
    /// these entries are optional.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub ddc: Vec<DdcEntry>,
}

/// Settings for one DDC/CI monitor or laptop screen, by the id `tizenctl list` shows.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub struct DdcEntry {
    pub id: String,
    /// Its name in tizenctl, instead of its model name.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub name: String,
    /// Leave it out of the tray app and the CLI.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub hide: bool,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "kebab-case")]
pub enum FollowPower {
    /// Never touch monitor power automatically.
    #[default]
    Off,
    /// Turn monitors off when the PC sleeps, on when it resumes.
    Sleep,
    /// Also follow Windows turning the displays off and on.
    Display,
}

/// Which releases updates come from.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "kebab-case")]
pub enum Channel {
    /// Final releases only.
    #[default]
    Stable,
    /// Pre-releases (`vX.Y.Z-beta.N`) too: whichever release is newest.
    Beta,
}

impl Channel {
    pub fn name(self) -> &'static str {
        match self {
            Channel::Stable => "stable",
            Channel::Beta => "beta",
        }
    }
}

impl std::str::FromStr for Channel {
    type Err = String;
    fn from_str(s: &str) -> std::result::Result<Channel, String> {
        match s.to_ascii_lowercase().as_str() {
            "stable" => Ok(Channel::Stable),
            "beta" => Ok(Channel::Beta),
            _ => Err(format!("unknown update channel {s:?} (stable or beta)")),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct General {
    /// Backlight change per hotkey press / CLI `up`/`down`.
    pub step: i64,
    /// Move all monitors together from the tray slider.
    pub link: bool,
    pub hotkey_up: String,
    pub hotkey_down: String,
    /// Show the brightness indicator after a hotkey.
    pub show_indicator: bool,
    /// The tray app's colour: a hue in degrees (Material's HCT scale: about 25 is red, 145
    /// green, 255 blue). None: from the Windows accent colour.
    pub hue: Option<u16>,
    pub follow_power: FollowPower,
    /// Also send wake-on-LAN when powering on.
    pub wake_on_lan: bool,
    /// For `sunrise` / `sunset` schedule entries.
    pub latitude: Option<f64>,
    pub longitude: Option<f64>,
    /// Let the tray app look for a new release now and then (GitHub, twice a day).
    pub check_updates: bool,
    /// `stable` (final releases) or `beta` (pre-releases too).
    pub update_channel: Channel,
}

impl Default for General {
    fn default() -> Self {
        General {
            step: 5,
            link: true,
            hotkey_up: "Ctrl+Alt+PageUp".into(),
            hotkey_down: "Ctrl+Alt+PageDown".into(),
            show_indicator: true,
            hue: None,
            follow_power: FollowPower::Off,
            wake_on_lan: true,
            latitude: None,
            longitude: None,
            check_updates: true,
            update_channel: Channel::Stable,
        }
    }
}

#[derive(Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub struct Monitor {
    pub name: String,
    pub host: String,
    pub port: u16,
    /// DPAPI-protected access token (`dpapi:<hex>`); a plain token is accepted too.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub token: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub cert_sha256: String,
    /// Stable id from `:8001/api/v2/`, used to find the monitor again if its IP changes.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub duid: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub mac: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub model: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub firmware: String,
    /// Picture modes this monitor accepted during `tizenctl probe --modes`.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub picture_modes: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub color_tones: Vec<String>,
    /// Inputs offered in menus.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub inputs: Vec<String>,
}

/// Leaves the token out: it may be stored in plain text.
impl std::fmt::Debug for Monitor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Monitor")
            .field("name", &self.name)
            .field("host", &self.host)
            .field("port", &self.port)
            .field("token", &if self.token.is_empty() { "" } else { "<redacted>" })
            .field("cert_sha256", &self.cert_sha256)
            .field("duid", &self.duid)
            .field("mac", &self.mac)
            .field("model", &self.model)
            .field("firmware", &self.firmware)
            .field("picture_modes", &self.picture_modes)
            .field("color_tones", &self.color_tones)
            .field("inputs", &self.inputs)
            .finish()
    }
}

impl Monitor {
    pub fn new(name: &str, host: &str) -> Self {
        Monitor { name: name.into(), host: host.into(), port: DEFAULT_PORT, ..Default::default() }
    }

    /// The configured port, or the IP Control default when it is unset (0).
    pub fn effective_port(&self) -> u16 {
        if self.port == 0 {
            DEFAULT_PORT
        } else {
            self.port
        }
    }

    pub fn device(&self) -> Result<Device> {
        let pin = self.pin().map_err(Error::Config)?;
        let token = if self.token.is_empty() { None } else { Some(secret::unprotect(&self.token)?) };
        Ok(Device::new(&self.host, self.effective_port()).with_token(token, pin))
    }

    /// The pinned certificate. A malformed value is an error, never "no pin":
    /// silently dropping the pin would send the token to any host.
    fn pin(&self) -> std::result::Result<Option<[u8; 32]>, String> {
        if self.cert_sha256.is_empty() {
            return Ok(None);
        }
        parse_fingerprint(&self.cert_sha256).map(Some).ok_or_else(|| {
            format!(
                "monitor {:?}: cert_sha256 is not a SHA-256 fingerprint (64 hex digits); fix it or pair again",
                self.name
            )
        })
    }

    pub fn device_with_timeout(&self, t: Duration) -> Result<Device> {
        let mut d = self.device()?;
        d.timeout = t;
        Ok(d)
    }

    pub fn store_pairing(&mut self, token: &str, fp: Option<[u8; 32]>) -> Result<()> {
        self.token = secret::protect(token)?;
        if let Some(fp) = fp {
            self.cert_sha256 = fingerprint_hex(&fp);
        }
        Ok(())
    }

    pub fn is_paired(&self) -> bool {
        !self.token.is_empty()
    }

    pub fn inputs_or_default(&self) -> Vec<String> {
        if self.inputs.is_empty() {
            vec!["HDMI1".into(), "HDMI2".into(), "DISPLAY PORT".into()]
        } else {
            self.inputs.clone()
        }
    }
}

pub fn dir() -> PathBuf {
    let base = std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."));
    base.join("tizenctl")
}

pub fn path() -> PathBuf {
    std::env::var_os("TIZENCTL_CONFIG").map(PathBuf::from).unwrap_or_else(|| dir().join("config.toml"))
}

impl Config {
    pub fn load() -> Result<Config> {
        let p = path();
        match fs::read_to_string(&p) {
            Ok(s) => Config::parse(&s).map_err(|e| Error::Config(format!("{}: {e}", p.display()))),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Config::default()),
            Err(e) => Err(Error::Config(format!("{}: {e}", p.display()))),
        }
    }

    pub fn parse(s: &str) -> std::result::Result<Config, String> {
        let c: Config = toml::from_str(s).map_err(|e| e.to_string())?;
        c.validate()?;
        Ok(c)
    }

    pub fn validate(&self) -> std::result::Result<(), String> {
        let mut seen = std::collections::HashSet::new();
        for m in &self.monitors {
            check_name(&m.name)?;
            m.pin()?;
            if !seen.insert(m.name.to_ascii_lowercase()) {
                return Err(format!("monitor name {:?} is used twice", m.name));
            }
            if m.host.trim().is_empty() {
                return Err(format!("monitor {:?} has no host", m.name));
            }
        }
        let mut ids = std::collections::HashSet::new();
        for d in &self.ddc {
            if d.id.trim().is_empty() {
                return Err("a [[ddc]] entry has no id (see `tizenctl list`)".into());
            }
            if !ids.insert(d.id.as_str()) {
                return Err(format!("[[ddc]] id {:?} is listed twice", d.id));
            }
            if !d.name.is_empty() {
                check_name(&d.name)?;
                if !seen.insert(d.name.to_ascii_lowercase()) {
                    return Err(format!("monitor name {:?} is used twice", d.name));
                }
            }
        }
        if let Some(h) = self.general.hue.filter(|h| *h >= 360) {
            return Err(format!("general.hue = {h} is outside 0..359"));
        }
        // Out of range, sunrise and sunset would quietly never come (as in polar night).
        for (what, v, max) in [("latitude", self.general.latitude, 90.0), ("longitude", self.general.longitude, 180.0)]
        {
            if let Some(v) = v.filter(|v| !(-max..=max).contains(v)) {
                return Err(format!("general.{what} = {v} is outside -{max}..{max}"));
            }
        }
        self.schedule.validate()
    }

    pub fn to_toml(&self) -> String {
        let body = toml::to_string_pretty(self).expect("config always serialises");
        format!("{HEADER}\n{body}")
    }

    /// Loads the file, applies `f`, validates and saves, all under a lock shared with
    /// the other program. Use this instead of `save` on a config loaded earlier, so
    /// changes the CLI or tray made since then are kept. Refuses to touch a file
    /// that does not parse.
    pub fn update<T>(f: impl FnOnce(&mut Config) -> Result<T>) -> Result<(Config, T)> {
        let _lock = NamedLock::config(Duration::from_secs(5));
        let mut c = Config::load()?;
        let t = f(&mut c)?;
        c.validate().map_err(Error::Config)?;
        c.save()?;
        Ok((c, t))
    }

    /// The configured monitor a discovered device is. The stable device id wins;
    /// an address only counts when one side has no id, because addresses get reused.
    pub fn find_found(&self, f: &Found) -> Option<&Monitor> {
        let by_id = |m: &&Monitor| !f.duid.is_empty() && m.duid == f.duid;
        let by_host = |m: &&Monitor| m.host == f.host && (m.duid.is_empty() || f.duid.is_empty());
        self.monitors.iter().find(by_id).or_else(|| self.monitors.iter().find(by_host))
    }

    /// Points monitors at their new address when their device id answered somewhere
    /// else. Returns `name: old -> new` for each move.
    pub fn update_hosts(&mut self, found: &[Found]) -> Vec<String> {
        let mut moved = Vec::new();
        for f in found.iter().filter(|f| !f.duid.is_empty()) {
            if let Some(m) = self.monitors.iter_mut().find(|m| m.duid == f.duid && m.host != f.host) {
                moved.push(format!("{}: {} -> {}", m.name, m.host, f.host));
                m.host = f.host.clone();
            }
        }
        moved
    }

    /// Writes atomically (temp file + rename) so the tray never reads half a file.
    pub fn save(&self) -> Result<()> {
        let p = path();
        if let Some(parent) = p.parent() {
            fs::create_dir_all(parent).map_err(|e| Error::Config(format!("{}: {e}", parent.display())))?;
        }
        let tmp = p.with_extension("toml.tmp");
        fs::write(&tmp, self.to_toml()).map_err(|e| Error::Config(format!("{}: {e}", tmp.display())))?;
        fs::rename(&tmp, &p).map_err(|e| Error::Config(format!("{}: {e}", p.display())))
    }

    pub fn monitor(&self, name: &str) -> Option<&Monitor> {
        self.monitors.iter().find(|m| m.name.eq_ignore_ascii_case(name))
    }

    pub fn monitor_mut(&mut self, name: &str) -> Option<&mut Monitor> {
        self.monitors.iter_mut().find(|m| m.name.eq_ignore_ascii_case(name))
    }

    /// Resolves `-m` arguments (names, or `all`) to monitors. Empty = all.
    pub fn select(&self, names: &[String]) -> Result<Vec<&Monitor>> {
        if self.monitors.is_empty() {
            return Err(Error::Config("no monitors configured; run `tizenctl setup`".into()));
        }
        if names.is_empty() || names.iter().any(|n| n.eq_ignore_ascii_case("all")) {
            return Ok(self.monitors.iter().collect());
        }
        names
            .iter()
            .map(|n| {
                self.monitor(n).ok_or_else(|| {
                    Error::Config(format!(
                        "no monitor named {n:?} (configured: {})",
                        self.monitors.iter().map(|m| m.name.as_str()).collect::<Vec<_>>().join(", ")
                    ))
                })
            })
            .collect()
    }
}

/// Monitor names end up on command lines (`-m NAME`, the tray's "Pair again"), so
/// they are kept to letters, digits, spaces, `-` and `_`.
pub fn check_name(name: &str) -> std::result::Result<(), String> {
    if name.trim().is_empty() {
        return Err("a [[monitor]] has an empty name".into());
    }
    if name != name.trim() || name.chars().count() > 32 {
        return Err(format!("monitor name {name:?}: no leading or trailing spaces, at most 32 characters"));
    }
    if !name.chars().all(|c| c.is_alphanumeric() || matches!(c, ' ' | '-' | '_')) {
        return Err(format!("monitor name {name:?}: use only letters, digits, spaces, '-' and '_'"));
    }
    if name.eq_ignore_ascii_case("all") {
        return Err("the name \"all\" is reserved (`-m all` means every monitor)".into());
    }
    Ok(())
}

const HEADER: &str = "\
# tizenctl configuration (shared by tizenctl.exe and tizenctl-tray.exe).
# The tray app reloads this file automatically when it changes.
#
# Hotkeys: modifiers Ctrl, Alt, Shift, Win joined with '+', then a key such as
#   PageUp, PageDown, Up, Down, F1-F24, A-Z, 0-9, Num+, Num-.
# follow_power: \"off\", \"sleep\" (PC sleep/resume) or \"display\" (also Windows display off/on).
# hue: the tray app's colour, 0..359. Without it, it takes the Windows accent colour.
#
# Schedule entries:  [[schedule.entry]]  at = \"07:30\" | \"sunrise\" | \"sunset-30m\" | \"sunrise+1h\"
#                    backlight = 0..50   monitors = [\"Left\"] (optional, default all)
# sunrise/sunset need general.latitude and general.longitude.
# step and schedule backlight are on Samsung's 0-50 scale; other monitors get the
# same fraction of their own scale (backlight = 25 is half brightness on both).
#
# DDC/CI monitors and laptop screens are found by themselves. To rename or hide one, add
#   [[ddc]]  id = \"...\" (from `tizenctl list`)  name = \"Desk\"  hide = true
";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_hue_is_optional_and_in_degrees() {
        let c = Config::parse("[general]\nhue = 255").unwrap();
        assert_eq!(c.general.hue, Some(255));
        assert_eq!(Config::parse(&c.to_toml()).unwrap(), c);
        assert!(Config::parse("[general]\nhue = 360").unwrap_err().contains("hue"));
        // Following Windows leaves it out.
        assert_eq!(Config::parse("").unwrap().general.hue, None);
        assert!(!Config::default().to_toml().contains("\nhue"));
    }

    #[test]
    fn round_trip() {
        let mut c = Config::default();
        c.monitors.push(Monitor::new("Left", "192.0.2.10"));
        c.monitors[0].picture_modes = vec!["GamePC".into()];
        c.general.latitude = Some(51.5);
        c.schedule.entries.push(crate::schedule::Entry { at: "sunset-30m".into(), backlight: 20, monitors: vec![] });
        let s = c.to_toml();
        assert_eq!(Config::parse(&s).unwrap(), c);
    }

    #[test]
    fn empty_and_partial_files_get_defaults() {
        let c = Config::parse("").unwrap();
        assert_eq!(c.general.step, 5);
        let c = Config::parse("[general]\nstep = 2\n[[monitor]]\nname='A'\nhost='1.2.3.4'\n").unwrap();
        assert_eq!(c.general.step, 2);
        assert_eq!(c.general.hotkey_up, "Ctrl+Alt+PageUp");
        assert_eq!(c.monitors[0].port, 0);
        assert_eq!(c.monitors[0].device().unwrap().port, DEFAULT_PORT);
    }

    #[test]
    fn coordinates_in_range() {
        assert!(Config::parse("[general]\nlatitude = 51.5\nlongitude = -0.1\n").is_ok());
        assert!(Config::parse("[general]\nlatitude = -90.0\nlongitude = 180.0\n").is_ok());
        for bad in ["latitude = 91.0", "latitude = -90.5", "longitude = 181.0", "longitude = nan", "latitude = inf"] {
            assert!(Config::parse(&format!("[general]\n{bad}\n")).is_err(), "{bad}");
        }
    }

    #[test]
    fn rejects_duplicates() {
        let s = "[[monitor]]\nname='A'\nhost='1'\n[[monitor]]\nname='a'\nhost='2'\n";
        assert!(Config::parse(s).is_err());
    }

    #[test]
    fn ddc_entries() {
        let mut c = Config::default();
        c.monitors.push(Monitor::new("Left", "192.0.2.10"));
        c.ddc.push(DdcEntry { id: "DEL41B8#1".into(), name: "Desk".into(), hide: false });
        c.ddc.push(DdcEntry { id: "GSM5B7F#2".into(), name: String::new(), hide: true });
        let s = c.to_toml();
        assert!(!s.contains("hide = false"), "{s}");
        assert_eq!(Config::parse(&s).unwrap(), c);
        // Names follow the monitor rules and are unique across both kinds.
        let mon = "[[monitor]]\nname='Left'\nhost='192.0.2.10'\n";
        for bad in [
            "[[ddc]]\nname='Desk'\n",
            "[[ddc]]\nid='A'\n[[ddc]]\nid='A'\n",
            "[[ddc]]\nid='A'\nname='all'\n",
            "[[ddc]]\nid='A'\nname='left'\n",
            "[[ddc]]\nid='A'\nname='Desk'\n[[ddc]]\nid='B'\nname='desk'\n",
        ] {
            assert!(Config::parse(&format!("{mon}{bad}")).is_err(), "{bad}");
        }
    }

    #[test]
    fn names_are_command_line_safe() {
        for good in ["Left", "Right 2", "desk-left", "Ecran_1"] {
            assert!(check_name(good).is_ok(), "{good}");
        }
        for bad in ["", " Left", "R&D", "a,b", "x\"y", "100%", "all", "ALL"] {
            assert!(check_name(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn malformed_pin_is_an_error_not_no_pin() {
        let mut m = Monitor::new("Left", "192.0.2.10");
        // 63 hex digits.
        m.cert_sha256 = "8e0c2feb486f165f254ae6a0dbb0d79b77b543a2d1be3a9d150a0c98f3793d1".into();
        assert!(m.device().is_err());
        let mut c = Config::default();
        c.monitors.push(m);
        assert!(c.validate().is_err());
    }

    fn found(host: &str, duid: &str) -> Found {
        Found { host: host.into(), duid: duid.into(), ..Default::default() }
    }

    #[test]
    fn device_id_beats_a_reused_address() {
        let mut c = Config::default();
        c.monitors.push(Monitor { duid: "uuid:a".into(), ..Monitor::new("A", "192.0.2.10") });
        c.monitors.push(Monitor { duid: "uuid:b".into(), ..Monitor::new("B", "192.0.2.11") });
        // B now has A's old address, and A is off.
        let f = found("192.0.2.10", "uuid:b");
        assert_eq!(c.find_found(&f).unwrap().name, "B");
        assert_eq!(c.update_hosts(std::slice::from_ref(&f)), vec!["B: 192.0.2.11 -> 192.0.2.10".to_string()]);
        assert_eq!(c.find_found(&f).unwrap().name, "B");
        // An unknown device id never matches by address.
        assert!(c.find_found(&found("192.0.2.11", "uuid:c")).is_none());
        // Without ids, the address is all there is.
        c.monitors.push(Monitor::new("C", "192.0.2.12"));
        assert_eq!(c.find_found(&found("192.0.2.12", "")).unwrap().name, "C");
    }

    #[test]
    fn select_names() {
        let mut c = Config::default();
        c.monitors.push(Monitor::new("Left", "1"));
        c.monitors.push(Monitor::new("Right", "2"));
        assert_eq!(c.select(&[]).unwrap().len(), 2);
        assert_eq!(c.select(&["right".into()]).unwrap()[0].host, "2");
        assert!(c.select(&["middle".into()]).is_err());
    }
}
