//! The branches, or the project's versions: a list of what each looks like,
//! and one of them once it is pressed. Its small picture becomes
//! the large one then, and goes back into its row: one page, seen from
//! further off or from close by.
use super::{super::{morph::between, versions::{say, wide}}, *};
use crate::rolling::{Lead, Rolling};
use objc2_quartz_core::{CALayer, kCAFilterTrilinear, kCAGravityResize, kCAGravityResizeAspect};

const ENTRY: f64 = 52.;
const SMALL: NSSize = NSSize::new(64., 36.);
/// Where every name begins, in the list and over one of it.
const NAME: f64 = INSET + PAD + SMALL.width + 10.;
/// Where what stands at a row's end ends, before its mark.
const END: f64 = WIDE - INSET - PAD - 13. - 8.;
/// What stands there leaves the name the most of the row.
const ASIDE: f64 = 120.;
/// How round what stands `PAD` within a row is.
const WITHIN: f64 = ROUND - PAD;
/// Under a small picture's name and over it: two lines, close together.
const LINES: [f64; 2] = [18., 16.];

/// A row; there is nothing in it until it is looked at.
#[derive(Default)]
struct Entry {
    y: f64,
    made: bool,
    picture: Option<Retained<Plain>>,
    press: Option<Retained<Press>>,
    /// Its name, and what is said of it.
    lines: Option<[Retained<NSTextField>; 2]>,
    /// What stands at its end.
    aside: Option<Retained<NSTextField>>,
}
pub(super) struct List {
    pub(super) scroll: Retained<NSScrollView>,
    /// The entries, and last the row that is none.
    rows: RefCell<Vec<Entry>>,
    /// How high the panel is with it.
    pub(super) high: f64,
    /// What it was made of.
    of: Spec,
}
/// Which edge of the picture something keeps to on the way.
#[derive(Clone, Copy)]
enum Edge {
    Over,
    Under,
    /// The panel's own last edge.
    Last,
}
/// The picture on its way out of the list's row, or back into it. While it is
/// on its way it is one layer that is placed anew each frame, and the views it
/// is in the row and on the page aren't seen: nothing has to be laid out, and
/// nothing else can say where it is. What is over it and under it in the list
/// makes room, and what is under it on the page comes along. The words of the
/// row and of the bar never move: the ones go where they are, and what stands
/// first in the list becomes the bar's, letter by letter.
pub(super) struct Flight {
    /// None where the page shows clips to choose from.
    picture: Option<Lifted>,
    /// What moves, where it belongs, and by what.
    page: Vec<(Retained<NSView>, NSPoint, Edge)>,
    list: Vec<(Retained<NSView>, NSPoint, Edge)>,
    /// The row's words and all over them, and how far on they are gone: the
    /// words before the picture is over them, the rest before the bar is there.
    first: Vec<(Retained<NSView>, f64)>,
    /// The bar's name and buttons.
    bar: Vec<Retained<NSView>>,
    title: Option<Title>,
    /// Whether the page's changes end where they are shown to, or go on.
    all: bool,
}
/// The bar's two lines on the way, which stand for its labels and those of the
/// first row.
struct Title {
    lines: [Rolling; 2],
    page: [Retained<NSTextField>; 2],
    row: Option<[Retained<NSTextField>; 2]>,
    /// Whether they say what the page does by now.
    paged: Cell<bool>,
    made: std::time::Instant,
}
struct Lifted {
    /// The page's own, which is there again once this is.
    view: Retained<NSView>,
    to: NSRect,
    round: f64,
    stage: Retained<Stage>,
    clip: Retained<CALayer>,
    /// What is drawn in it: the page's, and on it the row's where that is
    /// another one. It is that when it is small.
    large: Retained<CALayer>,
    small: Option<Retained<CALayer>>,
}
define_class!(
    /// Where a layer is on its way; the pointer goes through it.
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "PMSyncPanelStage"]
    pub(super) struct Stage;
    impl Stage {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }
        #[unsafe(method(hitTest:))]
        fn hit_test(&self, _: NSPoint) -> *mut NSView {
            std::ptr::null_mut()
        }
    }
);
impl Stage {
    pub(super) fn new(frame: NSRect, mtm: MainThreadMarker) -> (Retained<Self>, Retained<CALayer>) {
        let this: Retained<Self> = unsafe { msg_send![super(Self::alloc(mtm).set_ivars(())), initWithFrame: frame] };
        let root = CALayer::new();
        this.setLayer(Some(&root));
        this.setWantsLayer(true);
        (this, root)
    }
}
/// `picture` as it fills a place of about `shape`, width over height.
fn drawn_in(picture: &Picture, shape: f64) -> Option<Retained<CALayer>> {
    let image = image(picture)?;
    let layer = CALayer::new();
    // SAFETY: a layer draws an image; the others are the framework's constants.
    unsafe {
        layer.setContents(Some(&image));
        let near = picture.ratio().is_none_or(|own| (own / shape - 1.).abs() < 0.02);
        layer.setContentsGravity(if near { kCAGravityResize } else { kCAGravityResizeAspect });
        layer.setMinificationFilter(kCAFilterTrilinear);
    }
    Some(layer)
}
/// What the list is made of, but for the words and pictures put in it.
fn says(spec: &Spec) -> (Vec<crate::versions::Entry>, Option<String>, Option<usize>) {
    let bare = |entry: &crate::versions::Entry| crate::versions::Entry {
        heading: entry.heading.clone(),
        current: entry.current,
        ..Default::default()
    };
    (spec.entries.iter().map(bare).collect(), spec.more.clone(), spec.naming)
}
/// A row as it is read out.
fn spoken(entry: &crate::versions::Entry) -> String {
    let here = if entry.current { ", open" } else { "" };
    let aside = if entry.aside.is_empty() { String::new() } else { format!(", {}", entry.aside) };
    format!("{}{here}, {}{aside}", entry.name, entry.about)
}

/// How far a row's lines may go before its `aside`.
fn before(aside: Option<&NSTextField>) -> f64 {
    END - aside.map_or(0., |aside| long(aside).min(ASIDE) + 10.)
}
fn set(view: &NSView, x: f64, y: f64) {
    view.setFrameOrigin(NSPoint::new(x, y));
}
/// Where the first of a row's two lines begins, `high` as it is.
fn first(high: f64) -> f64 {
    ((high - LINES[0] - LINES[1]) / 2.).floor()
}

impl View {
    /// The list is what one looks at.
    pub(super) fn lists(&self) -> bool {
        self.ivars().list.borrow().is_some() && self.ivars().into.get().target[0] == 0.
    }
    /// What stands for the one on the page in the list.
    pub(super) fn small(&self) -> Option<Picture> {
        let spec = self.ivars().spec.borrow();
        spec.entries.get(spec.at)?.picture.clone()
    }
    /// Shows `spec`: the list, or the one of them that is picked.
    pub(super) fn show(&self, spec: Spec) {
        let state = self.ivars();
        if !spec.kind.listed() {
            state.asked.replace(spec.clone());
            return self.change(spec);
        }
        let (was, one) = (state.asked.replace(spec.clone()), !spec.title.is_empty());
        // What is being written stays as it is.
        let written = was.naming.is_some() && was.naming == spec.naming;
        if was.naming.is_some() && !written {
            state.field.take();
            if let Some(window) = self.window() {
                window.makeFirstResponder(Some(self));
            }
        }
        // What comes on the way waits for the picture to be there.
        if !written && !(state.into.get().moving() && was.naming == spec.naming) {
            self.list_again();
        }
        if one {
            let same = !self.lists() && state.spec.borrow().at == spec.at && state.parts.borrow().is_some();
            if same {
                if !written && !state.into.get().moving() {
                    self.change(spec);
                }
            } else {
                self.land();
                state.ahead.take();
                state.after.set(true);
                state.parts.replace(None);
                state.bar.take();
                state.screen.take();
                state.coming.take();
                state.spec.replace(spec);
                self.build();
            }
        }
        let to = if one { 1. } else { 0. };
        let mut into = state.into.get();
        if into.target[0] != to {
            let still = state.tokens.borrow().accessibility.reduce_motion;
            into.to(to, if still { pm_design::motion::Spring::SNAP } else { turns() });
            state.into.set(into);
            state.cursor.take();
        }
        self.cross();
        if let Some(morph) = self.morph() {
            if !into.moving() {
                morph.fit(self.high());
            }
            morph.run();
        }
        self.write_name();
    }
    /// Has the list say what was asked for last: only its words and pictures
    /// are put in where only those are others.
    fn list_again(&self) {
        let state = self.ivars();
        let asked = state.asked.borrow().clone();
        {
            let mut list = state.list.borrow_mut();
            if let Some(list) = list.as_mut().filter(|list| says(&list.of) == says(&asked)) {
                for ((row, entry), was) in list.rows.borrow_mut().iter_mut().zip(&asked.entries).zip(&list.of.entries) {
                    if (&entry.name, &entry.about) != (&was.name, &was.about)
                        && let (Some(lines), Some(press)) = (&row.lines, &row.press)
                    {
                        say(&lines[0], &entry.name);
                        say(&lines[1], &entry.about);
                        press.setAccessibilityLabel(Some(&NSString::from_str(&spoken(entry))));
                    }
                    if entry.aside != was.aside
                        && let (Some(lines), Some(press)) = (&row.lines, &row.press)
                    {
                        let t = state.tokens.borrow();
                        if let Some(old) = row.aside.take() {
                            old.removeFromSuperview();
                        }
                        row.aside = self.aside(&entry.aside, row.y, &t);
                        if let (Some(aside), Some(on)) = (&row.aside, unsafe { press.superview() }) {
                            on.addSubview_positioned_relativeTo(aside, NSWindowOrderingMode::Below, Some(press));
                            if was.aside.is_empty() {
                                come_up(aside, &t);
                            }
                        }
                        let right = before(row.aside.as_deref());
                        line_of(&lines[0], NAME, row.y + first(ENTRY), LINES[0], right - NAME);
                        line_of(&lines[1], NAME, row.y + first(ENTRY) + LINES[0], LINES[1], right - NAME);
                        press.setAccessibilityLabel(Some(&NSString::from_str(&spoken(entry))));
                    }
                    let Some(picture) = entry.picture.as_ref().filter(|_| entry.picture != was.picture) else { continue };
                    if let (Some(frame), Some(view)) = (&row.picture, self.drawn(picture, SMALL)) {
                        let old = frame.subviews().iter().skip(1).collect::<Vec<_>>();
                        frame.addSubview(&view);
                        if old.is_empty() {
                            come_up(&view, &state.tokens.borrow());
                        }
                        old.iter().for_each(|old| old.removeFromSuperview());
                    }
                }
                list.of = asked;
                return;
            }
        }
        self.build_list();
    }
    /// Makes the list anew, where it was scrolled to.
    pub(super) fn build_list(&self) {
        let (mtm, state) = (self.mtm(), self.ivars());
        let (spec, t) = (state.asked.borrow().clone(), state.tokens.borrow().clone());
        self.land();
        let old = state.list.take();
        let kept = old.map(|old| {
            old.scroll.removeFromSuperview();
            old.scroll.contentView().bounds().origin
        });
        let all = Plain::new(at(0., 0., WIDE, 1.), mtm);
        let mut y = INSET;
        let mut rows = vec![];
        for entry in &spec.entries {
            if let Some(heading) = &entry.heading {
                let label = self.heading(heading, &t);
                set(&label, 0., y);
                all.addSubview(&label);
                y += HEADING;
            }
            rows.push(Entry { y, ..Entry::default() });
            y += ENTRY;
        }
        if let Some(more) = &spec.more {
            rows.push(self.new_one(&all, more, y, &spec, &t));
            y += ENTRY;
        }
        y += INSET;
        let high = y.min(state.most);
        all.setFrameSize(NSSize::new(WIDE, y));
        let scroll = NSScrollView::initWithFrame(NSScrollView::alloc(mtm), at(0., 0., WIDE, high));
        scroll.setDrawsBackground(false);
        scroll.setAutohidesScrollers(true);
        scroll.setScrollerStyle(NSScrollerStyle::Overlay);
        scroll.setHasVerticalScroller(y > high + 0.5);
        scroll.setVerticalScrollElasticity(NSScrollElasticity::None);
        scroll.setDocumentView(Some(&all));
        let clip = scroll.contentView();
        clip.setPostsBoundsChangedNotifications(true);
        unsafe {
            NSNotificationCenter::defaultCenter().addObserver_selector_name_object(self, sel!(scrolled:), Some(NSViewBoundsDidChangeNotification), Some(&clip));
        }
        self.addSubview_positioned_relativeTo(&scroll, NSWindowOrderingMode::Below, Some(&state.page));
        if let Some(kept) = kept {
            all.scrollPoint(kept);
        }
        let last = rows.last().map(|row| row.y);
        if let Some(y) = last.filter(|_| spec.naming == Some(spec.entries.len())) {
            all.scrollRectToVisible(at(0., y, WIDE, ENTRY + INSET));
        }
        soft_ends(&scroll, 20.);
        *state.list.borrow_mut() = Some(List { scroll, rows: RefCell::new(rows), high, of: spec });
        self.make_rows();
        self.point(0);
    }
    /// Makes those that show and the next ones: a history is long, and a press
    /// doesn't wait for all of it.
    pub(super) fn make_rows(&self) {
        /// How many more, over and under.
        const MORE: f64 = 4. * ENTRY;
        let state = self.ivars();
        let list = state.list.borrow();
        let Some(list) = &*list else { return };
        let (Some(all), Ok(mut rows)) = (list.scroll.documentView().and_then(|all| all.downcast::<Plain>().ok()), list.rows.try_borrow_mut()) else { return };
        let from = list.scroll.contentView().bounds().origin.y;
        let shows = from - MORE - ENTRY..from + list.high + MORE;
        let t = state.tokens.borrow().clone();
        for (n, (row, entry)) in rows.iter_mut().zip(&list.of.entries).enumerate() {
            if !row.made && shows.contains(&row.y) {
                *row = self.entry(&all, n, entry, row.y, &list.of, &t);
            }
        }
    }
    pub(super) fn rows_made(&self) -> usize {
        self.ivars().list.borrow().as_ref().map_or(0, |list| list.rows.borrow().iter().filter(|row| row.made).count())
    }
    /// The `n`th row, once it is made.
    pub(super) fn row(&self, n: usize) -> Option<Retained<Press>> {
        self.ivars().list.borrow().as_ref()?.rows.borrow().get(n)?.press.clone()
    }
    /// A place for a picture as the list has them.
    fn frame(&self, y: f64) -> Retained<Plain> {
        let frame = Plain::new(at(INSET + PAD, y + (ENTRY - SMALL.height) / 2., SMALL.width, SMALL.height), self.mtm());
        round(&frame, WITHIN);
        // Of the ink, so that it shows on dark glass as well.
        let ink = native_color(self.ivars().tokens.borrow().colors.text).colorWithAlphaComponent(0.07);
        frame.addSubview(&filled_box(self.mtm(), frame.bounds(), &ink));
        frame
    }
    /// A row's ground, and the press over all of it once its words are there.
    fn ground_of(&self, on: &Plain, y: f64, tag: usize, action: objc2::runtime::Sel, says: &str, t: &Tokens) -> Retained<Press> {
        let frame = at(INSET, y, WIDE - 2. * INSET, ENTRY);
        let under = ground(frame, ROUND, self.mtm());
        on.addSubview(&under);
        let press = Press::new(self, frame, tag, action, says);
        *press.ivars().under.borrow_mut() = Some((under, native_color(t.colors.text)));
        press.show();
        press
    }
    /// The two lines of a row; `room` is how far they may go.
    fn lines(&self, [name, about]: [&str; 2], x: f64, y: f64, right: f64, t: &Tokens) -> [Retained<NSTextField>; 2] {
        let name = words(name, t.typography.body.into(), unsafe { NSFontWeightMedium }, &NSColor::labelColor(), self.mtm());
        let about = words(about, t.text(pm_design::Text::Caption).size.into(), regular(), &self.quiet(), self.mtm());
        line_of(&name, x, y, LINES[0], right - x);
        line_of(&about, x, y + LINES[0], LINES[1], right - x);
        [name, about]
    }
    fn entry(&self, on: &Plain, n: usize, entry: &crate::versions::Entry, y: f64, spec: &Spec, t: &Tokens) -> Entry {
        let mtm = self.mtm();
        let press = self.ground_of(on, y, n, sel!(pick:), &spoken(entry), t);
        let frame = self.frame(y);
        if let Some(view) = entry.picture.as_ref().and_then(|picture| self.drawn(picture, SMALL)) {
            frame.addSubview(&view);
        }
        on.addSubview(&frame);
        let right = WIDE - INSET - PAD;
        // The one that is open says so where the others lead on.
        let (mark, side) = if entry.current { ("checkmark", 13.) } else { ("chevron.right", 10.) };
        let ink = if entry.current { NSColor::labelColor() } else { NSColor::tertiaryLabelColor() };
        let end = glyph(mark, side, &ink, mtm);
        end.setFrame(at(right - 6. - side / 2., y + (ENTRY - side) / 2., side, side));
        on.addSubview(&end);
        let written = spec.naming == Some(n) && spec.title.is_empty();
        let aside = if written { None } else { self.aside(&entry.aside, y, t) };
        if let Some(aside) = &aside {
            on.addSubview(aside);
        }
        let right = before(aside.as_deref());
        let [name, about] = self.lines([&entry.name, &entry.about], NAME, y + first(ENTRY), right, t);
        on.addSubview(&about);
        on.addSubview(&press);
        if written {
            self.field(on, &entry.name, spec.kind.names(), (NAME, y), WIDE - INSET - PAD, t);
            return Entry { y, made: true, picture: Some(frame), press: None, lines: None, aside };
        }
        on.addSubview(&name);
        Entry { y, made: true, picture: Some(frame), press: Some(press), lines: Some([name, about]), aside }
    }
    /// What stands at the end of the row at `y`, unless that is nothing.
    fn aside(&self, says: &str, y: f64, t: &Tokens) -> Option<Retained<NSTextField>> {
        let aside = words(says, t.text(pm_design::Text::Caption).size.into(), regular(), &self.quiet(), self.mtm());
        let w = long(&aside).min(ASIDE);
        line_of(&aside, END - w, y, ENTRY, w);
        (!says.is_empty()).then_some(aside)
    }
    /// The last row: a place that is still empty, or the way to other versions.
    fn new_one(&self, on: &Plain, more: &str, y: f64, spec: &Spec, t: &Tokens) -> Entry {
        let mtm = self.mtm();
        // "New Branch from Main…" says both of its lines.
        let (name, from) = more.trim_end_matches('…').split_once(" from ").unwrap_or((more, ""));
        let press = self.ground_of(on, y, 0, sel!(more:), more, t);
        let frame = self.frame(y);
        let (icon, side) = if spec.kind == Kind::History { ("square.stack.3d.up", 16.) } else { ("plus", 13.) };
        let icon = glyph(icon, side, &self.quiet(), mtm);
        icon.setFrame(at((SMALL.width - side) / 2., (SMALL.height - side) / 2., side, side));
        frame.addSubview(&icon);
        on.addSubview(&frame);
        let from = if from.is_empty() { String::new() } else { format!("From {from}") };
        let [name, about] = self.lines([name, &from], NAME, y + first(ENTRY), WIDE - INSET - PAD, t);
        if spec.naming == Some(spec.entries.len()) {
            self.field(on, "", "Create", (NAME, y), WIDE - INSET - PAD, t);
            return Entry { y, made: true, ..Entry::default() };
        }
        if from.is_empty() {
            line_of(&name, NAME, y, ENTRY, WIDE - INSET - PAD - NAME);
        }
        on.addSubview(&name);
        on.addSubview(&about);
        on.addSubview(&press);
        Entry { y, made: true, press: Some(press), ..Entry::default() }
    }
    /// The field a name is written in, where the name stands in the row at `y`,
    /// and up to `right` the button that says it is done. Return does that too, and Escape leaves it.
    fn field(&self, on: &NSView, name: &str, does: &str, (x, y): (f64, f64), right: f64, t: &Tokens) {
        let mtm = self.mtm();
        // Its ground begins where the name did, and its words within that.
        let (high, clear) = (30., 12.);
        let x = x + clear - 2.;
        let done = unsafe { NSButton::buttonWithTitle_target_action(&NSString::from_str(does), Some(self), Some(sel!(name:)), mtm) };
        done.setControlSize(NSControlSize::Large);
        done.setBorderShape(NSControlBorderShape::Capsule);
        done.setFont(Some(&NSFont::systemFontOfSize_weight(t.typography.body.into(), unsafe { NSFontWeightMedium })));
        done.setBezelColor(Some(&native_color(t.colors.accent)));
        let w = wide(&done);
        place(&done, right - w, y, ENTRY, w);
        let ground = ground(at(x - clear, y + (ENTRY - high) / 2., right - w - 8. - x + clear, high), high / 2., mtm);
        // Over the lines of the row, which it stands for.
        ground.setFillColor(&native_color(t.colors.floating));
        let edge = self::ground(ground.frame(), high / 2., mtm);
        edge.setFillColor(&native_color(t.colors.text).colorWithAlphaComponent(0.07));
        let field = NSTextField::new(mtm);
        field.setBezeled(false);
        field.setBordered(false);
        field.setDrawsBackground(false);
        field.setTextColor(Some(&NSColor::labelColor()));
        field.setFont(Some(&NSFont::systemFontOfSize_weight(t.typography.body.into(), unsafe { NSFontWeightMedium })));
        field.setStringValue(&NSString::from_str(name));
        field.setFocusRingType(NSFocusRingType::None);
        field.setPlaceholderString(Some(ns_string!("Name")));
        field.setAccessibilityLabel(Some(ns_string!("Name")));
        if let Some(cell) = field.cell() {
            cell.setScrollable(true);
            cell.setUsesSingleLineMode(true);
        }
        unsafe { field.setDelegate(Some(ProtocolObject::from_ref(self))) };
        let words = ground.frame();
        place(&field, x - 2., y, ENTRY, words.origin.x + words.size.width - x - clear + 4.);
        for view in [&*ground as &NSView, &edge, &field, &done] {
            on.addSubview(view);
        }
        *self.ivars().field.borrow_mut() = Some(field);
    }
    /// Has the name that is to be written written, all of it picked.
    pub(super) fn write_name(&self) {
        let field = self.ivars().field.borrow().clone();
        let (Some(field), Some(window)) = (field, self.window()) else { return };
        if field.currentEditor().is_none() {
            window.makeKeyWindow();
            window.makeFirstResponder(Some(&field));
        }
    }
    /// What was written.
    pub(super) fn named(&self) {
        let name = self.ivars().field.borrow().as_ref().map(|field| field.stringValue().to_string());
        if let Some(name) = name {
            self.say("named", name.into());
        }
    }
    /// Has the arrows go `by` rows on in the list.
    pub(super) fn point(&self, by: isize) {
        let state = self.ivars();
        let list = state.list.borrow();
        let Some(list) = &*list else { return };
        let last = list.of.entries.len().saturating_sub(1);
        if by != 0 {
            let next = match state.cursor.get() {
                Some(at) => at.saturating_add_signed(by).min(last),
                None if by > 0 => 0,
                None => last,
            };
            // There may be none yet.
            let row = list.rows.borrow().get(next).map(|row| row.y);
            let Some(y) = row.filter(|_| !list.of.entries.is_empty()) else { return };
            state.cursor.set(Some(next));
            if let Some(all) = list.scroll.documentView() {
                all.scrollRectToVisible(at(0., y - INSET, WIDE, ENTRY + 2. * INSET));
            }
        }
        for (n, row) in list.rows.borrow().iter().enumerate() {
            if let Some(press) = &row.press {
                press.light(state.cursor.get() == Some(n));
            }
        }
    }
    /// Which entry `event` is on.
    pub(super) fn row_at(&self, event: &NSEvent) -> Option<usize> {
        if !self.lists() {
            return None;
        }
        let list = self.ivars().list.borrow();
        let list = list.as_ref()?;
        let y = list.scroll.documentView()?.convertPoint_fromView(event.locationInWindow(), None).y;
        let rows = list.rows.borrow();
        rows.iter().take(list.of.entries.len()).position(|row| (row.y..row.y + ENTRY).contains(&y))
    }

    /// Over one of them: back to the others, whose it is, and its menu.
    pub(super) fn bar(&self, spec: &Spec, t: &Tokens) {
        let (mtm, page) = (self.mtm(), &self.ivars().page);
        let button = |name: &str, points: f64, x: f64, action: objc2::runtime::Sel, says: &str| {
            let view = glyph(name, points, &NSColor::labelColor(), mtm);
            let image = view.image().unwrap_or_else(NSImage::new);
            image.setTemplate(true);
            let button = unsafe { NSButton::buttonWithImage_target_action(&image, Some(self), Some(action), mtm) };
            button.setControlSize(NSControlSize::Large);
            button.setBorderShape(NSControlBorderShape::Circle);
            button.setTag(spec.at as isize);
            button.setAccessibilityLabel(Some(&NSString::from_str(says)));
            button.setToolTip(Some(&NSString::from_str(says)));
            button.setFrame(at(x, INSET + (BAR - ROUND_BUTTON) / 2., ROUND_BUTTON, ROUND_BUTTON));
            page.addSubview(&button);
        };
        button("chevron.left", 12., INSET, sel!(list:), spec.kind.all());
        let mut right = WIDE - INSET;
        if spec.menu {
            button("ellipsis", 14., right - ROUND_BUTTON, sel!(menu:), "More");
            right -= ROUND_BUTTON + 8.;
        }
        // Nobody whose face isn't known leaves an empty square.
        let people: Vec<_> = spec.people.iter().filter(|one| one.avatar != crate::avatar::Avatar::Unknown).cloned().collect();
        let mut x = INSET + ROUND_BUTTON + 10.;
        if !people.is_empty() {
            let faces = self.faces(&people);
            set(&faces, x, INSET + (BAR - FACE) / 2.);
            page.addSubview(&faces);
            x = NAME;
        }
        let [name, note] = self.lines([&spec.title, &spec.note], x, INSET + first(BAR), right, t);
        name.setIdentifier(Some(ns_string!("bar.name")));
        note.setIdentifier(Some(ns_string!("bar.note")));
        page.addSubview(&note);
        page.addSubview(&name);
        if spec.naming == Some(spec.at) {
            name.setHidden(true);
            note.setHidden(true);
            self.field(page, &spec.title, spec.kind.names(), (x, INSET + (BAR - ENTRY) / 2.), right, t);
        }
    }
    /// Said over the changes of one kind.
    fn heading(&self, says: &str, t: &Tokens) -> Retained<Plain> {
        let all = Plain::new(at(0., 0., WIDE, HEADING), self.mtm());
        let label = words(says, t.text(pm_design::Text::Caption).size.into(), unsafe { NSFontWeightMedium }, &self.quiet(), self.mtm());
        label.setAccessibilityElement(true);
        line_of(&label, INSET + PAD, 4., HEADING - 4., WIDE - 2. * (INSET + PAD));
        all.addSubview(&label);
        all
    }
    pub(super) fn kind_of(&self, group: &Group, t: &Tokens) -> Retained<Plain> {
        match &group.heading {
            Some(says) => self.heading(says, t),
            None => Plain::new(at(0., 0., WIDE, 0.), self.mtm()),
        }
    }
    /// What can be done with it, side by side, the likely one last.
    pub(super) fn buttons(&self, spec: &Spec, w: f64, t: &Tokens) -> Option<Retained<NSView>> {
        let mut all = vec![(&spec.other, sel!(other:), Waits::Other), (&spec.button, sel!(go:), Waits::Button)];
        all.retain(|(title, ..)| title.is_some());
        let count = all.len() as f64;
        let each = (w - 8. * (count - 1.)) / count;
        let foot = Plain::new(at(INSET, 0., w, 0.), self.mtm());
        for (n, (title, action, which)) in all.into_iter().enumerate() {
            let (leads, waits) = (which == Waits::Button, spec.waits == which);
            // Pressed too early it shows what it waits for.
            let action = if waits { sel!(undecided:) } else { action };
            let button = self.button(title.as_deref()?, action, leads, spec.held == which, t);
            if let (true, Some(held)) = (waits, button.downcast_ref::<Hold>()) {
                held.at_once();
            }
            if waits {
                button.setAlphaValue(0.45);
                button.setAccessibilityEnabled(false);
                if spec.choices {
                    button.setToolTip(Some(ns_string!("First choose which to keep")));
                }
            }
            if which == Waits::Other && !waits && !spec.other_help.is_empty() {
                button.setToolTip(Some(&NSString::from_str(&spec.other_help)));
            }
            let high = button.fittingSize().height;
            button.setFrame(at(n as f64 * (each + 8.), 0., each, high));
            foot.setFrameSize(NSSize::new(w, high));
            foot.addSubview(&button);
        }
        (count > 0.).then(|| Retained::into_super(foot))
    }
    /// The two to choose from, one over the other, each all of a press.
    pub(super) fn choice(&self, sides: [&Side; 2], size: NSSize, t: &Tokens) -> Retained<Plain> {
        let mtm = self.mtm();
        let all = Plain::new(at(INSET, self.top(), size.width, size.height), mtm);
        let high = option(size);
        let chosen = sides.iter().any(|side| side.kept == Some(true));
        let [mine, theirs] = sides.map(|side| match &side.shown {
            Shown::Strip(strip) => strip.clone(),
            _ => None,
        });
        for (n, (side, other)) in sides.into_iter().zip([&theirs, &mine]).enumerate() {
            let kept = side.kept == Some(true);
            let frame = at(0., n as f64 * (high + BETWEEN), size.width, high);
            let one = Plain::new(frame, mtm);
            round(&one, ROUND);
            one.addSubview(&filled_box(mtm, one.bounds(), &self.behind()));
            let shows = Plain::new(one.bounds(), mtm);
            let mark = glyph(if kept { "checkmark.circle.fill" } else { "choice" }, 16., &*if kept { native_color(t.colors.accent) } else { self.quiet() }, mtm);
            let caption = f64::from(t.text(pm_design::Text::Caption).size);
            let name = words(&side.caption, t.typography.body.into(), unsafe { NSFontWeightMedium }, &NSColor::labelColor(), mtm);
            let note = words(&side.note, caption, regular(), &self.quiet(), mtm);
            if let Shown::Strip(strip) = &side.shown {
                // Its words stand over the clip.
                let (line, tall) = (20., LANE);
                let y = ((high - line - 6. - tall) / 2.).floor();
                mark.setFrame(at(14., y + 2., 16., 16.));
                let called = long(&name).min(size.width - 100.);
                line_of(&name, 38., y, line, called);
                line_of(&note, 38. + called + 6., y, line, size.width - 14. - 44. - called);
                // Both on one baseline.
                let foot = |label: &NSTextField| label.frame().origin.y + label.frame().size.height - label.baselineOffsetFromBottom();
                set(&note, note.frame().origin.x, note.frame().origin.y + foot(&name) - foot(&note));
                shows.addSubview(&lane(strip.clone(), other.clone(), t, at(14., y + line + 6., size.width - 28., tall), mtm));
            } else {
                // The picture, and its words beside it.
                let h = high - 2. * PAD;
                let w = (h * 16. / 9.).round();
                let picture = self.shown(side, NSSize::new(w, h));
                round(&picture, WITHIN);
                set(&picture, PAD, PAD);
                if n == 1 && !matches!(side.shown, Shown::Words(_)) {
                    picture.setIdentifier(Some(ns_string!("branch")));
                }
                shows.addSubview(&picture);
                let x = PAD + w + 12.;
                mark.setFrame(at(x, (high - 16.) / 2., 16., 16.));
                let (x, room) = (x + 24., size.width - x - 24. - 12.);
                let two = !side.note.is_empty();
                line_of(&name, x, if two { first(high) } else { 0. }, if two { LINES[0] } else { high }, room);
                line_of(&note, x, first(high) + LINES[0], LINES[1], room);
            }
            for view in [&*mark as &NSView, &name, &note] {
                shows.addSubview(view);
            }
            // The other one steps back.
            shows.setAlphaValue(if chosen && !kept { 0.45 } else { 1. });
            one.addSubview(&shows);
            let under = ground(one.bounds(), ROUND, mtm);
            one.addSubview(&under);
            if kept {
                one.addSubview(&self.ring(one.bounds(), t));
            }
            let says = if side.note.is_empty() { String::new() } else { format!(": {}", side.note) };
            let press = Press::new(self, one.bounds(), n, sel!(keep:), &format!("Keep {}{says}", side.caption));
            *press.ivars().under.borrow_mut() = Some((under, native_color(t.colors.text)));
            press.show();
            press.setAccessibilitySelected(kept);
            one.addSubview(&press);
            all.addSubview(&one);
        }
        all
    }
    fn ring(&self, frame: NSRect, t: &Tokens) -> Retained<NSBox> {
        let ring = ground(frame, ROUND, self.mtm());
        ring.setBorderWidth(2.);
        ring.setBorderColor(&native_color(t.colors.accent));
        ring
    }
    /// Both are ringed for a moment.
    pub(super) fn point_at_choice(&self) {
        let state = self.ivars();
        let parts = state.parts.borrow();
        let Some(picture) = parts.as_ref().and_then(|parts| parts.picture.as_ref()) else { return };
        if state.spec.borrow().sides.iter().any(|side| side.kept.is_some()) {
            for one in picture.subviews().iter() {
                let ring = self.ring(one.bounds(), &state.tokens.borrow());
                ring.setAlphaValue(0.);
                one.addSubview(&ring);
                go_out(&ring);
            }
        }
    }
    /// Has everything stand where it does this far from the list to the page:
    /// all of it by the one clock, which may go a little too far.
    pub(super) fn cross(&self) {
        let state = self.ivars();
        let into = state.into.get();
        let (way, moves) = (f64::from(into.get()), into.moving());
        if state.list.borrow().is_none() {
            return;
        }
        if let Some(list) = &*state.list.borrow() {
            // The one that is pressed stays so until it is gone.
            let lists = self.lists();
            for press in list.rows.borrow().iter().filter_map(|row| row.press.as_ref()) {
                press.heed(!moves && lists, moves && !lists);
            }
        }
        if !moves {
            self.land();
        } else if state.parts.borrow().as_ref().is_some_and(|parts| parts.flight.is_none()) {
            let flight = self.lift();
            if let Some(parts) = &mut *state.parts.borrow_mut() {
                parts.flight = flight;
            }
        }
        let far = way.clamp(0., 1.);
        let page_high = self.arrange(|section| f64::from(section.open.get().target[0]), false);
        let list = state.list.borrow();
        let Some(list) = &*list else { return };
        list.scroll.setHidden(!moves && way >= 1.);
        list.scroll.setAlphaValue(1. - ease(far, 0., 0.42));
        state.page.setHidden(!moves && way <= 0.);
        let which = self.which();
        let parts = state.parts.borrow();
        let flight = parts.as_ref().and_then(|parts| parts.flight.as_ref());
        let flies = flight.is_some_and(|flight| flight.picture.is_some());
        for (n, row) in list.rows.borrow().iter().enumerate() {
            if let Some(picture) = &row.picture {
                picture.setHidden(n == which && flies);
            }
        }
        let high = between(list.high, page_high, way);
        if moves && let Some(morph) = self.morph() {
            morph.stretch(high);
        }
        // No row is cut off where the panel is higher than the list; it is as
        // high as it will need to be all the way, for it to be laid out once.
        let tall = list.rows.borrow().last().map_or(0., |row| row.y + ENTRY + INSET);
        let shown = if moves && tall <= list.high + 0.5 { page_high.max(list.high) + ENTRY } else { list.high };
        if list.scroll.frame().size.height != shown {
            list.scroll.setFrameSize(NSSize::new(WIDE, shown));
            if let Some(all) = list.scroll.documentView() {
                all.setFrameSize(NSSize::new(WIDE, tall.max(shown)));
            }
            soft_ends(&list.scroll, 20.);
        }
        let there = ease(far, 0.3, 0.75);
        let lifted = flight.and_then(|flight| flight.picture.as_ref());
        for view in state.page.subviews().iter() {
            let picture = lifted.is_some_and(|lifted| std::ptr::eq(&*view, &*lifted.stage as &NSView));
            view.setAlphaValue(if picture { 1. } else { there });
        }
        let rows = list.rows.borrow();
        let (Some(flight), Some(row)) = (flight, rows.get(which)) else { return };
        for (view, gone) in &flight.first {
            view.setAlphaValue(1. - ease(far, 0., *gone));
        }
        for view in &flight.bar {
            view.setAlphaValue(ease(far, 0.12, 0.6));
        }
        if let Some(title) = &flight.title {
            title.head(into.target[0] > 0.5, far);
        }
        let small = at(INSET + PAD, row.y - list.scroll.contentView().bounds().origin.y + (ENTRY - SMALL.height) / 2., SMALL.width, SMALL.height);
        // The changes end over the button, wherever that is by now.
        let ends = || {
            let Some((changes, foot)) = parts.as_ref().and_then(|parts| Some((&parts.list, parts.foot.as_ref()?))) else { return };
            let own = changes.frame();
            let end = foot.frame().origin.y - 6. - own.origin.y + if flight.all { 20. * ease(far, 0.85, 1.) } else { 0. };
            soft_end(changes, end);
        };
        // Where the picture is now, and how far each of its edges is from
        // where it is in the list and on the page.
        let Some(lifted) = lifted else {
            for (view, own, edge) in &flight.page {
                set(view, own.x, own.y + if matches!(edge, Edge::Last) { high - page_high } else { 0. });
            }
            ends();
            return;
        };
        let (to, round) = (&lifted.to, lifted.round);
        let now = at(
            between(small.origin.x, to.origin.x, way),
            between(small.origin.y, to.origin.y, way),
            between(small.size.width, to.size.width, way),
            between(small.size.height, to.size.height, way),
        );
        let end = |one: &NSRect| one.origin.y + one.size.height;
        for (all, from) in [(&flight.page, to), (&flight.list, &small)] {
            for (view, own, edge) in all {
                let by = match edge {
                    Edge::Over => now.origin.y - from.origin.y,
                    Edge::Under => end(&now) - end(from),
                    Edge::Last => high - page_high,
                };
                set(view, own.x, own.y + by);
            }
        }
        ends();
        still(|| {
            lifted.clip.setFrame(now);
            lifted.clip.setCornerRadius(between(WITHIN, round, far));
            let all = NSRect::new(NSPoint::ZERO, now.size);
            lifted.large.setFrame(all);
            if let Some(small) = &lifted.small {
                small.setFrame(all);
                small.setOpacity((1. - ease(far, 0., 0.6)) as f32);
            }
        });
    }
    /// Takes the picture out of the page, and has all else go with it.
    fn lift(&self) -> Option<Flight> {
        fn find(view: &NSView) -> Option<Retained<NSView>> {
            view.subviews().iter().find_map(|view| if view.identifier().is_some_and(|id| &*id == ns_string!("branch")) { Some(view) } else { find(&view) })
        }
        let state = self.ivars();
        let (parts, list) = (state.parts.borrow(), state.list.borrow());
        let (parts, list) = (parts.as_ref()?, list.as_ref()?);
        let sides = &state.spec.borrow().sides;
        let clips = |side: &Side| matches!(side.shown, Shown::Strip(_));
        let picture = parts.picture.as_ref().and_then(|picture| match sides.as_slice() {
            [_, theirs] if theirs.kept.is_some() => find(picture).map(|view| (view, WITHIN, theirs)),
            all if all.iter().all(clips) => None,
            [before, _] if !state.after.get() => Some((Retained::into_super(picture.clone()), ROUND, before)),
            all => all.last().map(|side| (Retained::into_super(picture.clone()), ROUND, side)),
        });
        let picture = picture.map(|(view, round, side)| {
            let to = state.page.convertRect_fromView(view.bounds(), Some(&view));
            let shape = to.size.width / to.size.height.max(1.);
            let own = self.small();
            let shows = match &side.shown {
                Shown::Picture(picture) => Some(picture.clone()),
                _ => own.clone(),
            };
            // A film goes on its way as it stopped.
            let film = state.screen.take().and_then(|screen| screen.leave(shape));
            let other = own.filter(|own| film.is_some() || shows.as_ref() != Some(own));
            let (stage, root) = Stage::new(state.page.bounds(), self.mtm());
            let clip = CALayer::new();
            clip.setMasksToBounds(true);
            clip.setCornerCurve(unsafe { kCACornerCurveContinuous });
            clip.setBackgroundColor(Some(&self.behind().CGColor()));
            let large = film.or_else(|| drawn_in(&shows?, shape)).unwrap_or_else(CALayer::new);
            let small = other.and_then(|other| drawn_in(&other, shape));
            clip.addSublayer(&large);
            if let Some(small) = &small {
                clip.addSublayer(small);
            }
            root.addSublayer(&clip);
            Lifted { view, to, round, stage, clip, large, small }
        });
        let rows = list.rows.borrow();
        let row = rows.get(self.which())?;
        let first = list.scroll.documentView()?.subviews().iter().filter_map(|view| {
            let (from, end) = (view.frame().origin, view.frame().origin.y + view.frame().size.height);
            let gone = if end <= row.y + 0.5 { 0.22 } else if end <= row.y + ENTRY && from.x > INSET + PAD { 0.1 } else { return None };
            Some((view, gone))
        }).collect();
        let (bar, below): (Vec<_>, Vec<_>) = state.page.subviews().iter()
            .filter(|view| picture.as_ref().is_none_or(|one| !std::ptr::eq(&**view, &*one.view)))
            .partition(|view| view.frame().origin.y + view.frame().size.height <= INSET + BAR + 0.5);
        let foot = parts.foot.as_deref();
        let end = picture.as_ref().map_or(0., |one| one.to.origin.y);
        let title = self.title(list, state.into.get().target[0] > 0.5);
        let page = below.into_iter().map(|view| {
            let own = view.frame().origin;
            let edge = if foot.is_some_and(|foot| std::ptr::eq(&*view, foot)) {
                Edge::Last
            } else if own.y < end {
                Edge::Over
            } else {
                Edge::Under
            };
            (view, own, edge)
        }).collect();
        let rows = list.scroll.documentView()?.subviews().iter().filter_map(|view| {
            let frame = view.frame();
            let edge = if frame.origin.y + frame.size.height <= row.y {
                Edge::Over
            } else if frame.origin.y >= row.y + ENTRY {
                Edge::Under
            } else {
                return None;
            };
            Some((view, frame.origin, edge))
        }).collect();
        if let Some(Lifted { view, stage, .. }) = &picture {
            view.setHidden(true);
            let bar = state.bar.borrow();
            state.page.addSubview_positioned_relativeTo(stage, if bar.is_some() { NSWindowOrderingMode::Below } else { NSWindowOrderingMode::Above }, bar.as_ref().map(|bar| -> &NSView { &bar.all }));
        }
        let changes = &parts.list;
        let (own, bounds) = (changes.frame().size.height, changes.contentView().bounds());
        let all = changes.documentView().is_none_or(|all| bounds.origin.y + own >= all.frame().size.height - 0.5);
        Some(Flight { list: if picture.is_some() { rows } else { vec![] }, picture, page, first, bar, title, all })
    }
    /// The bar's lines as the first row's become them, where both stand at the
    /// same place; else they come out of nothing.
    fn title(&self, list: &List, paged: bool) -> Option<Title> {
        let state = self.ivars();
        let find = |id: &NSString| state.page.subviews().iter().find(|view| view.identifier().is_some_and(|own| &*own == id) && !view.isHidden())?.downcast::<NSTextField>().ok();
        let page = [find(ns_string!("bar.name"))?, find(ns_string!("bar.note"))?];
        let unscrolled = list.scroll.contentView().bounds().origin.y.abs() < 0.5;
        let row = list.rows.borrow().first().and_then(|row| row.lines.clone()).filter(|lines| {
            let (row, bar) = (lines[0].frame().origin, page[0].frame().origin);
            unscrolled && (row.x - bar.x).abs() < 0.5 && (row.y - bar.y).abs() < 6.
        });
        let t = state.tokens.borrow();
        let looks = [(t.typography.body.into(), unsafe { NSFontWeightMedium }, NSColor::labelColor()), (t.text(pm_design::Text::Caption).size.into(), regular(), self.quiet())];
        let lines = [0, 1].map(|n| {
            let (size, weight, ink) = &looks[n];
            let line = Rolling::new(*size, *weight, ink, self.mtm());
            line.stand_for(&page[n]);
            crate::glass_bar::fade_end(&line, crate::versions::long(&page[n]) > page[n].frame().size.width);
            state.page.addSubview(&line);
            line
        });
        page.iter().chain(row.iter().flatten()).for_each(|label| label.setHidden(true));
        let title = Title { lines, page, row, paged: Cell::new(!paged), made: std::time::Instant::now() };
        title.say(false);
        Some(title)
    }
    /// Everything is where it belongs again.
    pub(super) fn land(&self) {
        let flight = self.ivars().parts.borrow_mut().as_mut().and_then(|parts| parts.flight.take());
        let Some(Flight { picture, page, list, first, title, .. }) = flight else { return };
        for (view, own, _) in page.iter().chain(&list) {
            view.setFrameOrigin(*own);
        }
        first.iter().for_each(|(view, _)| view.setAlphaValue(1.));
        if let Some(title) = title {
            title.lines.iter().for_each(|line| line.removeFromSuperview());
            title.page.iter().chain(title.row.iter().flatten()).for_each(|label| label.setHidden(false));
        }
        if let Some(parts) = &*self.ivars().parts.borrow() {
            soft_ends(&parts.list, 20.);
        }
        if let Some(Lifted { view, stage, .. }) = picture {
            view.setHidden(false);
            stage.removeFromSuperview();
        }
    }
    /// It is there: what came meanwhile is shown now.
    pub(super) fn landed(&self) {
        let state = self.ivars();
        let asked = state.asked.borrow().clone();
        if asked.naming.is_none() {
            self.list_again();
        }
        if !asked.title.is_empty() && !self.lists() && asked != *state.spec.borrow() {
            self.change(asked);
        }
    }
}
impl Title {
    /// Says what the page does, or what the list does.
    fn say(&self, rolls: bool) {
        for (n, line) in self.lines.iter().enumerate() {
            let label = if self.paged.get() { Some(&self.page[n]) } else { self.row.as_ref().map(|row| &row[n]) };
            line.say(&label.map(|label| label.stringValue().to_string()).unwrap_or_default(), &Lead::None, rolls);
        }
    }
    /// Has them become what it is on its way to, once they were seen as they are.
    fn head(&self, paged: bool, far: f64) {
        if self.paged.get() != paged && self.made.elapsed() > SEEN {
            self.paged.set(paged);
            self.say(true);
        }
        for (n, line) in self.lines.iter().enumerate() {
            // The two stand within a point or two of one another.
            let to = self.page[n].frame().origin;
            let from = self.row.as_ref().map_or(to, |row| row[n].frame().origin);
            line.setFrameOrigin(NSPoint::new(line.frame().origin.x, between(from.y, to.y, far)));
            // Those of no row are gone before the list's are there.
            line.setAlphaValue(if self.row.is_some() { 1. } else { ease(far, 0.3, 0.75) });
        }
    }
}
/// A frame and a bit.
const SEEN: std::time::Duration = std::time::Duration::from_millis(20);
/// Shows no more of `scroll` than down to `end`, softly, as large as it stays.
fn soft_end(scroll: &NSScrollView, end: f64) {
    let Some(layer) = scroll.layer() else { return };
    let size = scroll.frame().size;
    let (black, stop) = (NSColor::blackColor(), (end / size.height).max(0.));
    let fade = CAGradientLayer::new();
    unsafe { fade.setColors(Some(&NSArray::from_retained_slice(&[mask_stop(&black), mask_stop(&black), mask_stop(&NSColor::clearColor())]))) };
    fade.setLocations(Some(&NSArray::from_retained_slice(&[0., (stop - 20. / size.height).max(0.), stop].map(NSNumber::new_f64))));
    let first = if layer.contentsAreFlipped() { 0. } else { 1. };
    fade.setStartPoint(NSPoint::new(0.5, first));
    fade.setEndPoint(NSPoint::new(0.5, 1. - first));
    fade.setFrame(NSRect::new(NSPoint::ZERO, size));
    unsafe { layer.setMask(Some(&fade)) };
}
/// Has layers be where they are put at once.
pub(super) fn still(put: impl FnOnce()) {
    CATransaction::begin();
    CATransaction::setDisableActions(true);
    put();
    CATransaction::commit();
}
/// From the list to one of them and back: it just arrives, the same both ways.
fn turns() -> pm_design::motion::Spring {
    pm_design::motion::Spring::perceptual(0.36, 0.)
}
/// Between two to choose from, and how high each is in `size`.
const BETWEEN: f64 = 8.;
fn option(size: NSSize) -> f64 {
    ((size.height - BETWEEN) / 2.).floor()
}
