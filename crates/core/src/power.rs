//! Power-on that works from standby.
//!
//! Measured on the Odyssey G70D: after `powerOff` the monitor drops off the
//! network for ~30 s, then comes back in network standby. In that state it
//! answers IP Control but refuses `powerOn` (-32002); the virtual remote's power
//! key does wake it. That key toggles, so it is only sent after confirming the
//! monitor reports `powerOff`, and only by one caller at a time.

use std::time::{Duration, Instant};

use serde_json::{json, Map};

use crate::config::Monitor;
use crate::device::{Choice, Device};
use crate::error::{Error, Result};
use crate::lock::NamedLock;
use crate::wol;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WakeOutcome {
    /// It was already on, or accepted `powerOn`.
    Direct,
    /// Woken from network standby with the remote power key.
    RemoteKey,
    /// It was unreachable and came back after wake-on-LAN / waiting, then was switched on.
    AfterWait,
    /// It never became reachable within the wait.
    NoAnswer,
}

/// How long the monitor may take to report `powerOn` after the power key.
const KEY_CONFIRM: Duration = Duration::from_secs(8);

/// Turns the monitor on. Waits up to `wait` for it to become reachable, sending
/// wake-on-LAN packets meanwhile when `use_wol` and a MAC address is known.
/// `cancelled` is checked while waiting; when it returns true this gives up
/// with an error.
pub fn power_on(m: &Monitor, use_wol: bool, wait: Duration, cancelled: &dyn Fn() -> bool) -> Result<WakeOutcome> {
    let dev = m.device_with_timeout(Duration::from_secs(3))?;
    let deadline = Instant::now() + wait;
    let mut waited = false;
    let mut last_wol: Option<Instant> = None;
    loop {
        match dev.get_choice(Choice::Power) {
            Ok(state) => {
                let outcome = switch_on(&dev, &state)?;
                return Ok(if waited && outcome == WakeOutcome::Direct { WakeOutcome::AfterWait } else { outcome });
            }
            Err(e) if e.is_offline() => {
                if Instant::now() >= deadline {
                    return Ok(WakeOutcome::NoAnswer);
                }
                if cancelled() {
                    return Err(Error::Other("power on was cancelled".into()));
                }
                waited = true;
                if use_wol && !m.mac.is_empty() && last_wol.is_none_or(|t| t.elapsed() > Duration::from_secs(5)) {
                    let _ = wol::wake(&m.mac, &m.host);
                    last_wol = Some(Instant::now());
                }
                std::thread::sleep(Duration::from_millis(1500));
            }
            Err(e) => return Err(e),
        }
    }
}

fn switch_on(dev: &Device, state: &str) -> Result<WakeOutcome> {
    if state == "powerOn" {
        return Ok(WakeOutcome::Direct);
    }
    // From here to the confirmation, another process (the CLI and the tray app)
    // must not decide on the same stale `powerOff` and send a second key. Calls
    // take the device lock inside this one, one at a time, as usual.
    let _power = NamedLock::power(&dev.host, KEY_CONFIRM + 4 * (dev.timeout + Duration::from_secs(2)));
    match dev.power_on() {
        Ok(()) => return Ok(WakeOutcome::Direct),
        Err(Error::Refused { .. }) => {}
        Err(e) => return Err(e),
    }
    // Network standby: only the remote's power key works. Re-check first, because it
    // toggles: a caller that held the lock before us may have just woken it.
    if dev.get_choice(Choice::Power)? == "powerOn" {
        return Ok(WakeOutcome::Direct);
    }
    let mut p = Map::new();
    p.insert("remoteKey".into(), json!("power"));
    dev.call("remoteKeyControl", p)?;
    let until = Instant::now() + KEY_CONFIRM;
    while Instant::now() < until {
        std::thread::sleep(Duration::from_millis(700));
        if dev.get_choice(Choice::Power).map(|s| s == "powerOn").unwrap_or(false) {
            return Ok(WakeOutcome::RemoteKey);
        }
    }
    Err(Error::Other("sent the power key but the monitor still reports powerOff".into()))
}
