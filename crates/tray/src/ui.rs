//! Material 3 widgets for the panel: the top bar, tabs, grouped list rows (with a
//! switch, slider, segmented button, filter chips or buttons) and notice cards.
//!
//! A `Ui` lays out and, given a painter, draws one page in a single pass from top
//! to bottom, recording where each control is. Clicks, hover and keyboard focus
//! are matched against those records, so they always agree with the screen.

use crate::flyout::Hit;
use crate::gfx::{glyph, with_alpha, Align, Gfx, Painter, Rect};
use crate::theme::{Color, Theme};

/// Panel width in DIPs: a compact (phone-width) Material layout.
pub const WIDTH: f32 = 360.0;
/// From the panel's edge to a group of rows.
const MARGIN: f32 = 12.0;
/// From a row's edge to its content.
const PAD: f32 = 16.0;
const GROUP_W: f32 = WIDTH - 2.0 * MARGIN;
/// Between the rows of a group, and the radii of a group's outer and inner corners.
const GAP: f32 = 2.0;
const R_OUTER: f32 = 20.0;
const R_INNER: f32 = 4.0;
/// State-layer opacities, and those of disabled content and containers.
const HOVER: f32 = 0.08;
const PRESS: f32 = 0.10;
const DIM: f32 = 0.38;
const DIM_FILL: f32 = 0.12;
/// Line heights of a row's headline and supporting text.
const LINE: f32 = 24.0;
const SUB_LINE: f32 = 20.0;
const ONE_LINE_ROW: f32 = 56.0;
const BUTTON_H: f32 = 40.0;
const CHIP_H: f32 = 32.0;
/// Room for a check mark in a chip or segment: an 18 dp icon and an 8 dp gap.
const CHECK_W: f32 = 26.0;

/// A control on screen. `pinned` ones (the top bar, tabs) don't scroll.
#[derive(Debug, Clone, Copy)]
pub struct Item {
    pub rect: Rect,
    pub hit: Hit,
    pub pinned: bool,
}

/// Pointer and keyboard state, drawn as state layers and focus rings.
#[derive(Debug, Clone, Copy, Default)]
pub struct Input {
    pub hover: Option<Hit>,
    pub press: Option<Hit>,
    /// Keyboard focus; only set after Tab, so the ring isn't shown for clicks.
    pub focus: Option<Hit>,
    pub drag: Option<Hit>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Kind {
    Filled,
    Tonal,
    Outlined,
    Danger,
}

#[derive(Clone, Copy)]
pub struct Button<'s> {
    pub label: &'s str,
    pub kind: Kind,
    pub enabled: bool,
    pub hit: Hit,
}

impl<'s> Button<'s> {
    pub fn new(label: &'s str, kind: Kind, hit: Hit) -> Button<'s> {
        Button { label, kind, enabled: true, hit }
    }
    pub fn enabled(self, enabled: bool) -> Button<'s> {
        Button { enabled, ..self }
    }
}

/// One option of a segmented button, chip set or tab row.
#[derive(Clone, Copy)]
pub struct Opt<'s> {
    pub label: &'s str,
    pub selected: bool,
    pub enabled: bool,
    pub hit: Hit,
}

impl<'s> Opt<'s> {
    pub fn new(label: &'s str, selected: bool, hit: Hit) -> Opt<'s> {
        Opt { label, selected, enabled: true, hit }
    }
    pub fn enabled(self, enabled: bool) -> Opt<'s> {
        Opt { enabled, ..self }
    }
}

/// Material 3 slider sizes: track and handle heights, outer track radius.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Size {
    Xs,
    M,
}

impl Size {
    fn track(self) -> f32 {
        match self {
            Size::Xs => 16.0,
            Size::M => 40.0,
        }
    }
    fn handle(self) -> f32 {
        match self {
            // 44 in the spec; shorter so stacked sliders fit, and clear of the label.
            Size::Xs => 36.0,
            Size::M => 52.0,
        }
    }
    fn radius(self) -> f32 {
        match self {
            Size::Xs => 8.0,
            Size::M => 12.0,
        }
    }
}

#[derive(Clone, Copy)]
pub struct Slider {
    pub value: Option<i64>,
    pub range: (i64, i64),
    pub enabled: bool,
    pub hit: Hit,
    pub size: Size,
    /// Drawn inside the track (medium size).
    pub icon: Option<&'static str>,
}

/// What a row shows at its right end.
pub enum Trailing<'s> {
    None,
    Switch(bool),
    Chevron,
    /// Opens something outside the panel.
    Launch,
    Value(String),
    /// A value and a chevron: the row leads to more about it.
    Next(String),
    Button(Button<'s>),
}

/// A control under a row's text, the row's full width.
pub enum Below<'s> {
    None,
    Segments(Vec<Opt<'s>>),
    Chips(Vec<Opt<'s>>),
    Slider(Slider),
    Buttons(Vec<Button<'s>>),
}

/// A list item: optional leading icon, headline, supporting text, a trailing
/// element and a control below. With `hit`, the row itself is clickable.
pub struct Row<'s> {
    icon: Option<&'static str>,
    headline: String,
    title: bool,
    sub: Option<String>,
    error: bool,
    trailing: Trailing<'s>,
    below: Below<'s>,
    hit: Option<Hit>,
    enabled: bool,
}

impl<'s> Row<'s> {
    pub fn new(headline: impl Into<String>) -> Row<'s> {
        Row {
            icon: None,
            headline: headline.into(),
            title: false,
            sub: None,
            error: false,
            trailing: Trailing::None,
            below: Below::None,
            hit: None,
            enabled: true,
        }
    }
    pub fn icon(self, icon: &'static str) -> Row<'s> {
        Row { icon: Some(icon), ..self }
    }
    /// A title-style headline (a monitor's name).
    pub fn title(self) -> Row<'s> {
        Row { title: true, ..self }
    }
    pub fn sub(self, s: impl Into<String>) -> Row<'s> {
        let s = s.into();
        Row { sub: (!s.is_empty()).then_some(s), ..self }
    }
    /// Supporting text in the error colour.
    pub fn error(self) -> Row<'s> {
        Row { error: true, ..self }
    }
    pub fn trailing(self, trailing: Trailing<'s>) -> Row<'s> {
        Row { trailing, ..self }
    }
    pub fn below(self, below: Below<'s>) -> Row<'s> {
        Row { below, ..self }
    }
    pub fn hit(self, hit: Hit) -> Row<'s> {
        Row { hit: Some(hit), ..self }
    }
    pub fn enabled(self, enabled: bool) -> Row<'s> {
        Row { enabled, ..self }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Tone {
    Info,
    Neutral,
    Error,
}

/// A card with an icon, a title, optional detail, progress and a button.
pub struct Notice<'s> {
    pub icon: &'static str,
    pub title: String,
    pub detail: Option<String>,
    pub tone: Tone,
    pub progress: Option<u8>,
    pub button: Option<Button<'s>>,
}

/// The value a slider in `r` has at `x`.
pub fn slider_value(r: Rect, x: f32, (lo, hi): (i64, i64)) -> i64 {
    let f = ((x - r.x - 2.0) / (r.w - 4.0).max(1.0)).clamp(0.0, 1.0);
    lo + (f * (hi - lo) as f32).round() as i64
}

pub struct Ui<'a> {
    p: Option<&'a Painter<'a>>,
    pub t: Theme,
    pub g: &'a Gfx,
    pub items: Vec<Item>,
    pub y: f32,
    /// Controls added now don't scroll.
    pub pinned: bool,
    input: Input,
}

impl<'a> Ui<'a> {
    pub fn new(p: Option<&'a Painter<'a>>, t: Theme, g: &'a Gfx, input: Input) -> Ui<'a> {
        Ui { p, t, g, items: Vec::new(), y: 0.0, pinned: false, input }
    }

    fn draw(&self, f: impl FnOnce(&Painter)) {
        if let Some(p) = self.p {
            f(p)
        }
    }

    fn push(&mut self, rect: Rect, hit: Hit) {
        self.items.push(Item { rect, hit, pinned: self.pinned });
    }

    /// Opacity of the state layer over `hit`.
    fn state(&self, hit: Hit) -> f32 {
        match (self.input.hover == Some(hit), self.input.press == Some(hit)) {
            (true, true) => PRESS,
            (true, false) => HOVER,
            _ => 0.0,
        }
    }

    /// Hover and press feedback: `c` (the content colour) at low opacity.
    fn layer(&self, r: Rect, radii: [f32; 4], hit: Hit, c: Color) {
        let a = self.state(hit);
        if a > 0.0 {
            self.draw(|p| p.fill_corners(r, radii, with_alpha(c, a)));
        }
    }

    /// The keyboard focus indicator.
    fn ring(&self, r: Rect, radius: f32, hit: Hit) {
        if self.input.focus == Some(hit) {
            let c = self.t.secondary;
            self.draw(|p| p.stroke(r, radius, 2.0, c));
        }
    }

    fn dim(&self, c: Color, enabled: bool) -> Color {
        if enabled {
            c
        } else {
            with_alpha(self.t.on_surface, DIM)
        }
    }

    // ---------- page furniture ----------

    /// Material's small top app bar: back button, title, one action. `divider`
    /// marks content scrolled under it.
    pub fn top_bar(&mut self, title: &str, back: Option<Hit>, action: Option<(&'static str, Hit)>, divider: bool) {
        let (t, g, y) = (self.t, self.g, self.y);
        let mut x = 20.0;
        if let Some(h) = back {
            self.icon_button(Rect::new(8.0, y + 8.0, 40.0, 40.0), glyph::BACK, h, t.on_surface);
            x = 56.0;
        }
        let mut right = WIDTH - 16.0;
        if let Some((icon, h)) = action {
            self.icon_button(Rect::new(WIDTH - 52.0, y + 8.0, 40.0, 40.0), icon, h, t.on_surface_variant);
            right = WIDTH - 56.0;
        }
        self.draw(|p| {
            p.text(title, Rect::new(x, y, right - x, 56.0), &g.f.title_large, t.on_surface, Align::Start);
            if divider {
                p.fill(Rect::new(0.0, y + 55.0, WIDTH, 1.0), 0.0, t.outline_variant);
            }
        });
        self.y += 56.0;
    }

    fn icon_button(&mut self, r: Rect, icon: &str, hit: Hit, c: Color) {
        let (g, a) = (self.g, self.state(hit));
        self.draw(|p| {
            if a > 0.0 {
                p.circle(r.x + r.w / 2.0, r.y + r.h / 2.0, r.w / 2.0, with_alpha(c, a));
            }
            p.text(icon, r, &g.f.icon, c, Align::Center);
        });
        self.push(r, hit);
        self.ring(r.grow(2.0), r.w / 2.0 + 2.0, hit);
    }

    /// Primary tabs: equal widths, the selected one in the primary colour with an
    /// indicator under its label.
    pub fn tabs(&mut self, tabs: &[Opt]) {
        let (t, g, y) = (self.t, self.g, self.y);
        let w = WIDTH / tabs.len().max(1) as f32;
        self.draw(|p| p.fill(Rect::new(0.0, y + 47.0, WIDTH, 1.0), 0.0, t.outline_variant));
        for (k, tab) in tabs.iter().enumerate() {
            let r = Rect::new(k as f32 * w, y, w, 48.0);
            let fg = if tab.selected { t.primary } else { t.on_surface_variant };
            if !tab.selected {
                self.layer(r, [0.0; 4], tab.hit, t.on_surface);
            }
            self.draw(|p| {
                p.text(tab.label, r, &g.f.title_small, fg, Align::Center);
                if tab.selected {
                    let lw = g.text_width(tab.label, &g.f.title_small).max(24.0);
                    let ind = Rect::new(r.x + (w - lw) / 2.0, y + 45.0, lw, 3.0);
                    p.fill_corners(ind, [3.0, 3.0, 0.0, 0.0], t.primary);
                }
            });
            if !tab.selected {
                self.push(r, tab.hit);
            }
            self.ring(r.grow(-4.0), 8.0, tab.hit);
        }
        self.y += 48.0;
    }

    /// A list subheader: a short title over the next group.
    pub fn subheader(&mut self, s: &str) {
        let (t, g) = (self.t, self.g);
        let y = self.y + 4.0;
        let r = Rect::new(MARGIN + PAD, y, GROUP_W - 2.0 * PAD, 20.0);
        self.draw(|p| p.text(s, r, &g.f.title_small, t.primary, Align::Start));
        self.y = y + 28.0;
    }

    /// Small text at both ends of a line.
    pub fn footer(&mut self, left: &str, left_error: bool, right: &str) {
        let (t, g, y) = (self.t, self.g, self.y);
        let rw = g.text_width(right, &g.f.body_small) + 2.0;
        let x = MARGIN + 8.0;
        let left_color = if left_error { t.error } else { t.on_surface_variant };
        self.draw(|p| {
            p.text(left, Rect::new(x, y, WIDTH - 2.0 * x - rw - 12.0, 20.0), &g.f.body_small, left_color, Align::Start);
            p.text(right, Rect::new(WIDTH - x - rw, y, rw, 20.0), &g.f.body_small, t.on_surface_variant, Align::End);
        });
        self.y += 32.0;
    }

    /// A large icon in a circle, a title and centred text.
    pub fn hero(&mut self, icon: &str, title: &str, body: &str) {
        let (t, g) = (self.t, self.g);
        let y = self.y + 12.0;
        let bw = WIDTH - 40.0;
        let bh = g.text_height(body, &g.f.body_medium, bw);
        self.draw(|p| {
            p.circle(WIDTH / 2.0, y + 36.0, 36.0, t.primary_container);
            p.text(
                icon,
                Rect::new(WIDTH / 2.0 - 24.0, y + 12.0, 48.0, 48.0),
                &g.f.icon_large,
                t.on_primary_container,
                Align::Center,
            );
            p.text(
                title,
                Rect::new(24.0, y + 84.0, WIDTH - 48.0, 32.0),
                &g.f.headline_small,
                t.on_surface,
                Align::Center,
            );
            p.paragraph(body, (20.0, y + 120.0, bw), &g.f.body_medium, t.on_surface_variant, Align::Center);
        });
        self.y = y + 120.0 + bh + 20.0;
    }

    pub fn center_button(&mut self, b: Button) {
        let w = self.button_w(&b);
        self.button(Rect::new((WIDTH - w) / 2.0, self.y, w, BUTTON_H), b);
        self.y += BUTTON_H + 24.0;
    }

    /// One centred line of small text.
    pub fn caption(&mut self, s: &str) {
        let (t, g, y) = (self.t, self.g, self.y);
        self.draw(|p| {
            p.text(s, Rect::new(MARGIN, y, GROUP_W, 20.0), &g.f.body_small, t.on_surface_variant, Align::Center)
        });
        self.y += 28.0;
    }

    pub fn notice(&mut self, n: &Notice) {
        let (t, g, y) = (self.t, self.g, self.y);
        let (bg, fg, kind) = match n.tone {
            Tone::Info => (t.primary_container, t.on_primary_container, Kind::Filled),
            Tone::Neutral => (t.secondary_container, t.on_secondary_container, Kind::Filled),
            Tone::Error => (t.error_container, t.on_error_container, Kind::Danger),
        };
        let (x, w) = (MARGIN, GROUP_W);
        let tx = x + 16.0 + 24.0 + 12.0;
        let tw = x + w - 16.0 - tx;
        let detail_h = n.detail.as_deref().map_or(0.0, |d| g.text_height(d, &g.f.body_medium, tw));
        let mut h = 16.0 + 20.0 + detail_h;
        let progress_y = y + h + 12.0;
        if n.progress.is_some() {
            h += 12.0 + 4.0;
        }
        let button_y = y + h + 12.0;
        if n.button.is_some() {
            h += 12.0 + BUTTON_H;
        }
        h += 16.0;
        self.draw(|p| {
            p.fill(Rect::new(x, y, w, h), 16.0, bg);
            p.text(n.icon, Rect::new(x + 16.0, y + 14.0, 24.0, 24.0), &g.f.icon, fg, Align::Center);
            p.text(&n.title, Rect::new(tx, y + 16.0, tw, 20.0), &g.f.title_small, fg, Align::Start);
            if let Some(d) = &n.detail {
                p.paragraph(d, (tx, y + 36.0, tw), &g.f.body_medium, fg, Align::Start);
            }
            if let Some(pct) = n.progress {
                progress(p, Rect::new(tx, progress_y, tw, 4.0), pct, fg, with_alpha(fg, 0.24));
            }
        });
        if let Some(b) = n.button {
            let b = Button { kind, ..b };
            let bw = self.button_w(&b);
            self.button(Rect::new(x + w - 16.0 - bw, button_y, bw, BUTTON_H), b);
        }
        self.y += h + 12.0;
    }

    /// Rows on rounded cards: large corners at the ends of the group, small ones
    /// between rows.
    pub fn group(&mut self, rows: &[Row]) {
        let n = rows.len();
        for (k, row) in rows.iter().enumerate() {
            let h = self.row_height(row);
            let r = Rect::new(MARGIN, self.y, GROUP_W, h);
            let top = if k == 0 { R_OUTER } else { R_INNER };
            let bottom = if k + 1 == n { R_OUTER } else { R_INNER };
            let radii = [top, top, bottom, bottom];
            let card = self.t.card;
            self.draw(|p| p.fill_corners(r, radii, card));
            self.row(row, r, radii);
            self.y += h + GAP;
        }
        self.y += 16.0 - GAP;
    }

    // ---------- rows ----------

    fn trailing_w(&self, t: &Trailing) -> f32 {
        let g = self.g;
        match t {
            Trailing::None => 0.0,
            Trailing::Switch(_) => 52.0,
            Trailing::Chevron | Trailing::Launch => 20.0,
            Trailing::Value(s) => g.text_width(s, &g.f.label_large) + 2.0,
            Trailing::Next(s) => g.text_width(s, &g.f.label_large) + 2.0 + 24.0,
            Trailing::Button(b) => self.button_w(b),
        }
    }

    /// Left edge and width of a row's text in `r`.
    fn text_span(&self, row: &Row, r: Rect) -> (f32, f32) {
        let x = r.x + PAD + if row.icon.is_some() { 40.0 } else { 0.0 };
        let tw = self.trailing_w(&row.trailing);
        (x, r.right() - PAD - x - if tw > 0.0 { tw + 12.0 } else { 0.0 })
    }

    fn head_h(&self, row: &Row, text_w: f32) -> f32 {
        let g = self.g;
        LINE + row.sub.as_deref().map_or(0.0, |s| g.text_height(s, &g.f.body_medium, text_w).max(SUB_LINE))
    }

    /// The gap above the control below a row's text, and its height.
    fn below_h(&self, below: &Below) -> (f32, f32) {
        let w = GROUP_W - 2.0 * PAD;
        match below {
            Below::None => (0.0, 0.0),
            Below::Segments(_) => (12.0, BUTTON_H),
            Below::Chips(o) => (12.0, self.chip_rects(0.0, 0.0, w, o).last().map_or(0.0, |r| r.bottom())),
            Below::Slider(s) => (if s.size == Size::Xs { 0.0 } else { 2.0 }, s.size.handle()),
            Below::Buttons(b) => (12.0, self.button_rects(0.0, 0.0, w, b).last().map_or(0.0, |r| r.bottom())),
        }
    }

    fn row_height(&self, row: &Row) -> f32 {
        let (_, text_w) = self.text_span(row, Rect::new(MARGIN, 0.0, GROUP_W, 0.0));
        let head = self.head_h(row, text_w);
        let (gap, below) = self.below_h(&row.below);
        if row.sub.is_none() && below == 0.0 {
            return ONE_LINE_ROW;
        }
        let bottom = match &row.below {
            Below::Slider(s) if s.size == Size::Xs => 4.0,
            Below::Slider(_) => 6.0,
            _ => 14.0,
        };
        12.0 + head + gap + below + bottom
    }

    fn row(&mut self, row: &Row, r: Rect, radii: [f32; 4]) {
        let (t, g) = (self.t, self.g);
        let (tx, tw) = self.text_span(row, r);
        let head = self.head_h(row, tw);
        let (gap, below) = self.below_h(&row.below);
        let one_line = row.sub.is_none() && below == 0.0;
        let y = r.y + if one_line { 16.0 } else { 12.0 };
        let cy = y + head / 2.0;
        let right = r.right() - PAD;

        // With a control below, only the text part responds to the row's hit.
        let (hit_rect, hit_radii) = if below > 0.0 {
            (Rect::new(r.x, r.y, r.w, y - r.y + head + 6.0), [radii[0], radii[1], 0.0, 0.0])
        } else {
            (r, radii)
        };
        let row_hit = row.hit.filter(|_| row.enabled);
        if let Some(h) = row_hit {
            self.layer(hit_rect, hit_radii, h, t.on_surface);
        }
        let fg = self.dim(t.on_surface, row.enabled);
        let fg2 = self.dim(if row.error { t.error } else { t.on_surface_variant }, row.enabled);
        let icon_c = self.dim(t.on_surface_variant, row.enabled);
        self.draw(|p| {
            if let Some(icon) = row.icon {
                p.text(icon, Rect::new(r.x + PAD, cy - 12.0, 24.0, 24.0), &g.f.icon, icon_c, Align::Center);
            }
            let font = if row.title { &g.f.title_medium } else { &g.f.body_large };
            p.text(&row.headline, Rect::new(tx, y, tw, LINE), font, fg, Align::Start);
            if let Some(sub) = &row.sub {
                p.paragraph(sub, (tx, y + LINE, tw), &g.f.body_medium, fg2, Align::Start);
            }
        });

        match &row.trailing {
            Trailing::None => {}
            Trailing::Switch(on) => {
                let pressed = row_hit.is_some_and(|h| self.state(h) == PRESS);
                let sr = Rect::new(right - 52.0, cy - 16.0, 52.0, 32.0);
                self.draw(|p| switch(p, &t, g, sr, *on, row.enabled, pressed));
            }
            Trailing::Chevron | Trailing::Launch => {
                let icon = if matches!(row.trailing, Trailing::Launch) { glyph::LAUNCH } else { glyph::CHEVRON_RIGHT };
                self.draw(|p| {
                    p.text(icon, Rect::new(right - 20.0, cy - 12.0, 20.0, 24.0), &g.f.icon_small, icon_c, Align::Center)
                });
            }
            Trailing::Value(s) | Trailing::Next(s) => {
                let next = matches!(row.trailing, Trailing::Next(_));
                let end = if next { right - 24.0 } else { right };
                let w = g.text_width(s, &g.f.label_large) + 2.0;
                self.draw(|p| {
                    p.text(s, Rect::new(end - w, cy - 12.0, w, 24.0), &g.f.label_large, icon_c, Align::End);
                    if next {
                        let chevron = Rect::new(right - 20.0, cy - 12.0, 20.0, 24.0);
                        p.text(glyph::CHEVRON_RIGHT, chevron, &g.f.icon_small, icon_c, Align::Center);
                    }
                });
            }
            Trailing::Button(b) => {
                let bw = self.button_w(b);
                self.button(Rect::new(right - bw, cy - BUTTON_H / 2.0, bw, BUTTON_H), *b);
            }
        }

        let (bx, by, bw) = (r.x + PAD, y + head + gap, r.w - 2.0 * PAD);
        match &row.below {
            Below::None => {}
            Below::Segments(o) => self.segments(Rect::new(bx, by, bw, BUTTON_H), o),
            Below::Chips(o) => self.chips(bx, by, bw, o),
            Below::Slider(s) => self.slider(Rect::new(bx, by, bw, s.size.handle()), *s),
            Below::Buttons(b) => {
                for (b, br) in b.iter().zip(self.button_rects(bx, by, bw, b)) {
                    self.button(br, *b);
                }
            }
        }

        // Pushed last, so the controls inside the row get their clicks first.
        if let Some(h) = row_hit {
            self.push(hit_rect, h);
            self.ring(hit_rect.grow(-2.0), 10.0, h);
        }
    }

    // ---------- controls ----------

    /// A segmented button. Segments share the width equally when the labels fit,
    /// otherwise by label length; the check mark is left out when there is no room.
    fn segments(&mut self, r: Rect, opts: &[Opt]) {
        let (t, g) = (self.t, self.g);
        let n = opts.len().max(1);
        let pad = 24.0;
        let labels: Vec<f32> = opts.iter().map(|o| g.text_width(o.label, &g.f.label_large) + 2.0).collect();
        let equal = r.w / n as f32;
        let widths: Vec<f32> = if labels.iter().all(|l| l + pad + CHECK_W <= equal) {
            vec![equal; n]
        } else {
            let with_check: Vec<f32> = labels.iter().map(|l| l + pad + CHECK_W).collect();
            let need = if with_check.iter().sum::<f32>() <= r.w {
                with_check
            } else {
                labels.iter().map(|l| l + pad).collect()
            };
            let extra = (r.w - need.iter().sum::<f32>()) / n as f32;
            need.iter().map(|w| w + extra).collect()
        };
        let radius = r.h / 2.0;
        let mut x = r.x;
        for (k, o) in opts.iter().enumerate() {
            let w = widths[k];
            let sr = Rect::new(x, r.y, w, r.h);
            let radii = match (k == 0, k + 1 == opts.len()) {
                (true, true) => [radius; 4],
                (true, false) => [radius, 0.0, 0.0, radius],
                (false, true) => [0.0, radius, radius, 0.0],
                (false, false) => [0.0; 4],
            };
            let fg = match (o.selected, o.enabled) {
                (true, true) => t.on_secondary_container,
                (false, true) => t.on_surface,
                _ => with_alpha(t.on_surface, DIM),
            };
            if o.selected {
                let fill = if o.enabled { t.secondary_container } else { with_alpha(t.on_surface, DIM_FILL) };
                self.draw(|p| p.fill_corners(sr, radii, fill));
            } else if o.enabled {
                self.layer(sr, radii, o.hit, t.on_surface);
            }
            let check = o.selected && labels[k] + pad + CHECK_W <= w;
            let content = labels[k] + if check { CHECK_W } else { 0.0 };
            let cx = sr.x + (w - content) / 2.0;
            self.draw(|p| {
                if check {
                    let icon = Rect::new(cx, r.y + (r.h - 18.0) / 2.0, 18.0, 18.0);
                    p.text(glyph::CHECK, icon, &g.f.icon_small, fg, Align::Center);
                }
                let lx = cx + if check { CHECK_W } else { 0.0 };
                p.text(o.label, Rect::new(lx, r.y, labels[k].min(w - 8.0), r.h), &g.f.label_large, fg, Align::Start);
                if k > 0 {
                    p.fill(Rect::new(x - 0.5, r.y, 1.0, r.h), 0.0, t.outline);
                }
            });
            if o.enabled && !o.selected {
                self.push(sr, o.hit);
            }
            self.ring(sr.grow(-3.0), 8.0, o.hit);
            x += w;
        }
        self.draw(|p| p.stroke(r, radius, 1.0, t.outline));
    }

    fn chip_w(&self, o: &Opt) -> f32 {
        let lw = self.g.text_width(o.label, &self.g.f.label_large) + 2.0;
        lw + if o.selected { 8.0 + CHECK_W + 16.0 } else { 32.0 }
    }

    /// Chips from left to right, wrapping onto more rows.
    fn chip_rects(&self, x: f32, y: f32, w: f32, opts: &[Opt]) -> Vec<Rect> {
        let (mut cx, mut cy) = (x, y);
        let mut out = Vec::with_capacity(opts.len());
        for o in opts {
            let cw = self.chip_w(o).min(w);
            if cx > x && cx + cw > x + w {
                cx = x;
                cy += CHIP_H + 8.0;
            }
            out.push(Rect::new(cx, cy, cw, CHIP_H));
            cx += cw + 8.0;
        }
        out
    }

    /// Filter chips for a single choice: the selected one filled, with a check mark.
    fn chips(&mut self, x: f32, y: f32, w: f32, opts: &[Opt]) {
        let (t, g) = (self.t, self.g);
        for (o, r) in opts.iter().zip(self.chip_rects(x, y, w, opts)) {
            if o.selected {
                let fill = if o.enabled { t.secondary_container } else { with_alpha(t.on_surface, DIM_FILL) };
                let fg = if o.enabled { t.on_secondary_container } else { with_alpha(t.on_surface, DIM) };
                self.draw(|p| {
                    p.fill(r, 8.0, fill);
                    p.text(
                        glyph::CHECK,
                        Rect::new(r.x + 8.0, r.y + 7.0, 18.0, 18.0),
                        &g.f.icon_small,
                        fg,
                        Align::Center,
                    );
                    let label = Rect::new(r.x + 8.0 + CHECK_W, r.y, r.w - 8.0 - CHECK_W - 14.0, r.h);
                    p.text(o.label, label, &g.f.label_large, fg, Align::Start);
                });
            } else {
                let line = if o.enabled { t.outline_variant } else { with_alpha(t.on_surface, DIM_FILL) };
                let fg = self.dim(t.on_surface_variant, o.enabled);
                self.draw(|p| p.stroke(r, 8.0, 1.0, line));
                if o.enabled {
                    self.layer(r, [8.0; 4], o.hit, t.on_surface_variant);
                    self.push(r, o.hit);
                }
                self.draw(|p| p.text(o.label, r, &g.f.label_large, fg, Align::Center));
            }
            self.ring(r.grow(2.0), 10.0, o.hit);
        }
    }

    fn button_w(&self, b: &Button) -> f32 {
        self.g.text_width(b.label, &self.g.f.label_large) + 2.0 + 32.0
    }

    fn button_rects(&self, x: f32, y: f32, w: f32, buttons: &[Button]) -> Vec<Rect> {
        let (mut bx, mut by) = (x, y);
        let mut out = Vec::with_capacity(buttons.len());
        for b in buttons {
            let bw = self.button_w(b).min(w);
            if bx > x && bx + bw > x + w {
                bx = x;
                by += BUTTON_H + 8.0;
            }
            out.push(Rect::new(bx, by, bw, BUTTON_H));
            bx += bw + 8.0;
        }
        out
    }

    /// Filled, tonal, outlined or error-coloured button.
    fn button(&mut self, r: Rect, b: Button) {
        let (t, g) = (self.t, self.g);
        let (bg, fg, line) = match b.kind {
            Kind::Filled => (Some(t.primary), t.on_primary, None),
            Kind::Tonal => (Some(t.secondary_container), t.on_secondary_container, None),
            Kind::Outlined => (None, t.primary, Some(t.outline)),
            Kind::Danger => (Some(t.error), t.on_error, None),
        };
        let (bg, fg, line) = if b.enabled {
            (bg, fg, line)
        } else {
            let fill = with_alpha(t.on_surface, DIM_FILL);
            (bg.map(|_| fill), with_alpha(t.on_surface, DIM), line.map(|_| fill))
        };
        let radius = r.h / 2.0;
        self.draw(|p| {
            if let Some(bg) = bg {
                p.fill(r, radius, bg);
            }
            if let Some(line) = line {
                p.stroke(r, radius, 1.0, line);
            }
        });
        if b.enabled {
            self.layer(r, [radius; 4], b.hit, fg);
            self.push(r, b.hit);
        }
        self.draw(|p| p.text(b.label, r, &g.f.label_large, fg, Align::Center));
        self.ring(r.grow(2.0), radius + 2.0, b.hit);
    }

    /// Material 3's slider: a thick track split by a narrow handle, a stop dot at
    /// the end, and optionally an icon inside the track.
    fn slider(&mut self, r: Rect, s: Slider) {
        const HANDLE_W: f32 = 4.0;
        const INNER: f32 = 2.0;
        const SPACE: f32 = 6.0;
        let (t, g) = (self.t, self.g);
        let (th, ro) = (s.size.track(), s.size.radius());
        let cy = r.y + r.h / 2.0;
        let track = |x0: f32, x1: f32| Rect::new(x0, cy - th / 2.0, x1 - x0, th);
        let (active, inactive, handle) = if s.enabled {
            (t.primary, t.secondary_container, t.primary)
        } else {
            (with_alpha(t.on_surface, DIM), with_alpha(t.on_surface, DIM_FILL), with_alpha(t.on_surface, DIM))
        };
        let (lo, hi) = s.range;
        let frac = s.value.map(|v| ((v - lo) as f32 / (hi - lo).max(1) as f32).clamp(0.0, 1.0));
        let hx = frac.map(|f| r.x + HANDLE_W / 2.0 + f * (r.w - HANDLE_W));
        let dragging = self.input.drag == Some(s.hit);
        self.draw(|p| {
            let Some(hx) = hx else {
                p.fill(track(r.x, r.right()), ro, inactive);
                return;
            };
            let a_end = hx - HANDLE_W / 2.0 - SPACE;
            let i_start = hx + HANDLE_W / 2.0 + SPACE;
            if a_end > r.x {
                p.fill_corners(track(r.x, a_end), [ro, INNER, INNER, ro], active);
            }
            if i_start < r.right() {
                p.fill_corners(track(i_start, r.right()), [INNER, ro, ro, INNER], inactive);
                if r.right() - i_start > th * 1.5 {
                    p.circle(r.right() - th / 2.0, cy, 2.0, active);
                }
            }
            let hw = if dragging { 2.0 } else { HANDLE_W };
            p.fill(Rect::new(hx - hw / 2.0, cy - r.h / 2.0, hw, r.h), hw / 2.0, handle);
            if let Some(icon) = s.icon {
                let room = 24.0 + 16.0;
                let (on_active, on_inactive) = if s.enabled {
                    (t.on_primary, t.on_secondary_container)
                } else {
                    (with_alpha(t.card, 0.9), with_alpha(t.on_surface, DIM))
                };
                if a_end - r.x >= room {
                    p.text(icon, Rect::new(r.x + 8.0, cy - 12.0, 24.0, 24.0), &g.f.icon, on_active, Align::Center);
                } else if r.right() - i_start >= room + th {
                    p.text(
                        icon,
                        Rect::new(i_start + 8.0, cy - 12.0, 24.0, 24.0),
                        &g.f.icon,
                        on_inactive,
                        Align::Center,
                    );
                }
            }
        });
        if s.enabled {
            self.push(r, s.hit);
        }
        if let Some(hx) = hx {
            self.ring(Rect::new(hx - 7.0, r.y - 3.0, 14.0, r.h + 6.0), 7.0, s.hit);
        }
    }
}

/// An on/off switch, 52 × 32: outlined with a small handle when off, filled with a
/// large handle and a check mark when on.
fn switch(p: &Painter, t: &Theme, g: &Gfx, r: Rect, on: bool, enabled: bool, pressed: bool) {
    let cy = r.y + r.h / 2.0;
    let radius = r.h / 2.0;
    if on {
        p.fill(r, radius, if enabled { t.primary } else { with_alpha(t.on_surface, DIM_FILL) });
        let cx = r.right() - radius;
        let d = if pressed { 28.0 } else { 24.0 };
        p.circle(cx, cy, d / 2.0, if enabled { t.on_primary } else { t.card });
        let icon = if enabled { t.on_primary_container } else { with_alpha(t.on_surface, DIM) };
        p.text(glyph::CHECK, Rect::new(cx - 8.0, cy - 8.0, 16.0, 16.0), &g.f.icon_tiny, icon, Align::Center);
    } else {
        let (track, line, handle) = if enabled {
            (t.surface_highest, t.outline, t.outline)
        } else {
            (with_alpha(t.surface_highest, DIM_FILL), with_alpha(t.on_surface, DIM_FILL), with_alpha(t.on_surface, DIM))
        };
        p.fill(r, radius, track);
        p.stroke(r, radius, 2.0, line);
        let d = if pressed { 28.0 } else { 16.0 };
        p.circle(r.x + radius, cy, d / 2.0, handle);
    }
}

/// Material 3's linear progress indicator: the done part, a gap, the rest and a
/// stop dot.
fn progress(p: &Painter, r: Rect, pct: u8, active: Color, track: Color) {
    let done = r.w * (pct.min(100) as f32 / 100.0);
    let cy = r.y + r.h / 2.0;
    if done > 0.0 {
        p.fill(Rect::new(r.x, r.y, done, r.h), r.h / 2.0, active);
    }
    let rest = if done > 0.0 { done + 4.0 } else { 0.0 };
    if rest < r.w {
        p.fill(Rect::new(r.x + rest, r.y, r.w - rest, r.h), r.h / 2.0, track);
        p.circle(r.right() - r.h / 2.0, cy, r.h / 2.0, active);
    }
}
