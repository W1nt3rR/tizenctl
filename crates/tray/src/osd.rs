//! Brief, non-activating brightness indicator shown after a hotkey.

use std::cell::Cell;
use std::time::Duration;

use gpui::prelude::*;
use gpui::{
    div, point, px, AsyncApp, Bounds, Context, Pixels, SharedString, Window, WindowBackgroundAppearance, WindowBounds,
    WindowHandle, WindowKind, WindowOptions,
};
use tizen_core::Setting;
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::WindowsAndMessaging::{
    GetWindowLongPtrW, SetWindowLongPtrW, ShowWindow, GWL_EXSTYLE, SWP_NOACTIVATE, SWP_SHOWWINDOW, SW_HIDE,
    WS_EX_NOACTIVATE, WS_EX_TRANSPARENT,
};

use crate::app::{app, cursor_pos, MonState};
use crate::flyout::{ensure_gpu, frame, hwnd_of, monitor_at, release_later, send, set_client_rect};
use crate::ui::{glyph, hsla, icon, progress, text, Type};
use crate::worker::Field;

const W: f32 = 380.0;
/// Room for a monitor's name: DDC/CI ones are named by model, and two of a kind differ
/// only in the number at the end.
const NAME_W: f32 = 132.0;
const ROW: f32 = 40.0;
/// How long the indicator stays after the last hotkey press.
const HIDE_AFTER: Duration = Duration::from_millis(1600);
const OFFSCREEN_Y: i32 = -32000;

pub enum Cmd {
    Show,
    Hide,
    Refresh,
    /// Drawn off-screen: move it into view.
    Reveal,
}

/// The hotkeys do nothing to a monitor that isn't paired.
fn listed(m: &MonState) -> bool {
    !m.needs_pair
}

#[derive(Default)]
pub struct Osd {
    window: Cell<Option<WindowHandle<OsdView>>>,
    hwnd: Cell<Option<HWND>>,
    visible: Cell<bool>,
    /// On screen (not just drawn off-screen).
    shown: Cell<bool>,
    reveal: Cell<bool>,
    /// Counts shows, so a countdown from an earlier press doesn't hide it.
    shows: Cell<u64>,
    /// Counts the times it came up: its bars then start where they are, and only move
    /// with the presses that follow.
    opened: Cell<u64>,
}

impl Osd {
    fn height(n: usize) -> f32 {
        12.0 + ROW * n.max(1) as f32 + 12.0
    }

    pub fn show(&self) {
        let Some(app) = app() else { return };
        if !app.mons.borrow().iter().any(listed) {
            return;
        }
        self.visible.set(true);
        // Each press restarts the countdown: only the latest one hides it.
        self.shows.set(self.shows.get() + 1);
        send(crate::flyout::Cmd::Osd(Cmd::Show));
    }

    pub fn hide(&self) {
        if self.visible.replace(false) {
            send(crate::flyout::Cmd::Osd(Cmd::Hide));
        }
    }

    pub fn is_visible(&self) -> bool {
        self.visible.get()
    }

    /// Closes the window (the GPU is about to go).
    pub fn close_window(&self, cx: &mut AsyncApp) {
        if let Some(h) = self.window.take() {
            let _ = h.update(cx, |_, window, _| window.remove_window());
        }
        self.hwnd.set(None);
        self.shown.set(false);
        self.reveal.set(false);
    }

    pub fn refresh(&self) {
        if self.visible.get() {
            send(crate::flyout::Cmd::Osd(Cmd::Refresh));
        }
    }

    /// Where the indicator goes: centred near the bottom of the screen under the pointer.
    fn rect(&self) -> (i32, i32, i32, i32, i32) {
        let n = app().map(|a| a.mons.borrow().iter().filter(|m| listed(m)).count()).unwrap_or(1);
        let (work, s, left) = monitor_at(cursor_pos());
        let (w, h) = ((W * s) as i32, (Self::height(n) * s) as i32);
        let x = (work.left + work.right - w) / 2;
        let y = work.bottom - h - (64.0 * s) as i32;
        (x, y, w, h, left)
    }

    pub async fn run(&self, cmd: Cmd, cx: &mut AsyncApp) {
        match cmd {
            Cmd::Show => {
                if !self.visible.get() {
                    return;
                }
                let shows = self.shows.get();
                let timer = cx.background_executor().timer(HIDE_AFTER);
                cx.spawn(async move |_: &mut AsyncApp| {
                    timer.await;
                    if let Some(app) = app() {
                        if app.osd.shows.get() == shows {
                            app.osd.hide();
                        }
                    }
                })
                .detach();
                let Some(handle) = self.window(cx).await else { return };
                let Some(hwnd) = self.hwnd.get() else { return };
                let (x, y, w, h, left) = self.rect();
                if self.shown.get() {
                    set_client_rect(hwnd, x, y, Some((w, h)), SWP_NOACTIVATE | SWP_SHOWWINDOW);
                } else {
                    // Drawn off-screen first, so the old values never flash.
                    self.reveal.set(true);
                    self.opened.set(self.opened.get() + 1);
                    cx.update(crate::motion::follow_windows);
                    set_client_rect(hwnd, left, OFFSCREEN_Y, Some((w, h)), SWP_NOACTIVATE | SWP_SHOWWINDOW);
                }
                let _ = handle.update(cx, |_, window, _| window.refresh());
            }
            Cmd::Reveal => {
                if let (true, Some(hwnd), Some(app)) = (self.visible.get(), self.hwnd.get(), app()) {
                    let (x, y, w, h, _) = self.rect();
                    frame(hwnd, &app.theme.get());
                    self.shown.set(true);
                    set_client_rect(hwnd, x, y, Some((w, h)), SWP_NOACTIVATE | SWP_SHOWWINDOW);
                }
            }
            Cmd::Hide => {
                if let (false, Some(hwnd)) = (self.visible.get(), self.hwnd.get()) {
                    self.shown.set(false);
                    self.reveal.set(false);
                    unsafe {
                        let _ = ShowWindow(hwnd, SW_HIDE);
                    }
                    release_later(cx);
                }
            }
            Cmd::Refresh => {
                if let Some(h) = self.window.get() {
                    let _ = h.update(cx, |_, window, _| window.refresh());
                }
            }
        }
    }

    async fn window(&self, cx: &mut AsyncApp) -> Option<WindowHandle<OsdView>> {
        if !ensure_gpu(cx).await {
            return None;
        }
        if let Some(h) = self.window.get() {
            return Some(h);
        }
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds {
                origin: point(px(0.0), px(OFFSCREEN_Y as f32)),
                size: gpui::size(px(W), px(Self::height(1))),
            })),
            titlebar: None,
            focus: false,
            show: false,
            kind: WindowKind::PopUp,
            is_movable: false,
            is_resizable: false,
            is_minimizable: false,
            window_background: WindowBackgroundAppearance::Opaque,
            // Every frame, also while another window has the focus: it never has it.
            inactive_frame_interval: None,
            ..Default::default()
        };
        let task = cx.update(|cx| cx.open_window(options, |_, cx| cx.new(|_| OsdView)));
        let h = task.await.ok()?;
        let hwnd = h.update(cx, |_, window, _| hwnd_of(window)).ok().flatten()?;
        // Never takes focus, and clicks go through to what is under it.
        unsafe {
            let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex | (WS_EX_NOACTIVATE | WS_EX_TRANSPARENT).0 as isize);
        }
        self.hwnd.set(Some(hwnd));
        self.window.set(Some(h));
        Some(h)
    }
}

pub struct OsdView;

impl Render for OsdView {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let Some(app) = crate::app::app() else { return div() };
        let t = app.theme.get();
        let mons = app.mons.borrow();
        let opened = app.osd.opened.get();
        let rows = mons.iter().enumerate().filter(|(_, m)| listed(m)).map(|(i, m)| {
            let v = m.values.get(&Setting::Backlight).copied().filter(|_| m.usable());
            let label = if m.online == Some(false) || m.standby() || m.doing().is_some() {
                "off".to_string()
            } else {
                v.map(|v| v.to_string()).unwrap_or_else(|| "…".into())
            };
            let pct = v.map_or(0, |v| tizen_core::settings::scale(v, m.range(Setting::Backlight), (0, 100)) as u8);
            // The monitor refused the change: the bar went back, and this says why.
            let refused = m.problem(Field::Level(Setting::Backlight)).is_some();
            let (g, c) = if refused { (glyph::ERROR, t.error) } else { (glyph::SUN, t.on_surface_variant) };
            div()
                .id(SharedString::from(format!("{opened} {i}")))
                .h(px(ROW))
                .px(px(16.0))
                .flex()
                .items_center()
                .gap(px(12.0))
                .child(icon(g, 20.0, 24.0, c))
                .child(text(m.name.clone(), Type::LabelLarge, t.on_surface).w(px(NAME_W)).truncate())
                .child(div().flex_1().child(progress(pct, 8.0, t.primary, t.secondary_container)))
                .child(text(label, Type::LabelLarge, t.on_surface).w(px(32.0)).text_right())
        });
        div()
            .size_full()
            .py(px(12.0))
            .bg(hsla(t.card))
            .flex()
            .flex_col()
            .on_children_prepainted(|_: Vec<Bounds<Pixels>>, _, _| {
                if let Some(app) = crate::app::app() {
                    if app.osd.reveal.replace(false) {
                        send(crate::flyout::Cmd::Osd(Cmd::Reveal));
                    }
                }
            })
            .children(rows)
    }
}
