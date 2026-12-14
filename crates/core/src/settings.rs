//! The numeric settings and their ranges.
//!
//! Samsung ranges were measured on an Odyssey G70D (LS32DG702EUXDU, firmware
//! T-PTMLDWWC-0090-2131.1): out-of-range writes answer -32002. A DDC/CI monitor
//! reports its own maximum for each setting, so code that handles both takes the
//! range as an argument.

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
    // DDC/CI only: the colour gains and black levels.
    RedGain,
    GreenGain,
    BlueGain,
    RedBlack,
    GreenBlack,
    BlueBlack,
}

impl Setting {
    pub const ALL: [Setting; 13] = [
        Setting::Backlight,
        Setting::Contrast,
        Setting::Sharpness,
        Setting::Shadow,
        Setting::Color,
        Setting::Tint,
        Setting::Volume,
        Setting::RedGain,
        Setting::GreenGain,
        Setting::BlueGain,
        Setting::RedBlack,
        Setting::GreenBlack,
        Setting::BlueBlack,
    ];

    /// The settings Samsung's IP Control has.
    pub const TIZEN: [Setting; 7] = [
        Setting::Backlight,
        Setting::Contrast,
        Setting::Sharpness,
        Setting::Shadow,
        Setting::Color,
        Setting::Tint,
        Setting::Volume,
    ];

    /// The IP Control method and its value field, if Samsung monitors have this setting.
    pub fn tizen(self) -> Option<(&'static str, &'static str)> {
        Some(match self {
            Setting::Backlight => ("backlightControl", "backlight"),
            Setting::Contrast => ("contrastControl", "contrast"),
            Setting::Sharpness => ("sharpnessControl", "sharpness"),
            Setting::Shadow => ("brightnessControl", "brightness"),
            Setting::Color => ("colorControl", "color"),
            Setting::Tint => ("tintControl", "tint"),
            Setting::Volume => ("directVolumeControl", "volume"),
            _ => return None,
        })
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
            Setting::RedGain => "red-gain",
            Setting::GreenGain => "green-gain",
            Setting::BlueGain => "blue-gain",
            Setting::RedBlack => "red-black",
            Setting::GreenBlack => "green-black",
            Setting::BlueBlack => "blue-black",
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
            Setting::RedGain => "Red",
            Setting::GreenGain => "Green",
            Setting::BlueGain => "Blue",
            Setting::RedBlack => "Red black level",
            Setting::GreenBlack => "Green black level",
            Setting::BlueBlack => "Blue black level",
        }
    }

    /// The Samsung range, or 0-100 for the settings only DDC/CI monitors have (each
    /// reports its own maximum).
    pub fn range(self) -> (i64, i64) {
        match self {
            Setting::Backlight | Setting::Contrast | Setting::Color => (0, 50),
            Setting::Sharpness => (0, 20),
            Setting::Shadow => (-5, 5),
            Setting::Tint => (-15, 15),
            _ => (0, 100),
        }
    }

    pub fn clamp(self, v: i64) -> i64 {
        clamp(v, self.range())
    }

    /// `v` moved by `delta` and kept in range, for any `v` and `delta`.
    pub fn step(self, v: i64, delta: i64) -> i64 {
        step(v, delta, self.range())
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
            _ => None,
        }
    }
}

/// A range of values, lowest and highest.
pub type Range = (i64, i64);

pub fn clamp(v: i64, (lo, hi): Range) -> i64 {
    tizen_levels::clamp(v, lo, hi)
}

/// `v` moved by `delta` and kept in `range`, for any `v` and `delta`.
pub fn step(v: i64, delta: i64, (lo, hi): Range) -> i64 {
    tizen_levels::step(v, delta, lo, hi)
}

/// `v` on `from` moved to the same fraction of `to`, rounded: brightness on a
/// Samsung monitor (0-50) to a DDC/CI one (0-100, say) and back.
pub fn scale(v: i64, from: Range, to: Range) -> i64 {
    let (span_from, span_to) = (from.1 as f64 - from.0 as f64, to.1 as f64 - to.0 as f64);
    if span_from <= 0.0 {
        return to.0;
    }
    let f = ((v as f64 - from.0 as f64) / span_from).clamp(0.0, 1.0);
    clamp(to.0 + (f * span_to).round() as i64, to)
}

/// A step of `delta` on `from`, as a step on `to`: at least one unit when `delta`
/// isn't zero, so a small step still moves a monitor with a coarse scale.
pub fn scale_step(delta: i64, from: Range, to: Range) -> i64 {
    let (span_from, span_to) = (from.1 as f64 - from.0 as f64, to.1 as f64 - to.0 as f64);
    if delta == 0 || span_from <= 0.0 {
        return 0;
    }
    let d = (delta as f64 * span_to / span_from).round();
    let d = if d == 0.0 { delta.signum() as f64 } else { d };
    d.clamp(i64::MIN as f64, i64::MAX as f64) as i64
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
            "red-gain" | "red" => Setting::RedGain,
            "green-gain" | "green" => Setting::GreenGain,
            "blue-gain" | "blue" => Setting::BlueGain,
            "red-black" => Setting::RedBlack,
            "green-black" => Setting::GreenBlack,
            "blue-black" => Setting::BlueBlack,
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
    /// Parses `30`, `60%`, `+3`, `-3` for a setting whose values span `range`. A
    /// leading `+` always means relative, and so does `-` unless the range has
    /// negative values.
    pub fn parse(s: &str, (lo, hi): Range) -> Result<Target, String> {
        let s = s.trim();
        let bad = || format!("bad value {s:?}: use a number like 30, a percentage like 60%, or a step like +3 / -3");
        if let Some(p) = s.strip_suffix('%') {
            let pct: f64 = p.trim().parse().map_err(|_| bad())?;
            if !(0.0..=100.0).contains(&pct) {
                return Err(format!("percentage {pct} is outside 0-100"));
            }
            return Ok(Target::Abs(lo + ((hi - lo) as f64 * pct / 100.0).round() as i64));
        }
        if s.starts_with('+') || (s.starts_with('-') && lo >= 0) {
            return s.parse::<i64>().map(Target::Rel).map_err(|_| bad());
        }
        s.parse::<i64>().map(Target::Abs).map_err(|_| bad())
    }

    /// The value to set, kept in `range`. A relative target needs the current value.
    pub fn resolve(self, range: Range, current: Option<i64>) -> Option<i64> {
        match self {
            Target::Abs(v) => Some(clamp(v, range)),
            Target::Rel(d) => current.map(|c| step(c, d, range)),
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
        let b = Setting::Backlight.range();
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
        let tint = Setting::Tint.range();
        assert_eq!(Target::parse("-3", tint), Ok(Target::Abs(-3)));
        assert_eq!(Target::parse("+3", tint), Ok(Target::Rel(3)));
        assert_eq!(Target::parse("50%", tint), Ok(Target::Abs(0)));
    }

    #[test]
    fn percentages_follow_the_monitors_own_range() {
        assert_eq!(Target::parse("60%", (0, 100)), Ok(Target::Abs(60)));
        assert_eq!(Target::parse("60%", (0, 50)), Ok(Target::Abs(30)));
        assert_eq!(Target::Abs(80).resolve((0, 50), None), Some(50));
        assert_eq!(Target::Rel(5).resolve((0, 100), Some(98)), Some(100));
    }

    #[test]
    fn scaling_keeps_the_fraction() {
        let (samsung, ddc) = ((0, 50), (0, 100));
        assert_eq!(scale(30, samsung, ddc), 60);
        assert_eq!(scale(61, ddc, samsung), 31);
        assert_eq!(scale(0, samsung, ddc), 0);
        assert_eq!(scale(50, samsung, (0, 37)), 37);
        // Out of range in, in range out; an empty range gives its low end.
        assert_eq!(scale(99, samsung, ddc), 100);
        assert_eq!(scale(-4, samsung, ddc), 0);
        assert_eq!(scale(7, (5, 5), ddc), 0);
        assert_eq!(scale(0, Setting::Tint.range(), (0, 100)), 50);
    }

    #[test]
    fn steps_scale_but_never_vanish() {
        let (samsung, ddc) = ((0, 50), (0, 100));
        assert_eq!(scale_step(3, samsung, ddc), 6);
        assert_eq!(scale_step(-3, samsung, ddc), -6);
        assert_eq!(scale_step(3, samsung, (0, 10)), 1);
        assert_eq!(scale_step(-1, samsung, (0, 10)), -1);
        assert_eq!(scale_step(0, samsung, ddc), 0);
        assert_eq!(scale_step(i64::MAX, samsung, ddc), i64::MAX);
    }

    #[test]
    fn resolve_clamps() {
        let (b, sharp) = (Setting::Backlight.range(), Setting::Sharpness.range());
        assert_eq!(Target::Rel(5).resolve(b, Some(48)), Some(50));
        assert_eq!(Target::Rel(-5).resolve(b, Some(2)), Some(0));
        assert_eq!(Target::Rel(1).resolve(b, None), None);
        assert_eq!(Target::Abs(99).resolve(sharp, None), Some(20));
    }

    #[test]
    fn huge_steps_saturate_instead_of_wrapping() {
        // `tizenctl b +9223372036854775807` used to wrap to a negative value in
        // release builds and set the backlight to 0.
        assert_eq!(Target::Rel(i64::MAX).resolve(Setting::Backlight.range(), Some(50)), Some(50));
        assert_eq!(Target::Rel(i64::MIN).resolve(Setting::Tint.range(), Some(-15)), Some(-15));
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
