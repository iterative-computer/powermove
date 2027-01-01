//! What a press on a switch's side says: in the viewer's header, and on a
//! note with a before and an after.
use super::*;
use crate::note_switch::NoteSwitch;
use crate::note_says::Turned;
use ::core::prelude::v1::test;
use gpui::TestAppContext;
use pm_design::{Accessibility, Scheme};

struct Stage<V>(Entity<V>);
impl<V: Render> Render for Stage<V> {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(self.0.clone())
    }
}
fn tokens() -> Tokens {
    Tokens::new(Scheme::Light, Accessibility { reduce_motion: true, ..Default::default() })
}

#[gpui::test]
fn the_switch_turns_to_the_link_and_back(cx: &mut TestAppContext) {
    let (stage, cx) = cx.add_window_view(|window, cx| {
        Stage(cx.new(|cx| {
            let mut switch = NoteSwitch::new(window, cx);
            switch.show(false, "", vec![], false, 200., &tokens());
            switch
        }))
    });
    let switch = stage.read_with(cx, |stage, _| stage.0.clone());
    let mut said = cx.events(&switch);
    cx.run_until_parked();
    let high = tokens().metrics.control / 2.;
    let own = switch.read_with(cx, |switch, _| switch.wide() - switch.name_wide());
    for (across, theirs) in [(0.75, true), (0.1, false)] {
        cx.simulate_click(point(px(own * across), px(high)), Modifiers::none());
        cx.run_until_parked();
        assert_eq!(said.try_recv().ok(), Some(Turned::Theirs(theirs)));
        switch.update(cx, |switch, cx| {
            switch.show(theirs, "", vec![], false, 200., &tokens());
            cx.notify();
        });
        cx.run_until_parked();
    }
}

#[gpui::test]
fn a_note_turns_to_before_and_after(cx: &mut TestAppContext) {
    let card = |after| Card { title: "Ana".into(), foot: Foot { says: "Made it blue".into(), after: Some(after), ..Foot::default() }, ..Card::default() };
    let (stage, cx) = cx.add_window_view(|window, cx| {
        Stage(cx.new(|cx| {
            let mut note = NoteCard::new(window, cx);
            note.show(card(true), (WIDE, 600.), &tokens());
            note.open(true);
            note
        }))
    });
    let note = stage.read_with(cx, |stage, _| stage.0.clone());
    let mut said = cx.events(&note);
    cx.run_until_parked();
    let toggle = note.read_with(cx, |note, _| note.toggle.clone().unwrap());
    for (across, after) in [(0.2, false), (0.8, true)] {
        let place = toggle.read_with(cx, |toggle, _| toggle.place());
        cx.simulate_click(place.origin + point(place.size.width * across, place.size.height / 2.), Modifiers::none());
        cx.run_until_parked();
        let sides: Vec<_> = std::iter::from_fn(|| said.try_recv().ok()).filter(|act| matches!(act, Act::Side(_))).collect();
        assert_eq!(sides, [Act::Side(after)]);
        note.update(cx, |note, cx| {
            note.show(card(after), (WIDE, 600.), &tokens());
            cx.notify();
        });
        cx.run_until_parked();
    }
}
