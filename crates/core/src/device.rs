//! Typed API for one monitor.

use std::time::Duration;

use serde_json::{json, Map, Value};

use crate::error::{Error, Result};
use crate::lock::{NamedLock, PairingMarker};
use crate::rpc::{self, as_i64, as_string, PAIR_METHOD};
use crate::settings::{Setting, Target};
use crate::transport::{self, Fingerprint};

pub const DEFAULT_PORT: u16 = 1516;
pub const CALL_TIMEOUT: Duration = Duration::from_secs(6);
pub const PAIR_TIMEOUT: Duration = Duration::from_secs(75);

#[derive(Clone)]
pub struct Device {
    pub host: String,
    pub port: u16,
    /// The decrypted token: never print it (see the `Debug` impl).
    pub token: Option<String>,
    pub pin: Option<Fingerprint>,
    pub timeout: Duration,
}

impl std::fmt::Debug for Device {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Device")
            .field("host", &self.host)
            .field("port", &self.port)
            .field("token", &self.token.as_ref().map(|_| "<redacted>"))
            .field("pin", &self.pin.as_ref().map(transport::fingerprint_hex))
            .field("timeout", &self.timeout)
            .finish()
    }
}

/// Values that are strings rather than numbers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Choice {
    PictureMode,
    ColorTone,
    Input,
    Power,
    Mute,
    EnergySaving,
}

impl Choice {
    pub fn method(self) -> &'static str {
        match self {
            Choice::PictureMode => "pictureModeControl",
            Choice::ColorTone => "colorToneControl",
            Choice::Input => "inputSourceControl",
            Choice::Power => "powerControl",
            Choice::Mute => "muteControl",
            Choice::EnergySaving => "energySavingSolutionControl",
        }
    }
    pub fn field(self) -> &'static str {
        match self {
            Choice::PictureMode => "pictureMode",
            Choice::ColorTone => "colorTone",
            Choice::Input => "inputSource",
            Choice::Power => "power",
            Choice::Mute => "mute",
            Choice::EnergySaving => "energySavingSolution",
        }
    }
}

/// Every numeric setting, plus the `getTVStates` object.
pub type Readings = (Vec<(Setting, i64)>, Map<String, Value>);

#[derive(Debug, Clone, Default)]
pub struct DeviceInfo {
    pub model: String,
    pub serial: String,
    pub firmware: String,
}

impl Device {
    pub fn new(host: impl Into<String>, port: u16) -> Self {
        Device { host: host.into(), port, token: None, pin: None, timeout: CALL_TIMEOUT }
    }

    pub fn with_token(mut self, token: Option<String>, pin: Option<Fingerprint>) -> Self {
        self.token = token;
        self.pin = pin;
        self
    }

    /// Raw call. Serialised per host across processes, one retry on transient
    /// network errors for calls that are safe to repeat.
    pub fn call(&self, method: &str, params: Map<String, Value>) -> Result<Value> {
        if method != PAIR_METHOD && self.token.is_none() {
            return Err(Error::NotPaired);
        }
        if PairingMarker::is_raised(&self.host) {
            return Err(Error::Busy { host: self.host.clone() });
        }
        let body = rpc::build_request(method, self.token.as_deref(), &params);
        let _guard = NamedLock::device(&self.host, self.timeout + Duration::from_secs(2));
        let retry_ok = is_repeatable(method, &params);
        let mut attempt = 0;
        loop {
            attempt += 1;
            let res = transport::post(&self.host, self.port, &body, self.timeout, self.pin.as_ref()).and_then(|ex| {
                if ex.status != 200 {
                    return Err(Error::Http(format!("HTTP {}", ex.status)));
                }
                rpc::parse_response(method, &ex.body)
            });
            match res {
                Err(e) if retry_ok && attempt == 1 && e.is_transient() && !matches!(e, Error::Timeout { .. }) => {
                    std::thread::sleep(Duration::from_millis(150));
                    continue;
                }
                other => return other,
            }
        }
    }

    /// Asks the monitor for a token. Blocks until Allow/Deny is pressed or ~60 s pass.
    /// Returns the token and the certificate fingerprint to pin.
    ///
    /// Other calls to this monitor, from any process, fail fast with `Busy` meanwhile,
    /// so nothing overlaps the long-open pairing connection.
    pub fn pair(&self) -> Result<(String, Option<Fingerprint>)> {
        let _marker = PairingMarker::raise(&self.host);
        // Waits for a call already in flight to finish.
        let _guard = NamedLock::device(&self.host, self.timeout + Duration::from_secs(2));
        let body = rpc::build_request(PAIR_METHOD, None, &Map::new());
        let ex = transport::post(&self.host, self.port, &body, PAIR_TIMEOUT, None)?;
        if ex.status != 200 {
            return Err(Error::Http(format!("HTTP {}", ex.status)));
        }
        let result = rpc::parse_response(PAIR_METHOD, &ex.body)?;
        let token = result
            .get("AccessToken")
            .and_then(Value::as_str)
            .filter(|t| !t.is_empty())
            .ok_or_else(|| Error::Protocol("pairing reply had no AccessToken".into()))?;
        Ok((token.to_string(), ex.fingerprint))
    }

    /// Captures the fingerprint without sending anything authenticated.
    pub fn fetch_fingerprint(&self) -> Result<Option<Fingerprint>> {
        if PairingMarker::is_raised(&self.host) {
            return Err(Error::Busy { host: self.host.clone() });
        }
        // An unauthenticated getter: harmless, answered with a flat -32700.
        let body = rpc::build_request("powerControl", None, &Map::new());
        let _guard = NamedLock::device(&self.host, self.timeout + Duration::from_secs(2));
        Ok(transport::post(&self.host, self.port, &body, self.timeout, None)?.fingerprint)
    }

    /// Whether the IP Control port takes connections (IP Remote is on). Even a bare
    /// connection counts as overlapping one in flight, so this waits its turn too.
    pub fn port_open(&self) -> bool {
        // A pairing request is holding a connection open right now.
        if PairingMarker::is_raised(&self.host) {
            return true;
        }
        let _guard = NamedLock::device(&self.host, self.timeout + Duration::from_secs(2));
        transport::port_open(&self.host, self.port, Duration::from_millis(800))
    }

    fn one(field: &str, v: Value) -> Map<String, Value> {
        let mut m = Map::new();
        m.insert(field.to_string(), v);
        m
    }

    fn field_of(result: &Value, method: &str, field: &str) -> Result<Value> {
        result
            .get(field)
            .cloned()
            .ok_or_else(|| Error::Protocol(format!("`{method}` reply has no `{field}`: {result}")))
    }

    fn tizen(s: Setting) -> Result<(&'static str, &'static str)> {
        s.tizen().ok_or_else(|| Error::Unsupported(format!("Samsung monitors have no {} setting", s.name())))
    }

    pub fn get(&self, s: Setting) -> Result<i64> {
        let (method, field) = Self::tizen(s)?;
        let r = self.call(method, Map::new())?;
        let v = Self::field_of(&r, method, field)?;
        as_i64(&v).ok_or_else(|| Error::Protocol(format!("`{field}` is not a number: {v}")))
    }

    /// Sets an absolute value (clamped to the measured range). Returns the value the monitor echoed.
    pub fn set(&self, s: Setting, value: i64) -> Result<i64> {
        let (method, field) = Self::tizen(s)?;
        let value = s.clamp(value);
        let r = self.call(method, Self::one(field, json!(value)))?;
        Ok(r.get(field).and_then(as_i64).unwrap_or(value))
    }

    /// Applies an absolute or relative change, reading first when relative.
    pub fn apply(&self, s: Setting, t: Target) -> Result<i64> {
        let current = match t {
            Target::Rel(_) => Some(self.get(s)?),
            Target::Abs(_) => None,
        };
        let v = t.resolve(s.range(), current).expect("current is known for relative targets");
        if current == Some(v) {
            return Ok(v);
        }
        self.set(s, v)
    }

    pub fn get_choice(&self, c: Choice) -> Result<String> {
        let r = self.call(c.method(), Map::new())?;
        let v = Self::field_of(&r, c.method(), c.field())?;
        as_string(&v).ok_or_else(|| Error::Protocol(format!("`{}` has unexpected value {v}", c.field())))
    }

    pub fn set_choice(&self, c: Choice, value: &str) -> Result<String> {
        let r = self.call(c.method(), Self::one(c.field(), json!(value)))?;
        Ok(r.get(c.field()).and_then(as_string).unwrap_or_else(|| value.to_string()))
    }

    pub fn power_on(&self) -> Result<()> {
        self.set_choice(Choice::Power, "powerOn").map(|_| ())
    }
    pub fn power_off(&self) -> Result<()> {
        self.set_choice(Choice::Power, "powerOff").map(|_| ())
    }
    pub fn reboot(&self) -> Result<()> {
        self.set_choice(Choice::Power, "reboot").map(|_| ())
    }

    pub fn muted(&self) -> Result<bool> {
        Ok(self.get_choice(Choice::Mute)? == "muteOn")
    }
    pub fn set_mute(&self, on: bool) -> Result<bool> {
        Ok(self.set_choice(Choice::Mute, if on { "muteOn" } else { "muteOff" })? == "muteOn")
    }

    pub fn info(&self) -> Result<DeviceInfo> {
        let r = self.call("getDeviceInformation", Map::new())?;
        let s = |k: &str| r.get(k).and_then(as_string).unwrap_or_default();
        Ok(DeviceInfo { model: s("modelID"), serial: s("serialNumber"), firmware: s("FWVersion") })
    }

    /// `getTVStates`: speakerSelect, volume, mute, pictureSize, pictureMode, soundMode, inputSource.
    pub fn tv_states(&self) -> Result<Map<String, Value>> {
        self.object("getTVStates")
    }

    /// `getVideoStates`: contrast, sharpness, brightness (shadow detail), color, tint.
    pub fn video_states(&self) -> Result<Map<String, Value>> {
        self.object("getVideoStates")
    }

    fn object(&self, method: &str) -> Result<Map<String, Value>> {
        match self.call(method, Map::new())? {
            Value::Object(m) => Ok(m),
            other => Err(Error::Protocol(format!("`{method}` returned {other}"))),
        }
    }

    /// Reads every numeric setting in three calls.
    pub fn read_all(&self) -> Result<Vec<(Setting, i64)>> {
        Ok(self.read_all_with_tv(&|| false)?.unwrap_or_default().0)
    }

    /// Like `read_all`, also returning the `getTVStates` object it fetched
    /// (input, picture mode, mute...), so callers need not ask for it again.
    ///
    /// It takes three calls. When `stop` is true between two of them, it gives up and
    /// returns None, so that a change the user is waiting for can go first.
    pub fn read_all_with_tv(&self, stop: &dyn Fn() -> bool) -> Result<Option<Readings>> {
        let mut out = vec![(Setting::Backlight, self.get(Setting::Backlight)?)];
        if stop() {
            return Ok(None);
        }
        let video = self.video_states().unwrap_or_default();
        if stop() {
            return Ok(None);
        }
        let tv = self.tv_states().unwrap_or_default();
        for s in Setting::TIZEN {
            if let Some((method, field)) = s.snapshot_field() {
                let src = if method == "getVideoStates" { &video } else { &tv };
                if let Some(v) = src.get(field).and_then(as_i64) {
                    out.push((s, v));
                }
            }
        }
        Ok(Some((out, tv)))
    }
}

/// Whether a call may be sent again after a network error that might have come
/// after the monitor acted on it. Getters and absolute setters are; the remote's
/// keys toggle, and power commands must not be doubled (a second `reboot`, or a
/// power key that turns the monitor back off).
fn is_repeatable(method: &str, params: &Map<String, Value>) -> bool {
    match method {
        PAIR_METHOD | "remoteKeyControl" => false,
        "powerControl" => params.is_empty(),
        _ => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toggles_are_never_resent() {
        let get = Map::new();
        let set = Device::one("power", json!("powerOff"));
        assert!(is_repeatable("powerControl", &get));
        assert!(!is_repeatable("powerControl", &set));
        assert!(!is_repeatable("remoteKeyControl", &Device::one("remoteKey", json!("power"))));
        assert!(is_repeatable("backlightControl", &Device::one("backlight", json!(30))));
    }

    #[test]
    fn debug_hides_the_token() {
        let d = Device::new("192.0.2.10", DEFAULT_PORT).with_token(Some("secret-token-123".into()), None);
        let s = format!("{d:?}");
        assert!(!s.contains("secret-token-123") && s.contains("redacted"), "{s}");
    }
}

/// Values worth offering in menus. The monitor has no "list modes" call, so the
/// lists are found by trying candidates (see `probe::discover_choices`).
pub mod candidates {
    /// Names from Samsung's OCF picture-mode list plus the PC/Game variants seen on monitors.
    pub const PICTURE_MODES: &[&str] = &[
        "GamePC",
        "Game",
        "Standard",
        "StandardPC",
        "Dynamic",
        "DynamicPC",
        "Movie",
        "MoviePC",
        "FilmmakerMode",
        "FilmmakerModePC",
        "Eco",
        "EcoPC",
        "Natural",
        "NaturalPC",
        "Entertainment",
        "EntertainmentPC",
        "Relax",
        "RelaxPC",
        "Intelligent",
        "Graphic",
        "GraphicPC",
        "Custom",
        "sRGB",
        "Cinema",
        "FPS",
        "RTS",
        "RPG",
        "AOS",
    ];
    pub const INPUTS: &[&str] = &["HDMI1", "HDMI2", "HDMI3", "DISPLAY PORT", "DisplayPort", "USB-C", "TV"];
}
