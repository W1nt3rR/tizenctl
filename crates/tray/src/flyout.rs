//! The panel that opens from the tray icon. The main page has a brightness slider
//! per monitor. A monitor's row opens its own page (Picture, Mode and input,
//! Power), and there are Settings and About pages. The right-click menu stays
//! short because everything is here.
//!
//! One owner-drawn Direct2D window in Material 3 style: `ui.rs` has the widgets,
//! `pages.rs` the pages. Each paint lays out and draws in one pass, so
//! hit-testing always matches what is on screen. The top bar stays put; a page
//! taller than the screen scrolls under it.

use std::cell::{Cell, RefCell};
use std::time::{Duration, Instant};

use tizen_core::Setting;
use windows::core::w;
use windows::Win32::Foundation::D2DERR_RECREATE_TARGET;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::D2D_SIZE_U;
use windows::Win32::Graphics::Direct2D::ID2D1HwndRenderTarget;
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWA_BORDER_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE,
    DWMWCP_ROUND, DWM_WINDOW_CORNER_PREFERENCE,
};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, InvalidateRect, MonitorFromPoint, ScreenToClient, ValidateRect, MONITORINFO,
    MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT, VK_DOWN, VK_END, VK_ESCAPE,
    VK_HOME, VK_LEFT, VK_NEXT, VK_PRIOR, VK_RETURN, VK_RIGHT, VK_SHIFT, VK_SPACE, VK_TAB, VK_UP,
};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::app::{app, cursor_pos, lo_word, Action, App};
use crate::gfx::{with_alpha, Painter, Rect};
use crate::pages;
use crate::theme::Theme;
use crate::ui::{slider_value, Input, Item, Ui, WIDTH};

/// The panel never grows taller than this (DIPs); longer pages scroll.
const MAX_HEIGHT: f32 = 720.0;
/// Scroll distance of one mouse wheel notch.
const WHEEL_STEP: f32 = 64.0;
/// Sent after `TrackMouseEvent` when the pointer leaves (in `Win32_UI_Controls`).
const WM_MOUSELEAVE: u32 = 0x02A3;

/// Which page the panel shows.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum Page {
    #[default]
    Main,
    /// Everything else for one monitor (index into the monitor list).
    Monitor(usize),
    Settings,
    About,
}

/// The tabs of a monitor's page.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum Section {
    #[default]
    Picture,
    Modes,
    Power,
}

/// What a control does when clicked.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Hit {
    Slider { mon: usize, setting: Setting },
    Page(Page),
    Back,
    Section(Section),
    Pair(usize),
    Setup,
    Update,
    Act(Action),
}

#[derive(Default)]
struct Layout {
    items: Vec<Item>,
    /// Height of the pinned top bar (and tabs).
    header: f32,
    /// Height of the whole page, unscrolled.
    height: f32,
}

#[derive(Default)]
pub struct Flyout {
    hwnd: Cell<HWND>,
    rt: RefCell<Option<ID2D1HwndRenderTarget>>,
    dpi: Cell<f32>,
    visible: Cell<bool>,
    hidden_at: Cell<Option<Instant>>,
    page: Cell<Page>,
    /// Where the back button of the About page leads.
    about_parent: Cell<Page>,
    section: Cell<Section>,
    drag: Cell<Option<Hit>>,
    press: Cell<Option<Hit>>,
    hover: Cell<Option<Hit>>,
    focus: Cell<Option<Hit>>,
    tracking: Cell<bool>,
    wheel: Cell<i32>,
    scroll: Cell<f32>,
    layout: RefCell<Layout>,
    /// Page height (DIPs) the window was last sized for, and the window's height.
    height: Cell<f32>,
    view: Cell<f32>,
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
                (&corner as *const DWM_WINDOW_CORNER_PREFERENCE).cast(),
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

    pub fn section(&self) -> Section {
        self.section.get()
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

    /// Opens the panel on `page` (or switches to it), from the menu.
    pub fn show_page(&self, page: Page) {
        if page == Page::About && self.page.get() != Page::Settings {
            self.about_parent.set(Page::Main);
        }
        if self.visible.get() {
            self.go(page);
        } else {
            self.page.set(page);
            self.show();
        }
    }

    pub fn hide(&self) {
        if !self.visible.replace(false) {
            return;
        }
        self.hidden_at.set(Some(Instant::now()));
        self.reset_input();
        self.page.set(Page::Main);
        self.scroll.set(0.0);
        if let Some(app) = app() {
            app.updater.dismiss();
        }
        unsafe {
            let _ = ReleaseCapture();
            let _ = ShowWindow(self.hwnd(), SW_HIDE);
        }
    }

    fn reset_input(&self) {
        self.drag.set(None);
        self.press.set(None);
        self.focus.set(None);
        self.hover.set(None);
    }

    pub fn invalidate(&self) {
        if self.visible.get() {
            unsafe {
                let _ = InvalidateRect(Some(self.hwnd()), None, false);
            }
        }
    }

    /// The page or its size changed: resize keeping the anchor.
    pub fn relayout(&self) {
        if let (true, Some(app)) = (self.visible.get(), app()) {
            self.position(app);
            self.invalidate();
        }
    }

    /// Worker results can add or remove lines (errors, notes): resize when the
    /// page's height changed.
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

    /// The monitor list changed: leave a monitor's page that no longer exists.
    pub fn clamp_page(&self, monitors: usize) {
        if let Page::Monitor(i) = self.page.get() {
            if i >= monitors {
                self.page.set(Page::Main);
                self.scroll.set(0.0);
            }
        }
    }

    /// Switches to `page`, from the top.
    fn go(&self, page: Page) {
        if page == Page::About && self.page.get() == Page::Settings {
            self.about_parent.set(Page::Settings);
        }
        if let Page::Monitor(_) = page {
            if !matches!(self.page.get(), Page::Monitor(_)) {
                self.section.set(Section::Picture);
            }
        }
        self.page.set(page);
        self.scroll.set(0.0);
        self.focus.set(None);
        self.relayout();
    }

    fn back(&self) {
        let to = match self.page.get() {
            Page::About => self.about_parent.replace(Page::Main),
            _ => Page::Main,
        };
        self.go(to);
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
            let m = (12.0 * scale) as i32;
            let work = mi.rcWork;
            let max_h = (((work.bottom - work.top - 2 * m) as f32 / scale).floor()).min(MAX_HEIGHT);
            let height = self.compose(app, None).height;
            let view = height.min(max_h);
            self.height.set(height);
            self.view.set(view);
            self.scroll.set(self.scroll.get().clamp(0.0, (height - view).max(0.0)));
            let w = (WIDTH * scale).round() as i32;
            let h = (view * scale).round() as i32;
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
        self.apply_frame(&app.theme.get());
    }

    /// Dark or light window frame, and a border in the scheme's outline colour.
    fn apply_frame(&self, t: &Theme) {
        let dark: i32 = t.dark as i32;
        let border = Theme::colorref(t.outline_variant);
        unsafe {
            let _ = DwmSetWindowAttribute(self.hwnd(), DWMWA_USE_IMMERSIVE_DARK_MODE, (&dark as *const i32).cast(), 4);
            let _ = DwmSetWindowAttribute(self.hwnd(), DWMWA_BORDER_COLOR, (&border as *const u32).cast(), 4);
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
            let p = match Painter::new(&rt, &app.gfx) {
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

    /// Lays out (and, with a painter, draws) the page: the pinned top bar, then
    /// the content shifted by the scroll position and clipped below the bar.
    fn compose(&self, app: &App, p: Option<&Painter>) -> Layout {
        let input =
            Input { hover: self.hover.get(), press: self.press.get(), focus: self.focus.get(), drag: self.drag.get() };
        let t = app.theme.get();
        let mut ui = Ui::new(p, t, &app.gfx, input);
        let page = match self.page.get() {
            Page::Monitor(i) if i >= app.mons.borrow().len() => Page::Main,
            page => page,
        };
        let scroll = self.scroll.get();
        ui.pinned = true;
        pages::header(self, app, &mut ui, page, scroll > 0.0);
        let header = ui.y;
        ui.pinned = false;
        let view = self.view.get();
        if let Some(p) = p {
            p.clip(Rect::new(0.0, header, WIDTH, (view - header).max(0.0)));
            p.offset(-scroll);
        }
        pages::content(app, &mut ui, page);
        let height = ui.y;
        if let Some(p) = p {
            p.offset(0.0);
            p.unclip();
            // A scroll indicator when the page doesn't fit.
            let (content, visible) = (height - header, view - header);
            if content > visible + 0.5 && visible > 0.0 {
                let thumb = (visible * visible / content).max(32.0);
                let y = header + scroll / (height - view) * (visible - thumb);
                p.fill(Rect::new(WIDTH - 7.0, y + 4.0, 3.0, thumb - 8.0), 1.5, with_alpha(t.on_surface_variant, 0.5));
            }
        }
        Layout { items: ui.items, header, height }
    }

    /// The control at (`x`, `y`) in window DIPs, and where it is on screen.
    fn hit(&self, x: f32, y: f32) -> Option<(Rect, Hit)> {
        let l = self.layout.borrow();
        let scroll = self.scroll.get();
        l.items.iter().find_map(|it| {
            let r = if it.pinned {
                it.rect
            } else if y < l.header {
                return None;
            } else {
                it.rect.down(-scroll)
            };
            r.contains(x, y).then_some((r, it.hit))
        })
    }

    fn scale(&self) -> f32 {
        self.dpi.get() / 96.0
    }

    fn client_dip(&self, lp: LPARAM) -> (f32, f32) {
        let x = (lp.0 & 0xFFFF) as i16 as f32;
        let y = ((lp.0 >> 16) & 0xFFFF) as i16 as f32;
        (x / self.scale(), y / self.scale())
    }

    fn on_down(&self, x: f32, y: f32) {
        let Some(app) = app() else { return };
        self.focus.set(None);
        let Some((r, h)) = self.hit(x, y) else {
            self.invalidate();
            return;
        };
        unsafe {
            SetCapture(self.hwnd());
        }
        if let Hit::Slider { mon, setting } = h {
            self.drag.set(Some(h));
            app.set_value(mon, setting, slider_value(r, x, setting.range()));
        } else {
            self.press.set(Some(h));
        }
        self.invalidate();
    }

    fn on_move(&self, x: f32, y: f32) {
        if !self.tracking.replace(true) {
            let mut tme = TRACKMOUSEEVENT {
                cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: self.hwnd(),
                dwHoverTime: 0,
            };
            unsafe {
                let _ = TrackMouseEvent(&mut tme);
            }
        }
        if let (Some(Hit::Slider { mon, setting }), Some(app)) = (self.drag.get(), app()) {
            let r =
                self.layout.borrow().items.iter().find(|it| it.hit == Hit::Slider { mon, setting }).map(|it| it.rect);
            if let Some(r) = r {
                app.set_value(mon, setting, slider_value(r, x, setting.range()));
            }
            return;
        }
        let over = self.hit(x, y).map(|(_, h)| h);
        if self.hover.replace(over) != over {
            self.invalidate();
        }
    }

    fn on_leave(&self) {
        self.tracking.set(false);
        if self.drag.get().is_none() && self.hover.replace(None).is_some() {
            self.invalidate();
        }
    }

    fn on_up(&self, x: f32, y: f32) {
        let dragged = self.drag.replace(None).is_some();
        let pressed = self.press.replace(None);
        unsafe {
            let _ = ReleaseCapture();
        }
        if !dragged {
            // A click counts where it ends on the control it started on.
            if let (Some(h), Some((_, over))) = (pressed, self.hit(x, y)) {
                if h == over {
                    self.activate(h);
                }
            }
        }
        self.hover.set(self.hit(x, y).map(|(_, h)| h));
        self.invalidate();
    }

    fn activate(&self, h: Hit) {
        let Some(app) = app() else { return };
        match h {
            Hit::Slider { .. } => {}
            Hit::Page(page) => self.go(page),
            Hit::Back => self.back(),
            Hit::Section(s) => {
                self.section.set(s);
                self.scroll.set(0.0);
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

    fn max_scroll(&self) -> f32 {
        (self.height.get() - self.view.get()).max(0.0)
    }

    fn scroll_to(&self, s: f32) {
        let s = s.clamp(0.0, self.max_scroll());
        if (s - self.scroll.get()).abs() > 0.1 {
            self.scroll.set(s);
            // What is under the pointer moved.
            let mut pt = cursor_pos();
            unsafe {
                let _ = ScreenToClient(self.hwnd(), &mut pt);
            }
            let over = self.hit(pt.x as f32 / self.scale(), pt.y as f32 / self.scale()).map(|(_, h)| h);
            self.hover.set(over.filter(|_| self.tracking.get()));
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
            Some((_, Hit::Slider { mon, setting })) => self.nudge(mon, setting, notches as i64),
            _ if self.max_scroll() > 0.0 => self.scroll_to(self.scroll.get() - notches as f32 * WHEEL_STEP),
            _ if self.page.get() == Page::Main => app.adjust_all(Setting::Backlight, notches as i64),
            _ => {}
        }
    }

    /// Moves one slider by `delta` (with linking, like dragging it).
    fn nudge(&self, mon: usize, setting: Setting, delta: i64) {
        let Some(app) = app() else { return };
        let cur = app.mons.borrow().get(mon).and_then(|m| m.values.get(&setting).copied());
        if let Some(c) = cur {
            app.set_value(mon, setting, c.saturating_add(delta));
        }
    }

    /// Tab and Shift+Tab: the next or previous control in reading order (the top
    /// bar, then top to bottom and left to right), scrolled into view.
    fn move_focus(&self, forward: bool) {
        let next = {
            let l = self.layout.borrow();
            let mut items = l.items.clone();
            items.sort_by(|a, b| {
                (!a.pinned, a.rect.y, a.rect.x)
                    .partial_cmp(&(!b.pinned, b.rect.y, b.rect.x))
                    .unwrap_or(std::cmp::Ordering::Equal)
            });
            let n = items.len();
            if n == 0 {
                return;
            }
            let at = self.focus.get().and_then(|f| items.iter().position(|it| it.hit == f));
            let k = match (at, forward) {
                (None, true) => 0,
                (None, false) => n - 1,
                (Some(k), true) => (k + 1) % n,
                (Some(k), false) => (k + n - 1) % n,
            };
            items[k]
        };
        self.focus.set(Some(next.hit));
        if !next.pinned {
            let header = self.layout.borrow().header;
            let (top, bottom) = (self.scroll.get() + header, self.scroll.get() + self.view.get());
            if next.rect.y < top + 8.0 {
                self.scroll_to(next.rect.y - header - 8.0);
            } else if next.rect.bottom() > bottom - 8.0 {
                self.scroll_to(next.rect.bottom() - self.view.get() + 8.0);
            }
        }
        self.invalidate();
    }

    fn on_key(&self, vk: u16) {
        let Some(app) = app() else { return };
        let step = app.cfg.borrow().general.step.saturating_abs().max(1);
        let shift = unsafe { GetKeyState(VK_SHIFT.0 as i32) } < 0;
        let slider = match self.focus.get() {
            Some(Hit::Slider { mon, setting }) => Some((mon, setting)),
            _ => None,
        };
        let main = self.page.get() == Page::Main;
        let v = |k: windows::Win32::UI::Input::KeyboardAndMouse::VIRTUAL_KEY| vk == k.0;
        if v(VK_ESCAPE) {
            if main {
                self.hide();
            } else {
                self.back();
            }
        } else if v(VK_TAB) {
            self.move_focus(!shift);
        } else if v(VK_RETURN) || v(VK_SPACE) {
            if let Some(h) = self.focus.get() {
                self.activate(h);
            }
        } else if let Some((mon, setting)) = slider {
            let (lo, hi) = setting.range();
            match vk {
                k if k == VK_UP.0 || k == VK_RIGHT.0 => self.nudge(mon, setting, 1),
                k if k == VK_DOWN.0 || k == VK_LEFT.0 => self.nudge(mon, setting, -1),
                k if k == VK_PRIOR.0 => self.nudge(mon, setting, step),
                k if k == VK_NEXT.0 => self.nudge(mon, setting, -step),
                k if k == VK_HOME.0 => app.set_value(mon, setting, lo),
                k if k == VK_END.0 => app.set_value(mon, setting, hi),
                _ => {}
            }
        } else if main {
            match vk {
                k if k == VK_UP.0 || k == VK_RIGHT.0 => app.adjust_all(Setting::Backlight, 1),
                k if k == VK_DOWN.0 || k == VK_LEFT.0 => app.adjust_all(Setting::Backlight, -1),
                k if k == VK_PRIOR.0 => app.adjust_all(Setting::Backlight, step),
                k if k == VK_NEXT.0 => app.adjust_all(Setting::Backlight, -step),
                _ => {}
            }
        } else {
            let page = self.view.get() - self.layout.borrow().header - 48.0;
            match vk {
                k if k == VK_UP.0 => self.scroll_to(self.scroll.get() - 48.0),
                k if k == VK_DOWN.0 => self.scroll_to(self.scroll.get() + 48.0),
                k if k == VK_PRIOR.0 => self.scroll_to(self.scroll.get() - page),
                k if k == VK_NEXT.0 => self.scroll_to(self.scroll.get() + page),
                k if k == VK_HOME.0 => self.scroll_to(0.0),
                k if k == VK_END.0 => self.scroll_to(self.max_scroll()),
                _ => {}
            }
        }
    }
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
            let (x, y) = f.client_dip(lp);
            f.on_move(x, y);
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            f.on_leave();
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let (x, y) = f.client_dip(lp);
            f.on_up(x, y);
            LRESULT(0)
        }
        WM_CAPTURECHANGED => {
            // Capture taken away mid-click (another window, a menu): no click.
            if f.drag.replace(None).is_some() || f.press.replace(None).is_some() {
                f.invalidate();
            }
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
        WM_DPICHANGED => {
            // The display's scale changed while the panel is open: `position`
            // takes the new DPI and size from the monitor it sits on.
            f.relayout();
            LRESULT(0)
        }
        WM_CLOSE => {
            f.hide();
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn about_goes_back_where_it_came_from() {
        let f = Flyout::default();
        // Not visible: navigation only records pages.
        f.page.set(Page::Settings);
        f.go(Page::About);
        assert_eq!(f.page.get(), Page::About);
        f.back();
        assert_eq!(f.page.get(), Page::Settings);
        f.back();
        assert_eq!(f.page.get(), Page::Main);
        f.go(Page::About);
        f.back();
        assert_eq!(f.page.get(), Page::Main);
    }

    #[test]
    fn monitor_pages_start_on_picture_and_close_when_the_monitor_goes() {
        let f = Flyout::default();
        f.section.set(Section::Power);
        f.go(Page::Monitor(1));
        assert_eq!(f.section(), Section::Picture);
        f.section.set(Section::Modes);
        f.go(Page::Monitor(0));
        assert_eq!(f.section(), Section::Modes);
        f.clamp_page(1);
        assert_eq!(f.page.get(), Page::Monitor(0));
        f.go(Page::Monitor(1));
        f.clamp_page(1);
        assert_eq!(f.page.get(), Page::Main);
    }
}
