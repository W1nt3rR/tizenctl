//! Direct2D / DirectWrite drawing shared by the panel and the indicator: the
//! Material 3 type scale, rounded shapes and text layout.

use std::cell::Cell;

use windows::core::{w, Interface, Result, HSTRING, PCWSTR};
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_COLOR_F, D2D1_FIGURE_BEGIN_FILLED, D2D1_FIGURE_END_CLOSED, D2D_RECT_F, D2D_SIZE_F, D2D_SIZE_U,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateFactory, ID2D1Factory, ID2D1HwndRenderTarget, ID2D1SolidColorBrush, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
    D2D1_ARC_SEGMENT, D2D1_ARC_SIZE_SMALL, D2D1_DRAW_TEXT_OPTIONS_CLIP, D2D1_ELLIPSE,
    D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_HWND_RENDER_TARGET_PROPERTIES, D2D1_PRESENT_OPTIONS_NONE,
    D2D1_RENDER_TARGET_PROPERTIES, D2D1_ROUNDED_RECT, D2D1_SWEEP_DIRECTION_CLOCKWISE,
};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, IDWriteFactory, IDWriteFactory6, IDWriteFontCollection2, IDWriteTextFormat, IDWriteTextLayout,
    DWRITE_AUTOMATIC_FONT_AXES_OPTICAL_SIZE, DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_AXIS_TAG_WEIGHT,
    DWRITE_FONT_AXIS_VALUE, DWRITE_FONT_FAMILY_MODEL_TYPOGRAPHIC, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL,
    DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
    DWRITE_PARAGRAPH_ALIGNMENT_NEAR, DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_LEADING,
    DWRITE_TEXT_ALIGNMENT_TRAILING, DWRITE_TEXT_METRICS, DWRITE_TRIMMING, DWRITE_TRIMMING_GRANULARITY_CHARACTER,
    DWRITE_WORD_WRAPPING_NO_WRAP, DWRITE_WORD_WRAPPING_WRAP,
};
use windows_numerics::Vector2;

/// Glyphs from Segoe Fluent Icons (Windows 11) / Segoe MDL2 Assets (Windows 10),
/// standing in for their Material Symbols counterparts.
pub mod glyph {
    pub const SUN: &str = "\u{E706}";
    pub const LINK: &str = "\u{E71B}";
    pub const SETTINGS: &str = "\u{E713}";
    pub const CHEVRON_RIGHT: &str = "\u{E76C}";
    pub const BACK: &str = "\u{E72B}";
    pub const CHECK: &str = "\u{E73E}";
    pub const ERROR: &str = "\u{E783}";
    pub const SYNC: &str = "\u{E895}";
    pub const DOWNLOAD: &str = "\u{E896}";
    pub const LAUNCH: &str = "\u{E8A7}";
    pub const MONITOR: &str = "\u{E7F4}";
    pub const POWER: &str = "\u{E7E8}";
    pub const PAUSE: &str = "\u{E769}";
    pub const PLAY: &str = "\u{E768}";
    pub const DOCUMENT: &str = "\u{E8A5}";
    pub const CODE: &str = "\u{E943}";
    pub const CHECK_CIRCLE: &str = "\u{E930}";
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
    pub fn right(&self) -> f32 {
        self.x + self.w
    }
    pub fn bottom(&self) -> f32 {
        self.y + self.h
    }
    /// Grown by `d` on every side (shrunk when negative).
    pub fn grow(&self, d: f32) -> Rect {
        Rect::new(self.x - d, self.y - d, self.w + 2.0 * d, self.h + 2.0 * d)
    }
    pub fn down(&self, dy: f32) -> Rect {
        Rect { y: self.y + dy, ..*self }
    }
    fn d2d(&self) -> D2D_RECT_F {
        D2D_RECT_F { left: self.x, top: self.y, right: self.x + self.w, bottom: self.y + self.h }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Align {
    Start,
    Center,
    End,
}

/// The Material 3 type scale (sizes in DIPs; "medium" is weight 500).
pub struct Fonts {
    pub headline_small: IDWriteTextFormat,
    pub title_large: IDWriteTextFormat,
    pub title_medium: IDWriteTextFormat,
    pub title_small: IDWriteTextFormat,
    pub body_large: IDWriteTextFormat,
    pub body_medium: IDWriteTextFormat,
    pub body_small: IDWriteTextFormat,
    pub label_large: IDWriteTextFormat,
    /// Icons the size of a 24 dp Material icon.
    pub icon: IDWriteTextFormat,
    /// 18 dp icons (in buttons and chips).
    pub icon_small: IDWriteTextFormat,
    /// The check mark in a switch's handle.
    pub icon_tiny: IDWriteTextFormat,
    pub icon_large: IDWriteTextFormat,
}

/// Makes text formats. Segoe UI Variable is a variable font: through the
/// typographic font model it gives a true weight 500 and optical sizing. Without
/// it (Windows 10) Segoe UI's semibold stands in for medium.
struct FontMaker {
    dw: IDWriteFactory,
    typographic: Option<(IDWriteFactory6, IDWriteFontCollection2)>,
    family: PCWSTR,
    icons: PCWSTR,
}

impl FontMaker {
    fn new(dw: &IDWriteFactory) -> FontMaker {
        let typographic = dw.cast::<IDWriteFactory6>().ok().and_then(|f6| {
            let coll = unsafe { f6.GetSystemFontCollection(false, DWRITE_FONT_FAMILY_MODEL_TYPOGRAPHIC) }.ok()?;
            has_family(&coll, "Segoe UI Variable").then_some((f6, coll))
        });
        let system = unsafe {
            let mut coll = None;
            dw.GetSystemFontCollection(&mut coll, false).ok().and(coll)
        };
        let exists = |name: &str| system.as_ref().is_some_and(|c| has_family(c, name));
        FontMaker {
            dw: dw.clone(),
            typographic,
            family: if exists("Segoe UI Variable Text") { w!("Segoe UI Variable Text") } else { w!("Segoe UI") },
            icons: if exists("Segoe Fluent Icons") { w!("Segoe Fluent Icons") } else { w!("Segoe MDL2 Assets") },
        }
    }

    fn text(&self, size: f32, medium: bool) -> Result<IDWriteTextFormat> {
        let f: IDWriteTextFormat = match &self.typographic {
            Some((f6, coll)) => unsafe {
                let axes = [DWRITE_FONT_AXIS_VALUE {
                    axisTag: DWRITE_FONT_AXIS_TAG_WEIGHT,
                    value: if medium { 500.0 } else { 400.0 },
                }];
                let f = f6.CreateTextFormat(w!("Segoe UI Variable"), coll, &axes, size, w!("en-us"))?;
                f.SetAutomaticFontAxes(DWRITE_AUTOMATIC_FONT_AXES_OPTICAL_SIZE)?;
                f.cast()?
            },
            None => unsafe {
                let weight = if medium { DWRITE_FONT_WEIGHT_SEMI_BOLD } else { DWRITE_FONT_WEIGHT_NORMAL };
                self.dw.CreateTextFormat(
                    self.family,
                    None,
                    weight,
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    size,
                    w!("en-us"),
                )?
            },
        };
        prepare(&f)?;
        Ok(f)
    }

    fn icon(&self, size: f32) -> Result<IDWriteTextFormat> {
        let f = unsafe {
            self.dw.CreateTextFormat(
                self.icons,
                None,
                DWRITE_FONT_WEIGHT_NORMAL,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                size,
                w!("en-us"),
            )?
        };
        prepare(&f)?;
        Ok(f)
    }
}

/// One line, vertically centred in the box it is drawn in.
fn prepare(f: &IDWriteTextFormat) -> Result<()> {
    unsafe {
        f.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
        f.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)
    }
}

fn has_family(coll: &windows::Win32::Graphics::DirectWrite::IDWriteFontCollection, name: &str) -> bool {
    let mut index = 0u32;
    let mut exists = Default::default();
    unsafe { coll.FindFamilyName(&HSTRING::from(name), &mut index, &mut exists) }.is_ok() && exists.as_bool()
}

pub struct Gfx {
    pub d2d: ID2D1Factory,
    dw: IDWriteFactory,
    pub f: Fonts,
}

impl Gfx {
    pub fn new() -> Result<Gfx> {
        unsafe {
            let d2d: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let dw: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let m = FontMaker::new(&dw);
            let f = Fonts {
                headline_small: m.text(24.0, false)?,
                title_large: m.text(22.0, false)?,
                title_medium: m.text(16.0, true)?,
                title_small: m.text(14.0, true)?,
                body_large: m.text(16.0, false)?,
                body_medium: m.text(14.0, false)?,
                body_small: m.text(12.0, false)?,
                label_large: m.text(14.0, true)?,
                icon: m.icon(20.0)?,
                icon_small: m.icon(16.0)?,
                icon_tiny: m.icon(12.0)?,
                icon_large: m.icon(32.0)?,
            };
            Ok(Gfx { d2d, dw, f })
        }
    }

    /// A layout of `s` in a `w` × `h` box: one trimmed line, or wrapped lines from
    /// the top.
    fn layout(
        &self,
        s: &str,
        f: &IDWriteTextFormat,
        w: f32,
        h: f32,
        align: Align,
        wrap: bool,
    ) -> Option<IDWriteTextLayout> {
        let wide: Vec<u16> = s.encode_utf16().collect();
        unsafe {
            let l = self.dw.CreateTextLayout(&wide, f, w.max(1.0), h.max(1.0)).ok()?;
            let _ = l.SetTextAlignment(match align {
                Align::Start => DWRITE_TEXT_ALIGNMENT_LEADING,
                Align::Center => DWRITE_TEXT_ALIGNMENT_CENTER,
                Align::End => DWRITE_TEXT_ALIGNMENT_TRAILING,
            });
            if wrap {
                let _ = l.SetWordWrapping(DWRITE_WORD_WRAPPING_WRAP);
                let _ = l.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_NEAR);
            } else if let Ok(sign) = self.dw.CreateEllipsisTrimmingSign(&l) {
                let trim = DWRITE_TRIMMING { granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER, ..Default::default() };
                let _ = l.SetTrimming(&trim, &sign);
            }
            Some(l)
        }
    }

    fn metrics(l: &IDWriteTextLayout) -> DWRITE_TEXT_METRICS {
        let mut m = DWRITE_TEXT_METRICS::default();
        let _ = unsafe { l.GetMetrics(&mut m) };
        m
    }

    /// Width of `s` on one line.
    pub fn text_width(&self, s: &str, f: &IDWriteTextFormat) -> f32 {
        self.layout(s, f, 10_000.0, 100.0, Align::Start, false)
            .map_or(0.0, |l| Self::metrics(&l).widthIncludingTrailingWhitespace)
    }

    /// Height of `s` wrapped to `w`.
    pub fn text_height(&self, s: &str, f: &IDWriteTextFormat, w: f32) -> f32 {
        self.layout(s, f, w, 10_000.0, Align::Start, true).map_or(0.0, |l| Self::metrics(&l).height.ceil())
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

/// Drawing inside BeginDraw/EndDraw. Everything is shifted down by `offset`
/// (negative while a page is scrolled).
pub struct Painter<'a> {
    rt: &'a ID2D1HwndRenderTarget,
    brush: ID2D1SolidColorBrush,
    g: &'a Gfx,
    dy: Cell<f32>,
}

impl<'a> Painter<'a> {
    pub fn new(rt: &'a ID2D1HwndRenderTarget, g: &'a Gfx) -> Result<Painter<'a>> {
        let brush = unsafe { rt.CreateSolidColorBrush(&D2D1_COLOR_F { r: 0.0, g: 0.0, b: 0.0, a: 1.0 }, None)? };
        Ok(Painter { rt, brush, g, dy: Cell::new(0.0) })
    }

    pub fn offset(&self, dy: f32) {
        self.dy.set(dy);
    }

    fn at(&self, r: Rect) -> Rect {
        r.down(self.dy.get())
    }

    fn color(&self, c: D2D1_COLOR_F) {
        unsafe { self.brush.SetColor(&c) };
    }

    pub fn fill(&self, r: Rect, radius: f32, c: D2D1_COLOR_F) {
        self.color(c);
        let r = self.at(r);
        let radius = radius.min(r.w / 2.0).min(r.h / 2.0).max(0.0);
        unsafe {
            if radius > 0.0 {
                let rr = D2D1_ROUNDED_RECT { rect: r.d2d(), radiusX: radius, radiusY: radius };
                self.rt.FillRoundedRectangle(&rr, &self.brush);
            } else {
                self.rt.FillRectangle(&r.d2d(), &self.brush);
            }
        }
    }

    /// A rectangle with its own radius at each corner: top left, top right,
    /// bottom right, bottom left.
    pub fn fill_corners(&self, r: Rect, radii: [f32; 4], c: D2D1_COLOR_F) {
        if radii.iter().all(|&x| x == radii[0]) {
            return self.fill(r, radii[0], c);
        }
        if r.w <= 0.0 || r.h <= 0.0 {
            return;
        }
        let r = self.at(r);
        let max = (r.w / 2.0).min(r.h / 2.0);
        let [tl, tr, br, bl] = radii.map(|x| x.clamp(0.0, max));
        let pt = |x: f32, y: f32| Vector2 { X: x, Y: y };
        let arc = |x: f32, y: f32, radius: f32| D2D1_ARC_SEGMENT {
            point: pt(x, y),
            size: D2D_SIZE_F { width: radius, height: radius },
            rotationAngle: 0.0,
            sweepDirection: D2D1_SWEEP_DIRECTION_CLOCKWISE,
            arcSize: D2D1_ARC_SIZE_SMALL,
        };
        let (x0, y0, x1, y1) = (r.x, r.y, r.right(), r.bottom());
        let Ok(path) = (unsafe { self.g.d2d.CreatePathGeometry() }) else { return };
        unsafe {
            let Ok(sink) = path.Open() else { return };
            sink.BeginFigure(pt(x0 + tl, y0), D2D1_FIGURE_BEGIN_FILLED);
            sink.AddLine(pt(x1 - tr, y0));
            if tr > 0.0 {
                sink.AddArc(&arc(x1, y0 + tr, tr));
            }
            sink.AddLine(pt(x1, y1 - br));
            if br > 0.0 {
                sink.AddArc(&arc(x1 - br, y1, br));
            }
            sink.AddLine(pt(x0 + bl, y1));
            if bl > 0.0 {
                sink.AddArc(&arc(x0, y1 - bl, bl));
            }
            sink.AddLine(pt(x0, y0 + tl));
            if tl > 0.0 {
                sink.AddArc(&arc(x0 + tl, y0, tl));
            }
            sink.EndFigure(D2D1_FIGURE_END_CLOSED);
            if sink.Close().is_err() {
                return;
            }
            self.color(c);
            self.rt.FillGeometry(&path, &self.brush, None);
        }
    }

    /// An outline drawn inside `r`.
    pub fn stroke(&self, r: Rect, radius: f32, width: f32, c: D2D1_COLOR_F) {
        self.color(c);
        let r = self.at(r).grow(-width / 2.0);
        let radius = (radius - width / 2.0).min(r.w / 2.0).min(r.h / 2.0).max(0.0);
        let rr = D2D1_ROUNDED_RECT { rect: r.d2d(), radiusX: radius, radiusY: radius };
        unsafe { self.rt.DrawRoundedRectangle(&rr, &self.brush, width, None) };
    }

    pub fn circle(&self, cx: f32, cy: f32, radius: f32, c: D2D1_COLOR_F) {
        self.color(c);
        let mut e = D2D1_ELLIPSE { radiusX: radius, radiusY: radius, ..Default::default() };
        e.point.X = cx;
        e.point.Y = cy + self.dy.get();
        unsafe { self.rt.FillEllipse(&e, &self.brush) };
    }

    /// One line, vertically centred in `r`, trimmed with an ellipsis when too long.
    pub fn text(&self, s: &str, r: Rect, f: &IDWriteTextFormat, c: D2D1_COLOR_F, align: Align) {
        let r = self.at(r);
        if let Some(l) = self.g.layout(s, f, r.w, r.h, align, false) {
            self.draw_layout(&l, r.x, r.y, c);
        }
    }

    /// Text wrapped to `w`, from (`x`, `y`) down; `Gfx::text_height` measures it.
    pub fn paragraph(&self, s: &str, (x, y, w): (f32, f32, f32), f: &IDWriteTextFormat, c: D2D1_COLOR_F, align: Align) {
        if let Some(l) = self.g.layout(s, f, w, 10_000.0, align, true) {
            self.draw_layout(&l, x, y + self.dy.get(), c);
        }
    }

    fn draw_layout(&self, l: &IDWriteTextLayout, x: f32, y: f32, c: D2D1_COLOR_F) {
        self.color(c);
        unsafe { self.rt.DrawTextLayout(Vector2 { X: x, Y: y }, l, &self.brush, D2D1_DRAW_TEXT_OPTIONS_CLIP) };
    }

    /// Clips to `r` (window coordinates, not offset) until `unclip`.
    pub fn clip(&self, r: Rect) {
        unsafe { self.rt.PushAxisAlignedClip(&r.d2d(), D2D1_ANTIALIAS_MODE_PER_PRIMITIVE) };
    }

    pub fn unclip(&self) {
        unsafe { self.rt.PopAxisAlignedClip() };
    }
}

pub fn with_alpha(c: D2D1_COLOR_F, a: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F { a, ..c }
}
