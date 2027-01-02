//! What a press, a pull, the wheel and the keys make a control say.
use super::*;
use ::core::prelude::v1::test;
use gpui::{TestAppContext, VisualTestContext};
use pm_design::{Accessibility, Scheme};

struct Stage {
    control: Entity<NativeControl>,
    said: Vec<Value>,
    _heard: Subscription,
}
impl Render for Stage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let control = div().absolute().left(px(20.)).top(px(20.)).w(px(200.)).child(self.control.clone());
        div().size_full().child(control).child(crate::native::menu_overlay(window, cx))
    }
}

fn stage(
    cx: &mut TestAppContext,
    kind: Kind,
    value: Value,
    options: Value,
    also: fn(&mut NativeControl),
) -> (Entity<Stage>, &mut VisualTestContext) {
    let (stage, cx) = cx.add_window_view(|window, cx| {
        let t = Tokens::new(Scheme::Light, Accessibility::default());
        let spec = ControlSpec {
            kind,
            label: "One",
            identifier: "one",
            value: &value,
            options: options.as_array().cloned().unwrap_or_default(),
            disabled: false,
            default: false,
            destructive: false,
            inline: false,
            quiet: false,
            pull: false,
            tint: None,
            symbol: None,
            glass: false,
            well: false,
        };
        let control = cx.new(|cx| {
            let mut control = NativeControl::new(spec, &t, window, cx);
            also(&mut control);
            control
        });
        let heard = cx.subscribe(&control, |stage: &mut Stage, _, value: &Value, _| stage.said.push(value.clone()));
        Stage { control, said: vec![], _heard: heard }
    });
    cx.run_until_parked();
    (stage, cx)
}
fn said(stage: &Entity<Stage>, cx: &mut VisualTestContext) -> Vec<Value> {
    cx.run_until_parked();
    stage.update(cx, |stage, _| std::mem::take(&mut stage.said))
}
/// A point this far along the control, in its middle.
fn along(stage: &Entity<Stage>, share: f32, cx: &mut VisualTestContext) -> Point<Pixels> {
    let place = stage.read_with(cx, |stage, cx| stage.control.read(cx).place.get());
    assert!(place.size.width > px(0.), "it was drawn");
    point(place.left() + place.size.width * share, place.center().y)
}
const AWAY: Point<Pixels> = Point { x: px(400.), y: px(300.) };
fn down(at: Point<Pixels>, cx: &mut VisualTestContext) {
    cx.simulate_mouse_move(at, None, Modifiers::none());
    cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
}
fn drag(at: Point<Pixels>, cx: &mut VisualTestContext) {
    cx.simulate_mouse_move(at, MouseButton::Left, Modifiers::none());
}
fn up(at: Point<Pixels>, cx: &mut VisualTestContext) {
    cx.simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
}
fn held(stage: &Entity<Stage>, cx: &mut VisualTestContext) -> Option<Option<usize>> {
    stage.read_with(cx, |stage, cx| stage.control.read(cx).hold)
}

#[gpui::test]
fn a_press_counts_where_it_ends(cx: &mut TestAppContext) {
    let (stage, cx) = stage(cx, Kind::Push, Value::Null, json!([]), |_| {});
    let at = along(&stage, 0.5, cx);
    down(at, cx);
    assert_eq!(held(&stage, cx), Some(Some(0)), "it looks pressed");
    drag(AWAY, cx);
    assert_eq!(held(&stage, cx), Some(None), "and no longer once the pointer is off it");
    up(AWAY, cx);
    assert_eq!((said(&stage, cx), held(&stage, cx)), (vec![], None));
    down(at, cx);
    drag(AWAY, cx);
    drag(at, cx);
    assert_eq!(held(&stage, cx), Some(Some(0)), "it takes hold again");
    up(at, cx);
    assert_eq!(said(&stage, cx), [Value::Null]);
    // A press that began elsewhere is none of its.
    down(AWAY, cx);
    drag(at, cx);
    up(at, cx);
    assert_eq!(said(&stage, cx), [] as [Value; 0]);
}

#[gpui::test]
fn checks_turn_and_a_mixed_one_turns_on(cx: &mut TestAppContext) {
    let (stage, cx) = stage(cx, Kind::Checkbox, json!("mixed"), json!([]), |_| {});
    let at = along(&stage, 0.5, cx);
    cx.simulate_click(at, Modifiers::none());
    cx.simulate_click(at, Modifiers::none());
    assert_eq!(said(&stage, cx), [json!(true), json!(false)]);
}

#[gpui::test]
fn a_segment_is_chosen_by_the_pointer_and_the_arrows_pass_one_that_is_off(cx: &mut TestAppContext) {
    let rows = json!([{"label": "Left"}, {"label": "Middle", "disabled": true}, {"label": "Right"}]);
    let (stage, cx) = stage(cx, Kind::Segmented, json!(0), rows, |_| {});
    let [middle, right] = [0.5, 0.9].map(|share| along(&stage, share, cx));
    cx.simulate_click(middle, Modifiers::none());
    assert_eq!(said(&stage, cx), [] as [Value; 0]);
    cx.simulate_click(right, Modifiers::none());
    assert_eq!(said(&stage, cx), [json!(2)]);
    stage.read_with(cx, |stage, cx| stage.control.read(cx).focus());
    cx.run_until_parked();
    cx.simulate_keystrokes("left");
    assert_eq!(said(&stage, cx), [json!(0)]);
}

#[gpui::test]
fn a_click_leaves_the_keyboard_and_space_presses_what_has_it(cx: &mut TestAppContext) {
    let (stage, cx) = stage(cx, Kind::Switch, json!(false), json!([]), |_| {});
    let at = along(&stage, 0.5, cx);
    cx.simulate_click(at, Modifiers::none());
    assert_eq!(said(&stage, cx), [json!(true)]);
    cx.simulate_keystrokes("space");
    assert_eq!(said(&stage, cx), [] as [Value; 0], "a click gives it no keyboard");
    stage.read_with(cx, |stage, cx| stage.control.read(cx).focus());
    cx.run_until_parked();
    cx.simulate_keystrokes("space enter");
    assert_eq!(said(&stage, cx), [json!(false)], "Return is the window's");
}

#[gpui::test]
fn a_slider_keeps_to_the_pointer_and_says_where_it_was_let_go(cx: &mut TestAppContext) {
    let (stage, cx) = stage(cx, Kind::Slider, json!(0.5), json!([]), |c| c.stretch());
    let number = |value: &Value| (value.as_f64().unwrap() * 100.).round();
    let (middle, off, end) = (along(&stage, 0.5, cx), along(&stage, 0.52, cx), along(&stage, 1., cx));
    // Taken by its knob, it doesn't jump to the pointer.
    down(off, cx);
    up(off, cx);
    assert_eq!(said(&stage, cx).iter().map(number).collect::<Vec<_>>(), [50.]);
    down(middle, cx);
    drag(end + point(px(300.), px(200.)), cx);
    assert_eq!(said(&stage, cx), [] as [Value; 0], "only the end counts");
    up(end + point(px(300.), px(200.)), cx);
    assert_eq!(said(&stage, cx), [json!(1.)]);
    // A press on the track brings the knob there.
    down(middle, cx);
    up(middle, cx);
    assert_eq!(said(&stage, cx).iter().map(number).collect::<Vec<_>>(), [50.]);
}

#[gpui::test]
fn a_live_slider_says_each_step_and_a_right_click_takes_it_back(cx: &mut TestAppContext) {
    let steps = json!([{"min": 0, "max": 10, "step": 5}]);
    let (stage, cx) = stage(cx, Kind::Slider, json!(0), steps, |c| {
        c.stretch();
        c.live_slider();
    });
    let (start, end) = (along(&stage, 0.03, cx), along(&stage, 1., cx));
    down(start, cx);
    drag(end, cx);
    up(end, cx);
    let all = said(&stage, cx);
    assert_eq!(all.last(), Some(&json!({"drag": 10.0, "end": true})), "{all:?}");
    assert!(all.contains(&json!({"drag": 10.0})), "{all:?}");
    down(end - point(px(4.), px(0.)), cx);
    drag(start, cx);
    cx.simulate_mouse_down(start, MouseButton::Right, Modifiers::none());
    up(start, cx);
    assert_eq!(said(&stage, cx).last(), Some(&json!({"drag": null, "end": true})));
    assert_eq!(stage.read_with(cx, |stage, cx| stage.control.read(cx).number()), 10.);
}

#[gpui::test]
fn the_wheel_turns_a_slider_that_was_pressed_and_no_other(cx: &mut TestAppContext) {
    let steps = json!([{"min": 0, "max": 10, "step": 1}]);
    let (stage, cx) = stage(cx, Kind::Slider, json!(5), steps, |c| c.stretch());
    let at = along(&stage, 0.5, cx);
    let notch = |cx: &mut VisualTestContext| {
        cx.simulate_event(ScrollWheelEvent {
            position: at,
            delta: ScrollDelta::Lines(point(0., 3.)),
            ..Default::default()
        });
    };
    cx.simulate_mouse_move(at, None, Modifiers::none());
    notch(cx);
    assert_eq!(said(&stage, cx), [] as [Value; 0], "its panel scrolls");
    down(at, cx);
    up(at, cx);
    said(&stage, cx);
    notch(cx);
    assert_eq!(said(&stage, cx), [json!(6.)]);
    cx.simulate_mouse_move(AWAY, None, Modifiers::none());
    notch(cx);
    assert_eq!(said(&stage, cx), [] as [Value; 0], "until the pointer leaves it");
    stage.read_with(cx, |stage, cx| stage.control.read(cx).focus());
    cx.run_until_parked();
    cx.simulate_keystrokes("right end home");
    assert_eq!(said(&stage, cx), [json!(7.), json!(10.), json!(0.)]);
}

#[gpui::test]
fn one_that_is_off_answers_nothing(cx: &mut TestAppContext) {
    for kind in [Kind::Push, Kind::Checkbox, Kind::Switch, Kind::Slider, Kind::Well, Kind::Popup] {
        let (stage, cx) = stage(cx, kind, json!(false), json!([]), |c| c.disabled = true);
        let at = along(&stage, 0.5, cx);
        cx.simulate_click(at, Modifiers::none());
        stage.read_with(cx, |stage, cx| stage.control.read(cx).focus());
        cx.run_until_parked();
        cx.simulate_keystrokes("space right");
        assert_eq!(said(&stage, cx), [] as [Value; 0]);
    }
}

#[gpui::test]
fn an_open_list_takes_its_new_rows_and_keeps_the_highlighted_one(cx: &mut TestAppContext) {
    let checking = json!([
        {"v": "a", "label": "A"},
        {"v": "b", "label": "B", "disabled": true, "detail": "Checking…"},
        {"v": "c", "label": "C"},
    ]);
    let (stage, cx) = stage(cx, Kind::Popup, json!("a"), checking, |c| c.stretch());
    let now = |rows: Value, cx: &mut VisualTestContext| {
        stage.update(cx, |stage, cx| {
            stage.control.update(cx, |c, cx| c.update(&json!("a"), rows.as_array().unwrap(), false, cx))
        });
        cx.run_until_parked();
    };
    let at = along(&stage, 0.5, cx);
    // The one that was off can be chosen without opening the list again.
    cx.simulate_click(at, Modifiers::none());
    cx.run_until_parked();
    cx.simulate_keystrokes("down");
    let ready = json!([{"v": "a", "label": "A"}, {"v": "b", "label": "B"}, {"v": "c", "label": "C"}]);
    now(ready.clone(), cx);
    cx.simulate_keystrokes("up enter");
    assert_eq!(said(&stage, cx), [json!("b")]);
    // Rows that come before the highlighted one move it along.
    now(ready, cx);
    cx.simulate_click(at, Modifiers::none());
    cx.run_until_parked();
    cx.simulate_keystrokes("down");
    now(json!([{"v": "z", "label": "Z"}, {"v": "a", "label": "A"}, {"v": "b", "label": "B"}]), cx);
    cx.simulate_keystrokes("enter");
    assert_eq!(said(&stage, cx), [json!("b")]);
}

#[gpui::test]
fn a_colour_is_pulled_and_escape_still_closes_its_picker(cx: &mut TestAppContext) {
    let (stage, cx) = stage(cx, Kind::Well, json!("#ff0000"), json!([]), |_| {});
    let at = along(&stage, 0.5, cx);
    let open = |cx: &mut VisualTestContext| {
        cx.run_until_parked();
        stage.read_with(cx, |stage, cx| stage.control.read(cx).picker.is_some())
    };
    cx.simulate_click(at, Modifiers::none());
    assert!(open(cx));
    // The plane stands under the well: its left end has no colour in it.
    let plane = at + point(px(0.), px(60.));
    down(plane, cx);
    drag(point(px(0.), px(0.)), cx);
    up(point(px(0.), px(0.)), cx);
    assert_eq!(said(&stage, cx).last(), Some(&json!("#ffffff")));
    assert!(open(cx), "a pull that ends elsewhere leaves it open");
    cx.simulate_keystrokes("escape");
    assert!(!open(cx));
}

#[gpui::test]
fn a_large_button_has_room_for_its_title(cx: &mut TestAppContext) {
    let (stage, cx) = stage(cx, Kind::Push, Value::Null, json!([]), |_| {});
    stage.update(cx, |stage, cx| {
        stage.control.update(cx, |c, _| {
            let regular = c.width();
            assert!(c.large(0.) > regular, "its words are larger");
            assert_eq!(c.large(300.), 300.);
        })
    });
}
