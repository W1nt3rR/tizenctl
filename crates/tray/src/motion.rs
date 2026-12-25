//! Material 3 motion for the panel and the hotkey indicator: springs, the hover and
//! press layers with their ripple, buttons that change shape while pressed, colours
//! that fade, and what a new page or word comes in with.
//!
//! All of it stops with "Animation effects" off in Windows ([`follow_windows`]).
//! Nothing that follows the pointer, such as a dragged slider, is ever eased.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::prelude::*;
use gpui::{
    point, px, quad, AnyElement, BorderStyle, Bounds, Corners, DispatchPhase, Edges, ElementId, GlobalElementId,
    Hitbox, HitboxBehavior, InspectorElementId, LayoutId, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    PathBuilder, Pixels, Point, Position, SharedString, SpringAnimation, SpringConfig, SpringState, Style, Window,
};
use windows::Win32::UI::WindowsAndMessaging::{SystemParametersInfoW, SPI_GETCLIENTAREAANIMATION};

use crate::theme::Color;
use crate::ui::{hsla, with_alpha};

/// The springs of Material 3's standard motion scheme: the "spatial" ones for what
/// moves or changes size (damping ratio 0.9), the "effects" one for colour and opacity
/// (1.0, so it never overshoots).
pub const FAST: SpringConfig = SpringConfig::new(1400.0, 67.35, 1.0);
pub const SPATIAL: SpringConfig = SpringConfig::new(700.0, 47.62, 1.0);
pub const EFFECTS: SpringConfig = SpringConfig::new(1600.0, 80.0, 1.0);

/// Opacities of the hover layer and the ripple.
const HOVER: f32 = 0.08;
const RIPPLE: f32 = 0.10;
/// A ripple spreads this long, and stays for a moment after a quick click.
const SPREAD: Duration = Duration::from_millis(450);
const RIPPLE_IN: Duration = Duration::from_millis(105);
const RIPPLE_OUT: Duration = Duration::from_millis(375);
const RIPPLE_MIN: Duration = Duration::from_millis(225);
/// A button's corners while it is pressed.
const PRESSED_R: f32 = 8.0;

/// Does what Windows' "Animation effects" setting says.
pub fn follow_windows(cx: &mut gpui::App) {
    let mut on = windows::core::BOOL(1);
    let r = unsafe {
        SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            Some((&mut on as *mut windows::core::BOOL).cast()),
            Default::default(),
        )
    };
    cx.set_reduce_motion(r.is_ok() && !on.as_bool());
}

/// A spring to `target`, for GPUI's `with_spring`. It starts there when first drawn.
pub fn to<T: gpui::SpringTarget>(spring: SpringConfig, target: T) -> SpringAnimation<T> {
    SpringAnimation::new(spring).to(target)
}

pub fn mix(a: f32, b: f32, f: f32) -> f32 {
    a + (b - a) * f
}

pub fn mix_color(a: Color, b: Color, f: f32) -> Color {
    let f = f.clamp(0.0, 1.0);
    Color { r: mix(a.r, b.r, f), g: mix(a.g, b.g, f), b: mix(a.b, b.b, f), a: mix(a.a, b.a, f) }
}

// ---------- values that move ----------

/// The time and settings of the frame being drawn, and whether anything still moves.
struct Frame {
    now: Instant,
    still: bool,
    busy: bool,
}

impl Frame {
    fn new(cx: &gpui::App) -> Frame {
        Frame { now: Instant::now(), still: cx.reduce_motion(), busy: false }
    }

    fn done(self, window: &Window) {
        if self.busy {
            window.request_animation_frame();
        }
    }
}

/// A number on a spring.
#[derive(Clone, Copy)]
struct Moving {
    spring: SpringState,
    target: f32,
    at: Instant,
}

impl Moving {
    fn at_rest(value: f32, now: Instant) -> Moving {
        Moving { spring: SpringState { position: value, velocity: 0.0 }, target: value, at: now }
    }

    /// Where it is in this frame, on its way to `target`. `near`: close enough to stop.
    fn toward(&mut self, target: f32, spring: SpringConfig, near: f32, f: &mut Frame) -> f32 {
        // Until now it was on its way to the old target.
        self.spring = spring.step(self.spring, self.target, f.now.duration_since(self.at).as_secs_f32());
        (self.target, self.at) = (target, f.now);
        if f.still || spring.is_settled(self.spring, target, near) {
            self.spring = SpringState { position: target, velocity: 0.0 };
        } else {
            f.busy = true;
        }
        self.spring.position
    }
}

/// A colour that fades to the next one.
struct Fading {
    from: Color,
    to: Color,
    phase: Moving,
}

impl Fading {
    fn new(c: Color, now: Instant) -> Fading {
        Fading { from: c, to: c, phase: Moving::at_rest(1.0, now) }
    }

    fn toward(&mut self, c: Color, f: &mut Frame) -> Color {
        if c != self.to {
            self.from = mix_color(self.from, self.to, self.phase.spring.position);
            self.to = c;
            self.phase = Moving::at_rest(0.0, f.now);
        }
        let phase = self.phase.toward(1.0, EFFECTS, 0.005, f);
        mix_color(self.from, self.to, phase)
    }
}

// ---------- surfaces ----------

thread_local! {
    /// The control the mouse button went down on, until it is let go.
    static PRESSED: RefCell<Option<ElementId>> = const { RefCell::new(None) };
}

pub fn is_pressed(id: &ElementId) -> bool {
    PRESSED.with_borrow(|p| p.as_ref() == Some(id))
}

/// What is behind a control's content: its fill and outline, and when it can be
/// clicked, the hover layer and the ripple. The first child of the control; it covers
/// all of it, its border included.
pub struct Surface {
    id: ElementId,
    border: f32,
    radii: [f32; 4],
    morph: bool,
    fill: Color,
    outline: Color,
    layer: Option<Color>,
}

impl Surface {
    /// For the control `id`, which has a border this wide (for its focus ring).
    /// `radii`: from the top left corner clockwise.
    pub fn new(id: &ElementId, border: f32, radii: [f32; 4]) -> Surface {
        let clear = Color { r: 0.0, g: 0.0, b: 0.0, a: 0.0 };
        Surface { id: id.clone(), border, radii, morph: false, fill: clear, outline: clear, layer: None }
    }
    pub fn fill(self, fill: Color) -> Surface {
        Surface { fill, ..self }
    }
    /// A 1 dp outline.
    pub fn outline(self, outline: Color) -> Surface {
        Surface { outline, ..self }
    }
    /// It can be clicked. `c`: the colour of what is on it.
    pub fn layer(self, c: Color) -> Surface {
        Surface { layer: Some(c), ..self }
    }
    /// Its corners get squarer while it is pressed, as a button's do.
    pub fn morph(self) -> Surface {
        Surface { morph: true, ..self }
    }
}

struct Ripple {
    /// Where it starts, from the surface's top left corner.
    from: Point<Pixels>,
    start: Instant,
    released: Option<Instant>,
}

impl Ripple {
    /// Its opacity (none once it is over), and how far it has spread, 0 to 1.
    fn at(&self, now: Instant) -> Option<(f32, f32)> {
        let part = |since: Instant, of: Duration| now.saturating_duration_since(since).as_secs_f32() / of.as_secs_f32();
        let fade = self.released.map_or(0.0, |r| part(r.max(self.start + RIPPLE_MIN), RIPPLE_OUT));
        let spread = part(self.start, SPREAD).min(1.0);
        // Material's standard easing, nearly: fast, then slowing down.
        (fade < 1.0).then(|| (part(self.start, RIPPLE_IN).min(1.0) * (1.0 - fade), 1.0 - (1.0 - spread).powi(3)))
    }
}

struct Touch {
    fill: Fading,
    outline: Fading,
    hover: Moving,
    press: Moving,
    ripple: Option<Ripple>,
}

/// An element that fills its parent, or goes `past` it on every side.
fn cover(past: f32, window: &mut Window, cx: &mut gpui::App) -> LayoutId {
    let style = Style { position: Position::Absolute, inset: Edges::all(px(-past).into()), ..Default::default() };
    window.request_layout(style, [], cx)
}

impl Element for Surface {
    type RequestLayoutState = ();
    type PrepaintState = Hitbox;

    fn id(&self) -> Option<ElementId> {
        Some(self.id.clone())
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut gpui::App,
    ) -> (LayoutId, ()) {
        (cover(self.border, window, cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        _: &mut gpui::App,
    ) -> Hitbox {
        window.insert_hitbox(bounds, HitboxBehavior::Normal)
    }

    fn paint(
        &mut self,
        id: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        hitbox: &mut Hitbox,
        window: &mut Window,
        cx: &mut gpui::App,
    ) {
        let mut f = Frame::new(cx);
        let hovered = self.layer.is_some() && hitbox.is_hovered(window);
        let touch = window.with_element_state(id.expect("it has one"), |touch: Option<Rc<RefCell<Touch>>>, _| {
            let touch = touch.unwrap_or_else(|| {
                Rc::new(RefCell::new(Touch {
                    fill: Fading::new(self.fill, f.now),
                    outline: Fading::new(self.outline, f.now),
                    hover: Moving::at_rest(0.0, f.now),
                    press: Moving::at_rest(0.0, f.now),
                    ripple: None,
                }))
            });
            (Rc::clone(&touch), touch)
        });
        {
            let touch = &mut *touch.borrow_mut();
            let fill = touch.fill.toward(self.fill, &mut f);
            let outline = touch.outline.toward(self.outline, &mut f);
            let hover = touch.hover.toward(if hovered { HOVER } else { 0.0 }, EFFECTS, 0.001, &mut f);
            let pressed = self.morph && is_pressed(&self.id);
            let press = touch.press.toward(if pressed { 1.0 } else { 0.0 }, FAST, 0.005, &mut f);

            let (w, h) = (bounds.size.width.as_f32(), bounds.size.height.as_f32());
            let radii = self.radii.map(|r| mix(r, PRESSED_R.min(r), press).clamp(0.0, w.min(h) / 2.0));
            let corners = Corners {
                top_left: px(radii[0]),
                top_right: px(radii[1]),
                bottom_right: px(radii[2]),
                bottom_left: px(radii[3]),
            };
            let edge = px(if outline.a > 0.0 { 1.0 } else { 0.0 });
            if fill.a > 0.0 || outline.a > 0.0 {
                window.paint_quad(quad(bounds, corners, hsla(fill), edge, hsla(outline), BorderStyle::Solid));
            }
            if let Some(c) = self.layer {
                if hover > 0.0 {
                    let layer = hsla(with_alpha(c, hover));
                    window.paint_quad(quad(bounds, corners, layer, px(0.0), hsla(c), BorderStyle::Solid));
                }
                match touch.ripple.as_ref().map(|r| (r.from, r.at(f.now))) {
                    Some((from, Some((alpha, spread)))) if !f.still => {
                        f.busy = true;
                        let from = (from.x.as_f32(), from.y.as_f32());
                        let far = from.0.max(w - from.0).hypot(from.1.max(h - from.1));
                        let shape = clipped_circle(from, mix(0.2 * h, far, spread), (w, h), radii);
                        let shape: Vec<_> = shape.iter().map(|p| bounds.origin + point(px(p.0), px(p.1))).collect();
                        let mut path = PathBuilder::fill();
                        path.add_polygon(&shape, true);
                        if let Ok(path) = path.build() {
                            window.paint_path(path, hsla(with_alpha(c, RIPPLE * alpha)));
                        }
                    }
                    _ => touch.ripple = None,
                }
            }
        }
        f.done(window);
        if self.layer.is_none() {
            return;
        }

        let view = window.current_view();
        let hitbox = hitbox.clone();
        window.on_mouse_event({
            let (hitbox, touch) = (hitbox.clone(), Rc::clone(&touch));
            move |ev: &MouseMoveEvent, phase, window, cx| {
                if phase != DispatchPhase::Capture {
                    return;
                }
                // Let go outside the window, or its control is gone.
                let lost = ev.pressed_button.is_none() && PRESSED.take().is_some();
                if lost {
                    touch.borrow_mut().ripple = None;
                }
                if lost || hitbox.is_hovered(window) != hovered {
                    cx.notify(view);
                }
            }
        });
        window.on_mouse_event({
            let (id, touch) = (self.id.clone(), Rc::clone(&touch));
            move |ev: &MouseDownEvent, phase, window, cx| {
                if phase == DispatchPhase::Bubble && ev.button == MouseButton::Left && hitbox.is_hovered(window) {
                    PRESSED.set(Some(id.clone()));
                    let from = ev.position - bounds.origin;
                    touch.borrow_mut().ripple = Some(Ripple { from, start: Instant::now(), released: None });
                    cx.notify(view);
                }
            }
        });
        let id = self.id.clone();
        // Before the click it makes, which may go to another page.
        window.on_mouse_event(move |ev: &MouseUpEvent, phase, _, cx| {
            if phase == DispatchPhase::Capture && ev.button == MouseButton::Left && is_pressed(&id) {
                PRESSED.take();
                if let Some(r) = &mut touch.borrow_mut().ripple {
                    r.released = Some(Instant::now());
                }
                cx.notify(view);
            }
        });
    }
}

/// A circle around `c`, cut off at the edge of a rounded rectangle from (0, 0) to
/// `size`: GPUI only clips to plain ones. `c` is inside it.
fn clipped_circle(c: (f32, f32), r: f32, (w, h): (f32, f32), radii: [f32; 4]) -> Vec<(f32, f32)> {
    const ROUND: usize = 72;
    const CORNER: usize = 8;
    use std::f32::consts::{FRAC_PI_2, PI, TAU};
    // The middle of each corner's arc, and where the arc starts.
    let arcs = [
        (radii[0], (radii[0], radii[0]), PI),
        (radii[1], (w - radii[1], radii[1]), -FRAC_PI_2),
        (radii[2], (w - radii[2], h - radii[2]), 0.0),
        (radii[3], (radii[3], h - radii[3]), FRAC_PI_2),
    ];
    // Directions all around, and to points on the corners, which would be cut off
    // otherwise.
    let mut angles: Vec<f32> = (0..ROUND).map(|k| k as f32 * TAU / ROUND as f32 - PI).collect();
    for (rc, m, start) in arcs {
        angles.extend((0..=CORNER).map(|k| {
            let (sin, cos) = (start + k as f32 * FRAC_PI_2 / CORNER as f32).sin_cos();
            (m.1 + rc * sin - c.1).atan2(m.0 + rc * cos - c.0)
        }));
    }
    angles.sort_by(f32::total_cmp);
    angles
        .into_iter()
        .map(|a| {
            let (dy, dx) = a.sin_cos();
            // To the edge of the plain rectangle...
            let to = |d: f32, at: f32, end: f32| match d {
                d if d > 1e-6 => (end - at) / d,
                d if d < -1e-6 => -at / d,
                _ => f32::MAX,
            };
            let mut far = to(dx, c.0, w).min(to(dy, c.1, h));
            // ...or of the corner it ends in.
            let (x, y) = (c.0 + far * dx, c.1 + far * dy);
            let corner = arcs.iter().find(|(rc, m, start)| {
                let (left, top) = (*start == PI || *start == FRAC_PI_2, *start == PI || *start == -FRAC_PI_2);
                *rc > 0.0 && (if left { x < m.0 } else { x > m.0 }) && (if top { y < m.1 } else { y > m.1 })
            });
            if let Some((rc, m, _)) = corner {
                let (mx, my) = (c.0 - m.0, c.1 - m.1);
                let b = mx * dx + my * dy;
                let d = b * b - (mx * mx + my * my - rc * rc);
                far = far.min(if d > 0.0 { d.sqrt() - b } else { 0.0 });
            }
            let far = far.min(r).max(0.0);
            (c.0 + far * dx, c.1 + far * dy)
        })
        .collect()
}

// ---------- the tabs' indicator ----------

/// The line under the selected tab. It slides to the next one, stretching on the way.
/// Fills the row of tabs, as its last child.
pub struct Indicator {
    /// Where the selected tab's label is, set as the row is laid out.
    pub label: Rc<Cell<Option<Bounds<Pixels>>>>,
    pub color: Color,
}

impl Element for Indicator {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        Some("indicator".into())
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut gpui::App,
    ) -> (LayoutId, ()) {
        (cover(0.0, window, cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        _: &mut Window,
        _: &mut gpui::App,
    ) {
    }

    fn paint(
        &mut self,
        id: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        window: &mut Window,
        cx: &mut gpui::App,
    ) {
        let Some(label) = self.label.get() else { return };
        let (left, right) = (label.left().as_f32(), label.right().as_f32());
        let mut f = Frame::new(cx);
        let (l, r) = window.with_element_state(id.expect("it has one"), |ends: Option<(Moving, Moving)>, _| {
            let mut ends = ends.unwrap_or((Moving::at_rest(left, f.now), Moving::at_rest(right, f.now)));
            // The end in front hurries ahead.
            let (sl, sr) = if left < ends.0.target { (FAST, SPATIAL) } else { (SPATIAL, FAST) };
            ((ends.0.toward(left, sl, 0.1, &mut f), ends.1.toward(right, sr, 0.1, &mut f)), ends)
        });
        f.done(window);
        let line = Bounds::from_corners(point(px(l), bounds.bottom() - px(3.0)), point(px(r.max(l)), bounds.bottom()));
        let round = Corners { top_left: px(3.0), top_right: px(3.0), ..Default::default() };
        window.paint_quad(quad(line, round, hsla(self.color), px(0.0), hsla(self.color), BorderStyle::Solid));
    }
}

// ---------- something new in an old place ----------

/// Draws what `draw` makes of how far along the change to `key` is: 0 when it has just
/// changed, 1 at rest. It is at rest when it is first drawn, so that opening the panel
/// doesn't make everything move.
pub fn on_change<E: IntoElement>(
    id: impl Into<ElementId>,
    key: impl Into<SharedString>,
    draw: impl FnOnce(f32) -> E + 'static,
) -> OnChange {
    OnChange { id: id.into(), key: key.into(), draw: Some(Box::new(|p| draw(p).into_any_element())) }
}

pub struct OnChange {
    id: ElementId,
    key: SharedString,
    draw: Option<Box<dyn FnOnce(f32) -> AnyElement>>,
}

impl Element for OnChange {
    type RequestLayoutState = AnyElement;
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        Some(self.id.clone())
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        id: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut gpui::App,
    ) -> (LayoutId, AnyElement) {
        let mut f = Frame::new(cx);
        let phase = window.with_element_state(id.expect("it has one"), |state: Option<(SharedString, Moving)>, _| {
            let mut phase = match state {
                Some((key, phase)) if key == self.key => phase,
                Some(_) => Moving { target: 1.0, ..Moving::at_rest(0.0, f.now) },
                None => Moving::at_rest(1.0, f.now),
            };
            (phase.toward(1.0, FAST, 0.002, &mut f), (self.key.clone(), phase))
        });
        f.done(window);
        let mut el = self.draw.take().expect("laid out once")(phase);
        (el.request_layout(window, cx), el)
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        el: &mut AnyElement,
        window: &mut Window,
        cx: &mut gpui::App,
    ) {
        el.prepaint(window, cx);
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        el: &mut AnyElement,
        _: &mut (),
        window: &mut Window,
        cx: &mut gpui::App,
    ) {
        el.paint(window, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(start: Instant, ms: u64) -> Frame {
        Frame { now: start + Duration::from_millis(ms), still: false, busy: false }
    }

    #[test]
    fn springs_arrive_and_stop() {
        let start = Instant::now();
        for spring in [FAST, SPATIAL, EFFECTS] {
            let mut m = Moving::at_rest(0.0, start);
            // Long at rest: the time before the target changed doesn't count.
            assert_eq!(m.toward(1.0, spring, 0.005, &mut frame(start, 5000)), 0.0);
            let mut last = 0.0;
            let mut arrived = None;
            for ms in (5008..5600).step_by(8) {
                let mut f = frame(start, ms);
                last = m.toward(1.0, spring, 0.005, &mut f);
                assert!((0.0..1.02).contains(&last), "no more than a hint of overshoot: {last}");
                if !f.busy {
                    arrived.get_or_insert(ms - 5000);
                }
            }
            assert_eq!(last, 1.0);
            assert!(arrived.unwrap() < 350, "it is quick: {arrived:?} ms");
        }
    }

    #[test]
    fn without_animations_everything_is_there_at_once() {
        let start = Instant::now();
        let mut f = Frame { still: true, ..frame(start, 8) };
        assert_eq!(Moving::at_rest(0.0, start).toward(1.0, FAST, 0.005, &mut f), 1.0);
        let (a, b) = (Color { r: 0.0, g: 0.0, b: 0.0, a: 1.0 }, Color { r: 1.0, g: 0.5, b: 0.0, a: 1.0 });
        assert_eq!(Fading::new(a, start).toward(b, &mut f), b);
        assert!(!f.busy);
    }

    #[test]
    fn a_colour_that_changes_again_goes_on_from_where_it_is() {
        let start = Instant::now();
        let grey = |v| Color { r: v, g: v, b: v, a: 1.0 };
        let mut c = Fading::new(grey(0.0), start);
        c.toward(grey(1.0), &mut frame(start, 0));
        let half = c.toward(grey(1.0), &mut frame(start, 40)).r;
        assert!(half > 0.2 && half < 0.8);
        assert!((c.toward(grey(0.0), &mut frame(start, 40)).r - half).abs() < 0.01);
    }

    #[test]
    fn a_ripple_stays_in_its_control() {
        let (w, h) = (300.0, 56.0);
        let radii = [20.0, 20.0, 4.0, 4.0];
        for c in [(150.0, 28.0), (10.0, 30.0), (290.0, 50.0)] {
            let all = clipped_circle(c, 1000.0, (w, h), radii);
            for &(x, y) in &all {
                assert!((-0.01..=w + 0.01).contains(&x) && (-0.01..=h + 0.01).contains(&y), "({x}, {y})");
                // Not in the part of the top left corner that is rounded off.
                assert!(x >= 20.0 || y >= 20.0 || (x - 20.0).hypot(y - 20.0) < 20.1, "({x}, {y})");
            }
            // It fills the control: the area is the rectangle's without the corners.
            let next = all.iter().cycle().skip(1);
            let area = all.iter().zip(next).map(|(a, b)| a.0 * b.1 - b.0 * a.1).sum::<f32>().abs() / 2.0;
            let want = w * h - (1.0 - std::f32::consts::FRAC_PI_4) * (2.0 * 400.0 + 2.0 * 16.0);
            assert!((area - want).abs() < want * 0.005, "{area} of {want}");
            // A small one is a circle.
            assert!(clipped_circle(c, 5.0, (w, h), radii).iter().all(|p| (p.0 - c.0).hypot(p.1 - c.1) < 5.01));
        }
    }

    #[test]
    fn a_quick_click_still_shows_its_ripple() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let r = Ripple { from: point(px(0.0), px(0.0)), start, released: Some(at(30)) };
        assert!(r.at(at(200)).unwrap().0 > 0.99);
        assert!(r.at(at(400)).unwrap().0 < 0.7);
        assert!(r.at(at(700)).is_none());
        let held = Ripple { released: None, ..r };
        assert!(held.at(at(5000)) == Some((1.0, 1.0)));
    }
}
