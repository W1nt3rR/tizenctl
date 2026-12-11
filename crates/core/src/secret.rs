//! Token protection with Windows DPAPI (tied to the current Windows user).

use windows::Win32::Foundation::{LocalFree, HLOCAL};
use windows::Win32::Security::Cryptography::{
    CryptProtectData, CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
};

use crate::error::{Error, Result};

const PREFIX: &str = "dpapi:";

pub fn protect(plain: &str) -> Result<String> {
    let mut data = plain.as_bytes().to_vec();
    let input = CRYPT_INTEGER_BLOB { cbData: data.len() as u32, pbData: data.as_mut_ptr() };
    let mut out = CRYPT_INTEGER_BLOB::default();
    unsafe {
        CryptProtectData(
            &input,
            &windows::core::HSTRING::from("tizenctl token"),
            None,
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out,
        )
        .map_err(|e| Error::Other(format!("DPAPI protect failed: {e}")))?;
        let bytes = std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec();
        let _ = LocalFree(Some(HLOCAL(out.pbData as _)));
        Ok(format!("{PREFIX}{}", hex(&bytes)))
    }
}

/// Accepts `dpapi:<hex>` or, for hand-edited configs, a plain token.
pub fn unprotect(stored: &str) -> Result<String> {
    let Some(h) = stored.strip_prefix(PREFIX) else {
        return Ok(stored.to_string());
    };
    let mut data = unhex(h).ok_or_else(|| Error::Config("stored token is corrupt".into()))?;
    let input = CRYPT_INTEGER_BLOB { cbData: data.len() as u32, pbData: data.as_mut_ptr() };
    let mut out = CRYPT_INTEGER_BLOB::default();
    unsafe {
        CryptUnprotectData(&input, None, None, None, None, CRYPTPROTECT_UI_FORBIDDEN, &mut out).map_err(|_| {
            Error::Config("stored token cannot be decrypted (different Windows user or PC?); pair again".into())
        })?;
        let bytes = std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec();
        let _ = LocalFree(Some(HLOCAL(out.pbData as _)));
        String::from_utf8(bytes).map_err(|_| Error::Config("stored token is corrupt".into()))
    }
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn unhex(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) {
        return None;
    }
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).ok()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip() {
        let p = protect("secret-token").unwrap();
        assert!(p.starts_with(PREFIX));
        assert!(!p.contains("secret"));
        assert_eq!(unprotect(&p).unwrap(), "secret-token");
    }

    #[test]
    fn plain_passthrough() {
        assert_eq!(unprotect("abc").unwrap(), "abc");
    }
}
