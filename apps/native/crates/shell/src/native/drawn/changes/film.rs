//! What plays the picture of a comparison, under it, so that nothing of it is
//! covered: the film from end to end with the stretches that changed lying in
//! it as clips do, and a button. A mark that is pressed picks its change;
//! anywhere else the picture follows the pointer. And the film itself, in the
//! picture's place. All of it as the Mac has it (`film_bar`).
use super::*;
use crate::{
    film_marks::{self, BUTTON as ROUND_PLAY, CLIP, CLOSE, DOT, HEAD, HIGH, IN, LANE as FILM_LANE, Picked, ROOM, Spot, UNDER, clip, share, time},
    native::{Host, version_rows::Film},
};
use pm_design::StripState;

/// How much of the line under it the play button leaves in the middle.
pub(super) const MIDDLE: f32 = WIDE - 2. * (INSET + ROUND_PLAY as f32 + 8.);
pub(super) const ROOM_UNDER: f32 = ROOM as f32;
const TRACK: f64 = (WIDE - 2. * INSET) as f64;
/// How long the film is on it.
const LONG: f64 = TRACK - 2. * IN;

/// A film's two sides, as whoever plays them has them painted.
pub trait FilmSides {
    /// The window draws a frame, in which a side stands on `pixels`.
    fn frame(&self, pixels: [u32; 2], window: &mut Window);
    fn paint(&self, side: usize, on: Bounds<Pixels>, window: &mut Window);
    /// It plays: something new comes with every frame.
    fn runs(&self) -> bool;
}
struct Screen {
    sides: Rc<dyn FilmSides>,
    ratio: f32,
    seen: usize,
}
/// The film that is seen, and the one that is to be once there is something
/// of it.
#[derive(Default)]
pub(in crate::native::drawn) struct Screens {
    coming: Option<Screen>,
    seen: Option<Screen>,
}

/// The pointer has it since `from`; whether the picture follows it by now.
#[derive(Clone, Copy)]
struct Pull {
    from: f64,
    scrubs: bool,
}
pub(super) struct Bar {
    film: Film,
    spots: Vec<Spot>,
    /// Where the playhead is, in parts of the film.
    at: Animated,
    /// The mark that was picked before, and how far on the one is that is now.
    was: Option<usize>,
    lit: Animated,
    over: Option<usize>,
    held: Option<Pull>,
    place: Rc<Cell<Bounds<Pixels>>>,
}
impl Screens {
    /// What a page that is `asked` for now has no use for goes.
    pub fn follow(&mut self, asked: &Spec) {
        match &asked.film {
            None => *self = Self::default(),
            Some(film) if !film.live => self.seen = None,
            Some(_) => {}
        }
    }
    /// One that isn't seen yet.
    pub fn comes(&mut self, sides: Rc<dyn FilmSides>, ratio: f32) {
        self.coming = Some(Screen { sides, ratio, seen: 0 });
    }
    /// One side of the one that came last is seen from now on.
    pub fn shows(&mut self, side: usize) {
        if let Some(new) = self.coming.take() {
            self.seen = Some(new);
        }
        if let Some(screen) = &mut self.seen {
            screen.seen = side;
        }
    }
}
impl Bar {
    fn new(film: &Film) -> Self {
        Self {
            spots: film_marks::spots(&film.marks, film.length, LONG),
            at: Animated::new([share(film.at, film.length) as f32], Spring::SNAP, 0.0005),
            was: None,
            lit: Animated::unit(1.),
            over: None,
            held: None,
            place: Rc::default(),
            film: film.clone(),
        }
    }
    /// Where it is, as one reads it.
    pub(super) fn says(&self) -> String {
        format!("{} of {}", time(self.film.at), time(self.film.length))
    }
    #[cfg(test)]
    pub(super) fn place(&self) -> Bounds<Pixels> {
        self.place.get()
    }
    fn scrubs(&self) -> bool {
        self.held.is_some_and(|held| held.scrubs)
    }
    /// Has the playhead stand at `at`, or go there.
    fn stand(&mut self, at: f64, glides: Option<Spring>) {
        self.film.at = at;
        let to = share(at, self.film.length) as f32;
        match glides {
            Some(spring) => self.at.to(to, spring),
            None => self.at.snap([to]),
        }
    }
    /// Shows `film`, its playhead on the way to where that has it.
    fn tell(&mut self, film: &Film, spring: Spring) {
        let was = std::mem::replace(&mut self.film, film.clone());
        if (&was.marks, was.length) != (&film.marks, film.length) {
            self.over = None;
            self.spots = film_marks::spots(&film.marks, film.length, LONG);
        }
        if was.lit != film.lit {
            self.was = was.lit.filter(|_| was.marks == film.marks);
            self.lit = Animated::unit(0.);
            self.lit.to(1., spring);
        }
        // The hand that has it knows better.
        if self.scrubs() {
            self.film.at = was.at;
        } else {
            // Another film's playhead comes from nowhere in this one.
            self.stand(film.at, (was.length == film.length && !film.plays).then_some(spring));
        }
    }
    /// It plays, or has stopped, at `at`.
    fn moves(&mut self, at: f64, plays: bool) {
        self.film.plays = plays;
        // It may be on its way there.
        let there = !plays && (self.film.at - at).abs() < 1e-3;
        if !there && !self.scrubs() {
            self.stand(at, None);
        }
    }
    fn step(&mut self, dt: f32) -> bool {
        self.at.step(dt) | self.lit.step(dt)
    }
    fn paint(&self, on: Bounds<Pixels>, t: &Tokens, window: &mut Window) {
        let middle = HIGH / 2.;
        let place = |[from, to]: [f64; 2], high: f64| {
            let p = |n: f64| px(n as f32);
            Bounds::new(on.origin + point(p(IN + from), p(middle - high / 2.)), size(p(to - from), p(high)))
        };
        let round = |by: f64| px((CLIP + by) as f32);
        window.paint_quad(PaintQuad::new(place([-IN, LONG + IN], FILM_LANE)).background(kit::ink(t.colors.text, 0.08)).corner_radii(round(IN)));
        let film = &self.film;
        let clips: Vec<_> = film.marks.iter().map(|mark| clip(mark.runs.map(|at| share(at, film.length) * LONG), LONG)).collect();
        let picked = Picked { was: self.was, now: film.lit, grown: f64::from(self.lit.get()).clamp(0., 1.) };
        let over = |n: usize| self.over.and_then(|over| self.spots.get(over)).is_some_and(|spot| spot.marks.contains(&n));
        for n in picked.order(&clips) {
            let (how, there) = if over(n) { (StripState::Hover, 1.) } else { (StripState::Rest, picked.there(n) as f32) };
            let material = t.strip(film.marks[n].fill, how);
            let body = place(clips[n], DOT);
            // One as it lies on the timeline, with a cut around it.
            window.paint_quad(PaintQuad::new(body.dilate(px(1.))).background(rgb(t.colors.floating)).corner_radii(round(1.)));
            let ramp = linear_gradient(180., linear_color_stop(kit::ink(material.top, there), 0.), linear_color_stop(kit::ink(material.bottom, there), 1.));
            window.paint_quad(PaintQuad::new(body).background(ramp).corner_radii(round(0.)).border_widths(px(0.5)).border_color(kit::ink(material.ring.0, material.ring.1 * there)));
        }
        let head = (f64::from(self.at.get()) * LONG).clamp(HEAD / 2., LONG - HEAD / 2.);
        // The timeline's own, on whole pixels: it would change its width from picture to picture otherwise.
        let scale = window.scale_factor();
        let whole = |n: f32| (n * scale).round() / scale;
        let mut stands = place([head - HEAD / 2., head + HEAD / 2.], HIGH);
        stands.origin.x = px(whole(f32::from(stands.origin.x)));
        stands.size.width = px(whole(HEAD as f32));
        window.paint_quad(PaintQuad::new(stands).background(rgb(t.colors.accent)).corner_radii(stands.size.width / 2.));
    }
}

/// How high what plays `spec` stands under its picture, and what turns it.
pub(super) fn under(spec: &Spec) -> f32 {
    let plays = if spec.film.is_some() { ROOM as f32 } else { 0. };
    plays + if spec.sides.len() == 2 || spec.film.is_some() { TURN } else { 0. }
}
/// Where a film of `ratio` stands in the picture of `spec`.
fn stands_in(spec: &Spec, ratio: f32) -> [f32; 4] {
    fitted(ratio, stands(spec).0)
}
fn pixels([_, _, w, h]: [f32; 4], scale: f32) -> [u32; 2] {
    [w, h].map(|side| (side * scale).round().max(1.) as u32)
}

impl Panel {
    /// The page has a film, or none any more.
    pub(super) fn tell_film(&mut self, another: bool) {
        let spring = self.spring();
        let Some(film) = &self.spec.film else {
            self.bar = None;
            return;
        };
        match &mut self.bar {
            Some(bar) if !another => bar.tell(film, spring),
            bar => *bar = Some(Bar::new(film)),
        }
    }
    pub(super) fn step_film(&mut self, dt: f32) -> bool {
        self.bar.as_mut().is_some_and(|bar| bar.step(dt))
    }
    /// Has both sides take what is there for this frame of the window; whether
    /// the next one is wanted too.
    pub(super) fn film_frame(&self, window: &mut Window) -> bool {
        let screens = self.told.screens.borrow();
        let all = [&screens.coming, &screens.seen];
        for screen in all.into_iter().flatten() {
            screen.sides.frame(pixels(stands_in(&self.spec, screen.ratio), window.scale_factor()), window);
        }
        all.into_iter().flatten().any(|screen| screen.sides.runs())
    }
    /// The film itself, in the picture's place.
    pub(super) fn film_seen(&self) -> Option<impl IntoElement + use<>> {
        let screens = self.told.screens.borrow();
        let screen = screens.seen.as_ref()?;
        let (sides, seen, [x, y, w, h]) = (screen.sides.clone(), screen.seen, stands_in(&self.spec, screen.ratio));
        Some(canvas(|_, _, _| (), move |on, _, window, _| sides.paint(seen, on, window)).absolute().left(px(x)).top(px(y)).w(px(w)).h(px(h)))
    }
    pub(super) fn film_moves(&mut self, at: f64, plays: bool, cx: &mut Context<Self>) {
        if let Some(bar) = &mut self.bar {
            bar.moves(at, plays);
            cx.notify();
        }
    }

    // What is pressed.

    pub(super) fn play_or_pause(&mut self, cx: &mut Context<Self>) {
        let Some(bar) = &mut self.bar else { return };
        let (at, plays) = (bar.film.at, bar.film.plays);
        // It answers at once: the film may have to be read first.
        bar.moves(at, !plays);
        cx.notify();
        if plays {
            self.send("pause", 0);
        } else {
            self.say("play", json!({ "at": at, "after": self.after }));
        }
    }
    fn scrub(&mut self, x: f64, cx: &mut Context<Self>) {
        let Some(bar) = &mut self.bar else { return };
        let at = ((x - IN) / LONG).clamp(0., 1.) * bar.film.length;
        bar.stand(at, None);
        cx.notify();
        self.say("scrub", json!({ "at": at, "after": self.after }));
    }
    fn nudge(&mut self, by: f64, cx: &mut Context<Self>) {
        let Some(film) = self.bar.as_ref().map(|bar| &bar.film) else { return };
        let to = film_marks::nudged(film.at, film.length, by);
        self.scrub(IN + share(to, film.length) * LONG, cx);
        self.send("let-go", 0);
    }
    fn film_down(&mut self, x: f64, cx: &mut Context<Self>) {
        let Some(bar) = &mut self.bar else { return };
        let on = film_marks::spot_at(&bar.spots, x);
        bar.held = Some(Pull { from: x, scrubs: on.is_none() });
        match on {
            Some(spot) => {
                let mark = bar.spots[spot].next(bar.film.lit);
                self.send("mark", mark);
            }
            None => self.scrub(x, cx),
        }
    }
    /// The pointer went to `to`, with the bar in hand or over it.
    pub(super) fn film_pulled(&mut self, to: Point<Pixels>, cx: &mut Context<Self>) {
        let Some(bar) = &mut self.bar else { return };
        let Some(held) = bar.held else { return };
        let x = f64::from(f32::from(to.x - bar.place.get().left()));
        // A mark that is pressed isn't left by a hand that isn't still.
        if held.scrubs || (x - held.from).abs() > 3. {
            bar.held = Some(Pull { scrubs: true, ..held });
            self.scrub(x, cx);
        }
    }
    pub(super) fn film_let_go(&mut self) {
        if self.bar.as_mut().and_then(|bar| bar.held.take()).is_some_and(|held| held.scrubs) {
            self.send("let-go", 0);
        }
    }
    fn film_over(&mut self, spot: Option<usize>, cx: &mut Context<Self>) {
        if let Some(bar) = &mut self.bar
            && std::mem::replace(&mut bar.over, spot) != spot
        {
            cx.notify();
        }
    }

    /// All of it, from the picture's foot `y` down.
    pub(super) fn bar_of_film(&self, y: f32, kit: &Kit, cx: &Context<Self>) -> Vec<AnyElement> {
        let Some(bar) = &self.bar else { return vec![] };
        let (t, film) = (&self.tokens, &bar.film);
        let x_of = |bar: &Bar, at: Point<Pixels>| f64::from(f32::from(at.x - bar.place.get().left()));
        let nudges = |by: f64| {
            let panel = cx.weak_entity();
            move |_: Option<&accesskit::ActionData>, _: &mut Window, cx: &mut App| {
                let _ = panel.update(cx, |panel, cx| panel.nudge(by, cx));
            }
        };
        let (place, paints) = (bar.place.clone(), canvas(|_, _, _| (), {
            let (panel, tokens) = (cx.weak_entity(), t.clone());
            move |on, _, window, cx| {
                if let Some(panel) = panel.upgrade()
                    && let Some(bar) = &panel.read(cx).bar
                {
                    bar.paint(on, &tokens, window);
                }
            }
        }));
        let tips = bar.spots.iter().enumerate().map(|(n, spot)| {
            at([(IN + spot.x - CLOSE) as f32, 0., 2. * CLOSE as f32, HIGH as f32]).id(("changes-mark", n)).tooltip(kit.tooltip(spot.says(&film.marks)))
        });
        let track = at([INSET, y + UNDER as f32, TRACK as f32, HIGH as f32]).id("changes-film")
            .role(Role::Slider).aria_label("Time").aria_value(bar.says())
            .aria_numeric_value(film.at).aria_min_numeric_value(0.).aria_max_numeric_value(film.length)
            .on_a11y_action(accesskit::Action::Increment, nudges(1.))
            .on_a11y_action(accesskit::Action::Decrement, nudges(-1.))
            .on_mouse_down(MouseButton::Left, cx.listener(move |panel, event: &MouseDownEvent, _, cx| {
                if let Some(x) = panel.bar.as_ref().map(|bar| x_of(bar, event.position)) {
                    panel.film_down(x, cx);
                }
            }))
            .on_mouse_move(cx.listener(move |panel, event: &MouseMoveEvent, _, cx| {
                let spot = panel.bar.as_ref().and_then(|bar| film_marks::spot_at(&bar.spots, x_of(bar, event.position)));
                panel.film_over(spot, cx);
            }))
            .on_hover(cx.listener(|panel, over: &bool, _, cx| {
                if !over {
                    panel.film_over(None, cx);
                }
            }))
            .child(canvas(move |on, _, _| place.set(on), |_, _, _, _| {}).absolute().inset_0())
            .child(paints.absolute().inset_0()).children(tips);
        let (symbol, does) = if film.plays { ("pause.fill", "Pause") } else { ("play.fill", "Play") };
        let side = ROUND_PLAY as f32;
        let line_at = y + ROOM as f32;
        let button = at([INSET, line_at + (TURN - side) / 2., side, side]).id("changes-play").rounded_full().bg(kit::plate(t, 0.))
            .flex().items_center().justify_center().role(Role::Button).aria_label(does).tooltip(kit.tooltip(does))
            .child(kit.symbol(symbol, 13., Weight::Medium, t.colors.text));
        let button = kit.wash(button, kit::key("changes-play"), side / 2.).absolute().on_click(cx.listener(|panel, _, _, cx| panel.play_or_pause(cx)));
        let clock = at([WIDE - INSET - PAD - 80., line_at, 80., TURN]).flex().items_center().justify_end().font_features(kit::tabular())
            .child(line(time(film.at), self.caption(), t.colors.muted, t.typography.regular_weight));
        vec![track.into_any_element(), button.into_any_element(), clock.into_any_element()]
    }
}

impl Host {
    /// The page a film is played on, where one is open.
    fn page_of_film<R>(&self, of: impl FnOnce(&Told, &Spec) -> R) -> Option<R> {
        let told = &self.changes_told;
        let asked = told.asked.borrow();
        (told.open.get() && !(asked.kind.listed() && asked.title.is_empty())).then(|| of(told, &asked))
    }
    /// How many pixels a film of `ratio` stands on there.
    pub fn film_size(&self, ratio: f64) -> Option<[u32; 2]> {
        self.page_of_film(|_, spec| pixels(stands_in(spec, ratio as f32), self.scale.get()))
    }
    /// Has a film's two sides be drawn where the open page's picture is, not
    /// seen yet; whether there is such a page.
    pub fn film_layers(&self, sides: Rc<dyn FilmSides>, ratio: f64) -> bool {
        let there = self.page_of_film(|told, _| told.screens.borrow_mut().comes(sides, ratio as f32));
        self.film_came();
        there.is_some()
    }
    /// There may be something new of it to be painted.
    pub fn film_came(&self) {
        self.change_panel(|_, _, cx| cx.notify());
    }
    /// Shows one side of the film that was put there last.
    pub fn film_shows(&self, side: usize) {
        self.page_of_film(|told, _| told.screens.borrow_mut().shows(side));
        self.film_came();
    }
    /// The film is at `at` by now.
    pub fn film_moves(&self, at: f64, plays: bool) {
        self.change_panel(move |panel, _, cx| panel.film_moves(at, plays, cx));
    }
}
