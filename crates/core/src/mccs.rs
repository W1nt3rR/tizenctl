//! MCCS, VESA's Monitor Control Command Set: the VCP codes tizenctl sends over
//! DDC/CI, the names of their values, and the capabilities string a monitor uses
//! to say which codes it has.
//!
//! Only codes in [`CODES`] are ever written. Others, such as factory reset (04),
//! degauss (01), saving settings (B0) and OSD lock (CA), are never sent.

use std::collections::BTreeMap;

use crate::device::Choice;
use crate::settings::Setting;

pub const BRIGHTNESS: u8 = 0x10;
pub const CONTRAST: u8 = 0x12;
pub const COLOR_PRESET: u8 = 0x14;
pub const RED_GAIN: u8 = 0x16;
pub const GREEN_GAIN: u8 = 0x18;
pub const BLUE_GAIN: u8 = 0x1A;
pub const INPUT: u8 = 0x60;
pub const VOLUME: u8 = 0x62;
pub const RED_BLACK: u8 = 0x6C;
pub const GREEN_BLACK: u8 = 0x6E;
pub const BLUE_BLACK: u8 = 0x70;
pub const SHARPNESS: u8 = 0x87;
pub const SATURATION: u8 = 0x8A;
pub const MUTE: u8 = 0x8D;
pub const HUE: u8 = 0x90;
pub const POWER: u8 = 0xD6;
pub const DISPLAY_MODE: u8 = 0xDC;

/// Who made a monitor, as far as it matters here: makers give the list codes values of
/// their own, which DDC/CI has no names for.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Maker {
    #[default]
    Other,
    Aoc,
}

impl Maker {
    /// From a display's id, which starts with its EDID code: the maker's three letters and
    /// a product number.
    pub fn of(id: &str) -> Maker {
        match id.get(..3) {
            Some(m) if m.eq_ignore_ascii_case("AOC") => Maker::Aoc,
            _ => Maker::Other,
        }
    }
}

/// AOC's display mode that isn't one: it resets the colours.
const AOC_RESET_COLOR: u16 = 0x8F;

/// Whether a list code's value resets something. Those are never offered or sent.
pub fn resets(maker: Maker, code: u8, v: u16) -> bool {
    maker == Maker::Aoc && code == DISPLAY_MODE && v == AOC_RESET_COLOR
}

/// Whether a code holds a level (a slider) or one of a list of values.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Level(Setting),
    List(Choice),
}

/// Every code tizenctl reads or writes, with what it is in the app.
pub const CODES: &[(u8, Kind)] = &[
    (BRIGHTNESS, Kind::Level(Setting::Backlight)),
    (CONTRAST, Kind::Level(Setting::Contrast)),
    (SHARPNESS, Kind::Level(Setting::Sharpness)),
    (SATURATION, Kind::Level(Setting::Color)),
    (HUE, Kind::Level(Setting::Tint)),
    (RED_GAIN, Kind::Level(Setting::RedGain)),
    (GREEN_GAIN, Kind::Level(Setting::GreenGain)),
    (BLUE_GAIN, Kind::Level(Setting::BlueGain)),
    (RED_BLACK, Kind::Level(Setting::RedBlack)),
    (GREEN_BLACK, Kind::Level(Setting::GreenBlack)),
    (BLUE_BLACK, Kind::Level(Setting::BlueBlack)),
    (VOLUME, Kind::Level(Setting::Volume)),
    (COLOR_PRESET, Kind::List(Choice::ColorTone)),
    (DISPLAY_MODE, Kind::List(Choice::PictureMode)),
    (INPUT, Kind::List(Choice::Input)),
    (MUTE, Kind::List(Choice::Mute)),
    (POWER, Kind::List(Choice::Power)),
];

pub fn kind(code: u8) -> Option<Kind> {
    CODES.iter().find(|(c, _)| *c == code).map(|(_, k)| *k)
}

/// The code for a setting, in the order sliders are shown.
pub fn setting_code(s: Setting) -> Option<u8> {
    CODES.iter().find(|(_, k)| *k == Kind::Level(s)).map(|(c, _)| *c)
}

pub fn choice_code(c: Choice) -> Option<u8> {
    CODES.iter().find(|(_, k)| *k == Kind::List(c)).map(|(c, _)| *c)
}

/// What a code is called, for `tizenctl vcp` and `probe`.
pub fn code_name(code: u8) -> &'static str {
    match code {
        BRIGHTNESS => "brightness",
        CONTRAST => "contrast",
        COLOR_PRESET => "colour preset",
        RED_GAIN => "red gain",
        GREEN_GAIN => "green gain",
        BLUE_GAIN => "blue gain",
        INPUT => "input",
        VOLUME => "volume",
        RED_BLACK => "red black level",
        GREEN_BLACK => "green black level",
        BLUE_BLACK => "blue black level",
        SHARPNESS => "sharpness",
        SATURATION => "saturation",
        MUTE => "mute",
        HUE => "hue",
        POWER => "power mode",
        DISPLAY_MODE => "display mode",
        _ => "unknown",
    }
}

/// Values of the list codes: the name tizenctl uses (as in `tizenctl input HDMI1`),
/// and the label shown in the panel. A maker's own list stands in for the standard one,
/// so that a name never means two values.
fn values(maker: Maker, code: u8) -> &'static [(u16, &'static str, &'static str)] {
    match code {
        // As AOC's i-Menu has them (github.com/rockowitz/ddcutil/issues/669). The first
        // seven are Gaming Mode in the monitor's own menu.
        DISPLAY_MODE if maker == Maker::Aoc => &[
            (0x00, "Off", "Off"),
            (0x0B, "FPS", "FPS"),
            (0x0C, "RTS", "RTS"),
            (0x0D, "Racing", "Racing"),
            (0x0E, "Gamer1", "Gamer 1"),
            (0x0F, "Gamer2", "Gamer 2"),
            (0x10, "Gamer3", "Gamer 3"),
            (0x80, "Standard", "Standard"),
            (0x81, "Text", "Text"),
            (0x82, "Reading", "Reading"),
            (0x83, "Internet", "Internet"),
            (0x84, "Movie", "Movie"),
            (0x85, "Sports", "Sports"),
            (0x86, "Photographer", "Photographer"),
            (0x8E, "Uniformity", "Uniformity"),
            (0x90, "HDROff", "HDR off"),
            (0x91, "HDRDisplay", "HDR display"),
            (0x92, "HDRPicture", "HDR picture"),
            (0x93, "HDRMovie", "HDR movie"),
            (0x94, "HDRGame", "HDR game"),
            (0x95, "HDRNative", "HDR native"),
            (0xB0, "Eco", "Eco"),
        ],
        COLOR_PRESET if maker == Maker::Aoc => &[
            (0x01, "sRGB", "sRGB"),
            (0x02, "Native", "Native"),
            (0x04, "5000K", "5000 K"),
            (0x05, "6500K", "6500 K"),
            (0x06, "7500K", "7500 K"),
            (0x07, "8200K", "8200 K"),
            (0x08, "9300K", "9300 K"),
            (0x0A, "11500K", "11500 K"),
            (0x0B, "User", "User"),
            (0x0E, "AdobeRGB", "Adobe RGB"),
        ],
        INPUT => &[
            (0x01, "VGA1", "VGA 1"),
            (0x02, "VGA2", "VGA 2"),
            (0x03, "DVI1", "DVI 1"),
            (0x04, "DVI2", "DVI 2"),
            (0x05, "Composite1", "Composite 1"),
            (0x06, "Composite2", "Composite 2"),
            (0x07, "S-Video1", "S-Video 1"),
            (0x08, "S-Video2", "S-Video 2"),
            (0x09, "Tuner1", "Tuner 1"),
            (0x0A, "Tuner2", "Tuner 2"),
            (0x0B, "Tuner3", "Tuner 3"),
            (0x0C, "Component1", "Component 1"),
            (0x0D, "Component2", "Component 2"),
            (0x0E, "Component3", "Component 3"),
            (0x0F, "DP1", "DisplayPort 1"),
            (0x10, "DP2", "DisplayPort 2"),
            (0x11, "HDMI1", "HDMI 1"),
            (0x12, "HDMI2", "HDMI 2"),
            (0x13, "HDMI3", "HDMI 3"),
            (0x1B, "USB-C", "USB-C"),
        ],
        COLOR_PRESET => &[
            (0x01, "sRGB", "sRGB"),
            (0x02, "Native", "Native"),
            (0x03, "4000K", "4000 K"),
            (0x04, "5000K", "5000 K"),
            (0x05, "6500K", "6500 K"),
            (0x06, "7500K", "7500 K"),
            (0x07, "8200K", "8200 K"),
            (0x08, "9300K", "9300 K"),
            (0x09, "10000K", "10000 K"),
            (0x0A, "11500K", "11500 K"),
            (0x0B, "User1", "User 1"),
            (0x0C, "User2", "User 2"),
            (0x0D, "User3", "User 3"),
        ],
        DISPLAY_MODE => &[
            (0x00, "Standard", "Standard"),
            (0x01, "Productivity", "Productivity"),
            (0x02, "Mixed", "Mixed"),
            (0x03, "Movie", "Movie"),
            (0x04, "User", "User"),
            (0x05, "Games", "Games"),
            (0x06, "Sports", "Sports"),
            (0x07, "Professional", "Professional"),
            // Standard, using less power: 08 somewhat less, 09 the least.
            (0x08, "StandardMedium", "Standard (medium power)"),
            (0x09, "StandardLow", "Standard (low power)"),
            (0x0A, "Demo", "Demo"),
            (0xF0, "DynamicContrast", "Dynamic contrast"),
        ],
        // Named like Samsung's values, so the app treats both alike.
        MUTE => &[(0x01, "muteOn", "On"), (0x02, "muteOff", "Off")],
        POWER => &[
            (0x01, "powerOn", "On"),
            (0x02, "standby", "Standby"),
            (0x03, "suspend", "Suspend"),
            (0x04, "powerOff", "Off"),
            (0x05, "powerOff", "Off"),
        ],
        _ => &[],
    }
}

/// The name of a list code's value, or its hex number (`0x1F`) when MCCS has none.
pub fn value_name(maker: Maker, code: u8, v: u16) -> String {
    match values(maker, code).iter().find(|(x, ..)| *x == v) {
        Some((_, name, _)) => name.to_string(),
        None => format!("0x{v:02X}"),
    }
}

/// The label of a list code's value, for the panel. Makers add values of their own,
/// display modes above all, and DDC/CI can't tell what the monitor calls them: those
/// are numbered (`Mode 11`), unless the maker's names are known.
pub fn value_label(maker: Maker, code: u8, v: u16) -> String {
    match (values(maker, code).iter().find(|(x, ..)| *x == v), numbered(code)) {
        (Some((_, _, label)), _) => label.to_string(),
        (None, Some(what)) => format!("{what} {v}"),
        (None, None) => format!("0x{v:02X}"),
    }
}

/// What a list code's values without a name are called, before their number.
fn numbered(code: u8) -> Option<&'static str> {
    match code {
        DISPLAY_MODE => Some("Mode"),
        COLOR_PRESET => Some("Preset"),
        INPUT => Some("Input"),
        _ => None,
    }
}

/// The value for a name, a label (`Mode 11` too), or a number (`0x1F` or `31`), for a
/// list code. A colour temperature may leave out its K. A list value is one byte, so a bigger
/// number is not one.
pub fn value_for(maker: Maker, code: u8, name: &str) -> Option<u16> {
    let norm = |s: &str| s.chars().filter(|c| c.is_ascii_alphanumeric()).collect::<String>().to_ascii_lowercase();
    let want = norm(name);
    let kelvin = (code == COLOR_PRESET).then(|| format!("{want}k"));
    let named = |s: &str| norm(s) == want || kelvin.as_ref().is_some_and(|k| norm(s) == *k);
    if let Some((v, ..)) = values(maker, code).iter().find(|(_, n, l)| named(n) || named(l)) {
        return Some(*v);
    }
    let name = name.trim();
    let name = match numbered(code).and_then(|what| Some((name.get(..what.len())?, name.get(what.len()..)?, what))) {
        Some((start, rest, what)) if start.eq_ignore_ascii_case(what) => rest.trim_start(),
        _ => name,
    };
    let number = match name.strip_prefix("0x").or_else(|| name.strip_prefix("0X")) {
        Some(hex) => u8::from_str_radix(hex, 16),
        None => name.parse::<u8>(),
    };
    number.ok().map(u16::from)
}

/// What a monitor says it supports, from its capabilities string.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Caps {
    pub model: String,
    pub mccs_version: String,
    /// Each VCP code, with the values it allows when the monitor lists them.
    pub vcp: BTreeMap<u8, Vec<u16>>,
}

impl Caps {
    /// Reads a capabilities string such as
    /// `(prot(monitor)type(lcd)model(U2723QE)vcp(02 10 12 14(05 08 0B) 60(0F 11))mccs_ver(2.1))`.
    /// Monitors get the format wrong in many small ways (no outer brackets, spaces
    /// before brackets, codes run together, unbalanced brackets), so this takes
    /// what it can and never fails.
    pub fn parse(s: &str) -> Caps {
        let mut caps = Caps::default();
        let s = s.trim().trim_end_matches('\0');
        // Drop one pair of outer brackets, if that is what they are.
        let inner = match s.strip_prefix('(') {
            Some(rest) if matching(s, 0) == Some(s.len() - 1) => &rest[..rest.len() - 1],
            Some(rest) => rest,
            None => s,
        };
        let b = inner.as_bytes();
        let mut i = 0;
        while i < b.len() {
            // A key: letters, digits and underscores, then (after spaces) a bracket.
            let start = i;
            while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_') {
                i += 1;
            }
            if i == start {
                i += 1;
                continue;
            }
            let key = inner[start..i].to_ascii_lowercase();
            let mut open = i;
            while open < b.len() && b[open] == b' ' {
                open += 1;
            }
            if open >= b.len() || b[open] != b'(' {
                continue;
            }
            i = open;
            let end = matching(inner, i).unwrap_or(b.len());
            let body = &inner[i + 1..end.min(b.len())];
            match key.as_str() {
                "model" => caps.model = body.trim().to_string(),
                "mccs_ver" => caps.mccs_version = body.trim().to_string(),
                "vcp" => caps.vcp = parse_vcp(body),
                _ => {}
            }
            i = end + 1;
        }
        caps
    }

    pub fn supports(&self, code: u8) -> bool {
        self.vcp.contains_key(&code)
    }

    /// The values the monitor lists for a list code (empty when it lists none).
    pub fn values(&self, code: u8) -> &[u16] {
        self.vcp.get(&code).map(Vec::as_slice).unwrap_or(&[])
    }

    /// The settings it has, in the order the panel shows them.
    pub fn settings(&self) -> Vec<Setting> {
        CODES
            .iter()
            .filter_map(|(c, k)| match k {
                Kind::Level(s) if self.supports(*c) => Some(*s),
                _ => None,
            })
            .collect()
    }

    /// The list settings it has.
    pub fn choices(&self) -> Vec<Choice> {
        CODES
            .iter()
            .filter_map(|(c, k)| match k {
                Kind::List(ch) if self.supports(*c) => Some(*ch),
                _ => None,
            })
            .collect()
    }
}

/// The index of the bracket closing the one at `open`.
fn matching(s: &str, open: usize) -> Option<usize> {
    let mut depth = 0usize;
    for (i, c) in s.bytes().enumerate().skip(open) {
        match c {
            b'(' => depth += 1,
            b')' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
    }
    None
}

/// `02 10 12 14(05 08 0B) 60(0F 11)`: codes in hex, each optionally followed by
/// the values it allows. Some monitors leave out the spaces (`021012`).
fn parse_vcp(body: &str) -> BTreeMap<u8, Vec<u16>> {
    let mut out = BTreeMap::new();
    let b = body.as_bytes();
    let mut i = 0;
    let mut last: Option<u8> = None;
    while i < b.len() {
        if b[i] == b'(' {
            let end = matching(body, i).unwrap_or(b.len());
            if let Some(code) = last {
                let vals = hex_pairs(&body[i + 1..end.min(b.len())]).into_iter().map(u16::from).collect();
                out.insert(code, vals);
            }
            i = end + 1;
            continue;
        }
        if i + 1 < b.len() && b[i].is_ascii_hexdigit() && b[i + 1].is_ascii_hexdigit() {
            let code = u8::from_str_radix(&body[i..i + 2], 16).expect("two hex digits");
            out.entry(code).or_insert_with(Vec::new);
            last = Some(code);
            i += 2;
            continue;
        }
        i += 1;
    }
    out
}

/// Hex bytes in a value list, ignoring anything nested.
fn hex_pairs(s: &str) -> Vec<u8> {
    let b = s.as_bytes();
    let mut out = Vec::new();
    let (mut i, mut depth) = (0, 0usize);
    while i < b.len() {
        match b[i] {
            b'(' => depth += 1,
            b')' => depth = depth.saturating_sub(1),
            _ if depth == 0 && i + 1 < b.len() && b[i].is_ascii_hexdigit() && b[i + 1].is_ascii_hexdigit() => {
                out.push(u8::from_str_radix(&s[i..i + 2], 16).expect("two hex digits"));
                i += 2;
                continue;
            }
            _ => {}
        }
        i += 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    // Capability strings in the shapes real monitors send (model names made up).
    const DELL: &str = "(prot(monitor)type(LCD)model(U27XX)cmds(01 02 03 07 0C E3 F3)vcp(02 04 05 08 10 12 14(01 05 08 0B 0C) 16 18 1A 52 60( 0F 11 12 1B) AA(01 02 04) AC AE B2 B6 C6 C8 C9 D6(01 04 05) DC(00 03 05) DF E0 E1 E2(00 01 02 04 0E 12 14) F0(00 08) F1(01 02) F2 FD)mswhql(1)asset_eep(40)mccs_ver(2.1))";
    const NO_SPACES: &str = "(prot(monitor)type(lcd)model(LG27X)cmds(01 02 03 0C E3 F3)vcp(0210121416181A5260(0F 11 12)6C6E708D(01 02)D6(01 04))mccs_ver(2.1))";
    const LOOSE: &str =
        "prot(monitor) type(lcd) model (BQ24) vcp (10 12 62 87 8A 90 DC(00 05 0A F0) 14(05 06 08 0B)) mccs_ver (2.2)";
    const UNBALANCED: &str = "(prot(monitor)type(lcd)model(HP24)vcp(10 12 60(11 0F 1B";

    #[test]
    fn reads_a_typical_string() {
        let c = Caps::parse(DELL);
        assert_eq!(c.model, "U27XX");
        assert_eq!(c.mccs_version, "2.1");
        assert!(c.supports(BRIGHTNESS) && c.supports(CONTRAST) && c.supports(POWER));
        assert_eq!(c.values(INPUT), [0x0F, 0x11, 0x12, 0x1B]);
        assert_eq!(c.values(COLOR_PRESET), [0x01, 0x05, 0x08, 0x0B, 0x0C]);
        assert_eq!(c.values(POWER), [0x01, 0x04, 0x05]);
        assert!(c.values(BRIGHTNESS).is_empty());
        assert_eq!(
            c.settings(),
            [Setting::Backlight, Setting::Contrast, Setting::RedGain, Setting::GreenGain, Setting::BlueGain]
        );
        assert_eq!(c.choices(), [Choice::ColorTone, Choice::PictureMode, Choice::Input, Choice::Power]);
    }

    #[test]
    fn reads_codes_run_together() {
        let c = Caps::parse(NO_SPACES);
        assert_eq!(c.model, "LG27X");
        for code in [0x02, BRIGHTNESS, CONTRAST, RED_GAIN, BLUE_GAIN, 0x52, RED_BLACK, BLUE_BLACK, MUTE, POWER] {
            assert!(c.supports(code), "{code:02X}");
        }
        assert_eq!(c.values(INPUT), [0x0F, 0x11, 0x12]);
        assert_eq!(c.values(MUTE), [0x01, 0x02]);
        assert_eq!(c.values(POWER), [0x01, 0x04]);
    }

    #[test]
    fn reads_loose_and_broken_strings() {
        let c = Caps::parse(LOOSE);
        assert_eq!(c.model, "BQ24");
        assert_eq!(c.mccs_version, "2.2");
        assert_eq!(
            c.settings(),
            [Setting::Backlight, Setting::Contrast, Setting::Sharpness, Setting::Color, Setting::Tint, Setting::Volume]
        );
        assert_eq!(c.values(DISPLAY_MODE), [0x00, 0x05, 0x0A, 0xF0]);

        let c = Caps::parse(UNBALANCED);
        assert_eq!(c.model, "HP24");
        assert!(c.supports(BRIGHTNESS));
        assert_eq!(c.values(INPUT), [0x11, 0x0F, 0x1B]);

        assert_eq!(Caps::parse(""), Caps::default());
        assert_eq!(Caps::parse("garbage ) ( (("), Caps::default());
    }

    #[test]
    fn value_names_round_trip() {
        assert_eq!(value_name(Maker::Other, INPUT, 0x11), "HDMI1");
        assert_eq!(value_label(Maker::Other, INPUT, 0x0F), "DisplayPort 1");
        assert_eq!(value_name(Maker::Other, INPUT, 0x1F), "0x1F");
        // Values MCCS has no name for: the maker's own.
        assert_eq!(value_label(Maker::Other, DISPLAY_MODE, 0x0B), "Mode 11");
        assert_eq!(value_label(Maker::Other, COLOR_PRESET, 0x0E), "Preset 14");
        assert_eq!(value_label(Maker::Other, INPUT, 0x1F), "Input 31");
        assert_eq!(value_label(Maker::Other, POWER, 0x07), "0x07");
        for name in ["Mode 11", "mode 11", "mode11", "0x0B", "11"] {
            assert_eq!(value_for(Maker::Other, DISPLAY_MODE, name), Some(0x0B), "{name}");
        }
        assert_eq!(value_for(Maker::Other, DISPLAY_MODE, "Mode"), None);
        assert_eq!(value_for(Maker::Other, DISPLAY_MODE, "Mödé 11"), None);
        assert_eq!(value_for(Maker::Other, INPUT, "HDMI1"), Some(0x11));
        assert_eq!(value_for(Maker::Other, INPUT, "hdmi 1"), Some(0x11));
        assert_eq!(value_for(Maker::Other, INPUT, "DisplayPort 1"), Some(0x0F));
        assert_eq!(value_for(Maker::Other, INPUT, "usb-c"), Some(0x1B));
        assert_eq!(value_for(Maker::Other, INPUT, "0x1f"), Some(0x1F));
        assert_eq!(value_for(Maker::Other, INPUT, "17"), Some(17));
        assert_eq!(value_for(Maker::Other, INPUT, "Thunderbolt"), None);
        assert_eq!(value_for(Maker::Other, COLOR_PRESET, "6500 K"), Some(0x05));
        assert_eq!(value_for(Maker::Other, COLOR_PRESET, "6500"), Some(0x05));
        assert_eq!(value_for(Maker::Other, COLOR_PRESET, "11500"), Some(0x0A));
        assert_eq!(value_for(Maker::Other, COLOR_PRESET, "5"), Some(0x05));
        // Not a preset, and too big to be a value.
        assert_eq!(value_for(Maker::Other, COLOR_PRESET, "6400"), None);
        assert_eq!(value_for(Maker::Other, COLOR_PRESET, "0x1964"), None);
        assert_eq!(value_label(Maker::Other, DISPLAY_MODE, 0x09), "Standard (low power)");
        assert_eq!(value_name(Maker::Other, POWER, 0x05), "powerOff");
        assert_eq!(value_name(Maker::Other, MUTE, 0x01), "muteOn");
    }

    #[test]
    fn aoc_modes_have_their_names() {
        assert_eq!(Maker::of("AOC2704#5&1a2b3c&0&UID4353"), Maker::Aoc);
        for id in ["DEL41B8#5&1a2b3c&0&UID4353", "DISPLAY1-0", "AO", "", "éé"] {
            assert_eq!(Maker::of(id), Maker::Other, "{id}");
        }
        let label = |v| value_label(Maker::Aoc, DISPLAY_MODE, v);
        let gaming: Vec<String> = [0x00, 0x0B, 0x0C, 0x0D, 0x0E, 0x0F, 0x10].map(label).into();
        assert_eq!(gaming, ["Off", "FPS", "RTS", "Racing", "Gamer 1", "Gamer 2", "Gamer 3"]);
        assert_eq!(label(0x11), "Mode 17");
        assert_eq!(value_label(Maker::Aoc, COLOR_PRESET, 0x0E), "Adobe RGB");
        assert_eq!(value_label(Maker::Aoc, INPUT, 0x11), "HDMI 1");
        // Every value can be chosen by what it is called.
        for code in [DISPLAY_MODE, COLOR_PRESET, INPUT] {
            for v in 0..=0xFF {
                for name in [value_name(Maker::Aoc, code, v), value_label(Maker::Aoc, code, v)] {
                    assert_eq!(value_for(Maker::Aoc, code, &name), Some(v), "{code:02X} {name}");
                }
            }
        }
    }

    #[test]
    fn a_value_that_resets_is_known() {
        assert!(resets(Maker::Aoc, DISPLAY_MODE, 0x8F));
        assert!(!resets(Maker::Aoc, DISPLAY_MODE, 0x8E) && !resets(Maker::Aoc, COLOR_PRESET, 0x8F));
        assert!(!resets(Maker::Other, DISPLAY_MODE, 0x8F));
    }

    #[test]
    fn only_listed_codes_are_known() {
        for code in [0x01, 0x04, 0x05, 0x06, 0x08, 0xB0, 0xCA] {
            assert_eq!(kind(code), None, "{code:02X} must never be sent");
        }
        assert_eq!(setting_code(Setting::Backlight), Some(BRIGHTNESS));
        assert_eq!(setting_code(Setting::Shadow), None);
        assert_eq!(choice_code(Choice::Input), Some(INPUT));
        assert_eq!(choice_code(Choice::EnergySaving), None);
        for s in Setting::ALL {
            if let Some(c) = setting_code(s) {
                assert_eq!(kind(c), Some(Kind::Level(s)));
            }
        }
    }
}
