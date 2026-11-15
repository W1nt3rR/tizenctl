//! Parsing hotkey strings like "Ctrl+Alt+PageUp".

use windows::Win32::UI::Input::KeyboardAndMouse::{HOT_KEY_MODIFIERS, MOD_ALT, MOD_CONTROL, MOD_SHIFT, MOD_WIN};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Hotkey {
    pub mods: HOT_KEY_MODIFIERS,
    pub vk: u32,
}

pub fn parse(s: &str) -> Result<Hotkey, String> {
    let s = s.trim();
    if s.is_empty() {
        return Err("empty hotkey".into());
    }
    // "Num+" contains a '+', so split carefully: the key is whatever follows the last
    // modifier, and a trailing "+" belongs to the key.
    let mut mods = HOT_KEY_MODIFIERS(0);
    let mut rest = s;
    while let Some(idx) = rest.find('+') {
        let (head, tail) = (&rest[..idx], &rest[idx + 1..]);
        let m = match head.trim().to_ascii_lowercase().as_str() {
            "ctrl" | "control" => MOD_CONTROL,
            "alt" => MOD_ALT,
            "shift" => MOD_SHIFT,
            "win" | "windows" | "super" => MOD_WIN,
            _ => break,
        };
        mods |= m;
        rest = tail;
    }
    let key = rest.trim();
    let vk = vk_from_name(key).ok_or_else(|| format!("unknown key {key:?} in hotkey {s:?}"))?;
    if mods.0 == 0 && !(0x70..=0x87).contains(&vk) {
        return Err(format!("hotkey {s:?} needs a modifier (Ctrl, Alt, Shift or Win) unless it is an F-key"));
    }
    Ok(Hotkey { mods, vk })
}

fn vk_from_name(k: &str) -> Option<u32> {
    let l = k.to_ascii_lowercase();
    let vk = match l.as_str() {
        "pageup" | "pgup" | "prior" => 0x21,
        "pagedown" | "pgdn" | "next" => 0x22,
        "end" => 0x23,
        "home" => 0x24,
        "left" => 0x25,
        "up" => 0x26,
        "right" => 0x27,
        "down" => 0x28,
        "insert" | "ins" => 0x2D,
        "delete" | "del" => 0x2E,
        "space" => 0x20,
        "num+" | "numplus" | "add" => 0x6B,
        "num-" | "numminus" | "subtract" => 0x6D,
        "plus" | "=" => 0xBB,
        "minus" | "-" => 0xBD,
        "," | "comma" => 0xBC,
        "." | "period" => 0xBE,
        "[" => 0xDB,
        "]" => 0xDD,
        _ => {
            if let Some(n) = l.strip_prefix('f').and_then(|n| n.parse::<u32>().ok()) {
                return (1..=24).contains(&n).then_some(0x70 + n - 1);
            }
            if let Some(n) = l.strip_prefix("num").and_then(|n| n.parse::<u32>().ok()) {
                return (n <= 9).then_some(0x60 + n);
            }
            let mut chars = k.chars();
            let (Some(c), None) = (chars.next(), chars.next()) else { return None };
            let c = c.to_ascii_uppercase();
            if c.is_ascii_uppercase() || c.is_ascii_digit() {
                return Some(c as u32);
            }
            return None;
        }
    };
    Some(vk)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses() {
        assert_eq!(parse("Ctrl+Alt+PageUp").unwrap(), Hotkey { mods: MOD_CONTROL | MOD_ALT, vk: 0x21 });
        assert_eq!(parse("win+shift+b").unwrap(), Hotkey { mods: MOD_WIN | MOD_SHIFT, vk: 'B' as u32 });
        assert_eq!(parse("Ctrl+Num+").unwrap(), Hotkey { mods: MOD_CONTROL, vk: 0x6B });
        assert_eq!(parse("Ctrl+Alt+F11").unwrap().vk, 0x7A);
        assert_eq!(parse("F13").unwrap(), Hotkey { mods: HOT_KEY_MODIFIERS(0), vk: 0x7C });
    }

    #[test]
    fn rejects() {
        assert!(parse("").is_err());
        assert!(parse("Ctrl+Hyper").is_err());
        assert!(parse("PageUp").is_err());
        assert!(parse("Ctrl+F25").is_err());
    }
}
