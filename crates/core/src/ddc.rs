//! DDC/CI monitors, through Windows' Monitor Configuration API (dxva2).
//!
//! DDC/CI runs over the video cable's I²C wires. It is slow (tens of milliseconds
//! a command, seconds for the capabilities string) and flaky, so reads are retried,
//! and one display is never sent two commands at once, even from two processes.
//! Only the codes in [`mccs::CODES`] are sent.
//!
//! [`displays`] also finds a laptop's own screen, which goes through [`panel`].

use std::collections::{BTreeMap, HashMap};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use windows::core::{BOOL, HRESULT};
use windows::Win32::Devices::Display::{
    CapabilitiesRequestAndCapabilitiesReply, DestroyPhysicalMonitor, DisplayConfigGetDeviceInfo,
    GetCapabilitiesStringLength, GetDisplayConfigBufferSizes, GetNumberOfPhysicalMonitorsFromHMONITOR,
    GetPhysicalMonitorsFromHMONITOR, GetVCPFeatureAndVCPFeatureReply, QueryDisplayConfig, SetVCPFeature,
    DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME, DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME,
    DISPLAYCONFIG_DEVICE_INFO_HEADER, DISPLAYCONFIG_MODE_INFO, DISPLAYCONFIG_OUTPUT_TECHNOLOGY_DISPLAYPORT_EMBEDDED,
    DISPLAYCONFIG_OUTPUT_TECHNOLOGY_INTERNAL, DISPLAYCONFIG_OUTPUT_TECHNOLOGY_LVDS,
    DISPLAYCONFIG_OUTPUT_TECHNOLOGY_UDI_EMBEDDED, DISPLAYCONFIG_PATH_INFO, DISPLAYCONFIG_SOURCE_DEVICE_NAME,
    DISPLAYCONFIG_TARGET_DEVICE_NAME, PHYSICAL_MONITOR, QDC_ONLY_ACTIVE_PATHS,
};
use windows::Win32::Foundation::{
    ERROR_GRAPHICS_I2C_DEVICE_DOES_NOT_EXIST, ERROR_GRAPHICS_I2C_ERROR_TRANSMITTING_DATA,
    ERROR_GRAPHICS_I2C_NOT_SUPPORTED, ERROR_SUCCESS, HANDLE, LPARAM, RECT,
};
use windows::Win32::Graphics::Gdi::{EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFOEXW};

use crate::config::{check_name, Config};
use crate::device::Choice;
use crate::error::{Error, Result};
use crate::lock::NamedLock;
use crate::mccs::{self, Caps, Maker};
use crate::panel::{self, Panel};
use crate::settings::{self, Range, Setting};

/// Reading and writing VCP codes: a real display, a laptop's [`Panel`], or
/// [`FakeDisplay`].
pub trait Vcp: Send {
    /// The current value and the maximum.
    fn get(&self, code: u8) -> Result<(u32, u32)>;
    /// Returns the value set, which on a laptop screen is the nearest it has.
    fn set(&self, code: u8, value: u32) -> Result<u32>;
    /// Sets a value reached by a step up or down. Like `set`, but a screen with only
    /// a few levels moves by at least one, so that small steps don't get stuck.
    fn step(&self, code: u8, value: u32) -> Result<u32> {
        self.set(code, value)
    }
    /// The raw capabilities string.
    fn capabilities(&self) -> Result<String>;
    /// Whose names its list values have.
    fn maker(&self) -> Maker {
        Maker::Other
    }
}

/// How a display is reached.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Link {
    /// DDC/CI, over the video cable.
    Ddc,
    /// A laptop's own screen: Windows controls it, and it only has brightness.
    Panel,
}

/// Who a display is: its stable id, its name in tizenctl and its model.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Info {
    /// From the monitor's device path: its EDID code and the connector it is on.
    pub id: String,
    /// Unique among all monitors, valid for `check_name`.
    pub name: String,
    /// What its EDID calls it (for a laptop screen, often only its EDID code).
    pub model: String,
    pub link: Link,
}

/// A DDC/CI monitor on this PC, or its own screen.
pub struct Display {
    pub info: Info,
    /// Its brightness and the range of it, read when it was found. None when it
    /// didn't answer.
    pub brightness: Option<(i64, Range)>,
    port: Port,
}

enum Port {
    Ddc(Cable),
    Panel(Panel),
}

/// Windows' handle for a DDC/CI monitor.
struct Cable {
    handle: HANDLE,
    /// When the last command ended: MCCS wants a pause before the next.
    last: Mutex<Option<Instant>>,
}

// The handle is only used under `last` and the cross-process lock.
unsafe impl Send for Cable {}
unsafe impl Sync for Cable {}

impl Drop for Cable {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyPhysicalMonitor(self.handle);
        }
    }
}

/// MCCS asks for 50 ms between a command and the next one.
const GAP: Duration = Duration::from_millis(50);
const LOCK_WAIT: Duration = Duration::from_secs(5);

impl Display {
    /// Whether it answered when it was found: it has DDC/CI and is on. Windows
    /// itself speaks for a laptop screen.
    pub fn answered(&self) -> bool {
        self.brightness.is_some() || self.info.link == Link::Panel
    }

    fn error(&self, what: &str) -> Error {
        self.failed(what, windows::core::Error::from_thread())
    }

    fn failed(&self, what: &str, e: windows::core::Error) -> Error {
        Error::Ddc { display: self.info.name.clone(), message: format!("{what}: {}", e.message().trim()) }
    }

    /// Runs one command: under the display's lock, after the pause MCCS asks for.
    fn command<T>(&self, cable: &Cable, f: impl FnOnce() -> T) -> T {
        let _lock = NamedLock::display(&self.info.id, LOCK_WAIT);
        let mut last = cable.last.lock().unwrap();
        if let Some(wait) = last.and_then(|t| GAP.checked_sub(t.elapsed())) {
            std::thread::sleep(wait);
        }
        let r = f();
        *last = Some(Instant::now());
        r
    }

    fn get_once(&self, code: u8) -> Result<(u32, u32)> {
        let cable = match &self.port {
            Port::Ddc(c) => c,
            Port::Panel(p) => return p.get(code),
        };
        self.read(cable, code).map_err(|e| self.failed(&format!("reading {}", mccs::code_name(code)), e))
    }

    fn read(&self, cable: &Cable, code: u8) -> windows::core::Result<(u32, u32)> {
        self.command(cable, || {
            let (mut cur, mut max) = (0u32, 0u32);
            let ok = unsafe { GetVCPFeatureAndVCPFeatureReply(cable.handle, code, None, &mut cur, Some(&mut max)) };
            if ok == 0 {
                return Err(windows::core::Error::from_thread());
            }
            Ok((cur, max))
        })
    }

    /// Reads the brightness of a display just found, which is how a monitor shows
    /// it has DDC/CI. A `quick` look takes a monitor's first "nobody there" for an
    /// answer, but still asks again after a garbled reply.
    fn look(&self, quick: bool) -> Option<(i64, Range)> {
        let cable = match &self.port {
            Port::Ddc(c) => c,
            Port::Panel(_) => return get_level(self, Setting::Backlight).ok(),
        };
        for _ in 0..TRIES {
            match self.read(cable, mccs::BRIGHTNESS) {
                Ok((cur, max)) => return Some(level(cur, max)),
                Err(e) if quick && nobody_there(e.code()) => return None,
                Err(_) => {}
            }
        }
        None
    }
}

/// How often a read is tried: monitors garble a reply now and then.
const TRIES: u32 = 3;

/// What a monitor without DDC/CI (or with it turned off) gives, at once: nothing
/// took the command. Other errors mean that something is there.
fn nobody_there(e: HRESULT) -> bool {
    [
        ERROR_GRAPHICS_I2C_NOT_SUPPORTED,
        ERROR_GRAPHICS_I2C_DEVICE_DOES_NOT_EXIST,
        ERROR_GRAPHICS_I2C_ERROR_TRANSMITTING_DATA,
    ]
    .contains(&e)
}

impl Vcp for Display {
    fn maker(&self) -> Maker {
        Maker::of(&self.info.id)
    }

    fn get(&self, code: u8) -> Result<(u32, u32)> {
        retry(TRIES, || self.get_once(code))
    }

    fn set(&self, code: u8, value: u32) -> Result<u32> {
        let cable = match &self.port {
            Port::Ddc(c) => c,
            Port::Panel(p) => return p.set(code, value),
        };
        if mccs::kind(code).is_none() {
            return Err(Error::Unsupported(format!("VCP code {code:02X} is not one tizenctl sends")));
        }
        if mccs::resets(self.maker(), code, (value & 0xFF) as u16) {
            return Err(Error::Unsupported(format!("{value:02X} would reset settings, so tizenctl doesn't send it")));
        }
        // An absolute value: sending it twice does no harm.
        retry(2, || {
            self.command(cable, || {
                if unsafe { SetVCPFeature(cable.handle, code, value) } == 0 {
                    return Err(self.error(&format!("setting {}", mccs::code_name(code))));
                }
                Ok(value)
            })
        })
    }

    fn step(&self, code: u8, value: u32) -> Result<u32> {
        match &self.port {
            Port::Ddc(_) => self.set(code, value),
            Port::Panel(p) => p.step(code, value),
        }
    }

    fn capabilities(&self) -> Result<String> {
        let cable = match &self.port {
            Port::Ddc(c) => c,
            Port::Panel(p) => return p.capabilities(),
        };
        retry(2, || {
            self.command(cable, || {
                let mut len = 0u32;
                if unsafe { GetCapabilitiesStringLength(cable.handle, &mut len) } == 0 || len == 0 {
                    return Err(self.error("reading capabilities"));
                }
                let mut buf = vec![0u8; len as usize];
                if unsafe { CapabilitiesRequestAndCapabilitiesReply(cable.handle, &mut buf) } == 0 {
                    return Err(self.error("reading capabilities"));
                }
                let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
                Ok(String::from_utf8_lossy(&buf[..end]).into_owned())
            })
        })
    }
}

/// Tries `f` up to `tries` times. Each command already waits its turn after the last.
fn retry<T>(tries: u32, mut f: impl FnMut() -> Result<T>) -> Result<T> {
    let mut n = 1;
    loop {
        match f() {
            Err(_) if n < tries => n += 1,
            r => return r,
        }
    }
}

// ---------- finding displays ----------

/// The monitors connected to this PC and then its own screen, named for `cfg` (hidden
/// ones left out). Those that don't answer a brightness read ([`Display::answered`])
/// are there too: they have no DDC/CI, like the Samsung ones, or are off or busy.
/// Leaving them out before the names are given would let a monitor take the name of
/// its silent twin. `quick` doesn't ask a monitor twice when nothing took the first
/// command.
pub fn displays(cfg: &Config, quick: bool) -> Vec<Display> {
    let targets = targets();
    let built_in = built_in(&targets);
    let mut found = physical_monitors(&targets)
        .into_iter()
        .filter_map(|(handle, model, id)| {
            let info = Info { id, name: model.clone(), model, link: Link::Ddc };
            let port = Port::Ddc(Cable { handle, last: Mutex::new(None) });
            let d = Display { info, brightness: None, port };
            (!built_in.iter().any(|p| p.info.id == d.info.id)).then_some(d)
        })
        .collect::<Vec<_>>();
    // Last, so opening and closing the lid doesn't move the others.
    found.extend(built_in);
    let infos = name_displays(found.iter().map(|d| d.info.clone()).collect(), cfg);
    found
        .into_iter()
        .filter_map(|mut d| {
            d.info = infos.iter().find(|i| i.id == d.info.id)?.clone();
            d.brightness = d.look(quick);
            Some(d)
        })
        .collect()
}

/// The laptop's own screen, if it is on. WMI is only asked when there is one.
fn built_in(targets: &HashMap<String, Vec<Target>>) -> Vec<Display> {
    let internal: Vec<&Target> = targets.values().flatten().filter(|t| t.internal).collect();
    if internal.is_empty() {
        return Vec::new();
    }
    panel::panels()
        .into_iter()
        .filter_map(|p| {
            let t = internal.iter().find(|t| t.id.eq_ignore_ascii_case(&p.id()))?;
            let code = t.id.split('#').next().unwrap_or_default();
            let model = if t.model.is_empty() { code } else { &t.model }.to_string();
            let info = Info { id: t.id.clone(), name: String::new(), model, link: Link::Panel };
            Some(Display { info, brightness: None, port: Port::Panel(p) })
        })
        .collect()
}

/// Physical monitors with their EDID name and a stable id.
fn physical_monitors(targets: &HashMap<String, Vec<Target>>) -> Vec<(HANDLE, String, String)> {
    let mut out = Vec::new();
    for hmon in hmonitors() {
        let mut mi = MONITORINFOEXW::default();
        mi.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
        let gdi = if unsafe { GetMonitorInfoW(hmon, &mut mi.monitorInfo) }.as_bool() {
            wide(&mi.szDevice)
        } else {
            String::new()
        };
        let mut n = 0u32;
        if unsafe { GetNumberOfPhysicalMonitorsFromHMONITOR(hmon, &mut n) }.is_err() || n == 0 {
            continue;
        }
        let mut phys = vec![PHYSICAL_MONITOR::default(); n as usize];
        if unsafe { GetPhysicalMonitorsFromHMONITOR(hmon, &mut phys) }.is_err() {
            continue;
        }
        let names = targets.get(&gdi);
        for (k, p) in phys.iter().enumerate() {
            let (model, id) = match names.and_then(|t| t.get(k)) {
                Some(t) => (t.model.clone(), t.id.clone()),
                None => (String::new(), String::new()),
            };
            // A packed struct: copy fields out before borrowing them.
            let (handle, desc) = (p.hPhysicalMonitor, p.szPhysicalMonitorDescription);
            let model = if model.is_empty() { wide(&desc) } else { model };
            let id = if id.is_empty() { format!("{}-{k}", gdi.trim_start_matches(r"\\.\")) } else { id };
            out.push((handle, model, id));
        }
    }
    out
}

fn hmonitors() -> Vec<HMONITOR> {
    unsafe extern "system" fn each(h: HMONITOR, _: HDC, _: *mut RECT, data: LPARAM) -> BOOL {
        unsafe { (*(data.0 as *mut Vec<HMONITOR>)).push(h) };
        true.into()
    }
    let mut list: Vec<HMONITOR> = Vec::new();
    unsafe {
        let _ = EnumDisplayMonitors(None, None, Some(each), LPARAM(&mut list as *mut _ as isize));
    }
    list
}

/// A monitor as Windows' display configuration describes it.
struct Target {
    /// Its EDID name; empty for most laptop screens.
    model: String,
    id: String,
    /// Built into the PC.
    internal: bool,
}

/// For each GDI display name (`\\.\DISPLAY1`), the monitors showing it.
fn targets() -> HashMap<String, Vec<Target>> {
    let mut out: HashMap<String, Vec<Target>> = HashMap::new();
    let (mut np, mut nm) = (0u32, 0u32);
    if unsafe { GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut np, &mut nm) } != ERROR_SUCCESS {
        return out;
    }
    let mut paths = vec![DISPLAYCONFIG_PATH_INFO::default(); np as usize];
    let mut modes = vec![DISPLAYCONFIG_MODE_INFO::default(); nm as usize];
    let r = unsafe {
        QueryDisplayConfig(QDC_ONLY_ACTIVE_PATHS, &mut np, paths.as_mut_ptr(), &mut nm, modes.as_mut_ptr(), None)
    };
    if r != ERROR_SUCCESS {
        return out;
    }
    paths.truncate(np as usize);
    for p in &paths {
        let mut source = DISPLAYCONFIG_SOURCE_DEVICE_NAME {
            header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
                r#type: DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
                size: size_of::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>() as u32,
                adapterId: p.sourceInfo.adapterId,
                id: p.sourceInfo.id,
            },
            ..Default::default()
        };
        let mut target = DISPLAYCONFIG_TARGET_DEVICE_NAME {
            header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
                r#type: DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME,
                size: size_of::<DISPLAYCONFIG_TARGET_DEVICE_NAME>() as u32,
                adapterId: p.targetInfo.adapterId,
                id: p.targetInfo.id,
            },
            ..Default::default()
        };
        unsafe {
            if DisplayConfigGetDeviceInfo(&mut source.header) != 0
                || DisplayConfigGetDeviceInfo(&mut target.header) != 0
            {
                continue;
            }
        }
        out.entry(wide(&source.viewGdiDeviceName)).or_default().push(Target {
            model: wide(&target.monitorFriendlyDeviceName),
            id: id_from_path(&wide(&target.monitorDevicePath)),
            internal: matches!(
                target.outputTechnology,
                DISPLAYCONFIG_OUTPUT_TECHNOLOGY_INTERNAL
                    | DISPLAYCONFIG_OUTPUT_TECHNOLOGY_DISPLAYPORT_EMBEDDED
                    | DISPLAYCONFIG_OUTPUT_TECHNOLOGY_UDI_EMBEDDED
                    | DISPLAYCONFIG_OUTPUT_TECHNOLOGY_LVDS
            ),
        });
    }
    out
}

fn wide(s: &[u16]) -> String {
    let end = s.iter().position(|&c| c == 0).unwrap_or(s.len());
    String::from_utf16_lossy(&s[..end]).trim().to_string()
}

/// `\\?\DISPLAY#DEL41B8#5&1a2b3c&0&UID4353#{e6f07b5f-...}` → `DEL41B8#5&1a2b3c&0&UID4353`:
/// the monitor's EDID code and the connector instance, which stay the same while it
/// is plugged into the same port.
fn id_from_path(path: &str) -> String {
    let rest = path.split_once("DISPLAY#").map(|(_, r)| r).unwrap_or(path);
    rest.split_once("#{").map(|(id, _)| id).unwrap_or(rest).to_string()
}

/// Gives found displays their names: the one in `[[ddc]]` if set, otherwise their
/// model (or "Laptop screen"), made valid and unique among all monitors. Hidden ones
/// are dropped.
pub fn name_displays(found: Vec<Info>, cfg: &Config) -> Vec<Info> {
    let mut taken: Vec<String> = cfg.monitors.iter().map(|m| m.name.to_lowercase()).collect();
    // Names chosen in the config first, so a model name never takes one.
    for e in &cfg.ddc {
        if !e.name.is_empty() && found.iter().any(|f| f.id == e.id) {
            taken.push(e.name.to_lowercase());
        }
    }
    let mut out = Vec::new();
    for mut info in found {
        let entry = cfg.ddc.iter().find(|e| e.id == info.id);
        if entry.is_some_and(|e| e.hide) {
            continue;
        }
        match entry.filter(|e| !e.name.is_empty()) {
            Some(e) => info.name = e.name.clone(),
            None => {
                let base = match info.link {
                    Link::Ddc => clean_name(&info.model),
                    Link::Panel => LAPTOP.to_string(),
                };
                let mut name = base.clone();
                let mut n = 2;
                while taken.contains(&name.to_lowercase()) {
                    name = format!("{base} {n}");
                    n += 1;
                }
                taken.push(name.to_lowercase());
                info.name = name;
            }
        }
        out.push(info);
    }
    out
}

/// What a laptop's own screen is called.
const LAPTOP: &str = "Laptop screen";

/// A model name as a valid monitor name: other characters become spaces, at most
/// 28 characters (room for a number), never empty or `all`.
fn clean_name(model: &str) -> String {
    let kept: String =
        model.chars().map(|c| if c.is_alphanumeric() || c == '-' || c == '_' { c } else { ' ' }).collect();
    let mut name = kept.split_whitespace().collect::<Vec<_>>().join(" ");
    if let Some((i, _)) = name.char_indices().nth(28) {
        name.truncate(i);
        name = name.trim_end().to_string();
    }
    if check_name(&name).is_err() {
        name = "Display".into();
    }
    name
}

// ---------- typed access ----------

fn unsupported(what: &str) -> Error {
    Error::Unsupported(format!("this monitor has no {what} over DDC/CI"))
}

/// The settings a display has. Brightness is always one of them: a display only
/// counts if it answers that, even when its capabilities can't be read or leave it out.
pub fn settings_of(caps: &Caps) -> Vec<Setting> {
    let mut list = caps.settings();
    if !list.contains(&Setting::Backlight) {
        list.insert(0, Setting::Backlight);
    }
    list
}

fn level(cur: u32, max: u32) -> (i64, Range) {
    let max = if max == 0 { 100 } else { max };
    (cur.min(max) as i64, (0, max as i64))
}

/// A setting's value and range (0 to the maximum the monitor reports).
pub fn get_level(v: &dyn Vcp, s: Setting) -> Result<(i64, Range)> {
    let code = mccs::setting_code(s).ok_or_else(|| unsupported(s.name()))?;
    let (cur, max) = v.get(code)?;
    Ok(level(cur, max))
}

/// Sets a setting to where `t` led, kept in `range`. Returns the value set, which on
/// a laptop screen is the nearest it has (after a step, always another one).
pub fn set_level(v: &dyn Vcp, s: Setting, t: settings::Target, value: i64, range: Range) -> Result<i64> {
    let code = mccs::setting_code(s).ok_or_else(|| unsupported(s.name()))?;
    let value = settings::clamp(value, range).max(0) as u32;
    let set = match t {
        settings::Target::Abs(_) => v.set(code, value),
        settings::Target::Rel(_) => v.step(code, value),
    };
    set.map(i64::from)
}

/// A list setting's value, named as in [`mccs`] (`HDMI1`, `6500K`, `powerOn`...).
pub fn get_choice(v: &dyn Vcp, c: Choice) -> Result<String> {
    let code = mccs::choice_code(c).ok_or_else(|| unsupported(c.field()))?;
    let (cur, _) = v.get(code)?;
    // The value is in the low byte; some monitors put other bits in the high one.
    Ok(mccs::value_name(v.maker(), code, (cur & 0xFF) as u16))
}

/// Sets a list setting by name, label or number. Returns the name of the value set.
///
/// DDC/CI has no way to refuse a change, so a monitor that doesn't allow one just ignores
/// it. An AOC, for example, locks both of these while its own menu has it on sRGB or HDR. A colour preset or display
/// mode is therefore read back, and [`Error::Kept`] says what the monitor has instead.
/// Not an input: once it switched, the monitor may no longer listen to this PC.
pub fn set_choice(v: &dyn Vcp, c: Choice, name: &str) -> Result<String> {
    let code = mccs::choice_code(c).ok_or_else(|| unsupported(c.field()))?;
    let maker = v.maker();
    let value = mccs::value_for(maker, code, name)
        .ok_or_else(|| Error::Other(format!("unknown {} {name:?}", mccs::code_name(code))))?;
    v.set(code, value as u32)?;
    if !matches!(c, Choice::ColorTone | Choice::PictureMode) {
        return Ok(mccs::value_name(maker, code, value));
    }
    let mut kept = None;
    for wait in SWITCHING {
        std::thread::sleep(wait);
        // One that can't be read now says nothing about the change.
        let Ok((now, _)) = v.get(code) else { continue };
        let now = (now & 0xFF) as u16;
        if now == value {
            return Ok(mccs::value_name(maker, code, value));
        }
        kept = Some(now);
    }
    match kept {
        Some(now) => Err(Error::Kept { kept: mccs::value_label(maker, code, now) }),
        None => Ok(mccs::value_name(maker, code, value)),
    }
}

/// How long a monitor may take to switch its colour preset or display mode, as waits
/// before each look at it. A look itself comes 50 ms after the last command.
const SWITCHING: [Duration; 3] = [Duration::ZERO, Duration::from_millis(400), Duration::from_millis(800)];

/// Switches a monitor on or off. Off uses "off" (DPM) when the monitor lists it,
/// the hard "off" otherwise; some monitors only come back from either with their
/// own power button.
pub fn set_power(v: &dyn Vcp, on: bool, caps: &Caps) -> Result<()> {
    let listed = caps.values(mccs::POWER);
    let value = if on {
        1
    } else if listed.contains(&4) || listed.is_empty() {
        4
    } else {
        5
    };
    v.set(mccs::POWER, value).map(|_| ())
}

pub fn muted(v: &dyn Vcp) -> Result<bool> {
    Ok(get_choice(v, Choice::Mute)? == "muteOn")
}

pub fn set_mute(v: &dyn Vcp, on: bool) -> Result<bool> {
    set_choice(v, Choice::Mute, if on { "muteOn" } else { "muteOff" })?;
    Ok(on)
}

/// A pretend display for tests and the tray's demo mode. It has the habits of real
/// ones: in Movie mode it ignores another colour preset, and it comes back on with the
/// brightness it has [`stored`](FakeDisplay::STORED), not the one set over DDC/CI.
pub struct FakeDisplay {
    caps: String,
    values: Mutex<BTreeMap<u8, (u32, u32)>>,
    /// Commands fail while set, like a monitor that stopped answering.
    pub offline: std::sync::atomic::AtomicBool,
    /// Every write, in order.
    pub writes: Mutex<Vec<(u8, u32)>>,
    /// How long each command takes. Real monitors need 50 to 150 ms.
    pub delay: Duration,
    pub maker: Maker,
}

impl FakeDisplay {
    /// The brightness it comes back on with.
    pub const STORED: u32 = 45;

    /// A monitor with brightness, contrast, gains, volume, mute, colour presets,
    /// display modes, inputs and power, at mid values.
    pub fn new() -> FakeDisplay {
        let caps = "(prot(monitor)type(LCD)model(DEMO27)vcp(02 10 12 14(01 05 08 0B) 16 18 1A 60(0F 11 12 1B) 62 87 8D(01 02) D6(01 04) DC(00 03 05 0B 0C))mccs_ver(2.2))";
        let values = [
            (mccs::BRIGHTNESS, (70, 100)),
            (mccs::CONTRAST, (75, 100)),
            (mccs::COLOR_PRESET, (0x05, 0x0D)),
            (mccs::RED_GAIN, (50, 100)),
            (mccs::GREEN_GAIN, (50, 100)),
            (mccs::BLUE_GAIN, (48, 100)),
            (mccs::INPUT, (0x0F, 0x1B)),
            (mccs::VOLUME, (30, 100)),
            (mccs::SHARPNESS, (5, 10)),
            (mccs::MUTE, (0x02, 0x02)),
            (mccs::POWER, (0x01, 0x05)),
            (mccs::DISPLAY_MODE, (0x00, 0x05)),
        ];
        FakeDisplay::with(caps, &values)
    }

    /// A laptop's own screen: brightness and nothing else.
    pub fn laptop() -> FakeDisplay {
        FakeDisplay::with("(vcp(10))", &[(mccs::BRIGHTNESS, (60, 100))])
    }

    fn with(caps: &str, values: &[(u8, (u32, u32))]) -> FakeDisplay {
        FakeDisplay {
            caps: caps.into(),
            values: Mutex::new(values.iter().copied().collect()),
            offline: false.into(),
            writes: Mutex::new(Vec::new()),
            delay: Duration::ZERO,
            maker: Maker::Other,
        }
    }

    fn check(&self) -> Result<()> {
        std::thread::sleep(self.delay);
        if self.offline.load(std::sync::atomic::Ordering::Relaxed) {
            return Err(Error::Ddc { display: "fake".into(), message: "no reply".into() });
        }
        Ok(())
    }
}

impl Default for FakeDisplay {
    fn default() -> FakeDisplay {
        FakeDisplay::new()
    }
}

impl Vcp for FakeDisplay {
    fn maker(&self) -> Maker {
        self.maker
    }

    fn get(&self, code: u8) -> Result<(u32, u32)> {
        self.check()?;
        self.values.lock().unwrap().get(&code).copied().ok_or_else(|| unsupported(mccs::code_name(code)))
    }

    fn set(&self, code: u8, value: u32) -> Result<u32> {
        self.check()?;
        let mut values = self.values.lock().unwrap();
        let had = values.get(&code).ok_or_else(|| unsupported(mccs::code_name(code)))?.0;
        self.writes.lock().unwrap().push((code, value));
        let movie = values.get(&mccs::DISPLAY_MODE).is_some_and(|m| m.0 == 3);
        if code == mccs::COLOR_PRESET && movie {
            return Ok(value);
        }
        values.entry(code).and_modify(|e| e.0 = value);
        if code == mccs::POWER && value == 1 && had != 1 {
            values.entry(mccs::BRIGHTNESS).and_modify(|b| b.0 = FakeDisplay::STORED);
        }
        Ok(value)
    }

    fn capabilities(&self) -> Result<String> {
        self.check()?;
        Ok(self.caps.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::DdcEntry;
    use crate::Monitor;

    fn info(id: &str, model: &str) -> Info {
        Info { id: id.into(), name: String::new(), model: model.into(), link: Link::Ddc }
    }

    #[test]
    fn ids_come_from_the_device_path() {
        let p = r"\\?\DISPLAY#DEL41B8#5&1a2b3c&0&UID4353#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}";
        assert_eq!(id_from_path(p), "DEL41B8#5&1a2b3c&0&UID4353");
        assert_eq!(id_from_path("odd"), "odd");
    }

    #[test]
    fn names_are_valid_and_unique() {
        assert_eq!(clean_name("DELL U2723QE"), "DELL U2723QE");
        assert_eq!(clean_name("  LG (HDR) 4K! "), "LG HDR 4K");
        assert_eq!(clean_name(""), "Display");
        assert_eq!(clean_name("All"), "Display");
        assert_eq!(clean_name(&"x".repeat(40)).len(), 28);

        let mut cfg = Config::default();
        cfg.monitors.push(Monitor::new("Display", "192.0.2.10"));
        let named = name_displays(
            vec![info("A", "DELL U27"), info("B", "DELL U27"), info("C", ""), info("D", "dell u27")],
            &cfg,
        );
        let names: Vec<&str> = named.iter().map(|i| i.name.as_str()).collect();
        assert_eq!(names, ["DELL U27", "DELL U27 2", "Display 2", "dell u27 3"]);
        for n in names {
            check_name(n).unwrap();
        }
    }

    #[test]
    fn a_laptop_screen_is_called_that_whatever_its_model() {
        let panel = Info { link: Link::Panel, ..info("BOE0001#1", "BOE0001") };
        let mut cfg = Config::default();
        assert_eq!(name_displays(vec![panel.clone()], &cfg)[0].name, "Laptop screen");
        check_name(LAPTOP).unwrap();
        // It is renamed and hidden like a DDC/CI monitor.
        cfg.ddc.push(DdcEntry { id: "BOE0001#1".into(), name: "Built in".into(), hide: false });
        assert_eq!(name_displays(vec![panel.clone()], &cfg)[0].name, "Built in");
        cfg.ddc[0].hide = true;
        assert!(name_displays(vec![panel], &cfg).is_empty());
    }

    #[test]
    fn the_config_renames_and_hides() {
        let mut cfg = Config::default();
        cfg.ddc.push(DdcEntry { id: "B".into(), name: "DELL U27".into(), hide: false });
        cfg.ddc.push(DdcEntry { id: "C".into(), name: String::new(), hide: true });
        let named = name_displays(vec![info("A", "DELL U27"), info("B", "Other"), info("C", "Hidden")], &cfg);
        let names: Vec<(&str, &str)> = named.iter().map(|i| (i.id.as_str(), i.name.as_str())).collect();
        // B keeps the name chosen for it; A's model name has to make way.
        assert_eq!(names, [("A", "DELL U27 2"), ("B", "DELL U27")]);
    }

    #[test]
    fn brightness_is_always_a_setting() {
        assert_eq!(settings_of(&Caps::default()), [Setting::Backlight]);
        assert_eq!(settings_of(&Caps::parse("(vcp(12 62))")), [Setting::Backlight, Setting::Contrast, Setting::Volume]);
        assert_eq!(settings_of(&Caps::parse("(vcp(10 12))")), [Setting::Backlight, Setting::Contrast]);
    }

    #[test]
    fn only_a_missing_monitor_is_not_asked_again() {
        // What the Samsung monitors give.
        assert!(nobody_there(HRESULT(0xC0262582_u32 as i32)));
        // A garbled reply: the wrong checksum.
        assert!(!nobody_there(HRESULT(0xC026258B_u32 as i32)));
        assert!(!nobody_there(HRESULT(0)));
    }

    #[test]
    fn typed_access_on_a_fake_display() {
        let d = FakeDisplay::new();
        assert_eq!(get_level(&d, Setting::Backlight).unwrap(), (70, (0, 100)));
        assert_eq!(set_level(&d, Setting::Backlight, settings::Target::Abs(140), 140, (0, 100)).unwrap(), 100);
        assert_eq!(get_level(&d, Setting::Sharpness).unwrap(), (5, (0, 10)));
        assert!(matches!(get_level(&d, Setting::Shadow), Err(Error::Unsupported(_))));
        assert_eq!(get_choice(&d, Choice::Input).unwrap(), "DP1");
        assert_eq!(set_choice(&d, Choice::Input, "hdmi 1").unwrap(), "HDMI1");
        assert_eq!(get_choice(&d, Choice::Input).unwrap(), "HDMI1");
        assert!(set_choice(&d, Choice::Input, "Thunderbolt").is_err());
        assert!(!muted(&d).unwrap());
        assert!(set_mute(&d, true).unwrap() && muted(&d).unwrap());
        let caps = Caps::parse(&d.capabilities().unwrap());
        set_power(&d, false, &caps).unwrap();
        assert_eq!(get_choice(&d, Choice::Power).unwrap(), "powerOff");
        assert_eq!(d.writes.lock().unwrap().last(), Some(&(mccs::POWER, 4)));
        d.offline.store(true, std::sync::atomic::Ordering::Relaxed);
        assert!(get_level(&d, Setting::Backlight).unwrap_err().is_offline());
    }

    #[test]
    fn a_change_the_monitor_ignores_is_reported() {
        let d = FakeDisplay::new();
        assert_eq!(set_choice(&d, Choice::ColorTone, "sRGB").unwrap(), "sRGB");
        assert_eq!(set_choice(&d, Choice::PictureMode, "Movie").unwrap(), "Movie");
        let e = set_choice(&d, Choice::ColorTone, "6500K").unwrap_err();
        assert!(matches!(&e, Error::Kept { kept, .. } if kept == "sRGB"), "{e}");
        assert!(!e.is_offline() && e.to_string().contains("HDR setting"));
        // The one it has already is no change.
        assert_eq!(set_choice(&d, Choice::ColorTone, "sRGB").unwrap(), "sRGB");
    }

    #[test]
    fn a_slow_or_unreadable_change_is_not_a_refusal() {
        /// Says it has the old value for the first few reads, or can't be read.
        struct Slow(Mutex<Vec<Option<u32>>>);
        impl Vcp for Slow {
            fn get(&self, _: u8) -> Result<(u32, u32)> {
                self.0.lock().unwrap().remove(0).map(|v| (v, 0)).ok_or_else(|| Error::Other("garbled".into()))
            }
            fn set(&self, _: u8, value: u32) -> Result<u32> {
                Ok(value)
            }
            fn capabilities(&self) -> Result<String> {
                Ok(String::new())
            }
        }
        // 0xFF05: other bits in the high byte.
        for reads in [vec![Some(1), Some(0xFF05)], vec![None, Some(1), Some(5)], vec![None, None, None]] {
            let d = Slow(Mutex::new(reads.clone()));
            assert_eq!(set_choice(&d, Choice::ColorTone, "6500K").unwrap(), "6500K", "{reads:?}");
        }
    }

    #[test]
    fn retries_until_one_succeeds() {
        let mut n = 0;
        let r: Result<u32> = retry(3, || {
            n += 1;
            if n < 3 {
                Err(Error::Other("flaky".into()))
            } else {
                Ok(n)
            }
        });
        assert_eq!(r.unwrap(), 3);
        let mut n = 0;
        let r: Result<()> = retry(2, || {
            n += 1;
            Err(Error::Other("dead".into()))
        });
        assert!(r.is_err() && n == 2);
    }
}
