//! The slider panel that opens from the tray icon.
//!
//! One owner-drawn Direct2D window. `compose` both lays out and draws in a single
//! pass, so hit-testing always matches what is on screen.

use std::cell::{Cell, RefCell};
use std::time::{Duration, Instant};

use tizen_core::probe::display_choice;
use tizen_core::{Choice, Setting};
use windows::core::w;
use windows::Win32::Foundation::D2DERR_RECREATE_TARGET;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::D2D_SIZE_U;
use windows::Win32::Graphics::Direct2D::ID2D1HwndRenderTarget;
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

use crate::app::{app, cursor_pos, lo_word, App, MonState};
use crate::gfx::{glyph, with_alpha, Painter, Rect};
use crate::theme::{rgb, Theme};
use crate::worker::Job;

pub const WIDTH: f32 = 360.0;
const VERSION: &str = env!("CARGO_PKG_VERSION");
const PAD: f32 = 16.0;
const MORE_SETTINGS: [Setting; 6] =
    [Setting::Contrast, Setting::Sharpness, Setting::Shadow, Setting::Color, Setting::Tint, Setting::Volume];

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Hit {
    Slider { mon: usize, setting: Setting },
    Link,
    More,
    Tab(usize),
    Mute(usize),
    Gear,
    Pair(usize),
    Setup,
    Update,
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

    pub fn hide(&self) {
        if !self.visible.replace(false) {
            return;
        }
        self.hidden_at.set(Some(Instant::now()));
        self.drag.set(None);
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
        let t = app.theme.get();
        let g = &app.gfx;
        let cfg = app.cfg.borrow();
        let mons = app.mons.borrow();
        let mut items = Vec::new();
        let w = WIDTH;
        let inner = w - 2.0 * PAD;
        let mut y = 14.0;

        let draw = |f: &dyn Fn(&Painter)| {
            if let Some(p) = p {
                f(p)
            }
        };

        // Header: the title, then this build's version in small grey text.
        draw(&|p| p.text("Brightness", Rect::new(PAD, y, 200.0, 28.0), &g.title, t.text));
        let version_x = PAD + g.text_width("Brightness", &g.title) + 8.0;
        draw(&|p| p.text(&format!("v{VERSION}"), Rect::new(version_x, y + 1.5, 80.0, 28.0), &g.small, t.text2));
        if mons.len() > 1 {
            let on = cfg.general.link;
            let r = Rect::new(w - PAD - 100.0, y, 100.0, 28.0);
            draw(&|p| {
                if on {
                    p.fill(r, 6.0, with_alpha(t.accent, 0.18));
                }
                p.text(
                    glyph::LINK,
                    Rect::new(r.x + 4.0, r.y, 24.0, r.h),
                    &g.icon_small,
                    if on { t.accent } else { t.text2 },
                );
                p.text(
                    if on { "Linked" } else { "Separate" },
                    Rect::new(r.x + 28.0, r.y, 70.0, r.h),
                    &g.small,
                    if on { t.text } else { t.text2 },
                );
            });
            items.push((r, Hit::Link));
        }
        y += 38.0;

        if mons.is_empty() {
            draw(&|p| p.text("No monitors set up yet.", Rect::new(PAD, y, inner, 24.0), &g.text, t.text2));
            y += 32.0;
            let r = Rect::new(PAD, y, 150.0, 32.0);
            draw(&|p| {
                p.fill(r, 6.0, t.accent);
                p.text("Set up monitors", r, &g.small_center, t.on_accent);
            });
            items.push((r, Hit::Setup));
            y += 44.0;
        }

        for (i, m) in mons.iter().enumerate() {
            let value = m.values.get(&Setting::Backlight).copied();
            let enabled = m.usable() && value.is_some();
            draw(&|p| p.text(&m.name, Rect::new(PAD, y, inner - 130.0, 22.0), &g.text, t.text));
            let status_rect = Rect::new(w - PAD - 130.0, y, 130.0, 22.0);
            if m.needs_pair {
                draw(&|p| p.text("Pair again ›", status_rect, &g.small_right, t.danger));
                items.push((status_rect, Hit::Pair(i)));
            } else if m.online == Some(false) {
                draw(&|p| p.text("offline", status_rect, &g.small_right, t.text2));
            } else {
                let s = value.map(|v| v.to_string()).unwrap_or_else(|| "…".into());
                draw(&|p| p.text(&s, status_rect, &g.text_right, t.text));
            }
            y += 24.0;
            let track = Rect::new(PAD + 24.0, y, inner - 24.0, 28.0);
            draw(&|p| {
                p.text(glyph::SUN, Rect::new(PAD - 2.0, y, 24.0, 28.0), &g.icon_small, t.text2);
                slider(
                    p,
                    &t,
                    track,
                    value,
                    Setting::Backlight.range(),
                    enabled,
                    self.drag.get() == Some(Hit::Slider { mon: i, setting: Setting::Backlight }),
                );
            });
            if enabled {
                items.push((track, Hit::Slider { mon: i, setting: Setting::Backlight }));
            }
            y += 32.0;
            if let Some(err) = &m.error {
                draw(&|p| p.text(err, Rect::new(PAD, y, inner, 18.0), &g.small, t.danger));
                y += 20.0;
            } else if m.energy_saving.as_deref() == Some("On") {
                draw(&|p| {
                    p.text(
                        "Energy Saving Solution is on: brightness is locked",
                        Rect::new(PAD, y, inner, 18.0),
                        &g.small,
                        t.danger,
                    )
                });
                y += 20.0;
            }
            y += 6.0;
        }

        if !mons.is_empty() {
            draw(&|p| p.fill(Rect::new(PAD, y, inner, 1.0), 0.0, t.divider));
            y += 7.0;
            let expanded = self.expanded.get();
            let r = Rect::new(PAD - 6.0, y, inner + 12.0, 30.0);
            draw(&|p| {
                p.text("More settings", Rect::new(PAD, y, 200.0, 30.0), &g.text, t.text2);
                p.text(
                    if expanded { glyph::CHEVRON_UP } else { glyph::CHEVRON_DOWN },
                    Rect::new(w - PAD - 24.0, y, 24.0, 30.0),
                    &g.icon_small,
                    t.text2,
                );
            });
            items.push((r, Hit::More));
            y += 34.0;

            if expanded {
                let tab = self.tab.get().min(mons.len() - 1);
                if mons.len() > 1 {
                    let mut x = PAD;
                    for (i, m) in mons.iter().enumerate() {
                        let tw = (m.name.chars().count() as f32 * 7.5 + 28.0).max(64.0);
                        let r = Rect::new(x, y, tw, 28.0);
                        let sel = i == tab;
                        draw(&|p| {
                            p.fill(r, 14.0, if sel { t.accent } else { t.hover });
                            p.text(&m.name, r, &g.small_center, if sel { t.on_accent } else { t.text });
                        });
                        items.push((r, Hit::Tab(i)));
                        x += tw + 8.0;
                    }
                    y += 38.0;
                }
                let m = &mons[tab];
                for s in MORE_SETTINGS {
                    let v = m.values.get(&s).copied();
                    let enabled = m.usable() && v.is_some();
                    draw(&|p| {
                        p.text(s.label(), Rect::new(PAD, y, 200.0, 20.0), &g.small, t.text2);
                        p.text(
                            &v.map(|v| v.to_string()).unwrap_or_default(),
                            Rect::new(w - PAD - 60.0, y, 60.0, 20.0),
                            &g.small_right,
                            t.text,
                        );
                    });
                    y += 20.0;
                    let track = Rect::new(PAD, y, inner, 28.0);
                    draw(&|p| {
                        slider(
                            p,
                            &t,
                            track,
                            v,
                            s.range(),
                            enabled,
                            self.drag.get() == Some(Hit::Slider { mon: tab, setting: s }),
                        )
                    });
                    if enabled {
                        items.push((track, Hit::Slider { mon: tab, setting: s }));
                    }
                    y += 32.0;
                }
                let muted = m.mute == Some(true);
                let r = Rect::new(PAD, y, 112.0, 30.0);
                draw(&|p| {
                    p.fill(r, 6.0, t.hover);
                    p.text(
                        if muted { glyph::MUTE } else { glyph::VOLUME },
                        Rect::new(r.x + 4.0, r.y, 26.0, r.h),
                        &g.icon_small,
                        t.text,
                    );
                    p.text(
                        if muted { "Muted" } else { "Sound on" },
                        Rect::new(r.x + 30.0, r.y, 80.0, r.h),
                        &g.small,
                        t.text,
                    );
                });
                if m.usable() {
                    items.push((r, Hit::Mute(tab)));
                }
                let info = info_line(m);
                draw(&|p| p.text(&info, Rect::new(PAD + 122.0, y, inner - 122.0, 30.0), &g.small_right, t.text2));
                y += 40.0;
            }
        }

        // Update banner: icon, text and an optional button on the first row, an
        // optional detail line under it.
        if let Some(b) = app.updater.banner() {
            let r = Rect::new(PAD, y, inner, if b.detail.is_some() { 60.0 } else { 44.0 });
            let button = b.button.map(|label| {
                let bw = if label.len() > 10 { 132.0 } else { 92.0 };
                (label, Rect::new(r.right() - 7.0 - bw, y + 7.0, bw, 30.0))
            });
            let tx = PAD + 38.0;
            let text_w = r.right() - 12.0 - tx - button.map_or(0.0, |(_, br)| br.w + 8.0);
            let tone = if b.error { t.danger } else { t.accent };
            draw(&|p| {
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
                items.push((br, Hit::Update));
            }
            y += r.h + 12.0;
        }

        // Footer
        draw(&|p| p.fill(Rect::new(PAD, y, inner, 1.0), 0.0, t.divider));
        y += 7.0;
        let problem = app.hotkey_problem.borrow().clone();
        let (status, color) = match problem {
            Some(pr) => (format!("Hotkey problem: {pr}"), t.danger),
            None => (
                app.schedule_status()
                    .unwrap_or_else(|| format!("Hotkeys: {} / {}", cfg.general.hotkey_up, cfg.general.hotkey_down)),
                t.text2,
            ),
        };
        draw(&|p| p.text(&status, Rect::new(PAD, y, inner - 40.0, 30.0), &g.small, color));
        let gear = Rect::new(w - PAD - 30.0, y, 30.0, 30.0);
        draw(&|p| p.text(glyph::SETTINGS, gear, &g.icon, t.text2));
        items.push((gear, Hit::Gear));
        y += 30.0 + 10.0;

        Layout { items, height: y }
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
            Hit::Link => app.toggle_link(),
            Hit::More => {
                self.expanded.set(!self.expanded.get());
                self.relayout();
            }
            Hit::Tab(i) => {
                self.tab.set(i);
                self.invalidate();
            }
            Hit::Mute(i) => {
                let m = app.mons.borrow().get(i).and_then(|m| m.mute).unwrap_or(false);
                app.job(i, Job::Mute(!m));
            }
            Hit::Gear => {
                let p = cursor_pos();
                app.show_menu(p.x, p.y);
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
                    app.set_value(mon, setting, c + notches as i64);
                }
            }
            _ => app.adjust_all(Setting::Backlight, notches as i64),
        }
    }

    fn on_key(&self, vk: u16) {
        let Some(app) = app() else { return };
        let step = app.cfg.borrow().general.step.saturating_abs().max(1);
        match vk {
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

fn info_line(m: &MonState) -> String {
    let mut parts = Vec::new();
    if let Some(pm) = &m.picture_mode {
        parts.push(pm.clone());
    }
    if let Some(ct) = &m.color_tone {
        parts.push(display_choice(Choice::ColorTone, ct));
    }
    if let Some(i) = &m.input {
        parts.push(i.clone());
    }
    parts.join(" · ")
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
