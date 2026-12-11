//! Capability checks.

use serde_json::{Map, Value};

use crate::device::{candidates, Choice, Device};
use crate::error::{Error, Result};

/// Every read-only call worth knowing about.
pub const GETTERS: &[&str] = &[
    "backlightControl",
    "getDeviceInformation",
    "getTVStates",
    "getVideoStates",
    "powerControl",
    "pictureModeControl",
    "colorToneControl",
    "contrastControl",
    "sharpnessControl",
    "brightnessControl",
    "colorControl",
    "tintControl",
    "directVolumeControl",
    "muteControl",
    "inputSourceControl",
    "energySavingSolutionControl",
    "contrastEnhancerControl",
    "peakBrightnessControl",
    "speakerSelectControl",
];

/// Calls every getter. Stops after the first one if the monitor is unreachable or
/// rejects the token, instead of waiting out every remaining call.
pub fn read_all(dev: &Device) -> Vec<(&'static str, Result<Value>)> {
    let mut out = Vec::new();
    for m in GETTERS {
        let r = dev.call(m, Map::new());
        let fatal = r.as_ref().err().is_some_and(is_fatal);
        out.push((*m, r));
        if fatal {
            break;
        }
    }
    out
}

/// Errors that mean nothing else will work either, unlike "not supported".
pub fn is_fatal(e: &Error) -> bool {
    e.is_offline()
        || e.needs_pairing()
        || matches!(e, Error::Busy { .. } | Error::CertMismatch { .. } | Error::Tls { .. })
}

/// The error `discover_*` returns when probing was skipped because it could not be undone.
pub fn is_skip(e: &Error) -> bool {
    matches!(e, Error::Other(m) if m.starts_with("skipped:"))
}

/// Human name for values the API reports as codes.
pub fn display_choice(c: Choice, value: &str) -> String {
    match (c, value) {
        // Seen on the G70D: OSD "Natural" reads back as "9" (and cannot be set over IP).
        (Choice::ColorTone, "9") => "Natural".to_string(),
        (Choice::ColorTone, "Warm1") => "Warm 1".to_string(),
        (Choice::ColorTone, "Warm2") => "Warm 2".to_string(),
        (Choice::ColorTone, "Cool1") => "Cool 1".to_string(),
        (Choice::ColorTone, "Cool2") => "Cool 2".to_string(),
        (Choice::Power, "powerOn") => "on".to_string(),
        (Choice::Power, "powerOff") => "off".to_string(),
        _ => value.to_string(),
    }
}

/// Finds which picture modes the monitor accepts by trying candidates, then restores
/// the original mode. Visible on screen while it runs.
pub fn discover_picture_modes(dev: &Device, mut progress: impl FnMut(&str, bool)) -> Result<Vec<String>> {
    let original = dev.get_choice(Choice::PictureMode)?;
    let mut list: Vec<String> = candidates::PICTURE_MODES.iter().map(|s| s.to_string()).collect();
    if !list.contains(&original) {
        list.insert(0, original.clone());
    }
    discover(dev, Choice::PictureMode, &original, &list, &mut progress)
}

/// Same for colour tone. The G70D reports tones as numeric strings ("9"), so
/// numbers are tried as well as names.
pub fn discover_color_tones(dev: &Device, mut progress: impl FnMut(&str, bool)) -> Result<Vec<String>> {
    let original = dev.get_choice(Choice::ColorTone)?;
    let mut list: Vec<String> = (0..=20).map(|i| i.to_string()).collect();
    list.extend(
        ["Standard", "Cool", "Cool1", "Cool2", "Warm", "Warm1", "Warm2", "Natural", "Custom"].map(String::from),
    );
    if !list.contains(&original) {
        list.insert(0, original.clone());
    }
    discover(dev, Choice::ColorTone, &original, &list, &mut progress)
}

fn discover(
    dev: &Device,
    c: Choice,
    original: &str,
    list: &[String],
    progress: &mut dyn FnMut(&str, bool),
) -> Result<Vec<String>> {
    // Some values can be read but not written (the G70D reports colour tone
    // "Natural" as "9" and refuses "9" as a setter value). Only probe when the
    // current value can be written back, or we could not undo the probe.
    match dev.set_choice(c, original) {
        Ok(_) => {}
        Err(Error::Refused { .. }) | Err(Error::InvalidParams { .. }) => {
            return Err(Error::Other(format!(
                "skipped: the current {} ({}) cannot be written back, so probing could not be undone",
                c.field(),
                display_choice(c, original)
            )))
        }
        Err(e) => return Err(e),
    }
    let mut accepted = Vec::new();
    let mut result = Ok(());
    for cand in list {
        if cand == original {
            accepted.push(cand.clone());
            progress(cand, true);
            continue;
        }
        match dev.set_choice(c, cand) {
            Ok(echo) => {
                // Some firmware echoes without switching; trust the read-back.
                let now = dev.get_choice(c).unwrap_or(echo);
                let ok = now == *cand;
                if ok {
                    accepted.push(cand.clone());
                }
                progress(cand, ok);
            }
            Err(Error::Refused { .. }) | Err(Error::InvalidParams { .. }) => progress(cand, false),
            Err(e) => {
                result = Err(e);
                break;
            }
        }
    }
    // Always try to put things back, even after an error.
    let restore = dev.set_choice(c, original);
    result?;
    restore?;
    Ok(accepted)
}
