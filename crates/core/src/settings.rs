//! The numeric settings and their measured ranges.
//!
//! Ranges were measured on an Odyssey G70D (LS32DG702EUXDU, firmware
//! T-PTMLDWWC-0090-2131.1): out-of-range writes answer -32002.

use std::fmt;
use std::str::FromStr;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Setting {
    Backlight,
    Contrast,
    Sharpness,
    Shadow,
    Color,
    Tint,
    Volume,
}

impl Setting {
    pub const ALL: [Setting; 7] = [
        Setting::Backlight,
        Setting::Contrast,
        Setting::Sharpness,
        Setting::Shadow,
        Setting::Color,
        Setting::Tint,
        Setting::Volume,
    ];

    pub fn method(self) -> &'static str {
        match self {
            Setting::Backlight => "backlightControl",
            Setting::Contrast => "contrastControl",
            Setting::Sharpness => "sharpnessControl",
            Setting::Shadow => "brightnessControl",
            Setting::Color => "colorControl",
            Setting::Tint => "tintControl",
            Setting::Volume => "directVolumeControl",
        }
    }

    pub fn field(self) -> &'static str {
        match self {
            Setting::Backlight => "backlight",
            Setting::Contrast => "contrast",
            Setting::Sharpness => "sharpness",
            Setting::Shadow => "brightness",
            Setting::Color => "color",
            Setting::Tint => "tint",
            Setting::Volume => "volume",
        }
    }

    /// CLI / config name.
    pub fn name(self) -> &'static str {
        match self {
            Setting::Backlight => "backlight",
            Setting::Contrast => "contrast",
            Setting::Sharpness => "sharpness",
            Setting::Shadow => "shadow",
            Setting::Color => "color",
            Setting::Tint => "tint",
            Setting::Volume => "volume",
        }
    }

    /// What the monitor's own menu calls it.
    pub fn label(self) -> &'static str {
        match self {
            Setting::Backlight => "Brightness",
            Setting::Contrast => "Contrast",
            Setting::Sharpness => "Sharpness",
            Setting::Shadow => "Shadow detail",
            Setting::Color => "Colour",
            Setting::Tint => "Tint (G/R)",
            Setting::Volume => "Volume",
        }
    }

    pub fn range(self) -> (i64, i64) {
        match self {
            Setting::Backlight | Setting::Contrast | Setting::Color => (0, 50),
            Setting::Sharpness => (0, 20),
            Setting::Shadow => (-5, 5),
            Setting::Tint => (-15, 15),
            Setting::Volume => (0, 100),
        }
    }

    pub fn clamp(self, v: i64) -> i64 {
        let (lo, hi) = self.range();
        tizen_levels::clamp(v, lo, hi)
    }

    /// `v` moved by `delta` and kept in range, for any `v` and `delta`.
    pub fn step(self, v: i64, delta: i64) -> i64 {
        let (lo, hi) = self.range();
        tizen_levels::step(v, delta, lo, hi)
    }

    /// Field name inside `getVideoStates` / `getTVStates` for bulk reads.
    pub fn snapshot_field(self) -> Option<(&'static str, &'static str)> {
        match self {
            Setting::Contrast => Some(("getVideoStates", "contrast")),
            Setting::Sharpness => Some(("getVideoStates", "sharpness")),
            Setting::Shadow => Some(("getVideoStates", "brightness")),
            Setting::Color => Some(("getVideoStates", "color")),
            Setting::Tint => Some(("getVideoStates", "tint")),
            Setting::Volume => Some(("getTVStates", "volume")),
            Setting::Backlight => None,
        }
    }
}

impl fmt::Display for Setting {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

impl FromStr for Setting {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, String> {
        let s = s.trim().to_ascii_lowercase();
        Ok(match s.as_str() {
            "backlight" | "brightness" | "b" => Setting::Backlight,
            "contrast" => Setting::Contrast,
            "sharpness" => Setting::Sharpness,
            "shadow" | "shadow-detail" | "black-level" => Setting::Shadow,
            "color" | "colour" | "saturation" => Setting::Color,
            "tint" => Setting::Tint,
            "volume" | "vol" => Setting::Volume,
            _ => {
                return Err(format!(
                    "unknown setting {s:?}; expected one of: {}",
                    Setting::ALL.iter().map(|s| s.name()).collect::<Vec<_>>().join(", ")
                ))
            }
        })
    }
}

/// A requested change: absolute value, percentage of range, or relative step.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    Abs(i64),
    Rel(i64),
}

impl Target {
    /// Parses `30`, `60%`, `+3`, `-3`. A leading sign always means relative.
    pub fn parse(s: &str, setting: Setting) -> Result<Target, String> {
        let s = s.trim();
        let bad = || format!("bad value {s:?}: use a number like 30, a percentage like 60%, or a step like +3 / -3");
        if let Some(p) = s.strip_suffix('%') {
            let pct: f64 = p.trim().parse().map_err(|_| bad())?;
            if !(0.0..=100.0).contains(&pct) {
                return Err(format!("percentage {pct} is outside 0-100"));
            }
            let (lo, hi) = setting.range();
            return Ok(Target::Abs(lo + ((hi - lo) as f64 * pct / 100.0).round() as i64));
        }
        if s.starts_with('+') || (s.starts_with('-') && setting.range().0 >= 0) {
            return s.parse::<i64>().map(Target::Rel).map_err(|_| bad());
        }
        s.parse::<i64>().map(Target::Abs).map_err(|_| bad())
    }

    pub fn resolve(self, setting: Setting, current: Option<i64>) -> Option<i64> {
        match self {
            Target::Abs(v) => Some(setting.clamp(v)),
            Target::Rel(d) => current.map(|c| setting.step(c, d)),
        }
    }

    /// Merge a newer request into an older pending one (latest wins; steps accumulate).
    pub fn merge(self, newer: Target) -> Target {
        match (self, newer) {
            (_, Target::Abs(v)) => Target::Abs(v),
            (Target::Abs(v), Target::Rel(d)) => Target::Abs(tizen_levels::add(v, d)),
            (Target::Rel(a), Target::Rel(b)) => Target::Rel(tizen_levels::add(a, b)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_targets() {
        let b = Setting::Backlight;
        assert_eq!(Target::parse("30", b), Ok(Target::Abs(30)));
        assert_eq!(Target::parse("60%", b), Ok(Target::Abs(30)));
        assert_eq!(Target::parse("100%", b), Ok(Target::Abs(50)));
        assert_eq!(Target::parse("+3", b), Ok(Target::Rel(3)));
        assert_eq!(Target::parse("-3", b), Ok(Target::Rel(-3)));
        assert!(Target::parse("abc", b).is_err());
        assert!(Target::parse("120%", b).is_err());
    }

    #[test]
    fn negative_is_absolute_for_signed_ranges() {
        assert_eq!(Target::parse("-3", Setting::Tint), Ok(Target::Abs(-3)));
        assert_eq!(Target::parse("+3", Setting::Tint), Ok(Target::Rel(3)));
        assert_eq!(Target::parse("50%", Setting::Tint), Ok(Target::Abs(0)));
    }

    #[test]
    fn resolve_clamps() {
        assert_eq!(Target::Rel(5).resolve(Setting::Backlight, Some(48)), Some(50));
        assert_eq!(Target::Rel(-5).resolve(Setting::Backlight, Some(2)), Some(0));
        assert_eq!(Target::Rel(1).resolve(Setting::Backlight, None), None);
        assert_eq!(Target::Abs(99).resolve(Setting::Sharpness, None), Some(20));
    }

    #[test]
    fn huge_steps_saturate_instead_of_wrapping() {
        // `tizenctl b +9223372036854775807` used to wrap to a negative value in
        // release builds and set the backlight to 0.
        assert_eq!(Target::Rel(i64::MAX).resolve(Setting::Backlight, Some(50)), Some(50));
        assert_eq!(Target::Rel(i64::MIN).resolve(Setting::Tint, Some(-15)), Some(-15));
        assert_eq!(Target::Rel(i64::MAX).merge(Target::Rel(1)), Target::Rel(i64::MAX));
        assert_eq!(Target::Abs(i64::MIN).merge(Target::Rel(-1)), Target::Abs(i64::MIN));
    }

    #[test]
    fn merge_rules() {
        assert_eq!(Target::Rel(3).merge(Target::Rel(3)), Target::Rel(6));
        assert_eq!(Target::Abs(10).merge(Target::Rel(3)), Target::Abs(13));
        assert_eq!(Target::Rel(3).merge(Target::Abs(7)), Target::Abs(7));
    }

    #[test]
    fn names_round_trip() {
        for s in Setting::ALL {
            assert_eq!(s.name().parse::<Setting>(), Ok(s));
        }
        assert_eq!("brightness".parse::<Setting>(), Ok(Setting::Backlight));
    }
}
