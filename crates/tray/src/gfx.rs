//! Direct2D / DirectWrite helpers shared by the flyout and the indicator.

use windows::core::{w, Result, HSTRING, PCWSTR};
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Direct2D::Common::{D2D1_COLOR_F, D2D_RECT_F, D2D_SIZE_U};
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateFactory, ID2D1Factory, ID2D1HwndRenderTarget, ID2D1SolidColorBrush, D2D1_DRAW_TEXT_OPTIONS_CLIP,
    D2D1_ELLIPSE, D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_HWND_RENDER_TARGET_PROPERTIES, D2D1_PRESENT_OPTIONS_NONE,
    D2D1_RENDER_TARGET_PROPERTIES, D2D1_ROUNDED_RECT,
};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat, DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_STRETCH_NORMAL,
    DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_WEIGHT_SEMI_BOLD,
    DWRITE_MEASURING_MODE_NATURAL, DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT,
    DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_TEXT_ALIGNMENT_TRAILING, DWRITE_TEXT_METRICS,
    DWRITE_WORD_WRAPPING_NO_WRAP,
};

/// Glyphs from Segoe Fluent Icons (Windows 11) / Segoe MDL2 Assets (Windows 10).
pub mod glyph {
    pub const SUN: &str = "\u{E706}";
    pub const LINK: &str = "\u{E71B}";
    pub const SETTINGS: &str = "\u{E713}";
    pub const CHEVRON_DOWN: &str = "\u{E70D}";
    pub const CHEVRON_UP: &str = "\u{E70E}";
    pub const CHEVRON_RIGHT: &str = "\u{E76C}";
    pub const BACK: &str = "\u{E72B}";
    pub const CHECK: &str = "\u{E73E}";
    pub const ERROR: &str = "\u{E783}";
    pub const SYNC: &str = "\u{E895}";
    pub const DOWNLOAD: &str = "\u{E896}";
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Rect {
        Rect { x, y, w, h }
    }
    pub fn contains(&self, px: f32, py: f32) -> bool {
        px >= self.x && px < self.x + self.w && py >= self.y && py < self.y + self.h
    }
    pub fn d2d(&self) -> D2D_RECT_F {
        D2D_RECT_F { left: self.x, top: self.y, right: self.x + self.w, bottom: self.y + self.h }
    }
    pub fn right(&self) -> f32 {
        self.x + self.w
    }
}

pub struct Gfx {
    pub d2d: ID2D1Factory,
    dw: IDWriteFactory,
    pub text: IDWriteTextFormat,
    pub text_right: IDWriteTextFormat,
    pub small: IDWriteTextFormat,
    pub small_right: IDWriteTextFormat,
    pub small_center: IDWriteTextFormat,
    pub title: IDWriteTextFormat,
    pub icon: IDWriteTextFormat,
    pub icon_small: IDWriteTextFormat,
}

fn format(
    dw: &IDWriteFactory,
    family: PCWSTR,
    weight: DWRITE_FONT_WEIGHT,
    size: f32,
    align: DWRITE_TEXT_ALIGNMENT,
) -> Result<IDWriteTextFormat> {
    unsafe {
        let f = dw.CreateTextFormat(
            family,
            None,
            weight,
            DWRITE_FONT_STYLE_NORMAL,
            DWRITE_FONT_STRETCH_NORMAL,
            size,
            w!("en-us"),
        )?;
        f.SetTextAlignment(align)?;
        f.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
        f.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
        Ok(f)
    }
}

impl Gfx {
    pub fn new() -> Result<Gfx> {
        unsafe {
            let d2d: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let dw: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let ui = w!("Segoe UI Variable Text");
            let icons =
                if font_exists(&dw, "Segoe Fluent Icons") { w!("Segoe Fluent Icons") } else { w!("Segoe MDL2 Assets") };
            Ok(Gfx {
                text: format(&dw, ui, DWRITE_FONT_WEIGHT_NORMAL, 14.0, DWRITE_TEXT_ALIGNMENT_LEADING)?,
                text_right: format(&dw, ui, DWRITE_FONT_WEIGHT_SEMI_BOLD, 14.0, DWRITE_TEXT_ALIGNMENT_TRAILING)?,
                small: format(&dw, ui, DWRITE_FONT_WEIGHT_NORMAL, 12.0, DWRITE_TEXT_ALIGNMENT_LEADING)?,
                small_right: format(&dw, ui, DWRITE_FONT_WEIGHT_NORMAL, 12.0, DWRITE_TEXT_ALIGNMENT_TRAILING)?,
                small_center: format(&dw, ui, DWRITE_FONT_WEIGHT_NORMAL, 13.0, DWRITE_TEXT_ALIGNMENT_CENTER)?,
                title: format(&dw, ui, DWRITE_FONT_WEIGHT_SEMI_BOLD, 15.0, DWRITE_TEXT_ALIGNMENT_LEADING)?,
                icon: format(&dw, icons, DWRITE_FONT_WEIGHT_NORMAL, 16.0, DWRITE_TEXT_ALIGNMENT_CENTER)?,
                icon_small: format(&dw, icons, DWRITE_FONT_WEIGHT_NORMAL, 12.0, DWRITE_TEXT_ALIGNMENT_CENTER)?,
                d2d,
                dw,
            })
        }
    }

    /// Width of `s` in DIPs, as drawn with `f`.
    pub fn text_width(&self, s: &str, f: &IDWriteTextFormat) -> f32 {
        let wide: Vec<u16> = s.encode_utf16().collect();
        let mut m = DWRITE_TEXT_METRICS::default();
        unsafe { self.dw.CreateTextLayout(&wide, f, 10_000.0, 100.0).and_then(|l| l.GetMetrics(&mut m)) }
            .map_or(0.0, |_| m.widthIncludingTrailingWhitespace)
    }

    pub fn create_target(&self, hwnd: HWND, width: u32, height: u32, dpi: f32) -> Result<ID2D1HwndRenderTarget> {
        let props = D2D1_RENDER_TARGET_PROPERTIES { dpiX: dpi, dpiY: dpi, ..Default::default() };
        let hprops = D2D1_HWND_RENDER_TARGET_PROPERTIES {
            hwnd,
            pixelSize: D2D_SIZE_U { width: width.max(1), height: height.max(1) },
            presentOptions: D2D1_PRESENT_OPTIONS_NONE,
        };
        unsafe { self.d2d.CreateHwndRenderTarget(&props, &hprops) }
    }
}

fn font_exists(dw: &IDWriteFactory, name: &str) -> bool {
    unsafe {
        let mut coll = None;
        if dw.GetSystemFontCollection(&mut coll, false).is_err() {
            return false;
        }
        let Some(coll) = coll else { return false };
        let mut index = 0u32;
        let mut exists = Default::default();
        coll.FindFamilyName(&HSTRING::from(name), &mut index, &mut exists).is_ok() && exists.as_bool()
    }
}

/// Thin drawing wrapper used inside BeginDraw/EndDraw.
pub struct Painter<'a> {
    pub rt: &'a ID2D1HwndRenderTarget,
    pub brush: ID2D1SolidColorBrush,
}

impl<'a> Painter<'a> {
    pub fn new(rt: &'a ID2D1HwndRenderTarget) -> Result<Painter<'a>> {
        let brush = unsafe { rt.CreateSolidColorBrush(&D2D1_COLOR_F { r: 0.0, g: 0.0, b: 0.0, a: 1.0 }, None)? };
        Ok(Painter { rt, brush })
    }

    fn color(&self, c: D2D1_COLOR_F) {
        unsafe { self.brush.SetColor(&c) };
    }

    pub fn fill(&self, r: Rect, radius: f32, c: D2D1_COLOR_F) {
        self.color(c);
        unsafe {
            if radius > 0.0 {
                self.rt.FillRoundedRectangle(
                    &D2D1_ROUNDED_RECT { rect: r.d2d(), radiusX: radius, radiusY: radius },
                    &self.brush,
                );
            } else {
                self.rt.FillRectangle(&r.d2d(), &self.brush);
            }
        }
    }

    pub fn circle(&self, cx: f32, cy: f32, radius: f32, c: D2D1_COLOR_F) {
        self.color(c);
        let mut e = D2D1_ELLIPSE { radiusX: radius, radiusY: radius, ..Default::default() };
        e.point.X = cx;
        e.point.Y = cy;
        unsafe { self.rt.FillEllipse(&e, &self.brush) };
    }

    pub fn text(&self, s: &str, r: Rect, f: &IDWriteTextFormat, c: D2D1_COLOR_F) {
        self.color(c);
        let wide: Vec<u16> = s.encode_utf16().collect();
        unsafe {
            self.rt.DrawText(
                &wide,
                f,
                &r.d2d(),
                &self.brush,
                D2D1_DRAW_TEXT_OPTIONS_CLIP,
                DWRITE_MEASURING_MODE_NATURAL,
            );
        }
    }
}

pub fn with_alpha(c: D2D1_COLOR_F, a: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F { a, ..c }
}
