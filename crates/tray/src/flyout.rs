//! The panel that opens from the tray icon. The main page has a brightness slider
//! per monitor. A monitor's row opens its own page (Picture, Mode and input,
//! Power), and there are Settings and About pages. The right-click menu stays
//! short because everything is here.
//!
//! A GPUI window: `ui.rs` has the widgets, `pages.rs` the pages. The top bar
//! stays put; a page taller than the screen scrolls under it. The window is
//! sized to its page: it is first drawn off-screen, measured, then moved next
//! to the tray icon.
//!
//! The rest of the app is Win32 (`app.rs`). The two meet through [`Cmd`]s on one
//! channel, run by a GPUI task between updates: the app never touches a GPUI
//! window from inside GPUI, and GPUI event handlers never call into the app
//! directly (they [`later`] it), so neither re-enters the other.

use std::cell::{Cell, RefCell};
use std::time::{Duration, Instant};

use futures::channel::mpsc::{unbounded, UnboundedSender};
use futures::StreamExt;
use gpui::prelude::*;
use gpui::{
    actions, canvas, div, point, px, AsyncApp, AvailableSpace, Bounds, Context, DispatchPhase, FocusHandle,
    GraphicalEnvironment, KeyBinding, MouseButton, MouseMoveEvent, MouseUpEvent, NavigationDirection, Pixels,
    ScrollHandle, Subscription, Window, WindowBackgroundAppearance, WindowBounds, WindowHandle, WindowKind,
    WindowOptions, WindowingRequest,
};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use tizen_core::Setting;
use windows::Win32::Foundation::{HWND, POINT, RECT};
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWA_BORDER_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE,
    DWMWCP_ROUND, DWM_WINDOW_CORNER_PREFERENCE,
};
use windows::Win32::Graphics::Gdi::{
    ClientToScreen, GetMonitorInfoW, MonitorFromPoint, RedrawWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST,
    RDW_INVALIDATE, RDW_UPDATENOW,
};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::WindowsAndMessaging::{
    GetClientRect, GetWindowRect, SetForegroundWindow, SetWindowPos, ShowWindow, SystemParametersInfoW, HWND_TOPMOST,
    SET_WINDOW_POS_FLAGS, SPI_GETWHEELSCROLLLINES, SWP_NOACTIVATE, SWP_NOSIZE, SWP_SHOWWINDOW, SW_HIDE,
    SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
};

use crate::app::{app, cursor_pos, Action, App};
use crate::motion::{self, on_change};
use crate::theme::Theme;
use crate::ui::{self, hsla, slider_pos, with_alpha, Ui, TABS_H, TOP_BAR_H, WIDTH};
use crate::{log, osd, pages};

/// The panel never grows taller than this (DIPs); longer pages scroll.
const MAX_HEIGHT: f32 = 720.0;
/// Where the panel is drawn before it is shown: far above the screen.
const OFFSCREEN_Y: i32 = -32000;

actions!(tizenctl_panel, [FocusNext, FocusPrev]);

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

impl Page {
    /// How far from the main page it is.
    fn depth(self) -> u8 {
        match self {
            Page::Main => 0,
            Page::Monitor(_) | Page::Settings => 1,
            Page::About => 2,
        }
    }
}

/// How far a new page or tab slides in (DIPs).
const ENTER: f32 = 24.0;

/// The tabs of a monitor's page.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum Section {
    #[default]
    Picture,
    Modes,
    Power,
}

/// What a slider sets.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Knob {
    /// A monitor's setting.
    Level { mon: usize, setting: Setting },
    /// The app's own colour.
    Hue,
}

/// The hues to pick from, in degrees.
pub const HUES: tizen_core::settings::Range = (0, 359);

/// A slider being dragged.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Drag {
    pub knob: Knob,
    /// Where its handle is, 0 to 1 along the track. It follows the pointer smoothly,
    /// also between two values.
    pub at: f32,
    /// How far from the handle's middle it was picked up, on the same scale.
    grab: f32,
    /// The pointer has moved since. Until then the handle may glide to it.
    pub moved: bool,
}

/// A wheel that scrolls the page doesn't start moving a slider that comes under the
/// pointer, until it has rested this long.
const WHEEL_REST: Duration = Duration::from_millis(400);

/// What a control does when clicked.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Hit {
    Slider(Knob),
    Page(Page),
    Back,
    Section(Section),
    Pair(usize),
    Setup,
    Update,
    Act(Action),
}

// ---------- the bridge between the Win32 app and GPUI ----------

pub enum Cmd {
    Show,
    Hide,
    Refresh,
    /// The page measured this tall (DIPs): size the window to it.
    Place(f32),
    /// Another page, measured before it is drawn: size the window to it and show it.
    Turn(Page, f32),
    /// Drawn at the right size off-screen: move it next to the tray icon.
    Reveal,
    Osd(osd::Cmd),
    /// The panel and indicator have been hidden a while: let the GPU go.
    Release(u64),
    /// The pointer is over the tray icon.
    Prewarm,
    /// Something for the app, from a GPUI event handler.
    Call(Box<dyn FnOnce(&'static App)>),
}

thread_local! {
    static TX: RefCell<Option<UnboundedSender<Cmd>>> = const { RefCell::new(None) };
}

pub fn send(c: Cmd) {
    TX.with(|t| {
        if let Some(tx) = t.borrow().as_ref() {
            let _ = tx.unbounded_send(c);
        }
    });
}

/// Runs `f` on the app after the current GPUI event, outside GPUI's update.
pub fn later(f: impl FnOnce(&'static App) + 'static) {
    send(Cmd::Call(Box::new(f)));
}

/// Sets up the panel's fonts, keys and the command task. Call once, first.
pub fn start(cx: &mut gpui::App) {
    cx.bind_keys([
        KeyBinding::new("tab", FocusNext, Some("Panel")),
        KeyBinding::new("shift-tab", FocusPrev, Some("Panel")),
    ]);
    let (tx, mut rx) = unbounded();
    TX.with(|t| *t.borrow_mut() = Some(tx));
    cx.spawn(async move |cx: &mut AsyncApp| {
        while let Some(cmd) = rx.next().await {
            let Some(app) = app() else { continue };
            match cmd {
                Cmd::Call(f) => f(app),
                Cmd::Show => app.flyout.open(cx).await,
                Cmd::Hide => {
                    app.flyout.close();
                    release_later(cx);
                }
                Cmd::Refresh => app.flyout.redraw(cx),
                Cmd::Place(h) => app.flyout.place(h),
                Cmd::Turn(page, h) => app.flyout.turn(page, h),
                Cmd::Reveal => app.flyout.reveal(),
                Cmd::Osd(c) => app.osd.run(c, cx).await,
                Cmd::Release(generation) => release(generation, cx),
                Cmd::Prewarm => app.flyout.prewarm_now(cx).await,
            }
        }
    })
    .detach();
}

// ---------- the GPU, only while a window is shown ----------
//
// The app starts headless: GPUI then has no Direct3D device and no vsync thread
// waking it 60 times a second. Showing the panel or the indicator connects the
// GPU; once both have been hidden for a while, their windows close and the GPU
// is let go again.

/// How long the windows (and the GPU) stay after the panel and indicator hide.
const RELEASE_AFTER: Duration = Duration::from_secs(30);

thread_local! {
    /// Counts uses of the GPU, so a release planned before the last one is skipped.
    static GPU_USES: Cell<u64> = const { Cell::new(0) };
}

/// Connects the GPU if the app is headless. Windows open only while connected.
pub async fn ensure_gpu(cx: &mut AsyncApp) -> bool {
    GPU_USES.set(GPU_USES.get() + 1);
    if cx.update(|cx| cx.graphical_environment().is_some()) {
        return true;
    }
    let task = cx.update(|cx| cx.request_windowing(WindowingRequest::Windowed(GraphicalEnvironment::detect())));
    match task.await {
        Ok(()) => true,
        Err(e) => {
            log!("graphics unavailable: {e:#}");
            false
        }
    }
}

/// Plans a release of the GPU, skipped if it is used again before then.
pub fn release_later(cx: &mut AsyncApp) {
    let uses = GPU_USES.get();
    let timer = cx.background_executor().timer(RELEASE_AFTER);
    cx.spawn(async move |_: &mut AsyncApp| {
        timer.await;
        send(Cmd::Release(uses));
    })
    .detach();
}

fn release(uses: u64, cx: &mut AsyncApp) {
    let Some(app) = app() else { return };
    if uses != GPU_USES.get() || app.flyout.is_visible() || app.osd.is_visible() {
        return;
    }
    app.flyout.close_window(cx);
    app.osd.close_window(cx);
    if cx.update(|cx| cx.graphical_environment().is_some()) {
        let task = cx.update(|cx| cx.request_windowing(WindowingRequest::Headless));
        cx.spawn(async move |_: &mut AsyncApp| {
            if let Err(e) = task.await {
                log!("releasing graphics: {e:#}");
            }
        })
        .detach();
    }
}

/// Debug builds only: with `TIZENCTL_TRAY_PIN` set, the panel doesn't take the focus
/// or close without it, to try it out while the PC is in use.
fn pinned() -> bool {
    cfg!(debug_assertions) && std::env::var_os("TIZENCTL_TRAY_PIN").is_some()
}

fn to_front(hwnd: HWND) {
    if !pinned() {
        unsafe {
            let _ = SetForegroundWindow(hwnd);
        }
    }
}

/// The window's HWND.
pub fn hwnd_of(window: &Window) -> Option<HWND> {
    match HasWindowHandle::window_handle(window).ok()?.as_raw() {
        RawWindowHandle::Win32(h) => Some(HWND(h.hwnd.get() as *mut _)),
        _ => None,
    }
}

/// Rounded corners, and a border in the scheme's outline colour.
pub fn frame(hwnd: HWND, t: &Theme) {
    let corner = DWMWCP_ROUND;
    let dark: i32 = t.dark as i32;
    let border = Theme::colorref(t.outline_variant);
    unsafe {
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            (&corner as *const DWM_WINDOW_CORNER_PREFERENCE).cast(),
            4,
        );
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, (&dark as *const i32).cast(), 4);
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_BORDER_COLOR, (&border as *const u32).cast(), 4);
    }
}

/// The work area and DPI scale of the monitor nearest `p`, and the monitor's left edge.
pub fn monitor_at(p: POINT) -> (RECT, f32, i32) {
    unsafe {
        let hmon = MonitorFromPoint(p, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        let _ = GetMonitorInfoW(hmon, &mut mi);
        let (mut dx, mut dy) = (96u32, 96u32);
        let _ = GetDpiForMonitor(hmon, MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
        (mi.rcWork, dx as f32 / 96.0, mi.rcMonitor.left)
    }
}

/// Puts a window's client area (what shows) at `x, y` (and sizes it to `size`),
/// in pixels. GPUI's popups keep the frame's invisible side and bottom borders,
/// which stay outside.
pub fn set_client_rect(hwnd: HWND, x: i32, y: i32, size: Option<(i32, i32)>, flags: SET_WINDOW_POS_FLAGS) {
    let (mut wr, mut cr, mut origin) = (RECT::default(), RECT::default(), POINT::default());
    unsafe {
        let _ = GetWindowRect(hwnd, &mut wr);
        let _ = GetClientRect(hwnd, &mut cr);
        let _ = ClientToScreen(hwnd, &mut origin);
    }
    let (left, top) = (origin.x - wr.left, origin.y - wr.top);
    let right = (wr.right - wr.left) - cr.right - left;
    let bottom = (wr.bottom - wr.top) - cr.bottom - top;
    let (w, h, flags) = match size {
        Some((w, h)) => (w + left + right, h + top + bottom, flags),
        None => (0, 0, flags | SWP_NOSIZE),
    };
    unsafe {
        let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), x - left, y - top, w, h, flags);
    }
}

// ---------- the panel's state, used by the app ----------

#[derive(Default)]
pub struct Flyout {
    window: Cell<Option<WindowHandle<Panel>>>,
    hwnd: Cell<Option<HWND>>,
    visible: Cell<bool>,
    /// Drawn off-screen, waiting to be measured and moved into view.
    reveal: Cell<bool>,
    /// The height last asked for, so one frame doesn't ask twice.
    requested: Cell<f32>,
    /// Frames drawn since then at another height.
    stale: Cell<u8>,
    /// The page last on screen and its height: what the hidden window still shows.
    last_shown: Cell<Option<(Page, f32)>>,
    prewarmed: Cell<Option<Instant>>,
    /// The tallest the panel may be on its monitor (DIPs).
    max_h: Cell<f32>,
    redraw_queued: Cell<bool>,
    hidden_at: Cell<Option<Instant>>,
    page: Cell<Page>,
    /// The page on screen: `page`, or the one before it for the frame in which `page`
    /// is measured.
    drawn: Cell<Page>,
    /// Where the back button of the About page leads.
    about_parent: Cell<Page>,
    section: Cell<Section>,
    drag: Cell<Option<Drag>>,
    wheel: Cell<f32>,
    /// When the wheel last scrolled the page.
    scrolled_at: Cell<Option<Instant>>,
    /// Counts the pages and the tabs shown on screen, so that a new one comes in with a
    /// movement, and which way that one goes (DIPs).
    pages: Cell<u64>,
    tabs: Cell<u64>,
    enter: Cell<f32>,
    /// The tallest tab of a monitor's page so far. The others are drawn as tall, so
    /// that the tabs stay where they are.
    tab_h: Cell<f32>,
    scroll: ScrollHandle,
    /// How much of the page didn't fit when the scroll bar was last drawn. It is drawn
    /// before the page is laid out, so from the frame before.
    bar_max: Cell<f32>,
    /// Keyboard focus in the pinned header and in the scrolling page.
    head_focus: ui::Focus,
    body_focus: ui::Focus,
    /// Of a page that is only measured.
    next_focus: ui::Focus,
}

impl Flyout {
    pub fn is_visible(&self) -> bool {
        self.visible.get()
    }

    pub fn section(&self) -> Section {
        self.section.get()
    }

    pub fn drag(&self) -> Option<Drag> {
        self.drag.get()
    }

    /// The page doesn't fit, so it scrolls.
    fn scrolls(&self) -> bool {
        self.scroll.max_offset().y.as_f32() > 0.5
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
        self.visible.set(true);
        self.reveal.set(true);
        self.requested.set(-1.0);
        if let Some(app) = app() {
            app.osd.hide();
            app.look_again();
        }
        send(Cmd::Show);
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
            self.draw_page(page);
            self.show();
        }
    }

    pub fn hide(&self) {
        if !self.visible.replace(false) {
            return;
        }
        self.hidden_at.set(Some(Instant::now()));
        self.reveal.set(false);
        let dragged = self.drag.take();
        self.page.set(Page::Main);
        self.draw_page(Page::Main);
        if let Some(app) = app() {
            app.updater.dismiss();
            if let Some(d) = dragged {
                app.drag_ended(d.knob);
            }
        }
        send(Cmd::Hide);
    }

    /// Draws the panel again (state changed).
    pub fn invalidate(&self) {
        if self.visible.get() && !self.redraw_queued.replace(true) {
            send(Cmd::Refresh);
        }
    }

    /// The colours changed, the window's border among them.
    pub fn recolour(&self) {
        if self.visible.get() {
            later(|app| {
                if let Some(hwnd) = app.flyout.hwnd() {
                    frame(hwnd, &app.theme.get());
                }
            });
        }
        self.invalidate();
    }

    /// The page or the screen changed. The page is measured as it is
    /// drawn, and the window follows its height.
    pub fn relayout(&self) {
        self.invalidate();
    }

    /// Worker results can add or remove lines (errors, notes).
    pub fn refit(&self) {
        self.invalidate();
    }

    /// The monitor list changed: leave a monitor's page that no longer exists.
    pub fn clamp_page(&self, monitors: usize) {
        if let Page::Monitor(i) = self.page.get() {
            if i >= monitors {
                self.page.set(Page::Main);
                self.draw_page(Page::Main);
            }
        }
    }

    /// Switches to `page`, from the top. On screen, [`Flyout::turn`] does it.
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
        if !self.visible.get() || self.reveal.get() {
            self.draw_page(page);
        }
        self.relayout();
    }

    /// `page` is the one on screen from the next frame on, from the top.
    fn draw_page(&self, page: Page) {
        if self.drawn.replace(page) != page {
            self.tab_h.set(0.0);
        }
        self.scroll_to(0.0);
    }

    fn back(&self) {
        let to = match self.page.get() {
            Page::About => self.about_parent.replace(Page::Main),
            _ => Page::Main,
        };
        self.go(to);
    }

    fn scroll_to(&self, y: f32) {
        let max = self.scroll.max_offset().y.as_f32();
        self.scroll.set_offset(point(px(0.0), px(-y.clamp(0.0, max.max(0.0)))));
    }

    fn scroll_by(&self, dy: f32) {
        self.scroll_to(-self.scroll.offset().y.as_f32() + dy);
    }

    fn activate(&self, app: &App, h: Hit) {
        match h {
            Hit::Slider(_) => {}
            Hit::Page(page) => self.go(page),
            Hit::Back => self.back(),
            Hit::Section(s) => {
                let old = self.section.replace(s);
                if old != s {
                    self.tabs.set(self.tabs.get() + 1);
                    self.enter.set(if s as u8 > old as u8 { ENTER } else { -ENTER });
                }
                self.scroll_to(0.0);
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
            Hit::Update => app.updater.on_click(app),
            Hit::Act(a) => app.run_action(a),
        }
        self.invalidate();
    }

    /// Adds up the wheel's movement. Returns the whole notches.
    fn notches(&self, lines: f32) -> i64 {
        let acc = self.wheel.get() + lines / lines_per_notch();
        self.wheel.set(acc.fract());
        acc.trunc() as i64
    }

    /// Moves one slider by `delta` (with linking, like dragging it).
    fn nudge(app: &App, knob: Knob, delta: i64) {
        let cur = match knob {
            Knob::Level { mon, setting } => app.mons.borrow().get(mon).and_then(|m| m.values.get(&setting).copied()),
            Knob::Hue => Some(app.hue().into()),
        };
        if let Some(c) = cur {
            Flyout::set(app, knob, c.saturating_add(delta));
        }
    }

    fn set(app: &App, knob: Knob, v: i64) {
        match knob {
            Knob::Level { mon, setting } => app.set_value(mon, setting, v),
            Knob::Hue => app.set_hue(Some(v.clamp(HUES.0, HUES.1) as u16)),
        }
    }

    // ---------- the window (in the command task, never inside GPUI) ----------

    fn hwnd(&self) -> Option<HWND> {
        self.hwnd.get()
    }

    /// The panel's window, created hidden if there is none.
    async fn window(&self, cx: &mut AsyncApp) -> Option<WindowHandle<Panel>> {
        if let Some(h) = self.window.get() {
            return Some(h);
        }
        self.last_shown.set(None);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds {
                origin: point(px(0.0), px(OFFSCREEN_Y as f32)),
                size: gpui::size(px(WIDTH), px(400.0)),
            })),
            titlebar: None,
            focus: false,
            show: false,
            kind: WindowKind::PopUp,
            is_movable: false,
            is_resizable: false,
            is_minimizable: false,
            window_background: WindowBackgroundAppearance::Opaque,
            // Every frame, also while another window has the focus.
            inactive_frame_interval: None,
            ..Default::default()
        };
        let task = cx.update(|cx| cx.open_window(options, |window, cx| cx.new(|cx| Panel::new(window, cx))));
        let h = task.await.ok()?;
        self.hwnd.set(h.update(cx, |_, window, _| hwnd_of(window)).ok().flatten());
        self.window.set(Some(h));
        Some(h)
    }

    /// The pointer is over the tray icon: get the GPU and the window ready, so a
    /// click opens the panel at once. Let go again later if no click comes.
    pub fn prewarm(&self) {
        let recent = self.prewarmed.get().is_some_and(|t| t.elapsed() < Duration::from_secs(5));
        if !self.visible.get() && !recent {
            self.prewarmed.set(Some(Instant::now()));
            send(Cmd::Prewarm);
        }
    }

    async fn prewarm_now(&self, cx: &mut AsyncApp) {
        if !self.visible.get() && ensure_gpu(cx).await && self.window(cx).await.is_some() {
            release_later(cx);
        }
    }

    async fn open(&self, cx: &mut AsyncApp) {
        if !self.visible.get() || !ensure_gpu(cx).await {
            return;
        }
        let center = self.anchor_center();
        let (work, scale, left) = monitor_at(center);
        self.max_h.set(Self::max_height(work, scale));
        cx.update(motion::follow_windows);
        let Some(handle) = self.window(cx).await else { return };
        let (Some(hwnd), Some(app)) = (self.hwnd(), app()) else { return };
        let _ = handle.update(cx, |panel, window, cx| {
            window.focus(&panel.focus, cx);
            window.refresh();
        });
        let w = (WIDTH * scale).round() as i32;
        match self.last_shown.get() {
            // The page it last showed, still on the window: show it right away,
            // at that size. The next frame brings it up to date.
            Some((page, h)) if page == self.page.get() => {
                self.reveal.set(false);
                self.requested.set(h);
                let (x, y, w, hp) = Self::position(center, work, scale, h);
                frame(hwnd, &app.theme.get());
                set_client_rect(hwnd, x, y, Some((w, hp)), SWP_SHOWWINDOW);
                to_front(hwnd);
            }
            // Otherwise off-screen first, so GPUI draws (and measures) the page
            // before anyone sees it.
            _ => {
                let h = (self.max_h.get().min(400.0) * scale).round() as i32;
                set_client_rect(hwnd, left, OFFSCREEN_Y, Some((w, h)), SWP_NOACTIVATE | SWP_SHOWWINDOW);
            }
        }
    }

    /// Closes the window (the GPU is about to go).
    fn close_window(&self, cx: &mut AsyncApp) {
        if let Some(h) = self.window.take() {
            let _ = h.update(cx, |_, window, _| window.remove_window());
        }
        self.hwnd.set(None);
        self.last_shown.set(None);
    }

    fn close(&self) {
        if let (false, Some(hwnd)) = (self.visible.get(), self.hwnd()) {
            unsafe {
                let _ = ShowWindow(hwnd, SW_HIDE);
            }
        }
    }

    fn redraw(&self, cx: &mut AsyncApp) {
        self.redraw_queued.set(false);
        if let Some(h) = self.window.get() {
            let _ = h.update(cx, |_, window, _| window.refresh());
        }
    }

    fn anchor_center(&self) -> POINT {
        let anchor = app().and_then(|a| a.icon_rect()).unwrap_or_else(|| {
            let p = cursor_pos();
            RECT { left: p.x, top: p.y, right: p.x + 1, bottom: p.y + 1 }
        });
        POINT { x: (anchor.left + anchor.right) / 2, y: (anchor.top + anchor.bottom) / 2 }
    }

    fn max_height(work: RECT, scale: f32) -> f32 {
        let m = (12.0 * scale) as i32;
        (((work.bottom - work.top - 2 * m) as f32 / scale).floor()).min(MAX_HEIGHT)
    }

    /// Called as the page is drawn: the window should be `header + content` tall.
    fn measured(&self, header: f32, content: f32, viewport: f32) {
        if !self.visible.get() || self.max_h.get() <= 0.0 {
            return;
        }
        // The page got longer or shorter: draw the scroll bar for what it is now.
        if ((header + content - viewport).max(0.0) - self.bar_max.get()).abs() > 1.0 {
            self.invalidate();
        }
        let mut want = header + content;
        if let Page::Monitor(_) = self.drawn.get() {
            want = want.max(self.tab_h.get());
            self.tab_h.set(want);
        }
        let want = self.fitting(want, header);
        if (want - viewport).abs() <= 1.0 {
            self.stale.set(0);
            if self.reveal.replace(false) {
                send(Cmd::Reveal);
            } else {
                self.last_shown.set(Some((self.drawn.get(), want)));
            }
        } else if (self.requested.get() - want).abs() > 0.5 {
            self.requested.set(want);
            self.stale.set(0);
            send(Cmd::Place(want));
        } else if self.reveal.get() && self.stale.replace(self.stale.get() + 1) >= 2 {
            // Asked for this size twice and didn't get it: show what there is.
            self.reveal.set(false);
            send(Cmd::Reveal);
        }
    }

    /// The height of the window for a page this tall.
    fn fitting(&self, page: f32, header: f32) -> f32 {
        page.min(self.max_h.get().max(header)).ceil()
    }

    /// Goes to a page that was just measured. The window has its size before the page is
    /// first drawn, so that it doesn't flash up in the size of the page before.
    fn turn(&self, page: Page, h: f32) {
        if !self.visible.get() || self.page.get() != page || self.drawn.get() == page {
            return;
        }
        // Further into the app comes from the right, going back from the left.
        self.enter.set(if page.depth() >= self.drawn.get().depth() { ENTER } else { -ENTER });
        self.pages.set(self.pages.get() + 1);
        self.draw_page(page);
        self.requested.set(h);
        self.stale.set(0);
        self.invalidate();
        send(Cmd::Place(h));
    }

    /// Sizes the window to `h` DIPs: off-screen while it waits to be revealed,
    /// else next to the tray icon.
    fn place(&self, h: f32) {
        let Some(hwnd) = self.hwnd() else { return };
        if !self.visible.get() {
            return;
        }
        let center = self.anchor_center();
        let (work, scale, left) = monitor_at(center);
        self.max_h.set(Self::max_height(work, scale));
        let (x, y, w, hp) = Self::position(center, work, scale, h);
        let (x, y) = if self.reveal.get() { (left, OFFSCREEN_Y) } else { (x, y) };
        set_client_rect(hwnd, x, y, Some((w, hp)), SWP_NOACTIVATE);
        // Draw it now: until the next frame, Windows would show the old picture in the
        // new size.
        unsafe {
            let _ = RedrawWindow(Some(hwnd), None, None, RDW_INVALIDATE | RDW_UPDATENOW);
        }
    }

    /// Drawn at its size off-screen: move it (only move) next to the tray icon.
    fn reveal(&self) {
        let (Some(hwnd), Some(app)) = (self.hwnd(), app()) else { return };
        if !self.visible.get() {
            return;
        }
        let center = self.anchor_center();
        let (work, scale, _) = monitor_at(center);
        let mut client = RECT::default();
        unsafe {
            let _ = GetClientRect(hwnd, &mut client);
        }
        let (x, y, _, _) = Self::position(center, work, scale, client.bottom as f32 / scale);
        frame(hwnd, &app.theme.get());
        set_client_rect(hwnd, x, y, None, if pinned() { SWP_SHOWWINDOW | SWP_NOACTIVATE } else { SWP_SHOWWINDOW });
        to_front(hwnd);
    }

    /// Where a panel `h` DIPs tall goes: by the tray icon, inside the work area.
    fn position(center: POINT, work: RECT, scale: f32, h: f32) -> (i32, i32, i32, i32) {
        let m = (12.0 * scale) as i32;
        let w = (WIDTH * scale).round() as i32;
        let h = (h * scale).round() as i32;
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
        (x, y, w, h)
    }
}

// ---------- event entry points for the widgets (inside GPUI: they defer) ----------

/// A control was clicked, or pressed with Enter or Space.
pub fn activate(hit: Hit) {
    later(move |app| app.flyout.activate(app, hit));
}

pub fn dragging() -> Option<Drag> {
    app().and_then(|a| a.flyout.drag())
}

/// The mouse went down on a slider at `x`. `handle`: where its handle is. Picked up by
/// the handle, the slider moves with the pointer from where it is; pressed anywhere
/// else, it goes to the pointer.
pub fn start_drag(knob: Knob, x: f32, handle: Option<f32>) {
    let Some(app) = app() else { return };
    let pos = slider_pos(x);
    let near = handle.filter(|h| ((pos - h) * ui::SLIDER_W).abs() <= 10.0);
    let (at, grab) = near.map_or((pos.clamp(0.0, 1.0), 0.0), |h| (h, pos - h));
    let drag = Drag { knob, at, grab, moved: false };
    app.flyout.drag.set(Some(drag));
    if near.is_none() {
        drag_value(drag);
    }
    app.flyout.invalidate();
}

/// The pointer moved to `x` with the button down.
fn drag_to(x: f32, window: &mut Window) {
    let Some((app, d)) = app().and_then(|a| a.flyout.drag().map(|d| (a, d))) else { return };
    let d = Drag { at: (slider_pos(x) - d.grab).clamp(0.0, 1.0), moved: true, ..d };
    app.flyout.drag.set(Some(d));
    window.refresh();
    drag_value(d);
}

fn drag_value(d: Drag) {
    let v = ui::slider_value(d.at, range_of(d.knob));
    later(move |app| match d.knob {
        Knob::Level { mon, setting } => app.set_value(mon, setting, v),
        // Saved once it is let go.
        Knob::Hue => app.show_hue(v as u16),
    });
}

fn end_drag() {
    if let Some(d) = app().and_then(|a| a.flyout.drag.take()) {
        later(move |app| app.drag_ended(d.knob));
    }
}

/// Wheel notches over a slider: one step per notch, of the same share of every range.
/// False if they are for the page: one that doesn't fit scrolls, and only the
/// brightness sliders of the main page take the wheel then.
pub fn wheel(knob: Knob, lines: f32) -> bool {
    let Some(app) = app() else { return false };
    let f = &app.flyout;
    let scrolling = f.scrolled_at.get().is_some_and(|t| t.elapsed() < WHEEL_REST);
    if f.scrolls() && (scrolling || f.page.get() != Page::Main) {
        return false;
    }
    let notches = f.notches(lines);
    if notches != 0 {
        let step = step_on(knob, notches);
        later(move |app| Flyout::nudge(app, knob, step));
    }
    true
}

/// Windows' "lines per wheel notch" setting (3 unless changed).
fn lines_per_notch() -> f32 {
    let mut lines = 3u32;
    unsafe {
        let _ = SystemParametersInfoW(
            SPI_GETWHEELSCROLLLINES,
            0,
            Some((&mut lines as *mut u32).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        );
    }
    lines.clamp(1, 100) as f32
}

/// The values a slider goes over: for a setting, the monitor's own.
fn range_of(knob: Knob) -> tizen_core::settings::Range {
    match knob {
        Knob::Level { mon, setting } => {
            app().and_then(|a| a.mons.borrow().get(mon).map(|m| m.range(setting))).unwrap_or(setting.range())
        }
        Knob::Hue => HUES,
    }
}

/// A step on the settings' usual scale (Samsung's), in a slider's own units.
fn step_on(knob: Knob, step: i64) -> i64 {
    let usual = match knob {
        Knob::Level { setting, .. } => setting.range(),
        Knob::Hue => Setting::Backlight.range(),
    };
    tizen_core::settings::scale_step(step, usual, range_of(knob))
}

/// Keys on a focused slider. True if the key was used. Arrows move one unit of its own
/// scale; Page Up and Down the configured step, scaled to it.
pub fn slider_key(knob: Knob, key: &str) -> bool {
    let step = app().map(|a| a.cfg.borrow().general.step.saturating_abs().max(1)).unwrap_or(1);
    let step = step_on(knob, step);
    let (lo, hi) = range_of(knob);
    let f: Box<dyn FnOnce(&'static App)> = match key {
        "up" | "right" => Box::new(move |a| Flyout::nudge(a, knob, 1)),
        "down" | "left" => Box::new(move |a| Flyout::nudge(a, knob, -1)),
        "pageup" => Box::new(move |a| Flyout::nudge(a, knob, step)),
        "pagedown" => Box::new(move |a| Flyout::nudge(a, knob, -step)),
        "home" => Box::new(move |a| Flyout::set(a, knob, lo)),
        "end" => Box::new(move |a| Flyout::set(a, knob, hi)),
        _ => return false,
    };
    send(Cmd::Call(f));
    true
}

/// Keys anywhere else in the panel.
fn panel_key(key: &str, f: &Flyout) {
    let main = f.page.get() == Page::Main;
    let step = app().map(|a| a.cfg.borrow().general.step.saturating_abs().max(1)).unwrap_or(1);
    if key == "escape" {
        later(move |app| if main { app.flyout.hide() } else { app.flyout.back() });
        return;
    }
    if main {
        let delta = match key {
            "up" | "right" => 1,
            "down" | "left" => -1,
            "pageup" => step,
            "pagedown" => -step,
            _ => return,
        };
        later(move |app| app.adjust_all(Setting::Backlight, delta));
        return;
    }
    let view = f.scroll.bounds().size.height.as_f32() - 48.0;
    match key {
        "up" => f.scroll_by(-48.0),
        "down" => f.scroll_by(48.0),
        "pageup" => f.scroll_by(-view),
        "pagedown" => f.scroll_by(view),
        "home" => f.scroll_to(0.0),
        "end" => f.scroll_to(f32::MAX),
        _ => return,
    }
    f.invalidate();
}

/// After Tab or Shift+Tab: scrolls the focused control into view, unless it is in
/// the pinned header.
fn reveal_focused(window: &Window, cx: &gpui::App) {
    let (Some(app), Some(focused)) = (app(), window.focused(cx)) else { return };
    let f = &app.flyout;
    let Some(b) = f.body_focus.bounds(&focused) else { return };
    let view = f.scroll.bounds();
    let (top, bottom) = (view.top().as_f32() + 8.0, view.bottom().as_f32() - 8.0);
    let (y0, y1) = (b.top().as_f32(), b.bottom().as_f32());
    if y0 < top {
        f.scroll_by(y0 - top);
    } else if y1 > bottom {
        // A control taller than the view shows its top.
        f.scroll_by((y1 - bottom).min(y0 - top));
    }
}

// ---------- the view ----------

pub struct Panel {
    focus: FocusHandle,
    _activation: Subscription,
    _focus_lost: Subscription,
}

impl Panel {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Panel {
        // Clicking anywhere else closes the panel.
        let activation = cx.observe_window_activation(window, |_, window, _| {
            if !window.is_window_active() {
                later(|app| {
                    if !app.flyout.reveal.get() && !pinned() {
                        app.flyout.hide();
                    }
                });
            }
        });
        // The focused control went away with its page: the panel takes the keys, and
        // Tab starts again from the top.
        let focus_lost = cx.on_focus_lost(window, |panel: &mut Panel, window, cx| window.focus(&panel.focus, cx));
        Panel { focus: cx.focus_handle(), _activation: activation, _focus_lost: focus_lost }
    }
}

fn header_h(page: Page) -> f32 {
    if let Page::Monitor(_) = page {
        TOP_BAR_H + TABS_H
    } else {
        TOP_BAR_H
    }
}

/// How tall a page is under its header, without drawing it. Call while a frame is laid
/// out.
fn content_h(app: &'static App, page: Page, window: &mut Window, cx: &mut gpui::App) -> f32 {
    let mut ui = Ui::new(app.theme.get(), &app.flyout.next_focus, cx);
    pages::content(app, &mut ui, page);
    let items = ui.finish();
    let mut el = div().w_full().flex().flex_col().children(items).into_any_element();
    let room = gpui::size(AvailableSpace::Definite(px(WIDTH)), AvailableSpace::MinContent);
    el.layout_as_root(room, window, cx).height.as_f32()
}

impl Render for Panel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(app) = crate::app::app() else { return div() };
        let f = &app.flyout;
        let t = app.theme.get();
        let there = |page| match page {
            Page::Monitor(i) if i >= app.mons.borrow().len() => Page::Main,
            page => page,
        };
        let (page, next) = (there(f.drawn.get()), there(f.page.get()));
        let scroll = -f.scroll.offset().y.as_f32();
        let mut head = Ui::new(t, &f.head_focus, cx);
        pages::header(f, app, &mut head, page, scroll > 0.5);
        let mut body = Ui::new(t, &f.body_focus, cx);
        pages::content(app, &mut body, page);
        let header = header_h(page);
        // Another page was asked for: this one stays for a frame more, while that one is
        // measured.
        let measure = (next != page).then(|| {
            canvas(
                move |_, window, cx| {
                    let Some(app) = crate::app::app() else { return };
                    let f = &app.flyout;
                    let h = header_h(next) + content_h(app, next, window, cx);
                    send(Cmd::Turn(next, f.fitting(h, header_h(next))));
                },
                |_, _, _, _| {},
            )
            .absolute()
            .size_0()
        });

        // A scroll indicator when the page doesn't fit.
        let view = window.viewport_size().height.as_f32() - header;
        let max = f.scroll.max_offset().y.as_f32();
        f.bar_max.set(max);
        // GPUI brings an offset past the end back later in the frame.
        let at = scroll.min(max);
        let thumb = (max > 0.5 && view > 0.0).then(|| {
            let content = view + max;
            let h = (view * view / content).max(32.0);
            let y = header + at / max * (view - h);
            div()
                .absolute()
                .left(px(WIDTH - 7.0))
                .top(px(y + 4.0))
                .w(px(3.0))
                .h(px(h - 8.0))
                .rounded_full()
                .bg(hsla(with_alpha(t.on_surface_variant, 0.5)))
        });

        let content = div()
            // Called once the page is laid out. A scrolling container keeps its
            // children's bounds in the scroll handle, not in the argument.
            .on_children_prepainted(move |_: Vec<Bounds<Pixels>>, window, _| {
                if let Some(app) = crate::app::app() {
                    if let Some(b) = app.flyout.scroll.bounds_for_item(0) {
                        let viewport = window.viewport_size().height.as_f32();
                        app.flyout.measured(header, b.size.height.as_f32(), viewport);
                    }
                }
            })
            .id("page")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&f.scroll)
            .on_scroll(move |ev, _, _| {
                // A page that fits: the wheel changes the brightness instead.
                let Some(app) = crate::app::app() else { return };
                let f = &app.flyout;
                if f.scrolls() {
                    f.scrolled_at.set(Some(Instant::now()));
                } else if page == Page::Main {
                    let notches = f.notches(ui::lines(ev.delta));
                    if notches != 0 {
                        later(move |app| app.adjust_all(Setting::Backlight, notches));
                    }
                }
            })
            .child({
                let (key, from, items) = (format!("{} {}", f.pages.get(), f.tabs.get()), f.enter.get(), body.finish());
                on_change("body", key, move |p| {
                    let body = div().w_full().relative().left(px(from * (1.0 - p))).opacity(p.clamp(0.0, 1.0));
                    body.flex().flex_col().children(items)
                })
            });
        let items = head.finish();
        let head = on_change("head", f.pages.get().to_string(), move |p| {
            div().w_full().flex_shrink_0().flex().flex_col().opacity(p.clamp(0.0, 1.0)).children(items)
        });

        // Slider drags follow the pointer anywhere, until the button is let go.
        let drags = canvas(
            |_, _, _| (),
            |_, _, window, _| {
                window.on_mouse_event(|ev: &MouseMoveEvent, phase, window, _| {
                    if phase != DispatchPhase::Bubble || dragging().is_none() {
                        return;
                    }
                    if ev.pressed_button == Some(MouseButton::Left) {
                        drag_to(ev.position.x.as_f32(), window);
                    } else {
                        // Let go somewhere else.
                        end_drag();
                    }
                });
                window.on_mouse_event(|ev: &MouseUpEvent, phase, _, _| {
                    if phase == DispatchPhase::Bubble && ev.button == MouseButton::Left {
                        end_drag();
                    }
                });
            },
        )
        .absolute()
        .size_0();

        div()
            .size_full()
            .relative()
            .bg(hsla(t.bg))
            .flex()
            .flex_col()
            .track_focus(&self.focus)
            .key_context("Panel")
            .on_action(|_: &FocusNext, window, cx| {
                window.focus_next(cx);
                reveal_focused(window, cx);
            })
            .on_action(|_: &FocusPrev, window, cx| {
                window.focus_prev(cx);
                reveal_focused(window, cx);
            })
            .on_key_down(|ev, _, _| {
                if let Some(app) = crate::app::app() {
                    panel_key(ev.keystroke.key.as_str(), &app.flyout);
                }
            })
            .on_mouse_down(MouseButton::Navigate(NavigationDirection::Back), |_, _, _| {
                later(|app| {
                    if app.flyout.page.get() != Page::Main {
                        app.flyout.back();
                    }
                })
            })
            .on_mouse_down(MouseButton::Right, |_, _, _| {
                later(|app| {
                    let p = cursor_pos();
                    app.show_menu(p.x, p.y);
                })
            })
            .child(head)
            .child(content)
            .children(thumb)
            .children(measure)
            .child(drags)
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

    #[test]
    fn panel_sits_by_the_tray_inside_the_work_area() {
        let work = RECT { left: 0, top: 0, right: 1920, bottom: 1032 };
        // Taskbar at the bottom: above the icon, a margin from the edges.
        let (x, y, w, h) = Flyout::position(POINT { x: 1800, y: 1050 }, work, 1.0, 300.0);
        assert_eq!((w, h), (360, 300));
        assert_eq!(y, 1032 - 300 - 12);
        assert_eq!(x, 1920 - 360 - 12);
        // 150% scale: sizes in pixels.
        let (_, _, w, h) = Flyout::position(POINT { x: 1800, y: 1050 }, work, 1.5, 300.0);
        assert_eq!((w, h), (540, 450));
    }
}
