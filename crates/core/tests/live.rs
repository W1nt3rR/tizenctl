//! Tests against the real monitors in your config, and a laptop's own screen.
//! Ignored by default.
//!
//!   set TIZENCTL_LIVE=1 && cargo test -p tizen-core --test live -- --ignored
//!
//! Each test restores what it changes. Brightness moves by one step for a moment.

use std::sync::{Mutex, MutexGuard};

use tizen_core::ddc::{self, Link};
use tizen_core::{probe, Config, Setting, Target};

/// The tests share real monitors, so they must not run at the same time.
static HARDWARE: Mutex<()> = Mutex::new(());

fn monitors() -> Option<(Config, MutexGuard<'static, ()>)> {
    if std::env::var_os("TIZENCTL_LIVE").is_none() {
        eprintln!("skipped: set TIZENCTL_LIVE=1 to run against real monitors");
        return None;
    }
    let cfg = Config::load().expect("config loads");
    assert!(!cfg.monitors.is_empty(), "no monitors configured; run `tizenctl setup` first");
    let guard = HARDWARE.lock().unwrap_or_else(|e| e.into_inner());
    Some((cfg, guard))
}

#[test]
#[ignore]
fn backlight_set_and_restore() {
    let Some((cfg, _hw)) = monitors() else { return };
    for m in &cfg.monitors {
        let d = m.device().unwrap();
        let orig = d.get(Setting::Backlight).unwrap();
        let probe_value = if orig > 0 { orig - 1 } else { 1 };
        assert_eq!(d.set(Setting::Backlight, probe_value).unwrap(), probe_value, "{}: set echo", m.name);
        assert_eq!(d.get(Setting::Backlight).unwrap(), probe_value, "{}: read back", m.name);
        d.set(Setting::Backlight, orig).unwrap();
        assert_eq!(d.get(Setting::Backlight).unwrap(), orig, "{}: restored", m.name);
    }
}

#[test]
#[ignore]
fn out_of_range_is_refused_not_applied() {
    let Some((cfg, _hw)) = monitors() else { return };
    for m in &cfg.monitors {
        let d = m.device().unwrap();
        let orig = d.get(Setting::Backlight).unwrap();
        let mut p = serde_json::Map::new();
        p.insert("backlight".into(), serde_json::json!(51));
        let r = d.call("backlightControl", p);
        assert!(matches!(r, Err(tizen_core::Error::Refused { .. })), "{}: {r:?}", m.name);
        assert_eq!(d.get(Setting::Backlight).unwrap(), orig);
    }
}

#[test]
#[ignore]
fn all_getters_answer() {
    let Some((cfg, _hw)) = monitors() else { return };
    for m in &cfg.monitors {
        let d = m.device().unwrap();
        let values = d.read_all().unwrap();
        assert_eq!(values.len(), Setting::TIZEN.len(), "{}: {values:?}", m.name);
        for (s, v) in values {
            let (lo, hi) = s.range();
            assert!((lo..=hi).contains(&v), "{}: {s} = {v} outside {lo}..{hi}", m.name);
        }
        for (method, r) in probe::read_all(&d) {
            if method != "peakBrightnessControl" {
                assert!(r.is_ok(), "{}: {method}: {:?}", m.name, r.err());
            }
        }
    }
}

/// Skips itself when there is no laptop screen, or it is off (the lid is closed).
#[test]
#[ignore]
fn laptop_screen_set_and_restore() {
    if std::env::var_os("TIZENCTL_LIVE").is_none() {
        eprintln!("skipped: set TIZENCTL_LIVE=1 to run against real monitors");
        return;
    }
    let _hw = HARDWARE.lock().unwrap_or_else(|e| e.into_inner());
    let displays = ddc::displays(&Config::default(), false);
    let Some(d) = displays.iter().find(|d| d.info.link == Link::Panel) else {
        eprintln!("skipped: no laptop screen in use");
        return;
    };
    let b = Setting::Backlight;
    let (orig, range) = ddc::get_level(d, b).unwrap();
    let want = if orig > 50 { orig - 10 } else { orig + 10 };
    let set = ddc::set_level(d, b, Target::Abs(want), want, range);
    // Windows may glide to the new level.
    std::thread::sleep(std::time::Duration::from_secs(1));
    let read = ddc::get_level(d, b);
    let restored = ddc::set_level(d, b, Target::Abs(orig), orig, range);
    let set = set.unwrap();
    assert_ne!(set, orig);
    assert_eq!(read.unwrap().0, set, "read back");
    assert_eq!(restored.unwrap(), orig, "restored");
}
