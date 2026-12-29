//! What plays the picture of a comparison, under it, so that nothing of it is
//! covered: the film from end to end with the stretches that changed lying in
//! it as clips do, and a button. A mark that is pressed picks its change;
//! anywhere else the picture follows the pointer.
use super::{branch_list::{Stage, still}, *};
use crate::{appkit::native_color_alpha, versions::{Film, Mark, drawn}};
use objc2::AnyThread;
use objc2_quartz_core::{CALayer, kCAGravityResizeAspect};
use pm_design::{StripState, motion::Spring};

/// The film's lane, and the row it is pressed in.
const LANE: f64 = 14.;
const HIGH: f64 = 22.;
/// From the lane's edge to what lies in it, which is as round as that leaves.
const IN: f64 = 2.;
const CLIP: f64 = 3.;
/// From the picture to that row.
const UNDER: f64 = 4.;
/// How much room the row takes between the picture and what turns it.
pub(super) const ROOM: f64 = UNDER + HIGH;
/// What plays it, in line with what turns it, and from the panel's edge.
const BUTTON: f64 = 28.;
/// How much of that line it leaves in the middle.
pub(super) const MIDDLE: f64 = WIDE - 2. * (INSET + BUTTON + 8.);
/// Marks closer than this are one, and the pointer is on one from as far.
const CLOSE: f64 = 9.;
/// The shortest change is a dot.
const DOT: f64 = LANE - 2. * IN;
const HEAD: f64 = 2.5;

/// Marks that stand at one place of the bar, where the first of them is, by
/// their numbers.
#[derive(Clone, Debug, PartialEq)]
struct Spot {
    x: f64,
    marks: Vec<usize>,
}
/// Where `marks` stand on a bar `w` long.
fn spots(marks: &[Mark], length: f64, w: f64) -> Vec<Spot> {
    let mut all: Vec<(f64, usize)> = marks.iter().enumerate().map(|(n, mark)| (share(mark.at, length) * w, n)).collect();
    all.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut out: Vec<Spot> = vec![];
    for (x, n) in all {
        match out.last_mut().filter(|spot| x - spot.x < CLOSE) {
            Some(spot) => spot.marks.push(n),
            None => out.push(Spot { x, marks: vec![n] }),
        }
    }
    out
}
fn share(at: f64, length: f64) -> f64 {
    if length > 0. { (at / length).clamp(0., 1.) } else { 0. }
}
impl Spot {
    /// The mark a press on it picks: the next of them where one is.
    fn next(&self, lit: Option<usize>) -> usize {
        let at = lit.and_then(|lit| self.marks.iter().position(|mark| *mark == lit));
        self.marks[at.map_or(0, |at| (at + 1) % self.marks.len())]
    }
    /// All that is there, a line each.
    fn says(&self, marks: &[Mark]) -> String {
        const MOST: usize = 5;
        let mut lines: Vec<_> = self.marks.iter().take(MOST).map(|mark| marks[*mark].name.clone()).collect();
        if self.marks.len() > MOST {
            lines.push(format!("and {} more", self.marks.len() - MOST));
        }
        lines.join("\n")
    }
}
/// `1:07`, and with hours `1:02:07`.
fn time(at: f64) -> String {
    let all = at.max(0.) as u64;
    let (hours, minutes, seconds) = (all / 3600, all / 60 % 60, all % 60);
    if hours > 0 { format!("{hours}:{minutes:02}:{seconds:02}") } else { format!("{minutes}:{seconds:02}") }
}

/// The pointer has it since `from`; whether the picture follows it by now.
#[derive(Clone, Copy)]
struct Held {
    from: f64,
    scrubs: bool,
}
struct TrackState {
    panel: objc2::rc::Weak<View>,
    film: RefCell<Film>,
    spots: RefCell<Vec<Spot>>,
    /// Where the playhead is, in parts of the film.
    at: Cell<Animated>,
    /// The mark that was picked before, and how far on the one is that is now.
    was: Cell<Option<usize>>,
    lit: Cell<Animated>,
    over: Cell<Option<usize>>,
    held: Cell<Option<Held>>,
    tokens: Tokens,
    clock: Retained<NSTextField>,
    still: bool,
}
define_class!(
    /// The film from end to end.
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "PMFilmTrack"]
    #[ivars = TrackState]
    struct Track;
    impl Track {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }
        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _: Option<&NSEvent>) -> bool {
            true
        }
        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _: NSRect) {
            self.draw();
        }
        #[unsafe(method(updateTrackingAreas))]
        fn update_tracking_areas(&self) {
            retrack_pointer(self, NSTrackingAreaOptions::MouseEnteredAndExited | NSTrackingAreaOptions::MouseMoved | NSTrackingAreaOptions::ActiveAlways);
            unsafe { let _: () = msg_send![super(self), updateTrackingAreas]; }
        }
        #[unsafe(method(mouseMoved:))]
        fn mouse_moved(&self, event: &NSEvent) {
            self.point_at(self.spot_at(self.x_of(event)));
        }
        #[unsafe(method(mouseExited:))]
        fn mouse_exited(&self, _: &NSEvent) {
            self.point_at(None);
        }
        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &NSEvent) {
            let x = self.x_of(event);
            let on = self.spot_at(x);
            self.ivars().held.set(Some(Held { from: x, scrubs: on.is_none() }));
            match on {
                Some(spot) => self.pick(spot),
                None => self.scrub(x),
            }
        }
        #[unsafe(method(mouseDragged:))]
        fn mouse_dragged(&self, event: &NSEvent) {
            let x = self.x_of(event);
            let Some(held) = self.ivars().held.get() else { return };
            // A mark that is pressed isn't left by a hand that isn't still.
            if held.scrubs || (x - held.from).abs() > 3. {
                self.ivars().held.set(Some(Held { scrubs: true, ..held }));
                self.scrub(x);
            }
        }
        #[unsafe(method(mouseUp:))]
        fn mouse_up(&self, _: &NSEvent) {
            if self.ivars().held.take().is_some_and(|held| held.scrubs) {
                self.let_go();
            }
        }
        #[unsafe(method_id(view:stringForToolTip:point:userData:))]
        fn tip(&self, _: &NSView, _: NSToolTipTag, on: NSPoint, _: *mut std::ffi::c_void) -> Retained<NSString> {
            let state = self.ivars();
            let says = self.spot_at(on.x).map(|spot| state.spots.borrow()[spot].says(&state.film.borrow().marks));
            NSString::from_str(&says.unwrap_or_default())
        }
        #[unsafe(method(accessibilityPerformIncrement))]
        fn increment(&self) -> bool {
            self.nudge(1.)
        }
        #[unsafe(method(accessibilityPerformDecrement))]
        fn decrement(&self) -> bool {
            self.nudge(-1.)
        }
    }
    unsafe impl NSObjectProtocol for Track {}
);
impl Track {
    /// How long the film is on it.
    fn long(&self) -> f64 {
        (self.bounds().size.width - 2. * IN).max(1.)
    }
    fn x_of(&self, event: &NSEvent) -> f64 {
        self.convertPoint_fromView(event.locationInWindow(), None).x
    }
    fn spot_at(&self, x: f64) -> Option<usize> {
        let spots = self.ivars().spots.borrow();
        let far = |spot: &Spot| (spot.x + IN - x).abs();
        let near = spots.iter().enumerate().min_by(|a, b| far(a.1).total_cmp(&far(b.1)));
        near.filter(|(_, spot)| far(spot) <= CLOSE).map(|(n, _)| n)
    }
    fn point_at(&self, spot: Option<usize>) {
        if self.ivars().over.replace(spot) != spot {
            self.setNeedsDisplay(true);
        }
    }
    fn say(&self, action: &str, with: serde_json::Value) {
        if let Some(panel) = self.ivars().panel.load() {
            panel.say(action, with);
        }
    }
    fn pick(&self, spot: usize) {
        let state = self.ivars();
        let mark = state.spots.borrow()[spot].next(state.film.borrow().lit);
        self.say("mark", mark.into());
    }
    fn scrub(&self, x: f64) {
        let state = self.ivars();
        let at = ((x - IN) / self.long()).clamp(0., 1.) * state.film.borrow().length;
        self.stand(at, false);
        let after = state.panel.load().is_none_or(|panel| panel.ivars().after.get());
        self.say("scrub", serde_json::json!({ "at": at, "after": after }));
    }
    fn let_go(&self) {
        self.say("let-go", 0.into());
    }
    fn nudge(&self, by: f64) -> bool {
        let (at, length) = (self.ivars().film.borrow().at, self.ivars().film.borrow().length);
        let to = (at + by * (length / 50.).max(1.)).clamp(0., length);
        self.scrub(IN + share(to, length) * self.long());
        self.let_go();
        true
    }
    /// Has the playhead stand at `at`, or go there.
    fn stand(&self, at: f64, glides: bool) {
        let state = self.ivars();
        let to = {
            let mut film = state.film.borrow_mut();
            film.at = at;
            share(at, film.length) as f32
        };
        let mut head = state.at.get();
        if glides && !state.still {
            head.to(to, grows());
        } else {
            head.snap([to]);
        }
        if head != state.at.replace(head) {
            self.setNeedsDisplay(true);
        }
        self.say_time();
    }
    fn say_time(&self) {
        let (state, film) = (self.ivars(), self.ivars().film.borrow());
        let (says, length) = (NSString::from_str(&time(film.at)), time(film.length));
        state.clock.setStringValue(&says);
        unsafe { self.setAccessibilityValue(Some(&NSString::from_str(&format!("{says} of {length}")))) };
    }
    fn lay(&self) {
        let state = self.ivars();
        *state.spots.borrow_mut() = {
            let film = state.film.borrow();
            spots(&film.marks, film.length, self.long())
        };
        self.removeAllToolTips();
        for spot in &*state.spots.borrow() {
            let on = at(IN + spot.x - CLOSE, 0., 2. * CLOSE, HIGH);
            unsafe { self.addToolTipRect_owner_userData(on, self, std::ptr::null_mut()) };
        }
        self.setNeedsDisplay(true);
    }
    fn step(&self, dt: f32) -> bool {
        let state = self.ivars();
        let (mut at, mut lit) = (state.at.get(), state.lit.get());
        if !at.moving() && !lit.moving() {
            return false;
        }
        let moves = [at.step(dt), lit.step(dt)].contains(&true);
        state.at.set(at);
        state.lit.set(lit);
        self.setNeedsDisplay(true);
        moves
    }
    fn draw(&self) {
        let state = self.ivars();
        let (film, spots) = (state.film.borrow(), state.spots.borrow());
        let (long, middle) = (self.long(), HIGH / 2.);
        let ink = |share: f64| NSColor::labelColor().colorWithAlphaComponent(share);
        let bar = |[from, to]: [f64; 2], high: f64, round: f64, ink: &NSColor| {
            ink.setFill();
            let on = at(IN + from, middle - high / 2., to - from, high);
            NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(on, round, round).fill();
        };
        bar([-IN, long + IN], LANE, CLIP + IN, &ink(0.08));
        let clips: Vec<_> = film.marks.iter().map(|mark| clip(mark.runs.map(|at| share(at, film.length) * long), long)).collect();
        let grown = f64::from(state.lit.get().get()).clamp(0., 1.);
        // How much the `n`th mark is the picked one, and how much any is.
        let picked = |n: usize| if film.lit == Some(n) { grown } else if state.was.get() == Some(n) { 1. - grown } else { 0. };
        let any = match (state.was.get(), film.lit) {
            (Some(_), Some(_)) => 1.,
            (None, Some(_)) => grown,
            (Some(_), None) => 1. - grown,
            (None, None) => 0.,
        };
        let over = |n: usize| state.over.get().and_then(|over| spots.get(over)).is_some_and(|spot| spot.marks.contains(&n));
        // The longest lie under the others, and the picked one over all.
        let mut order: Vec<usize> = (0..clips.len()).collect();
        let long_of = |n: &usize| (clips[*n][1] - clips[*n][0]).round();
        order.sort_by(|a, b| picked(*a).total_cmp(&picked(*b)).then(long_of(b).total_cmp(&long_of(a))).then(clips[*a][0].total_cmp(&clips[*b][0])));
        for n in order {
            let how = if over(n) { StripState::Hover } else { StripState::Rest };
            let there = if over(n) { 1. } else { 1. - 0.6 * any * (1. - picked(n)) };
            self.clip(clips[n], middle, &state.tokens.strip(film.marks[n].fill, how), there);
        }
        let head = (f64::from(state.at.get().get()) * long).clamp(HEAD / 2., long - HEAD / 2.);
        // The timeline's own.
        bar([head - HEAD / 2., head + HEAD / 2.], HIGH, HEAD / 2., &native_color(state.tokens.colors.accent));
    }
    /// One as it lies on the timeline, with a cut around it.
    fn clip(&self, [from, to]: [f64; 2], middle: f64, material: &pm_design::Strip, there: f64) {
        let on = at(IN + from, middle - DOT / 2., to - from, DOT);
        let body = |by: f64| {
            let on = at(on.origin.x - by, on.origin.y - by, on.size.width + 2. * by, on.size.height + 2. * by);
            NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(on, CLIP + by, CLIP + by)
        };
        let ink = |rgb: u32| native_color_alpha(rgb, there);
        drawn(|| {
            if let Some(context) = NSGraphicsContext::currentContext() {
                context.setCompositingOperation(NSCompositingOperation::DestinationOut);
            }
            NSColor::blackColor().setFill();
            body(1.).fill();
        });
        if let Some(ramp) = NSGradient::initWithStartingColor_endingColor(NSGradient::alloc(), &ink(material.top), &ink(material.bottom)) {
            ramp.drawInBezierPath_angle(&body(0.), 90.);
        }
        let rim = body(-0.25);
        rim.setLineWidth(0.5);
        native_color_alpha(material.ring.0, f64::from(material.ring.1) * there).setStroke();
        rim.stroke();
    }
}
/// Where a change from `from` to `to` lies on a lane `long`: all of it to be
/// seen, however short it is.
fn clip([from, to]: [f64; 2], long: f64) -> [f64; 2] {
    let wide = (to - from).max(DOT).min(long);
    let from = ((from + to - wide) / 2.).clamp(0., long - wide);
    [from, from + wide]
}
/// All of it, from the picture's foot down.
pub(super) struct Bar {
    pub(super) all: Retained<Plain>,
    button: Retained<NSButton>,
    track: Retained<Track>,
}
impl Bar {
    pub(super) fn new(panel: &View, film: &Film, t: &Tokens) -> Self {
        let mtm = panel.mtm();
        let w = WIDE - 2. * INSET;
        let all = Plain::new(at(INSET, 0., w, ROOM + TURN), mtm);
        // Its glass throws a shadow.
        all.setClipsToBounds(false);
        let button = unsafe { NSButton::buttonWithTitle_target_action(ns_string!(""), Some(panel), Some(sel!(play:)), mtm) };
        button.setBezelStyle(NSBezelStyle::Glass);
        button.setBorderShape(NSControlBorderShape::Circle);
        button.setControlSize(NSControlSize::Large);
        button.setImagePosition(NSCellImagePosition::ImageOnly);
        button.setFrame(at(0., ROOM + ((TURN - BUTTON) / 2.).round() + 1., BUTTON, BUTTON));
        all.addSubview(&button);
        let size = f64::from(t.text(pm_design::Text::Caption).size);
        let digits = NSFont::monospacedDigitSystemFontOfSize_weight(size, regular());
        let clock = words(&time(film.length), size, regular(), &panel.quiet(), mtm);
        clock.setFont(Some(&digits));
        clock.setAlignment(NSTextAlignment::Right);
        let long = crate::versions::wide(&clock);
        crate::versions::place(&clock, w - PAD - long, ROOM + 1., TURN, long);
        all.addSubview(&clock);
        let state = TrackState {
            panel: objc2::rc::Weak::new(panel),
            film: RefCell::new(Film { length: film.length, ..Film::default() }),
            spots: RefCell::default(),
            at: Cell::new(Animated::new([share(film.at, film.length) as f32], Spring::SNAP, 0.0005)),
            was: Cell::default(),
            lit: Cell::new(Animated::unit(1.)),
            over: Cell::default(),
            held: Cell::default(),
            tokens: t.clone(),
            clock: clock.clone(),
            still: t.accessibility.reduce_motion,
        };
        let track: Retained<Track> = unsafe { msg_send![super(Track::alloc(mtm).set_ivars(state)), initWithFrame: at(0., UNDER, w, HIGH)] };
        track.setAccessibilityElement(true);
        track.setAccessibilityRole(Some(unsafe { NSAccessibilitySliderRole }));
        track.setAccessibilityLabel(Some(ns_string!("Time")));
        all.addSubview(&track);
        let bar = Self { all, button, track };
        bar.plays(film.plays);
        bar.tell(film, false);
        bar
    }
    fn plays(&self, plays: bool) {
        let says = NSString::from_str(if plays { "Pause" } else { "Play" });
        if self.button.toolTip().is_some_and(|said| said == says) {
            return;
        }
        let image = crate::icons::glyph(if plays { "pause.fill" } else { "play.fill" }).and_then(|glyph| glyph_image(glyph, 13., ""));
        self.button.setImage(image.as_deref());
        self.button.setAccessibilityLabel(Some(&says));
        self.button.setToolTip(Some(&says));
    }
    /// Shows `film`, its playhead on the way to where that has it.
    pub(super) fn tell(&self, film: &Film, glides: bool) {
        let state = self.track.ivars();
        self.plays(film.plays);
        let at = state.film.borrow().at;
        let was = state.film.replace(Film { at, ..film.clone() });
        if (&was.marks, was.length) != (&film.marks, film.length) || state.spots.borrow().is_empty() {
            state.over.take();
            self.track.lay();
        }
        if was.lit != film.lit {
            let mut lit = Animated::unit(0.);
            lit.to(1., if glides && !state.still { grows() } else { Spring::SNAP });
            state.was.set(was.lit.filter(|_| was.marks == film.marks));
            state.lit.set(lit);
            self.track.setNeedsDisplay(true);
        }
        // The hand that has it knows better.
        if state.held.get().is_none_or(|held| !held.scrubs) {
            // Another film's playhead comes from nowhere in this one.
            self.track.stand(film.at, glides && was.length == film.length && !film.plays);
        }
    }
    /// It plays, or has stopped, at `at`.
    pub(super) fn moves(&self, at: f64, plays: bool) {
        let state = self.track.ivars();
        self.plays(plays);
        let there = {
            let mut film = state.film.borrow_mut();
            film.plays = plays;
            // It may be on its way there.
            !plays && (film.at - at).abs() < 1e-3
        };
        if !there && state.held.get().is_none_or(|held| !held.scrubs) {
            self.track.stand(at, false);
        }
    }
    /// Whether something in it still moves.
    pub(super) fn step(&self, dt: f32) -> bool {
        self.track.step(dt)
    }
    pub(super) fn film(&self) -> Film {
        self.track.ivars().film.borrow().clone()
    }
}

/// The film itself, in the picture's place: a layer for either side of it, one
/// over the other. What was drawn last stays on them. Nothing of it is ever
/// hidden, only covered: what is drawn for a layer that is hidden is lost.
pub(super) struct Screen {
    all: Retained<Plain>,
    stage: Retained<Stage>,
    sides: [Retained<CALayer>; 2],
    seen: Cell<usize>,
    ratio: f64,
}
impl Screen {
    fn new(panel: &View, layers: [&metal::MetalLayer; 2], ratio: f64) -> Self {
        let mtm = panel.mtm();
        let (size, _) = stands(&panel.ivars().spec.borrow());
        let all = Plain::new(at(INSET, panel.top(), size.width, size.height), mtm);
        round(&all, ROUND);
        all.addSubview(&filled_box(mtm, all.bounds(), &panel.behind()));
        let (stage, root) = Stage::new(all.bounds(), mtm);
        all.addSubview(&stage);
        let scale = panel.window().map_or(2., |window| window.backingScaleFactor());
        let on = fitted(ratio, size);
        let sides = layers.map(|layer| {
            use foreign_types::ForeignType;
            // SAFETY: a CAMetalLayer is a CALayer.
            let own = unsafe { Retained::retain(layer.as_ptr().cast::<CALayer>()) }.expect("a layer");
            still(|| {
                own.setFrame(on);
                own.setContentsScale(scale);
                let pixels = NSSize::new((on.size.width * scale).round(), (on.size.height * scale).round());
                let _: () = unsafe { msg_send![&own, setDrawableSize: pixels] };
                root.addSublayer(&own);
            });
            own
        });
        Self { all, stage, sides, seen: Cell::default(), ratio }
    }
    fn shows(&self, side: usize) {
        self.seen.set(side);
        still(|| {
            for (n, layer) in self.sides.iter().enumerate() {
                layer.setZPosition(if n == side { 1. } else { 0. });
            }
        });
    }
    /// The one that is seen, to be shown elsewhere, in a place of about `shape`.
    pub(super) fn leave(self, shape: f64) -> Option<Retained<CALayer>> {
        self.all.removeFromSuperview();
        let side = self.sides.into_iter().nth(self.seen.get())?;
        still(|| side.setZPosition(0.));
        if (self.ratio / shape - 1.).abs() >= 0.02 {
            side.setContentsGravity(unsafe { kCAGravityResizeAspect });
        }
        Some(side)
    }
}
impl View {
    /// Has what plays the picture stand under the one that is there.
    pub(super) fn play_over(&self) {
        let state = self.ivars();
        let (spec, t, parts) = (state.spec.borrow(), state.tokens.borrow(), state.parts.borrow());
        let picture = parts.as_ref().and_then(|parts| parts.picture.as_ref()).map(|picture| picture.frame());
        let (Some(film), Some(on)) = (&spec.film, picture) else {
            state.bar.take().inspect(|bar| bar.all.removeFromSuperview());
            state.screen.take().inspect(|screen| screen.all.removeFromSuperview());
            state.coming.take().inspect(|screen| screen.all.removeFromSuperview());
            return;
        };
        if !film.live {
            state.screen.take().inspect(|screen| screen.all.removeFromSuperview());
        }
        let away = |view: &NSView| unsafe { view.superview() }.is_none();
        if let Some(screen) = &*state.screen.borrow() {
            // It lies on the picture, which says what isn't seen of it.
            screen.all.setToolTip(parts.as_ref().and_then(|parts| parts.picture.as_ref()?.toolTip()).as_deref());
            if away(&screen.all) {
                state.page.addSubview(&screen.all);
            }
        }
        // Under all that is there, until there is something of it to be seen.
        if let Some(screen) = &*state.coming.borrow() {
            state.page.addSubview_positioned_relativeTo(&screen.all, NSWindowOrderingMode::Below, None);
        }
        let y = on.origin.y + on.size.height;
        let mut bar = state.bar.borrow_mut();
        let fresh = bar.is_none();
        let bar = bar.get_or_insert_with(|| Bar::new(self, film, &t));
        let place = NSPoint::new(INSET, y);
        if away(&bar.all) {
            bar.all.setFrameOrigin(place);
        } else if bar.all.frame().origin != place {
            NSAnimationContext::beginGrouping();
            NSAnimationContext::currentContext().setDuration(if t.accessibility.reduce_motion { 0. } else { t.motion.exit });
            let going: Retained<Plain> = unsafe { msg_send![&bar.all, animator] };
            going.setFrameOrigin(place);
            NSAnimationContext::endGrouping();
        }
        // Over all that is there by now, but for what turns the picture.
        match parts.as_ref().and_then(|parts| parts.toggle.as_ref()) {
            Some(toggle) => state.page.addSubview_positioned_relativeTo(&bar.all, NSWindowOrderingMode::Below, Some(toggle)),
            None => state.page.addSubview(&bar.all),
        }
        if fresh {
            if !state.into.get().moving() {
                come_up(&bar.all, &t);
            }
            return;
        }
        bar.tell(film, true);
        if let Some(morph) = self.morph() {
            morph.run();
        }
    }
    pub(super) fn play_or_pause(&self) {
        let bar = self.ivars().bar.borrow();
        let Some(bar) = &*bar else { return };
        let film = bar.film();
        // It answers at once: the film may have to be read first.
        bar.moves(film.at, !film.plays);
        if film.plays {
            self.send("pause", 0);
        } else {
            self.say("play", serde_json::json!({ "at": film.at, "after": self.ivars().after.get() }));
        }
    }
}
impl Host {
    fn page_of_film(&self) -> Option<&View> {
        self.sync_panel.as_ref().filter(|panel| panel.is_open()).map(|panel| &*panel.view).filter(|view| !view.lists())
    }
    /// Has a film's two sides be drawn where the open page's picture is, not
    /// seen yet: the view they are in.
    pub fn film_layers(&self, layers: [&metal::MetalLayer; 2], ratio: f64) -> Option<Retained<NSView>> {
        let view = self.page_of_film()?;
        let screen = Screen::new(view, layers, ratio);
        let stage = Retained::into_super(screen.stage.clone());
        if let Some(old) = view.ivars().coming.replace(Some(screen)) {
            old.all.removeFromSuperview();
        }
        view.play_over();
        Some(stage)
    }
    /// The window it is seen in.
    pub fn film_window(&self) -> Option<Retained<NSWindow>> {
        self.page_of_film()?.window()
    }
    /// Shows one side of the film that was put there last.
    pub fn film_shows(&self, side: usize) {
        let Some(state) = self.page_of_film().map(|view| view.ivars()) else { return };
        if let Some(new) = state.coming.take() {
            new.shows(side);
            let bar = state.bar.borrow();
            state.page.addSubview_positioned_relativeTo(&new.all, NSWindowOrderingMode::Below, bar.as_ref().map(|bar| -> &NSView { &bar.all }));
            if let Some(old) = state.screen.replace(Some(new)) {
                old.all.removeFromSuperview();
            }
        } else if let Some(screen) = &*state.screen.borrow() {
            screen.shows(side);
        }
    }
    /// The film is at `at` by now.
    pub fn film_moves(&self, at: f64, plays: bool) {
        let Some(view) = self.page_of_film() else { return };
        if let Some(bar) = &*view.ivars().bar.borrow() {
            bar.moves(at, plays);
        }
    }
}

/// Presses what plays a picture as a person does, on a page with three
/// changes of which the last two stand close together: what it asked for, and
/// what the bar says after the last of it.
pub fn play_changes(mtm: MainThreadMarker) -> (Vec<serde_json::Value>, String) {
    let row = |n: usize| Row { icon: "textformat".into(), name: format!("Title {n}"), detail: "Moved".into() };
    let mark = |n: usize, at: f64| Mark { at, runs: [at, at + 1.], name: format!("Title {n}"), fill: 0 };
    let film = Film { length: 10., at: 2., marks: vec![mark(0, 2.), mark(1, 8.), mark(2, 8.1)], lit: Some(0), ..Film::default() };
    let sides = ["Main", "Red Titles"].map(|caption| Side { caption: caption.into(), ..Side::default() }).to_vec();
    let groups = vec![Group { rows: (0..3).map(row).collect(), ..Group::default() }];
    let spec = Spec { kind: Kind::Branches, title: "Red Titles".into(), sides, groups, film: Some(film.clone()), ..Spec::default() };
    let mut tokens = crate::scale().clone();
    tokens.accessibility.reduce_motion = true;
    let (sender, sent) = async_channel::unbounded();
    let view = View::of(&spec, 600., &tokens, sender, mtm);
    let track = view.ivars().bar.borrow().as_ref().expect("the bar").track.clone();
    let press = |from: f64, to: f64| {
        let event = |kind, at: f64| {
            let on = track.convertPoint_toView(NSPoint::new(IN + at / 10. * track.long(), HIGH / 2.), None);
            NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
                kind, on, NSEventModifierFlags::empty(), 0., 0, None, 0, 1, 1.,
            ).expect("an event")
        };
        track.mouseDown(&event(NSEventType::LeftMouseDown, from));
        if from != to {
            track.mouseDragged(&event(NSEventType::LeftMouseDragged, to));
        }
        track.mouseUp(&event(NSEventType::LeftMouseUp, to));
    };
    let space = NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
        NSEventType::KeyDown, NSPoint::ZERO, NSEventModifierFlags::empty(), 0., 0, None, ns_string!(" "), ns_string!(" "), false, 49,
    ).expect("an event");
    view.keyDown(&space);
    view.keyDown(&space);
    press(5., 6.);
    press(8., 8.);
    view.change(Spec { film: Some(Film { lit: Some(1), at: 8., live: true, ..film.clone() }), lit: Some(1), ..spec });
    press(8., 8.);
    view.turn(false);
    let round = |value: serde_json::Value| match value["at"].as_f64() {
        Some(at) => serde_json::json!([(at * 10.).round() / 10., value["after"]]),
        None => value,
    };
    let sent = std::iter::from_fn(|| sent.try_recv().ok()).map(|command| serde_json::json!([command.args[0], round(command.args[1].clone())])).collect();
    let says = track.accessibilityValue().and_then(|value| value.downcast::<NSString>().ok()).map(|value| value.to_string());
    (sent, says.unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mark(at: f64) -> Mark {
        Mark { at, runs: [at, at + 1.], name: format!("Title {at}"), fill: 0 }
    }
    #[test]
    fn marks_at_one_place_are_one_that_names_them_all() {
        let marks = [mark(5.), mark(0.), mark(5.1), mark(10.)];
        let all = spots(&marks, 10., 200.);
        assert_eq!(all.iter().map(|spot| spot.marks.clone()).collect::<Vec<_>>(), [vec![1], vec![0, 2], vec![3]]);
        assert_eq!((all[0].x, all[1].x, all[2].x), (0., 100., 200.));
        assert_eq!(all[1].says(&marks), "Title 5\nTitle 5.1");
        // Pressed again it goes on to the next that is there.
        assert_eq!((all[1].next(None), all[1].next(Some(0)), all[1].next(Some(2)), all[1].next(Some(3))), (0, 2, 0, 0));
    }
    #[test]
    fn a_change_lies_where_it_is_and_the_shortest_is_a_dot() {
        assert_eq!([[50., 90.], [50., 50.], [0., 1.], [199., 200.], [0., 200.]].map(|runs| clip(runs, 200.)), [[50., 90.], [45., 55.], [0., 10.], [190., 200.], [0., 200.]]);
    }
    #[test]
    fn a_row_of_many_stays_a_row() {
        let marks: Vec<_> = (0..128).map(|n| mark(f64::from(n))).collect();
        let all = spots(&marks, 128., 256.);
        assert_eq!(all.len(), 26);
        assert!(all.windows(2).all(|two| two[1].x - two[0].x >= CLOSE));
        let one = spots(&marks, 100_000., 200.);
        assert_eq!(one[0].says(&marks).lines().last(), Some("and 123 more"));
        assert!(spots(&marks[..1], 0., 200.)[0].x == 0., "a film of no length");
    }
    #[test]
    fn a_time_reads_as_a_clock_does() {
        assert_eq!([0., 7.9, 67., 3727.].map(time), ["0:00", "0:07", "1:07", "1:02:07"]);
    }
}
