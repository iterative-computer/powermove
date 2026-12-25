//! What a push sends or a pull brings, hung from the titlebar's button: whose
//! it is, the picture before and after, and what changed by layer. Picking a
//! change moves both pictures to where it shows.
//!
//! The panel opens at once with what is known; pictures fill in as they are
//! drawn ([`Host::show_versions`] again with the next [`Spec`]).
use super::*;
use crate::appkit::{filled_box, native_color};
use objc2::AnyThread as _;
use objc2_foundation::NSData;

/// Somebody, as their picture's place shows them.
#[derive(Clone, Debug, PartialEq)]
pub struct Face {
    pub name: String,
    /// Their colour.
    pub color: u32,
}
impl Face {
    /// "A" for "ana".
    pub fn initial(&self) -> String {
        let first = self.name.chars().find(|c| c.is_alphanumeric());
        first.map_or("?".into(), |c| c.to_uppercase().collect())
    }
}

/// A drawn frame, a PNG.
#[derive(Clone)]
pub struct Picture(pub std::sync::Arc<Vec<u8>>);
impl Picture {
    /// Width over height, as its header says it.
    pub fn ratio(&self) -> Option<f64> {
        let side = |at: usize| Some(f64::from(u32::from_be_bytes(self.0.get(at..at + 4)?.try_into().ok()?)));
        Some(side(16)? / side(20).filter(|h| *h > 0.)?)
    }
}
impl PartialEq for Picture {
    fn eq(&self, other: &Self) -> bool {
        std::sync::Arc::ptr_eq(&self.0, &other.0)
    }
}
impl std::fmt::Debug for Picture {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "Picture({} bytes)", self.0.len())
    }
}

/// One side: what it is, and the frame.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Side {
    pub caption: String,
    /// `None` while it is drawn, and when it can't be.
    pub picture: Option<Picture>,
    /// Why there is no picture.
    pub missing: Option<String>,
    /// Whose version it is.
    pub face: Option<Face>,
}

/// What changed on one layer.
#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub icon: String,
    pub name: String,
    pub detail: String,
}
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Group {
    /// Whose changes, when there are two people's.
    pub heading: Option<String>,
    pub rows: Vec<Row>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Spec {
    pub faces: Vec<Face>,
    pub title: String,
    pub detail: String,
    /// One when there is nothing to compare.
    pub sides: Vec<Side>,
    /// Width over height of the composition's frame.
    pub ratio: f64,
    pub groups: Vec<Group>,
    /// The change the pictures show, counted through all groups.
    pub lit: Option<usize>,
    /// Beside the button: what goes along.
    pub note: String,
    pub button: Option<String>,
}
impl Spec {
    fn rows(&self) -> usize {
        self.groups.iter().map(|group| group.rows.len()).sum()
    }
    /// The change `by` steps from the one shown.
    fn step(&self, by: isize) -> Option<usize> {
        let last = self.rows().checked_sub(1)? as isize;
        let next = self.lit.map_or(0, |lit| (lit as isize + by).clamp(0, last));
        (self.lit != Some(next as usize)).then_some(next as usize)
    }
}

/// How many rows show before the list scrolls.
const SHOWN: f64 = 7.5;

struct Shape {
    width: f64,
    pad: f64,
    gap: f64,
    face: f64,
    row: f64,
    heading: f64,
    glyph: f64,
    /// Between the two pictures, with the arrow in it.
    between: f64,
    radius: f64,
    lane: f64,
}
impl Shape {
    fn new(t: &Tokens) -> Self {
        Self {
            width: f64::from(t.metrics.popover_width) * 1.75,
            pad: f64::from(t.space.lg),
            gap: f64::from(t.space.sm),
            face: f64::from(t.metrics.control),
            row: f64::from(t.metrics.row),
            heading: f64::from(t.metrics.hit),
            glyph: f64::from(t.metrics.chooser_mark),
            between: f64::from(t.space.xxl + t.space.xs),
            radius: f64::from(t.radius.nested(t.metrics.popover_radius, t.space.lg)),
            lane: f64::from(t.space.xs),
        }
    }
}

/// What a popover whose ground reaches under its edge and arrow keeps free on
/// each side.
const EDGE: f64 = 13.;
fn outer(size: NSSize) -> NSSize {
    NSSize::new(size.width + 2. * EDGE, size.height + 2. * EDGE)
}

/// The open panel.
pub(super) struct Versions {
    popover: Retained<NSPopover>,
    view: Retained<View>,
}
pub(super) struct ViewState {
    spec: RefCell<Spec>,
    /// The rows' frames, in the list.
    frames: RefCell<Vec<NSRect>>,
    highlight: RefCell<Option<Retained<NSBox>>>,
    sender: async_channel::Sender<Command>,
}

impl Versions {
    /// Whether `event` was sent to the panel.
    pub(super) fn owns(&self, event: &NSEvent) -> bool {
        self.popover.isShown() && self.view.window().is_some_and(|w| w.windowNumber() == event.windowNumber())
    }
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "PMVersionsView"]
    #[ivars = Rc<ViewState>]
    struct View;
    impl View {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }
        #[unsafe(method(acceptsFirstResponder))]
        fn accepts_first_responder(&self) -> bool {
            true
        }
        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _: Option<&NSEvent>) -> bool {
            true
        }
        #[unsafe(method(keyDown:))]
        fn key_down(&self, event: &NSEvent) {
            let by = match chord(event).as_str() {
                "up" => -1,
                "down" => 1,
                _ => return,
            };
            let next = self.ivars().spec.borrow().step(by);
            if let Some(next) = next {
                self.send("look", next);
            }
        }
        #[unsafe(method(look:))]
        fn look(&self, sender: &NSControl) {
            self.send("look", sender.tag() as usize);
        }
        #[unsafe(method(go:))]
        fn go(&self, _: &NSControl) {
            self.send("go", 0);
        }
        #[unsafe(method(viewWillMoveToWindow:))]
        fn will_move(&self, to: Option<&NSWindow>) {
            // The panel closed; its list only goes when it is built again.
            if to.is_none() && self.enclosingScrollView().is_none() {
                self.send("closed", 0);
            }
            unsafe { let _: () = msg_send![super(self), viewWillMoveToWindow: to]; }
        }
    }
    unsafe impl NSObjectProtocol for View {}
);
impl View {
    fn new(state: Rc<ViewState>, size: NSSize, mtm: MainThreadMarker) -> Retained<Self> {
        let frame = NSRect::new(NSPoint::ZERO, size);
        unsafe { msg_send![super(Self::alloc(mtm).set_ivars(state)), initWithFrame: frame] }
    }
    fn send(&self, action: &str, at: usize) {
        let args = vec![serde_json::json!(action), serde_json::json!(at)];
        let command = Command { name: "sync.panel".into(), args, token: None };
        if !crate::synthetic_click::refuses(&command) {
            let _ = self.ivars().sender.try_send(command);
        }
    }
}

fn at(x: f64, y: f64, w: f64, h: f64) -> NSRect {
    NSRect::new(NSPoint::new(x, y), NSSize::new(w.max(0.), h))
}
/// `view` centred in the band `y..y+height`.
fn place(view: &NSView, x: f64, y: f64, height: f64, width: f64) {
    let h = view.fittingSize().height.ceil();
    view.setFrame(at(x, y + ((height - h) / 2.).floor(), width, h));
}
fn wide(view: &NSView) -> f64 {
    view.fittingSize().width.ceil()
}
fn rounded(frame: NSRect, fill: u32, radius: f64, mtm: MainThreadMarker) -> Retained<NSBox> {
    let tile = filled_box(mtm, frame, &native_color(fill));
    tile.setCornerRadius(radius);
    tile.setAccessibilityElement(false);
    tile
}
fn glyph(name: &str, points: f64, ink: u32, mtm: MainThreadMarker) -> Retained<NSImageView> {
    let image = crate::icons::glyph(name)
        .and_then(|g| glyph_image(g, points, ""))
        .unwrap_or_else(|| symbol(name, ""));
    let view = NSImageView::imageViewWithImage(&image, mtm);
    view.setContentTintColor(Some(&native_color(ink)));
    view.setAccessibilityElement(false);
    view
}

/// The panel's ink that reads best on `ground`.
fn ink_on(ground: u32, t: &Tokens) -> u32 {
    let (a, b) = (t.colors.text, t.colors.floating);
    if pm_design::color::contrast(a, ground) >= pm_design::color::contrast(b, ground) { a } else { b }
}
/// Their initial on their colour, `side` across; read as their name.
pub(super) fn face(face: &Face, side: f64, t: &Tokens, mtm: MainThreadMarker) -> Retained<NSView> {
    let disc = rounded(at(0., 0., side, side), face.color, side / 2., mtm);
    let initial = NSTextField::labelWithString(&NSString::from_str(&face.initial()), mtm);
    initial.setFont(Some(&NSFont::systemFontOfSize_weight((side * 0.46).round(), unsafe { NSFontWeightSemibold })));
    initial.setTextColor(Some(&native_color(ink_on(face.color, t))));
    initial.setAlignment(NSTextAlignment::Center);
    initial.setAccessibilityElement(false);
    place(&initial, 0., 0., side, side);
    let view = NSView::initWithFrame(NSView::alloc(mtm), at(0., 0., side, side));
    view.addSubview(&disc);
    view.addSubview(&initial);
    let name = NSString::from_str(&face.name);
    view.setAccessibilityElement(true);
    view.setAccessibilityRole(Some(unsafe { NSAccessibilityImageRole }));
    view.setAccessibilityLabel(Some(&name));
    view.setToolTip(Some(&name));
    view
}
fn image(picture: &Picture) -> Option<Retained<NSImage>> {
    NSImage::initWithData(NSImage::alloc(), &NSData::with_bytes(&picture.0))
}

/// One frame with what it is beneath, `w` wide, at `x, y`; its height.
fn side(view: &View, side: &Side, x: f64, y: f64, w: f64, ratio: f64, t: &Tokens, s: &Shape) -> f64 {
    let mtm = view.mtm();
    let h = (w / ratio).round();
    let radius = s.radius;
    let ground = rounded(at(x, y, w, h), t.colors.fill, radius, mtm);
    ground.setWantsLayer(true);
    if let Some(layer) = ground.layer() {
        layer.setMasksToBounds(true);
        layer.setCornerRadius(radius);
    }
    view.addSubview(&ground);
    if let Some(image) = side.picture.as_ref().and_then(image) {
        let shown = NSImageView::imageViewWithImage(&image, mtm);
        shown.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
        shown.setFrame(at(x, y, w, h));
        shown.setWantsLayer(true);
        if let Some(layer) = shown.layer() {
            layer.setMasksToBounds(true);
            layer.setCornerRadius(radius);
        }
        shown.setAccessibilityElement(false);
        view.addSubview(&shown);
    } else if let Some(why) = &side.missing {
        let label = NSTextField::wrappingLabelWithString(&NSString::from_str(why), mtm);
        label.setFont(Some(&NSFont::systemFontOfSize(t.text(pm_design::Text::Caption).size.into())));
        label.setTextColor(Some(&native_color(t.colors.muted)));
        label.setAlignment(NSTextAlignment::Center);
        label.setPreferredMaxLayoutWidth(w - 2. * s.pad);
        place(&label, x + s.pad, y, h, w - 2. * s.pad);
        view.addSubview(&label);
    }
    if side.caption.is_empty() {
        return h;
    }
    let mut from = x;
    let band = s.heading;
    if let Some(who) = &side.face {
        let small = f64::from(t.metrics.symbol_inline) + f64::from(t.space.xs);
        let who = face(who, small, t, mtm);
        who.setAccessibilityElement(false);
        who.setFrame(at(from, y + h + ((band - small) / 2.).floor(), small, small));
        view.addSubview(&who);
        from += small + f64::from(t.space.xs) + 1.;
    }
    let caption = popup_label(&side.caption, t.text(pm_design::Text::Caption).size, t.colors.secondary, mtm);
    caption.setAccessibilityElement(true);
    if let Some(why) = &side.missing {
        caption.setAccessibilityLabel(Some(&NSString::from_str(&format!("{}: {why}", side.caption))));
    }
    place(&caption, from, y + h, band, x + w - from);
    view.addSubview(&caption);
    h + band
}

/// Everything in the panel, from the top; its size.
fn build(view: &View, t: &Tokens) -> NSSize {
    let mtm = view.mtm();
    let state = view.ivars();
    let spec = state.spec.borrow().clone();
    let s = Shape::new(t);
    let (left, inner) = (s.pad, s.width - 2. * s.pad);
    for old in view.subviews().to_vec() {
        old.removeFromSuperview();
    }
    let mut y = s.pad;
    // Whose, and how much.
    let mut x = left;
    for one in spec.faces.iter().take(4) {
        let one = face(one, s.face, t, mtm);
        one.setFrame(at(x, y, s.face, s.face));
        view.addSubview(&one);
        x += s.face + f64::from(t.space.xs);
    }
    if !spec.faces.is_empty() {
        x += s.gap - f64::from(t.space.xs);
    }
    let title = popup_label(&spec.title, t.typography.body, t.colors.text, mtm);
    title.setFont(Some(&NSFont::systemFontOfSize_weight(t.typography.body.into(), unsafe { NSFontWeightSemibold })));
    title.setAccessibilityElement(true);
    let half = title.fittingSize().height.ceil();
    if spec.detail.is_empty() {
        place(&title, x, y, s.face, left + inner - x);
    } else {
        let detail = popup_label(&spec.detail, t.text(pm_design::Text::Caption).size, t.colors.muted, mtm);
        detail.setAccessibilityElement(true);
        let under = detail.fittingSize().height.ceil();
        let top = y + ((s.face - half - under) / 2.).floor();
        title.setFrame(at(x, top, left + inner - x, half));
        detail.setFrame(at(x, top + half, left + inner - x, under));
        view.addSubview(&detail);
    }
    view.addSubview(&title);
    y += s.face + s.pad;
    // Before, and after.
    let ratio = if spec.ratio > 0. { spec.ratio.clamp(0.5, 2.4) } else { 16. / 9. };
    match spec.sides.as_slice() {
        [] => {}
        [one] => {
            // A tall frame keeps to the height a wide one has.
            let w = (inner * 9. / 16. * ratio).min(inner);
            y += side(view, one, left + ((inner - w) / 2.).floor(), y, w, ratio, t, &s) + s.gap;
        }
        [before, after, ..] => {
            let w = ((inner - s.between) / 2.).floor();
            let h = side(view, before, left, y, w, ratio, t, &s);
            side(view, after, left + w + s.between, y, w, ratio, t, &s);
            let arrow = glyph("arrow.right", s.glyph, t.colors.muted, mtm);
            let middle = y + (w / ratio / 2.).round();
            arrow.setFrame(at(left + w + ((s.between - s.glyph) / 2.).floor(), middle - (s.glyph / 2.).floor(), s.glyph, s.glyph));
            view.addSubview(&arrow);
            y += h + s.gap;
        }
    }
    // What changed, by layer.
    let rows = spec.rows();
    if rows > 0 {
        let headings = spec.groups.iter().filter(|group| group.heading.is_some()).count() as f64;
        // The second person's changes stand a step apart.
        let apart = headings * s.heading + (headings - 1.).max(0.) * s.gap;
        let all = rows as f64 * s.row + apart;
        let shown = all.min(SHOWN * s.row + apart);
        let list = View::new(state.clone(), NSSize::new(s.width, all), mtm);
        let highlight = rounded(NSRect::ZERO, t.colors.hover, t.metrics.inner_radius.into(), mtm);
        list.addSubview(&highlight);
        let (mut at_y, mut index, mut frames) = (0., 0, vec![]);
        for group in &spec.groups {
            if let Some(heading) = &group.heading {
                if index > 0 {
                    at_y += s.gap;
                }
                let label = popup_label(heading, t.text(pm_design::Text::Caption).size, t.colors.muted, mtm);
                label.setAccessibilityElement(true);
                place(&label, left + s.lane, at_y, s.heading, inner - s.lane);
                list.addSubview(&label);
                at_y += s.heading;
            }
            for row in &group.rows {
                row_view(&list, row, index, at_y, &s, t);
                frames.push(at(left, at_y, inner, s.row));
                (at_y, index) = (at_y + s.row, index + 1);
            }
        }
        if let Some(lit) = spec.lit.and_then(|lit| frames.get(lit)) {
            highlight.setFrame(*lit);
        }
        *state.frames.borrow_mut() = frames;
        *state.highlight.borrow_mut() = Some(highlight);
        let scroll = NSScrollView::initWithFrame(NSScrollView::alloc(mtm), at(0., y, s.width, shown));
        scroll.setDrawsBackground(false);
        scroll.setHasVerticalScroller(all > shown);
        scroll.setAutohidesScrollers(true);
        scroll.setDocumentView(Some(&list));
        view.addSubview(&scroll);
        y += shown + s.gap;
    }
    // What to do about it.
    let mut right = left + inner;
    if let Some(title) = &spec.button {
        let button = unsafe {
            NSButton::buttonWithTitle_target_action(&NSString::from_str(title), Some(view), Some(sel!(go:)), mtm)
        };
        button.setBezelColor(Some(&native_color(t.colors.accent)));
        button.setKeyEquivalent(&NSString::from_str("\r"));
        button.setFont(Some(&NSFont::systemFontOfSize(t.typography.body.into())));
        let w = (wide(&button)).max(f64::from(t.metrics.control) * 2.5);
        place(&button, right - w, y, s.face, w);
        view.addSubview(&button);
        right -= w + s.gap;
    }
    if !spec.note.is_empty() {
        let note = popup_label(&spec.note, t.text(pm_design::Text::Caption).size, t.colors.muted, mtm);
        note.setAccessibilityElement(true);
        place(&note, left, y, s.face, right - left);
        view.addSubview(&note);
    }
    if spec.button.is_some() || !spec.note.is_empty() {
        y += s.face + s.pad;
    } else {
        y += s.pad - s.gap;
    }
    NSSize::new(s.width, y)
}
fn row_view(list: &View, row: &Row, index: usize, y: f64, s: &Shape, t: &Tokens) {
    let mtm = list.mtm();
    // The row stands as wide as the pictures, and its words within it.
    let left = s.pad + s.gap;
    let mark = glyph(&row.icon, s.glyph, t.colors.secondary, mtm);
    mark.setFrame(at(left, y + ((s.row - s.glyph) / 2.).floor(), s.glyph, s.glyph));
    list.addSubview(&mark);
    let text = left + s.glyph + s.gap;
    let room = s.width - left - text;
    let detail = popup_label(&row.detail, t.typography.body, t.colors.muted, mtm);
    let name = popup_label(&row.name, t.typography.body, t.colors.text, mtm);
    // Either gives way to the other only past half the row.
    let name_w = wide(&name).min((room - wide(&detail) - s.gap).max(room / 2.));
    let detail_w = wide(&detail).min(room - name_w - s.gap);
    place(&name, text, y, s.row, name_w);
    place(&detail, text + room - detail_w, y, s.row, detail_w);
    list.addSubview(&name);
    list.addSubview(&detail);
    let press = unsafe {
        NSButton::buttonWithTitle_target_action(&NSString::from_str(""), Some(list), Some(sel!(look:)), mtm)
    };
    press.setTag(index as isize);
    press.setBordered(false);
    press.setTransparent(true);
    press.setFrame(at(s.pad, y, s.width - 2. * s.pad, s.row));
    press.setAccessibilityLabel(Some(&NSString::from_str(&format!("{}, {}", row.name, row.detail))));
    list.addSubview(&press);
}

/// Clicks the panel's button as `computer_use_panel` does, then as a person:
/// what the first found, and how many commands each sent.
pub fn click_versions_button(mtm: MainThreadMarker) -> (crate::synthetic_click::Clicked, [usize; 2]) {
    let (sender, sent) = async_channel::unbounded();
    let spec = Spec { title: "ana made changes".into(), button: Some("Pull".into()), ..Spec::default() };
    let state = ViewState { spec: RefCell::new(spec), frames: RefCell::default(), highlight: RefCell::default(), sender };
    let view = View::new(Rc::new(state), NSSize::new(1., 1.), mtm);
    let size = build(&view, crate::scale());
    view.setFrameSize(size);
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            NSRect::new(NSPoint::new(-20000., -20000.), size),
            NSWindowStyleMask::Borderless,
            NSBackingStoreType::Buffered,
            true,
        )
    };
    unsafe { window.setReleasedWhenClosed(false) };
    window.setContentView(Some(&view));
    let button = view.subviews().iter().find_map(|v| v.downcast::<NSButton>().ok()).expect("the button");
    let at = button.frame();
    let (x, y) = (at.origin.x + at.size.width / 2., at.origin.y + at.size.height / 2.);
    let clicked = crate::synthetic_click::click(&window, x, y);
    let agents = std::iter::from_fn(|| sent.try_recv().ok()).count();
    unsafe { button.performClick(None) };
    let persons = std::iter::from_fn(|| sent.try_recv().ok()).count();
    window.setContentView(None);
    window.close();
    (clicked, [agents, persons])
}

impl Host {
    /// Opens the panel under the titlebar's button, or shows `spec` in the
    /// one that is open.
    pub fn show_versions(&mut self, spec: Spec) {
        let mtm = self.window.mtm();
        if let Some(open) = self.versions.as_ref().filter(|open| open.popover.isShown()) {
            if *open.view.ivars().spec.borrow() == spec {
                return;
            }
            *open.view.ivars().spec.borrow_mut() = spec;
            let size = build(&open.view, &self.tokens);
            open.view.setFrameSize(size);
            open.popover.setContentSize(outer(size));
            return;
        }
        let Some(item) = self._delegate.make_cached(objc2_foundation::ns_string!("sync")) else {
            return;
        };
        let state = Rc::new(ViewState {
            spec: RefCell::new(spec),
            frames: RefCell::default(),
            highlight: RefCell::default(),
            sender: self.sender.clone(),
        });
        let view = View::new(state, NSSize::new(1., 1.), mtm);
        let size = build(&view, &self.tokens);
        view.setFrame(at(EDGE, EDGE, size.width, size.height));
        view.setAccessibilityLabel(Some(&NSString::from_str("Versions")));
        // On the menus' own ground, arrow and all: the panel hangs over the
        // viewer, whose colours would drown its words.
        let holder = NSView::initWithFrame(NSView::alloc(mtm), NSRect::new(NSPoint::ZERO, outer(size)));
        let ground = rounded(holder.bounds(), self.tokens.colors.floating, 0., mtm);
        ground.setAutoresizingMask(
            NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewHeightSizable,
        );
        holder.addSubview(&ground);
        holder.addSubview(&view);
        let controller = NSViewController::new(mtm);
        controller.setView(&holder);
        let popover = NSPopover::new(mtm);
        popover.setBehavior(NSPopoverBehavior::Transient);
        popover.setAnimates(!self.tokens.accessibility.reduce_motion);
        popover.setContentViewController(Some(&controller));
        popover.setHasFullSizeContent(true);
        popover.setContentSize(outer(size));
        popover.showRelativeToToolbarItem(&item);
        if let Some(window) = view.window() {
            window.makeFirstResponder(Some(&view));
        }
        self.versions = Some(Versions { popover, view });
    }
    pub fn versions_open(&self) -> bool {
        self.versions.as_ref().is_some_and(|open| open.popover.isShown())
    }
    pub fn close_versions(&mut self) {
        if let Some(open) = self.versions.take() {
            open.popover.close();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(name: &str) -> Row {
        Row { icon: "film".into(), name: name.into(), detail: "Trimmed".into() }
    }
    #[test]
    fn the_arrows_step_through_both_peoples_changes_and_stop_at_the_ends() {
        let mut spec = Spec {
            groups: vec![
                Group { heading: Some("From ana".into()), rows: vec![row("Title"), row("Pier")] },
                Group { heading: Some("From you".into()), rows: vec![row("Cranes")] },
            ],
            ..Spec::default()
        };
        assert_eq!(spec.step(1), Some(0));
        spec.lit = Some(1);
        assert_eq!((spec.step(1), spec.step(-1)), (Some(2), Some(0)));
        spec.lit = Some(2);
        assert_eq!(spec.step(1), None);
        assert_eq!(Spec::default().step(1), None);
    }
    #[test]
    fn a_person_is_shown_by_their_initial() {
        let face = |name: &str| Face { name: name.into(), color: 0 }.initial();
        assert_eq!((face("ana").as_str(), face("  @kit").as_str(), face("").as_str()), ("A", "K", "?"));
    }
}
