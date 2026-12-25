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
    // Bytes, not slices of `s`: a damaged config file can hold any characters.
    let digit = |b: u8| char::from(b).to_digit(16).map(|d| d as u8);
    if !s.len().is_multiple_of(2) {
        return None;
    }
    s.as_bytes().chunks(2).map(|p| Some(digit(p[0])? << 4 | digit(p[1])?)).collect()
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
    fn a_damaged_token_is_an_error() {
        assert_eq!(unhex("00fFa1"), Some(vec![0x00, 0xFF, 0xA1]));
        // The last ones have an even number of bytes, but not of characters.
        for bad in ["dpapi:0", "dpapi:zz", "dpapi:+f", "dpapi:a\u{e9}b", "dpapi:\u{20ac}1"] {
            assert!(matches!(unprotect(bad), Err(Error::Config(_))), "{bad}");
        }
    }

    #[test]
    fn plain_passthrough() {
        assert_eq!(unprotect("abc").unwrap(), "abc");
    }
}
