//! Cross-process serialisation with named mutexes.
//!
//! The monitor resets overlapping connections, so the CLI and the tray app must
//! never talk to the same monitor at the same time. A named mutex per host does
//! that. If the mutex cannot be taken in time we carry on anyway: a rare
//! collision costs one retry, a deadlock would cost the user a frozen app.
//!
//! Pairing is the exception: it holds a connection open for up to a minute while
//! the Allow prompt is on screen, far longer than anyone should wait for the
//! lock. It raises a separate marker instead, and other calls give up at once
//! with [`crate::Error::Busy`] while it exists.

use std::time::Duration;

use windows::core::HSTRING;
use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_ABANDONED, WAIT_OBJECT_0};
use windows::Win32::System::Threading::{
    CreateMutexW, OpenMutexW, ReleaseMutex, WaitForSingleObject, SYNCHRONIZATION_SYNCHRONIZE,
};

fn mutex_name(kind: &str, key: &str) -> HSTRING {
    let safe: String = key.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect();
    HSTRING::from(format!("Local\\tizenctl-{kind}-{safe}"))
}

pub struct NamedLock {
    handle: Option<HANDLE>,
    owned: bool,
}

impl NamedLock {
    fn acquire(name: &HSTRING, timeout: Duration) -> NamedLock {
        let handle = match unsafe { CreateMutexW(None, false, name) } {
            Ok(h) => h,
            Err(_) => return NamedLock { handle: None, owned: false },
        };
        let ms = timeout.as_millis().min(u32::MAX as u128 - 1) as u32;
        let r = unsafe { WaitForSingleObject(handle, ms) };
        let owned = r == WAIT_OBJECT_0 || r == WAIT_ABANDONED;
        NamedLock { handle: Some(handle), owned }
    }
}

impl Drop for NamedLock {
    fn drop(&mut self) {
        if let Some(h) = self.handle.take() {
            unsafe {
                if self.owned {
                    let _ = ReleaseMutex(h);
                }
                let _ = CloseHandle(h);
            }
        }
    }
}

impl NamedLock {
    /// Serialises calls to one monitor.
    pub fn device(host: &str, timeout: Duration) -> NamedLock {
        NamedLock::acquire(&mutex_name("device", host), timeout)
    }

    /// Serialises switching one monitor on. Waking it from standby takes a toggling
    /// key and several seconds before it reports `powerOn`; two at once would send
    /// the key twice and switch it back off. Taken before `device`, never inside it.
    pub fn power(host: &str, timeout: Duration) -> NamedLock {
        NamedLock::acquire(&mutex_name("power", host), timeout)
    }

    /// Serialises DDC/CI commands to one display, by its id.
    pub fn display(id: &str, timeout: Duration) -> NamedLock {
        NamedLock::acquire(&mutex_name("ddc", id), timeout)
    }

    /// Serialises load-modify-save of the config file between the CLI and the tray.
    pub fn config(timeout: Duration) -> NamedLock {
        NamedLock::acquire(&mutex_name("config", "file"), timeout)
    }
}

/// Exists while a pairing request to `host` is open. The mutex is only used as a
/// named flag: its existence is what other processes check.
pub struct PairingMarker(HANDLE);

impl PairingMarker {
    pub fn raise(host: &str) -> Option<PairingMarker> {
        unsafe { CreateMutexW(None, false, &mutex_name("pairing", host)) }.ok().map(PairingMarker)
    }

    pub fn is_raised(host: &str) -> bool {
        match unsafe { OpenMutexW(SYNCHRONIZATION_SYNCHRONIZE, false, &mutex_name("pairing", host)) } {
            Ok(h) => {
                unsafe {
                    let _ = CloseHandle(h);
                }
                true
            }
            Err(_) => false,
        }
    }
}

impl Drop for PairingMarker {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pairing_marker_is_visible_while_held() {
        let host = "test-marker.invalid";
        assert!(!PairingMarker::is_raised(host));
        let m = PairingMarker::raise(host).unwrap();
        assert!(PairingMarker::is_raised(host));
        drop(m);
        assert!(!PairingMarker::is_raised(host));
    }
}
