//! A laptop's own screen. It doesn't answer DDC/CI: Windows controls its backlight
//! through the display driver, and offers it over WMI (`ROOT\WMI`, the
//! `WmiMonitorBrightness` classes). That needs no administrator rights, and the
//! change shows in Windows' own brightness slider too.
//!
//! [`Panel`] is a [`Vcp`] display that only has brightness, 0-100, so everything
//! built for DDC/CI monitors works on it. [`crate::ddc::displays`] finds it.

use std::sync::OnceLock;

use windows::core::{w, BSTR, PCWSTR};
use windows::Win32::System::Com::{
    CoCreateInstance, CoIncrementMTAUsage, CoSetProxyBlanket, CLSCTX_INPROC_SERVER, EOAC_NONE, RPC_C_AUTHN_LEVEL_CALL,
    RPC_C_IMP_LEVEL_IMPERSONATE,
};
use windows::Win32::System::Ole::{SafeArrayAccessData, SafeArrayGetLBound, SafeArrayGetUBound, SafeArrayUnaccessData};
use windows::Win32::System::Rpc::{RPC_C_AUTHN_WINNT, RPC_C_AUTHZ_NONE};
use windows::Win32::System::Variant::{VARENUM, VARIANT, VT_ARRAY, VT_BSTR, VT_UI1};
use windows::Win32::System::Wmi::{
    IWbemClassObject, IWbemLocator, IWbemServices, WbemLocator, WBEM_E_NOT_FOUND, WBEM_FLAG_CONNECT_USE_MAX_WAIT,
    WBEM_FLAG_FORWARD_ONLY, WBEM_FLAG_RETURN_IMMEDIATELY, WBEM_FLAG_RETURN_WBEM_COMPLETE,
};

use crate::ddc::Vcp;
use crate::error::{Error, Result};
use crate::mccs;

type Win<T> = windows::core::Result<T>;

/// A built-in screen whose brightness Windows controls.
pub struct Panel {
    /// WMI's name for it: `DISPLAY\BOE0001\5&1a2b3c&0&UID4353_0`.
    instance: String,
}

/// The built-in screens in use now.
pub fn panels() -> Vec<Panel> {
    // "Not supported" is Windows' way of saying there are none.
    instances().unwrap_or_default().into_iter().map(|instance| Panel { instance }).collect()
}

fn instances() -> Win<Vec<String>> {
    let wmi = connect()?;
    let query = BSTR::from("SELECT InstanceName FROM WmiMonitorBrightness WHERE Active = TRUE");
    let flags = WBEM_FLAG_FORWARD_ONLY | WBEM_FLAG_RETURN_IMMEDIATELY;
    let found = unsafe { wmi.ExecQuery(&BSTR::from("WQL"), &query, flags, None)? };
    let mut out = Vec::new();
    loop {
        let (mut row, mut n) = ([None], 0u32);
        unsafe { found.Next(5_000, &mut row, &mut n).ok()? };
        let Some(o) = row[0].take() else { return Ok(out) };
        out.extend(text(&property(&o, w!("InstanceName"))?));
    }
}

impl Panel {
    /// The id the same screen has in [`crate::ddc`]: `BOE0001#5&1a2b3c&0&UID4353`.
    pub fn id(&self) -> String {
        id_from_instance(&self.instance)
    }

    /// The current brightness, and the levels the screen has (in percent, rising).
    fn read(&self, wmi: &IWbemServices) -> Win<(u32, Vec<u8>)> {
        let mut o = None;
        let path = self.path("WmiMonitorBrightness");
        unsafe { wmi.GetObject(&path, WBEM_FLAG_RETURN_WBEM_COMPLETE, None, Some(&mut o), None)? };
        let o = o.ok_or_else(not_found)?;
        Ok((u32::try_from(&property(&o, w!("CurrentBrightness"))?)?, bytes(&property(&o, w!("Level"))?)))
    }

    /// Sets the brightness to the level [`pick`] chooses, and returns it.
    fn change(&self, code: u8, value: u32, step: bool) -> Result<u32> {
        only_brightness(code)?;
        let set = || {
            let wmi = connect()?;
            let (cur, levels) = self.read(&wmi)?;
            let level = pick(&levels, cur, value, step);
            if level != cur {
                self.write(&wmi, level as u8)?;
            }
            Ok(level)
        };
        set().map_err(|e| error("set", e))
    }

    fn write(&self, wmi: &IWbemServices, percent: u8) -> Win<()> {
        let method = w!("WmiSetBrightness");
        let (mut class, mut args) = (None, None);
        unsafe {
            let name = BSTR::from("WmiMonitorBrightnessMethods");
            wmi.GetObject(&name, WBEM_FLAG_RETURN_WBEM_COMPLETE, None, Some(&mut class), None)?;
            class.ok_or_else(not_found)?.GetMethod(method, 0, &mut args, std::ptr::null_mut())?;
            let args = args.ok_or_else(not_found)?.SpawnInstance(0)?;
            // Seconds the driver may take.
            args.Put(w!("Timeout"), 0, &VARIANT::from(1i32), 0)?;
            args.Put(w!("Brightness"), 0, &VARIANT::from(percent), 0)?;
            let path = self.path("WmiMonitorBrightnessMethods");
            wmi.ExecMethod(
                &path,
                &BSTR::from_wide(method.as_wide()),
                WBEM_FLAG_RETURN_WBEM_COMPLETE,
                None,
                &args,
                None,
                None,
            )
        }
    }

    /// The WMI path of this screen's object in `class`.
    fn path(&self, class: &str) -> BSTR {
        BSTR::from(object_path(class, &self.instance))
    }
}

fn error(what: &str, e: windows::core::Error) -> Error {
    Error::Panel(format!("{what} the brightness: {}", e.message().trim()))
}

fn only_brightness(code: u8) -> Result<()> {
    match code {
        mccs::BRIGHTNESS => Ok(()),
        _ => Err(Error::Unsupported("a laptop screen only has brightness".into())),
    }
}

impl Vcp for Panel {
    fn get(&self, code: u8) -> Result<(u32, u32)> {
        only_brightness(code)?;
        let (cur, levels) = connect().and_then(|wmi| self.read(&wmi)).map_err(|e| error("read", e))?;
        Ok((cur, top(&levels)))
    }

    fn set(&self, code: u8, value: u32) -> Result<u32> {
        self.change(code, value, false)
    }

    fn step(&self, code: u8, value: u32) -> Result<u32> {
        self.change(code, value, true)
    }

    fn capabilities(&self) -> Result<String> {
        Ok(format!("(vcp({:02X}))", mccs::BRIGHTNESS))
    }
}

/// The highest level: 100, on nearly every screen.
fn top(levels: &[u8]) -> u32 {
    levels.iter().copied().max().map_or(100, u32::from)
}

/// The level to set for `want`. Most screens have all of 0-100; some have as few as
/// ten, and then it is the nearest one. A `step` too small to reach the next level
/// goes there anyway, or small steps would get stuck. A value from a slider or the
/// schedule must not: asking for it again would move the screen back and forth.
fn pick(levels: &[u8], cur: u32, want: u32, step: bool) -> u32 {
    let want = want.min(top(levels));
    let levels = || levels.iter().map(|&l| u32::from(l));
    let Some(nearest) = levels().min_by_key(|l| l.abs_diff(want)) else { return want };
    if !step || nearest != cur || want == cur {
        return nearest;
    }
    let next = if want > cur { levels().filter(|&l| l > cur).min() } else { levels().filter(|&l| l < cur).max() };
    next.unwrap_or(nearest)
}

// ---------- WMI ----------

/// Connecting takes about 10 ms, so each command does it afresh: nothing to share
/// between threads, and nothing to go stale.
fn connect() -> Win<IWbemServices> {
    // Lets any thread that hasn't chosen a COM apartment use COM, for good.
    static COM: OnceLock<()> = OnceLock::new();
    COM.get_or_init(|| {
        let _ = unsafe { CoIncrementMTAUsage() };
    });
    let none = BSTR::new();
    unsafe {
        let locator: IWbemLocator = CoCreateInstance(&WbemLocator, None, CLSCTX_INPROC_SERVER)?;
        let max_wait = WBEM_FLAG_CONNECT_USE_MAX_WAIT.0;
        let wmi = locator.ConnectServer(&BSTR::from(r"ROOT\WMI"), &none, &none, &none, max_wait, &none, None)?;
        // WMI acts as the caller, which COM doesn't allow by default.
        CoSetProxyBlanket(
            &wmi,
            RPC_C_AUTHN_WINNT,
            RPC_C_AUTHZ_NONE,
            None,
            RPC_C_AUTHN_LEVEL_CALL,
            RPC_C_IMP_LEVEL_IMPERSONATE,
            None,
            EOAC_NONE,
        )?;
        Ok(wmi)
    }
}

fn not_found() -> windows::core::Error {
    windows::core::HRESULT(WBEM_E_NOT_FOUND.0).into()
}

fn property(o: &IWbemClassObject, name: PCWSTR) -> Win<VARIANT> {
    let mut v = VARIANT::default();
    unsafe { o.Get(name, 0, &mut v, None, None)? };
    Ok(v)
}

fn text(v: &VARIANT) -> Option<String> {
    (v.vt() == VT_BSTR).then(|| unsafe { String::from_utf16_lossy(&v.Anonymous.Anonymous.Anonymous.bstrVal) })
}

fn bytes(v: &VARIANT) -> Vec<u8> {
    if v.vt() != VARENUM(VT_ARRAY.0 | VT_UI1.0) {
        return Vec::new();
    }
    unsafe {
        let array = v.Anonymous.Anonymous.Anonymous.parray;
        let (Ok(first), Ok(last)) = (SafeArrayGetLBound(array, 1), SafeArrayGetUBound(array, 1)) else {
            return Vec::new();
        };
        let len = usize::try_from(i64::from(last) - i64::from(first) + 1).unwrap_or(0);
        let mut data = std::ptr::null_mut();
        if len == 0 || SafeArrayAccessData(array, &mut data).is_err() {
            return Vec::new();
        }
        let out = std::slice::from_raw_parts(data as *const u8, len).to_vec();
        let _ = SafeArrayUnaccessData(array);
        out
    }
}

/// Inside a WMI path, backslashes and quotes are escaped.
fn object_path(class: &str, instance: &str) -> String {
    format!(r#"{class}.InstanceName="{}""#, instance.replace('\\', r"\\").replace('"', r#"\""#))
}

fn id_from_instance(instance: &str) -> String {
    let rest = instance.strip_prefix(r"DISPLAY\").unwrap_or(instance);
    let rest = match rest.rsplit_once('_') {
        Some((id, n)) if !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()) => id,
        _ => rest,
    };
    rest.replace('\\', "#")
}

#[cfg(test)]
mod tests {
    use super::*;

    const INSTANCE: &str = r"DISPLAY\BOE0001\5&1a2b3c&0&UID4353_0";

    #[test]
    fn ids_match_the_device_path() {
        assert_eq!(id_from_instance(INSTANCE), "BOE0001#5&1a2b3c&0&UID4353");
        assert_eq!(id_from_instance("odd_name"), "odd_name");
    }

    #[test]
    fn paths_escape_the_instance() {
        assert_eq!(
            object_path("WmiMonitorBrightness", INSTANCE),
            r#"WmiMonitorBrightness.InstanceName="DISPLAY\\BOE0001\\5&1a2b3c&0&UID4353_0""#
        );
    }

    #[test]
    fn every_percent_is_kept_when_the_screen_has_it() {
        let all: Vec<u8> = (0..=100).collect();
        for step in [false, true] {
            assert_eq!(pick(&all, 24, 30, step), 30);
            assert_eq!(pick(&all, 24, 24, step), 24);
            assert_eq!(pick(&all, 24, 900, step), 100);
        }
        assert_eq!(top(&all), 100);
        // A screen that doesn't say gets what was asked for.
        assert_eq!(pick(&[], 24, 30, true), 30);
        assert_eq!(top(&[]), 100);
    }

    #[test]
    fn a_coarse_screen_gets_its_nearest_level_and_steps_never_stick() {
        let tens: Vec<u8> = (0..=9).map(|n| n * 10).collect();
        assert_eq!(top(&tens), 90);
        assert_eq!(pick(&tens, 20, 57, false), 60);
        assert_eq!(pick(&tens, 20, 100, false), 90);
        // Small steps still move, one level at a time, and stop at the ends.
        assert_eq!(pick(&tens, 50, 52, true), 60);
        assert_eq!(pick(&tens, 50, 48, true), 40);
        assert_eq!(pick(&tens, 90, 92, true), 90);
        assert_eq!(pick(&tens, 0, 0, true), 0);
        // Between two levels (set by something else): the nearest one.
        assert_eq!(pick(&tens, 55, 55, true), 50);
    }

    #[test]
    fn a_coarse_screen_does_not_flicker_during_a_drag() {
        let tens: Vec<u8> = (0..=10).map(|n| n * 10).collect();
        let set = |cur: &mut u32, want| {
            *cur = pick(&tens, *cur, want, false);
            *cur
        };
        let mut cur = 50;
        assert_eq!([52, 52, 52].map(|v| set(&mut cur, v)), [50, 50, 50]);
        let drag: Vec<u32> = (51..=66).map(|v| set(&mut cur, v)).collect();
        assert!(drag.is_sorted(), "{drag:?}");
        assert_eq!(drag.last(), Some(&70));
    }

    #[test]
    fn it_only_has_brightness() {
        let p = Panel { instance: INSTANCE.into() };
        assert!(matches!(p.get(mccs::CONTRAST), Err(Error::Unsupported(_))));
        assert!(matches!(p.set(mccs::POWER, 4), Err(Error::Unsupported(_))));
        let caps = mccs::Caps::parse(&p.capabilities().unwrap());
        assert_eq!(caps.settings(), [crate::Setting::Backlight]);
        assert!(caps.choices().is_empty());
    }
}
