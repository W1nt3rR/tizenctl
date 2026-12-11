//! Light/dark mode and accent colour from the Windows personalisation settings.

use windows::core::HSTRING;
use windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F;
use windows::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_BINARY, RRF_RT_REG_DWORD};

const PERSONALIZE: &str = r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize";
const ACCENT: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\Accent";

#[derive(Debug, Clone, Copy)]
pub struct Theme {
    pub dark: bool,
    /// Taskbar is dark (decides the tray icon colour).
    pub taskbar_dark: bool,
    pub bg: D2D1_COLOR_F,
    pub hover: D2D1_COLOR_F,
    pub text: D2D1_COLOR_F,
    pub text2: D2D1_COLOR_F,
    pub track: D2D1_COLOR_F,
    pub accent: D2D1_COLOR_F,
    pub on_accent: D2D1_COLOR_F,
    pub danger: D2D1_COLOR_F,
    pub divider: D2D1_COLOR_F,
}

pub fn rgb(hex: u32) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: ((hex >> 16) & 0xFF) as f32 / 255.0,
        g: ((hex >> 8) & 0xFF) as f32 / 255.0,
        b: (hex & 0xFF) as f32 / 255.0,
        a: 1.0,
    }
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

/// AccentPalette: 8 RGBA entries, light3..dark3. Dark UI uses light2, light UI uses dark1.
fn accent_palette() -> Option<[u8; 32]> {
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
    (size >= 32).then_some(buf)
}

impl Theme {
    pub fn current() -> Theme {
        let dark = read_dword(PERSONALIZE, "AppsUseLightTheme").map(|v| v == 0).unwrap_or(false);
        let taskbar_dark = read_dword(PERSONALIZE, "SystemUsesLightTheme").map(|v| v == 0).unwrap_or(true);
        let palette = accent_palette();
        let pick = |i: usize, fallback: u32| {
            palette
                .map(|p| D2D1_COLOR_F {
                    r: p[i * 4] as f32 / 255.0,
                    g: p[i * 4 + 1] as f32 / 255.0,
                    b: p[i * 4 + 2] as f32 / 255.0,
                    a: 1.0,
                })
                .unwrap_or_else(|| rgb(fallback))
        };
        if dark {
            Theme {
                dark,
                taskbar_dark,
                bg: rgb(0x202020),
                hover: rgb(0x2D2D2D),
                text: rgb(0xFFFFFF),
                text2: rgb(0xC5C5C5),
                track: rgb(0x8B8B8B),
                accent: pick(1, 0x4CC2FF),
                on_accent: rgb(0x000000),
                danger: rgb(0xFF99A4),
                divider: rgb(0x3A3A3A),
            }
        } else {
            Theme {
                dark,
                taskbar_dark,
                bg: rgb(0xF3F3F3),
                hover: rgb(0xE9E9E9),
                text: rgb(0x1A1A1A),
                text2: rgb(0x5D5D5D),
                track: rgb(0x868686),
                accent: pick(4, 0x005FB8),
                on_accent: rgb(0xFFFFFF),
                danger: rgb(0xC42B1C),
                divider: rgb(0xE0E0E0),
            }
        }
    }
}
