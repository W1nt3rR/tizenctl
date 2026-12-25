//! Material 3 widgets for the panel, as GPUI elements: the top bar, tabs, grouped
//! list rows (with a switch, slider, segmented button, filter chips or buttons)
//! and notice cards.
//!
//! A `Ui` collects a page's elements from top to bottom. GPUI lays them out, and
//! gives hover, press and keyboard focus (Tab, Enter, Space) to every control.
//! Clicks go to [`crate::flyout::activate`], outside GPUI's update.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::OnceLock;

use gpui::prelude::*;
use gpui::{
    canvas, div, linear_color_stop, linear_gradient, px, AnimationExt, AnyElement, Bounds, Div, ElementId, FocusHandle,
    FontWeight, Hsla, MouseButton, Pixels, ScrollDelta, SharedString, SpringPlayback, Stateful,
};

use crate::flyout::{self, Drag, Hit, Knob};
use crate::motion::{self, mix, mix_color, on_change, Indicator, Surface};
use crate::theme::{tint, Color, Theme};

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

/// Panel width in DIPs: a compact (phone-width) Material layout.
pub const WIDTH: f32 = 360.0;
/// From the panel's edge to a group of rows.
const MARGIN: f32 = 12.0;
/// From a row's edge to its content.
const PAD: f32 = 16.0;
const GROUP_W: f32 = WIDTH - 2.0 * MARGIN;
/// A slider's left edge in the window, and its width (rows are full width).
pub const SLIDER_X: f32 = MARGIN + PAD;
pub const SLIDER_W: f32 = GROUP_W - 2.0 * PAD;
/// Between the rows of a group, and the radii of a group's outer and inner corners.
const GAP: f32 = 2.0;
const R_OUTER: f32 = 20.0;
const R_INNER: f32 = 4.0;
/// Opacities of disabled content and containers.
const DIM: f32 = 0.38;
const DIM_FILL: f32 = 0.12;
const BUTTON_H: f32 = 40.0;
const CHIP_H: f32 = 32.0;
/// A colour sample, and the room for it with its focus ring.
const SWATCH: f32 = 28.0;
const SWATCH_BOX: f32 = 36.0;
/// Heights of the pinned top bar and of a monitor page's tabs.
pub const TOP_BAR_H: f32 = 56.0;
pub const TABS_H: f32 = 48.0;

// ---------- type and colour ----------

/// Font families, picked once from what Windows has: Segoe UI Variable and
/// Segoe Fluent Icons on Windows 11, Segoe UI and Segoe MDL2 Assets on Windows 10.
static FONTS: OnceLock<(SharedString, SharedString)> = OnceLock::new();

fn fonts() -> &'static (SharedString, SharedString) {
    FONTS.get_or_init(|| {
        // The installed-fonts list in the registry: much cheaper than asking
        // DirectWrite for every font family.
        let installed = |name: &str| {
            tizen_core::registry::read_string(
                windows::Win32::System::Registry::HKEY_LOCAL_MACHINE,
                r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\Fonts",
                &format!("{name} (TrueType)"),
            )
            .is_some()
        };
        let text = if installed("Segoe UI Variable") { "Segoe UI Variable Text" } else { "Segoe UI" };
        let icons = if installed("Segoe Fluent Icons") { "Segoe Fluent Icons" } else { "Segoe MDL2 Assets" };
        (text.into(), icons.into())
    })
}

/// The Material 3 type scale (sizes and line heights in DIPs; "medium" is weight 500).
#[derive(Clone, Copy)]
pub enum Type {
    HeadlineSmall,
    TitleLarge,
    TitleMedium,
    TitleSmall,
    BodyLarge,
    BodyMedium,
    BodySmall,
    LabelLarge,
    LabelMedium,
}

impl Type {
    fn metrics(self) -> (f32, f32, bool) {
        match self {
            Type::HeadlineSmall => (24.0, 32.0, false),
            Type::TitleLarge => (22.0, 28.0, false),
            Type::TitleMedium => (16.0, 24.0, true),
            Type::TitleSmall => (14.0, 20.0, true),
            Type::BodyLarge => (16.0, 24.0, false),
            Type::BodyMedium => (14.0, 20.0, false),
            Type::BodySmall => (12.0, 16.0, false),
            Type::LabelLarge => (14.0, 20.0, true),
            Type::LabelMedium => (12.0, 16.0, true),
        }
    }
}

pub fn hsla(c: Color) -> Hsla {
    c.into()
}

pub fn with_alpha(c: Color, a: f32) -> Color {
    Color { a, ..c }
}

/// Text in one style and colour; trimmed with an ellipsis unless `wrap`.
pub fn text(s: impl Into<SharedString>, ty: Type, c: Color) -> Div {
    let (size, line, medium) = ty.metrics();
    div()
        .font_family(fonts().0.clone())
        .text_size(px(size))
        .line_height(px(line))
        .font_weight(if medium { FontWeight(500.0) } else { FontWeight::NORMAL })
        .text_color(hsla(c))
        .child(s.into())
}

fn line(s: impl Into<SharedString>, ty: Type, c: Color) -> Div {
    text(s, ty, c).min_w_0().truncate()
}

/// An icon glyph centred in a `box_size` square.
pub fn icon(glyph: &'static str, size: f32, box_size: f32, c: Color) -> Div {
    div()
        .flex_shrink_0()
        .size(px(box_size))
        .flex()
        .items_center()
        .justify_center()
        .font_family(fonts().1.clone())
        .text_size(px(size))
        .line_height(px(box_size))
        .text_color(hsla(c))
        .child(glyph)
}

fn id(hit: Hit, n: usize) -> ElementId {
    ElementId::Name(SharedString::from(format!("{hit:?}#{n}")))
}

/// All four corners.
fn round(r: f32) -> [f32; 4] {
    [r; 4]
}

/// A control's border, clear but for the focus ring.
const RING: f32 = 2.0;

/// Keyboard focus in one part of the panel: a handle per control, kept across
/// frames by element id, and where each control was drawn in the last frame.
#[derive(Default)]
pub struct Focus {
    handles: RefCell<HashMap<ElementId, FocusHandle>>,
    drawn: RefCell<Vec<(FocusHandle, Bounds<Pixels>)>>,
}

impl Focus {
    /// Where the control with focus handle `h` was drawn, in window coordinates.
    pub fn bounds(&self, h: &FocusHandle) -> Option<Bounds<Pixels>> {
        self.drawn.borrow().iter().find(|(x, _)| x == h).map(|(_, b)| *b)
    }
}

/// A control's stop in the Tab order.
struct Tab {
    handle: FocusHandle,
    focus: &'static Focus,
}

impl Tab {
    /// Makes `el` focusable, and records where it is drawn so that the panel can
    /// scroll it into view.
    fn apply(self, el: Stateful<Div>) -> Stateful<Div> {
        let Tab { handle, focus } = self;
        let drawn = handle.clone();
        el.track_focus(&handle).child(
            canvas(move |b, _, _| focus.drawn.borrow_mut().push((drawn, b)), |_, _, _, _| {})
                .absolute()
                .top_0()
                .left_0()
                .size_full(),
        )
    }
}

/// Makes `el` clickable: clicks (and Enter or Space when focused) run `hit`.
fn clickable(el: Stateful<Div>, hit: Hit, tab: Tab) -> Stateful<Div> {
    tab.apply(el).on_click(move |_, _, cx| {
        cx.stop_propagation();
        flyout::activate(hit);
    })
}

/// A clickable control with a 2 dp focus ring, in a border that is otherwise clear.
fn control(el: Stateful<Div>, hit: Hit, ring: Color, tab: Tab) -> Stateful<Div> {
    clickable(el, hit, tab)
        .border_2()
        .border_color(gpui::transparent_black())
        .focus_visible(move |s| s.border_color(hsla(ring)))
}

/// A clickable control that has its own outline: the ring goes over it.
fn outlined_control(el: Stateful<Div>, hit: Hit, ring: Color, tab: Tab) -> Stateful<Div> {
    clickable(el, hit, tab)
        .border_1()
        .border_color(gpui::transparent_black())
        .focus_visible(move |s| s.border_color(hsla(ring)))
}

// ---------- widget descriptions ----------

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
    pub hit: Hit,
}

impl<'s> Opt<'s> {
    pub fn new(label: &'s str, selected: bool, hit: Hit) -> Opt<'s> {
        Opt { label, selected, hit }
    }
}

/// One colour of a set to pick from.
#[derive(Clone, Copy)]
pub struct Swatch {
    pub color: Color,
    pub selected: bool,
    pub hit: Hit,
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
    pub knob: Knob,
    pub size: Size,
    /// Moves along with any other slider of the same setting.
    pub synced: bool,
    /// Drawn inside the track (medium size).
    pub icon: Option<&'static str>,
}

impl Slider {
    /// It moves with this drag: its own, or that of a slider it is synced with.
    fn follows(&self, d: &Drag) -> bool {
        match (d.knob, self.knob) {
            (Knob::Level { setting: dragged, .. }, Knob::Level { setting, .. }) if self.synced => dragged == setting,
            (dragged, own) => dragged == own,
        }
    }
}

/// A text button in a line of small text.
pub struct Link<'s> {
    pub label: &'s str,
    pub hit: Hit,
    /// Looks like the text around it.
    pub quiet: bool,
    /// The labels it can get. It is as wide as the widest, so that a new one moves
    /// nothing under the pointer.
    pub labels: &'s [&'s str],
}

impl<'s> Link<'s> {
    pub fn new(label: &'s str, hit: Hit) -> Link<'s> {
        Link { label, hit, quiet: false, labels: &[] }
    }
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
    Swatches(Vec<Swatch>),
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
    progress: Option<u8>,
    error: bool,
    trailing: Trailing<'s>,
    below: Below<'s>,
    hit: Option<Hit>,
}

impl<'s> Row<'s> {
    pub fn new(headline: impl Into<String>) -> Row<'s> {
        Row {
            icon: None,
            headline: headline.into(),
            title: false,
            sub: None,
            progress: None,
            error: false,
            trailing: Trailing::None,
            below: Below::None,
            hit: None,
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
    /// A progress bar (in percent) in place of the supporting text.
    pub fn progress(self, progress: Option<u8>) -> Row<'s> {
        Row { progress, ..self }
    }
    /// Supporting text in the error colour.
    pub fn error(self) -> Row<'s> {
        Row { error: true, ..self }
    }
    /// Says what went wrong, if something did, instead of the supporting text.
    pub fn problem(self, problem: Option<&str>) -> Row<'s> {
        match problem {
            Some(p) => self.sub(p).error(),
            None => self,
        }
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

/// Width of a slider's handle.
const HANDLE_W: f32 = 4.0;

/// How far along a slider `x` (window DIPs) is: 0 to 1 on the track.
pub fn slider_pos(x: f32) -> f32 {
    (x - SLIDER_X - HANDLE_W / 2.0) / (SLIDER_W - HANDLE_W)
}

/// The value `pos` along a slider.
pub fn slider_value(pos: f32, (lo, hi): (i64, i64)) -> i64 {
    lo + (pos.clamp(0.0, 1.0) * (hi - lo) as f32).round() as i64
}

/// How far along a slider a value is.
fn value_pos(v: i64, (lo, hi): (i64, i64)) -> f32 {
    ((v - lo) as f32 / (hi - lo).max(1) as f32).clamp(0.0, 1.0)
}

/// A wheel movement in lines.
pub fn lines(d: ScrollDelta) -> f32 {
    match d {
        ScrollDelta::Lines(p) => p.y,
        ScrollDelta::Pixels(p) => p.y.as_f32() / 40.0,
    }
}

// ---------- the page builder ----------

pub struct Ui<'a> {
    pub t: Theme,
    items: Vec<AnyElement>,
    /// Numbers element ids, so two controls with the same action stay apart.
    ids: usize,
    focus: &'static Focus,
    cx: &'a gpui::App,
}

impl<'a> Ui<'a> {
    /// A page part whose controls take their focus handles from `focus`.
    pub fn new(t: Theme, focus: &'static Focus, cx: &'a gpui::App) -> Ui<'a> {
        focus.drawn.borrow_mut().clear();
        Ui { t, items: Vec::new(), ids: 0, focus, cx }
    }

    pub fn finish(self) -> Vec<AnyElement> {
        self.items
    }

    fn push(&mut self, el: impl IntoElement) {
        self.items.push(el.into_any_element());
    }

    fn id(&mut self, hit: Hit) -> ElementId {
        self.ids += 1;
        id(hit, self.ids)
    }

    fn tab(&self, id: &ElementId) -> Tab {
        let handle =
            self.focus.handles.borrow_mut().entry(id.clone()).or_insert_with(|| self.cx.focus_handle()).clone();
        Tab { handle: handle.tab_index(0).tab_stop(true), focus: self.focus }
    }

    pub fn space(&mut self, h: f32) {
        self.push(div().h(px(h)).flex_shrink_0());
    }

    // ---------- page furniture ----------

    /// Material's small top app bar: back button, title, one action. `divider`
    /// marks content scrolled under it.
    pub fn top_bar(&mut self, title: &str, back: Option<Hit>, action: Option<(&'static str, Hit)>, divider: bool) {
        let t = self.t;
        let back = back.map(|h| self.icon_button(glyph::BACK, h, t.on_surface));
        let action = action.map(|(g, h)| self.icon_button(g, h, t.on_surface_variant));
        let bar = div()
            .h(px(TOP_BAR_H))
            .flex_shrink_0()
            .flex()
            .items_center()
            .pl(px(if back.is_some() { 8.0 } else { 20.0 }))
            .pr(px(if action.is_some() { 8.0 } else { 16.0 }))
            .gap(px(8.0))
            .border_b_1()
            .border_color(hsla(if divider { t.outline_variant } else { t.bg }))
            .children(back)
            .child(line(title.to_string(), Type::TitleLarge, t.on_surface).flex_1())
            .children(action);
        self.push(bar);
    }

    fn icon_button(&mut self, glyph: &'static str, hit: Hit, c: Color) -> Stateful<Div> {
        let t = self.t;
        let id = self.id(hit);
        let tab = self.tab(&id);
        let surface = Surface::new(&id, RING, round(20.0)).layer(c).morph();
        let el = div()
            .id(id)
            .size(px(40.0))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .rounded_full()
            .child(surface)
            .child(icon(glyph, 20.0, 24.0, c));
        control(el, hit, t.secondary, tab)
    }

    /// Primary tabs: equal widths, the selected one in the primary colour with an
    /// indicator under its label.
    pub fn tabs(&mut self, tabs: &[Opt]) {
        let t = self.t;
        let selected = Rc::new(Cell::new(None));
        let mut row =
            div().h(px(TABS_H)).flex_shrink_0().relative().flex().border_b_1().border_color(hsla(t.outline_variant));
        for tab in tabs {
            let name = tab.label.to_string();
            let words = div().with_spring("label", motion::to(motion::EFFECTS, tab.selected), move |d, on| {
                let fg = mix_color(t.on_surface_variant, t.primary, on.0);
                d.child(text(name, Type::TitleSmall, fg).whitespace_nowrap())
            });
            let label = div().relative().h_full().flex().items_center().child(words).when(tab.selected, |d| {
                let selected = Rc::clone(&selected);
                d.child(canvas(move |b, _, _| selected.set(Some(b)), |_, _, _, _| {}).absolute().inset_0())
            });
            let id = self.id(tab.hit);
            let stop = self.tab(&id);
            let mut surface = Surface::new(&id, RING, round(8.0));
            if !tab.selected {
                surface = surface.layer(t.on_surface);
            }
            let cell = div().id(id).flex_1().h_full().flex().justify_center().child(surface).child(label);
            row = row.child(control(cell, tab.hit, t.secondary, stop).rounded(px(8.0)));
        }
        self.push(row.child(Indicator { label: selected, color: t.primary }));
    }

    /// A list subheader: a short title over the next group.
    pub fn subheader(&mut self, s: &str) {
        let t = self.t;
        self.push(div().mt(px(4.0)).mb(px(8.0)).px(px(MARGIN + PAD)).child(line(
            s.to_string(),
            Type::TitleSmall,
            t.primary,
        )));
    }

    fn link(&self, l: Link, id: ElementId) -> Stateful<Div> {
        let t = self.t;
        let (ty, c) = if l.quiet { (Type::BodySmall, t.on_surface_variant) } else { (Type::LabelMedium, t.primary) };
        let room = l.labels.iter().map(|s| text(s.to_string(), Type::LabelMedium, c).h_0().invisible());
        let tab = self.tab(&id);
        let surface = Surface::new(&id, RING, round(14.0)).layer(c).morph();
        let label = l.label.to_string();
        let el = div()
            .id(id)
            .h(px(28.0))
            .px(px(10.0))
            .flex_shrink_0()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .rounded_full()
            .child(surface)
            .child(on_change("label", label.clone(), move |p| text(label, ty, c).opacity(p)))
            .children(room);
        control(el, l.hit, t.secondary, tab)
    }

    /// Small text with a text button after it, and another one at the end of the line.
    pub fn footer(&mut self, left: &str, left_error: bool, link: Option<Link>, right: Link) {
        let t = self.t;
        let left_color = if left_error { t.error } else { t.on_surface_variant };
        let left = line(left.to_string(), Type::BodySmall, left_color);
        let link = link.map(|l| {
            let id = self.id(l.hit);
            self.link(l, id)
        });
        // Not numbered: it keeps the focus when what it does adds a card to the page.
        let right_id = id(right.hit, 0);
        let right = self.link(right, right_id);
        self.push(
            div()
                .h(px(32.0))
                .mt(px(-6.0))
                .pb(px(4.0))
                .px(px(MARGIN + 8.0))
                .flex()
                .items_center()
                .gap(px(8.0))
                .child(left.flex_1())
                .children(link)
                // Its widest label, not its edge, lines up with the page.
                .child(right.mr(px(-12.0))),
        );
    }

    /// A large icon in a circle, a title and centred text.
    pub fn hero(&mut self, glyph: &'static str, title: &str, body: &str) {
        let t = self.t;
        self.push(
            div()
                .pt(px(12.0))
                .pb(px(20.0))
                .px(px(20.0))
                .flex()
                .flex_col()
                .items_center()
                .child(
                    div()
                        .size(px(72.0))
                        .rounded_full()
                        .bg(hsla(t.primary_container))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(icon(glyph, 32.0, 48.0, t.on_primary_container)),
                )
                .child(div().mt(px(12.0)).child(text(title.to_string(), Type::HeadlineSmall, t.on_surface)))
                .child(div().mt(px(4.0)).text_center().child(text(
                    body.to_string(),
                    Type::BodyMedium,
                    t.on_surface_variant,
                ))),
        );
    }

    pub fn center_button(&mut self, b: Button) {
        let el = self.button(b);
        self.push(div().flex().justify_center().mb(px(24.0)).child(el));
    }

    /// Small text under a group, about what is in it.
    pub fn note(&mut self, s: &str) {
        let t = self.t;
        let words = text(s.to_string(), Type::BodySmall, t.on_surface_variant);
        self.push(div().mt(px(-8.0)).mb(px(16.0)).px(px(MARGIN + PAD)).child(words));
    }

    /// One centred line of small text.
    pub fn caption(&mut self, s: &str) {
        let t = self.t;
        self.push(div().h(px(28.0)).flex().justify_center().child(text(
            s.to_string(),
            Type::BodySmall,
            t.on_surface_variant,
        )));
    }

    pub fn notice(&mut self, n: &Notice) {
        let t = self.t;
        let (bg, fg, kind) = match n.tone {
            Tone::Info => (t.primary_container, t.on_primary_container, Kind::Filled),
            Tone::Neutral => (t.secondary_container, t.on_secondary_container, Kind::Filled),
            Tone::Error => (t.error_container, t.on_error_container, Kind::Danger),
        };
        let button = n.button.map(|b| self.button(Button { kind, ..b }));
        let body = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .child(line(n.title.clone(), Type::TitleSmall, fg))
            .children(n.detail.clone().map(|d| text(d, Type::BodyMedium, fg)))
            .children(n.progress.map(|pct| div().mt(px(12.0)).child(progress(pct, 4.0, fg, with_alpha(fg, 0.24)))))
            .children(button.map(|b| div().mt(px(12.0)).flex().justify_end().child(b)));
        self.push(
            div()
                .mx(px(MARGIN))
                .mb(px(12.0))
                .p(px(16.0))
                .rounded(px(16.0))
                .bg(hsla(bg))
                .flex()
                .gap(px(12.0))
                .child(icon(n.icon, 20.0, 24.0, fg).mt(px(-2.0)))
                .child(body),
        );
    }

    /// Rows on rounded cards: large corners at the ends of the group, small ones
    /// between rows.
    pub fn group(&mut self, rows: &[Row]) {
        let n = rows.len();
        let mut group = div().mx(px(MARGIN)).mb(px(16.0)).flex().flex_col().gap(px(GAP));
        for (k, row) in rows.iter().enumerate() {
            let top = if k == 0 { R_OUTER } else { R_INNER };
            let bottom = if k + 1 == n { R_OUTER } else { R_INNER };
            group = group.child(self.row(row, top, bottom));
        }
        self.push(group);
    }

    // ---------- rows ----------

    fn row(&mut self, row: &Row, top: f32, bottom: f32) -> AnyElement {
        let t = self.t;
        let has_below = !matches!(row.below, Below::None);
        let one_line = row.sub.is_none() && row.progress.is_none() && !has_below;
        let fg = t.on_surface;
        let fg2 = if row.error { t.error } else { t.on_surface_variant };
        let icon_c = t.on_surface_variant;
        let id = row.hit.map(|h| self.id(h));

        let trailing: Option<AnyElement> = match &row.trailing {
            Trailing::None => None,
            Trailing::Switch(on) => Some(switch(&t, *on, id.as_ref()).into_any_element()),
            Trailing::Chevron => Some(icon(glyph::CHEVRON_RIGHT, 16.0, 20.0, icon_c).into_any_element()),
            Trailing::Launch => Some(icon(glyph::LAUNCH, 16.0, 20.0, icon_c).into_any_element()),
            Trailing::Value(s) => Some(text(s.clone(), Type::LabelLarge, icon_c).flex_shrink_0().into_any_element()),
            Trailing::Next(s) => Some(
                div()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .child(text(s.clone(), Type::LabelLarge, icon_c))
                    .child(icon(glyph::CHEVRON_RIGHT, 16.0, 20.0, icon_c))
                    .into_any_element(),
            ),
            Trailing::Button(b) => Some(self.button(*b).into_any_element()),
        };
        let words = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .child(line(row.headline.clone(), if row.title { Type::TitleMedium } else { Type::BodyLarge }, fg))
            .children(match row.progress {
                // As tall as a line of text.
                Some(p) => Some(div().my(px(8.0)).child(progress(p, 4.0, t.primary, t.secondary_container))),
                None => row.sub.clone().map(|s| text(s, Type::BodyMedium, fg2)),
            });
        let head = div()
            .flex()
            .items_center()
            .gap(px(12.0))
            .px(px(PAD - 2.0))
            .children(row.icon.map(|g| icon(g, 20.0, 24.0, icon_c).mr(px(4.0))))
            .child(words)
            .children(trailing);

        let (gap, bottom_pad) = match &row.below {
            Below::None => (0.0, 14.0),
            Below::Slider(s) if s.size == Size::Xs => (0.0, 4.0),
            Below::Slider(_) => (2.0, 6.0),
            _ => (12.0, 14.0),
        };
        let below: Option<AnyElement> = match &row.below {
            Below::None => None,
            Below::Segments(o) => Some(self.segments(o).into_any_element()),
            Below::Chips(o) => Some(self.chips(o).into_any_element()),
            Below::Swatches(s) => Some(self.swatches(s).into_any_element()),
            Below::Slider(s) => {
                let id = self.id(Hit::Slider(s.knob));
                let tab = self.tab(&id);
                Some(slider(&t, *s, id, tab).into_any_element())
            }
            Below::Buttons(b) => Some(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(8.0))
                    .children(b.iter().map(|b| self.button(*b)).collect::<Vec<_>>())
                    .into_any_element(),
            ),
        };

        let card = div().w_full().bg(hsla(t.card)).rounded_t(px(top)).rounded_b(px(bottom)).overflow_hidden();
        if one_line {
            let inner = div().h(px(56.0)).flex().items_center().child(head.w_full());
            return match row.hit.zip(id) {
                Some((h, id)) => {
                    let tab = self.tab(&id);
                    let surface = Surface::new(&id, RING, [top, top, bottom, bottom]).layer(t.on_surface);
                    let el = div().id(id).child(surface).child(inner);
                    card.child(control(el, h, t.secondary, tab).rounded_t(px(top)).rounded_b(px(bottom)))
                        .into_any_element()
                }
                None => card.child(inner.border_2().border_color(gpui::transparent_black())).into_any_element(),
            };
        }
        // With a control below, only the text part responds to the row's hit.
        let top_part = div().pt(px(10.0)).pb(px(if has_below { gap } else { bottom_pad - 2.0 })).child(head);
        let top_part = match row.hit.zip(id) {
            Some((h, id)) => {
                let radius_b = if has_below { 0.0 } else { bottom };
                let tab = self.tab(&id);
                let surface = Surface::new(&id, RING, [top, top, radius_b, radius_b]).layer(t.on_surface);
                let el = div().id(id).child(surface).child(top_part);
                control(el, h, t.secondary, tab).rounded_t(px(top)).rounded_b(px(radius_b)).into_any_element()
            }
            None => top_part.border_2().border_color(gpui::transparent_black()).into_any_element(),
        };
        card.child(top_part).children(below.map(|b| div().px(px(PAD)).pb(px(bottom_pad)).child(b))).into_any_element()
    }

    // ---------- controls ----------

    /// A segmented button. Segments grow from their labels' widths.
    fn segments(&mut self, opts: &[Opt]) -> Div {
        let t = self.t;
        // GPUI clips to rectangles, so the end segments round their own corners.
        let r = BUTTON_H / 2.0 - 1.0;
        let n = opts.len();
        let mut row = div().h(px(BUTTON_H)).flex().rounded_full().border_1().border_color(hsla(t.outline));
        for (k, o) in opts.iter().enumerate() {
            let label = o.label.to_string();
            let content = div().flex().items_center().min_w_0().with_spring(
                "content",
                motion::to(motion::FAST, o.selected),
                move |d, on| {
                    let fg = mix_color(t.on_surface, t.on_secondary_container, on.0);
                    d.child(check(on.0, fg)).child(line(label, Type::LabelLarge, fg))
                },
            );
            let id = self.id(o.hit);
            let (left, right) = (if k == 0 { r } else { 0.0 }, if k + 1 == n { r } else { 0.0 });
            let mut surface = Surface::new(&id, RING, [left, right, right, left])
                .fill(with_alpha(t.secondary_container, if o.selected { 1.0 } else { 0.0 }));
            if !o.selected {
                surface = surface.layer(t.on_surface);
            }
            let seg = div()
                .id(id.clone())
                .flex_grow(1.0)
                .min_w_0()
                .px(px(10.0))
                .flex()
                .items_center()
                .justify_center()
                .rounded_l(px(left))
                .rounded_r(px(right))
                .child(surface)
                .child(content);
            if k > 0 {
                row = row.child(div().w(px(1.0)).h_full().flex_shrink_0().bg(hsla(t.outline)));
            }
            row = row.child(if o.selected {
                seg.border_2().border_color(gpui::transparent_black())
            } else {
                control(seg, o.hit, t.secondary, self.tab(&id))
            });
        }
        row
    }

    /// Filter chips for a single choice: the selected one filled, with a check mark.
    fn chips(&mut self, opts: &[Opt]) -> Div {
        let t = self.t;
        let mut set = div().flex().flex_wrap().gap(px(8.0));
        for o in opts {
            let id = self.id(o.hit);
            let label = o.label.to_string();
            let content = div().flex().items_center().with_spring(
                "content",
                motion::to(motion::FAST, o.selected),
                move |d, on| {
                    let fg = mix_color(t.on_surface_variant, t.on_secondary_container, on.0);
                    d.pl(px(mix(16.0, 7.0, on.0))).pr(px(mix(16.0, 15.0, on.0))).child(check(on.0, fg)).child(text(
                        label,
                        Type::LabelLarge,
                        fg,
                    ))
                },
            );
            let fill = with_alpha(t.secondary_container, if o.selected { 1.0 } else { 0.0 });
            let surface = Surface::new(&id, 1.0, round(8.0)).fill(fill).outline(if o.selected {
                t.secondary_container
            } else {
                t.outline_variant
            });
            let chip = div().id(id.clone()).h(px(CHIP_H)).flex().items_center().rounded(px(8.0));
            let chip = if o.selected {
                chip.border_1().border_color(gpui::transparent_black()).child(surface).child(content)
            } else {
                let chip = chip.child(surface.layer(t.on_surface_variant)).child(content);
                outlined_control(chip, o.hit, t.secondary, self.tab(&id))
            };
            set = set.child(chip);
        }
        set
    }

    /// Round colour samples, spread over the row. The selected one has a check mark.
    fn swatches(&mut self, set: &[Swatch]) -> Div {
        let t = self.t;
        let mut row = div().flex().justify_between();
        for s in set {
            let id = self.id(s.hit);
            let mut surface = Surface::new(&id, 0.0, round(SWATCH / 2.0)).fill(s.color);
            if !s.selected {
                surface = surface.layer(t.on_primary).morph();
            }
            let mark = div().with_spring("mark", motion::to(motion::FAST, s.selected), move |d, on| {
                d.opacity(on.0.clamp(0.0, 1.0)).child(icon(glyph::CHECK, 16.0, 20.0, t.on_primary))
            });
            let sample = div().relative().size(px(SWATCH)).flex().items_center().justify_center();
            let el = div()
                .id(id.clone())
                .size(px(SWATCH_BOX))
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .rounded_full()
                .child(sample.child(surface).child(mark));
            row = row.child(if s.selected {
                el.border_2().border_color(gpui::transparent_black())
            } else {
                control(el, s.hit, t.secondary, self.tab(&id))
            });
        }
        row
    }

    /// Filled, tonal, outlined or error-coloured button.
    fn button(&mut self, b: Button) -> Stateful<Div> {
        let t = self.t;
        let (bg, fg, outline) = match b.kind {
            Kind::Filled => (Some(t.primary), t.on_primary, None),
            Kind::Tonal => (Some(t.secondary_container), t.on_secondary_container, None),
            Kind::Outlined => (None, t.primary, Some(t.outline)),
            Kind::Danger => (Some(t.error), t.on_error, None),
        };
        let (bg, fg, outline) = if b.enabled {
            (bg, fg, outline)
        } else {
            let fill = with_alpha(t.on_surface, DIM_FILL);
            (bg.map(|_| fill), with_alpha(t.on_surface, DIM), outline.map(|_| fill))
        };
        let id = self.id(b.hit);
        let border = if outline.is_some() { 1.0 } else { RING };
        let mut surface = Surface::new(&id, border, round(BUTTON_H / 2.0))
            .fill(bg.unwrap_or(with_alpha(t.card, 0.0)))
            .outline(outline.unwrap_or(with_alpha(fg, 0.0)));
        if b.enabled {
            surface = surface.layer(fg).morph();
        }
        let el = div()
            .id(id.clone())
            .h(px(BUTTON_H))
            .flex_shrink_0()
            .px(px(16.0 - border))
            .flex()
            .items_center()
            .justify_center()
            .rounded_full()
            .child(surface)
            .child(text(b.label.to_string(), Type::LabelLarge, fg).whitespace_nowrap());
        match (b.enabled, outline) {
            (true, Some(_)) => outlined_control(el, b.hit, t.secondary, self.tab(&id)),
            (true, None) => control(el, b.hit, t.secondary, self.tab(&id)),
            (false, _) => el.border(px(border)).border_color(gpui::transparent_black()),
        }
    }
}

/// The check mark of a selected option and the room after it, which open up with `on`.
fn check(on: f32, c: Color) -> Div {
    let on = on.clamp(0.0, 1.0);
    div().flex_shrink_0().w(px(26.0 * on)).overflow_hidden().opacity(on).child(icon(glyph::CHECK, 16.0, 18.0, c))
}

/// An on/off switch, 52 × 32: outlined with a small handle when off, filled with a
/// large handle and a check mark when on. The handle slides over, and grows while its
/// row (`id`) is pressed.
fn switch(t: &Theme, on: bool, id: Option<&ElementId>) -> impl IntoElement {
    let t = *t;
    let pressed = id.is_some_and(motion::is_pressed);
    div().flex_shrink_0().with_spring("switch", motion::to(motion::FAST, on), move |d, on| {
        let on = on.0;
        d.child(div().with_spring("pressed", motion::to(motion::FAST, pressed), move |d, pressed| {
            let size = mix(mix(16.0, 24.0, on.clamp(0.0, 1.0)), 28.0, pressed.0.clamp(0.0, 1.0));
            // Inside the 2 dp border.
            let middle = mix(16.0, 36.0, on) - 2.0;
            d.relative()
                .w(px(52.0))
                .h(px(32.0))
                .rounded_full()
                .bg(hsla(mix_color(t.surface_highest, t.primary, on)))
                .border_2()
                .border_color(hsla(mix_color(t.outline, t.primary, on)))
                .child(
                    div()
                        .absolute()
                        .left(px(middle - size / 2.0))
                        .top(px(14.0 - size / 2.0))
                        .size(px(size))
                        .rounded_full()
                        .bg(hsla(mix_color(t.outline, t.on_primary, on)))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            icon(glyph::CHECK, 12.0, 16.0, t.on_primary_container)
                                .opacity((on * 2.0 - 1.0).clamp(0.0, 1.0)),
                        ),
                )
        }))
    })
}

/// Material 3's linear progress indicator: the done part, a gap, the rest and a
/// stop dot. `h`: how thick it is.
pub fn progress(pct: u8, h: f32, active: Color, track: Color) -> impl IntoElement {
    div().h(px(h)).w_full().flex().items_center().with_spring(
        "progress",
        motion::to(motion::EFFECTS, pct.min(100) as f32 / 100.0),
        move |d, f| {
            d.when(f > 0.0, |d| d.child(div().h_full().flex_basis(gpui::relative(f)).rounded_full().bg(hsla(active))))
                .when(f < 1.0, |d| {
                    d.child(
                        div()
                            .h_full()
                            .flex_1()
                            .when(f > 0.0, |d| d.ml(px(4.0)))
                            .rounded_full()
                            .bg(hsla(track))
                            .flex()
                            .items_center()
                            .justify_end()
                            .pr(px((h - 4.0) / 2.0))
                            .child(div().size(px(4.0)).rounded_full().bg(hsla(active))),
                    )
                })
        },
    )
}

/// Material 3's slider: a thick track split by a narrow handle, a stop dot at
/// the end, and optionally an icon inside the track. Drag it, click it, roll the
/// wheel over it, or focus it and use the arrow keys.
fn slider(t: &Theme, s: Slider, id: ElementId, tab: Tab) -> Stateful<Div> {
    let t = *t;
    // While it is dragged, the handle is where the pointer is; synced ones move along.
    let drag = flyout::dragging().filter(|d| s.follows(d));
    let frac = s.value.map(|v| drag.map_or(value_pos(v, s.range), |d| d.at));
    let dragging = drag.is_some_and(|d| d.knob == s.knob);
    let focus = tab.handle.clone();
    let el = div().id(id).relative().w(px(SLIDER_W)).h(px(s.size.handle())).flex_shrink_0();
    let el = match frac {
        None => {
            el.child(slider_track(&s, 0.0, SLIDER_W).rounded(px(s.size.radius())).bg(hsla(slider_colors(&t, &s).1)))
        }
        Some(f) => {
            // It glides to a click or a new value, but never lags behind the pointer.
            let follow =
                if drag.is_some_and(|d| d.moved) { SpringPlayback::Completed } else { SpringPlayback::Running };
            let glide = motion::to(motion::EFFECTS, f).playback(follow);
            el.child(div().size_full().relative().with_spring("value", glide, move |d, f| {
                d.children(slider_parts(&t, &s, f.clamp(0.0, 1.0), dragging, tab))
            }))
        }
    };
    if !s.enabled {
        return el;
    }
    let knob = s.knob;
    el.on_mouse_down(MouseButton::Left, move |ev, window, cx| {
        cx.stop_propagation();
        window.prevent_default();
        // The arrow keys go on from here.
        window.focus(&focus, cx);
        flyout::start_drag(knob, ev.position.x.as_f32(), frac);
    })
    .on_scroll(move |ev, _, cx| {
        if flyout::wheel(knob, lines(ev.delta)) {
            cx.stop_propagation();
        }
    })
    .on_key_down(move |ev, _, cx| {
        if flyout::slider_key(knob, ev.keystroke.key.as_str()) {
            cx.stop_propagation();
        }
    })
}

/// The part of a slider's track from `x0` to `x1`.
fn slider_track(s: &Slider, x0: f32, x1: f32) -> Div {
    let (h, th) = (s.size.handle(), s.size.track());
    div().absolute().top(px((h - th) / 2.0)).left(px(x0)).w(px((x1 - x0).max(0.0))).h(px(th))
}

/// The part of a hue slider's track from `x0` to `x1`, each place in the colour it
/// stands for. `left` and `right`: the radii of its ends.
fn hue_track(t: &Theme, s: &Slider, x0: f32, x1: f32, left: f32, right: f32) -> Div {
    // GPUI's gradients go from one colour to one other, so it is a row of them.
    let n = ((x1 - x0) / 12.0).ceil().max(1.0) as usize;
    let x = |k: usize| (x1 - x0) * k as f32 / n as f32;
    let color = |k: usize| {
        let hue = slider_value((x0 + x(k) - HANDLE_W / 2.0) / (SLIDER_W - HANDLE_W), s.range);
        hsla(tint(hue as u16, t.dark))
    };
    slider_track(s, x0, x1).children((0..n).map(|k| {
        // Each goes a little under the next, so that no gap shows between them.
        let under = if k + 1 < n { 1.0 } else { 0.0 };
        let (from, to) = (linear_color_stop(color(k), 0.0), linear_color_stop(color(k + 1), 1.0));
        div()
            .absolute()
            .top_0()
            .h_full()
            .left(px(x(k)))
            .w(px(x(k + 1) - x(k) + under))
            .bg(linear_gradient(90.0, from, to))
            .when(k == 0, |d| d.rounded_l(px(left)))
            .when(k + 1 == n, |d| d.rounded_r(px(right)))
    }))
}

/// Of the active and the inactive part.
fn slider_colors(t: &Theme, s: &Slider) -> (Color, Color) {
    if s.enabled {
        (t.primary, t.secondary_container)
    } else {
        (with_alpha(t.on_surface, DIM), with_alpha(t.on_surface, DIM_FILL))
    }
}

/// What a slider is made of, with its handle at `f` (0 to 1).
fn slider_parts(t: &Theme, s: &Slider, f: f32, dragging: bool, tab: Tab) -> Vec<AnyElement> {
    const INNER: f32 = 2.0;
    const SPACE: f32 = 6.0;
    const RING_W: f32 = 14.0;
    let (w, h) = (SLIDER_W, s.size.handle());
    let (th, ro) = (s.size.track(), s.size.radius());
    let (active, inactive) = slider_colors(t, s);
    let mut parts = Vec::new();
    let hx = HANDLE_W / 2.0 + f * (w - HANDLE_W);
    let a_end = hx - HANDLE_W / 2.0 - SPACE;
    let i_start = hx + HANDLE_W / 2.0 + SPACE;
    if s.knob == Knob::Hue {
        if a_end > 0.0 {
            parts.push(hue_track(t, s, 0.0, a_end, ro, INNER).into_any_element());
        }
        if i_start < w {
            parts.push(hue_track(t, s, i_start, w, INNER, ro).into_any_element());
        }
    } else if a_end > 0.0 {
        let track = slider_track(s, 0.0, a_end).rounded_l(px(ro)).rounded_r(px(INNER.min(a_end / 2.0)));
        parts.push(track.bg(hsla(active)).into_any_element());
    }
    if s.knob != Knob::Hue && i_start < w {
        let track = slider_track(s, i_start, w).rounded_l(px(INNER)).rounded_r(px(ro));
        parts.push(track.bg(hsla(inactive)).into_any_element());
        if w - i_start > th * 1.5 {
            let dot = div().absolute().left(px(w - th / 2.0 - 2.0)).top(px(h / 2.0 - 2.0)).size(px(4.0));
            parts.push(dot.rounded_full().bg(hsla(active)).into_any_element());
        }
    }
    // The handle takes the keyboard focus, so the ring goes around it. Its keys
    // reach the slider's handler.
    let mut knob = div()
        .id("handle")
        .absolute()
        .left(px(hx - RING_W / 2.0))
        .top(px(-3.0))
        .w(px(RING_W))
        .h(px(h + 6.0))
        .flex()
        .justify_center()
        .items_center()
        .rounded(px(RING_W / 2.0))
        .border_2()
        .border_color(gpui::transparent_black())
        .child(div().h(px(h)).bg(hsla(active)).with_spring("grip", motion::to(motion::FAST, dragging), |d, held| {
            let w = mix(HANDLE_W, 2.0, held.0);
            d.w(px(w)).rounded(px(w / 2.0))
        }));
    if s.enabled {
        let ring = t.secondary;
        knob = tab.apply(knob).focus_visible(move |st| st.border_color(hsla(ring)));
    }
    parts.push(knob.into_any_element());
    if let Some(g) = s.icon {
        let room = 24.0 + 16.0;
        let (on_active, on_inactive) = if s.enabled {
            (t.on_primary, t.on_secondary_container)
        } else {
            (with_alpha(t.card, 0.9), with_alpha(t.on_surface, DIM))
        };
        let at = |x: f32, c: Color| icon(g, 20.0, 24.0, c).absolute().left(px(x)).top(px(h / 2.0 - 12.0));
        if a_end >= room {
            parts.push(at(8.0, on_active).into_any_element());
        } else if w - i_start >= room + th {
            parts.push(at(i_start + 8.0, on_inactive).into_any_element());
        }
    }
    parts
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_slider_s_ends_are_its_range() {
        for range in [(0, 50), (0, 100), (-15, 15)] {
            assert_eq!(slider_value(slider_pos(SLIDER_X), range), range.0);
            assert_eq!(slider_value(slider_pos(SLIDER_X + SLIDER_W), range), range.1);
            for v in range.0..=range.1 {
                assert_eq!(slider_value(value_pos(v, range), range), v);
            }
        }
        // A range with one value.
        assert_eq!(slider_value(value_pos(3, (3, 3)), (3, 3)), 3);
    }
}
