//! Cross-process serialisation of calls to one monitor.
//!
//! The monitor resets overlapping connections, so the CLI and the tray app must
//! never talk to the same monitor at the same time. A named mutex per host does
//! that. If the mutex cannot be taken in time we carry on anyway: a rare
//! collision costs one retry, a deadlock would cost the user a frozen app.

use std::time::Duration;

use windows::core::HSTRING;
use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_ABANDONED, WAIT_OBJECT_0};
use windows::Win32::System::Threading::{CreateMutexW, ReleaseMutex, WaitForSingleObject};

pub struct DeviceLock {
    handle: Option<HANDLE>,
    owned: bool,
}

impl DeviceLock {
    pub fn acquire(host: &str, timeout: Duration) -> DeviceLock {
        let safe: String = host.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect();
        let name = HSTRING::from(format!("Local\\tizenctl-device-{safe}"));
        let handle = match unsafe { CreateMutexW(None, false, &name) } {
            Ok(h) => h,
            Err(_) => return DeviceLock { handle: None, owned: false },
        };
        let ms = timeout.as_millis().min(u32::MAX as u128 - 1) as u32;
        let r = unsafe { WaitForSingleObject(handle, ms) };
        let owned = r == WAIT_OBJECT_0 || r == WAIT_ABANDONED;
        DeviceLock { handle: Some(handle), owned }
    }
}

impl Drop for DeviceLock {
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
