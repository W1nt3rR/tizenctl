//! Brief, non-activating brightness indicator shown after a hotkey.

use std::cell::{Cell, RefCell};

use tizen_core::Setting;
use windows::core::w;
use windows::Win32::Foundation::D2DERR_RECREATE_TARGET;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::D2D_SIZE_U;
use windows::Win32::Graphics::Direct2D::ID2D1HwndRenderTarget;
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWA_BORDER_COLOR, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND,
};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, InvalidateRect, MonitorFromPoint, ValidateRect, MONITORINFO, MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::app::{app, cursor_pos};
use crate::gfx::{glyph, Align, Painter, Rect};
use crate::theme::Theme;

const W: f32 = 320.0;
const ROW: f32 = 40.0;
const HIDE_TIMER: usize = 10;
const HIDE_AFTER_MS: u32 = 1600;

#[derive(Default)]
pub struct Osd {
    hwnd: Cell<HWND>,
    rt: RefCell<Option<ID2D1HwndRenderTarget>>,
    dpi: Cell<f32>,
    visible: Cell<bool>,
}

impl Osd {
    pub fn create(&self) {
        unsafe {
            let hinst = GetModuleHandleW(None).unwrap_or_default();
            let wc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(osd_wndproc),
                hInstance: hinst.into(),
                lpszClassName: w!("TizenCtlOsd"),
                ..Default::default()
            };
            RegisterClassExW(&wc);
            let hwnd = CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT,
                w!("TizenCtlOsd"),
                w!("Brightness"),
                WS_POPUP,
                0,
                0,
                300,
                80,
                None,
                None,
                Some(hinst.into()),
                None,
            )
            .expect("create indicator window");
            let corner = DWMWCP_ROUND;
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_WINDOW_CORNER_PREFERENCE,
                (&corner as *const windows::Win32::Graphics::Dwm::DWM_WINDOW_CORNER_PREFERENCE).cast(),
                4,
            );
            self.hwnd.set(hwnd);
        }
        self.dpi.set(96.0);
    }

    fn height(n: usize) -> f32 {
        12.0 + ROW * n.max(1) as f32 + 12.0
    }

    pub fn show(&self) {
        let Some(app) = app() else { return };
        let n = app.mons.borrow().len();
        if n == 0 {
            return;
        }
        let hwnd = self.hwnd.get();
        unsafe {
            let hmon = MonitorFromPoint(cursor_pos(), MONITOR_DEFAULTTONEAREST);
            let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
            let _ = GetMonitorInfoW(hmon, &mut mi);
            let (mut dx, mut dy) = (96u32, 96u32);
            let _ = GetDpiForMonitor(hmon, MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
            self.dpi.set(dx as f32);
            let s = dx as f32 / 96.0;
            let (w, h) = ((W * s) as i32, (Self::height(n) * s) as i32);
            let work = mi.rcWork;
            let x = (work.left + work.right - w) / 2;
            let y = work.bottom - h - (64.0 * s) as i32;
            let border = Theme::colorref(app.theme.get().outline_variant);
            let _ = DwmSetWindowAttribute(hwnd, DWMWA_BORDER_COLOR, (&border as *const u32).cast(), 4);
            let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), x, y, w, h, SWP_NOACTIVATE | SWP_SHOWWINDOW);
            if let Some(rt) = self.rt.borrow().as_ref() {
                let _ = rt.Resize(&D2D_SIZE_U { width: w as u32, height: h as u32 });
            }
            self.visible.set(true);
            let _ = InvalidateRect(Some(hwnd), None, false);
            SetTimer(Some(hwnd), HIDE_TIMER, HIDE_AFTER_MS, None);
        }
    }

    pub fn hide(&self) {
        if self.visible.replace(false) {
            unsafe {
                let _ = ShowWindow(self.hwnd.get(), SW_HIDE);
            }
        }
    }

    pub fn refresh(&self) {
        if self.visible.get() {
            unsafe {
                let _ = InvalidateRect(Some(self.hwnd.get()), None, false);
            }
        }
    }

    fn paint(&self) {
        let Some(app) = app() else { return };
        let hwnd = self.hwnd.get();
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
        let t = app.theme.get();
        let g = &app.gfx;
        let result = unsafe {
            rt.SetDpi(self.dpi.get(), self.dpi.get());
            rt.BeginDraw();
            rt.Clear(Some(&t.card));
            if let Ok(p) = Painter::new(&rt, g) {
                let mons = app.mons.borrow();
                let mut y = 12.0;
                for m in mons.iter() {
                    let v = m.values.get(&Setting::Backlight).copied().filter(|_| m.usable());
                    let cy = y + ROW / 2.0;
                    p.text(
                        glyph::SUN,
                        Rect::new(16.0, cy - 12.0, 24.0, 24.0),
                        &g.f.icon,
                        t.on_surface_variant,
                        Align::Center,
                    );
                    p.text(&m.name, Rect::new(52.0, y, 76.0, ROW), &g.f.label_large, t.on_surface, Align::Start);
                    // A linear indicator: the level, a gap, the rest and a stop dot.
                    let bar = Rect::new(136.0, cy - 4.0, W - 136.0 - 60.0, 8.0);
                    let done = v.map_or(0.0, |v| bar.w * v as f32 / Setting::Backlight.range().1 as f32);
                    if done > 0.0 {
                        p.fill(Rect::new(bar.x, bar.y, done, bar.h), 4.0, t.primary);
                    }
                    let rest = if done > 0.0 { done + 4.0 } else { 0.0 };
                    if rest < bar.w {
                        p.fill(Rect::new(bar.x + rest, bar.y, bar.w - rest, bar.h), 4.0, t.secondary_container);
                        p.circle(bar.right() - 4.0, cy, 2.0, t.primary);
                    }
                    let label = if m.online == Some(false) || m.standby() {
                        "off".to_string()
                    } else {
                        v.map(|v| v.to_string()).unwrap_or_else(|| "…".into())
                    };
                    p.text(&label, Rect::new(W - 56.0, y, 40.0, ROW), &g.f.label_large, t.on_surface, Align::End);
                    y += ROW;
                }
            }
            rt.EndDraw(None, None)
        };
        if let Err(e) = result {
            if e.code() == D2DERR_RECREATE_TARGET {
                *self.rt.borrow_mut() = None;
            }
        }
    }
}

pub extern "system" fn osd_wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let Some(app) = app() else { return unsafe { DefWindowProcW(hwnd, msg, wp, lp) } };
    match msg {
        WM_PAINT => {
            app.osd.paint();
            unsafe {
                let _ = ValidateRect(Some(hwnd), None);
            }
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_TIMER if wp.0 == HIDE_TIMER => {
            unsafe {
                let _ = KillTimer(Some(hwnd), HIDE_TIMER);
            }
            app.osd.hide();
            LRESULT(0)
        }
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        WM_DPICHANGED => LRESULT(0),
        _ => unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
    }
}
