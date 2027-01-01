//! Settings › Mods & Extensions › Interface: Settings' picture picker
//! (Appearance, Open Projects In) with every interface as its window's
//! picture over its name, three to a row, the one in use ringed
//! (`ring::Ring`). What else can be done with one (rename, an earlier
//! version, delete) is its context menu, also behind the ••• that shows on
//! its picture while the pointer is over it.
//!
//! A card is a group (`settingsLayout: "interface"`) of buttons: the first
//! chooses it, the others are its menu, by their `menu` metadata (`action`,
//! `version`, `delete`). Every press is that button's click.
use super::{Kind, constraints, font, label, metadata, previews, regular, ring::Ring, row_inset, space, st, text_size};
use objc2::{
    AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, Message, define_class, msg_send,
    rc::Retained,
    runtime::{AnyObject, NSObject},
};
use objc2_app_kit::*;
use objc2_foundation::{NSArray, NSDictionary, NSNumber, NSObjectProtocol, NSPoint, NSRect, NSSize, NSString};
use pm_design::{Colors, Scheme, Settings};
use pm_shell::appkit::native_color_alpha;
use pm_surface::{Id, Node, Surface};
use serde_json::Value;
use std::cell::{Cell, OnceCell, RefCell};

const COLUMNS: usize = 3;
/// The ••• on a picture, and its distance from the picture's corner.
const MORE: f64 = 20.;
const MORE_INSET: f64 = 4.;

fn ring() -> Ring {
    Ring::of(&st())
}
/// A picture's height at `width`: every picker picture's shape.
fn picture_height(width: f64) -> f64 {
    (width * st().picker_height as f64 / st().picker_width as f64).round()
}
fn line_height(size: f32) -> f64 {
    let font = font(size, regular());
    (font.ascender() - font.descender() + font.leading()).ceil()
}
/// A card `width` wide (its ring's room included).
fn card_height(width: f64) -> f64 {
    let m = ring().margin();
    picture_height(width - 2. * m) + 2. * m + space().xs as f64 + line_height(text_size().xs)
}
/// The grid's height, and each card's frame, in a page `width` wide.
fn frames(width: f64, count: usize) -> (f64, Vec<NSRect>) {
    let (m, gap, inset) = (ring().margin(), space().lg as f64, row_inset());
    // Pictures stand on the rows' text line; their rings reach outside it.
    let column = ((width - 2. * inset - gap * (COLUMNS - 1) as f64) / COLUMNS as f64).max(1.).floor();
    let size = NSSize::new(column + 2. * m, card_height(column + 2. * m));
    let at = |i: usize| NSPoint::new(
        inset - m + (i % COLUMNS) as f64 * (column + gap),
        inset - m + (i / COLUMNS) as f64 * (size.height + gap - m),
    );
    let frames: Vec<_> = (0..count).map(|i| NSRect::new(at(i), size)).collect();
    (frames.last().map_or(0., |last| last.origin.y + size.height + inset), frames)
}

/// What a card shows.
#[derive(Clone, Debug, Default, PartialEq)]
struct Card {
    name: String,
    detail: String,
    picture: Option<String>,
    on: bool,
    disabled: bool,
    choose: Id,
    menu: Vec<Item>,
}
#[derive(Clone, Debug, PartialEq)]
struct Item {
    title: String,
    kind: String,
    press: Id,
}
impl Card {
    fn read(surface: &Surface, node: &Node) -> Option<Self> {
        let meta = metadata(node);
        let mut buttons = node.children.iter().filter_map(|id| surface.node(*id));
        let choose = buttons.next()?;
        let menu = buttons.map(|button| Item {
            title: label(button).to_owned(),
            kind: metadata(button)["menu"].as_str().unwrap_or_default().to_owned(),
            press: button.id,
        });
        Some(Self {
            name: label(node).to_owned(),
            detail: meta["detail"].as_str().unwrap_or_default().to_owned(),
            picture: meta["picture"].as_str().map(str::to_owned),
            on: meta["on"] == true,
            disabled: super::disabled(choose),
            choose: choose.id,
            menu: menu.collect(),
        })
    }
}

pub(super) struct TileState {
    card: RefCell<Card>,
    /// The window's picture; `None` draws a small window in its place.
    picture: RefCell<Option<Retained<NSImage>>>,
    more: Retained<NSButton>,
}
fn is_dark(view: &NSView) -> bool {
    let names = unsafe { [NSAppearanceNameAqua, NSAppearanceNameDarkAqua] };
    view.effectiveAppearance().bestMatchFromAppearancesWithNames(&NSArray::from_slice(&names))
        .is_some_and(|name| &*name == names[1])
}
/// `text` centred on one line of `rect`, cut at its width.
fn caption(text: &str, on: bool, rect: NSRect) {
    let (weight, ink) = if on { (st().heading_weight, NSColor::labelColor()) } else { (regular(), NSColor::secondaryLabelColor()) };
    let font = font(text_size().xs, weight);
    let style = NSMutableParagraphStyle::new();
    style.setAlignment(NSTextAlignment::Center);
    style.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
    let attributes = NSDictionary::<NSString, AnyObject>::from_slices(
        &unsafe { [NSFontAttributeName, NSForegroundColorAttributeName, NSParagraphStyleAttributeName] },
        &[font.as_ref(), ink.as_ref(), style.as_ref()],
    );
    // The attributes are a font, a colour and a paragraph style, as AppKit
    // expects.
    unsafe { NSString::from_str(text).drawInRect_withAttributes(rect, Some(&attributes)) };
}

define_class!(
    /// One interface: its picture over its name, all of it one button.
    #[unsafe(super(NSButton, NSControl, NSView, NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "PMSettingsInterface"]
    #[ivars = TileState]
    struct Tile;

    impl Tile {
        #[unsafe(method(isFlipped))]
        fn flipped(&self) -> bool {
            true
        }
        #[unsafe(method(focusRingMaskBounds))]
        fn focus_bounds(&self) -> NSRect {
            self.picture_rect()
        }
        #[unsafe(method(drawFocusRingMask))]
        fn focus_mask(&self) {
            self.picture_path().fill();
        }
        #[unsafe(method(drawRect:))]
        fn draw(&self, _: NSRect) {
            let card = self.ivars().card.borrow();
            let scheme = if is_dark(self) { Scheme::Dark } else { Scheme::Light };
            let (rect, path) = (self.picture_rect(), self.picture_path());
            NSGraphicsContext::saveGraphicsState_class();
            path.addClip();
            match &*self.ivars().picture.borrow() {
                // The window from its top left, filling the picture.
                Some(picture) => {
                    let size = picture.size();
                    let scale = (rect.size.width / size.width).max(rect.size.height / size.height);
                    let from = NSSize::new(rect.size.width / scale, rect.size.height / scale);
                    unsafe {
                        picture.drawInRect_fromRect_operation_fraction_respectFlipped_hints(
                            rect,
                            NSRect::new(NSPoint::new(0., size.height - from.height), from),
                            NSCompositingOperation::SourceOver, 1., true, None,
                        )
                    };
                }
                None => {
                    let svg = previews::svg("interface", "", scheme == Scheme::Dark);
                    if let Some(image) = pm_shell::settings_window::svg_image(&svg, rect.size) {
                        image.drawInRect(rect);
                    }
                }
            }
            NSGraphicsContext::restoreGraphicsState_class();
            path.setLineWidth(1. / self.window().map_or(2., |w| w.backingScaleFactor()));
            NSColor::separatorColor().setStroke();
            path.stroke();
            if card.on {
                let accent = native_color_alpha(Colors::of(scheme).accent, 1.);
                ring().stroke(&pm_shell::scale().radius, rect, st().picker_radius as f64, &accent);
            }
            let under = NSPoint::new(rect.origin.x, rect.origin.y + rect.size.height + ring().margin() + space().xs as f64);
            caption(&card.name, card.on, NSRect::new(under, NSSize::new(rect.size.width, line_height(text_size().xs))));
        }
        #[unsafe(method(mouseEntered:))]
        fn entered(&self, _: &NSEvent) {
            self.ivars().more.setAlphaValue(1.);
        }
        #[unsafe(method(mouseExited:))]
        fn exited(&self, _: &NSEvent) {
            self.ivars().more.setAlphaValue(0.);
        }
    }
);
unsafe impl NSObjectProtocol for Tile {}

impl Tile {
    fn new(mtm: MainThreadMarker, target: &Target, index: usize, more: &NSButton) -> Retained<Self> {
        let state = TileState { card: RefCell::default(), picture: RefCell::default(), more: more.retain() };
        let this: Retained<Self> = unsafe { msg_send![super(Self::alloc(mtm).set_ivars(state)), initWithFrame: NSRect::ZERO] };
        this.setTitle(&NSString::from_str(""));
        this.setBordered(false);
        this.setTag(index as isize);
        unsafe {
            this.setTarget(Some(target));
            this.setAction(Some(objc2::sel!(choose:)));
            this.setAccessibilityRole(Some(NSAccessibilityRadioButtonRole));
        }
        // The ••• lies over the picture, so the pointer on it is still here.
        let over = unsafe {
            NSTrackingArea::initWithRect_options_owner_userInfo(
                NSTrackingArea::alloc(), NSRect::ZERO,
                NSTrackingAreaOptions::MouseEnteredAndExited | NSTrackingAreaOptions::ActiveInKeyWindow | NSTrackingAreaOptions::InVisibleRect,
                Some(&this), None,
            )
        };
        this.addTrackingArea(&over);
        this
    }
    fn picture_rect(&self) -> NSRect {
        let (bounds, m) = (self.bounds(), ring().margin());
        let width = (bounds.size.width - 2. * m).max(1.);
        NSRect::new(NSPoint::new(m, m), NSSize::new(width, picture_height(width)))
    }
    fn picture_path(&self) -> Retained<NSBezierPath> {
        let radius = st().picker_radius as f64;
        NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(self.picture_rect(), radius, radius)
    }
    fn show(&self, card: &Card) {
        if self.ivars().card.borrow().picture != card.picture || self.ivars().picture.borrow().is_none() {
            let load = |path: &String| NSImage::initWithContentsOfFile(NSImage::alloc(), &NSString::from_str(path));
            // Half drawn or gone, it is as if there were none.
            *self.ivars().picture.borrow_mut() = card.picture.as_ref().and_then(load).filter(|p| p.size().width > 0.);
        }
        *self.ivars().card.borrow_mut() = card.clone();
        self.setEnabled(!card.disabled);
        self.setAccessibilityLabel(Some(&NSString::from_str(&card.name)));
        // Where it comes from, as its help tag.
        self.setToolTip((!card.detail.is_empty()).then(|| NSString::from_str(&card.detail)).as_deref());
        self.setAccessibilityHelp(Some(&NSString::from_str(&card.detail)));
        // A radio button's value is a number: 1 chosen, 0 not.
        unsafe { self.setAccessibilityValue(Some(&NSNumber::new_bool(card.on))) };
        self.setNeedsDisplay();
    }
}

/// A symbol in `inks`, one to a layer.
fn symbol(name: &str, size: f32, inks: &[&NSColor]) -> Option<Retained<NSImage>> {
    let image = NSImage::imageWithSystemSymbolName_accessibilityDescription(&NSString::from_str(name), None)?;
    let shape = NSImageSymbolConfiguration::configurationWithPointSize_weight(size as f64, unsafe { NSFontWeightSemibold });
    let shape = shape.configurationByApplyingConfiguration(&NSImageSymbolConfiguration::configurationWithPaletteColors(&NSArray::from_slice(inks)));
    image.imageWithSymbolConfiguration(&shape)
}

pub(super) struct TargetState {
    cards: RefCell<Vec<Card>>,
    menus: RefCell<Vec<Option<Retained<NSMenu>>>>,
    send: Box<dyn Fn(Id)>,
}
define_class!(
    /// Takes the cards' presses.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "PMSettingsInterfaces"]
    #[ivars = TargetState]
    struct Target;

    impl Target {
        #[unsafe(method(choose:))]
        fn choose(&self, sender: &NSButton) {
            let press = self.ivars().cards.borrow().get(sender.tag() as usize).filter(|card| !card.on).map(|card| card.choose);
            if let Some(press) = press {
                (self.ivars().send)(press);
            }
        }
        #[unsafe(method(more:))]
        fn more(&self, sender: &NSButton) {
            // The menu runs its own loop: nothing stays borrowed for it.
            let menu = self.ivars().menus.borrow().get(sender.tag() as usize).cloned().flatten();
            if let Some(menu) = menu {
                let below = NSPoint::new(0., MORE + space().xs as f64);
                menu.popUpMenuPositioningItem_atLocation_inView(None, below, Some(sender));
            }
        }
        #[unsafe(method(pick:))]
        fn pick(&self, sender: &NSMenuItem) {
            (self.ivars().send)(sender.tag() as Id);
        }
    }
);

pub(super) struct GridState {
    height: OnceCell<Retained<NSLayoutConstraint>>,
    cards: Cell<usize>,
}
define_class!(
    /// The cards, three to a row (`frames`); a card's two views follow each
    /// other in its subviews.
    #[unsafe(super(NSView, NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "PMSettingsInterfaceGrid"]
    #[ivars = GridState]
    pub(super) struct Grid;

    impl Grid {
        #[unsafe(method(isFlipped))]
        fn flipped(&self) -> bool {
            true
        }
        #[unsafe(method(layout))]
        fn lay_out(&self) {
            let _: () = unsafe { msg_send![super(self), layout] };
            let width = self.bounds().size.width;
            if width <= 1. {
                return;
            }
            let (height, frames) = frames(width, self.ivars().cards.get());
            if let Some(constraint) = self.ivars().height.get()
                && (constraint.constant() - height).abs() > 0.5
            {
                constraint.setConstant(height);
            }
            let m = ring().margin();
            for (i, view) in self.subviews().iter().enumerate() {
                let Some(card) = frames.get(i / 2) else { continue };
                view.setFrame(if i % 2 == 0 { *card } else {
                    NSRect::new(
                        NSPoint::new(card.origin.x + card.size.width - m - MORE_INSET - MORE, card.origin.y + m + MORE_INSET),
                        NSSize::new(MORE, MORE),
                    )
                });
            }
        }
    }
);

pub(super) struct Interfaces {
    pub(super) view: Retained<Grid>,
    tiles: Vec<(Retained<Tile>, Retained<NSButton>)>,
    target: Retained<Target>,
}
impl Interfaces {
    pub(super) fn new(
        mtm: MainThreadMarker, name: &str, generation: u64, tx: async_channel::Sender<(u64, Id, Kind, Value)>,
    ) -> Self {
        let state = GridState { height: OnceCell::new(), cards: Cell::new(0) };
        let view: Retained<Grid> = unsafe { msg_send![super(Grid::alloc(mtm).set_ivars(state)), initWithFrame: NSRect::ZERO] };
        view.setTranslatesAutoresizingMaskIntoConstraints(false);
        view.setAccessibilityElement(true);
        view.setAccessibilityRole(Some(unsafe { NSAccessibilityRadioGroupRole }));
        view.setAccessibilityLabel(Some(&NSString::from_str(name)));
        let height = view.heightAnchor().constraintEqualToConstant(1.);
        constraints(&[height.clone()]);
        let _ = view.ivars().height.set(height);
        let target = Target::alloc(mtm).set_ivars(TargetState {
            cards: RefCell::default(),
            menus: RefCell::default(),
            send: Box::new(move |id| { let _ = tx.try_send((generation, id, Kind::Push, Value::Null)); }),
        });
        Self { view, tiles: vec![], target: unsafe { msg_send![super(target), init] } }
    }

    pub(super) fn update(&mut self, node: &Node, surface: &Surface) {
        let mtm = self.view.mtm();
        let cards: Vec<Card> = node.children.iter()
            .filter_map(|id| surface.node(*id)).filter_map(|card| Card::read(surface, card)).collect();
        while self.tiles.len() > cards.len() {
            if let Some((tile, more)) = self.tiles.pop() {
                tile.removeFromSuperview();
                more.removeFromSuperview();
            }
        }
        while self.tiles.len() < cards.len() {
            let i = self.tiles.len();
            let more = self.more(i);
            let tile = Tile::new(mtm, &self.target, i, &more);
            self.view.addSubview(&tile);
            self.view.addSubview(&more);
            self.tiles.push((tile, more));
        }
        let menus: Vec<_> = cards.iter().map(|card| (!card.menu.is_empty()).then(|| self.menu(&card.menu))).collect();
        for (((tile, more), card), menu) in self.tiles.iter().zip(&cards).zip(&menus) {
            tile.show(card);
            // The menu's items hold this grid's own target.
            unsafe { tile.setMenu(menu.as_deref()) };
            more.setHidden(menu.is_none());
            more.setAccessibilityLabel(Some(&NSString::from_str(&format!("Options for {}", card.name))));
        }
        if self.view.ivars().cards.replace(cards.len()) != cards.len() {
            // Before it has a width: the page's own.
            let s: Settings = st();
            let width = (s.window_width - s.sidebar - 2. * s.page_inset).min(s.column) as f64;
            if self.view.bounds().size.width <= 1.
                && let Some(height) = self.view.ivars().height.get()
            {
                height.setConstant(frames(width, cards.len()).0);
            }
        }
        *self.target.ivars().cards.borrow_mut() = cards;
        *self.target.ivars().menus.borrow_mut() = menus;
        self.view.setNeedsLayout(true);
    }

    /// The ••• on a picture, the system's own round one. The keyboard and
    /// VoiceOver have the card's context menu.
    fn more(&self, index: usize) -> Retained<NSButton> {
        let button = NSButton::new(self.view.mtm());
        button.setTitle(&NSString::from_str(""));
        button.setBordered(false);
        button.setRefusesFirstResponder(true);
        let plate = NSColor::blackColor().colorWithAlphaComponent(0.55);
        button.setImage(symbol("ellipsis.circle.fill", text_size().lg, &[&NSColor::whiteColor(), &plate]).as_deref());
        button.setImagePosition(NSCellImagePosition::ImageOnly);
        button.setTag(index as isize);
        button.setAlphaValue(0.);
        unsafe {
            button.setTarget(Some(&self.target));
            button.setAction(Some(objc2::sel!(more:)));
        }
        button
    }

    fn menu(&self, items: &[Item]) -> Retained<NSMenu> {
        let mtm = self.view.mtm();
        let entry = |item: &Item| {
            let entry = NSMenuItem::new(mtm);
            entry.setTitle(&NSString::from_str(&item.title));
            entry.setTag(item.press as isize);
            unsafe {
                entry.setTarget(Some(&self.target));
                entry.setAction(Some(objc2::sel!(pick:)));
            }
            entry
        };
        let menu = NSMenu::new(mtm);
        let versions = NSMenu::new(mtm);
        for item in items {
            match item.kind.as_str() {
                "version" => {
                    if versions.numberOfItems() == 0 {
                        let earlier = NSMenuItem::new(mtm);
                        earlier.setTitle(&NSString::from_str("Earlier Versions"));
                        earlier.setSubmenu(Some(&versions));
                        menu.addItem(&earlier);
                    }
                    versions.addItem(&entry(item));
                }
                kind => {
                    if kind == "delete" && menu.numberOfItems() > 0 {
                        menu.addItem(&NSMenuItem::separatorItem(mtm));
                    }
                    menu.addItem(&entry(item));
                }
            }
        }
        menu
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The pictures stand on the rows' own text lines on both sides, whatever
    /// the page's width, and no card covers another.
    #[test]
    fn cards_stand_three_to_a_row_between_the_rows_insets() {
        for width in [420., 450., 560.] {
            let (height, cards) = frames(width, COLUMNS + 1);
            let m = ring().margin();
            assert_eq!(cards[0].origin.x + m, row_inset());
            let right = cards[COLUMNS - 1].origin.x + cards[COLUMNS - 1].size.width - m;
            assert!((width - row_inset() - right).abs() <= COLUMNS as f64, "{right} of {width}");
            assert!(cards[0].origin.x + cards[0].size.width <= cards[1].origin.x);
            let next = &cards[COLUMNS];
            assert_eq!(next.origin.x, cards[0].origin.x);
            assert!(next.origin.y >= cards[0].origin.y + cards[0].size.height);
            assert!(height >= next.origin.y + next.size.height);
        }
        assert_eq!(frames(450., 0).0, 0.);
    }
}
