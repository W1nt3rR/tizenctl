//! Application state and the hidden main window (tray icon, hotkeys, timers, power events).

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use tizen_core::config::{self, Channel, Config, FollowPower};
use tizen_core::ddc::{self, Link, Vcp};
use tizen_core::discovery::{self, Found, Sweep};
use tizen_core::mccs::{self, Caps, Maker};
use tizen_core::probe::display_choice;
use tizen_core::schedule::Runner;
use tizen_core::settings::{self, scale, scale_step, Range};
use tizen_core::{autostart, update, Choice, Setting, Target};
use windows::core::{w, HSTRING, PCWSTR};
use windows::Win32::Foundation::{HANDLE, HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::System::Power::{RegisterPowerSettingNotification, POWERBROADCAST_SETTING};
use windows::Win32::System::SystemServices::GUID_CONSOLE_DISPLAY_STATE;
use windows::Win32::UI::HiDpi::{GetDpiForSystem, GetSystemMetricsForDpi};
use windows::Win32::UI::Input::KeyboardAndMouse::{RegisterHotKey, UnregisterHotKey};
use windows::Win32::UI::Shell::{
    ShellExecuteW, Shell_NotifyIconW, NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_SHOWTIP, NIF_TIP, NIIF_INFO, NIIF_WARNING,
    NIM_ADD, NIM_DELETE, NIM_MODIFY, NIM_SETVERSION, NOTIFYICONDATAW, NOTIFYICON_VERSION_4, NOTIFY_ICON_INFOTIP_FLAGS,
};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::flyout::{Flyout, Knob, Page};
use crate::osd::Osd;
use crate::theme::Theme;
use crate::updater::{self, Updater};
use crate::worker::{Event, Field, Job, Message, SharedVcp, Worker, POWER};
use crate::{bus, hotkeys, icon, log};

pub const WM_APP_TRAY: u32 = WM_APP + 1;
pub const WM_APP_SHOW: u32 = WM_APP + 3;
/// From `tizenctl update` after it replaced this exe (WM_APP + 5).
pub const WM_APP_RESTART: u32 = update::WM_TRAY_RESTART;
const _: () = assert!(WM_APP_RESTART != WM_APP_TRAY && WM_APP_RESTART != WM_APP_SHOW);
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
/// One-shot: look for displays again, after displays changed or the PC woke.
const TIMER_DISPLAYS: usize = 5;
/// One-shot: the tray icon's tooltip is out of date.
const TIMER_TOOLTIP: usize = 6;
/// One-shot: the main page shows the version again, see [`Updater::show_version`].
pub const TIMER_VERSION: usize = 7;
/// Runs while a DDC/CI monitor that just came back is looked at again, see [`SETTLE`].
const TIMER_SETTLE: usize = 8;
/// How long after a change that is. Telling the taskbar takes a while, too long to do
/// at every step of a slider.
const TOOLTIP_DELAY_MS: u32 = 200;
/// The 60 s refresh also looks for displays every this many ticks, for
/// monitors that were off (or had DDC/CI off) at the last look.
const DETECT_EVERY: u32 = 5;
/// Reading what a display has takes seconds and keeps it busy, so after a failure
/// it is not tried again before this.
const CAPS_RETRY: Duration = Duration::from_secs(4 * 60);

/// When to look at a DDC/CI monitor again after it was off or gone. Many forget what was
/// set over DDC/CI then and start with the brightness from their own menu, some only once
/// they have shown a picture for a while.
const SETTLE: [Duration; 3] = [Duration::from_secs(2), Duration::from_secs(6), Duration::from_secs(15)];
/// Displays wake slowly after the PC does or the screens come on.
const WAKING: Duration = Duration::from_secs(5);

/// Background rediscovery (SSDP only) while a monitor is offline: first after this
/// long, then backing off to the maximum while nothing turns up.
const DISCOVERY_MIN: Duration = Duration::from_secs(5 * 60);
const DISCOVERY_MAX: Duration = Duration::from_secs(60 * 60);

const NIN_SELECT: u32 = WM_USER;
const NIN_KEYSELECT: u32 = WM_USER + 1;
const NIN_BALLOONUSERCLICK: u32 = WM_USER + 5;

/// Colour tones the G70D accepted when probed. "Natural" reads back as "9" but cannot be set over IP.
const DEFAULT_COLOR_TONES: &[&str] = &["Standard", "Cool", "Warm1", "Warm2"];

/// How the app talks to a monitor.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Kind {
    /// A Samsung monitor, over IP Control.
    #[default]
    Tizen,
    /// Any other monitor, over DDC/CI.
    Ddc,
    /// A laptop's own screen, through Windows. It only has brightness.
    Panel,
}

impl From<Link> for Kind {
    fn from(l: Link) -> Kind {
        match l {
            Link::Ddc => Kind::Ddc,
            Link::Panel => Kind::Panel,
        }
    }
}

/// What a monitor is in the middle of, which can take a minute.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Doing {
    TurningOn,
    TurningOff,
    Restarting,
}

impl Doing {
    pub fn label(self) -> &'static str {
        match self {
            Doing::TurningOn => "Turning on…",
            Doing::TurningOff => "Turning off…",
            Doing::Restarting => "Restarting…",
        }
    }
}

/// A restarting monitor still answers for a moment, and is given up on after a while.
const RESTART: std::ops::Range<Duration> = Duration::from_secs(15)..Duration::from_secs(120);

/// Something that went wrong, for the panel.
#[derive(Debug, Clone)]
pub struct Problem {
    /// What couldn't be changed. None if the monitor couldn't be read.
    field: Option<Field>,
    text: String,
    at: Instant,
}

#[derive(Debug, Clone, Default)]
pub struct MonState {
    pub name: String,
    pub kind: Kind,
    /// The ranges the monitor reported. Samsung ones use [`Setting::range`].
    pub ranges: HashMap<Setting, Range>,
    /// Not Samsung: the settings it has, in panel order, and the values of its lists
    /// (empty for mute and power, which it has when they are present).
    pub settings: Vec<Setting>,
    pub lists: HashMap<Choice, Vec<String>>,
    maker: Maker,
    pub values: HashMap<Setting, i64>,
    pub online: Option<bool>,
    pub offline_since: Option<Instant>,
    pub power: Option<String>,
    pub input: Option<String>,
    pub picture_mode: Option<String>,
    pub color_tone: Option<String>,
    pub mute: Option<bool>,
    pub energy_saving: Option<String>,
    problem: Option<Problem>,
    pub needs_pair: bool,
    pub pair_warned: bool,
    /// The number of the last request to change each thing. What the monitor said
    /// before it got that one is out of date (see [`Message::asof`]).
    sent: HashMap<Field, u64>,
    /// What it has for a level whose slider is being dragged. The slider stays with
    /// the pointer, and goes there once it is let go.
    held: HashMap<Setting, i64>,
    doing: Option<(Doing, Instant)>,
    /// A full refresh is under way.
    reading: bool,
    /// Since when it is back from being off or gone, and how often it was looked at since
    /// (see [`SETTLE`]). Until that is over, its brightness is not one anybody chose.
    settling: Option<(Instant, usize)>,
    /// It didn't answer the last look for displays.
    silent: bool,
}

/// The brightness each DDC/CI monitor should have, by its id, once tizenctl has set it.
/// It outlasts the monitor's state, as one that is switched off can vanish from Windows.
#[derive(Debug, Default)]
struct Levels(HashMap<String, i64>);

impl Levels {
    fn set(&mut self, id: String, v: i64) {
        self.0.insert(id, v);
    }

    /// The monitor has `v`: set with its own buttons, if that is something new. Then it
    /// should keep that.
    fn heard(&mut self, id: &str, v: i64) {
        if let Some(level) = self.0.get_mut(id) {
            *level = v;
        }
    }

    fn get(&self, id: &str) -> Option<i64> {
        self.0.get(id).copied()
    }
}

impl MonState {
    /// Answering, but switched off (network standby): nothing can be changed
    /// until it is turned on.
    pub fn standby(&self) -> bool {
        self.online != Some(false) && self.power.as_deref() == Some("powerOff")
    }

    /// Whether its settings can be read and changed now.
    pub fn usable(&self) -> bool {
        self.online != Some(false) && !self.needs_pair && !self.standby() && self.doing().is_none()
    }

    pub fn doing(&self) -> Option<Doing> {
        let (d, since) = self.doing?;
        (d != Doing::Restarting || since.elapsed() < RESTART.end).then_some(d)
    }

    /// What went wrong when `field` was last changed (or read, for None).
    pub fn problem(&self, field: impl Into<Option<Field>>) -> Option<&str> {
        let field = field.into();
        self.problem.as_ref().filter(|p| p.field == field).map(|p| p.text.as_str())
    }

    /// `field` was changed: what went wrong before is over. Other problems stay long
    /// enough to be read.
    fn worked(&mut self, field: Option<Field>) {
        if self.problem.as_ref().is_some_and(|p| p.field == field || p.at.elapsed() > Duration::from_secs(10)) {
            self.problem = None;
        }
    }

    /// Whether news up to request `asof` includes the last change to `field`.
    fn up_to_date(&self, field: Field, asof: u64) -> bool {
        self.sent.get(&field).is_none_or(|n| asof >= *n)
    }

    /// The monitor says it has this level. `dragged`: the user is moving its slider.
    fn heard_level(&mut self, s: Setting, v: i64, asof: u64, dragged: bool) {
        if !self.up_to_date(Field::Level(s), asof) {
            return;
        }
        if dragged {
            self.held.insert(s, v);
        } else {
            self.values.insert(s, v);
        }
    }

    fn heard_choice(&mut self, c: Choice, v: Option<String>, asof: u64) {
        if self.up_to_date(Field::Choice(c), asof) {
            self.set_choice(c, v);
        }
    }

    fn set_choice(&mut self, c: Choice, v: Option<String>) {
        match c {
            Choice::Input => self.input = v,
            Choice::PictureMode => self.picture_mode = v,
            Choice::ColorTone => self.color_tone = v,
            Choice::Power => self.power = v,
            Choice::Mute => self.mute = v.map(|v| v == "muteOn"),
            Choice::EnergySaving => self.energy_saving = v,
        }
    }

    /// It got a new worker: nothing the old one was doing will be reported.
    fn new_worker(&mut self) {
        self.doing = None;
        self.reading = false;
        self.held.clear();
    }

    /// It is back from being off or gone, or will be after `wait`. Samsung monitors
    /// remember their settings, and Windows sees to a laptop screen.
    fn settle(&mut self, wait: Duration) {
        if self.kind == Kind::Ddc {
            self.settling = Some((Instant::now() + wait, 0));
        }
    }

    /// Whether to look at it again now ([`SETTLE`]), and whether that is the last time.
    fn settle_step(&mut self, now: Instant) -> Option<bool> {
        let (since, n) = self.settling?;
        if now.saturating_duration_since(since) < SETTLE[n] {
            return None;
        }
        let last = n + 1 == SETTLE.len();
        self.settling = (!last).then_some((since, n + 1));
        Some(last)
    }

    pub fn is_tizen(&self) -> bool {
        self.kind == Kind::Tizen
    }

    /// A setting's range on this monitor. Until another monitor than Samsung's
    /// reports its own, 0-100, which nearly all have.
    pub fn range(&self, s: Setting) -> Range {
        self.ranges.get(&s).copied().unwrap_or(if self.is_tizen() { s.range() } else { (0, 100) })
    }

    /// Whether the schedule can set its brightness now. It sends a value only once,
    /// so not before the scale is known.
    pub fn schedulable(&self) -> bool {
        self.usable() && (self.is_tizen() || self.ranges.contains_key(&Setting::Backlight))
    }

    /// Whether to leave it alone, given whether Windows has the screens on: with them
    /// off, a DDC/CI monitor sleeps, and some wake up or flicker when asked something.
    fn resting(&self, screens_on: Option<bool>) -> bool {
        !self.is_tizen() && screens_on == Some(false)
    }

    /// Whether it has a list setting (every Samsung monitor has them all).
    pub fn has(&self, c: Choice) -> bool {
        self.is_tizen() || self.lists.contains_key(&c)
    }
}

/// A DDC/CI display (or the laptop's own screen) as the last look for them found it.
#[derive(Clone)]
pub struct DdcDisplay {
    pub info: ddc::Info,
    /// Its brightness and the range of it. None when it didn't answer this time.
    pub brightness: Option<(i64, Range)>,
    pub vcp: SharedVcp,
    /// What it says it has (nothing if that couldn't be read), and when it was asked.
    pub caps: Caps,
    pub caps_read: Instant,
}

/// Something the user can do, from the menu or the panel.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Action {
    Open,
    Settings,
    About,
    Quit,
    Refresh,
    ToggleLink,
    ToggleSchedule,
    PauseSchedule,
    ResumeSchedule,
    Follow(FollowPower),
    Autostart,
    /// Take the Windows accent colour, or keep a hue of one's own.
    ToggleAccent,
    Hue(u16),
    Setup,
    OpenConfig,
    OpenLog,
    AllOn,
    AllOff,
    PowerOn(usize),
    PowerOff(usize),
    Reboot(usize),
    MuteToggle(usize),
    Repair(usize),
    /// Monitor, what, index into [`App::choices`].
    Choose(usize, Choice, usize),
    Update,
    ToggleCheckUpdates,
    Channel(Channel),
    ReleaseNotes,
    Website,
}

/// One value offered for a [`Choice`] in the panel.
pub struct ChoiceItem {
    pub value: String,
    pub label: String,
    pub current: bool,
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
    pub cfg: RefCell<Config>,
    cfg_stamp: Cell<Option<SystemTime>>,
    cfg_error_stamp: Cell<Option<SystemTime>>,
    pub mons: RefCell<Vec<MonState>>,
    /// One per monitor, in the same order (none for demo monitors).
    workers: RefCell<Vec<Option<Worker>>>,
    /// The displays in `mons`, which follow the Samsung monitors there.
    ddc: RefCell<Vec<DdcDisplay>>,
    /// Every display that has answered since the app started, by id: what it has, and
    /// when it was asked. One of these that is silent is off, not without DDC/CI.
    answered: RefCell<HashMap<String, (Caps, Instant)>>,
    levels: RefCell<Levels>,
    /// When the next look for displays set by [`App::detect_in`] is.
    look_due: Cell<Option<Instant>>,
    detecting: Cell<bool>,
    detect_again: Cell<bool>,
    detected_once: Cell<bool>,
    /// When the last full refresh was over.
    read_at: Cell<Option<chrono::DateTime<chrono::Local>>>,
    refresh_ticks: Cell<u32>,
    pub theme: Cell<Theme>,
    icon: Cell<HICON>,
    taskbar_created: u32,
    runner: RefCell<Runner>,
    pub flyout: Flyout,
    pub osd: Osd,
    /// Whether Windows has the screens on. None until it first says so.
    screens_on: Cell<Option<bool>>,
    last_discovery: Cell<Option<Instant>>,
    discovery_interval: Cell<Duration>,
    discovering: Cell<bool>,
    pub hotkey_problem: RefCell<Option<String>>,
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
        let theme = Theme::current(cfg.general.hue);
        let app: &'static App = Box::leak(Box::new(App {
            hwnd,
            cfg: RefCell::new(cfg),
            cfg_stamp: Cell::new(config_mtime()),
            cfg_error_stamp: Cell::new(None),
            mons: RefCell::new(Vec::new()),
            workers: RefCell::new(Vec::new()),
            ddc: RefCell::new(Vec::new()),
            answered: RefCell::new(HashMap::new()),
            levels: RefCell::new(Levels::default()),
            look_due: Cell::new(None),
            detecting: Cell::new(false),
            detect_again: Cell::new(false),
            detected_once: Cell::new(false),
            read_at: Cell::new(None),
            refresh_ticks: Cell::new(0),
            theme: Cell::new(theme),
            icon: Cell::new(HICON::default()),
            taskbar_created: unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) },
            runner: RefCell::new(Runner::default()),
            flyout: Flyout::default(),
            osd: Osd::default(),
            screens_on: Cell::new(None),
            last_discovery: Cell::new(None),
            discovery_interval: Cell::new(DISCOVERY_MIN),
            discovering: Cell::new(false),
            hotkey_problem: RefCell::new(None),
            balloon: Cell::new(BalloonAction::None),
            updater: Updater::default(),
        }));
        APP.with(|a| a.set(Some(app)));

        app.update_icon();
        app.add_tray_icon();
        app.watch_screens();
        app.apply_config();
        if demo() {
            let displays = demo_displays(&app.cfg.borrow());
            app.apply_displays(displays);
        }
        app.detect_displays();
        unsafe {
            SetTimer(Some(hwnd), TIMER_SCHEDULE, 30_000, None);
            SetTimer(Some(hwnd), TIMER_CONFIG, 2_000, None);
            SetTimer(Some(hwnd), TIMER_REFRESH, 60_000, None);
            SetTimer(Some(hwnd), TIMER_UPDATE, updater::FIRST_TICK_MS, None);
        }
        update::cleanup();
        // With no Samsung monitors, "set up" is offered once the look for DDC/CI
        // ones is done (see `on_displays`).
        if let Some(e) = cfg_error {
            app.notify("Config file has an error", &e, true, BalloonAction::None);
        }
        log!("started with {} Samsung monitor(s)", app.cfg.borrow().monitors.len());
        app
    }

    // ---------- config ----------

    /// (Re)starts the Samsung monitors' workers and the hotkeys from the current
    /// config. Displays carry on as they are: a look for them picks up what
    /// `[[ddc]]` says.
    fn apply_config(&self) {
        let cfg = self.cfg.borrow().clone();
        {
            let (mut mons, mut workers) = (self.mons.borrow_mut(), self.workers.borrow_mut());
            let samsung = mons.len() - self.ddc.borrow().len();
            for w in workers.drain(..samsung).flatten() {
                w.stop();
            }
            let old: Vec<MonState> = mons.drain(..samsung).collect();
            for (i, m) in cfg.monitors.iter().enumerate() {
                let mut st = old.iter().find(|o| o.name.eq_ignore_ascii_case(&m.name)).cloned().unwrap_or_default();
                st.new_worker();
                st.name = m.name.clone();
                st.needs_pair = !m.is_paired();
                st.pair_warned = st.needs_pair;
                if demo() {
                    demo_state(i, &mut st);
                }
                mons.insert(i, st);
                let w = (!demo()).then(|| Worker::spawn(m.clone()));
                if let Some(w) = &w {
                    w.job(Job::RefreshFull);
                }
                workers.insert(i, w);
            }
        }
        self.register_hotkeys(&cfg);
        self.retheme();
        self.runner.borrow_mut().reset();
        self.flyout.clamp_page(self.mons.borrow().len());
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
                    // Displays' names and which to hide come from the config.
                    self.detect_displays();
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
                    self.detect_displays();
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

    // ---------- colours ----------

    /// Windows' colours or the user's own may have changed.
    fn retheme(&self) {
        self.theme.set(Theme::current(self.cfg.borrow().general.hue));
        self.flyout.recolour();
    }

    /// The hue in use: the user's own, or that of the Windows accent colour.
    pub fn hue(&self) -> u16 {
        self.cfg.borrow().general.hue.unwrap_or(self.theme.get().hue)
    }

    /// Sets the user's own hue, or none to take the Windows accent colour.
    pub fn set_hue(&self, hue: Option<u16>) {
        self.update_config(|c| c.general.hue = hue);
        self.retheme();
    }

    /// Shows a hue while its slider is dragged. [`App::drag_ended`] saves it.
    pub fn show_hue(&self, hue: u16) {
        if self.cfg.borrow_mut().general.hue.replace(hue) != Some(hue) {
            self.retheme();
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
        self.write_tooltip();
    }

    pub fn remove_tray_icon(&self) {
        let nid = self.nid();
        unsafe {
            let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
        }
    }

    fn update_icon(&self) {
        let theme = Theme::current(self.cfg.borrow().general.hue);
        self.theme.set(theme);
        let size = unsafe { GetSystemMetricsForDpi(SM_CXSMICON, GetDpiForSystem()) };
        let dim = self.all_dim();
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

    /// Values changed: the tooltip and the icon follow once they stop changing.
    fn update_tooltip(&self) {
        unsafe { SetTimer(Some(self.hwnd), TIMER_TOOLTIP, TOOLTIP_DELAY_MS, None) };
    }

    fn write_tooltip(&self) {
        let text = {
            let mons = self.mons.borrow();
            let parts: Vec<String> = mons
                .iter()
                .map(|m| {
                    let v = if m.needs_pair {
                        "not paired".to_string()
                    } else if m.online == Some(false) {
                        "offline".to_string()
                    } else if m.standby() {
                        "off".to_string()
                    } else if m.doing().is_some() {
                        "…".to_string()
                    } else {
                        m.values.get(&Setting::Backlight).map(|v| v.to_string()).unwrap_or_else(|| "…".into())
                    };
                    format!("{} {v}", m.name)
                })
                .collect();
            if parts.is_empty() {
                "Monitor brightness: no monitors set up".to_string()
            } else {
                format!("Monitor brightness\n{}", parts.join("\n"))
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
        let dim = self.all_dim();
        if LAST.with(|l| l.replace(Some(dim))) != Some(dim) {
            self.update_icon();
        }
    }

    /// Every monitor below a third of its brightness: the icon shows a dim sun.
    fn all_dim(&self) -> bool {
        let mons = self.mons.borrow();
        let b = Setting::Backlight;
        let vals: Vec<i64> =
            mons.iter().filter_map(|m| m.values.get(&b).map(|&v| scale(v, m.range(b), b.range()))).collect();
        !vals.is_empty() && vals.iter().all(|v| *v < 17)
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
        let mut taken = Vec::new();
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
                        taken.push(spec.trim());
                    }
                }
                Err(e) => problems.push(e),
            }
        }
        if !taken.is_empty() {
            let verb = if taken.len() == 1 { "is" } else { "are" };
            problems.push(format!("{} {verb} already used by another app", taken.join(" and ")));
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

    /// Relative change on every usable monitor (hotkeys, wheel). `delta` is on the
    /// Samsung scale; others move by the same fraction of theirs.
    pub fn adjust_all(&self, s: Setting, delta: i64) {
        let deltas: Vec<i64> = self.mons.borrow().iter().map(|m| scale_step(delta, s.range(), m.range(s))).collect();
        for (i, d) in deltas.into_iter().enumerate() {
            self.adjust(i, s, d);
        }
    }

    /// Relative change on one monitor, on its own scale.
    pub fn adjust(&self, i: usize, s: Setting, delta: i64) {
        {
            let mut mons = self.mons.borrow_mut();
            let Some(m) = mons.get_mut(i) else { return };
            if m.needs_pair || m.doing().is_some() {
                return;
            }
            if m.standby() {
                // It would refuse the change. It may have been switched on with its
                // own button since the last check, though: look, for the next press.
                drop(mons);
                self.job(i, Job::RefreshQuick);
                return;
            }
            // Optimistic display only; the worker applies the step to the monitor's
            // real current value and reports back. A monitor marked offline still gets
            // the step: it may be back (switched on with its own button, or one request
            // timed out), and a success marks it online again.
            if m.online != Some(false) {
                if let Some(v) = m.values.get(&s).copied() {
                    m.values.insert(s, settings::step(v, delta, m.range(s)));
                }
            }
        }
        self.send(i, s, Target::Rel(delta));
        self.after_user_change(i, s);
    }

    /// Absolute value from a slider, on monitor `i`'s scale. With linking,
    /// backlight moves on every monitor, to the same fraction of its own scale.
    pub fn set_value(&self, i: usize, s: Setting, v: i64) {
        let Some(from) = self.mons.borrow().get(i).map(|m| m.range(s)) else { return };
        let v = settings::clamp(v, from);
        let targets: Vec<(usize, i64)> = if s == Setting::Backlight && self.cfg.borrow().general.link {
            let mons = self.mons.borrow();
            (0..mons.len())
                .filter(|&j| mons[j].usable() || j == i)
                .map(|j| (j, if j == i { v } else { scale(v, from, mons[j].range(s)) }))
                .collect()
        } else {
            vec![(i, v)]
        };
        for (j, v) in targets {
            let changed = {
                let mut mons = self.mons.borrow_mut();
                let m = &mut mons[j];
                m.values.insert(s, v) != Some(v)
            };
            if changed {
                self.send(j, s, Target::Abs(v));
                self.after_user_change(j, s);
            }
        }
    }

    fn send(&self, i: usize, s: Setting, t: Target) {
        if let Some(Some(w)) = self.workers.borrow().get(i) {
            let n = w.set(s, t);
            if let Some(m) = self.mons.borrow_mut().get_mut(i) {
                m.sent.insert(Field::Level(s), n);
                m.held.remove(&s);
            }
        }
    }

    /// Whether the user is moving monitor `i`'s slider for `s`, or one synced with it.
    fn dragged(&self, i: usize, s: Setting) -> bool {
        let Some(Knob::Level { mon, setting }) = self.flyout.drag().map(|d| d.knob) else { return false };
        setting == s && (mon == i || (s == Setting::Backlight && self.cfg.borrow().general.link))
    }

    /// A slider was let go: show what the monitors made of it (a laptop screen may only
    /// have some of the levels, and a monitor can refuse a change).
    pub fn drag_ended(&self, knob: Knob) {
        if knob == Knob::Hue {
            let hue = self.cfg.borrow().general.hue;
            return self.set_hue(hue);
        }
        for m in self.mons.borrow_mut().iter_mut() {
            m.values.extend(m.held.drain());
        }
        self.update_tooltip();
        self.flyout.invalidate();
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

    /// Queues a job for monitor `i`. Returns the number of the request (none for a
    /// demo monitor).
    fn job(&self, i: usize, j: Job) -> Option<u64> {
        let full = matches!(j, Job::RefreshFull);
        let n = self.workers.borrow().get(i)?.as_ref()?.job(j);
        if let (true, Some(m)) = (full, self.mons.borrow_mut().get_mut(i)) {
            m.reading = true;
        }
        Some(n)
    }

    /// Reads the monitors in the background, without those best left alone just now.
    fn refresh_quietly(&self, full: bool) {
        let n = self.workers.borrow().len();
        for i in 0..n {
            if !self.mons.borrow().get(i).is_some_and(|m| m.resting(self.screens_on.get())) {
                self.job(i, if full { Job::RefreshFull } else { Job::RefreshQuick });
            }
        }
    }

    /// Whether monitors are being read or looked for.
    pub fn reading(&self) -> bool {
        self.detecting.get() || self.mons.borrow().iter().any(|m| m.reading)
    }

    pub fn read_at(&self) -> Option<chrono::DateTime<chrono::Local>> {
        self.read_at.get()
    }

    /// Someone is about to look at the panel: read everything, and look for displays
    /// that were off or not there before.
    pub fn look_again(&self) {
        self.mons.borrow_mut().iter_mut().for_each(|m| m.problem = None);
        let n = self.workers.borrow().len();
        for i in 0..n {
            self.job(i, Job::RefreshFull);
        }
        self.detect_displays();
    }

    // ---------- DDC/CI displays and the laptop's own screen ----------

    /// Looks for displays after `wait`, or later if that was already planned: the
    /// longer wait after the PC woke isn't cut short by the display changes it brings.
    fn detect_in(&self, wait: Duration) {
        let due = Instant::now() + wait;
        if self.look_due.get().is_some_and(|d| d > due) {
            return;
        }
        self.look_due.set(Some(due));
        unsafe { SetTimer(Some(self.hwnd), TIMER_DISPLAYS, wait.as_millis() as u32, None) };
    }

    /// A look nobody asked for. Not while the screens are off: there is one when they
    /// come back on.
    fn detect_quietly(&self) {
        if self.screens_on.get() != Some(false) {
            self.detect_displays();
        }
    }

    /// Looks for them in the background; [`App::on_displays`] gets the
    /// result. Capabilities already read are kept, as reading them takes seconds.
    fn detect_displays(&self) {
        if demo() {
            return;
        }
        if self.detecting.replace(true) {
            self.detect_again.set(true);
            return;
        }
        let cfg = self.cfg.borrow().clone();
        let answered = self.answered.borrow().clone();
        std::thread::spawn(move || {
            let found = ddc::displays(&cfg, false)
                .into_iter()
                // A silent monitor that never answered has no DDC/CI. One that did is
                // off, asleep or busy, and stays in the list.
                .filter(|d| d.answered() || answered.contains_key(&d.info.id))
                .map(|d| {
                    let known = answered.get(&d.info.id);
                    let ask = known.is_none_or(|(caps, read)| caps.vcp.is_empty() && read.elapsed() >= CAPS_RETRY);
                    let (caps, caps_read) = if ask && d.answered() {
                        let raw = d.capabilities();
                        match &raw {
                            Ok(s) => log!("{}: {s}", d.info.name),
                            Err(e) => log!("{e}"),
                        }
                        (raw.map(|s| Caps::parse(&s)).unwrap_or_default(), Instant::now())
                    } else {
                        known.cloned().unwrap_or_else(|| (Caps::default(), Instant::now()))
                    };
                    DdcDisplay { info: d.info.clone(), brightness: d.brightness, vcp: Arc::new(d), caps, caps_read }
                })
                .collect();
            bus::post(bus::Msg::Displays(found));
        });
    }

    pub fn on_displays(&self, found: Vec<DdcDisplay>) {
        self.detecting.set(false);
        let first = !self.detected_once.replace(true);
        for d in &found {
            self.answered.borrow_mut().insert(d.info.id.clone(), (d.caps.clone(), d.caps_read));
        }
        let same = {
            let old = self.ddc.borrow();
            old.len() == found.len() && old.iter().zip(&found).all(|(a, b)| a.info == b.info)
        };
        if !same || first {
            let names: Vec<String> = found.iter().map(|d| format!("{} ({})", d.info.name, d.info.model)).collect();
            log!("other displays: {}", if names.is_empty() { "none".into() } else { names.join(", ") });
        }
        self.apply_displays(found);
        if first && self.mons.borrow().is_empty() {
            self.notify(
                "No monitors set up yet",
                "No monitor answers DDC/CI. Click here to find and pair your Samsung monitors.",
                false,
                BalloonAction::Setup,
            );
        }
        if self.detect_again.replace(false) {
            self.detect_displays();
        }
    }

    /// Puts the displays just found after the Samsung monitors, which aren't touched:
    /// one of them may be waking up, or have the schedule paused.
    fn apply_displays(&self, found: Vec<DdcDisplay>) {
        {
            let old = self.ddc.replace(found.clone());
            let (mut mons, mut workers) = (self.mons.borrow_mut(), self.workers.borrow_mut());
            let samsung = mons.len() - old.len();
            let running = mons.drain(samsung..).zip(workers.drain(samsung..));
            let before = old.into_iter().zip(running).map(|(d, (st, w))| (d, st, w)).collect();
            for (st, w, new) in merge_displays(before, &found) {
                if new {
                    // The schedule hasn't set this one, whatever had its name before.
                    self.runner.borrow_mut().forget(&st.name);
                }
                mons.push(st);
                workers.push(Some(w));
            }
        }
        if self.mons.borrow().iter().any(|m| m.settling.is_some()) {
            self.watch_settling();
        }
        self.flyout.clamp_page(self.mons.borrow().len());
        self.update_tooltip();
        self.flyout.relayout();
    }

    /// The id of the display that `mons[i]` is, if it is one, out of `n` monitors.
    fn display_id(&self, i: usize, n: usize) -> Option<String> {
        let ddc = self.ddc.borrow();
        let k = i.checked_sub(n - ddc.len())?;
        ddc.get(k).filter(|d| d.info.link == Link::Ddc).map(|d| d.info.id.clone())
    }

    /// The displays wake up: they may have forgotten their brightness.
    fn settle_all(&self) {
        self.mons.borrow_mut().iter_mut().for_each(|m| m.settle(WAKING));
        self.watch_settling();
    }

    fn watch_settling(&self) {
        unsafe { SetTimer(Some(self.hwnd), TIMER_SETTLE, 1_000, None) };
    }

    /// Looks again at the DDC/CI monitors that came back a moment ago, and gives them the
    /// brightness they had if they have lost it.
    fn settle_tick(&self) {
        let now = Instant::now();
        let mut due = Vec::new();
        {
            let mut mons = self.mons.borrow_mut();
            let n = mons.len();
            for (i, m) in mons.iter_mut().enumerate() {
                let Some(last) = m.settle_step(now) else { continue };
                // One that is off again starts over when it is back.
                if m.usable() && !m.resting(self.screens_on.get()) {
                    due.push((i, last, self.display_id(i, n)));
                }
            }
            if mons.iter().all(|m| m.settling.is_none()) {
                unsafe {
                    let _ = KillTimer(Some(self.hwnd), TIMER_SETTLE);
                }
            }
        }
        for (i, last, id) in due {
            if let Some(v) = id.and_then(|id| self.levels.borrow().get(&id)) {
                self.job(i, Job::Keep(v));
            }
            if last {
                // The rest was perhaps read while it was still waking up, too.
                self.job(i, Job::RefreshFull);
            }
        }
    }

    pub fn toggle_link(&self) {
        let link = !self.cfg.borrow().general.link;
        self.update_config(|c| c.general.link = link);
        self.flyout.invalidate();
    }

    // ---------- worker results ----------

    pub fn on_worker(&self, msg: Message) {
        // A worker that was stopped may still send something.
        let from = |w: &Option<Worker>| w.as_ref().is_some_and(|w| w.id() == msg.worker);
        let Some(i) = self.workers.borrow().iter().position(from) else { return };
        let mut warn_pair = None;
        let mut came_back = false;
        let mut lost_display = false;
        let mut retry_schedule = None;
        let woke;
        {
            let mut mons = self.mons.borrow_mut();
            let n = mons.len();
            let Some(m) = mons.get_mut(i) else { return };
            let was_standby = m.standby();
            // Its brightness, and whether tizenctl set it.
            let brightness = match &msg.event {
                Event::Value(Setting::Backlight, v) | Event::Restored { now: v, .. } => Some((*v, true)),
                Event::Read(Setting::Backlight, v) => Some((*v, false)),
                Event::Snapshot(s) => s.values.iter().find(|(k, _)| *k == Setting::Backlight).map(|(_, v)| (*v, false)),
                _ => None,
            };
            let switched_on = matches!(&msg.event, Event::PowerDone(p) if p == "powerOn");
            let asof = msg.asof;
            if !matches!(msg.event, Event::Error(_) | Event::Refreshed) {
                if m.online == Some(false) {
                    log!("{}: back online", m.name);
                    came_back = true;
                }
                m.online = Some(true);
                m.offline_since = None;
                m.needs_pair = false;
                m.pair_warned = false;
                if m.doing.is_some_and(|(d, since)| d == Doing::Restarting && since.elapsed() > RESTART.start) {
                    m.doing = None;
                }
            }
            match msg.event {
                Event::Snapshot(s) => {
                    m.worked(None);
                    m.ranges.extend(s.ranges);
                    for (k, v) in s.values {
                        m.heard_level(k, v, asof, self.dragged(i, k));
                    }
                    m.heard_choice(Choice::Power, s.power, asof);
                    m.heard_choice(Choice::Input, s.input, asof);
                    m.heard_choice(Choice::PictureMode, s.picture_mode, asof);
                    m.heard_choice(Choice::ColorTone, s.color_tone, asof);
                    if m.up_to_date(Field::Choice(Choice::Mute), asof) {
                        m.mute = s.mute;
                    }
                    m.energy_saving = s.energy_saving;
                }
                Event::Value(s, v) => {
                    m.worked(Some(Field::Level(s)));
                    m.heard_level(s, v, asof, self.dragged(i, s));
                }
                Event::Read(s, v) => {
                    m.worked(None);
                    m.heard_level(s, v, asof, self.dragged(i, s));
                }
                Event::Restored { was, now } => {
                    log!("{}: came back with brightness {was}, set to {now} again", m.name);
                    m.heard_level(Setting::Backlight, now, asof, self.dragged(i, Setting::Backlight));
                }
                // Refreshes read the power state too, so it says nothing about a change.
                Event::Choice(Choice::Power, v) => m.heard_choice(Choice::Power, Some(v), asof),
                Event::Choice(c, v) => {
                    m.worked(Some(Field::Choice(c)));
                    m.heard_choice(c, Some(v), asof);
                }
                Event::Mute(on) => {
                    m.worked(Some(Field::Choice(Choice::Mute)));
                    if m.up_to_date(Field::Choice(Choice::Mute), asof) {
                        m.mute = Some(on);
                    }
                }
                Event::PowerDone(p) => {
                    m.worked(Some(POWER));
                    if m.up_to_date(POWER, asof) {
                        m.doing = None;
                        m.power = Some(p);
                    }
                }
                Event::Restarting => {
                    m.worked(Some(POWER));
                    m.doing = Some((Doing::Restarting, Instant::now()));
                    m.power = None;
                }
                Event::Refreshed => {
                    m.reading = false;
                    self.read_at.set(Some(chrono::Local::now()));
                }
                Event::Error(f) => {
                    let newest = f.field.is_none_or(|x| m.up_to_date(x, asof));
                    // The schedule marks a value applied when it sends it. Unless the
                    // monitor refused it outright, let the next tick send it again.
                    if f.field == Some(Field::Level(Setting::Backlight)) && !f.refused {
                        retry_schedule = Some(m.name.clone());
                    }
                    if f.field == Some(POWER) && newest {
                        m.doing = None;
                    }
                    if f.offline {
                        if m.online != Some(false) {
                            log!("{}: offline ({})", m.name, f.err);
                            m.offline_since = Some(Instant::now());
                            lost_display = !m.is_tizen();
                        }
                        m.online = Some(false);
                    } else if f.unauthorized {
                        m.needs_pair = true;
                        if !m.pair_warned {
                            m.pair_warned = true;
                            warn_pair = Some(m.name.clone());
                        }
                    } else {
                        log!("{}: {}: {}", m.name, f.what, f.err);
                        if newest {
                            let locked = f.refused && m.energy_saving.as_deref() == Some("On");
                            let text = problem_text(f.field, &f.what, &f.err, f.refused, locked);
                            m.problem = Some(Problem { field: f.field, text, at: Instant::now() });
                        }
                    }
                    match (f.field, f.level, f.choice) {
                        (Some(Field::Level(s)), Some(v), _) => m.heard_level(s, v, asof, self.dragged(i, s)),
                        (Some(Field::Choice(c)), _, v @ Some(_)) => m.heard_choice(c, v, asof),
                        _ => {}
                    }
                }
            }
            woke = (was_standby || switched_on) && !m.standby() && m.online == Some(true);
            if came_back || woke {
                m.settle(Duration::ZERO);
            }
            let chosen = m.settling.is_none() && !m.standby();
            let current = m.up_to_date(Field::Level(Setting::Backlight), asof);
            if let (Some((v, set)), Some(id), true) = (brightness, self.display_id(i, n), current) {
                match set {
                    true => self.levels.borrow_mut().set(id, v),
                    false if chosen => self.levels.borrow_mut().heard(&id, v),
                    false => {}
                }
            }
        }
        if let Some(name) = retry_schedule {
            self.runner.borrow_mut().forget(&name);
        }
        if came_back || woke {
            // Power, input and mode may all have changed while it was away or off.
            self.job(i, Job::RefreshFull);
            self.watch_settling();
        }
        if came_back {
            self.discovery_interval.set(DISCOVERY_MIN);
        }
        if lost_display {
            // Perhaps it is only the handle that went, and a new one works.
            self.detect_in(Duration::from_secs(2));
        }
        if woke {
            // The schedule skipped it while it was off.
            self.schedule_tick();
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
                let screens_on = self.screens_on.get();
                let ready = mons.iter().filter(|m| m.schedulable() && !m.resting(screens_on));
                ready.map(|m| m.name.clone()).collect()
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
                // The schedule's values are on the Samsung scale.
                let b = Setting::Backlight;
                let v = scale(v, b.range(), self.mons.borrow()[i].range(b));
                log!("schedule: {name} -> {v}");
                self.mons.borrow_mut()[i].values.insert(b, v);
                self.send(i, b, Target::Abs(v));
            }
        }
        self.update_tooltip();
        self.flyout.invalidate();
    }

    /// A manual change paused the schedule for some monitor.
    pub fn schedule_paused(&self) -> bool {
        let now = chrono::Local::now().timestamp();
        let runner = self.runner.borrow();
        self.mons.borrow().iter().any(|m| runner.is_paused(&m.name, now))
    }

    /// It would run now, if a manual change hadn't paused it.
    pub fn schedule_on_hold(&self) -> bool {
        let on = {
            let cfg = self.cfg.borrow();
            cfg.schedule.enabled && !cfg.schedule.entries.is_empty()
        };
        on && self.schedule_paused()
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
        let names: Vec<String> = self.mons.borrow().iter().map(|m| m.name.clone()).collect();
        let runner = self.runner.borrow();
        let paused: Vec<String> = names.iter().filter(|n| runner.is_paused(n, now.timestamp())).cloned().collect();
        // Describe a paused monitor (its next entry is when it resumes), else the
        // first one the schedule has entries for: some may name only one monitor.
        let (who, plan) =
            paused.iter().chain(&names).find_map(|n| cfg.schedule.plan(&now, loc, n).map(|p| (n.clone(), p)))?;
        // One that is off doesn't count: the schedule skips it anyway.
        let running = self.mons.borrow().iter().any(|m| m.usable() && !paused.contains(&m.name));
        let paused = paused.contains(&who).then(|| match (running, paused.len()) {
            (false, _) => "Schedule paused".to_string(),
            (true, 1) => format!("Schedule paused for {who}"),
            (true, _) => "Schedule partly paused".to_string(),
        });
        if let Some(paused) = paused {
            return Some(match plan.next {
                Some(n) => format!("{paused} until {}", n.format("%H:%M")),
                None => paused,
            });
        }
        let base = if plan.fading { format!("Schedule fading to {}", plan.target) } else { "Schedule on".to_string() };
        Some(match plan.next {
            Some(n) => {
                // The next entry's own value, not the start of its fade.
                let later = cfg.schedule.plan(&(n + chrono::Duration::seconds(1)), loc, &who).map(|p| p.target);
                format!("{base} · next {}{}", n.format("%H:%M"), later.map(|v| format!(" → {v}")).unwrap_or_default())
            }
            None => base,
        })
    }

    // ---------- power following ----------

    /// Has Windows say when it turns the screens on or off.
    fn watch_screens(&self) {
        let r = unsafe {
            RegisterPowerSettingNotification(
                HANDLE(self.hwnd.0),
                &GUID_CONSOLE_DISPLAY_STATE,
                DEVICE_NOTIFY_WINDOW_HANDLE,
            )
        };
        if let Err(e) = r {
            log!("display-state notification failed: {e}");
        }
    }

    /// Windows turned the screens on or off (dimmed ones are on).
    fn on_screens(&self, on: bool) {
        let before = self.screens_on.replace(Some(on));
        // The first notification just reports the current state.
        if before.is_none_or(|b| b == on) {
            return;
        }
        if !self.ddc.borrow().is_empty() {
            log!(
                "screens {}",
                if on { "on: checking other displays again" } else { "off: leaving other displays alone" }
            );
        }
        if on {
            self.settle_all();
            self.detect_in(WAKING);
        }
        if self.cfg.borrow().general.follow_power == FollowPower::Display {
            self.power_all(on, if on { "Windows turned displays on" } else { "Windows turned displays off" }, false);
        }
    }

    /// Every monitor on or off. Following the PC leaves DDC/CI monitors alone:
    /// Windows already blanks them, and one switched off over DDC/CI might not come
    /// back when the PC wakes. The panel's buttons switch them too.
    fn power_all(&self, on: bool, why: &str, ddc_too: bool) {
        log!("power {} all monitors ({why})", if on { "on" } else { "off" });
        let targets: Vec<usize> = {
            let mons = self.mons.borrow();
            (0..mons.len()).filter(|&i| mons[i].is_tizen() || (ddc_too && mons[i].has(Choice::Power))).collect()
        };
        for i in targets {
            self.power(i, on);
        }
    }

    /// Switches monitor `i` on or off. The panel says so until it is done.
    fn power(&self, i: usize, on: bool) {
        let wol = self.cfg.borrow().general.wake_on_lan;
        let Some(n) = self.job(i, if on { Job::PowerOn { wol } } else { Job::PowerOff }) else { return };
        if let Some(m) = self.mons.borrow_mut().get_mut(i) {
            m.sent.insert(POWER, n);
            // Nothing to wait for if it is on already.
            if !(on && m.usable()) {
                m.doing = Some((if on { Doing::TurningOn } else { Doing::TurningOff }, Instant::now()));
            }
        }
    }

    /// Changes a list setting or mute. The panel shows it at once; if the monitor
    /// doesn't take it, the worker says what it has instead.
    fn choose(&self, i: usize, c: Choice, value: String, job: Job) {
        let Some(n) = self.job(i, job) else { return };
        if let Some(m) = self.mons.borrow_mut().get_mut(i) {
            m.sent.insert(Field::Choice(c), n);
            m.set_choice(c, Some(value));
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
                self.settle_all();
                self.refresh_quietly(true);
                self.detect_in(WAKING);
            }
            // Sent only when a person woke the PC.
            PBT_APMRESUMESUSPEND if follow != FollowPower::Off => self.power_all(true, "PC resumed by the user", false),
            PBT_POWERSETTINGCHANGE => {
                let setting = unsafe { &*(lp.0 as *const POWERBROADCAST_SETTING) };
                if setting.PowerSetting == GUID_CONSOLE_DISPLAY_STATE {
                    self.on_screens(setting.Data[0] != 0);
                }
            }
            _ => {}
        }
    }

    // ---------- rediscovery when a monitor's IP changes ----------

    fn maybe_rediscover(&self) {
        let stale = self
            .mons
            .borrow()
            .iter()
            .any(|m| m.is_tizen() && m.offline_since.is_some_and(|t| t.elapsed() > Duration::from_secs(120)));
        let has_duid = self.cfg.borrow().monitors.iter().any(|m| !m.duid.is_empty());
        let recent = self.last_discovery.get().is_some_and(|t| t.elapsed() < self.discovery_interval.get());
        if !stale || !has_duid || recent || self.discovering.get() {
            return;
        }
        self.discovering.set(true);
        self.last_discovery.set(Some(Instant::now()));
        std::thread::spawn(|| {
            // Never sweep the subnet from the background: this also runs on networks
            // that aren't the user's, and can't find a monitor that is simply off.
            let found = discovery::discover(Duration::from_millis(2500), Sweep::Never);
            bus::post(bus::Msg::Discovered(found));
        });
    }

    pub fn on_discovered(&self, found: Vec<Found>) {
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

    /// The right-click menu. Kept short on purpose: everything else is in the panel.
    pub fn show_menu(&self, x: i32, y: i32) {
        self.flyout.hide();
        crate::theme::menu_mode(self.theme.get().dark);
        let Ok(menu) = (unsafe { CreatePopupMenu() }) else { return };
        let mut actions: Vec<Action> = Vec::new();
        let mut add = |text: &str, action: Action| {
            actions.push(action);
            let t = wide(text);
            unsafe {
                let _ = AppendMenuW(menu, MF_STRING, actions.len(), PCWSTR(t.as_ptr()));
            }
        };
        add("Open", Action::Open);
        if let (Some(v), false) = (self.updater.available(), self.updater.busy()) {
            add(&format!("Update to {v} and restart"), Action::Update);
        }
        add("Settings", Action::Settings);
        add("About", Action::About);
        unsafe {
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        }
        add("Exit", Action::Quit);
        unsafe {
            let _ = SetMenuDefaultItem(menu, 1, 0);
            let _ = SetForegroundWindow(self.hwnd);
            let cmd = TrackPopupMenuEx(menu, (TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_NONOTIFY).0, x, y, self.hwnd, None);
            let _ = PostMessageW(Some(self.hwnd), WM_NULL, WPARAM(0), LPARAM(0));
            let _ = DestroyMenu(menu);
            if let Some(a) = (cmd.0 as usize).checked_sub(1).and_then(|i| actions.get(i)) {
                self.run_action(*a);
            }
        }
    }

    /// What the panel offers for `c` on monitor `i`, marking the current value.
    pub fn choices(&self, i: usize, c: Choice) -> Vec<ChoiceItem> {
        let cfg = self.cfg.borrow();
        let mons = self.mons.borrow();
        let item = |value: String, label: String, current: bool| ChoiceItem { value, label, current };
        if let (Some(st), Some(code)) = (mons.get(i).filter(|m| !m.is_tizen()), mccs::choice_code(c)) {
            let current = match c {
                Choice::Input => st.input.as_deref(),
                Choice::PictureMode => st.picture_mode.as_deref(),
                Choice::ColorTone => st.color_tone.as_deref(),
                _ => None,
            };
            let label = |v: &str| {
                mccs::value_for(st.maker, code, v).map_or(v.to_string(), |x| mccs::value_label(st.maker, code, x))
            };
            return st
                .lists
                .get(&c)
                .into_iter()
                .flatten()
                .map(|v| item(v.clone(), label(v), current == Some(v)))
                .collect();
        }
        let (Some(m), Some(st)) = (cfg.monitors.get(i), mons.get(i)) else { return Vec::new() };
        match c {
            Choice::Input => m
                .inputs_or_default()
                .into_iter()
                .map(|v| {
                    let current = st.input.as_deref().is_some_and(|c| same_name(c, &v));
                    item(v.clone(), input_label(&v), current)
                })
                .collect(),
            Choice::PictureMode => {
                let mut modes = m.picture_modes.clone();
                if let Some(c) = &st.picture_mode {
                    if !modes.contains(c) {
                        modes.insert(0, c.clone());
                    }
                }
                modes
                    .into_iter()
                    .map(|v| {
                        let current = st.picture_mode.as_deref() == Some(v.as_str());
                        item(v.clone(), v, current)
                    })
                    .collect()
            }
            Choice::ColorTone => {
                let tones: Vec<String> = if m.color_tones.is_empty() {
                    DEFAULT_COLOR_TONES.iter().map(|s| s.to_string()).collect()
                } else {
                    m.color_tones.clone()
                };
                tones
                    .into_iter()
                    .map(|v| {
                        let current = st.color_tone.as_deref() == Some(v.as_str());
                        item(v.clone(), display_choice(Choice::ColorTone, &v), current)
                    })
                    .collect()
            }
            _ => Vec::new(),
        }
    }

    pub fn run_action(&self, a: Action) {
        match a {
            Action::Open => self.flyout.show(),
            Action::Settings => self.flyout.show_page(Page::Settings),
            Action::About => self.flyout.show_page(Page::About),
            Action::Refresh => self.look_again(),
            Action::ToggleLink => self.toggle_link(),
            Action::ToggleSchedule => {
                let on = !self.cfg.borrow().schedule.enabled;
                self.update_config(|c| c.schedule.enabled = on);
                self.runner.borrow_mut().reset();
                self.schedule_tick();
            }
            Action::PauseSchedule => {
                let cfg = self.cfg.borrow();
                let loc = location(&cfg);
                let now = chrono::Local::now();
                for m in self.mons.borrow().iter() {
                    self.runner.borrow_mut().manual_change(&cfg.schedule, &now, loc, &m.name);
                }
                drop(cfg);
                self.flyout.invalidate();
            }
            Action::ResumeSchedule => {
                self.runner.borrow_mut().reset();
                self.schedule_tick();
            }
            Action::Follow(f) => {
                self.update_config(|c| c.general.follow_power = f);
            }
            Action::Autostart => {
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
            Action::Setup => run_cli(&["setup"]),
            Action::Repair(i) => {
                let name = self.cfg.borrow().monitors.get(i).map(|m| m.name.clone());
                if let Some(n) = name {
                    run_cli(&["pair", "-m", &n]);
                }
            }
            Action::OpenConfig => {
                if !config::path().exists() {
                    self.update_config(|_| {});
                }
                open_file(&config::path());
            }
            Action::OpenLog => open_file(&log::path()),
            Action::Quit => unsafe {
                let _ = DestroyWindow(self.hwnd);
            },
            Action::AllOn => self.power_all(true, "panel", true),
            Action::AllOff => self.power_all(false, "panel", true),
            Action::PowerOn(i) => self.power(i, true),
            Action::PowerOff(i) => self.power(i, false),
            Action::Reboot(i) => {
                if let (Some(n), Some(m)) = (self.job(i, Job::Reboot), self.mons.borrow_mut().get_mut(i)) {
                    m.sent.insert(POWER, n);
                    m.doing = Some((Doing::Restarting, Instant::now()));
                }
            }
            Action::MuteToggle(i) => {
                let on = !self.mons.borrow().get(i).and_then(|m| m.mute).unwrap_or(false);
                self.choose(i, Choice::Mute, if on { "muteOn" } else { "muteOff" }.into(), Job::Mute(on));
            }
            Action::Choose(i, c, k) => {
                let Some(item) = self.choices(i, c).into_iter().nth(k) else { return };
                self.choose(i, c, item.value.clone(), Job::SetChoice(c, item.value));
                let ddc = self.mons.borrow().get(i).is_some_and(|m| m.kind == Kind::Ddc);
                if ddc || matches!(c, Choice::PictureMode | Choice::Input) {
                    // Backlight is stored per picture mode, and picture settings can
                    // be per input (or, over DDC/CI, per preset): re-read everything after.
                    self.job(i, Job::RefreshFull);
                }
            }
            Action::ToggleAccent => {
                // The hue stays as it is until another one is picked.
                let own = self.cfg.borrow().general.hue.is_some();
                self.set_hue((!own).then(|| self.hue()));
            }
            Action::Hue(hue) => self.set_hue(Some(hue)),
            Action::Update => {
                self.updater.start(self);
                self.show_panel();
            }
            Action::ToggleCheckUpdates => {
                let on = !self.cfg.borrow().general.check_updates;
                self.update_config(|c| c.general.check_updates = on);
                self.updater.tick(self);
            }
            Action::Channel(ch) => {
                if self.cfg.borrow().general.update_channel != ch {
                    self.update_config(|c| c.general.update_channel = ch);
                    self.updater.channel_changed(self);
                }
            }
            Action::ReleaseNotes => open_url(&self.updater.page()),
            Action::Website => open_url(update::PROJECT_PAGE),
        }
        self.flyout.refit();
    }

    /// Opens the panel unless it is already open (on whatever page it shows).
    fn show_panel(&self) {
        if !self.flyout.is_visible() {
            self.flyout.show();
        }
    }

    pub fn repair(&self, i: usize) {
        self.run_action(Action::Repair(i));
    }

    pub fn setup(&self) {
        self.run_action(Action::Setup);
    }

    fn on_balloon_click(&self) {
        match self.balloon.replace(BalloonAction::None) {
            BalloonAction::Setup => run_cli(&["setup"]),
            BalloonAction::Repair(i) => self.run_action(Action::Repair(i)),
            BalloonAction::Update => self.flyout.show(),
            BalloonAction::None => {}
        }
    }

    pub fn shutdown(&self) {
        for w in self.workers.borrow_mut().drain(..).flatten() {
            w.stop();
        }
        self.remove_tray_icon();
    }
}

/// Debug builds only: with `TIZENCTL_TRAY_DEMO` set, the monitors get sample
/// state and no workers start, to try the panel with a placeholder config.
fn demo() -> bool {
    cfg!(debug_assertions) && std::env::var_os("TIZENCTL_TRAY_DEMO").is_some()
}

/// Sample state: the first two monitors on with different values, the third
/// offline, a fourth not paired.
fn demo_state(i: usize, st: &mut MonState) {
    st.needs_pair = i == 3;
    st.online = Some(i != 2);
    st.power = Some("powerOn".into());
    for s in [
        Setting::Backlight,
        Setting::Contrast,
        Setting::Sharpness,
        Setting::Shadow,
        Setting::Color,
        Setting::Tint,
        Setting::Volume,
    ] {
        let (lo, hi) = s.range();
        st.values.insert(s, lo + (hi - lo) * (5 - i.min(3) as i64) / 8);
    }
    st.mute = Some(false);
    st.picture_mode = Some("Standard".into());
    st.color_tone = Some("Warm1".into());
    st.input = Some("HDMI1".into());
}

/// A pretend DDC/CI monitor and laptop screen for demo mode, with real workers
/// behind them. `[[ddc]]` entries rename and hide them, by the ids `DEMO` and `LAPTOP`.
fn demo_displays(cfg: &Config) -> Vec<DdcDisplay> {
    let info =
        |id: &str, model: &str, link| ddc::Info { id: id.into(), name: String::new(), model: model.into(), link };
    let infos = vec![info("DEMO", "Demo DDC", Link::Ddc), info("LAPTOP", "Demo laptop", Link::Panel)];
    ddc::name_displays(infos, cfg)
        .into_iter()
        .map(|info| {
            let mut fake = if info.link == Link::Ddc { ddc::FakeDisplay::new() } else { ddc::FakeDisplay::laptop() };
            let caps = Caps::parse(&fake.capabilities().unwrap_or_default());
            let brightness = ddc::get_level(&fake, Setting::Backlight).ok();
            // As slow as a real monitor, or the panel's waits wouldn't show.
            fake.delay = Duration::from_millis(130);
            DdcDisplay { info, brightness, vcp: Arc::new(fake), caps, caps_read: Instant::now() }
        })
        .collect()
}

/// The state and worker of each display in `found`, and whether it is new. One that
/// was there before keeps both, with the handle just opened (see
/// [`Worker::use_display`]); only when it lists other settings than before, because
/// they couldn't be read then, it gets a new worker. Those no longer found stop.
fn merge_displays(
    mut before: Vec<(DdcDisplay, MonState, Option<Worker>)>,
    found: &[DdcDisplay],
) -> Vec<(MonState, Worker, bool)> {
    let merged = found
        .iter()
        .map(|d| {
            let known = before.iter().position(|(b, ..)| b.info.id == d.info.id).map(|k| before.swap_remove(k));
            let new = known.is_none();
            let (mut st, worker) = match known {
                Some((b, st, w)) if b.caps == d.caps => (st, w),
                Some((_, mut st, w)) => {
                    w.into_iter().for_each(Worker::stop);
                    st.new_worker();
                    (st, None)
                }
                None => (MonState::default(), None),
            };
            st.name = d.info.name.clone();
            st.kind = d.info.link.into();
            st.settings = ddc::settings_of(&d.caps);
            st.maker = d.vcp.maker();
            st.lists = ddc_lists(&d.caps, st.maker);
            if let Some((v, range)) = d.brightness {
                st.ranges.insert(Setting::Backlight, range);
                // A value it already has may be newer.
                st.values.entry(Setting::Backlight).or_insert(v);
            }
            let back = (st.online == Some(false) || st.silent) && d.brightness.is_some();
            st.silent = d.brightness.is_none();
            if new || back {
                st.settle(Duration::ZERO);
            }
            let (w, refresh) = match worker {
                Some(w) => {
                    w.use_display(Arc::clone(&d.vcp));
                    (w, back)
                }
                None => (Worker::spawn_ddc(&d.info.name, Arc::clone(&d.vcp), d.caps.clone()), true),
            };
            if refresh {
                w.job(Job::RefreshFull);
            }
            (st, w, new)
        })
        .collect();
    before.into_iter().filter_map(|(.., w)| w).for_each(Worker::stop);
    merged
}

/// The values a DDC/CI monitor lists for each list setting. Mute and power are
/// there (with no values) when it has them.
fn ddc_lists(caps: &Caps, maker: Maker) -> HashMap<Choice, Vec<String>> {
    caps.choices()
        .into_iter()
        .map(|c| {
            let code = mccs::choice_code(c).expect("a list setting");
            let values = match c {
                Choice::Mute | Choice::Power => Vec::new(),
                _ => {
                    let offered = caps.values(code).iter().filter(|&&v| !mccs::resets(maker, code, v));
                    offered.map(|&v| mccs::value_name(maker, code, v)).collect()
                }
            };
            (c, values)
        })
        .collect()
}

/// What to tell the user when a change (or, for None, a refresh) didn't work. `locked`:
/// Energy Saving Solution is on, which keeps the brightness to itself.
fn problem_text(field: Option<Field>, what: &str, err: &str, refused: bool, locked: bool) -> String {
    match (field, what) {
        (Some(Field::Level(Setting::Backlight)), _) if locked => LOCKED.to_string(),
        (Some(POWER), "power on") => format!("Couldn't turn it on: {err}"),
        (Some(POWER), "power off") => format!("Couldn't turn it off: {err}"),
        (Some(POWER), _) => format!("Couldn't restart it: {err}"),
        (Some(_), _) if refused => "Not allowed in its current mode".to_string(),
        (Some(_), _) => format!("Couldn't change it: {err}"),
        (None, _) => format!("Couldn't read it: {err}"),
    }
}

/// Why the brightness doesn't move while Energy Saving Solution is on.
pub const LOCKED: &str = "Locked by Energy Saving Solution. Turn it off on the monitor.";

/// A Samsung input's name as it is usually written.
fn input_label(v: &str) -> String {
    if same_name(v, "displayport") {
        return "DisplayPort".into();
    }
    match v.strip_prefix("HDMI") {
        Some(n) if !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()) => format!("HDMI {n}"),
        _ => v.to_string(),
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
                // Over the icon: a click may follow.
                WM_MOUSEMOVE => app.flyout.prewarm(),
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
        WM_APP_SHOW => {
            app.flyout.show();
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
                TIMER_REFRESH => {
                    app.refresh_quietly(false);
                    let n = app.refresh_ticks.get() + 1;
                    app.refresh_ticks.set(n);
                    if n % DETECT_EVERY == 0 {
                        app.detect_quietly();
                    }
                }
                TIMER_DISPLAYS => {
                    unsafe {
                        let _ = KillTimer(Some(hwnd), TIMER_DISPLAYS);
                    }
                    app.look_due.set(None);
                    app.detect_quietly();
                }
                TIMER_SETTLE => app.settle_tick(),
                TIMER_TOOLTIP => {
                    unsafe {
                        let _ = KillTimer(Some(hwnd), TIMER_TOOLTIP);
                    }
                    app.write_tooltip();
                }
                TIMER_VERSION => {
                    unsafe {
                        let _ = KillTimer(Some(hwnd), TIMER_VERSION);
                    }
                    app.updater.show_version(app);
                }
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
        WM_DISPLAYCHANGE => {
            // Monitors were plugged in or out, or rearranged: look again once it settles.
            app.detect_in(Duration::from_secs(2));
            LRESULT(0)
        }
        WM_SETTINGCHANGE => {
            // Light/dark mode or the accent colour may have changed.
            app.update_icon();
            app.flyout.recolour();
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

    fn display(id: &str, name: &str, fake: &Arc<ddc::FakeDisplay>, caps: &str) -> DdcDisplay {
        let info = ddc::Info { id: id.into(), name: name.into(), model: "DEMO27".into(), link: Link::Ddc };
        let brightness = ddc::get_level(&**fake, Setting::Backlight).ok();
        let vcp: SharedVcp = Arc::<ddc::FakeDisplay>::clone(fake);
        DdcDisplay { info, brightness, vcp, caps: Caps::parse(caps), caps_read: Instant::now() }
    }

    fn fake() -> Arc<ddc::FakeDisplay> {
        Arc::new(ddc::FakeDisplay::new())
    }

    /// The list as the app has it, for the next look.
    fn listed(
        found: &[DdcDisplay],
        merged: Vec<(MonState, Worker, bool)>,
    ) -> Vec<(DdcDisplay, MonState, Option<Worker>)> {
        found.iter().cloned().zip(merged).map(|(d, (st, w, _))| (d, st, Some(w))).collect()
    }

    /// Waits for a worker to have written `value` to a display.
    fn wrote(d: &ddc::FakeDisplay, value: u32) -> bool {
        let end = Instant::now() + Duration::from_secs(5);
        while Instant::now() < end {
            if d.writes.lock().unwrap().contains(&(mccs::BRIGHTNESS, value)) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        false
    }

    #[test]
    fn a_display_found_again_carries_on_with_the_new_handle() {
        let (a, b) = (fake(), fake());
        let first = [display("A", "DELL U27", &a, "(vcp(10))"), display("B", "DELL U27 2", &b, "(vcp(10))")];
        let merged = merge_displays(Vec::new(), &first);
        assert!(merged.iter().all(|(.., new)| *new));
        let ids: Vec<u32> = merged.iter().map(|(_, w, _)| w.id()).collect();
        // The scale is known from the start, so the schedule and sync get it right.
        assert_eq!(merged[0].0.range(Setting::Backlight), (0, 100));
        assert!(merged[0].0.schedulable());
        let mut before = listed(&first, merged);
        before[0].1.values.insert(Setting::Backlight, 20);

        // A mode change: Windows drops the old handles, and there are new ones.
        a.offline.store(true, std::sync::atomic::Ordering::Relaxed);
        let (a2, b2) = (fake(), fake());
        let again = [display("A", "DELL U27", &a2, "(vcp(10))"), display("B", "DELL U27 2", &b2, "(vcp(10))")];
        let merged = merge_displays(before, &again);
        assert_eq!(
            merged.iter().map(|(_, w, new)| (w.id(), *new)).collect::<Vec<_>>(),
            [(ids[0], false), (ids[1], false)]
        );
        assert_eq!(merged[0].0.values[&Setting::Backlight], 20);
        merged[0].1.set(Setting::Backlight, Target::Abs(33));
        assert!(wrote(&a2, 33), "through the new handle");
        assert!(b2.writes.lock().unwrap().is_empty());

        // One is unplugged: the other keeps its worker, in its new place.
        let last = [display("B", "DELL U27", &b2, "(vcp(10))")];
        let merged = merge_displays(listed(&again, merged), &last);
        assert_eq!(merged.len(), 1);
        assert_eq!((merged[0].1.id(), merged[0].0.name.as_str()), (ids[1], "DELL U27"));
        merged.into_iter().for_each(|(_, w, _)| w.stop());
    }

    #[test]
    fn a_silent_display_stays_and_comes_back() {
        let a = fake();
        let first = [display("A", "DELL U27", &a, "(vcp(10 12))")];
        let merged = merge_displays(Vec::new(), &first);
        let id = merged[0].1.id();
        let mut before = listed(&first, merged);
        before[0].1.online = Some(false);
        a.offline.store(true, std::sync::atomic::Ordering::Relaxed);
        let silent = [display("A", "DELL U27", &a, "(vcp(10 12))")];
        assert!(silent[0].brightness.is_none());
        let merged = merge_displays(before, &silent);
        assert_eq!((merged[0].1.id(), merged[0].0.online), (id, Some(false)));
        // What it has and its scale are still known.
        assert_eq!(merged[0].0.settings, [Setting::Backlight, Setting::Contrast]);
        assert_eq!(merged[0].0.range(Setting::Backlight), (0, 100));
        merged.into_iter().for_each(|(_, w, _)| w.stop());
    }

    #[test]
    fn an_aoc_lists_its_modes_by_name() {
        let caps = Caps::parse("(vcp(10 14(01 02 05 0B) DC(00 0B 0C 0D 0E 0F 10 8F)))");
        let lists = ddc_lists(&caps, Maker::Aoc);
        // Without 8F, which resets the colours.
        assert_eq!(lists[&Choice::PictureMode], ["Off", "FPS", "RTS", "Racing", "Gamer1", "Gamer2", "Gamer3"]);
        assert_eq!(lists[&Choice::ColorTone], ["sRGB", "Native", "6500K", "User"]);
        let other = ddc_lists(&caps, Maker::Other);
        assert_eq!(other[&Choice::PictureMode][..3], ["Standard", "0x0B", "0x0C"]);
    }

    #[test]
    fn a_monitor_that_comes_back_is_looked_at_again() {
        let a = fake();
        let first = [display("A", "DELL U27", &a, "(vcp(10))")];
        let merged = merge_displays(Vec::new(), &first);
        assert!(merged[0].0.settling.is_some(), "it may have been switched on just now");
        let mut before = listed(&first, merged);
        before[0].1.settling = None;
        // Found again as it was: nothing to do.
        let mut before = listed(&first, merge_displays(before, &first));
        assert!(before[0].1.settling.is_none());
        // It was silent at one look and answers at the next, all between two refreshes.
        before[0].0.brightness = None;
        let silent = [DdcDisplay { brightness: None, ..first[0].clone() }];
        let before = listed(&silent, merge_displays(before, &silent));
        assert!(before[0].1.settling.is_none());
        let merged = merge_displays(before, &first);
        assert!(merged[0].0.settling.is_some());
        merged.into_iter().for_each(|(_, w, _)| w.stop());

        // Samsung monitors remember their settings, and Windows sees to a laptop screen.
        for kind in [Kind::Tizen, Kind::Panel] {
            let mut m = MonState { kind, ..Default::default() };
            m.settle(Duration::ZERO);
            assert!(m.settling.is_none());
        }
    }

    #[test]
    fn it_is_looked_at_a_few_times_while_it_settles() {
        let mut m = MonState { kind: Kind::Ddc, ..Default::default() };
        m.settle(WAKING);
        let start = m.settling.unwrap().0;
        assert_eq!(m.settle_step(start - WAKING), None, "still waking up");
        let mut looks = Vec::new();
        for s in 0..60 {
            if let Some(last) = m.settle_step(start + Duration::from_secs(s)) {
                looks.push((s, last));
            }
        }
        assert_eq!(looks, [(2, false), (6, false), (15, true)]);
        assert!(m.settling.is_none());
    }

    #[test]
    fn only_a_brightness_set_here_is_kept() {
        let mut levels = Levels::default();
        levels.heard("A", 45);
        assert_eq!(levels.get("A"), None, "tizenctl hasn't touched it");
        levels.set("A".into(), 70);
        levels.heard("B", 45);
        assert_eq!((levels.get("A"), levels.get("B")), (Some(70), None));
        // Changed with its own buttons.
        levels.heard("A", 55);
        assert_eq!(levels.get("A"), Some(55));
    }

    #[test]
    fn capabilities_read_later_are_used() {
        let a = fake();
        // Reading them failed the first time.
        let first = [display("A", "DELL U27", &a, "")];
        let merged = merge_displays(Vec::new(), &first);
        assert_eq!(merged[0].0.settings, [Setting::Backlight]);
        let id = merged[0].1.id();
        let again = [display("A", "DELL U27", &a, "(vcp(10 12 60(0F 11)))")];
        let merged = merge_displays(listed(&first, merged), &again);
        assert_eq!(merged[0].0.settings, [Setting::Backlight, Setting::Contrast]);
        assert_eq!(merged[0].0.lists[&Choice::Input], ["DP1", "HDMI1"]);
        assert_ne!(merged[0].1.id(), id, "a worker that knows them");
        assert!(!merged[0].2, "but the same display");
        merged.into_iter().for_each(|(_, w, _)| w.stop());
    }

    #[test]
    fn the_schedule_waits_for_a_display_s_scale() {
        let mut m = MonState { kind: Kind::Ddc, ..Default::default() };
        assert!(m.usable() && !m.schedulable());
        assert_eq!(m.range(Setting::Backlight), (0, 100));
        m.ranges.insert(Setting::Backlight, (0, 80));
        assert!(m.schedulable());
        assert_eq!(m.range(Setting::Backlight), (0, 80));
        m.power = Some("powerOff".into());
        assert!(!m.schedulable());
        // Samsung's scale is fixed.
        let s = MonState::default();
        assert!(s.schedulable());
        assert_eq!(s.range(Setting::Backlight), (0, 50));
    }

    #[test]
    fn other_displays_rest_while_the_screens_are_off() {
        let state = |kind| MonState { kind, ..Default::default() };
        for kind in [Kind::Ddc, Kind::Panel] {
            assert!(state(kind).resting(Some(false)));
            assert!(!state(kind).resting(Some(true)));
            assert!(!state(kind).resting(None), "Windows hasn't said yet");
        }
        assert!(!state(Kind::Tizen).resting(Some(false)), "it may be switched on by itself");
    }

    #[test]
    fn late_replies_do_not_move_a_slider_back() {
        let b = Setting::Backlight;
        let mut m = MonState::default();
        // Two steps of a drag. The monitor's answer to the first comes after the second.
        m.values.insert(b, 30);
        m.sent.insert(Field::Level(b), 8);
        m.heard_level(b, 20, 7, true);
        assert_eq!((m.values[&b], m.held.get(&b)), (30, None));
        // The answer to the last one waits for the slider to be let go.
        m.heard_level(b, 28, 8, true);
        assert_eq!((m.values[&b], m.held.get(&b)), (30, Some(&28)));
        // Later news is taken as it comes, and other settings are not held up.
        m.heard_level(b, 28, 9, false);
        m.heard_level(Setting::Volume, 5, 1, false);
        assert_eq!((m.values[&b], m.values[&Setting::Volume]), (28, 5));
    }

    #[test]
    fn a_choice_shows_at_once_and_goes_back_if_refused() {
        let mut m = MonState { picture_mode: Some("Standard".into()), ..Default::default() };
        let mode = Field::Choice(Choice::PictureMode);
        m.sent.insert(mode, 5);
        m.set_choice(Choice::PictureMode, Some("Movie".into()));
        // A refresh that began before.
        m.heard_choice(Choice::PictureMode, Some("Standard".into()), 4);
        assert_eq!(m.picture_mode.as_deref(), Some("Movie"));
        m.heard_choice(Choice::PictureMode, Some("Standard".into()), 5);
        assert_eq!(m.picture_mode.as_deref(), Some("Standard"));
    }

    #[test]
    fn a_problem_stays_until_the_same_thing_works() {
        let level = |s| Some(Field::Level(s));
        let mut m = MonState::default();
        let text = problem_text(level(Setting::Contrast), "contrast", "-32002", true, false);
        m.problem = Some(Problem { field: level(Setting::Contrast), text, at: Instant::now() });
        // Reading it again, or changing something else, doesn't solve it.
        m.worked(None);
        m.worked(level(Setting::Volume));
        assert!(m.problem(Field::Level(Setting::Contrast)).is_some_and(|t| t.contains("current mode")));
        assert!(m.problem(Field::Level(Setting::Volume)).is_none());
        m.worked(level(Setting::Contrast));
        assert!(m.problem(Field::Level(Setting::Contrast)).is_none());
    }

    #[test]
    fn a_monitor_in_the_middle_of_something_is_left_alone() {
        let mut m = MonState { doing: Some((Doing::TurningOn, Instant::now())), ..Default::default() };
        assert!(!m.usable());
        m.doing = Some((Doing::Restarting, Instant::now()));
        assert_eq!(m.doing(), Some(Doing::Restarting));
        m.new_worker();
        assert!(m.usable());
    }

    #[test]
    fn inputs_are_named_as_usual() {
        let named = ["HDMI1", "HDMI2", "DISPLAY PORT", "DisplayPort", "USB-C", "HDMI"].map(input_label);
        assert_eq!(named, ["HDMI 1", "HDMI 2", "DisplayPort", "DisplayPort", "USB-C", "HDMI"]);
    }

    #[test]
    fn window_class_matches_the_updater() {
        // The installer script and `tizenctl update` find the running tray app by it.
        assert_eq!(unsafe { MAIN_CLASS.to_string() }.unwrap(), update::TRAY_WINDOW_CLASS);
    }
}
