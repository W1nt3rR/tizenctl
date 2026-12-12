//! The panel that opens from the tray icon: brightness sliders, and every other
//! control behind a click ("More settings", the Settings and About pages). The
//! right-click menu stays short because everything is here.
//!
//! One owner-drawn Direct2D window. `compose` both lays out and draws in a single
//! pass, so hit-testing always matches what is on screen.

use std::cell::{Cell, RefCell};
use std::time::{Duration, Instant};

use tizen_core::probe::display_choice;
use tizen_core::{autostart, Channel, Choice, FollowPower, Setting};
use windows::core::w;
use windows::Win32::Foundation::D2DERR_RECREATE_TARGET;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::{D2D1_COLOR_F, D2D_SIZE_U};
use windows::Win32::Graphics::Direct2D::ID2D1HwndRenderTarget;
use windows::Win32::Graphics::DirectWrite::IDWriteTextFormat;
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND,
};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, InvalidateRect, MonitorFromPoint, ScreenToClient, ValidateRect, MONITORINFO,
    MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    ReleaseCapture, SetCapture, VK_DOWN, VK_ESCAPE, VK_LEFT, VK_NEXT, VK_PRIOR, VK_RIGHT, VK_UP,
};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::app::{app, cursor_pos, lo_word, Action, App};
use crate::gfx::{glyph, with_alpha, Gfx, Painter, Rect};
use crate::theme::{rgb, Theme};

pub const WIDTH: f32 = 360.0;
const VERSION: &str = env!("CARGO_PKG_VERSION");
const PAD: f32 = 16.0;
/// Content width between the paddings.
const INNER: f32 = WIDTH - 2.0 * PAD;
const MORE_SETTINGS: [Setting; 6] =
    [Setting::Contrast, Setting::Sharpness, Setting::Shadow, Setting::Color, Setting::Tint, Setting::Volume];

/// Which page the panel shows.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum Page {
    #[default]
    Main,
    Settings,
    About,
}

/// The parts of "More settings" for one monitor.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum Section {
    #[default]
    Picture,
    Modes,
    Power,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Hit {
    Slider { mon: usize, setting: Setting },
    More,
    Tab(usize),
    Section(Section),
    Page(Page),
    Pair(usize),
    Setup,
    Update,
    Act(Action),
}

#[derive(Default)]
struct Layout {
    items: Vec<(Rect, Hit)>,
    height: f32,
}

#[derive(Default)]
pub struct Flyout {
    hwnd: Cell<HWND>,
    rt: RefCell<Option<ID2D1HwndRenderTarget>>,
    dpi: Cell<f32>,
    visible: Cell<bool>,
    hidden_at: Cell<Option<Instant>>,
    expanded: Cell<bool>,
    tab: Cell<usize>,
    page: Cell<Page>,
    section: Cell<Section>,
    drag: Cell<Option<Hit>>,
    wheel: Cell<i32>,
    layout: RefCell<Layout>,
    /// Content height (DIPs) the window was last sized for.
    height: Cell<f32>,
}

impl Flyout {
    pub fn create(&self) {
        unsafe {
            let hinst = GetModuleHandleW(None).unwrap_or_default();
            let wc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(flyout_wndproc),
                hInstance: hinst.into(),
                hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                lpszClassName: w!("TizenCtlFlyout"),
                ..Default::default()
            };
            RegisterClassExW(&wc);
            let hwnd = CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
                w!("TizenCtlFlyout"),
                w!("Monitor brightness"),
                WS_POPUP,
                0,
                0,
                360,
                300,
                None,
                None,
                Some(hinst.into()),
                None,
            )
            .expect("create flyout window");
            let corner = DWMWCP_ROUND;
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_WINDOW_CORNER_PREFERENCE,
                (&corner as *const windows::Win32::Graphics::Dwm::DWM_WINDOW_CORNER_PREFERENCE).cast(),
                std::mem::size_of_val(&corner) as u32,
            );
            self.hwnd.set(hwnd);
        }
        self.dpi.set(96.0);
    }

    pub fn hwnd(&self) -> HWND {
        self.hwnd.get()
    }

    pub fn is_visible(&self) -> bool {
        self.visible.get()
    }

    pub fn toggle(&self) {
        if self.visible.get() {
            self.hide();
        } else if self.hidden_at.get().is_some_and(|t| t.elapsed() < Duration::from_millis(350)) {
            // The click on the tray icon deactivated (and hid) us a moment ago: stay hidden.
        } else {
            self.show();
        }
    }

    pub fn show(&self) {
        let Some(app) = app() else { return };
        self.position(app);
        self.visible.set(true);
        unsafe {
            let _ = ShowWindow(self.hwnd(), SW_SHOW);
            let _ = SetForegroundWindow(self.hwnd());
            let _ = InvalidateRect(Some(self.hwnd()), None, false);
        }
        app.osd.hide();
        app.refresh_all(true);
    }

    /// Opens the panel on `page` (or switches to it).
    pub fn show_page(&self, page: Page) {
        self.page.set(page);
        if self.visible.get() {
            self.relayout();
        } else {
            self.show();
        }
    }

    pub fn hide(&self) {
        if !self.visible.replace(false) {
            return;
        }
        self.hidden_at.set(Some(Instant::now()));
        self.drag.set(None);
        self.page.set(Page::Main);
        if let Some(app) = app() {
            app.updater.dismiss();
        }
        unsafe {
            let _ = ReleaseCapture();
            let _ = ShowWindow(self.hwnd(), SW_HIDE);
        }
    }

    pub fn invalidate(&self) {
        if self.visible.get() {
            unsafe {
                let _ = InvalidateRect(Some(self.hwnd()), None, false);
            }
        }
    }

    /// Size may change (monitors added, "More" toggled): resize keeping the anchor.
    pub fn relayout(&self) {
        if let (true, Some(app)) = (self.visible.get(), app()) {
            self.position(app);
            self.invalidate();
        }
    }

    /// Worker results can add or remove lines (errors, notes): resize when the
    /// content height changed, so the footer is never pushed off the bottom.
    pub fn refit(&self) {
        let Some(app) = app() else { return };
        if !self.visible.get() {
            return;
        }
        if (self.compose(app, None).height - self.height.get()).abs() > 0.5 {
            self.position(app);
        }
        self.invalidate();
    }

    pub fn tab_clamp(&self, n: usize) {
        if self.tab.get() >= n {
            self.tab.set(0);
        }
    }

    fn position(&self, app: &App) {
        let anchor = app.icon_rect().unwrap_or_else(|| {
            let p = cursor_pos();
            RECT { left: p.x, top: p.y, right: p.x + 1, bottom: p.y + 1 }
        });
        let center = POINT { x: (anchor.left + anchor.right) / 2, y: (anchor.top + anchor.bottom) / 2 };
        unsafe {
            let hmon = MonitorFromPoint(center, MONITOR_DEFAULTTONEAREST);
            let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
            let _ = GetMonitorInfoW(hmon, &mut mi);
            let (mut dx, mut dy) = (96u32, 96u32);
            let _ = GetDpiForMonitor(hmon, MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
            let dpi = dx as f32;
            self.dpi.set(dpi);
            let scale = dpi / 96.0;
            let h_dip = self.compose(app, None).height;
            self.height.set(h_dip);
            let w = (WIDTH * scale).round() as i32;
            let h = (h_dip * scale).round() as i32;
            let m = (12.0 * scale) as i32;
            let work = mi.rcWork;
            let y = if center.y >= work.bottom {
                work.bottom - h - m
            } else if center.y <= work.top {
                work.top + m
            } else {
                (center.y - h / 2).clamp(work.top + m, (work.bottom - h - m).max(work.top + m))
            };
            let x = if center.x >= work.right {
                work.right - w - m
            } else if center.x <= work.left {
                work.left + m
            } else {
                (center.x - w / 2).clamp(work.left + m, (work.right - w - m).max(work.left + m))
            };
            let _ = SetWindowPos(self.hwnd(), Some(HWND_TOPMOST), x, y, w, h, SWP_NOACTIVATE);
            self.resize_target(w as u32, h as u32);
        }
        self.apply_dark_frame(app.theme.get().dark);
    }

    fn apply_dark_frame(&self, dark: bool) {
        let v: i32 = dark as i32;
        unsafe {
            let _ = DwmSetWindowAttribute(self.hwnd(), DWMWA_USE_IMMERSIVE_DARK_MODE, (&v as *const i32).cast(), 4);
        }
    }

    fn resize_target(&self, w: u32, h: u32) {
        if let Some(rt) = self.rt.borrow().as_ref() {
            unsafe {
                let _ = rt.Resize(&D2D_SIZE_U { width: w.max(1), height: h.max(1) });
            }
        }
    }

    fn paint(&self) {
        let Some(app) = app() else { return };
        let hwnd = self.hwnd();
        if self.rt.borrow().is_none() {
            let mut rc = RECT::default();
            unsafe {
                let _ = GetClientRect(hwnd, &mut rc);
            }
            match app.gfx.create_target(hwnd, rc.right as u32, rc.bottom as u32, self.dpi.get()) {
                Ok(rt) => *self.rt.borrow_mut() = Some(rt),
                Err(_) => return,
            }
        }
        let rt = self.rt.borrow().clone().unwrap();
        let theme = app.theme.get();
        let layout;
        let result = unsafe {
            rt.SetDpi(self.dpi.get(), self.dpi.get());
            rt.BeginDraw();
            rt.Clear(Some(&theme.bg));
            let p = match Painter::new(&rt) {
                Ok(p) => p,
                Err(_) => {
                    let _ = rt.EndDraw(None, None);
                    return;
                }
            };
            layout = self.compose(app, Some(&p));
            rt.EndDraw(None, None)
        };
        *self.layout.borrow_mut() = layout;
        if let Err(e) = result {
            if e.code() == D2DERR_RECREATE_TARGET {
                *self.rt.borrow_mut() = None;
                self.invalidate();
            }
        }
    }

    /// Lays out (and, with a painter, draws) the panel. Returns hit areas and height in DIPs.
    fn compose(&self, app: &App, p: Option<&Painter>) -> Layout {
        let mut ui = Ui { p, t: app.theme.get(), g: &app.gfx, items: Vec::new(), y: 14.0 };
        let page = self.page.get();
        match page {
            Page::Main => self.main_page(app, &mut ui),
            Page::Settings => settings_page(app, &mut ui),
            Page::About => about_page(app, &mut ui),
        }
        update_banner(app, &mut ui);
        if page == Page::Main {
            footer(app, &mut ui);
        } else {
            ui.y += 4.0;
        }
        Layout { items: ui.items, height: ui.y }
    }

    fn main_page(&self, app: &App, ui: &mut Ui) {
        let (t, g) = (ui.t, ui.g);
        let cfg = app.cfg.borrow();
        let mons = app.mons.borrow();

        // Header: the title, this build's version in small grey text, the link toggle.
        let y = ui.y;
        ui.text("Brightness", Rect::new(PAD, y, 200.0, 28.0), &g.title, t.text);
        let version_x = PAD + g.text_width("Brightness", &g.title) + 8.0;
        ui.text(&format!("v{VERSION}"), Rect::new(version_x, y + 1.5, 80.0, 28.0), &g.small, t.text2);
        if mons.len() > 1 {
            let on = cfg.general.link;
            let r = Rect::new(WIDTH - PAD - 100.0, y, 100.0, 28.0);
            ui.draw(|p| {
                if on {
                    p.fill(r, 6.0, with_alpha(t.accent, 0.18));
                }
                let icon = if on { t.accent } else { t.text2 };
                p.text(glyph::LINK, Rect::new(r.x + 4.0, r.y, 24.0, r.h), &g.icon_small, icon);
                let label = if on { "Linked" } else { "Separate" };
                p.text(label, Rect::new(r.x + 28.0, r.y, 70.0, r.h), &g.small, if on { t.text } else { t.text2 });
            });
            ui.items.push((r, Hit::Act(Action::ToggleLink)));
        }
        ui.y += 38.0;

        if mons.is_empty() {
            ui.note("No monitors set up yet.", None);
            ui.primary("Set up monitors", Hit::Setup);
            return;
        }

        for (i, m) in mons.iter().enumerate() {
            let y = ui.y;
            let value = m.values.get(&Setting::Backlight).copied();
            let enabled = m.usable() && value.is_some();
            ui.text(&m.name, Rect::new(PAD, y, INNER - 130.0, 22.0), &g.text, t.text);
            let status_rect = Rect::new(WIDTH - PAD - 130.0, y, 130.0, 22.0);
            if m.needs_pair {
                ui.text("Pair again ›", status_rect, &g.small_right, t.danger);
                ui.items.push((status_rect, Hit::Pair(i)));
            } else if m.online == Some(false) {
                ui.text("offline", status_rect, &g.small_right, t.text2);
            } else {
                let s = value.map(|v| v.to_string()).unwrap_or_else(|| "…".into());
                ui.text(&s, status_rect, &g.text_right, t.text);
            }
            let y = y + 24.0;
            let track = Rect::new(PAD + 24.0, y, INNER - 24.0, 28.0);
            let active = self.drag.get() == Some(Hit::Slider { mon: i, setting: Setting::Backlight });
            ui.draw(|p| {
                p.text(glyph::SUN, Rect::new(PAD - 2.0, y, 24.0, 28.0), &g.icon_small, t.text2);
                slider(p, &t, track, value, Setting::Backlight.range(), enabled, active);
            });
            if enabled {
                ui.items.push((track, Hit::Slider { mon: i, setting: Setting::Backlight }));
            }
            ui.y = y + 32.0;
            if let Some(err) = &m.error {
                ui.note(err, Some(t.danger));
            } else if m.energy_saving.as_deref() == Some("On") {
                ui.note("Energy Saving Solution is on: brightness is locked", Some(t.danger));
            }
            ui.y += 6.0;
        }

        // "More settings": everything else for one monitor at a time.
        ui.divider();
        let expanded = self.expanded.get();
        let y = ui.y;
        ui.draw(|p| {
            p.text("More settings", Rect::new(PAD, y, 200.0, 30.0), &g.text, t.text2);
            let chevron = if expanded { glyph::CHEVRON_UP } else { glyph::CHEVRON_DOWN };
            p.text(chevron, Rect::new(WIDTH - PAD - 24.0, y, 24.0, 30.0), &g.icon_small, t.text2);
        });
        ui.items.push((Rect::new(PAD - 6.0, y, INNER + 12.0, 30.0), Hit::More));
        ui.y += 34.0;
        if !expanded {
            return;
        }
        let tab = self.tab.get().min(mons.len() - 1);
        if mons.len() > 1 {
            let tabs: Vec<Pill> = mons
                .iter()
                .enumerate()
                .map(|(i, m)| Pill { label: &m.name, selected: i == tab, enabled: true, hit: Hit::Tab(i) })
                .collect();
            ui.pills(&tabs);
        }
        let m = &mons[tab];
        let section = self.section.get();
        let sections = [(Section::Picture, "Picture"), (Section::Modes, "Modes and input"), (Section::Power, "Power")];
        let sections: Vec<Pill> = sections
            .iter()
            .map(|&(s, label)| Pill { label, selected: s == section, enabled: true, hit: Hit::Section(s) })
            .collect();
        ui.segments(&sections);

        match section {
            Section::Picture => {
                for s in MORE_SETTINGS {
                    let y = ui.y;
                    let v = m.values.get(&s).copied();
                    let enabled = m.usable() && v.is_some();
                    ui.text(s.label(), Rect::new(PAD, y, 200.0, 20.0), &g.small, t.text2);
                    let shown = v.map(|v| v.to_string()).unwrap_or_default();
                    ui.text(&shown, Rect::new(WIDTH - PAD - 60.0, y, 60.0, 20.0), &g.small_right, t.text);
                    let track = Rect::new(PAD, y + 20.0, INNER, 28.0);
                    let active = self.drag.get() == Some(Hit::Slider { mon: tab, setting: s });
                    ui.draw(|p| slider(p, &t, track, v, s.range(), enabled, active));
                    if enabled {
                        ui.items.push((track, Hit::Slider { mon: tab, setting: s }));
                    }
                    ui.y = y + 52.0;
                }
                ui.switch_row("Mute", None, m.mute == Some(true), m.usable(), Action::MuteToggle(tab));
            }
            Section::Modes => {
                for (c, title) in [
                    (Choice::PictureMode, "Picture mode"),
                    (Choice::ColorTone, "Colour tone"),
                    (Choice::Input, "Input"),
                ] {
                    ui.heading(title);
                    let items = app.choices(tab, c);
                    let pills: Vec<Pill> = items
                        .iter()
                        .enumerate()
                        .map(|(k, it)| Pill {
                            label: &it.label,
                            selected: it.current,
                            enabled: m.usable(),
                            hit: Hit::Act(Action::Choose(tab, c, k)),
                        })
                        .collect();
                    ui.pills(&pills);
                    if c == Choice::PictureMode && items.len() <= 1 {
                        ui.note("Other modes are locked (is Game Mode on?)", None);
                    }
                    if let (Choice::ColorTone, Some(cur)) = (c, &m.color_tone) {
                        if !items.iter().any(|it| it.current) {
                            ui.note(&format!("Now {} (set on the monitor)", display_choice(c, cur)), None);
                        }
                    }
                }
            }
            Section::Power => {
                let state = match (m.online, m.power.as_deref()) {
                    (Some(false), _) => "off or unreachable",
                    (_, Some("powerOn")) => "on",
                    (_, Some("powerOff")) => "off",
                    (_, Some(other)) => other,
                    _ => "unknown",
                };
                ui.note(&format!("Power: {state}"), None);
                let on = m.power.as_deref() == Some("powerOn") && m.online != Some(false);
                ui.pills(&[
                    Pill { label: "Power on", selected: false, enabled: !on, hit: Hit::Act(Action::PowerOn(tab)) },
                    Pill {
                        label: "Power off",
                        selected: false,
                        enabled: m.usable(),
                        hit: Hit::Act(Action::PowerOff(tab)),
                    },
                    Pill { label: "Restart", selected: false, enabled: m.usable(), hit: Hit::Act(Action::Reboot(tab)) },
                ]);
                ui.link_row("Pair this monitor again", Hit::Pair(tab));
            }
        }
    }

    fn hit(&self, x: f32, y: f32) -> Option<(Rect, Hit)> {
        self.layout.borrow().items.iter().find(|(r, _)| r.contains(x, y)).copied()
    }

    fn scale(&self) -> f32 {
        self.dpi.get() / 96.0
    }

    fn client_dip(&self, lp: LPARAM) -> (f32, f32) {
        let x = (lp.0 & 0xFFFF) as i16 as f32;
        let y = ((lp.0 >> 16) & 0xFFFF) as i16 as f32;
        (x / self.scale(), y / self.scale())
    }

    fn slider_value(&self, r: Rect, x: f32, s: Setting) -> i64 {
        let (lo, hi) = s.range();
        let (x0, x1) = (r.x + THUMB, r.right() - THUMB);
        let f = ((x - x0) / (x1 - x0)).clamp(0.0, 1.0);
        lo + (f * (hi - lo) as f32).round() as i64
    }

    fn on_down(&self, x: f32, y: f32) {
        let Some(app) = app() else { return };
        let Some((r, h)) = self.hit(x, y) else { return };
        match h {
            Hit::Slider { mon, setting } => {
                self.drag.set(Some(h));
                unsafe {
                    SetCapture(self.hwnd());
                }
                app.set_value(mon, setting, self.slider_value(r, x, setting));
            }
            Hit::More => {
                self.expanded.set(!self.expanded.get());
                self.relayout();
            }
            Hit::Tab(i) => {
                self.tab.set(i);
                self.relayout();
            }
            Hit::Section(s) => {
                self.section.set(s);
                self.relayout();
            }
            Hit::Page(page) => {
                self.page.set(page);
                self.relayout();
            }
            Hit::Pair(i) => {
                self.hide();
                app.repair(i);
            }
            Hit::Setup => {
                self.hide();
                app.setup();
            }
            Hit::Update => app.updater.on_banner_click(app),
            Hit::Act(a) => app.run_action(a),
        }
        self.invalidate();
    }

    fn on_move(&self, x: f32) {
        let Some(Hit::Slider { mon, setting }) = self.drag.get() else { return };
        let Some(app) = app() else { return };
        let r = self.layout.borrow().items.iter().find(|(_, h)| *h == Hit::Slider { mon, setting }).map(|(r, _)| *r);
        if let Some(r) = r {
            app.set_value(mon, setting, self.slider_value(r, x, setting));
        }
    }

    fn on_up(&self) {
        if self.drag.replace(None).is_some() {
            unsafe {
                let _ = ReleaseCapture();
            }
            self.invalidate();
        }
    }

    fn on_wheel(&self, wp: WPARAM, lp: LPARAM) {
        let Some(app) = app() else { return };
        if self.page.get() != Page::Main {
            return;
        }
        let delta = ((wp.0 >> 16) & 0xFFFF) as i16 as i32;
        let acc = self.wheel.get() + delta;
        let notches = acc / 120;
        self.wheel.set(acc % 120);
        if notches == 0 {
            return;
        }
        let mut pt = POINT { x: (lp.0 & 0xFFFF) as i16 as i32, y: ((lp.0 >> 16) & 0xFFFF) as i16 as i32 };
        unsafe {
            let _ = ScreenToClient(self.hwnd(), &mut pt);
        }
        let (x, y) = (pt.x as f32 / self.scale(), pt.y as f32 / self.scale());
        match self.hit(x, y) {
            Some((_, Hit::Slider { mon, setting })) => {
                let cur = app.mons.borrow().get(mon).and_then(|m| m.values.get(&setting).copied());
                if let Some(c) = cur {
                    app.set_value(mon, setting, c.saturating_add(notches as i64));
                }
            }
            _ => app.adjust_all(Setting::Backlight, notches as i64),
        }
    }

    fn on_key(&self, vk: u16) {
        let Some(app) = app() else { return };
        let step = app.cfg.borrow().general.step.saturating_abs().max(1);
        match vk {
            v if v == VK_ESCAPE.0 && self.page.get() != Page::Main => {
                self.page.set(Page::Main);
                self.relayout();
            }
            v if v == VK_ESCAPE.0 => self.hide(),
            v if v == VK_UP.0 || v == VK_RIGHT.0 => app.adjust_all(Setting::Backlight, 1),
            v if v == VK_DOWN.0 || v == VK_LEFT.0 => app.adjust_all(Setting::Backlight, -1),
            v if v == VK_PRIOR.0 => app.adjust_all(Setting::Backlight, step),
            v if v == VK_NEXT.0 => app.adjust_all(Setting::Backlight, -step),
            _ => {}
        }
    }
}

const THUMB: f32 = 10.0;

fn slider(p: &Painter, t: &Theme, r: Rect, v: Option<i64>, (lo, hi): (i64, i64), enabled: bool, active: bool) {
    let cy = r.y + r.h / 2.0;
    let (x0, x1) = (r.x + THUMB, r.right() - THUMB);
    let track_color = if enabled { t.track } else { with_alpha(t.track, 0.35) };
    p.fill(Rect::new(x0, cy - 2.0, x1 - x0, 4.0), 2.0, track_color);
    let (Some(v), true) = (v, enabled) else { return };
    let f = ((v - lo) as f32 / (hi - lo) as f32).clamp(0.0, 1.0);
    let tx = x0 + (x1 - x0) * f;
    p.fill(Rect::new(x0, cy - 2.0, tx - x0, 4.0), 2.0, t.accent);
    let outer = if t.dark { rgb(0x454545) } else { rgb(0xFFFFFF) };
    p.circle(tx, cy, THUMB, outer);
    if !t.dark {
        // Hairline ring so the white thumb is visible on light backgrounds.
        p.circle(tx, cy, THUMB, with_alpha(rgb(0x000000), 0.08));
        p.circle(tx, cy, THUMB - 1.0, outer);
    }
    p.circle(tx, cy, if active { 7.0 } else { 5.5 }, t.accent);
}

/// An on/off switch.
fn switch(p: &Painter, t: &Theme, r: Rect, on: bool, enabled: bool) {
    let a = if enabled { 1.0 } else { 0.4 };
    let (cy, knob) = (r.y + r.h / 2.0, r.h / 2.0 - 4.0);
    if on {
        p.fill(r, r.h / 2.0, with_alpha(t.accent, a));
        p.circle(r.right() - r.h / 2.0, cy, knob, t.on_accent);
    } else {
        p.fill(r, r.h / 2.0, with_alpha(t.track, a));
        p.circle(r.x + r.h / 2.0, cy, knob, with_alpha(t.text2, a));
    }
}

/// A chip, segment or button.
struct Pill<'s> {
    label: &'s str,
    selected: bool,
    enabled: bool,
    hit: Hit,
}

/// One pass of laying out (and, with a painter, drawing) a page. Each row
/// advances `y`.
struct Ui<'a> {
    p: Option<&'a Painter<'a>>,
    t: Theme,
    g: &'a Gfx,
    items: Vec<(Rect, Hit)>,
    y: f32,
}

impl Ui<'_> {
    fn draw(&self, f: impl FnOnce(&Painter)) {
        if let Some(p) = self.p {
            f(p)
        }
    }

    fn text(&self, s: &str, r: Rect, f: &IDWriteTextFormat, c: D2D1_COLOR_F) {
        self.draw(|p| p.text(s, r, f, c));
    }

    fn divider(&mut self) {
        let (y, c) = (self.y, self.t.divider);
        self.draw(|p| p.fill(Rect::new(PAD, y, INNER, 1.0), 0.0, c));
        self.y += 8.0;
    }

    /// A small grey heading over the rows below it.
    fn heading(&mut self, s: &str) {
        self.text(s, Rect::new(PAD, self.y, INNER, 20.0), &self.g.small, self.t.text2);
        self.y += 22.0;
    }

    /// One line of small text, grey unless a colour is given.
    fn note(&mut self, s: &str, color: Option<D2D1_COLOR_F>) {
        self.text(s, Rect::new(PAD, self.y, INNER, 18.0), &self.g.small, color.unwrap_or(self.t.text2));
        self.y += 22.0;
    }

    /// The header of a sub-page: a back arrow and the title, both leading back.
    fn sub_header(&mut self, title: &str) {
        let (y, t, g) = (self.y, self.t, self.g);
        self.draw(|p| {
            p.text(glyph::BACK, Rect::new(PAD - 6.0, y, 28.0, 28.0), &g.icon_small, t.text);
            p.text(title, Rect::new(PAD + 26.0, y, 200.0, 28.0), &g.title, t.text);
        });
        self.items.push((Rect::new(PAD - 8.0, y, 160.0, 28.0), Hit::Page(Page::Main)));
        self.y += 40.0;
    }

    /// A label (and an optional grey second line) with a switch at the right. The
    /// whole row toggles.
    fn switch_row(&mut self, label: &str, sub: Option<&str>, on: bool, enabled: bool, act: Action) {
        let (y, t, g) = (self.y, self.t, self.g);
        let h = if sub.is_some() { 48.0 } else { 36.0 };
        let sw = Rect::new(PAD + INNER - 40.0, y + 8.0, 40.0, 20.0);
        let text_w = INNER - 52.0;
        self.draw(|p| {
            p.text(label, Rect::new(PAD, y + 4.0, text_w, 28.0), &g.text, if enabled { t.text } else { t.text2 });
            if let Some(sub) = sub {
                p.text(sub, Rect::new(PAD, y + 28.0, text_w, 18.0), &g.small, t.text2);
            }
            switch(p, &t, sw, on, enabled);
        });
        if enabled {
            self.items.push((Rect::new(PAD - 6.0, y, INNER + 12.0, h), Hit::Act(act)));
        }
        self.y += h + 4.0;
    }

    /// One accent-coloured button.
    fn primary(&mut self, label: &str, hit: Hit) {
        let (t, g, y) = (self.t, self.g, self.y);
        let r = Rect::new(PAD, y, g.text_width(label, &g.small_center) + 32.0, 32.0);
        self.draw(|p| {
            p.fill(r, 16.0, t.accent);
            p.text(label, r, &g.small_center, t.on_accent);
        });
        self.items.push((r, hit));
        self.y += 44.0;
    }

    /// Pills from left to right, wrapping onto new rows. The selected one is
    /// filled with the accent colour.
    fn pills(&mut self, pills: &[Pill]) {
        let (t, g) = (self.t, self.g);
        let (mut x, mut y) = (PAD, self.y);
        for pill in pills {
            let w = (g.text_width(pill.label, &g.small_center) + 26.0).min(INNER);
            if x > PAD && x + w > PAD + INNER {
                x = PAD;
                y += 36.0;
            }
            let r = Rect::new(x, y, w, 28.0);
            let (bg, fg) = match (pill.selected, pill.enabled) {
                (true, _) => (t.accent, t.on_accent),
                (false, true) => (t.hover, t.text),
                (false, false) => (with_alpha(t.hover, 0.4), t.text2),
            };
            self.draw(|p| {
                p.fill(r, 14.0, bg);
                p.text(pill.label, r, &g.small_center, fg);
            });
            if pill.enabled && !pill.selected {
                self.items.push((r, pill.hit));
            }
            x += w + 8.0;
        }
        self.y = y + 28.0 + 10.0;
    }

    /// Equal-width segments filling the row, one of them selected.
    fn segments(&mut self, segs: &[Pill]) {
        let (t, g, y) = (self.t, self.g, self.y);
        let w = INNER / segs.len().max(1) as f32;
        let bar = Rect::new(PAD, y, INNER, 30.0);
        self.draw(|p| p.fill(bar, 8.0, t.hover));
        for (k, seg) in segs.iter().enumerate() {
            let r = Rect::new(PAD + k as f32 * w + 2.0, y + 2.0, w - 4.0, 26.0);
            self.draw(|p| {
                if seg.selected {
                    p.fill(r, 6.0, t.accent);
                }
                p.text(seg.label, r, &g.small_center, if seg.selected { t.on_accent } else { t.text });
            });
            if !seg.selected {
                self.items.push((r, seg.hit));
            }
        }
        self.y += 30.0 + 12.0;
    }

    /// A row that leads somewhere else.
    fn link_row(&mut self, label: &str, hit: Hit) {
        let (y, t, g) = (self.y, self.t, self.g);
        self.draw(|p| {
            p.text(label, Rect::new(PAD, y, INNER - 30.0, 32.0), &g.text, t.text);
            p.text(glyph::CHEVRON_RIGHT, Rect::new(PAD + INNER - 24.0, y, 24.0, 32.0), &g.icon_small, t.text2);
        });
        self.items.push((Rect::new(PAD - 6.0, y, INNER + 12.0, 32.0), hit));
        self.y += 36.0;
    }
}

fn settings_page(app: &App, ui: &mut Ui) {
    ui.sub_header("Settings");
    let cfg = app.cfg.borrow().clone();
    let monitors = app.mons.borrow().len();

    ui.switch_row("Start with Windows", None, autostart::get().is_some(), true, Action::Autostart);
    let has_schedule = !cfg.schedule.entries.is_empty();
    let schedule =
        if has_schedule { app.schedule_status() } else { Some("Add entries in the config file to use it".into()) };
    let on = cfg.schedule.enabled && has_schedule;
    ui.switch_row("Schedule", schedule.as_deref(), on, has_schedule, Action::ToggleSchedule);
    if on {
        let pill = if app.schedule_paused() {
            Pill {
                label: "Resume the schedule now",
                selected: false,
                enabled: true,
                hit: Hit::Act(Action::ResumeSchedule),
            }
        } else {
            Pill {
                label: "Pause until the next entry",
                selected: false,
                enabled: true,
                hit: Hit::Act(Action::PauseSchedule),
            }
        };
        ui.pills(&[pill]);
    }

    ui.heading("Turn the monitors off and on with the PC");
    let f = cfg.general.follow_power;
    let follow =
        [(FollowPower::Off, "Never"), (FollowPower::Sleep, "Sleep"), (FollowPower::Display, "Sleep and display")];
    let follow: Vec<Pill> = follow
        .iter()
        .map(|&(v, label)| Pill { label, selected: f == v, enabled: true, hit: Hit::Act(Action::Follow(v)) })
        .collect();
    ui.segments(&follow);
    if monitors > 1 {
        ui.heading("All monitors");
        ui.pills(&[
            Pill { label: "Power on", selected: false, enabled: true, hit: Hit::Act(Action::AllOn) },
            Pill { label: "Power off", selected: false, enabled: true, hit: Hit::Act(Action::AllOff) },
        ]);
    }

    ui.divider();
    ui.switch_row(
        "Check for updates",
        Some("Twice a day, from GitHub"),
        cfg.general.check_updates,
        true,
        Action::ToggleCheckUpdates,
    );
    ui.heading("Release channel");
    let ch = cfg.general.update_channel;
    let channels = [(Channel::Stable, "Stable"), (Channel::Beta, "Beta")];
    let channels: Vec<Pill> = channels
        .iter()
        .map(|&(c, label)| Pill { label, selected: ch == c, enabled: true, hit: Hit::Act(Action::Channel(c)) })
        .collect();
    ui.segments(&channels);
    ui.note(
        match ch {
            Channel::Stable => "Finished releases only.",
            Channel::Beta => "Pre-releases too: new features sooner, less tested.",
        },
        None,
    );
    ui.pills(&[
        Pill { label: "Check now", selected: false, enabled: !app.updater.busy(), hit: Hit::Act(Action::CheckUpdates) },
        Pill { label: "Release notes", selected: false, enabled: true, hit: Hit::Act(Action::ReleaseNotes) },
    ]);

    ui.divider();
    ui.pills(&[
        Pill { label: "Refresh monitors", selected: false, enabled: monitors > 0, hit: Hit::Act(Action::Refresh) },
        Pill { label: "Config file", selected: false, enabled: true, hit: Hit::Act(Action::OpenConfig) },
        Pill { label: "Log", selected: false, enabled: true, hit: Hit::Act(Action::OpenLog) },
    ]);
    ui.link_row("Find and pair monitors", Hit::Setup);
    ui.link_row("About tizenctl", Hit::Page(Page::About));
}

fn about_page(app: &App, ui: &mut Ui) {
    ui.sub_header("About");
    let (t, g) = (ui.t, ui.g);
    let channel = app.cfg.borrow().general.update_channel;
    ui.text("tizenctl", Rect::new(PAD, ui.y, INNER, 26.0), &g.title, t.text);
    ui.y += 28.0;
    ui.note(&format!("Version {VERSION}, {} channel", channel.name()), None);
    ui.note("Real backlight control for Samsung Tizen monitors.", Some(t.text));
    ui.y += 4.0;
    ui.note(&app.updater.state_text(), Some(t.text));
    ui.pills(&[
        Pill { label: "Check now", selected: false, enabled: !app.updater.busy(), hit: Hit::Act(Action::CheckUpdates) },
        Pill { label: "Release notes", selected: false, enabled: true, hit: Hit::Act(Action::ReleaseNotes) },
        Pill { label: "GitHub", selected: false, enabled: true, hit: Hit::Act(Action::Website) },
    ]);
    ui.note("Settings file: %APPDATA%\\tizenctl\\config.toml", None);
    ui.note("MIT licence", None);
}

/// The update banner: icon, text and an optional button on the first row, an
/// optional detail line under it.
fn update_banner(app: &App, ui: &mut Ui) {
    let Some(b) = app.updater.banner() else { return };
    let (t, g, y) = (ui.t, ui.g, ui.y);
    let r = Rect::new(PAD, y, INNER, if b.detail.is_some() { 60.0 } else { 44.0 });
    let button = b.button.map(|label| {
        let bw = g.text_width(label, &g.small_center) + 28.0;
        (label, Rect::new(r.right() - 7.0 - bw, y + 7.0, bw, 30.0))
    });
    let tx = PAD + 38.0;
    let text_w = r.right() - 12.0 - tx - button.map_or(0.0, |(_, br)| br.w + 8.0);
    let tone = if b.error { t.danger } else { t.accent };
    ui.draw(|p| {
        p.fill(r, 8.0, with_alpha(tone, 0.14));
        p.text(b.icon, Rect::new(PAD + 10.0, y + 7.0, 24.0, 30.0), &g.icon_small, tone);
        p.text(&b.text, Rect::new(tx, y + 7.0, text_w, 30.0), &g.small, t.text);
        if let Some(d) = &b.detail {
            p.text(d, Rect::new(tx, y + 36.0, r.right() - 12.0 - tx, 18.0), &g.small, t.text2);
        }
        if let Some((label, br)) = button {
            p.fill(br, 6.0, t.accent);
            p.text(label, br, &g.small_center, t.on_accent);
        }
    });
    if let Some((_, br)) = button {
        ui.items.push((br, Hit::Update));
    }
    ui.y += r.h + 12.0;
}

/// Status on the left (hotkey problem, schedule or hotkeys), the settings gear on the right.
fn footer(app: &App, ui: &mut Ui) {
    let (t, g) = (ui.t, ui.g);
    ui.divider();
    let y = ui.y;
    let cfg = app.cfg.borrow();
    let (status, color) = match app.hotkey_problem.borrow().clone() {
        Some(pr) => (format!("Hotkey problem: {pr}"), t.danger),
        None => (
            app.schedule_status().unwrap_or_else(|| {
                let (up, down) = (cfg.general.hotkey_up.trim(), cfg.general.hotkey_down.trim());
                if up.is_empty() && down.is_empty() {
                    "Hotkeys off".to_string()
                } else {
                    format!("Hotkeys: {up} / {down}")
                }
            }),
            t.text2,
        ),
    };
    ui.text(&status, Rect::new(PAD, y, INNER - 40.0, 30.0), &g.small, color);
    let gear = Rect::new(WIDTH - PAD - 30.0, y, 30.0, 30.0);
    ui.text(glyph::SETTINGS, gear, &g.icon, t.text2);
    ui.items.push((gear, Hit::Page(Page::Settings)));
    ui.y += 40.0;
}

pub extern "system" fn flyout_wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let Some(app) = app() else { return unsafe { DefWindowProcW(hwnd, msg, wp, lp) } };
    let f = &app.flyout;
    match msg {
        WM_PAINT => {
            f.paint();
            unsafe {
                let _ = ValidateRect(Some(hwnd), None);
            }
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_SIZE => {
            f.resize_target(lo_word(lp.0), ((lp.0 >> 16) & 0xFFFF) as u32);
            LRESULT(0)
        }
        WM_ACTIVATE => {
            if lo_word(wp.0 as isize) == WA_INACTIVE {
                f.hide();
            }
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let (x, y) = f.client_dip(lp);
            f.on_down(x, y);
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let (x, _) = f.client_dip(lp);
            f.on_move(x);
            LRESULT(0)
        }
        WM_LBUTTONUP | WM_CAPTURECHANGED => {
            f.on_up();
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            f.on_wheel(wp, lp);
            LRESULT(0)
        }
        WM_KEYDOWN => {
            f.on_key(wp.0 as u16);
            LRESULT(0)
        }
        WM_RBUTTONUP => {
            let p = cursor_pos();
            app.show_menu(p.x, p.y);
            LRESULT(0)
        }
        WM_DPICHANGED => LRESULT(0),
        WM_CLOSE => {
            f.hide();
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
    }
}
