//! A floating glass pill of quiet actions over a panel, in the toolbar's own
//! material and grammar: the system's Liquid Glass capsule at the toolbar
//! pill's height, a label in the label ink and the toolbar's buttons (its
//! bezel only under the pointer, its symbols at its size, titles in its
//! type). A surface raises one while something waits
//! on the person (the timeline's change bar, and the card under an opened
//! cut, which adds a quieter second line). Text longer than its room fades
//! out at its end. A status capsule (the agent's turn) leads its label with a
//! spinner or a symbol, may take a tone, and grows into a card with its
//! buttons under its two lines when something needs the person. The system
//! draws, tracks and focuses it; GPUI only places it (`NativeControlSlot`).
use crate::appkit::{gpui_view, native_color, native_color_alpha};
use crate::rolling::{Lead as Before, Rolling, TAKES, glide};
use gpui::{prelude::*, *};
use gpui_macos::native_control::NativeControlSlot;
use objc2::{
    DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, rc::Retained,
    runtime::AnyObject, sel,
};
use objc2_app_kit::*;
use objc2_foundation::{
    NSArray, NSNumber, NSObject, NSObjectProtocol, NSPoint, NSRect, NSSize, NSString,
};
use objc2_quartz_core::CAGradientLayer;
use std::rc::Rc;

/// `symbol` in the titles' own ink, light and dark: a toolbar bezel that shows
/// tints a template with the accent.
fn in_ink(symbol: Retained<NSImage>, name: &str) -> Retained<NSImage> {
    let size = symbol.size();
    let draw = block2::RcBlock::new(move |at: NSRect| -> objc2::runtime::Bool {
        symbol.drawInRect(at);
        NSColor::labelColor().set();
        NSRectFillUsingOperation(at, NSCompositingOperation::SourceAtop);
        objc2::runtime::Bool::YES
    });
    let image = NSImage::imageWithSize_flipped_drawingHandler(size, false, &draw);
    image.setAccessibilityDescription(Some(&NSString::from_str(name)));
    image
}

/// Room round the capsule inside the slot, so the system's glass edge and
/// shadow are never clipped by the slot's wrapper.
pub const MARGIN: f64 = 10.;
/// The toolbar's glass pill (the tools group, the + pill), measured on
/// macOS 26: the capsule's height.
const PILL: f64 = 36.;
/// The buttons' inset from the capsule's trailing end, and the label's lead.
const INSET: f64 = 4.;
const LEAD: f64 = 14.;
/// How much of its own ground a bar has that lies over what is read, a clip or
/// a name: its words stay clear, and it is still glass.
const GROUND: f64 = 0.8;
/// A symbol button's width: the toolbar's tool segment.
const SYMBOL_SEGMENT: f64 = 34.;
/// How much lower a titled button stands than a symbol one: the toolbar
/// bezel draws its title above its middle, and this centres the title's
/// capitals in the capsule, as the label's are.
const TITLE_DROP: f64 = 0.5;
/// How far a line's end fades when it is longer than its room (the
/// timeline's text fade).
const FADE: f64 = 20.;
/// A two-line card's text block inset, top and bottom.
const BLOCK_INSET: f64 = 7.;
/// The room between a lead (spinner or symbol) and the label.
const LEAD_GAP: f64 = 8.;
/// The room between the label and what is said quietly after it.
const TAIL_GAP: f64 = 12.;
/// The side of a person's picture before the label.
const FACE: f64 = 20.;
/// A stacked card's text inset, and its buttons' inset from its edge (the
/// card's radius is theirs plus this: concentric).
const CARD_PAD: f64 = 14.;
const CARD_INSET: f64 = 8.;
/// The room between a stacked card's lines and its buttons.
const CARD_GAP: f64 = 8.;

/// One button: an SF Symbol (or vendored glyph) with its name, or a title.
pub enum Item<'a> {
    Symbol(&'a str, &'a str),
    Text(&'a str),
    /// A title led by its symbol.
    Titled(&'a str, &'a str),
}

/// What leads a status capsule's label.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Lead {
    #[default]
    None,
    /// The system's small spinner: work is under way.
    Spinner,
    /// An SF Symbol, in the label's tone.
    Symbol(String),
    /// The pictures of the people it is about, one over the other.
    Faces(Vec<crate::avatar::Avatar>),
}

struct TargetState {
    sender: async_channel::Sender<usize>,
}
define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "PMGlassBarTarget"]
    #[ivars = TargetState]
    struct Target;
    unsafe impl NSObjectProtocol for Target {}
    impl Target {
        #[unsafe(method(press:))]
        fn press(&self, sender: &AnyObject) {
            let index: isize = unsafe { msg_send![sender, tag] };
            let _ = self.ivars().sender.try_send(index as usize);
        }
    }
);

/// The capsule's AppKit views, built and laid out without GPUI: the glass
/// bar places one in a GPUI slot, and the window capture's markup step
/// floats one over its overlay.
pub(crate) struct Capsule {
    pub(crate) root: Retained<NSView>,
    glass: Retained<NSGlassEffectView>,
    pub(crate) label: Retained<NSTextField>,
    /// The words one sees of it and of `tail`: those are what they are laid
    /// out by, and read out as.
    said: [Rolling; 2],
    still: bool,
    /// The quieter second line (hidden while empty).
    detail: Retained<NSTextField>,
    pub(crate) controls: Retained<NSView>,
    /// The spinner or symbol before the label, and what it is.
    lead: Option<(Lead, Retained<NSView>)>,
    /// The label's ink (0xRRGGBB), or the label colour.
    tone: Option<u32>,
    /// The buttons stand under the lines, in a card.
    stacked: bool,
    single_symbol: bool,
    body_size: f64,
    /// Said quietly before the buttons ("1 of 5"), and how wide everything
    /// before them stands whatever it says: the buttons stay where they are.
    tail: Retained<NSTextField>,
    hold: f64,
}

impl Capsule {
    /// `items` send `action` to `target`, tagged with their index.
    pub(crate) fn new(
        items: &[Item<'_>],
        identifier: &str,
        t: &pm_design::Tokens,
        target: &AnyObject,
        action: objc2::runtime::Sel,
        mtm: MainThreadMarker,
    ) -> Self {
        // The toolbar's own buttons: its bezel, shown only under the pointer
        // (no track inside the glass), its symbols at its size; titles in
        // its type.
        let single_symbol = matches!(items, [Item::Symbol(..)]);
        let controls: Retained<NSView> = {
            let row = NSView::initWithFrame(NSView::alloc(mtm), NSRect::ZERO);
            let mut x = 0.;
            let mut height: f64 = 0.;
            for (i, item) in items.iter().enumerate() {
                let button = match *item {
                    Item::Symbol(symbol, name) => {
                        let image = in_ink(crate::native::toolbar_symbol(symbol, name, t), name);
                        let b = unsafe {
                            NSButton::buttonWithImage_target_action(
                                &image,
                                Some(target),
                                Some(action),
                                mtm,
                            )
                        };
                        b.setToolTip(Some(&NSString::from_str(name)));
                        b.setAccessibilityLabel(Some(&NSString::from_str(name)));
                        b.setContentTintColor(Some(&NSColor::labelColor()));
                        b
                    }
                    Item::Text(title) => {
                        let b = unsafe {
                            NSButton::buttonWithTitle_target_action(
                                &NSString::from_str(title),
                                Some(target),
                                Some(action),
                                mtm,
                            )
                        };
                        b.setContentTintColor(Some(&NSColor::labelColor()));
                        b
                    }
                    Item::Titled(symbol, title) => {
                        let image = in_ink(crate::native::toolbar_symbol(symbol, title, t), title);
                        let b = unsafe {
                            NSButton::buttonWithTitle_image_target_action(
                                &NSString::from_str(title),
                                &image,
                                Some(target),
                                Some(action),
                                mtm,
                            )
                        };
                        b.setImagePosition(NSCellImagePosition::ImageLeading);
                        b.setContentTintColor(Some(&NSColor::labelColor()));
                        b
                    }
                };
                button.setBezelStyle(NSBezelStyle::Toolbar);
                button.setShowsBorderOnlyWhileMouseInside(true);
                button.setTag(i as isize);
                button.sizeToFit();
                let mut size = button.frame().size;
                if single_symbol {
                    let hit = f64::from(t.metrics.hit);
                    size = NSSize::new(hit, hit);
                } else if matches!(item, Item::Symbol(..)) {
                    size.width = size.width.max(SYMBOL_SEGMENT);
                }
                button.setFrame(NSRect::new(NSPoint::new(x, 0.), size));
                x += size.width;
                height = height.max(size.height);
                row.addSubview(&button);
            }
            row.setFrameSize(NSSize::new(x, height));
            row.setAccessibilityIdentifier(Some(&NSString::from_str(identifier)));
            row
        };
        let label = NSTextField::labelWithString(&NSString::from_str(""), mtm);
        label.setFont(Some(&NSFont::systemFontOfSize(t.typography.body as f64)));
        label.setTextColor(Some(&NSColor::labelColor()));
        label.setLineBreakMode(NSLineBreakMode::ByClipping);
        let detail = NSTextField::labelWithString(&NSString::from_str(""), mtm);
        detail.setFont(Some(&NSFont::systemFontOfSize(t.typography.minimum as f64)));
        detail.setTextColor(Some(&NSColor::secondaryLabelColor()));
        detail.setLineBreakMode(NSLineBreakMode::ByClipping);
        detail.setHidden(true);
        let glass = NSGlassEffectView::initWithFrame(NSGlassEffectView::alloc(mtm), NSRect::ZERO);
        let body = NSView::initWithFrame(NSView::alloc(mtm), NSRect::ZERO);
        glass.setContentView(Some(&body));
        body.addSubview(&label);
        body.addSubview(&detail);
        let tail = NSTextField::labelWithString(&NSString::from_str(""), mtm);
        let digits = NSFont::monospacedDigitSystemFontOfSize_weight(t.typography.body as f64, unsafe { NSFontWeightRegular });
        tail.setFont(Some(&digits));
        tail.setTextColor(Some(&NSColor::secondaryLabelColor()));
        tail.setHidden(true);
        body.addSubview(&tail);
        let size = t.typography.body as f64;
        let said = [NSColor::labelColor(), NSColor::secondaryLabelColor()].map(|ink| {
            let line = Rolling::new(size, unsafe { NSFontWeightRegular }, &ink, mtm);
            body.addSubview(&line);
            line
        });
        said[1].count(size, &NSColor::secondaryLabelColor(), false);
        for hidden in [&label, &tail] {
            hidden.setAlphaValue(0.);
        }
        body.addSubview(&controls);
        let root = NSView::initWithFrame(NSView::alloc(mtm), NSRect::ZERO);
        root.addSubview(&glass);
        Self {
            root,
            glass,
            label,
            detail,
            controls,
            lead: None,
            tone: None,
            stacked: false,
            single_symbol,
            body_size: t.typography.body as f64,
            tail,
            hold: 0.,
            said,
            still: t.accessibility.reduce_motion,
        }
    }
    /// Has what is seen say what the labels do, where they are.
    fn follow(&self, cut: bool) {
        let rolls = !self.still && self.root.window().is_some_and(|window| window.isVisible());
        for (line, label) in self.said.iter().zip([&self.label, &self.tail]) {
            let was = line.frame();
            line.stand_for(label);
            if rolls && was.size.width > 0. {
                glide(line, was.origin.x - line.frame().origin.x);
            }
            let says = if label.isHidden() { String::new() } else { label.stringValue().to_string() };
            line.say(&says, &Before::None, rolls);
        }
        // Words that were cut go as cut as they were, if the new ones are clear
        // of that end.
        let line = &self.said[0];
        let ends = line.layer().and_then(|layer| layer.mask()).map(|mask| mask.frame().origin.x + mask.frame().size.width - FADE);
        if cut || !rolls || ends.is_none_or(|ends| line.frame().size.width > ends) {
            fade_end(line, cut);
        }
    }
    /// How wide all but the text stands, led by faces.
    fn around(&self) -> f64 {
        (PILL - FACE) / 2. + LEAD / 2. + self.controls.frame().size.width + INSET
    }
    /// How wide a lead of `faces` (none for 0), `text` and `tail` stand.
    fn wide(&self, (faces, text, tail): &(usize, String, String)) -> f64 {
        let ruler = NSTextField::labelWithString(&NSString::from_str(text), self.tail.mtm());
        ruler.setFont(self.tail.font().as_deref());
        let text = ruler.fittingSize().width.ceil();
        ruler.setStringValue(&NSString::from_str(tail));
        let tail = if tail.is_empty() { 0. } else { ruler.fittingSize().width.ceil() + TAIL_GAP };
        let lead = if *faces > 0 { crate::avatar::width(*faces, FACE).ceil() + LEAD_GAP } else { 0. };
        lead + text + tail
    }

    /// Makes it a status capsule: `lead` before the label (its digits
    /// tabular, so a ticking clock never shifts it), the label and lead in
    /// `tone` (0xRRGGBB) or the label colour, and with `stacked` its buttons
    /// under its lines in a card. Call [`Capsule::set_lines`] after.
    pub(crate) fn set_status(&mut self, lead: &Lead, tone: Option<u32>, stacked: bool) {
        let mtm = MainThreadMarker::new().expect("main thread");
        self.label.setFont(Some(&NSFont::monospacedDigitSystemFontOfSize_weight(
            self.body_size,
            unsafe { NSFontWeightRegular },
        )));
        let ink = tone.map_or_else(NSColor::labelColor, native_color);
        self.label.setTextColor(Some(&ink));
        self.said[0].count(self.body_size, &ink, false);
        if self.lead.as_ref().map(|(l, _)| l) != Some(lead) {
            let was = self.lead.take();
            let fades = !self.still
                && matches!((&was, lead), (Some((Lead::Faces(_), _)), Lead::Faces(_)))
                && self.root.window().is_some_and(|window| window.isVisible());
            if let Some((_, view)) = &was
                && !fades
            {
                view.removeFromSuperview();
            }
            let view: Option<Retained<NSView>> = match lead {
                Lead::None | Lead::Faces(_) => None,
                Lead::Spinner => {
                    let spinner =
                        NSProgressIndicator::initWithFrame(NSProgressIndicator::alloc(mtm), NSRect::ZERO);
                    spinner.setStyle(NSProgressIndicatorStyle::Spinning);
                    spinner.setControlSize(NSControlSize::Small);
                    spinner.setIndeterminate(true);
                    spinner.sizeToFit();
                    unsafe { spinner.startAnimation(None) };
                    Some(Retained::into_super(spinner))
                }
                Lead::Symbol(name) => {
                    let image = NSImage::imageWithSystemSymbolName_accessibilityDescription(
                        &NSString::from_str(name),
                        None,
                    );
                    image.map(|image| {
                        let config = NSImageSymbolConfiguration::configurationWithPointSize_weight(
                            self.body_size,
                            unsafe { NSFontWeightRegular },
                        );
                        let image = image.imageWithSymbolConfiguration(&config).unwrap_or(image);
                        let v = NSImageView::imageViewWithImage(&image, mtm);
                        v.setFrameSize(image.size());
                        Retained::into_super(Retained::into_super(v))
                    })
                }
            };
            let view = view.or_else(|| match lead {
                Lead::Faces(faces) => {
                    let v = NSImageView::imageViewWithImage(&crate::avatar::image(faces, FACE), mtm);
                    v.setFrameSize(NSSize::new(crate::avatar::width(faces.len(), FACE), FACE));
                    Some(Retained::into_super(Retained::into_super(v)))
                }
                _ => None,
            });
            if let Some(view) = view {
                let into = crate::native::contents(&self.glass);
                match was {
                    // The face both have stays as it is: more of them come over
                    // it, and what is too many goes from over it.
                    Some((_, old)) if fades => {
                        let more = view.frame().size.width > old.frame().size.width;
                        let order = if more { NSWindowOrderingMode::Above } else { NSWindowOrderingMode::Below };
                        into.addSubview_positioned_relativeTo(&view, order, Some(&old));
                        crate::rolling::fade(if more { &view } else { &old }, more);
                        // SAFETY: every view has it, and the run loop keeps the view till then.
                        unsafe {
                            let _: () = msg_send![&*old, performSelector: sel!(removeFromSuperview), withObject: None::<&AnyObject>, afterDelay: TAKES + 0.05];
                        }
                    }
                    _ => into.addSubview(&view),
                }
                self.lead = Some((lead.clone(), view));
            }
        }
        if let Some((_, view)) = &self.lead
            && let Some(v) = view.downcast_ref::<NSImageView>()
        {
            v.setContentTintColor(Some(&ink));
        }
        self.tone = tone;
        if self.stacked != stacked {
            self.stacked = stacked;
            self.detail.setLineBreakMode(if stacked {
                NSLineBreakMode::ByWordWrapping
            } else {
                NSLineBreakMode::ByClipping
            });
            self.detail.setMaximumNumberOfLines(if stacked { 3 } else { 1 });
            if !stacked {
                self.detail.setPreferredMaxLayoutWidth(0.);
            }
            for view in self.controls.subviews().iter() {
                if let Some(b) = view.downcast_ref::<NSButton>() {
                    b.setShowsBorderOnlyWhileMouseInside(!stacked);
                }
            }
        }
    }

    /// Sets the lines (the detail in `color`, 0xRRGGBB, or the secondary
    /// label colour) and fits the capsule to them, the text no wider than
    /// `room`; the capsule's size (the root adds [`MARGIN`] all round).
    pub(crate) fn set_lines(
        &self,
        label: &str,
        detail: &str,
        color: Option<u32>,
        room: f64,
    ) -> (f64, f64) {
        self.label.setStringValue(&NSString::from_str(label));
        self.label
            .setAccessibilityLabel(Some(&NSString::from_str(label)));
        self.detail.setStringValue(&NSString::from_str(detail));
        self.detail.setHidden(detail.is_empty());
        let ink = color.map_or_else(NSColor::secondaryLabelColor, native_color);
        self.detail.setTextColor(Some(&ink));
        self.layout(!detail.is_empty(), room)
    }

    fn layout(&self, two_lines: bool, room: f64) -> (f64, f64) {
        let seg = self.controls.frame().size;
        let lead = self.lead.as_ref().map(|(_, v)| v.frame().size);
        let lead_width = lead.map_or(0., |s| s.width.ceil() + LEAD_GAP);
        let stacked = self.stacked && seg.width > 0.;
        if stacked && two_lines {
            // A card's second line wraps under its first, as wide as the
            // first or its buttons.
            let first = self.label.fittingSize().width.ceil();
            let wrap = first.max(seg.width - lead_width).min(room.max(FADE * 3.));
            self.detail.setPreferredMaxLayoutWidth(wrap);
        }
        let lines: Vec<&Retained<NSTextField>> = if two_lines {
            vec![&self.label, &self.detail]
        } else {
            vec![&self.label]
        };
        let sizes: Vec<NSSize> = lines.iter().map(|l| l.fittingSize()).collect();
        let fitted = sizes.iter().map(|s| s.width.ceil()).fold(0., f64::max);
        let after = if self.tail.isHidden() { 0. } else { self.tail.fittingSize().width.ceil() };
        let taken = lead_width + if after > 0. { after + TAIL_GAP } else { 0. };
        let room = if self.hold > 0. {
            fitted.min((self.hold - taken).max(0.))
        } else {
            fitted.min(room.max(FADE * 3.))
        };
        // What the text and what is after it take, or the room kept for them.
        let held = (self.hold - lead_width).max(room);
        let block: f64 = sizes.iter().map(|s| s.height).sum();
        let pad = match &self.lead {
            _ if stacked => CARD_PAD,
            // As far from the end as from its top and foot.
            Some((Lead::Faces(_), _)) => (PILL - FACE) / 2.,
            _ => LEAD,
        };
        let text_x = pad + lead_width;
        let (width, height, radius) = if stacked {
            let width = (text_x + room + pad).max(seg.width + 2. * CARD_INSET);
            let height = CARD_PAD + block + CARD_GAP + seg.height + CARD_INSET;
            (width, height, (seg.height / 2. + CARD_INSET).round())
        } else if self.single_symbol && !two_lines && lead.is_none() && self.label.stringValue().is_empty() {
            // An empty AppKit text field still has a fitting width. Fit only
            // the controls so a lone square icon stays centred in a circle.
            let height = seg.height + 2. * INSET;
            (seg.width + 2. * INSET, height, height / 2.)
        } else {
            let height = PILL
                .max(seg.height + 2. * INSET)
                .max(block + 2. * BLOCK_INSET);
            let bare = fitted == 0. && lead.is_none() && seg.width > 0.;
            let width = if bare {
                seg.width + 2. * INSET
            } else if seg.width > 0. {
                text_x + held + LEAD / 2. + seg.width + INSET
            } else {
                text_x + room + LEAD
            };
            (width, height, height / 2.)
        };
        let glass = NSRect::new(NSPoint::new(MARGIN, MARGIN), NSSize::new(width, height));
        let was = self.glass.frame().size;
        self.root
            .setFrameSize(NSSize::new(width + 2. * MARGIN, height + 2. * MARGIN));
        self.glass.setFrame(glass);
        // It gets longer or shorter as its words change; as high as before.
        let grows = !self.still && was.width > 0. && was.height == height && (was.width - width).abs() > 0.5
            && self.root.window().is_some_and(|window| window.isVisible());
        self.glass.setCornerRadius(radius);
        let body = crate::native::contents(&self.glass);
        body.setFrame(NSRect::new(NSPoint::ZERO, NSSize::new(width, height)));
        // The lines stand as one block, centred (a card's at its top); the
        // first on top (the body is not flipped).
        let mut y = if stacked {
            height - CARD_PAD
        } else {
            ((height + block) / 2.).round()
        };
        for (i, (line, size)) in lines.iter().zip(&sizes).enumerate() {
            y -= size.height;
            let shown = NSSize::new(size.width.min(room), size.height);
            line.setFrame(NSRect::new(NSPoint::new(text_x, y), shown));
            fade_end(line, size.width > room + 0.5);
            if i == 0
                && let (Some((_, view)), Some(own)) = (&self.lead, lead)
            {
                view.setFrameOrigin(NSPoint::new(
                    pad,
                    (y + (size.height - own.height) / 2.).round(),
                ));
            }
        }
        if after > 0. {
            let y = lines.first().map_or(0., |line| line.frame().origin.y);
            let size = NSSize::new(after, self.tail.fittingSize().height);
            self.tail.setFrame(NSRect::new(NSPoint::new(text_x + held - after, y), size));
        }
        self.follow(sizes[0].width > room + 0.5);
        // Beside the label the buttons centre by what they draw, not their
        // frames: a toolbar bezel keeps more room under it than over it.
        let mut below = 0.;
        for view in self.controls.subviews().iter() {
            let Some(b) = view.downcast_ref::<NSButton>() else { continue };
            let insets = b.alignmentRectInsets();
            below = (insets.bottom - insets.top) / 2.;
            let symbol = b.imagePosition() == NSCellImagePosition::ImageOnly;
            let drop = if stacked || symbol { 0. } else { TITLE_DROP };
            b.setFrameOrigin(NSPoint::new(b.frame().origin.x, -drop));
        }
        self.controls.setFrameOrigin(if stacked {
            NSPoint::new(width - CARD_INSET - seg.width, CARD_INSET)
        } else {
            NSPoint::new(width - INSET - seg.width, (height - seg.height) / 2. - below)
        });
        if grows {
            let ends = self.controls.frame().origin;
            self.glass.setFrameSize(was);
            self.controls.setFrameOrigin(NSPoint::new(ends.x + was.width - width, ends.y));
            NSAnimationContext::beginGrouping();
            NSAnimationContext::currentContext().setDuration(TAKES);
            let (glass_goes, controls_go): (Retained<NSView>, Retained<NSView>) =
                unsafe { (msg_send![&*self.glass, animator], msg_send![&*self.controls, animator]) };
            glass_goes.setFrame(glass);
            controls_go.setFrameOrigin(ends);
            NSAnimationContext::endGrouping();
        }
        (width, height)
    }

    /// Titles the button at `index`, which stands as wide as its title; the
    /// ones after it make room. False when it says that already.
    pub(crate) fn set_title(&self, index: usize, title: &str) -> bool {
        let title = NSString::from_str(title);
        let Some(button) = self.button(index).filter(|b| b.title() != title) else { return false };
        button.setTitle(&title);
        let before = button.frame().size;
        button.sizeToFit();
        let more = button.frame().size.width - before.width;
        for after in (index + 1..).map_while(|i| self.button(i)) {
            let at = after.frame().origin;
            after.setFrameOrigin(NSPoint::new(at.x + more, at.y));
        }
        let row = self.controls.frame().size;
        self.controls.setFrameSize(NSSize::new(row.width + more, row.height));
        true
    }

    /// How wide the button at `index` would be with `title` on it.
    pub(crate) fn width_of(&self, index: usize, title: &str) -> f64 {
        let Some(button) = self.button(index) else { return 0. };
        let (says, frame) = (button.title(), button.frame());
        button.setTitle(&NSString::from_str(title));
        button.sizeToFit();
        let width = button.frame().size.width;
        button.setTitle(&says);
        button.setFrame(frame);
        width
    }

    /// The button at `index` (its tag).
    pub(crate) fn button(&self, index: usize) -> Option<Retained<NSButton>> {
        self.controls
            .subviews()
            .iter()
            .find(|v| v.tag() == index as isize)
            .and_then(|v| v.downcast::<NSButton>().ok())
    }
}

pub struct GlassBar {
    capsule: Capsule,
    slot: Rc<NativeControlSlot>,
    _target: Retained<Target>,
    text: (String, String, Option<u32>),
    status: (Lead, Option<u32>, bool),
    /// The widest the text may stand before it fades.
    room: f64,
    size: (f64, f64),
    tail: (String, Option<u32>),
    /// Everything it has to say, and the width there is for it.
    all: (Vec<(usize, String, String)>, f64),
    /// The words a button may come to say, and how wide it is with them.
    later: (usize, String, f64),
    ground: Option<u32>,
    /// How much of it is there, as it comes and goes.
    there: f32,
}
/// A button was pressed: its index.
impl EventEmitter<usize> for GlassBar {}

impl GlassBar {
    pub fn new(
        label: &str,
        items: &[Item<'_>],
        identifier: &str,
        t: &pm_design::Tokens,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let gpui = gpui_view(window).expect("a macOS window");
        let mtm = MainThreadMarker::new().unwrap();
        let (tx, rx) = async_channel::bounded(8);
        let target: Retained<Target> = unsafe {
            msg_send![
                super(Target::alloc(mtm).set_ivars(TargetState { sender: tx })),
                init
            ]
        };
        let capsule = Capsule::new(items, identifier, t, &target, sel!(press:), mtm);
        let slot = Rc::new(NativeControlSlot::new(&gpui, capsule.root.clone()));
        cx.spawn(async move |this, cx| {
            while let Ok(index) = rx.recv().await {
                if this.update(cx, |_, cx| cx.emit(index)).is_err() {
                    break;
                }
            }
        })
        .detach();
        let mut bar = Self {
            capsule,
            slot,
            _target: target,
            text: Default::default(),
            status: Default::default(),
            room: f64::MAX,
            size: (0., 0.),
            tail: Default::default(),
            all: Default::default(),
            later: Default::default(),
            ground: None,
            there: 1.,
        };
        bar.set_label(label);
        bar
    }
    /// It lies over what is read: the glass takes the colour (0xRRGGBB) of the
    /// surface it floats on, where it looks the same as without.
    pub fn set_ground(&mut self, ground: u32) {
        if self.ground.replace(ground) != Some(ground) {
            self.capsule.glass.setTintColor(Some(&native_color_alpha(ground, GROUND)));
        }
    }
    /// `there` (0 to 1) of it shows, as it comes and goes.
    pub fn set_there(&mut self, there: f32) {
        self.there = there;
    }
    /// The label's text; the capsule fits it.
    pub fn set_label(&mut self, label: &str) {
        self.set_lines(label, "", None);
    }
    /// A label and a quieter line under it (in `color`, 0xRRGGBB, or the
    /// secondary label colour); the capsule fits them.
    pub fn set_lines(&mut self, label: &str, detail: &str, color: Option<u32>) {
        let text = (label.to_owned(), detail.to_owned(), color);
        if self.text == text && self.size.0 > 0. {
            return;
        }
        self.text = text;
        self.size = self.capsule.set_lines(label, detail, color, self.room);
    }
    /// A status capsule's lead, tone (0xRRGGBB) and whether its buttons
    /// stand under its lines in a card; the capsule fits them.
    pub fn set_status(&mut self, lead: Lead, tone: Option<u32>, stacked: bool) {
        let status = (lead, tone, stacked);
        if self.status == status {
            return;
        }
        self.capsule.set_status(&status.0, status.1, status.2);
        self.status = status;
        self.size = self.capsule.layout(!self.text.1.is_empty(), self.room);
    }
    /// The widest the text may stand; longer text fades out at its end.
    pub fn set_text_room(&mut self, room: f64) {
        if (self.room - room).abs() > 0.5 {
            self.room = room;
            self.size = self.capsule.layout(!self.text.1.is_empty(), room);
        }
    }
    /// What is said quietly after the label, in `ink` (0xRRGGBB).
    pub fn set_tail(&mut self, tail: &str, ink: u32) {
        if self.tail.0 != tail || self.tail.1 != Some(ink) {
            self.tail = (tail.to_owned(), Some(ink));
            self.capsule.tail.setTextColor(Some(&native_color(ink)));
            self.capsule.said[1].count(self.capsule.body_size, &native_color(ink), false);
            self.capsule.tail.setStringValue(&NSString::from_str(tail));
            self.capsule.tail.setHidden(tail.is_empty());
            self.size = self.capsule.layout(!self.text.1.is_empty(), self.room);
        }
    }
    /// One width for `all` it gets to say, each by the faces that lead it, its
    /// label and its tail: no wider than `within`, and its text no longer than
    /// `most`.
    pub fn hold(&mut self, all: Vec<(usize, String, String)>, within: f64, most: f64) {
        if self.all.0 == all && (self.all.1 - within).abs() < 0.5 {
            return;
        }
        let widest = all.iter().map(|one| self.capsule.wide(one)).fold(0., f64::max);
        self.capsule.hold = widest.min(most).min(within - self.capsule.around()).max(FADE * 3.);
        self.all = (all, within);
        self.size = self.capsule.layout(!self.text.1.is_empty(), self.room);
    }
    /// The title of the button at `index`; the capsule fits it.
    pub fn set_title(&mut self, index: usize, title: &str) {
        if self.capsule.set_title(index, title) {
            // There is less or more room for the rest.
            self.all = Default::default();
            self.size = self.capsule.layout(!self.text.1.is_empty(), self.room);
        }
    }
    /// The button at `index` may come to say `title`: [`Self::spare`].
    pub fn expect(&mut self, index: usize, title: &str) {
        if (self.later.0, self.later.1.as_str()) != (index, title) {
            self.later = (index, title.into(), self.capsule.width_of(index, title));
        }
    }
    /// How much wider it gets once that button says so.
    pub fn spare(&self) -> f64 {
        let now = self.capsule.button(self.later.0).map_or(0., |b| b.frame().size.width);
        (self.later.2 - now).max(0.)
    }
    /// What the button at `index` does, in words.
    pub fn set_help(&self, index: usize, help: &str) {
        if let Some(button) = self.capsule.button(index) {
            button.setToolTip(Some(&NSString::from_str(help)));
        }
    }
    /// The slot's size: the capsule and its margin all round.
    pub fn size(&self) -> (f32, f32) {
        (
            (self.size.0 + 2. * MARGIN) as f32,
            (self.size.1 + 2. * MARGIN) as f32,
        )
    }
    /// Stages the bar where it last stood: its host's paint was replayed
    /// from cache this frame.
    pub fn keep(&self) {
        self.slot.keep();
    }
    /// The capsule's height.
    pub fn height(&self) -> f32 {
        self.size.1 as f32
    }
}

impl Render for GlassBar {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let slot = self.slot.clone();
        let (w, h) = self.size();
        let there = self.there;
        div().id("glass-bar").w(px(w)).h(px(h)).child(
            canvas(
                |_, _, _| (),
                move |painted, _, window, _| {
                    slot.stage_alpha(there.into());
                    match crate::slot_stage::place(painted, window.content_mask(), window) {
                        crate::slot_stage::Place::Window { bounds, clip, fade } => {
                            slot.stage_with_scroll_fade(bounds, clip, fade)
                        }
                        crate::slot_stage::Place::Region { id, bounds, clip } => {
                            slot.stage_in_region(id, bounds, clip)
                        }
                    }
                },
            )
            .absolute()
            .inset_0(),
        )
    }
}

/// Fades `line`'s last [`FADE`] points out when it is cut (a mask: the text
/// never moves), or shows it whole.
pub(crate) fn fade_end(line: &NSView, cut: bool) {
    line.setWantsLayer(true);
    let Some(layer) = line.layer() else { return };
    if !cut {
        unsafe { layer.setMask(None) };
        return;
    }
    let size = line.frame().size;
    let fade = CAGradientLayer::new();
    let (ink, clear) = (
        crate::native::mask_stop(&NSColor::blackColor()),
        crate::native::mask_stop(&NSColor::clearColor()),
    );
    unsafe {
        fade.setColors(Some(&NSArray::from_retained_slice(&[
            ink.clone(),
            ink,
            clear.clone(),
            clear,
        ])));
    }
    const REACH: f64 = 4.;
    let from = ((size.width + REACH - FADE) / (size.width + REACH)).clamp(0., 1.);
    fade.setLocations(Some(&NSArray::from_retained_slice(
        &[0., from, 1., 1.].map(NSNumber::new_f64),
    )));
    fade.setStartPoint(NSPoint::new(0., 0.5));
    fade.setEndPoint(NSPoint::new(1., 0.5));
    // A letter may reach out a little before its line and over it.
    fade.setFrame(NSRect::new(NSPoint::new(-REACH, -REACH), NSSize::new(size.width + REACH, size.height + 2. * REACH)));
    unsafe { layer.setMask(Some(&fade)) };
}
