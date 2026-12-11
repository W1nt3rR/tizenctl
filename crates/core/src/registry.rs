//! Reading values from the registry.

use windows::core::HSTRING;
use windows::Win32::System::Registry::{RegGetValueW, HKEY, RRF_RT_REG_SZ};

/// A `REG_SZ` value, or `None` when the key or value is missing (or longer than
/// 2047 characters).
pub fn read_string(root: HKEY, subkey: &str, value: &str) -> Option<String> {
    let mut buf = vec![0u16; 2048];
    let mut size = (buf.len() * 2) as u32;
    let r = unsafe {
        RegGetValueW(
            root,
            &HSTRING::from(subkey),
            &HSTRING::from(value),
            RRF_RT_REG_SZ,
            None,
            Some(buf.as_mut_ptr().cast()),
            Some(&mut size),
        )
    };
    if r.is_err() {
        return None;
    }
    let len = (size as usize / 2).saturating_sub(1);
    Some(String::from_utf16_lossy(&buf[..len]))
}
