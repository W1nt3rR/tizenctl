//! Application state and the hidden main window (tray icon, hotkeys, timers, power events).

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::time::{Duration, Instant, SystemTime};

use tizen_core::config::{self, Config, FollowPower};
use tizen_core::discovery::{self, Found, Sweep};
use tizen_core::probe::display_choice;
use tizen_core::schedule::Runner;
use tizen_core::{autostart, update, Choice, Setting, Target};
use windows::core::{w, HSTRING, PCWSTR};
use windows::Win32::Foundation::{HANDLE, HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::System::Power::{
    RegisterPowerSettingNotification, UnregisterPowerSettingNotification, HPOWERNOTIFY, POWERBROADCAST_SETTING,
};
use windows::Win32::System::SystemServices::GUID_CONSOLE_DISPLAY_STATE;
use windows::Win32::UI::HiDpi::{GetDpiForSystem, GetSystemMetricsForDpi};
use windows::Win32::UI::Input::KeyboardAndMouse::{RegisterHotKey, UnregisterHotKey};
use windows::Win32::UI::Shell::{
    ShellExecuteW, Shell_NotifyIconW, NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_SHOWTIP, NIF_TIP, NIIF_INFO, NIIF_WARNING,
    NIM_ADD, NIM_DELETE, NIM_MODIFY, NIM_SETVERSION, NOTIFYICONDATAW, NOTIFYICON_VERSION_4, NOTIFY_ICON_INFOTIP_FLAGS,
};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::flyout::Flyout;
use crate::gfx::Gfx;
use crate::osd::Osd;
use crate::theme::Theme;
use crate::updater::{self, Updater};
use crate::worker::{Event, Job, Message, Worker};
use crate::{hotkeys, icon, log};

pub const WM_APP_TRAY: u32 = WM_APP + 1;
pub const WM_APP_WORKER: u32 = WM_APP + 2;
pub const WM_APP_SHOW: u32 = WM_APP + 3;
pub const WM_APP_DISCOVERED: u32 = WM_APP + 4;
/// From `tizenctl update` after it replaced this exe (WM_APP + 5).
pub const WM_APP_RESTART: u32 = update::WM_TRAY_RESTART;
pub const WM_APP_UPDATE: u32 = WM_APP + 6;
const _: () = assert!(WM_APP_RESTART > WM_APP_DISCOVERED && WM_APP_RESTART < WM_APP_UPDATE);
/// The installer and `tizenctl update` find the tray app by this class
/// (`update::TRAY_WINDOW_CLASS`).
pub const MAIN_CLASS: PCWSTR = w!("TizenCtlTrayMain");

const TRAY_ID: u32 = 1;
const HOTKEY_UP: i32 = 1;
const HOTKEY_DOWN: i32 = 2;
const TIMER_SCHEDULE: usize = 1;
const TIMER_CONFIG: usize = 2;
const TIMER_REFRESH: usize = 3;
const TIMER_UPDATE: usize = 4;

/// Background rediscovery (SSDP only) while a monitor is offline: first after this
/// long, then backing off to the maximum while nothing turns up.
const DISCOVERY_MIN: Duration = Duration::from_secs(5 * 60);
const DISCOVERY_MAX: Duration = Duration::from_secs(60 * 60);

const NIN_SELECT: u32 = WM_USER;
const NIN_KEYSELECT: u32 = WM_USER + 1;
const NIN_BALLOONUSERCLICK: u32 = WM_USER + 5;

/// Colour tones the G70D accepted when probed. "Natural" reads back as "9" but cannot be set over IP.
const DEFAULT_COLOR_TONES: &[&str] = &["Standard", "Cool", "Warm1", "Warm2"];

#[derive(Debug, Clone, Default)]
pub struct MonState {
    pub name: String,
    pub values: HashMap<Setting, i64>,
    pub online: Option<bool>,
    pub offline_since: Option<Instant>,
    pub power: Option<String>,
    pub input: Option<String>,
    pub picture_mode: Option<String>,
    pub color_tone: Option<String>,
    pub mute: Option<bool>,
    pub energy_saving: Option<String>,
    pub error: Option<String>,
    pub needs_pair: bool,
    pub pair_warned: bool,
}

impl MonState {
    pub fn usable(&self) -> bool {
        self.online != Some(false) && !self.needs_pair
    }
}

#[derive(Debug, Clone)]
enum MenuAction {
    Open,
    Refresh,
    ToggleLink,
    ToggleSchedule,
    PauseSchedule,
    ResumeSchedule,
    Follow(FollowPower),
    Autostart,
    Setup,
    OpenConfig,
    OpenLog,
    Quit,
    AllOn,
    AllOff,
    PowerOn(usize),
    PowerOff(usize),
    Reboot(usize),
    MuteToggle(usize),
    Repair(usize),
    Choose(usize, Choice, String),
    Update,
    CheckUpdates,
    ToggleCheckUpdates,
    ReleaseNotes,
}

/// What the balloon click should do.
#[derive(Clone, Copy, PartialEq)]
pub enum BalloonAction {
    None,
    Setup,
    Repair(usize),
    /// Open the panel, which shows the "Update and restart" banner.
    Update,
}

pub struct App {
    pub hwnd: HWND,
    pub gfx: Gfx,
    pub cfg: RefCell<Config>,
    cfg_stamp: Cell<Option<SystemTime>>,
    cfg_error_stamp: Cell<Option<SystemTime>>,
    pub mons: RefCell<Vec<MonState>>,
    workers: RefCell<Vec<Worker>>,
    generation: Cell<u32>,
    pub theme: Cell<Theme>,
    icon: Cell<HICON>,
    taskbar_created: u32,
    runner: RefCell<Runner>,
    pub flyout: Flyout,
    pub osd: Osd,
    power_notify: Cell<Option<HPOWERNOTIFY>>,
    display_events_seen: Cell<u32>,
    last_discovery: Cell<Option<Instant>>,
    discovery_interval: Cell<Duration>,
    discovering: Cell<bool>,
    pub hotkey_problem: RefCell<Option<String>>,
    menu_actions: RefCell<HashMap<u32, MenuAction>>,
    balloon: Cell<BalloonAction>,
    pub updater: Updater,
}

thread_local! {
    static APP: Cell<Option<&'static App>> = const { Cell::new(None) };
}

pub fn app() -> Option<&'static App> {
    APP.with(|a| a.get())
}

pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn copy_into(dst: &mut [u16], s: &str) {
    let w: Vec<u16> = s.encode_utf16().take(dst.len() - 1).collect();
    dst[..w.len()].copy_from_slice(&w);
    dst[w.len()] = 0;
}

pub fn lo_word(v: isize) -> u32 {
    (v as usize & 0xFFFF) as u32
}

fn config_mtime() -> Option<SystemTime> {
    std::fs::metadata(config::path()).and_then(|m| m.modified()).ok()
}

impl App {
    pub fn init(hwnd: HWND, cfg: Config, cfg_error: Option<String>) -> &'static App {
        let gfx = Gfx::new().expect("Direct2D is unavailable");
        let theme = Theme::current();
        let app: &'static App = Box::leak(Box::new(App {
            hwnd,
            gfx,
            cfg: RefCell::new(cfg),
            cfg_stamp: Cell::new(config_mtime()),
            cfg_error_stamp: Cell::new(None),
            mons: RefCell::new(Vec::new()),
            workers: RefCell::new(Vec::new()),
            generation: Cell::new(0),
            theme: Cell::new(theme),
            icon: Cell::new(HICON::default()),
            taskbar_created: unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) },
            runner: RefCell::new(Runner::default()),
            flyout: Flyout::default(),
            osd: Osd::default(),
            power_notify: Cell::new(None),
            display_events_seen: Cell::new(0),
            last_discovery: Cell::new(None),
            discovery_interval: Cell::new(DISCOVERY_MIN),
            discovering: Cell::new(false),
            hotkey_problem: RefCell::new(None),
            menu_actions: RefCell::new(HashMap::new()),
            balloon: Cell::new(BalloonAction::None),
            updater: Updater::default(),
        }));
        APP.with(|a| a.set(Some(app)));

        app.flyout.create();
        app.osd.create();
        app.update_icon();
        app.add_tray_icon();
        app.apply_config();
        unsafe {
            SetTimer(Some(hwnd), TIMER_SCHEDULE, 30_000, None);
            SetTimer(Some(hwnd), TIMER_CONFIG, 2_000, None);
            SetTimer(Some(hwnd), TIMER_REFRESH, 60_000, None);
            SetTimer(Some(hwnd), TIMER_UPDATE, updater::FIRST_TICK_MS, None);
        }
        update::cleanup();
        if let Some(e) = cfg_error {
            app.notify("Config file has an error", &e, true, BalloonAction::None);
        } else if app.cfg.borrow().monitors.is_empty() {
            app.notify(
                "No monitors set up yet",
                "Click here to find and pair your Samsung monitors.",
                false,
                BalloonAction::Setup,
            );
        }
        log!("started with {} monitor(s)", app.cfg.borrow().monitors.len());
        app
    }

    // ---------- config ----------

    /// (Re)starts workers, hotkeys and power hooks from the current config.
    fn apply_config(&self) {
        let cfg = self.cfg.borrow().clone();
        // Workers
        let gen = self.generation.get() + 1;
        self.generation.set(gen);
        for w in self.workers.borrow_mut().drain(..) {
            w.stop();
        }
        {
            let old = self.mons.borrow().clone();
            let mut mons = self.mons.borrow_mut();
            mons.clear();
            for m in &cfg.monitors {
                let mut st = old.iter().find(|o| o.name.eq_ignore_ascii_case(&m.name)).cloned().unwrap_or_default();
                st.name = m.name.clone();
                st.needs_pair = !m.is_paired();
                st.pair_warned = st.needs_pair;
                mons.push(st);
            }
        }
        {
            let mut workers = self.workers.borrow_mut();
            for (i, m) in cfg.monitors.iter().enumerate() {
                let w = Worker::spawn(m.clone(), i, gen, self.hwnd);
                w.job(Job::RefreshFull);
                workers.push(w);
            }
        }
        self.register_hotkeys(&cfg);
        self.register_power(&cfg);
        self.runner.borrow_mut().reset();
        self.flyout.tab_clamp(cfg.monitors.len());
        self.update_tooltip();
        self.flyout.relayout();
    }

    fn check_config_file(&self) {
        let stamp = config_mtime();
        if stamp == self.cfg_stamp.get() {
            return;
        }
        self.cfg_stamp.set(stamp);
        match Config::load() {
            Ok(c) => {
                if c != *self.cfg.borrow() {
                    log!("config reloaded");
                    *self.cfg.borrow_mut() = c;
                    self.apply_config();
                }
            }
            Err(e) => {
                if self.cfg_error_stamp.get() != stamp {
                    self.cfg_error_stamp.set(stamp);
                    log!("config error: {e}");
                    self.notify("Config file has an error", &e.to_string(), true, BalloonAction::None);
                }
            }
        }
    }

    /// Applies a change made from the UI. `f` is applied to the file as it is on disk
    /// now, so edits made there (or by the CLI) since the last reload are kept, and a
    /// file that does not parse is never overwritten. If saving fails, the change
    /// still applies to the running app. `f` runs twice, so it must set values, not
    /// toggle them. Returns true if the config was reloaded and re-applied.
    fn update_config(&self, f: impl Fn(&mut Config)) -> bool {
        match Config::update(|c| {
            f(c);
            Ok(())
        }) {
            Ok((fresh, ())) => {
                self.cfg_stamp.set(config_mtime());
                let mut expected = self.cfg.borrow().clone();
                f(&mut expected);
                let changed_on_disk = expected != fresh;
                *self.cfg.borrow_mut() = fresh;
                if changed_on_disk {
                    log!("config had changed on disk; reloaded");
                    self.apply_config();
                }
                changed_on_disk
            }
            Err(e) => {
                log!("saving config failed: {e}");
                f(&mut self.cfg.borrow_mut());
                self.notify("Change not saved to the config file", &format!("{e}"), true, BalloonAction::None);
                false
            }
        }
    }

    // ---------- tray icon ----------

    fn nid(&self) -> NOTIFYICONDATAW {
        NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.hwnd,
            uID: TRAY_ID,
            ..Default::default()
        }
    }

    fn add_tray_icon(&self) {
        let mut nid = self.nid();
        nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP | NIF_SHOWTIP;
        nid.uCallbackMessage = WM_APP_TRAY;
        nid.hIcon = self.icon.get();
        copy_into(&mut nid.szTip, "Monitor brightness");
        unsafe {
            let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
            let _ = Shell_NotifyIconW(NIM_ADD, &nid);
            nid.Anonymous.uVersion = NOTIFYICON_VERSION_4;
            let _ = Shell_NotifyIconW(NIM_SETVERSION, &nid);
        }
        self.update_tooltip();
    }

    pub fn remove_tray_icon(&self) {
        let nid = self.nid();
        unsafe {
            let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
        }
    }

    fn update_icon(&self) {
        let theme = Theme::current();
        self.theme.set(theme);
        let size = unsafe { GetSystemMetricsForDpi(SM_CXSMICON, GetDpiForSystem()) };
        let dim = {
            let mons = self.mons.borrow();
            let vals: Vec<i64> = mons.iter().filter_map(|m| m.values.get(&Setting::Backlight).copied()).collect();
            !vals.is_empty() && vals.iter().all(|v| *v < 17)
        };
        if let Some(h) = icon::sun(size, theme.taskbar_dark, dim) {
            let old = self.icon.replace(h);
            let mut nid = self.nid();
            nid.uFlags = NIF_ICON;
            nid.hIcon = h;
            unsafe {
                let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
                if !old.is_invalid() {
                    let _ = DestroyIcon(old);
                }
            }
        }
    }

    fn update_tooltip(&self) {
        let text = {
            let mons = self.mons.borrow();
            let parts: Vec<String> = mons
                .iter()
                .map(|m| {
                    let v = if m.needs_pair {
                        "not paired".to_string()
                    } else if m.online == Some(false) {
                        "offline".to_string()
                    } else {
                        m.values.get(&Setting::Backlight).map(|v| v.to_string()).unwrap_or_else(|| "…".into())
                    };
                    format!("{} {v}", m.name)
                })
                .collect();
            if parts.is_empty() {
                "Monitor brightness: no monitors set up".to_string()
            } else {
                format!("Monitor brightness\n{}", parts.join(" · "))
            }
        };
        let mut nid = self.nid();
        nid.uFlags = NIF_TIP | NIF_SHOWTIP;
        copy_into(&mut nid.szTip, &text);
        unsafe {
            let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
        }
        // The dim/bright icon follows the values.
        self.update_icon_if_needed();
    }

    fn update_icon_if_needed(&self) {
        // Cheap enough to just rebuild; icons are tiny.
        thread_local!(static LAST: Cell<Option<bool>> = const { Cell::new(None) });
        let dim = {
            let mons = self.mons.borrow();
            let vals: Vec<i64> = mons.iter().filter_map(|m| m.values.get(&Setting::Backlight).copied()).collect();
            !vals.is_empty() && vals.iter().all(|v| *v < 17)
        };
        if LAST.with(|l| l.replace(Some(dim))) != Some(dim) {
            self.update_icon();
        }
    }

    pub fn notify(&self, title: &str, text: &str, warning: bool, action: BalloonAction) {
        self.balloon.set(action);
        let mut nid = self.nid();
        nid.uFlags = NIF_INFO;
        copy_into(&mut nid.szInfoTitle, title);
        copy_into(&mut nid.szInfo, text);
        nid.dwInfoFlags = if warning { NIIF_WARNING } else { NIIF_INFO } | NOTIFY_ICON_INFOTIP_FLAGS(0);
        unsafe {
            let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
        }
    }

    pub fn icon_rect(&self) -> Option<windows::Win32::Foundation::RECT> {
        use windows::Win32::UI::Shell::{Shell_NotifyIconGetRect, NOTIFYICONIDENTIFIER};
        let id = NOTIFYICONIDENTIFIER {
            cbSize: std::mem::size_of::<NOTIFYICONIDENTIFIER>() as u32,
            hWnd: self.hwnd,
            uID: TRAY_ID,
            ..Default::default()
        };
        unsafe { Shell_NotifyIconGetRect(&id).ok() }
    }

    // ---------- hotkeys ----------

    fn register_hotkeys(&self, cfg: &Config) {
        let mut problems = Vec::new();
        for (id, spec) in [(HOTKEY_UP, &cfg.general.hotkey_up), (HOTKEY_DOWN, &cfg.general.hotkey_down)] {
            unsafe {
                let _ = UnregisterHotKey(Some(self.hwnd), id);
            }
            if spec.trim().is_empty() {
                continue;
            }
            match hotkeys::parse(spec) {
                Ok(hk) => {
                    // No MOD_NOREPEAT: holding the keys repeats, and the worker coalesces.
                    if unsafe { RegisterHotKey(Some(self.hwnd), id, hk.mods, hk.vk) }.is_err() {
                        problems.push(format!("{spec} is already used by another app"));
                    }
                }
                Err(e) => problems.push(e),
            }
        }
        let p = (!problems.is_empty()).then(|| problems.join("; "));
        if let Some(p) = &p {
            log!("hotkeys: {p}");
        }
        *self.hotkey_problem.borrow_mut() = p;
    }

    fn on_hotkey(&self, id: i32) {
        let step = self.cfg.borrow().general.step.saturating_abs().max(1);
        let delta = if id == HOTKEY_UP { step } else { -step };
        self.adjust_all(Setting::Backlight, delta);
        if self.cfg.borrow().general.show_indicator && !self.flyout.is_visible() {
            self.osd.show();
        }
    }

    // ---------- changing values ----------

    /// Relative change on every usable monitor (hotkeys, wheel).
    pub fn adjust_all(&self, s: Setting, delta: i64) {
        let n = self.mons.borrow().len();
        for i in 0..n {
            self.adjust(i, s, delta);
        }
    }

    pub fn adjust(&self, i: usize, s: Setting, delta: i64) {
        {
            let mut mons = self.mons.borrow_mut();
            let Some(m) = mons.get_mut(i) else { return };
            if m.needs_pair {
                return;
            }
            // Optimistic display only; the worker applies the step to the monitor's
            // real current value and reports back. A monitor marked offline still gets
            // the step: it may be back (switched on with its own button, or one request
            // timed out), and a success marks it online again.
            if m.online != Some(false) {
                if let Some(v) = m.values.get(&s).copied() {
                    m.values.insert(s, s.step(v, delta));
                }
            }
        }
        if let Some(w) = self.workers.borrow().get(i) {
            w.set(s, Target::Rel(delta));
        }
        self.after_user_change(i, s);
    }

    /// Absolute value from a slider. With linking, backlight moves on every monitor.
    pub fn set_value(&self, i: usize, s: Setting, v: i64) {
        let v = s.clamp(v);
        let targets: Vec<usize> = if s == Setting::Backlight && self.cfg.borrow().general.link {
            (0..self.mons.borrow().len()).filter(|&j| self.mons.borrow()[j].usable() || j == i).collect()
        } else {
            vec![i]
        };
        for j in targets {
            let changed = {
                let mut mons = self.mons.borrow_mut();
                let m = &mut mons[j];
                m.values.insert(s, v) != Some(v)
            };
            if changed {
                if let Some(w) = self.workers.borrow().get(j) {
                    w.set(s, Target::Abs(v));
                }
                self.after_user_change(j, s);
            }
        }
    }

    fn after_user_change(&self, i: usize, s: Setting) {
        if s == Setting::Backlight {
            let name = self.mons.borrow()[i].name.clone();
            let cfg = self.cfg.borrow();
            if cfg.schedule.enabled && !cfg.schedule.entries.is_empty() {
                let loc = location(&cfg);
                self.runner.borrow_mut().manual_change(&cfg.schedule, &chrono::Local::now(), loc, &name);
            }
        }
        self.update_tooltip();
        self.flyout.invalidate();
        self.osd.refresh();
    }

    pub fn job(&self, i: usize, j: Job) {
        if let Some(w) = self.workers.borrow().get(i) {
            w.job(j);
        }
    }

    pub fn refresh_all(&self, full: bool) {
        for w in self.workers.borrow().iter() {
            w.job(if full { Job::RefreshFull } else { Job::RefreshQuick });
        }
    }

    pub fn toggle_link(&self) {
        let link = !self.cfg.borrow().general.link;
        self.update_config(|c| c.general.link = link);
        self.flyout.invalidate();
    }

    // ---------- worker results ----------

    fn on_worker(&self, msg: Message) {
        if msg.generation != self.generation.get() {
            return;
        }
        let i = msg.index;
        let mut warn_pair = None;
        let mut came_back = false;
        let mut retry_schedule = None;
        {
            let mut mons = self.mons.borrow_mut();
            let Some(m) = mons.get_mut(i) else { return };
            let ok = !matches!(msg.event, Event::Error { .. });
            if ok {
                if m.online == Some(false) {
                    log!("{}: back online", m.name);
                    came_back = true;
                }
                m.online = Some(true);
                m.offline_since = None;
                m.error = None;
                m.needs_pair = false;
                m.pair_warned = false;
            }
            match msg.event {
                Event::Snapshot(s) => {
                    for (k, v) in s.values {
                        m.values.insert(k, v);
                    }
                    m.power = s.power;
                    m.input = s.input;
                    m.picture_mode = s.picture_mode;
                    m.color_tone = s.color_tone;
                    m.mute = s.mute;
                    m.energy_saving = s.energy_saving;
                }
                Event::Value(s, v) => {
                    m.values.insert(s, v);
                }
                Event::Choice(c, v) => match c {
                    Choice::Input => m.input = Some(v),
                    Choice::PictureMode => m.picture_mode = Some(v),
                    Choice::ColorTone => m.color_tone = Some(v),
                    Choice::Power => m.power = Some(v),
                    Choice::Mute => m.mute = Some(v == "muteOn"),
                    Choice::EnergySaving => m.energy_saving = Some(v),
                },
                Event::Mute(on) => m.mute = Some(on),
                Event::PowerDone(p) => m.power = Some(p),
                Event::Error { what, err, offline, unauthorized, refused } => {
                    // The schedule marks a value applied when it sends it. Unless the
                    // monitor refused it outright, let the next tick send it again.
                    if what == Setting::Backlight.name() && !refused {
                        retry_schedule = Some(m.name.clone());
                    }
                    if offline {
                        if m.online != Some(false) {
                            log!("{}: offline ({err})", m.name);
                            m.offline_since = Some(Instant::now());
                        }
                        m.online = Some(false);
                    } else if unauthorized {
                        m.needs_pair = true;
                        if !m.pair_warned {
                            m.pair_warned = true;
                            warn_pair = Some(m.name.clone());
                        }
                    } else {
                        log!("{}: {what}: {err}", m.name);
                        m.error = Some(if refused && what == "backlight" && m.energy_saving.as_deref() == Some("On") {
                            "Brightness locked by Energy Saving Solution (turn it off on the monitor)".to_string()
                        } else if refused {
                            format!("{what} refused in the current mode")
                        } else {
                            format!("{what}: {err}")
                        });
                    }
                }
            }
        }
        if let Some(name) = retry_schedule {
            self.runner.borrow_mut().forget(&name);
        }
        if came_back {
            // Power, input and mode may all have changed while it was away.
            self.job(i, Job::RefreshFull);
            self.discovery_interval.set(DISCOVERY_MIN);
        }
        if let Some(name) = warn_pair {
            log!("{name}: token rejected");
            self.notify(
                &format!("{name} needs pairing again"),
                "The monitor rejected the saved token (another app may have paired with it). Click to pair again.",
                true,
                BalloonAction::Repair(i),
            );
        }
        self.update_tooltip();
        // Errors and notes add lines to the panel.
        self.flyout.refit();
        self.osd.refresh();
    }

    // ---------- schedule ----------

    fn schedule_tick(&self) {
        let (due, sched_on) = {
            let cfg = self.cfg.borrow();
            let names: Vec<String> = {
                let mons = self.mons.borrow();
                mons.iter().filter(|m| m.usable()).map(|m| m.name.clone()).collect()
            };
            let loc = location(&cfg);
            (self.runner.borrow_mut().due(&cfg.schedule, &chrono::Local::now(), loc, &names), cfg.schedule.enabled)
        };
        if !sched_on {
            return;
        }
        for (name, v) in due {
            let idx = self.mons.borrow().iter().position(|m| m.name == name);
            if let Some(i) = idx {
                log!("schedule: {name} -> {v}");
                self.mons.borrow_mut()[i].values.insert(Setting::Backlight, v);
                if let Some(w) = self.workers.borrow().get(i) {
                    w.set(Setting::Backlight, Target::Abs(v));
                }
            }
        }
        self.update_tooltip();
        self.flyout.invalidate();
    }

    pub fn schedule_status(&self) -> Option<String> {
        let cfg = self.cfg.borrow();
        if cfg.schedule.entries.is_empty() {
            return None;
        }
        if !cfg.schedule.enabled {
            return Some("Schedule off".into());
        }
        let loc = location(&cfg);
        if cfg.schedule.needs_location() && loc.is_none() {
            return Some("Schedule needs latitude/longitude for sunrise/sunset".into());
        }
        let now = chrono::Local::now();
        let first = self.mons.borrow().first().map(|m| m.name.clone())?;
        let runner = self.runner.borrow();
        let paused: Vec<String> = self
            .mons
            .borrow()
            .iter()
            .filter(|m| runner.is_paused(&m.name, now.timestamp()))
            .map(|m| m.name.clone())
            .collect();
        let plan = cfg.schedule.plan(&now, loc, &first)?;
        let next = plan.next.map(|n| {
            let later = cfg.schedule.plan(&(n + chrono::Duration::seconds(1)), loc, &first).map(|p| p.value);
            format!("next {}{}", n.format("%H:%M"), later.map(|v| format!(" → {v}")).unwrap_or_default())
        });
        let base = if plan.fading { format!("Schedule fading to {}", plan.value) } else { "Schedule on".to_string() };
        Some(match (paused.is_empty(), next) {
            (true, Some(n)) => format!("{base} · {n}"),
            (true, None) => base,
            (false, Some(n)) => format!("Schedule paused · resumes {n}"),
            (false, None) => "Schedule paused".into(),
        })
    }

    // ---------- power following ----------

    fn register_power(&self, cfg: &Config) {
        if let Some(h) = self.power_notify.take() {
            unsafe {
                let _ = UnregisterPowerSettingNotification(h);
            }
        }
        if cfg.general.follow_power == FollowPower::Display {
            self.display_events_seen.set(0);
            let r = unsafe {
                RegisterPowerSettingNotification(
                    HANDLE(self.hwnd.0),
                    &GUID_CONSOLE_DISPLAY_STATE,
                    DEVICE_NOTIFY_WINDOW_HANDLE,
                )
            };
            match r {
                Ok(h) => self.power_notify.set(Some(h)),
                Err(e) => log!("display-state notification failed: {e}"),
            }
        }
    }

    fn power_all(&self, on: bool, why: &str) {
        log!("power {} all monitors ({why})", if on { "on" } else { "off" });
        let wol = self.cfg.borrow().general.wake_on_lan;
        let n = self.workers.borrow().len();
        for i in 0..n {
            self.job(i, if on { Job::PowerOn { wol } } else { Job::PowerOff });
        }
    }

    /// Before sleep there is no time for the worker queue: send directly, in parallel, briefly.
    fn power_off_now(&self) {
        let monitors = self.cfg.borrow().monitors.clone();
        log!("PC suspending: powering monitors off");
        std::thread::scope(|s| {
            for m in &monitors {
                s.spawn(move || {
                    if let Ok(d) = m.device_with_timeout(Duration::from_millis(1500)) {
                        let _ = d.power_off();
                    }
                });
            }
        });
    }

    fn on_power(&self, wp: WPARAM, lp: LPARAM) {
        let follow = self.cfg.borrow().general.follow_power;
        match wp.0 as u32 {
            PBT_APMSUSPEND if follow != FollowPower::Off => self.power_off_now(),
            // Sent for every resume, including unattended ones (scheduled maintenance,
            // wake timers, wake-on-LAN): refresh, but don't light up the monitors.
            PBT_APMRESUMEAUTOMATIC => {
                self.runner.borrow_mut().reset();
                self.refresh_all(true);
            }
            // Sent only when a person woke the PC.
            PBT_APMRESUMESUSPEND if follow != FollowPower::Off => self.power_all(true, "PC resumed by the user"),
            PBT_POWERSETTINGCHANGE if follow == FollowPower::Display => {
                let setting = unsafe { &*(lp.0 as *const POWERBROADCAST_SETTING) };
                if setting.PowerSetting != GUID_CONSOLE_DISPLAY_STATE {
                    return;
                }
                let state = setting.Data[0];
                // The first notification just reports the current state.
                let seen = self.display_events_seen.get();
                self.display_events_seen.set(seen + 1);
                if seen == 0 {
                    return;
                }
                match state {
                    0 => self.power_all(false, "Windows turned displays off"),
                    1 => self.power_all(true, "Windows turned displays on"),
                    _ => {}
                }
            }
            _ => {}
        }
    }

    // ---------- rediscovery when a monitor's IP changes ----------

    fn maybe_rediscover(&self) {
        let stale =
            self.mons.borrow().iter().any(|m| m.offline_since.is_some_and(|t| t.elapsed() > Duration::from_secs(120)));
        let has_duid = self.cfg.borrow().monitors.iter().any(|m| !m.duid.is_empty());
        let recent = self.last_discovery.get().is_some_and(|t| t.elapsed() < self.discovery_interval.get());
        if !stale || !has_duid || recent || self.discovering.get() {
            return;
        }
        self.discovering.set(true);
        self.last_discovery.set(Some(Instant::now()));
        let hwnd_raw = self.hwnd.0 as isize;
        std::thread::spawn(move || {
            // Never sweep the subnet from the background: this also runs on networks
            // that aren't the user's, and can't find a monitor that is simply off.
            let found = Box::new(discovery::discover(Duration::from_millis(2500), Sweep::Never));
            let ptr = Box::into_raw(found);
            let hwnd = HWND(hwnd_raw as *mut _);
            if unsafe { PostMessageW(Some(hwnd), WM_APP_DISCOVERED, WPARAM(0), LPARAM(ptr as isize)) }.is_err() {
                drop(unsafe { Box::from_raw(ptr) });
            }
        });
    }

    fn on_discovered(&self, found: Vec<Found>) {
        self.discovering.set(false);
        let moved = self.cfg.borrow().clone().update_hosts(&found);
        if moved.is_empty() {
            // Most likely the monitor is just off. Ask less often.
            self.discovery_interval.set((self.discovery_interval.get() * 2).min(DISCOVERY_MAX));
            return;
        }
        for m in &moved {
            log!("moved: {m}");
        }
        self.discovery_interval.set(DISCOVERY_MIN);
        if !self.update_config(|c| {
            c.update_hosts(&found);
        }) {
            self.apply_config();
        }
    }

    // ---------- menu ----------

    pub fn show_menu(&self, x: i32, y: i32) {
        self.flyout.hide();
        let Ok(menu) = (unsafe { CreatePopupMenu() }) else { return };
        let mut actions: HashMap<u32, MenuAction> = HashMap::new();
        let mut next_id = 100u32;
        let mut add = |m: HMENU, text: &str, action: MenuAction, checked: bool, enabled: bool| {
            let id = next_id;
            next_id += 1;
            actions.insert(id, action);
            let mut flags = MF_STRING;
            if checked {
                flags |= MF_CHECKED;
            }
            if !enabled {
                flags |= MF_GRAYED;
            }
            let t = wide(text);
            unsafe {
                let _ = AppendMenuW(m, flags, id as usize, PCWSTR(t.as_ptr()));
            }
            id
        };
        let sep = |m: HMENU| unsafe {
            let _ = AppendMenuW(m, MF_SEPARATOR, 0, PCWSTR::null());
        };
        let sub = |parent: HMENU, text: &str, child: HMENU, enabled: bool| {
            let t = wide(text);
            let mut flags = MF_POPUP;
            if !enabled {
                flags |= MF_GRAYED;
            }
            unsafe {
                let _ = AppendMenuW(parent, flags, child.0 as usize, PCWSTR(t.as_ptr()));
            }
        };

        let open_id = add(menu, "Open", MenuAction::Open, false, true);
        if let (Some(v), false) = (self.updater.available(), self.updater.busy()) {
            add(menu, &format!("Update to {v} and restart"), MenuAction::Update, false, true);
        }
        sep(menu);

        let cfg = self.cfg.borrow().clone();
        let mons = self.mons.borrow().clone();
        for (i, (m, st)) in cfg.monitors.iter().zip(mons.iter()).enumerate() {
            let Ok(mm) = (unsafe { CreatePopupMenu() }) else { continue };
            let usable = st.usable();
            let on = st.power.as_deref() == Some("powerOn") && st.online != Some(false);
            add(mm, "Power on", MenuAction::PowerOn(i), false, !on);
            add(mm, "Power off", MenuAction::PowerOff(i), false, usable);
            add(mm, "Restart", MenuAction::Reboot(i), false, usable);
            sep(mm);

            // Input
            if let Ok(im) = unsafe { CreatePopupMenu() } {
                for inp in m.inputs_or_default() {
                    let cur = st.input.as_deref().is_some_and(|c| same_name(c, &inp));
                    add(im, &inp, MenuAction::Choose(i, Choice::Input, inp.clone()), cur, usable);
                }
                sub(
                    mm,
                    &format!("Input{}", st.input.as_deref().map(|v| format!("  ({v})")).unwrap_or_default()),
                    im,
                    usable,
                );
            }
            // Picture mode
            if let Ok(pm) = unsafe { CreatePopupMenu() } {
                let mut modes = m.picture_modes.clone();
                if let Some(c) = &st.picture_mode {
                    if !modes.iter().any(|x| x == c) {
                        modes.insert(0, c.clone());
                    }
                }
                for mode in &modes {
                    let cur = st.picture_mode.as_deref() == Some(mode.as_str());
                    add(pm, mode, MenuAction::Choose(i, Choice::PictureMode, mode.clone()), cur, usable);
                }
                if modes.len() <= 1 {
                    add(pm, "Other modes are locked (Game Mode on?)", MenuAction::Open, false, false);
                }
                sub(
                    mm,
                    &format!(
                        "Picture mode{}",
                        st.picture_mode.as_deref().map(|v| format!("  ({v})")).unwrap_or_default()
                    ),
                    pm,
                    usable,
                );
            }
            // Colour tone
            if let Ok(tm) = unsafe { CreatePopupMenu() } {
                let tones: Vec<String> = if m.color_tones.is_empty() {
                    DEFAULT_COLOR_TONES.iter().map(|s| s.to_string()).collect()
                } else {
                    m.color_tones.clone()
                };
                let cur = st.color_tone.clone();
                if let Some(c) = &cur {
                    if !tones.contains(c) {
                        add(
                            tm,
                            &format!("{} (set on the monitor)", display_choice(Choice::ColorTone, c)),
                            MenuAction::Open,
                            true,
                            false,
                        );
                    }
                }
                for t in &tones {
                    add(
                        tm,
                        &display_choice(Choice::ColorTone, t),
                        MenuAction::Choose(i, Choice::ColorTone, t.clone()),
                        cur.as_deref() == Some(t.as_str()),
                        usable,
                    );
                }
                sub(mm, "Colour tone", tm, usable);
            }
            add(mm, "Mute", MenuAction::MuteToggle(i), st.mute == Some(true), usable);
            sep(mm);
            add(mm, "Pair again…", MenuAction::Repair(i), false, true);

            let label = if st.needs_pair {
                format!("{}  (not paired)", m.name)
            } else if st.online == Some(false) {
                format!("{}  (offline)", m.name)
            } else {
                m.name.clone()
            };
            sub(menu, &label, mm, true);
        }
        if cfg.monitors.len() > 1 {
            if let Ok(am) = unsafe { CreatePopupMenu() } {
                add(am, "Power on", MenuAction::AllOn, false, true);
                add(am, "Power off", MenuAction::AllOff, false, true);
                sub(menu, "All monitors", am, true);
            }
        }
        add(menu, "Link brightness sliders", MenuAction::ToggleLink, cfg.general.link, true);
        add(menu, "Refresh", MenuAction::Refresh, false, !cfg.monitors.is_empty());
        sep(menu);

        let has_sched = !cfg.schedule.entries.is_empty();
        add(
            menu,
            if has_sched { "Schedule" } else { "Schedule (add entries in the config file)" },
            MenuAction::ToggleSchedule,
            cfg.schedule.enabled && has_sched,
            has_sched,
        );
        if has_sched && cfg.schedule.enabled {
            let now = chrono::Local::now().timestamp();
            let any_paused = mons.iter().any(|m| self.runner.borrow().is_paused(&m.name, now));
            if any_paused {
                add(menu, "Resume schedule now", MenuAction::ResumeSchedule, false, true);
            } else {
                add(menu, "Pause schedule until next entry", MenuAction::PauseSchedule, false, true);
            }
        }
        if let Ok(fm) = unsafe { CreatePopupMenu() } {
            let f = cfg.general.follow_power;
            add(fm, "Off", MenuAction::Follow(FollowPower::Off), f == FollowPower::Off, true);
            add(
                fm,
                "When the PC sleeps and wakes",
                MenuAction::Follow(FollowPower::Sleep),
                f == FollowPower::Sleep,
                true,
            );
            add(
                fm,
                "Also when Windows turns displays off",
                MenuAction::Follow(FollowPower::Display),
                f == FollowPower::Display,
                true,
            );
            sub(menu, "Turn monitors off/on with the PC", fm, true);
        }
        add(menu, "Start with Windows", MenuAction::Autostart, autostart::get().is_some(), true);
        sep(menu);
        add(menu, "Set up monitors…", MenuAction::Setup, false, true);
        add(menu, "Open config file", MenuAction::OpenConfig, false, true);
        add(menu, "Open log", MenuAction::OpenLog, false, true);
        if let Ok(um) = unsafe { CreatePopupMenu() } {
            add(um, &self.updater.status(), MenuAction::Open, false, false);
            add(um, "Check for updates now", MenuAction::CheckUpdates, false, !self.updater.busy());
            add(um, "Check automatically", MenuAction::ToggleCheckUpdates, cfg.general.check_updates, true);
            add(um, "Release notes", MenuAction::ReleaseNotes, false, true);
            sub(menu, "Updates", um, true);
        }
        sep(menu);
        add(menu, "Quit", MenuAction::Quit, false, true);

        *self.menu_actions.borrow_mut() = actions;
        unsafe {
            let _ = SetMenuDefaultItem(menu, open_id, 0);
            let _ = SetForegroundWindow(self.hwnd);
            let cmd = TrackPopupMenuEx(menu, (TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_NONOTIFY).0, x, y, self.hwnd, None);
            let _ = PostMessageW(Some(self.hwnd), WM_NULL, WPARAM(0), LPARAM(0));
            let _ = DestroyMenu(menu);
            if cmd.0 != 0 {
                let action = self.menu_actions.borrow().get(&(cmd.0 as u32)).cloned();
                if let Some(a) = action {
                    self.run_action(a);
                }
            }
        }
    }

    fn run_action(&self, a: MenuAction) {
        match a {
            MenuAction::Open => self.flyout.show(),
            MenuAction::Refresh => self.refresh_all(true),
            MenuAction::ToggleLink => self.toggle_link(),
            MenuAction::ToggleSchedule => {
                let on = !self.cfg.borrow().schedule.enabled;
                self.update_config(|c| c.schedule.enabled = on);
                self.runner.borrow_mut().reset();
                self.schedule_tick();
            }
            MenuAction::PauseSchedule => {
                let cfg = self.cfg.borrow();
                let loc = location(&cfg);
                let now = chrono::Local::now();
                for m in self.mons.borrow().iter() {
                    self.runner.borrow_mut().manual_change(&cfg.schedule, &now, loc, &m.name);
                }
                drop(cfg);
                self.flyout.invalidate();
            }
            MenuAction::ResumeSchedule => {
                self.runner.borrow_mut().reset();
                self.schedule_tick();
            }
            MenuAction::Follow(f) => {
                self.update_config(|c| c.general.follow_power = f);
                let cfg = self.cfg.borrow().clone();
                self.register_power(&cfg);
            }
            MenuAction::Autostart => {
                let r = if autostart::get().is_some() {
                    autostart::disable()
                } else {
                    std::env::current_exe()
                        .map_err(|e| tizen_core::Error::Other(e.to_string()))
                        .and_then(|exe| autostart::enable(&autostart::tray_command(&exe)))
                };
                if let Err(e) = r {
                    self.notify("Start with Windows", &e.to_string(), true, BalloonAction::None);
                }
            }
            MenuAction::Setup => run_cli(&["setup"]),
            MenuAction::Repair(i) => {
                let name = self.cfg.borrow().monitors.get(i).map(|m| m.name.clone());
                if let Some(n) = name {
                    run_cli(&["pair", "-m", &n]);
                }
            }
            MenuAction::OpenConfig => {
                if !config::path().exists() {
                    self.update_config(|_| {});
                }
                open_file(&config::path());
            }
            MenuAction::OpenLog => open_file(&log::path()),
            MenuAction::Quit => unsafe {
                let _ = DestroyWindow(self.hwnd);
            },
            MenuAction::AllOn => self.power_all(true, "menu"),
            MenuAction::AllOff => self.power_all(false, "menu"),
            MenuAction::PowerOn(i) => {
                let wol = self.cfg.borrow().general.wake_on_lan;
                self.job(i, Job::PowerOn { wol });
            }
            MenuAction::PowerOff(i) => self.job(i, Job::PowerOff),
            MenuAction::Reboot(i) => self.job(i, Job::Reboot),
            MenuAction::MuteToggle(i) => {
                let m = self.mons.borrow().get(i).and_then(|m| m.mute).unwrap_or(false);
                self.job(i, Job::Mute(!m));
            }
            MenuAction::Choose(i, c, v) => {
                self.job(i, Job::SetChoice(c, v));
                if c == Choice::PictureMode {
                    // Backlight is stored per picture mode: re-read everything after.
                    self.job(i, Job::RefreshFull);
                }
            }
            MenuAction::Update => {
                self.updater.start(self);
                self.flyout.show();
            }
            MenuAction::CheckUpdates => {
                // The panel shows the outcome; Windows may hide the notification.
                self.updater.check(self, true);
                self.flyout.show();
            }
            MenuAction::ToggleCheckUpdates => {
                let on = !self.cfg.borrow().general.check_updates;
                self.update_config(|c| c.general.check_updates = on);
                self.updater.tick(self);
            }
            MenuAction::ReleaseNotes => open_url(&self.updater.page()),
        }
    }

    pub fn repair(&self, i: usize) {
        self.run_action(MenuAction::Repair(i));
    }

    pub fn setup(&self) {
        self.run_action(MenuAction::Setup);
    }

    fn on_balloon_click(&self) {
        match self.balloon.replace(BalloonAction::None) {
            BalloonAction::Setup => run_cli(&["setup"]),
            BalloonAction::Repair(i) => self.run_action(MenuAction::Repair(i)),
            BalloonAction::Update => self.flyout.show(),
            BalloonAction::None => {}
        }
    }

    pub fn shutdown(&self) {
        for w in self.workers.borrow_mut().drain(..) {
            w.stop();
        }
        self.remove_tray_icon();
    }
}

fn same_name(a: &str, b: &str) -> bool {
    let norm = |s: &str| {
        s.chars().filter(|c| !c.is_whitespace() && *c != '-' && *c != '_').collect::<String>().to_ascii_lowercase()
    };
    norm(a) == norm(b)
}

pub fn location(cfg: &Config) -> Option<(f64, f64)> {
    Some((cfg.general.latitude?, cfg.general.longitude?))
}

fn exe_dir() -> std::path::PathBuf {
    std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.to_path_buf())).unwrap_or_default()
}

/// Opens a console running `tizenctl.exe <args>` that stays open afterwards.
fn run_cli(args: &[&str]) {
    let exe = exe_dir().join("tizenctl.exe");
    let quoted: Vec<String> =
        args.iter().map(|a| if a.contains(' ') { format!("\"{a}\"") } else { a.to_string() }).collect();
    let params = format!("/k \"\"{}\" {}\"", exe.display(), quoted.join(" "));
    log!("running: cmd {params}");
    unsafe {
        ShellExecuteW(None, w!("open"), w!("cmd.exe"), &HSTRING::from(params), PCWSTR::null(), SW_SHOWNORMAL);
    }
}

fn open_url(url: &str) {
    unsafe {
        ShellExecuteW(None, w!("open"), &HSTRING::from(url), PCWSTR::null(), PCWSTR::null(), SW_SHOWNORMAL);
    }
}

fn open_file(p: &std::path::Path) {
    unsafe {
        let r = ShellExecuteW(
            None,
            w!("open"),
            &HSTRING::from(p.as_os_str()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        );
        if (r.0 as isize) <= 32 {
            ShellExecuteW(
                None,
                w!("open"),
                w!("notepad.exe"),
                &HSTRING::from(p.as_os_str()),
                PCWSTR::null(),
                SW_SHOWNORMAL,
            );
        }
    }
}

pub extern "system" fn main_wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let Some(app) = app() else { return unsafe { DefWindowProcW(hwnd, msg, wp, lp) } };
    match msg {
        WM_APP_TRAY => {
            let event = lo_word(lp.0);
            match event {
                NIN_SELECT | NIN_KEYSELECT => app.flyout.toggle(),
                WM_CONTEXTMENU => {
                    let x = (wp.0 & 0xFFFF) as i16 as i32;
                    let y = ((wp.0 >> 16) & 0xFFFF) as i16 as i32;
                    app.show_menu(x, y);
                }
                NIN_BALLOONUSERCLICK => app.on_balloon_click(),
                _ => {}
            }
            LRESULT(0)
        }
        WM_APP_WORKER => {
            let msg = unsafe { Box::from_raw(lp.0 as *mut Message) };
            app.on_worker(*msg);
            LRESULT(0)
        }
        WM_APP_DISCOVERED => {
            let found = unsafe { Box::from_raw(lp.0 as *mut Vec<Found>) };
            app.on_discovered(*found);
            LRESULT(0)
        }
        WM_APP_SHOW => {
            app.flyout.show();
            LRESULT(0)
        }
        WM_APP_UPDATE => {
            let ev = unsafe { Box::from_raw(lp.0 as *mut updater::Event) };
            app.updater.on_event(app, *ev);
            LRESULT(0)
        }
        WM_APP_RESTART => {
            log!("restart requested (the exe was updated)");
            app.updater.restart(app);
            LRESULT(0)
        }
        WM_HOTKEY => {
            app.on_hotkey(wp.0 as i32);
            LRESULT(0)
        }
        WM_TIMER => {
            match wp.0 {
                TIMER_SCHEDULE => app.schedule_tick(),
                TIMER_CONFIG => {
                    app.check_config_file();
                    app.maybe_rediscover();
                }
                TIMER_REFRESH => app.refresh_all(false),
                TIMER_UPDATE => {
                    unsafe { SetTimer(Some(hwnd), TIMER_UPDATE, updater::TICK_MS, None) };
                    app.updater.tick(app);
                }
                _ => {}
            }
            LRESULT(0)
        }
        WM_POWERBROADCAST => {
            app.on_power(wp, lp);
            LRESULT(1)
        }
        WM_SETTINGCHANGE => {
            app.update_icon();
            app.flyout.invalidate();
            LRESULT(0)
        }
        WM_DESTROY => {
            app.shutdown();
            unsafe { PostQuitMessage(0) };
            LRESULT(0)
        }
        m if m == app.taskbar_created && m != 0 => {
            app.update_icon();
            app.add_tray_icon();
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
    }
}

/// Screen position of the cursor (for menus opened from the flyout).
pub fn cursor_pos() -> POINT {
    let mut p = POINT::default();
    unsafe {
        let _ = GetCursorPos(&mut p);
    }
    p
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn window_class_matches_the_updater() {
        // The installer script and `tizenctl update` find the running tray app by it.
        assert_eq!(unsafe { MAIN_CLASS.to_string() }.unwrap(), update::TRAY_WINDOW_CLASS);
    }
}
