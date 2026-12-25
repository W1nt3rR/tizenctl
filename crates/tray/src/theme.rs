//! Colours: a Material 3 colour scheme ("tonal spot", the Material You default)
//! generated from the Windows accent colour, or from a hue the user picked. Light or
//! dark to match the Windows app mode.

use std::sync::OnceLock;

use material_colors::color::Rgb;
use material_colors::dynamic_color::{DynamicScheme, Variant};
use material_colors::hct::Hct;
use windows::core::{w, HSTRING, PCSTR};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32};
use windows::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_BINARY, RRF_RT_REG_DWORD};

const PERSONALIZE: &str = r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize";
const ACCENT: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\Accent";
/// Windows' default blue, when the accent colour can't be read.
const FALLBACK_SEED: u32 = 0x0078D4;

pub type Color = gpui::Rgba;

/// Material 3 colour roles. `bg` and `card` pick surface roles for the panel's
/// background and for the grouped lists on it.
#[derive(Debug, Clone, Copy)]
pub struct Theme {
    pub dark: bool,
    /// The hue it is made from, 0 to 359.
    pub hue: u16,
    /// Taskbar is dark (decides the tray icon colour).
    pub taskbar_dark: bool,
    pub bg: Color,
    pub card: Color,
    pub surface_highest: Color,
    pub on_surface: Color,
    pub on_surface_variant: Color,
    pub outline: Color,
    pub outline_variant: Color,
    pub primary: Color,
    pub on_primary: Color,
    pub primary_container: Color,
    pub on_primary_container: Color,
    pub secondary: Color,
    pub secondary_container: Color,
    pub on_secondary_container: Color,
    pub error: Color,
    pub on_error: Color,
    pub error_container: Color,
    pub on_error_container: Color,
}

fn color(c: Rgb) -> Color {
    Color { r: c.red as f32 / 255.0, g: c.green as f32 / 255.0, b: c.blue as f32 / 255.0, a: 1.0 }
}

fn read_dword(path: &str, name: &str) -> Option<u32> {
    let mut v = 0u32;
    let mut size = 4u32;
    unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            &HSTRING::from(path),
            &HSTRING::from(name),
            RRF_RT_REG_DWORD,
            None,
            Some((&mut v as *mut u32).cast()),
            Some(&mut size),
        )
        .ok()
        .ok()?;
    }
    Some(v)
}

/// The Windows accent colour: entry 3 of AccentPalette (light3, light2, light1,
/// accent, dark1, dark2, dark3, unused; RGBA each).
fn accent() -> Option<u32> {
    let mut buf = [0u8; 32];
    let mut size = 32u32;
    unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            &HSTRING::from(ACCENT),
            &HSTRING::from("AccentPalette"),
            RRF_RT_REG_BINARY,
            None,
            Some(buf.as_mut_ptr().cast()),
            Some(&mut size),
        )
        .ok()
        .ok()?;
    }
    (size >= 32).then(|| u32::from_be_bytes([0, buf[12], buf[13], buf[14]]))
}

/// A colour of this hue to make a scheme from. The scheme only takes the hue from it.
fn seed_of(hue: u16) -> u32 {
    let c = Rgb::from(Hct::from(hue.into(), 48.0, 50.0));
    u32::from_be_bytes([0, c.red, c.green, c.blue])
}

/// The primary colour that a hue gives, for showing the hues to pick from.
pub fn tint(hue: u16, dark: bool) -> Color {
    // Worked out once: a page shows a lot of them, in every frame.
    static TINTS: [OnceLock<Vec<Color>>; 2] = [const { OnceLock::new() }; 2];
    let all = TINTS[dark as usize].get_or_init(|| {
        let tone = if dark { 80.0 } else { 40.0 };
        (0..360).map(|h| color(Hct::from(h.into(), 36.0, tone).into())).collect()
    });
    all[hue as usize % 360]
}

impl Theme {
    /// `hue`: the user's own, instead of the Windows accent colour's.
    pub fn current(hue: Option<u16>) -> Theme {
        let mut dark = read_dword(PERSONALIZE, "AppsUseLightTheme").map(|v| v == 0).unwrap_or(false);
        let taskbar_dark = read_dword(PERSONALIZE, "SystemUsesLightTheme").map(|v| v == 0).unwrap_or(true);
        let mut seed = accent().unwrap_or(FALLBACK_SEED);
        if cfg!(debug_assertions) {
            // Debug builds: try the other mode or another accent without changing Windows.
            if let Ok(mode) = std::env::var("TIZENCTL_TRAY_THEME") {
                dark = mode == "dark";
            }
            if let Some(v) = std::env::var("TIZENCTL_TRAY_SEED").ok().and_then(|v| u32::from_str_radix(&v, 16).ok()) {
                seed = v;
            }
        }
        Theme::from_seed(hue.map_or(seed, seed_of), dark, taskbar_dark)
    }

    pub fn from_seed(seed: u32, dark: bool, taskbar_dark: bool) -> Theme {
        let seed = Rgb::new((seed >> 16) as u8, (seed >> 8) as u8, seed as u8);
        let s = DynamicScheme::by_variant(seed, &Variant::TonalSpot, dark, None);
        let (bg, card) = if dark {
            (s.surface_container_low(), s.surface_container_high())
        } else {
            (s.surface_container(), s.surface_container_lowest())
        };
        Theme {
            dark,
            hue: s.source_color_hct.get_hue().round() as u16 % 360,
            taskbar_dark,
            bg: color(bg),
            card: color(card),
            surface_highest: color(s.surface_container_highest()),
            on_surface: color(s.on_surface()),
            on_surface_variant: color(s.on_surface_variant()),
            outline: color(s.outline()),
            outline_variant: color(s.outline_variant()),
            primary: color(s.primary()),
            on_primary: color(s.on_primary()),
            primary_container: color(s.primary_container()),
            on_primary_container: color(s.on_primary_container()),
            secondary: color(s.secondary()),
            secondary_container: color(s.secondary_container()),
            on_secondary_container: color(s.on_secondary_container()),
            error: color(s.error()),
            on_error: color(s.on_error()),
            error_container: color(s.error_container()),
            on_error_container: color(s.on_error_container()),
        }
    }

    /// The `COLORREF` (0x00BBGGRR) of a colour, for DWM attributes.
    pub fn colorref(c: Color) -> u32 {
        let b = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u32;
        b(c.r) | (b(c.g) << 8) | (b(c.b) << 16)
    }
}

/// Makes Win32 popup menus (the right-click menu) follow the app's light or dark
/// mode. Windows has no public switch for this: it uses uxtheme's unnamed exports
/// SetPreferredAppMode (135) and FlushMenuThemes (136), as Explorer-style apps do
/// on Windows 10 1903 and later. Does nothing when they are missing.
pub fn menu_mode(dark: bool) {
    const FORCE_DARK: i32 = 2;
    const FORCE_LIGHT: i32 = 3;
    type SetMode = unsafe extern "system" fn(i32) -> i32;
    type Flush = unsafe extern "system" fn();
    // Looked up once; the library stays loaded for the life of the process.
    static FNS: OnceLock<Option<(SetMode, Flush)>> = OnceLock::new();
    let fns = FNS.get_or_init(|| unsafe {
        let ux = LoadLibraryExW(w!("uxtheme.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32).ok()?;
        let ordinal = |n: usize| GetProcAddress(ux, PCSTR(n as *const u8));
        let (set, flush) = (ordinal(135)?, ordinal(136)?);
        type Proc = unsafe extern "system" fn() -> isize;
        Some((std::mem::transmute::<Proc, SetMode>(set), std::mem::transmute::<Proc, Flush>(flush)))
    });
    if let Some((set, flush)) = fns {
        unsafe {
            set(if dark { FORCE_DARK } else { FORCE_LIGHT });
            flush();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schemes_have_readable_text() {
        // Relative luminance contrast, as WCAG defines it.
        fn lum(c: Color) -> f32 {
            let f = |v: f32| if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) };
            0.2126 * f(c.r) + 0.7152 * f(c.g) + 0.0722 * f(c.b)
        }
        fn contrast(a: Color, b: Color) -> f32 {
            let (x, y) = (lum(a), lum(b));
            (x.max(y) + 0.05) / (x.min(y) + 0.05)
        }
        for seed in [0x0078D4, 0xF07A30, 0x6B6B6B, 0x10893E, 0xE81123] {
            for dark in [false, true] {
                let t = Theme::from_seed(seed, dark, true);
                assert!(t.dark == dark);
                assert!(contrast(t.on_surface, t.card) >= 7.0, "{seed:06X} dark={dark}");
                assert!(contrast(t.on_surface_variant, t.card) >= 4.5, "{seed:06X} dark={dark}");
                assert!(contrast(t.on_primary, t.primary) >= 4.5, "{seed:06X} dark={dark}");
                assert!(contrast(t.on_secondary_container, t.secondary_container) >= 4.5);
                assert!(contrast(t.on_error_container, t.error_container) >= 4.5);
            }
        }
    }

    #[test]
    fn a_hue_gives_the_colour_shown_for_it() {
        for hue in (0..360).step_by(5) {
            for dark in [false, true] {
                let t = Theme::from_seed(seed_of(hue), dark, true);
                let off = (t.hue as i32 - hue as i32).rem_euclid(360);
                assert!(off <= 2 || off >= 358, "{hue} became {}", t.hue);
                let (a, b) = (t.primary, tint(hue, dark));
                let far = (a.r - b.r).abs().max((a.g - b.g).abs()).max((a.b - b.b).abs());
                assert!(far < 0.03, "{hue} dark={dark}: {a:?} {b:?}");
            }
        }
    }

    #[test]
    fn colorref_is_bgr() {
        let c = Color { r: 0x12 as f32 / 255.0, g: 0x34 as f32 / 255.0, b: 0x56 as f32 / 255.0, a: 1.0 };
        assert_eq!(Theme::colorref(c), 0x563412);
    }
}
