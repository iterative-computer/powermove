//! The colour well: a swatch that opens a small picker, a plane of the
//! colour's strength and brightness over a bar of hues, and its hex number.
use super::*;

pub(super) const WIDTH: f32 = 44.;
const PLANE: (f32, f32) = (200., 128.);
const BAR: f32 = 12.;
const HANDLE: f32 = 14.;

pub(super) struct Picker {
    /// Hue in turns, then strength and brightness: a grey keeps its hue.
    hsv: [f32; 3],
    hex: Entity<TextField>,
    /// The keyboard, once a press took it from the number: for Escape and Tab.
    focus: FocusHandle,
    pub(super) hand: Option<Part>,
    plane: Rc<Cell<Bounds<Pixels>>>,
    bar: Rc<Cell<Bounds<Pixels>>>,
    _typed: Subscription,
}
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Part {
    Plane,
    Bar,
}

fn hex(text: &str) -> Option<u32> {
    let text = text.trim().trim_start_matches('#');
    let short = text.len() == 3;
    if !short && text.len() != 6 || !text.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let n = u32::from_str_radix(text, 16).ok()?;
    let twice = |n: u32| n << 4 | n;
    Some(if short { twice(n >> 8) << 16 | twice(n >> 4 & 15) << 8 | twice(n & 15) } else { n })
}
fn to_hsv(rgb: u32) -> [f32; 3] {
    let [r, g, b] = [16, 8, 0].map(|s| (rgb >> s & 255) as f32 / 255.);
    let (max, min) = (r.max(g).max(b), r.min(g).min(b));
    let d = max - min;
    let h = if d == 0. {
        0.
    } else if max == r {
        ((g - b) / d).rem_euclid(6.)
    } else if max == g {
        (b - r) / d + 2.
    } else {
        (r - g) / d + 4.
    };
    [h / 6., if max > 0. { d / max } else { 0. }, max]
}
fn from_hsv([h, s, v]: [f32; 3]) -> u32 {
    let part = |n: f32| {
        let k = (n + h * 6.).rem_euclid(6.);
        let c = v - v * s * k.min(4. - k).clamp(0., 1.);
        (c * 255.).round() as u32
    };
    part(5.) << 16 | part(3.) << 8 | part(1.)
}

/// A press on one part of the picker takes it in hand.
fn grab(
    part: Part,
) -> impl Fn(&mut NativeControl, &MouseDownEvent, &mut Window, &mut Context<NativeControl>) {
    move |c, event, window, cx| {
        window.prevent_default();
        cx.stop_propagation();
        if let Some(picker) = &mut c.picker {
            picker.hand = Some(part);
            picker.focus.focus(window, cx);
        }
        c.pick(event.position, cx);
    }
}

impl NativeControl {
    fn colour(&self) -> u32 {
        self.value.as_str().and_then(hex).unwrap_or(0)
    }
    pub(super) fn draw_colour(&self, kit: &Kit, window: &Window) -> Stateful<Div> {
        let (t, k) = (&kit.t, kit::key(&self.id));
        let radius = t.metrics.inner_radius;
        let pad = 3.;
        let d = div()
            .id(self.id.clone())
            .role(Role::ColorWell)
            .aria_label(self.name.borrow().clone())
            .aria_value(format!("#{:06x}", self.colour()))
            .aria_expanded(self.picker.is_some())
            .w_full()
            .h(px(t.metrics.field.min(self.height)))
            .flex()
            .items_center()
            .p(px(pad))
            .gap(px(pad))
            .value_well(t, radius);
        kit.wash(d, k, radius)
            .child(
                div()
                    .flex_1()
                    .h_full()
                    .rounded(px(t.radius.nested(radius, pad)))
                    .bg(rgb(self.colour()))
                    .shadow(vec![kit::shadow(kit::ink(t.colors.text, 0.16), 0., 0., 0.5, true)]),
            )
            .child(quiet_symbol("chevron.down", 8., t.colors.secondary, window))
    }
    pub(super) fn open_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.picker.is_some() {
            return self.close_picker(window, cx);
        }
        let text = format!("#{:06x}", self.colour());
        let tokens = self.tokens.borrow().clone();
        let field = cx.new(|cx| {
            let mut field = TextField::new(TextKind::Form, "Hex colour", &text, tokens, window, cx);
            field.begin_editing_selecting_all(cx);
            field
        });
        let typed = cx.subscribe(&field, |c, _, event, cx| {
            if let (TextEvent::Changed(text), Some(picker)) = (event, &mut c.picker)
                && let Some(rgb) = hex(text)
            {
                picker.hsv = to_hsv(rgb);
                c.say(rgb, cx);
            }
        });
        self.picker = Some(Picker {
            hsv: to_hsv(self.colour()),
            hex: field,
            focus: cx.focus_handle(),
            hand: None,
            plane: Rc::default(),
            bar: Rc::default(),
            _typed: typed,
        });
        cx.notify();
    }
    fn close_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.picker.take().is_some() {
            self.focus.focus(window, cx);
            cx.notify();
        }
    }
    fn say(&mut self, rgb: u32, cx: &mut Context<Self>) {
        let value = json!(format!("#{rgb:06x}"));
        if self.value != value {
            self.value = value.clone();
            cx.emit(value);
        }
        cx.notify();
    }
    fn pick(&mut self, at: Point<Pixels>, cx: &mut Context<Self>) {
        let Some(picker) = &mut self.picker else { return };
        let share = |b: Bounds<Pixels>| {
            let at = at - b.origin;
            let part = |a: Pixels, all: Pixels| (f32::from(a) / f32::from(all).max(1.)).clamp(0., 1.);
            (part(at.x, b.size.width), part(at.y, b.size.height))
        };
        match picker.hand {
            Some(Part::Plane) => {
                let (x, y) = share(picker.plane.get());
                (picker.hsv[1], picker.hsv[2]) = (x, 1. - y);
            }
            Some(Part::Bar) => picker.hsv[0] = share(picker.bar.get()).0,
            None => return,
        }
        let rgb = from_hsv(picker.hsv);
        let field = picker.hex.clone();
        field.update(cx, |field, cx| field.replace_text(&format!("#{rgb:06x}"), cx));
        self.say(rgb, cx);
    }
    pub(super) fn draw_picker(
        &self,
        kit: &Kit,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let picker = self.picker.as_ref()?;
        let t = &kit.t;
        let (outer, pad) = (t.radius.lg, t.space.lg);
        let inner = px(t.radius.nested(outer, pad));
        let [h, s, v] = picker.hsv;
        let handle = |x: f32, y: f32, fill: u32| {
            div()
                .absolute()
                .left(px(x - HANDLE / 2.))
                .top(px(y - HANDLE / 2.))
                .size(px(HANDLE))
                .rounded_full()
                .bg(rgb(fill))
                .border(px(2.))
                .border_color(rgb(0xffffff))
                .shadow(vec![kit::shadow(kit::ink(0, 0.35), 0., 2., 0.5, false)])
        };
        let over = |angle: f32, from: Rgba, to: Rgba| {
            div()
                .absolute()
                .inset_0()
                .rounded(inner)
                .bg(linear_gradient(angle, linear_color_stop(from, 0.), linear_color_stop(to, 1.)))
        };
        let placed = |cell: &Rc<Cell<Bounds<Pixels>>>| {
            let cell = cell.clone();
            canvas(move |b, _, _| cell.set(b), |_, _, _, _| ()).absolute().inset_0()
        };
        let plane = div()
            .id("colour-plane")
            .relative()
            .w(px(PLANE.0))
            .h(px(PLANE.1))
            .child(div().absolute().inset_0().rounded(inner).bg(rgb(from_hsv([h, 1., 1.]))))
            .child(over(90., rgb(0xffffff), rgba(0xffffff00)))
            .child(over(180., rgba(0x00000000), rgb(0)))
            .child(placed(&picker.plane))
            .child(handle(s * PLANE.0, (1. - v) * PLANE.1, from_hsv(picker.hsv)))
            .on_mouse_down(MouseButton::Left, cx.listener(grab(Part::Plane)));
        // Six runs from one pure hue to the next, round at the ends.
        let runs = (0..6).map(|i| {
            let hue = |i: i32| rgb(from_hsv([i as f32 / 6., 1., 1.]));
            div()
                .flex_1()
                .h_full()
                .when(i == 0, |d| d.rounded_l(px(BAR / 2.)))
                .when(i == 5, |d| d.rounded_r(px(BAR / 2.)))
                .bg(linear_gradient(90., linear_color_stop(hue(i), 0.), linear_color_stop(hue(i + 1), 1.)))
        });
        let bar = div()
            .id("colour-hue")
            .relative()
            .w(px(PLANE.0))
            .h(px(BAR))
            .flex()
            .children(runs)
            .child(placed(&picker.bar))
            .child(handle(h * PLANE.0, BAR / 2., from_hsv([h, 1., 1.])))
            .on_mouse_down(MouseButton::Left, cx.listener(grab(Part::Bar)));
        let (moves, trigger) = (cx.weak_entity(), self.place.clone());
        let hand = canvas(
            |_, _, _| (),
            move |_, _, window, _| {
                window.on_mouse_event({
                    let moves = moves.clone();
                    move |event: &MouseMoveEvent, phase, _, cx| {
                        if phase.capture() {
                            let _ = moves.update(cx, |c, cx| {
                                let held = event.pressed_button == Some(MouseButton::Left);
                                if held {
                                    c.pick(event.position, cx);
                                } else if let Some(picker) = &mut c.picker && picker.hand.take().is_some() {
                                    cx.notify();
                                }
                            });
                        }
                    }
                });
                window.on_mouse_event(move |_: &MouseUpEvent, phase, _, cx| {
                    if phase.capture() {
                        let _ = moves.update(cx, |c, cx| {
                            if let Some(picker) = &mut c.picker && picker.hand.take().is_some() {
                                cx.notify();
                            }
                        });
                    }
                });
            },
        )
        .absolute()
        .size_0();
        let card = div()
            .id("colour-picker")
            .track_focus(&picker.focus)
            .occlude()
            .flex()
            .flex_col()
            .gap(px(t.space.lg))
            .p(px(pad))
            .rounded(px(outer))
            .bg(rgb(t.colors.floating))
            .elevated(t, pm_design::Elevation::Menu)
            .child(plane)
            .child(bar)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(t.space.md))
                    .child(
                        div()
                            .size(px(t.metrics.field))
                            .flex_none()
                            .rounded(px(t.metrics.inner_radius))
                            .bg(rgb(self.colour()))
                            .shadow(vec![kit::shadow(kit::ink(t.colors.text, 0.16), 0., 0., 0.5, true)]),
                    )
                    .child(div().flex_1().min_w(px(0.)).child(picker.hex.clone())),
            )
            .child(hand)
            .capture_key_down(cx.listener(|c, event: &KeyDownEvent, window, cx| {
                if matches!(event.keystroke.key.as_str(), "escape" | "enter") {
                    window.prevent_default();
                    cx.stop_propagation();
                    c.close_picker(window, cx);
                }
            }))
            // A press on the card is its own, not the well's under it.
            .on_mouse_down(MouseButton::Left, {
                let focus = picker.focus.clone();
                move |_, window, cx| {
                    window.prevent_default();
                    cx.stop_propagation();
                    focus.focus(window, cx);
                }
            })
            .on_mouse_down_out(cx.listener(move |c, event: &MouseDownEvent, window, cx| {
                // A press on the well itself closes it there.
                if !trigger.get().contains(&event.position) {
                    c.close_picker(window, cx);
                }
            }));
        Some(
            div()
                .absolute()
                .left_0()
                .top(px(self.height + t.space.sm))
                .child(
                    deferred(anchored().snap_to_window_with_margin(px(t.space.md)).child(card))
                        .priority(900usize),
                )
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[::core::prelude::v1::test]
    fn a_colour_comes_back_from_the_plane_as_it_went() {
        for rgb in [0x000000, 0xffffff, 0x808080, 0xff0000, 0x12ab9f, 0xf86a19, 0x3300ff, 0xfedcba] {
            assert_eq!(from_hsv(to_hsv(rgb)), rgb, "{rgb:06x}");
        }
        assert_eq!((hex("#f80"), hex("12AB9F"), hex("12AB9")), (Some(0xff8800), Some(0x12ab9f), None));
    }
}
