//! A client's comments on the timeline: who wrote each, on the ruler where it
//! belongs. Those too near each other to be told apart stand as one, which
//! opens under the pointer. What is seen to steps back, and one the playhead
//! passes looks up.
use super::notes::{ClientNotes, Now, moment, paint, person};
use super::{flip, links, veil::veil};
use crate::timeline_surface::TimelineSurface;
use gpui::{prelude::*, *};
use pm_cloud_client::wire::{Uuid, reviews::{NoteState, ReviewNote}};
use pm_design::{Elevation, Text, Tokens, motion::{Animated, Preset, Spring}};
use pm_shell::avatar::{Avatar, painted};
use pm_shell::kit::{Recipes, ink, key};
use pm_shell::motion::Motion;
use std::{cell::Cell, collections::HashMap, rc::Rc, time::Duration};

const FACE: f32 = 18.;
/// One that is seen to, and the open one.
const DONE: f32 = 13.;
const OPEN: f32 = 22.;
/// A face's corners, of its side.
const ROUND: f32 = 0.24;
/// From one face to the next in a closed stack, and in an open one.
const STACK: f32 = 6.;
const APART: f32 = 23.;
/// So many stand in a stack; past them the last says how many there are.
const MOST: usize = 3;
/// Between one stack and the next, at least.
const AIR: f32 = 4.;
/// The pointer may leave an open stack for this long.
const STAYS: Duration = Duration::from_millis(140);
/// How far a stack stands clear of the layers' names and of the ruler's times.
const CLEAR: f32 = 2.;
/// What shows under the one that is pointed at.
const LOOK: f32 = 224.;

/// How wide a closed stack of `n` is.
fn wide(n: usize) -> f32 {
    FACE + n.saturating_sub(1).min(MOST - 1) as f32 * STACK
}
/// Which of the comments `at`, left to right, stand together: so far from the
/// first of a stack that the next one would touch it.
pub(super) fn gather(at: &[f32]) -> Vec<std::ops::Range<usize>> {
    let mut stacks: Vec<std::ops::Range<usize>> = vec![];
    for (n, x) in at.iter().enumerate() {
        match stacks.last_mut() {
            Some(last) if x - at[last.start] < wide(last.len()) + AIR => last.end = n + 1,
            _ => stacks.push(n..n + 1),
        }
    }
    stacks
}
/// Where the faces of an open stack stand, `n` of them about `middle`, and
/// all of them between `from` and `to`.
pub(super) fn spread(n: usize, middle: f32, [from, to]: [f32; 2]) -> Vec<f32> {
    let gaps = n.saturating_sub(1).max(1) as f32;
    let apart = APART.min((to - from - APART).max(0.) / gaps);
    let long = apart * n.saturating_sub(1) as f32;
    let first = (middle - long / 2.).min(to - APART / 2. - long).max(from + APART / 2.);
    (0..n).map(|i| first + apart * i as f32).collect()
}

pub struct Pins {
    pub(super) notes: Entity<ClientNotes>,
    timeline: Entity<TimelineSurface>,
    motion: Motion<u64>,
    /// The stack that is open, by its first comment, and how far each is.
    opened: Option<Uuid>,
    open: HashMap<Uuid, Animated>,
    /// The one that is pointed at, and the last that was.
    over: Option<Uuid>,
    last_over: Option<Uuid>,
    leaves: Option<Task<()>>,
    /// Those that look up as the playhead passes.
    wakes: HashMap<Uuid, Animated>,
    frame: Option<u32>,
    clock: pm_design::motion::Clock,
    bounds: Rc<Cell<Bounds<Pixels>>>,
}
/// Somebody's face in a ring of its ground, `side` points across.
fn face(avatar: &Avatar, side: f32, there: f32, ground: u32) -> Div {
    let edge = 1.5;
    let own = side - 2. * edge;
    div().size(px(side)).rounded(px(own * ROUND + edge)).bg(rgb(ground)).flex().items_center().justify_center()
        .children(painted(avatar, 64).map(|drawn| img(drawn).size(px(own)).rounded(px(own * ROUND)).opacity(there)))
}

/// Tells the timeline, once this is drawn.
fn timeline_of(timeline: &Entity<TimelineSurface>, tells: impl FnOnce(&mut TimelineSurface, &mut Context<TimelineSurface>) + 'static, cx: &mut App) {
    let timeline = timeline.clone();
    cx.defer(move |cx| timeline.update(cx, tells));
}

impl Pins {
    pub fn new(notes: Entity<ClientNotes>, timeline: Entity<TimelineSurface>, cx: &mut Context<Self>) -> Self {
        cx.observe(&notes, |_, _, cx| cx.notify()).detach();
        cx.observe(&timeline, |_, _, cx| cx.notify()).detach();
        Self {
            notes, timeline, motion: Default::default(), opened: None, open: HashMap::new(), over: None, last_over: None, leaves: None,
            wakes: HashMap::new(), frame: None, clock: Default::default(), bounds: Default::default(),
        }
    }
    fn enter(&mut self, stack: &Uuid, enters: bool, cx: &mut Context<Self>) {
        if enters {
            self.leaves = None;
            self.opened = Some(stack.clone());
        } else if self.opened.as_ref() == Some(stack) {
            self.leaves = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(STAYS).await;
                let _ = this.update(cx, |s, cx| {
                    (s.opened, s.over) = (None, None);
                    cx.notify();
                });
            }));
        }
        cx.notify();
    }
    fn point(&mut self, note: &Uuid, over: bool, cx: &mut Context<Self>) {
        if over {
            (self.over, self.last_over) = (Some(note.clone()), Some(note.clone()));
        } else if self.over.as_ref() == Some(note) {
            self.over = None;
        }
        cx.notify();
    }
    /// Those between where the video was and where it is look up.
    fn pass(&mut self, now: &Now, still: bool) {
        let Some(frame) = now.flip.as_ref().map(|flip| flip.frame) else { return };
        let Some(was) = self.frame.replace(frame).filter(|was| *was != frame && !still) else { return };
        // A jump passes nothing but where it ends.
        let near = now.video.film.frame_rate.seconds(frame.abs_diff(was)) < 0.4;
        for note in &now.notes {
            let passed = note.frame.is_some_and(|at| at == frame || near && (was.min(frame) + 1..=was.max(frame)).contains(&at) && at != was);
            if passed {
                let up = self.wakes.entry(note.id.clone()).or_insert_with(|| Animated::unit(1.));
                up.velocity[0] = up.velocity[0].max(9.);
                up.spring = Spring::perceptual(0.45, 0.3);
            }
        }
    }
    /// What it says and the frame it is about, under the ruler.
    fn look(&self, now: &Now, note: &ReviewNote, x: f32, there: f32, t: &Tokens, view: [f32; 2], cx: &mut Context<Self>) -> AnyElement {
        let inset = t.space.xs + 2.;
        let outer = t.radius.lg;
        let film = &now.video.film;
        let ratio = film.width as f32 / film.height.max(1) as f32;
        let own = LOOK - 2. * inset;
        // A tall one stands beside its words.
        let (pw, ph) = if ratio >= 1.2 { (own, own / ratio) } else { (96. * ratio, 96.) };
        // No picture where it would leave no room for the words.
        let picture = links::still(&now.review.id, note, cx).filter(|_| view[1] > ph + 90.);
        let ink = note.ink.iter().map(|stroke| stroke.iter().map(|[x, y]| point(px(*x as f32 * pw), px(*y as f32 * ph))).collect()).collect();
        let left = (x - LOOK / 2.).min(view[0] - LOOK - t.space.sm).max(t.space.sm);
        let head = div().flex().items_center().gap(px(t.space.xs + 2.))
            .child(div().flex_1().min_w(px(0.)).text_role(t, Text::Body).font_weight(FontWeight::MEDIUM).text_color(rgb(t.colors.text)).truncate().child(note.by.name.clone()))
            .child(div().flex_none().text_role(t, Text::Caption).font_features(pm_shell::kit::tabular()).text_color(rgb(t.colors.muted))
                .child(now.seconds(note).map_or("Whole Video".into(), moment)));
        let words = div().text_role(t, Text::Body).text_color(rgb(t.colors.text)).line_clamp(3).child(note.text.clone());
        let picture = picture.map(|file| div().relative().flex_none().w(px(pw)).h(px(ph)).rounded(px((outer - inset).max(t.radius.xs))).overflow_hidden()
            .child(img(file).size_full().rounded(px((outer - inset).max(t.radius.xs)))).child(paint(ink, 1., 2., 1.)));
        div().absolute().left(px(left)).top(px(t.metrics.ruler + 6. - (1. - there) * 3.)).w(px(LOOK)).p(px(inset))
            .rounded(px(outer)).bg(rgb(t.colors.floating)).elevated(t, Elevation::Menu).opacity(there)
            .flex().when(ratio >= 1.2, |d| d.flex_col()).gap(px(inset))
            .child(veil())
            .children(picture)
            .child(self.timeline.read(cx).note_drawn())
            .child(div().flex_1().min_w(px(0.)).flex().flex_col().gap(px(2.)).px(px(t.space.xs)).pb(px(t.space.hair)).child(head).child(words))
            .into_any_element()
    }
}
impl Render for Pins {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (cell, this) = (self.bounds.clone(), cx.entity().downgrade());
        let place = canvas(move |bounds, _, cx| {
            if cell.replace(bounds) != bounds {
                cx.defer(move |cx| drop(this.update(cx, |_, cx| cx.notify())));
            }
        }, |_, _, _, _| {}).absolute().inset_0();
        let root = div().absolute().inset_0().overflow_hidden().font_family(pm_design::TEXT_FONT).child(place);
        let notes = self.notes.read(cx);
        let (t, chosen) = (notes.tokens().clone(), notes.open().cloned());
        let Some(now) = notes.now(cx).filter(|now| now.flip.is_some()) else {
            (self.opened, self.over, self.frame) = (None, None, None);
            self.open.clear();
            timeline_of(&self.timeline, |timeline, cx| {
                timeline.stand_on(vec![], cx);
                timeline.no_note(cx);
            }, cx);
            return root;
        };
        let still = t.accessibility.reduce_motion;
        self.pass(&now, still);
        let dt = self.clock.tick(std::time::Instant::now()).min(1. / 30.);
        let timeline = self.timeline.read(cx);
        let (pps, _, column) = timeline.time_mapping();
        let (ruler, column) = (t.metrics.ruler, column as f32);
        let view = [f32::from(self.bounds.get().size.width), f32::from(self.bounds.get().size.height)];
        // Those about all of it stand at its first moment.
        let moments: Vec<_> = now.notes.iter().map(|note| (note, flip::moment(&now.video, note.frame.unwrap_or(0)))).collect();
        // By time and not by where they are now: going along the timeline
        // gathers nothing anew.
        let along: Vec<f32> = moments.iter().map(|(_, at)| (at * pps) as f32).collect();
        let stacks: Vec<(Vec<&ReviewNote>, Vec<f32>)> = gather(&along).into_iter()
            .map(|own| own.map(|n| (moments[n].0, timeline.shown_x(moments[n].1) as f32)).unzip()).collect();
        let ground = t.panel("timeline").colors.panel;
        // The ruler leaves out its own times under them.
        let on: Vec<_> = stacks.iter().filter_map(|(all, _)| {
            let at = moments.iter().find(|(note, _)| note.id == all[0].id)?.1;
            Some((at, [f64::from(-FACE / 2. - CLEAR), f64::from(wide(all.len()) - FACE / 2. + CLEAR)]))
        }).collect();
        timeline_of(&self.timeline, |timeline, cx| timeline.stand_on(on, cx), cx);
        let mut moving = false;
        self.open.retain(|id, _| stacks.iter().any(|(all, _)| all[0].id == *id));
        for up in self.wakes.values_mut() {
            moving |= up.step(dt);
        }
        self.wakes.retain(|_, up| up.moving());
        let mut under = vec![];
        let mut over = vec![];
        let mut looks = None;
        let about = self.over.clone().or_else(|| self.last_over.clone());
        for (n, (all, at)) in stacks.iter().enumerate() {
            let id = all[0].id.clone();
            let several = all.len() > 1;
            let opens = several && self.opened.as_ref() == Some(&id);
            let open = self.open.entry(id.clone()).or_insert_with(|| Animated::unit(0.));
            let to = if opens { 1. } else { 0. };
            if open.target[0] != to {
                open.to(to, if still { Spring::SNAP } else if opens { Spring::perceptual(0.32, 0.18) } else { Spring::perceptual(0.24, 0.) });
            }
            moving |= open.step(dt);
            let open = open.get();
            // It stands clear of the layers' names, and goes there as its
            // moment does.
            let first = at[0].max(column + FACE / 2. + CLEAR);
            let stays = (1. - (column - at[0]) / FACE).clamp(0., 1.);
            if (stays <= 0. || first > view[0] + FACE) && open <= 0. {
                continue;
            }
            let middle = first + (wide(all.len()) - FACE) / 2.;
            let fan = spread(all.len(), middle, [column, view[0] - 4.]);
            // What waits stands before what is seen to.
            let mut order: Vec<usize> = (0..all.len()).collect();
            order.sort_by_key(|i| all[*i].state != NoteState::Open);
            let waits = all.iter().filter(|note| note.state == NoteState::Open).count();
            let mut pins = vec![];
            for (rank, i) in order.iter().copied().enumerate() {
                let note = all[i];
                let stands = first + rank.min(MOST - 1) as f32 * STACK;
                let x = stands + (fan[i] - stands) * open;
                let counted = all.len() > MOST && rank >= MOST - 1;
                let there = if counted { open.clamp(0., 1.) } else { 1. };
                if there <= 0. {
                    continue;
                }
                let (is_open, is_over) = (chosen.as_ref() == Some(&note.id), self.over.as_ref() == Some(&note.id));
                let seen_to = note.state != NoteState::Open;
                let size = if is_open || is_over { OPEN } else if seen_to { DONE } else { FACE };
                let size = pm_shell::motion::animate(&self.motion.values, key(note.id.as_str()), size, t.spring(Preset::Layout));
                let size = size * self.wakes.get(&note.id).map_or(1., |up| up.get().clamp(0.8, 1.6));
                let quiet = if is_open || is_over { 1. } else { match note.state { NoteState::Open => 1., NoteState::Done => 0.55, NoteState::Dismissed => 0.35 } };
                let edge = if is_open { t.colors.accent } else if open > 0.5 { t.colors.floating } else { ground };
                let id = note.id.clone();
                let pressed = (id.clone(), self.notes.clone());
                let says = format!("{}, {}: {}", note.by.name, now.seconds(note).map_or("whole video".into(), moment), note.text);
                pins.push(div().id(SharedString::from(format!("client-pin-{id}"))).absolute()
                    .left(px(x - APART / 2.)).top_0().w(px(APART)).h(px(ruler)).flex().items_center().justify_center()
                    .role(Role::Button).aria_label(says)
                    .opacity(there)
                    .on_hover(cx.listener(move |s, over: &bool, _, cx| s.point(&id, *over, cx)))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(move |_, _, cx| pressed.1.update(cx, |notes, cx| notes.open_note(&pressed.0, cx)))
                    .child(face(&person(&note.by).avatar, size, quiet, edge)));
                if about.as_ref() == Some(&note.id) {
                    looks = Some((note, x));
                }
                // One hair line down to what it is about.
                if (is_open || is_over) && note.frame.is_some() && at[i] >= column {
                    let shown = self.motion.presence(key(note.id.as_str()) ^ 1, true, &t);
                    under.push(div().absolute().left(px(at[i] - 0.5)).top(px(ruler)).bottom_0().w(px(1.)).bg(ink(t.colors.text, 0.34 * shown)));
                }
            }
            // The first of them lies on top while they are a stack.
            pins.reverse();
            let count = (all.len() > MOST && open < 1.).then(|| {
                let x = first + (MOST - 1) as f32 * STACK;
                let says = if waits > 0 { waits } else { all.len() };
                div().absolute().left(px(x - FACE / 2.)).top(px((ruler - FACE) / 2.)).h(px(FACE)).min_w(px(FACE)).rounded(px((FACE - 3.) * ROUND + 1.5))
                    .bg(rgb(ground)).p(px(1.5)).opacity((1. - open).clamp(0., 1.))
                    .child(div().size_full().px(px(3.)).rounded(px((FACE - 3.) * ROUND)).flex().items_center().justify_center()
                        .bg(rgb(if waits > 0 { t.colors.accent } else { t.colors.fill_strong }))
                        .text_role(&t, Text::Caption).text_size(px(10.)).line_height(px(12.)).font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(if waits > 0 { t.colors.selected_text } else { t.colors.secondary })).child(says.to_string()))
            });
            let shut = [first - FACE / 2. - 3., first - FACE / 2. + wide(all.len()) + 3.];
            let wide_open = [fan[0] - APART / 2. - 2., fan[all.len() - 1] + APART / 2. + 2.];
            let side = |n: usize| shut[n] + (wide_open[n] - shut[n]) * open;
            let tray = div().id(("client-stack", n)).absolute().left(px(side(0))).w(px(side(1) - side(0))).top_0().h(px(ruler)).flex().items_center()
                .occlude()
                .when(open > 0.01, |d| d.child(div().w_full().h(px(OPEN + 6.)).rounded(px(OPEN * ROUND + 3.)).bg(ink(t.colors.floating, open.clamp(0., 1.)))
                    .when(open > 0.6, |d| d.elevated(&t, Elevation::Raised))))
                .on_hover(cx.listener(move |s, over: &bool, _, cx| s.enter(&id, *over, cx)));
            let layer = if open > 0. { &mut over } else { &mut under };
            layer.push(div().absolute().inset_0().opacity(stays).child(tray).children(pins).children(count));
        }
        // Not while they are still on their way to where they stand.
        let settled = self.open.values().all(|open| (open.get() - open.target[0]).abs() < 0.05);
        let shows = self.motion.presence(key("client-look"), self.over.is_some() && settled, &t);
        let look = looks.filter(|_| shows > 0.).map(|(note, x)| (note.clone(), x));
        if look.is_none() {
            timeline_of(&self.timeline, |timeline, cx| timeline.no_note(cx), cx);
        }
        let look = look.map(|(note, x)| self.look(&now, &note, x, shows, &t, view, cx));
        // Last, with all that was set going here.
        self.motion.frame(window);
        if moving || now.flip.as_ref().is_some_and(|flip| flip.plays) {
            window.request_animation_frame();
        } else {
            self.clock.rest();
        }
        root.children(under).children(over).children(look)
    }
}

#[cfg(test)]
mod tests {
    use super::{AIR, APART, gather, spread, wide};
    #[test]
    fn those_that_would_touch_stand_together_and_the_rest_apart() {
        assert!(gather(&[]).is_empty());
        assert_eq!(gather(&[0., 40., 80.]), vec![0..1, 1..2, 2..3]);
        assert_eq!(gather(&[0., 10., 22., 60.]), vec![0..3, 3..4]);
        // Forty in a stretch as wide as a hand stay stacks that don't touch.
        let forty: Vec<f32> = (0..40).map(|n| n as f32 * 7.).collect();
        let stacks = gather(&forty);
        for two in stacks.windows(2) {
            assert!(forty[two[1].start] - forty[two[0].start] >= wide(two[0].len()) + AIR, "{two:?}");
        }
        assert_eq!(stacks.iter().map(|stack| stack.len()).sum::<usize>(), 40);
    }
    #[test]
    fn an_open_stack_stays_on_the_ruler_and_in_order() {
        for (n, middle) in [(2, 5.), (6, 300.), (40, 100.), (40, 790.)] {
            let at = spread(n, middle, [0., 800.]);
            assert!(at[0] >= APART / 2. - 0.01 && at[n - 1] <= 800. - APART / 2. + 0.01, "{at:?}");
            assert!(at.windows(2).all(|two| two[1] > two[0]));
        }
    }
}
