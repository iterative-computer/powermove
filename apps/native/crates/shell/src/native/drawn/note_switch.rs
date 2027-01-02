//! Mine | Review Link, in the viewer's header, drawn by us: the switch, and
//! beside it, while the link is looked at, which of its videos that is. The
//! switch stays where it is; the video's name comes out beside it, and is as
//! wide as its words while they roll over into another's.
use super::popup::show_choices;
pub use crate::note_says::{Row, Turned};
use crate::{MenuEntry, kit::{self, Kit}, motion::Motion, native_control::{ControlSpec, Kind, NativeControl}, rolling::{Rolling, TAKES}, symbol::Weight};
use gpui::{prelude::*, *};
use pm_design::{Tokens, motion::{Animated, Clock, POINT_PRECISION, Spring}};
use serde_json::{Value, json};
use std::{cell::Cell, rc::Rc, sync::Arc, time::Instant};

/// Between the switch and the name.
const GAP: f32 = 4.;
/// Before the name's words, and from them to its arrow.
const EDGE: f32 = 9.;
const ARROW: f32 = 10.;

pub struct NoteSwitch {
    system: Arc<WindowTextSystem>,
    motion: Motion<u64>,
    control: Option<Entity<NativeControl>>,
    tokens: Option<Tokens>,
    theirs: bool,
    rows: Vec<Row>,
    words: Rolling,
    name: String,
    most: f32,
    short: bool,
    /// Where the name stands, in the window.
    place: Rc<Cell<Bounds<Pixels>>>,
    /// How wide the name is, and how much of it is there.
    wide: Animated,
    there: Animated,
    clock: Clock,
}
impl EventEmitter<Turned> for NoteSwitch {}
impl NoteSwitch {
    pub fn new(window: &Window, _: &mut Context<Self>) -> Self {
        Self {
            system: window.text_system().clone(), motion: Motion::default(), control: None, tokens: None, theirs: false, rows: vec![], words: Rolling::default(),
            name: String::new(), most: 0., short: false, place: Rc::default(), wide: Animated::new([0.], Spring::SNAP, POINT_PRECISION), there: Animated::unit(0.),
            clock: Clock::default(),
        }
    }
    /// How far the name reaches past the switch. It has its place before it
    /// is there, so that turning moves nothing.
    pub fn name_wide(&self) -> f32 {
        self.wide.get() + GAP
    }
    pub fn wide(&self) -> f32 {
        self.own().0 + self.name_wide()
    }
    /// How wide the switch itself is, as its control will be.
    fn own(&self) -> (f32, &'static str) {
        let says = if self.short { "Link" } else { "Review Link" };
        let Some(t) = &self.tokens else { return (0., says) };
        let words = |text| kit::text_width(&self.system, text, t.typography.body, t.typography.regular_weight, false) + 2. * (t.space.lg + t.space.hair);
        let gap = kit::choice_gap(t);
        (words("Mine") + words(says) + 3. * gap, says)
    }
    fn several(&self) -> bool {
        self.rows.iter().filter(|row| matches!(row, Row::Video { .. })).count() > 1
    }
    /// `short` where there is little room; the name takes `most` of it.
    pub fn show(&mut self, theirs: bool, name: &str, rows: Vec<Row>, short: bool, most: f32, t: &Tokens) {
        let still = t.accessibility.reduce_motion;
        if self.tokens.as_ref() != Some(t) {
            self.tokens = Some(t.clone());
            self.name.clear();
        }
        (self.theirs, self.short, self.rows) = (theirs, short, rows);
        let there = if theirs { 1. } else { 0. };
        if self.there.target[0] != there {
            let goes = if theirs { Spring::perceptual(0.42, 0.16) } else { Spring::perceptual(0.36, 0.) };
            self.there.to(there, if still { Spring::SNAP } else { goes });
        }
        if self.name != name || self.most != most {
            let rolls = !self.name.is_empty() && self.there.get() > 0.5 && !still;
            (self.name, self.most) = (name.to_owned(), most);
            self.words.say(name, rolls);
            let long = kit::text_width(&self.system, name, t.typography.body, t.typography.medium_weight, false);
            let wide = (2. * EDGE + long + if self.several() { ARROW + 4. } else { 0. }).min(most.max(48.));
            if rolls { self.wide.to(wide, Spring::perceptual(TAKES, 0.12)) } else { self.wide.snap([wide]) }
        }
    }
    fn control(&mut self, t: &Tokens, window: &Window, cx: &mut Context<Self>) -> Entity<NativeControl> {
        let says = self.own().1;
        // The control knows its sides by their place.
        let options = vec![json!({"v": 0, "label": "Mine"}), json!({"v": 1, "label": says})];
        let value = json!(usize::from(self.theirs));
        if let Some(control) = &self.control {
            control.update(cx, |control, cx| {
                control.set_tokens(t, cx);
                control.update(&value, &options, false, cx);
            });
            return control.clone();
        }
        let spec = ControlSpec {
            kind: Kind::Segmented, label: "Whose Edit", identifier: "review-switch", value: &value, options, disabled: false, default: false, destructive: false,
            inline: false, quiet: false, pull: false, tint: None, symbol: None, glass: false, well: false,
        };
        let control = cx.new(|cx| NativeControl::new(spec, t, window, cx));
        cx.subscribe(&control, |_, _, to: &Value, cx| cx.emit(Turned::Theirs(to == &json!(1)))).detach();
        self.control.insert(control).clone()
    }
    /// The videos there are to look at, under the name.
    fn drop_down(&self, window: &mut Window, cx: &mut Context<Self>) {
        let (mut entries, mut at) = (vec![], None);
        for (n, row) in self.rows.iter().enumerate() {
            match row {
                Row::Link(name) => entries.push(MenuEntry::header(name)),
                Row::Video { title, open, looked_at } => {
                    let mut entry = MenuEntry::item(title, n.to_string()).checked(*looked_at);
                    // How many comments wait there, at the line's end.
                    entry.shortcut = (*open > 0).then(|| open.to_string());
                    entries.push(entry);
                    if *looked_at {
                        at = Some(n);
                    }
                }
            }
        }
        let this = cx.entity().downgrade();
        show_choices(cx.entity_id(), entries, self.place.get(), window, cx, vec![], at, move |chosen, _, cx| {
            if let Some(n) = chosen.and_then(|n| n.parse().ok()) {
                let _ = this.update(cx, |_, cx| cx.emit(Turned::To(n)));
            }
        });
    }
}
impl Render for NoteSwitch {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(t) = self.tokens.clone() else { return div() };
        let dt = self.clock.tick(Instant::now()).min(1. / 30.);
        if self.wide.step(dt) | self.there.step(dt) {
            window.request_animation_frame();
        } else {
            self.clock.rest();
        }
        self.motion.frame(window);
        let control = self.control(&t, window, cx);
        let (own, high) = (self.own().0, t.metrics.control);
        let (wide, there, several) = (self.wide.get(), self.there.get(), self.several());
        let kit = Kit::new(&t, &self.motion, |s: &mut Self| &mut s.motion, window, cx);
        let name = (there > 0.001).then(|| {
            let (id, place) = (SharedString::from("review-video"), self.place.clone());
            let radius = t.metrics.control_radius;
            let words = div().flex_1().min_w(px(0.)).overflow_hidden().font_weight(FontWeight(t.typography.medium_weight)).child(self.words.element(t.typography.body, t.colors.text));
            let d = div().id(id.clone()).size_full().relative().px(px(EDGE)).flex().items_center().rounded(px(radius)).aria_label(self.name.clone())
                .child(canvas(move |bounds, _, _| place.set(bounds), |_, _, _, _| {}).absolute().inset_0())
                .child(words);
            let d = if several {
                kit.wash(d, kit::key(&id), radius).role(Role::Button)
                    .child(div().w(px(ARROW)).flex().justify_end().child(kit.symbol("chevron.down", 8., Weight::Medium, t.colors.secondary)))
                    .on_mouse_down(MouseButton::Left, cx.listener(|s, _, window, cx| s.drop_down(window, cx)))
            } else {
                d
            };
            // It comes out from under the switch.
            let x = own + GAP * there - 12. * (1. - there);
            div().absolute().left(px(x)).top_0().w(px(wide)).h_full().opacity(((there - 0.1) / 0.7).clamp(0., 1.)).child(d)
        });
        div().relative().w(px(self.wide())).h(px(high)).children(name)
            .child(div().absolute().left_0().top_0().w(px(own)).h_full().flex().items_center().child(control)).child(kit.settle())
    }
}
