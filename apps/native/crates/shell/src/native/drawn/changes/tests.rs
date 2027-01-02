//! What a press, a hold and the keys make the panel say, and that what is
//! closed says nothing more.
use super::*;
use ::core::prelude::v1::test;
use gpui::{TestAppContext, VisualTestContext};
use pm_design::{Accessibility, Scheme};

struct Stage(Entity<Panel>);
impl Render for Stage {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(self.0.clone())
    }
}
struct Seen<'a> {
    panel: Entity<Panel>,
    told: Rc<Told>,
    heard: async_channel::Receiver<Command>,
    cx: &'a mut VisualTestContext,
}
impl Seen<'_> {
    fn show(&mut self, spec: Spec) {
        let anew = !self.told.open.replace(true);
        self.told.asked.replace(spec);
        let tokens = self.panel.read_with(self.cx, |panel, _| panel.tokens.clone());
        self.panel.update_in(self.cx, |panel, window, cx| panel.show(anew, tokens, window, cx));
        self.cx.run_until_parked();
    }
    /// What was said since, each with what it is about.
    fn said(&mut self) -> Vec<(String, Value)> {
        self.cx.run_until_parked();
        std::iter::from_fn(|| self.heard.try_recv().ok()).map(|one| (one.args[0].as_str().unwrap().to_owned(), one.args[1].clone())).collect()
    }
    /// Where the button at the foot stands, or the other one.
    fn foot(&mut self, other: bool) -> Point<Pixels> {
        self.panel.read_with(self.cx, |panel, _| {
            let (place, laid) = (panel.place.get(), panel.laid(|one| one.target[0]));
            let across = if other { 0.25 } else { 0.75 };
            place.origin + point(place.size.width * across, px(laid.foot + BUTTON / 2.))
        })
    }
    fn press(&mut self, at: Point<Pixels>) {
        self.cx.simulate_mouse_move(at, None, Modifiers::none());
        self.cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
    }
    fn release(&mut self, at: Point<Pixels>) {
        self.cx.simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
    }
    /// This long later, as its frames count it.
    fn later(&mut self, seconds: f32) {
        self.panel.update(self.cx, |panel, _| {
            panel.holds(seconds);
        });
    }
    fn key(&mut self, key: &str) -> bool {
        let event = KeyDownEvent { keystroke: Keystroke::parse(key).unwrap(), is_held: false, prefer_character_input: false };
        self.panel.update_in(self.cx, |panel, window, cx| panel.key(&event, window, cx))
    }
}
fn seen(cx: &mut TestAppContext) -> Seen<'_> {
    let (sender, heard) = async_channel::unbounded();
    let told = Rc::<Told>::default();
    let own = told.clone();
    let (stage, cx) = cx.add_window_view(|window, cx| {
        let accessibility = Accessibility { reduce_motion: true, ..Default::default() };
        let tokens = Tokens::new(Scheme::Light, accessibility);
        Stage(cx.new(|cx| Panel::new(sender, own, WeakEntity::new_invalid(), tokens, window, cx)))
    });
    let panel = stage.read_with(cx, |stage, _| stage.0.clone());
    Seen { panel, told, heard, cx }
}
fn change(name: &str) -> Row {
    Row { icon: "film".into(), name: name.into(), detail: "Moved".into() }
}
fn push() -> Spec {
    Spec {
        title: "Ana and you".into(),
        ratio: 16. / 9.,
        groups: vec![Group { rows: vec![change("Logo"), change("Title")], ..Default::default() }],
        button: Some("Push".into()),
        ..Default::default()
    }
}
fn said(action: &str, with: impl Into<Value>) -> (String, Value) {
    (action.into(), with.into())
}

#[gpui::test]
fn a_press_pushes_and_enter_does_too(cx: &mut TestAppContext) {
    let mut panel = seen(cx);
    panel.show(push());
    let at = panel.foot(false);
    panel.press(at);
    assert_eq!(panel.said(), [], "not before it is let go");
    panel.release(at);
    assert_eq!(panel.said(), [said("go", 0)]);
    assert!(panel.key("enter"));
    assert_eq!(panel.said(), [said("go", 0)]);
}

/// A branch goes into Main only once its button was held until it was full.
/// Enter can't be held like that, so the person is asked.
#[gpui::test]
fn what_is_held_is_done_when_it_is_full(cx: &mut TestAppContext) {
    let mut panel = seen(cx);
    panel.show(Spec { held: Waits::Button, ..push() });
    let at = panel.foot(false);
    panel.press(at);
    panel.later(0.);
    panel.later(FILLS * 0.6);
    assert!(panel.panel.read_with(panel.cx, |panel, _| panel.held.is_some()));
    panel.release(at);
    panel.later(FILLS);
    assert_eq!(panel.said(), [], "let go too early");
    panel.press(at);
    panel.later(FILLS * 1.01);
    assert_eq!(panel.said(), [said("go", 0)]);
    panel.release(at);
    assert_eq!(panel.said(), [], "once");
    assert!(panel.key("enter"));
    assert_eq!(panel.said(), [said("merge", 0)]);
}

#[gpui::test]
fn a_button_that_waits_says_what_for(cx: &mut TestAppContext) {
    let mut panel = seen(cx);
    panel.show(Spec { waits: Waits::Button, ..push() });
    let at = panel.foot(false);
    panel.press(at);
    panel.release(at);
    assert_eq!(panel.said(), [said("undecided", 0)]);
}

#[gpui::test]
fn closed_it_says_so_once_and_then_nothing(cx: &mut TestAppContext) {
    let mut panel = seen(cx);
    panel.show(push());
    assert!(panel.key("escape"));
    assert_eq!(panel.said(), [said("closed", 0)]);
    assert!(!panel.key("escape") && !panel.key("enter"), "the keys are the editor's again");
    panel.panel.update(panel.cx, |panel, _| panel.does(false, true));
    assert_eq!(panel.said(), []);
    // A press elsewhere closes it as well.
    panel.show(push());
    let away = panel.panel.read_with(panel.cx, |panel, _| panel.place.get().bottom_right() + point(px(20.), px(20.)));
    panel.press(away);
    panel.release(away);
    assert_eq!(panel.said(), [said("closed", 0)]);
}

#[gpui::test]
fn the_arrows_go_from_change_to_change_and_through_the_list(cx: &mut TestAppContext) {
    let mut panel = seen(cx);
    panel.show(push());
    panel.key("down");
    panel.key("down");
    panel.key("down");
    assert_eq!(panel.said(), [said("look", 0), said("look", 1)], "no further than the last");
    let entry = |name: &str| Entry { name: name.into(), ..Default::default() };
    let list = Spec { kind: Kind::Branches, entries: vec![entry("Main"), entry("Blue")], more: Some("New Branch".into()), ..Default::default() };
    panel.told.close(&panel.panel.read_with(panel.cx, |panel, _| panel.sender.clone()));
    panel.said();
    panel.show(list.clone());
    panel.key("down");
    panel.key("down");
    panel.key("enter");
    assert_eq!(panel.said(), [said("pick", 1)]);
    panel.show(Spec { title: "Blue".into(), at: 1, ..list });
    panel.key("escape");
    assert_eq!(panel.said(), [said("list", 0)], "back to the list first");
}

/// A film with three changes of which the last two stand close together, as
/// the Mac's test for it has them (`play_changes`).
#[gpui::test]
fn what_plays_a_picture_is_pressed_pulled_and_told(cx: &mut TestAppContext) {
    use crate::native::version_rows::{Film, Mark};
    let mut panel = seen(cx);
    let mark = |n: usize, at: f64| Mark { at, runs: [at, at + 1.], name: format!("Title {n}"), fill: 0 };
    let film = Film { length: 10., at: 2., marks: vec![mark(0, 2.), mark(1, 8.), mark(2, 8.1)], lit: Some(0), ..Film::default() };
    let sides = ["Main", "Red Titles"].map(|caption| Side { caption: caption.into(), ..Side::default() }).to_vec();
    let spec = Spec { kind: Kind::Branches, title: "Red Titles".into(), sides, film: Some(film.clone()), ..push() };
    panel.show(spec.clone());
    let place = |panel: &mut Seen| panel.panel.read_with(panel.cx, |panel, _| panel.bar.as_ref().unwrap().place());
    let on = |panel: &mut Seen, at: f32| {
        let track = place(panel);
        track.origin + point(px(2. + at / 10. * (f32::from(track.size.width) - 4.)), track.size.height / 2.)
    };
    assert!(panel.key("space"));
    panel.key("space");
    assert_eq!(panel.said(), [said("play", json!({ "at": 2., "after": true })), said("pause", 0)]);
    let near = |said: &[(String, Value)], n: usize, to: f64| said[n].0 == "scrub" && (said[n].1["at"].as_f64().unwrap() - to).abs() < 0.01;
    let (from, to) = (on(&mut panel, 5.), on(&mut panel, 6.));
    panel.press(from);
    panel.cx.simulate_mouse_move(to, MouseButton::Left, Modifiers::none());
    panel.release(to);
    let all = panel.said();
    assert!(all.len() == 3 && near(&all, 0, 5.) && near(&all, 1, 6.) && all[2] == said("let-go", 0), "{all:?}");
    // Both that are there, one after the other.
    let at = on(&mut panel, 8.05);
    for lit in [1, 2] {
        panel.press(at);
        panel.release(at);
        assert_eq!(panel.said(), [said("mark", lit)]);
        panel.show(Spec { film: Some(Film { at: 8., lit: Some(lit), ..film.clone() }), ..spec.clone() });
    }
    assert_eq!(panel.panel.read_with(panel.cx, |panel, _| panel.bar.as_ref().unwrap().says()), "0:08 of 0:10");
    panel.panel.update(panel.cx, |panel, cx| panel.turn(false, cx));
    assert_eq!(panel.said(), [said("turn", false)]);
    // A mark that is pressed is left once the hand goes on with it.
    panel.press(at);
    panel.cx.simulate_mouse_move(at + point(px(2.), px(0.)), MouseButton::Left, Modifiers::none());
    assert_eq!(panel.said().len(), 1);
    panel.cx.simulate_mouse_move(from, MouseButton::Left, Modifiers::none());
    // What plays meanwhile doesn't take it from the hand.
    panel.panel.update(panel.cx, |panel, cx| panel.film_moves(1., true, cx));
    assert_eq!(panel.panel.read_with(panel.cx, |panel, _| panel.bar.as_ref().unwrap().says()), "0:05 of 0:10");
    panel.release(from);
    let all = panel.said();
    assert!(near(&all, 0, 5.) && all[1] == said("let-go", 0), "{all:?}");
    panel.panel.update(panel.cx, |panel, cx| panel.film_moves(1., true, cx));
    assert_eq!(panel.panel.read_with(panel.cx, |panel, _| panel.bar.as_ref().unwrap().says()), "0:01 of 0:10");
}

/// Two sides that paint nothing, and say how large they were asked for.
struct Blank {
    pixels: Cell<[u32; 2]>,
    runs: Cell<bool>,
}
impl film::FilmSides for Blank {
    fn frame(&self, pixels: [u32; 2], _: &mut Window) {
        self.pixels.set(pixels);
    }
    fn paint(&self, _: usize, _: Bounds<Pixels>, _: &mut Window) {}
    fn runs(&self) -> bool {
        self.runs.get()
    }
}
/// The film is seen in place of the pictures, and nothing holds it any more
/// once the panel is closed.
#[gpui::test]
fn a_film_goes_with_the_panel(cx: &mut TestAppContext) {
    use crate::native::version_rows::Film;
    let mut panel = seen(cx);
    let film = |live| Spec { film: Some(Film { length: 10., live, ..Film::default() }), sides: vec![Side::default(), Side::default()], ..push() };
    panel.show(film(false));
    let sides = Rc::new(Blank { pixels: Cell::default(), runs: Cell::new(true) });
    let told = panel.told.clone();
    told.screens.borrow_mut().comes(sides.clone(), 16. / 9.);
    panel.show(film(false));
    assert_eq!(sides.pixels.get()[0], (WIDE - 2. * INSET) as u32 * 2);
    told.screens.borrow_mut().shows(1);
    panel.show(film(true));
    assert!(Rc::strong_count(&sides) > 1);
    assert!(panel.panel.read_with(panel.cx, |panel, _| panel.turns()), "whether its pictures are drawn or not");
    assert!(panel.key("escape"));
    panel.cx.run_until_parked();
    panel.panel.update(panel.cx, |_, cx| cx.notify());
    panel.cx.run_until_parked();
    assert_eq!(Rc::strong_count(&sides), 1, "its pictures are free");
}
