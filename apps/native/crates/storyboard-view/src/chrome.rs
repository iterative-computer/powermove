//! The board's chrome, as in Jude's reference: the tools, the + menu and
//! the storyboard's AI in a Liquid Glass bar at the bottom centre, the zoom
//! pill at the bottom right and the Library button at the bottom left. AppKit
//! draws, tracks and focuses each capsule (the system's glass, buttons and
//! menus); GPUI only places them, through native slots, and hears their
//! presses. Nothing here is drawn to look like glass.
use crate::{
    ai::Maker,
    canvas::{Canvas, CanvasEvent},
    import::Insert,
    paint::Fix,
    theme,
    tool::{Tool, arrow_look},
};
use gpui::{prelude::*, *};
use gpui_macos::native_control::NativeControlSlot;
use objc2::{
    AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send,
    rc::Retained,
    runtime::{AnyClass, AnyObject},
    sel,
};
use objc2_app_kit::*;
use objc2_foundation::{NSObject, NSObjectProtocol, NSPoint, NSRect, NSSize, NSString};
use pm_storyboard::ArrowStyle;
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

/// Room round each capsule inside its slot, so the glass's edge and shadow
/// are never clipped by the slot.
pub(crate) const MARGIN: f64 = 10.;
/// The tool bar (the design brief): 44 tall, 6 in, 32-point buttons 4
/// apart, separators 16 tall, a 16 corner and 10 inside it (concentric).
const BAR: f64 = 44.;
const PAD: f64 = 6.;
const BUTTON: f64 = 32.;
const GAP: f64 = 4.;
const SEPARATOR: f64 = 16.;
const BAR_RADIUS: f64 = 16.;
const INNER_RADIUS: f64 = BAR_RADIUS - PAD;
/// The tools' symbols, in points, and their size in the arrow tool's menu.
const SYMBOL: f64 = 17.;
const MENU_SYMBOL: f64 = 13.;
/// The active tool's fill: white at 14 %, never the accent.
const ACTIVE: f64 = 0.14;
/// The zoom pill and the Library button: capsules 32 tall, their titles in
/// 13-point type with 12 either side.
const PILL: f64 = 32.;
const TITLE: f64 = 13.;
const TITLE_PAD: f64 = 12.;
/// How far the chrome stands in from the canvas's edges.
pub(crate) const EDGE: f64 = 16.;
/// The bar's top, up from the canvas's bottom edge.
pub(crate) const BAR_TOP: f32 = (EDGE + BAR) as f32;

/// What a press asks for: a tool's index in the bar, or one of these.
const MODEL: isize = 100;
const LIBRARY: isize = 200;
const ZOOM_IN: isize = 301;
const ZOOM_OUT: isize = 302;
const ZOOM_FIT: isize = 303;
const ZOOM_SELECTION: isize = 304;
const ZOOM_ACTUAL: isize = 305;
const GENERATE: isize = 401;
/// The comment tool's menu: Show Resolved Comments (clear of the arrow
/// styles' and the fixes' tags).
const SHOW_RESOLVED: isize = 701;
/// The + menu's import items ([`Insert::items`]) from here, in order.
const INSERT: isize = 410;
/// The arrow tool's styles ([`ArrowStyle::ALL`]) from here, in order.
const ARROW_STYLE: isize = 500;
/// An element menu's fixes ([`Fix::ALL`]) from here, in order.
const FIX: isize = 600;

struct TargetState {
    sender: async_channel::Sender<isize>,
    zoom_menu: RefCell<Option<Retained<NSMenu>>>,
    add_menu: RefCell<Option<Retained<NSMenu>>>,
    /// The comment tool's menu, and whether the tool is the one in use (a
    /// press on it then opens the menu).
    comment_menu: RefCell<Option<Retained<NSMenu>>>,
    comment_tool: Cell<bool>,
    arrow_menu: RefCell<Option<Retained<NSMenu>>>,
    /// The arrow tool is the one in use: a press on it opens its styles.
    arrow_in_use: Cell<bool>,
    /// An element's menu waiting for the next run-loop turn: where it
    /// opens, in the view.
    pending_menu: RefCell<Option<(Retained<NSMenu>, NSPoint, Retained<NSView>)>>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "PMStoryboardChromeTarget"]
    #[ivars = TargetState]
    struct Target;

    unsafe impl NSObjectProtocol for Target {}

    impl Target {
        #[unsafe(method(press:))]
        fn press(&self, sender: &AnyObject) {
            let tag: isize = unsafe { msg_send![sender, tag] };
            let _ = self.ivars().sender.try_send(tag);
        }

        /// The zoom pill opens its menu above itself.
        #[unsafe(method(zoomMenu:))]
        fn zoom_menu(&self, sender: &NSButton) {
            let menu = self.ivars().zoom_menu.borrow().clone();
            if let Some(menu) = menu {
                pop_above(&menu, sender);
            }
        }

        /// The comment tool: a press picks it, and a press on it in use (or
        /// a secondary click) opens its menu above it.
        #[unsafe(method(commentTool:))]
        fn comment_tool(&self, sender: &NSButton) {
            let menu = self.ivars().comment_menu.borrow().clone();
            match menu {
                Some(menu) if self.ivars().comment_tool.get() => pop_above(&menu, sender),
                _ => {
                    let _ = self.ivars().sender.try_send(sender.tag());
                }
            }
        }

        /// The + button opens its menu above itself.
        #[unsafe(method(addMenu:))]
        fn add_menu(&self, sender: &NSButton) {
            let menu = self.ivars().add_menu.borrow().clone();
            if let Some(menu) = menu {
                pop_above(&menu, sender);
            }
        }

        /// Opens the element menu waiting for this turn of the run loop.
        #[unsafe(method(showPendingMenu:))]
        fn show_pending_menu(&self, _sender: Option<&AnyObject>) {
            let pending = self.ivars().pending_menu.borrow_mut().take();
            if let Some((menu, at, view)) = pending {
                menu.popUpMenuPositioningItem_atLocation_inView(None, at, Some(&view));
            }
        }

        /// The arrow tool's button picks it, or, when it is already the
        /// tool in use, opens its styles above itself.
        #[unsafe(method(arrowTool:))]
        fn arrow_tool(&self, sender: &NSButton) {
            let menu = self.ivars().arrow_menu.borrow().clone();
            match menu {
                Some(menu) if self.ivars().arrow_in_use.get() => pop_above(&menu, sender),
                _ => {
                    let _ = self.ivars().sender.try_send(sender.tag());
                }
            }
        }
    }
);

struct ChevronState {
    hover: Cell<bool>,
    pinned: Cell<bool>,
}

define_class!(
    /// A tool button's small native disclosure chevron at its trailing foot:
    /// the button has a menu. It shows while the pointer is on the button
    /// or the tool is in use (or always, for +), as the editor's do.
    #[unsafe(super(NSImageView, NSControl, NSView, NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "PMStoryboardToolChevron"]
    #[ivars = ChevronState]
    struct Chevron;

    unsafe impl NSObjectProtocol for Chevron {}

    impl Chevron {
        #[unsafe(method(mouseEntered:))]
        fn mouse_entered(&self, _event: &NSEvent) {
            self.ivars().hover.set(true);
            self.sync();
        }

        #[unsafe(method(mouseExited:))]
        fn mouse_exited(&self, _event: &NSEvent) {
            self.ivars().hover.set(false);
            self.sync();
        }

        /// Presses go through to the button under it.
        #[unsafe(method(hitTest:))]
        fn hit_test(&self, _point: NSPoint) -> *mut NSView {
            std::ptr::null_mut()
        }
    }
);

/// The chevron's box, at the button's trailing foot.
const CHEVRON: f64 = 7.;

impl Chevron {
    /// A chevron on `button`, pinned on (shown) from the start or not.
    fn on(button: &NSButton, pinned: bool, mtm: MainThreadMarker) -> Retained<Chevron> {
        let this = Chevron::alloc(mtm).set_ivars(ChevronState { hover: Cell::new(false), pinned: Cell::new(pinned) });
        let c: Retained<Chevron> = unsafe { msg_send![super(this), initWithFrame: NSRect::ZERO] };
        if let Some(image) = symbol("chevron.down", "Menu", 6.) {
            c.setImage(Some(&image));
        }
        c.setContentTintColor(Some(&NSColor::secondaryLabelColor()));
        c.setAccessibilityElement(false);
        let (w, h) = (BUTTON, BUTTON);
        let y = if button.isFlipped() { h - CHEVRON - 2. } else { 2. };
        c.setFrame(NSRect::new(NSPoint::new(w - CHEVRON - 2., y), NSSize::new(CHEVRON, CHEVRON)));
        button.addSubview(&c);
        let area = unsafe {
            NSTrackingArea::initWithRect_options_owner_userInfo(
                NSTrackingArea::alloc(),
                NSRect::ZERO,
                NSTrackingAreaOptions::MouseEnteredAndExited | NSTrackingAreaOptions::ActiveAlways | NSTrackingAreaOptions::InVisibleRect,
                Some(&c),
                None,
            )
        };
        button.addTrackingArea(&area);
        c.sync();
        c
    }

    fn pin(&self, pinned: bool) {
        self.ivars().pinned.set(pinned);
        self.sync();
    }

    fn sync(&self) {
        self.setHidden(!(self.ivars().hover.get() || self.ivars().pinned.get()));
    }
}

/// Opens `menu` above the button that asked for it.
fn pop_above(menu: &NSMenu, sender: &NSButton) {
    let b = sender.bounds();
    let above = menu.size().height + 6.;
    let y = if sender.isFlipped() { -above } else { b.size.height + above };
    menu.popUpMenuPositioningItem_atLocation_inView(None, NSPoint::new(0., y), Some(sender));
}

/// The fix a press's `tag` names, if any.
fn fixed(tag: isize) -> Option<Fix> {
    usize::try_from(tag - FIX).ok().and_then(|i| Fix::ALL.get(i).copied())
}

/// The import item a press's `tag` names, if any.
fn inserted(tag: isize) -> Option<Insert> {
    usize::try_from(tag - INSERT).ok().and_then(|i| Insert::items().get(i).copied())
}

/// The arrow style a press's `tag` names, if any.
fn styled(tag: isize) -> Option<ArrowStyle> {
    usize::try_from(tag - ARROW_STYLE).ok().and_then(|i| ArrowStyle::ALL.get(i).copied())
}

/// The arrow tool's menu: the styles new arrows can take, the one they take
/// checked (see [`Chrome::show_arrow_style`]), under a header saying so:
/// arrows already drawn keep theirs. The tool's button opens it when
/// pressed again, and on a secondary click.
fn arrow_menu(target: &Target, mtm: MainThreadMarker) -> Retained<NSMenu> {
    let menu = NSMenu::initWithTitle(NSMenu::alloc(mtm), &NSString::from_str("Arrow"));
    menu.setAutoenablesItems(false);
    menu.addItem(&NSMenuItem::sectionHeaderWithTitle(&NSString::from_str("New Arrows"), mtm));
    for (i, style) in ArrowStyle::ALL.iter().enumerate() {
        let (_, title, glyph) = arrow_look(*style);
        let item = unsafe {
            NSMenuItem::initWithTitle_action_keyEquivalent(
                NSMenuItem::alloc(mtm),
                &NSString::from_str(title),
                Some(sel!(press:)),
                &NSString::from_str(""),
            )
        };
        unsafe { item.setTarget(Some(target)) };
        item.setTag(ARROW_STYLE + i as isize);
        if let Some(image) = symbol(glyph, title, MENU_SYMBOL) {
            item.setImage(Some(&image));
        }
        menu.addItem(&item);
    }
    menu
}

/// The bar's + menu: what can be added to the board that no tool draws.
/// What it brings in from outside the board comes first, then what its AI
/// makes.
fn add_menu(target: &Target, mtm: MainThreadMarker) -> Retained<NSMenu> {
    let menu = NSMenu::initWithTitle(NSMenu::alloc(mtm), &NSString::from_str("Add"));
    menu.setAutoenablesItems(false);
    let item = |title: &str, tag: isize| {
        let item = unsafe {
            NSMenuItem::initWithTitle_action_keyEquivalent(
                NSMenuItem::alloc(mtm),
                &NSString::from_str(title),
                Some(sel!(press:)),
                &NSString::from_str(""),
            )
        };
        unsafe { item.setTarget(Some(target)) };
        item.setTag(tag);
        item
    };
    for (i, insert) in Insert::items().into_iter().enumerate() {
        menu.addItem(&item(insert.title(), INSERT + i as isize));
    }
    menu.addItem(&NSMenuItem::separatorItem(mtm));
    menu.addItem(&item("Generate Image…", GENERATE));
    menu
}

/// The comment tool's menu: resolved threads' pins, shown or not.
fn comment_menu(target: &Target, mtm: MainThreadMarker) -> Retained<NSMenu> {
    let menu = NSMenu::initWithTitle(NSMenu::alloc(mtm), &NSString::from_str("Comments"));
    menu.setAutoenablesItems(false);
    let item = unsafe {
        NSMenuItem::initWithTitle_action_keyEquivalent(
            NSMenuItem::alloc(mtm),
            &NSString::from_str("Show Resolved Comments"),
            Some(sel!(press:)),
            &NSString::from_str(""),
        )
    };
    unsafe { item.setTarget(Some(target)) };
    item.setTag(SHOW_RESOLVED);
    menu.addItem(&item);
    menu
}

/// The window's AppKit view GPUI draws into.
pub(crate) fn gpui_view(window: &Window) -> Option<Retained<NSView>> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    let handle = HasWindowHandle::window_handle(window).ok()?;
    let RawWindowHandle::AppKit(handle) = handle.as_raw() else { return None };
    unsafe { Retained::retain(handle.ns_view.as_ptr().cast()) }
}

/// GPUI's window points as AppKit's (top-down, as slots take them).
pub fn ns_rect(b: Bounds<Pixels>) -> NSRect {
    NSRect::new(
        NSPoint::new(f64::from(f32::from(b.origin.x)), f64::from(f32::from(b.origin.y))),
        NSSize::new(f64::from(f32::from(b.size.width)), f64::from(f32::from(b.size.height))),
    )
}

/// A Liquid Glass capsule (the system's material, or the HUD material
/// before macOS 26) and the view its controls go in. The glass is the
/// system's regular style carrying the window's ground as its tint
/// ([`pm_design::glass::FLOATING_TINT`]), as the editor's tinted glass
/// does: over bright footage clear glass takes the backdrop's lightness and
/// its white symbols and titles wash out.
pub(crate) fn glass(radius: f64, mtm: MainThreadMarker) -> (Retained<NSView>, Retained<NSView>) {
    let body = NSView::initWithFrame(NSView::alloc(mtm), NSRect::ZERO);
    let glass: Retained<NSView> = if AnyClass::get(c"NSGlassEffectView").is_some() {
        let v = NSGlassEffectView::initWithFrame(NSGlassEffectView::alloc(mtm), NSRect::ZERO);
        v.setContentView(Some(&body));
        v.setCornerRadius(radius);
        v.setStyle(NSGlassEffectViewStyle::Regular);
        v.setTintColor(Some(&ns_color(theme::ui().ground).colorWithAlphaComponent(pm_design::glass::FLOATING_TINT)));
        Retained::into_super(v)
    } else {
        let v = NSVisualEffectView::initWithFrame(NSVisualEffectView::alloc(mtm), NSRect::ZERO);
        v.setMaterial(NSVisualEffectMaterial::HUDWindow);
        v.setState(NSVisualEffectState::Active);
        v.setWantsLayer(true);
        if let Some(layer) = v.layer() {
            layer.setCornerRadius(radius);
            layer.setMasksToBounds(true);
        }
        v.addSubview(&body);
        Retained::into_super(v)
    };
    (glass, body)
}

/// The slot's view: the capsule with its margin, always in the dark look
/// (the board is dark whatever the system's appearance).
pub(crate) fn slot_root(glass: &NSView, mtm: MainThreadMarker) -> Retained<NSView> {
    let root = NSView::initWithFrame(NSView::alloc(mtm), NSRect::ZERO);
    if let Some(dark) = NSAppearance::appearanceNamed(unsafe { NSAppearanceNameDarkAqua }) {
        root.setAppearance(Some(&dark));
    }
    root.addSubview(glass);
    root
}

/// Sizes the capsule and its slot view.
pub(crate) fn place_capsule(root: &NSView, glass: &NSView, body: &NSView, w: f64, h: f64) {
    root.setFrameSize(NSSize::new(w + 2. * MARGIN, h + 2. * MARGIN));
    glass.setFrame(NSRect::new(NSPoint::new(MARGIN, MARGIN), NSSize::new(w, h)));
    body.setFrame(NSRect::new(NSPoint::ZERO, NSSize::new(w, h)));
}

/// An SF Symbol at `points`, as a template so the button tints it.
pub(crate) fn symbol(name: &str, label: &str, points: f64) -> Option<Retained<NSImage>> {
    let image = NSImage::imageWithSystemSymbolName_accessibilityDescription(
        &NSString::from_str(name),
        Some(&NSString::from_str(label)),
    )?;
    let config = NSImageSymbolConfiguration::configurationWithPointSize_weight(points, unsafe { NSFontWeightRegular });
    let image = image.imageWithSymbolConfiguration(&config).unwrap_or(image);
    image.setTemplate(true);
    Some(image)
}

/// `0xRRGGBB` as an AppKit colour.
pub(crate) fn ns_color(rgb: u32) -> Retained<NSColor> {
    let f = |shift: u32| f64::from((rgb >> shift) & 0xff) / 255.;
    NSColor::colorWithSRGBRed_green_blue_alpha(f(16), f(8), f(0), 1.)
}

fn title_button(title: &str, target: &Target, action: objc2::runtime::Sel, mtm: MainThreadMarker) -> Retained<NSButton> {
    let b = unsafe { NSButton::buttonWithTitle_target_action(&NSString::from_str(title), Some(target), Some(action), mtm) };
    b.setBordered(false);
    b.setFont(Some(&NSFont::systemFontOfSize_weight(TITLE, unsafe { NSFontWeightMedium })));
    b.setContentTintColor(Some(&NSColor::labelColor()));
    b
}

pub(crate) struct Chrome {
    bar: Rc<NativeControlSlot>,
    zoom: Rc<NativeControlSlot>,
    library: Rc<NativeControlSlot>,
    bar_root: Retained<NSView>,
    bar_glass: Retained<NSView>,
    bar_body: Retained<NSView>,
    tools: Vec<(Tool, Retained<NSButton>)>,
    /// The disclosure chevrons of the tools with a menu.
    chevrons: Vec<(Tool, Retained<Chevron>)>,
    separators: Vec<(usize, Retained<NSBox>)>,
    active: Retained<NSBox>,
    /// The + button, between the tools and the AI, a separator either side.
    add: Retained<NSButton>,
    after_add: Retained<NSBox>,
    model: Retained<NSButton>,
    zoom_button: Retained<NSButton>,
    /// Each capsule's size (its slot adds the margin).
    bar_size: (f64, f64),
    zoom_size: (f64, f64),
    library_size: (f64, f64),
    shown_tool: Option<Tool>,
    shown_arrow: Option<ArrowStyle>,
    shown_zoom: i64,
    shown_model: String,
    shown_tip: String,
    /// Where the bar's slot was last painted, in the window.
    bar_at: Rc<Cell<Bounds<Pixels>>>,
    target: Retained<Target>,
    /// GPUI's view, where an element's menu opens.
    view: Retained<NSView>,
}

impl Chrome {
    /// The chrome for a canvas in `window`; none outside an AppKit window.
    pub(crate) fn new(window: &Window, cx: &mut Context<Canvas>) -> Option<Chrome> {
        let gpui = gpui_view(window)?;
        let mtm = MainThreadMarker::new()?;
        let (tx, rx) = async_channel::bounded::<isize>(32);
        let target: Retained<Target> = unsafe {
            msg_send![
                super(Target::alloc(mtm).set_ivars(TargetState {
                    sender: tx,
                    zoom_menu: RefCell::new(None),
                    add_menu: RefCell::new(None),
                    comment_menu: RefCell::new(None),
                    comment_tool: Cell::new(false),
                    arrow_menu: RefCell::new(None),
                    arrow_in_use: Cell::new(false),
                    pending_menu: RefCell::new(None),
                })),
                init
            ]
        };
        let styles = arrow_menu(&target, mtm);
        target.ivars().arrow_menu.replace(Some(styles.clone()));
        cx.spawn_in(window, async move |this, cx| {
            while let Ok(tag) = rx.recv().await {
                if this.update_in(cx, |c, window, cx| c.chrome_pressed(tag, window, cx)).is_err() {
                    break;
                }
            }
        })
        .detach();

        // The tool bar.
        let (bar_glass, bar_body) = glass(BAR_RADIUS, mtm);
        let active = NSBox::initWithFrame(NSBox::alloc(mtm), NSRect::ZERO);
        active.setBoxType(NSBoxType::Custom);
        active.setTitlePosition(NSTitlePosition::NoTitle);
        active.setBorderWidth(0.);
        active.setCornerRadius(INNER_RADIUS);
        active.setFillColor(&NSColor::colorWithWhite_alpha(1., ACTIVE));
        active.setHidden(true);
        bar_body.addSubview(&active);
        let mut tools = Vec::new();
        let mut chevrons = Vec::new();
        let mut separators = Vec::new();
        for (g, group) in Tool::GROUPS.iter().enumerate() {
            if g > 0 {
                let sep = NSBox::initWithFrame(NSBox::alloc(mtm), NSRect::new(NSPoint::ZERO, NSSize::new(1., SEPARATOR)));
                sep.setBoxType(NSBoxType::Separator);
                bar_body.addSubview(&sep);
                separators.push((tools.len(), sep));
            }
            for tool in group.iter().copied() {
                let index = Tool::all().position(|t| t == tool).unwrap_or(0) as isize;
                let label = format!("{} ({})", tool.name(), tool.key().to_uppercase());
                let action = if tool == Tool::Arrow { sel!(arrowTool:) } else { sel!(press:) };
                let b = match symbol(tool.symbol(), tool.name(), SYMBOL) {
                    Some(image) => unsafe { NSButton::buttonWithImage_target_action(&image, Some(&target), Some(action), mtm) },
                    None => unsafe { NSButton::buttonWithTitle_target_action(&NSString::from_str(tool.name()), Some(&target), Some(action), mtm) },
                };
                if tool == Tool::Arrow {
                    unsafe { b.setMenu(Some(&styles)) };
                }
                b.setBezelStyle(NSBezelStyle::Toolbar);
                b.setShowsBorderOnlyWhileMouseInside(true);
                b.setContentTintColor(Some(&NSColor::labelColor()));
                b.setTag(index);
                let label = if tool == Tool::Comment { format!("{label}\nAgain: Show Resolved Comments") } else { label };
                b.setToolTip(Some(&NSString::from_str(&label)));
                b.setAccessibilityLabel(Some(&NSString::from_str(tool.name())));
                if tool == Tool::Comment {
                    let menu = comment_menu(&target, mtm);
                    unsafe {
                        b.setAction(Some(sel!(commentTool:)));
                        b.setMenu(Some(&menu));
                    }
                    target.ivars().comment_menu.replace(Some(menu));
                }
                if matches!(tool, Tool::Arrow | Tool::Comment) {
                    chevrons.push((tool, Chevron::on(&b, false, mtm)));
                }
                bar_body.addSubview(&b);
                tools.push((tool, b));
            }
        }
        let sep = NSBox::initWithFrame(NSBox::alloc(mtm), NSRect::new(NSPoint::ZERO, NSSize::new(1., SEPARATOR)));
        sep.setBoxType(NSBoxType::Separator);
        bar_body.addSubview(&sep);
        separators.push((tools.len(), sep));
        let add = match symbol("plus", "Add", SYMBOL) {
            Some(image) => unsafe { NSButton::buttonWithImage_target_action(&image, Some(&target), Some(sel!(addMenu:)), mtm) },
            None => unsafe { NSButton::buttonWithTitle_target_action(&NSString::from_str("+"), Some(&target), Some(sel!(addMenu:)), mtm) },
        };
        add.setBezelStyle(NSBezelStyle::Toolbar);
        add.setShowsBorderOnlyWhileMouseInside(true);
        add.setContentTintColor(Some(&NSColor::labelColor()));
        add.setToolTip(Some(&NSString::from_str("Add")));
        add.setAccessibilityLabel(Some(&NSString::from_str("Add")));
        let _ = Chevron::on(&add, true, mtm);
        bar_body.addSubview(&add);
        target.ivars().add_menu.replace(Some(add_menu(&target, mtm)));
        let after_add = NSBox::initWithFrame(NSBox::alloc(mtm), NSRect::new(NSPoint::ZERO, NSSize::new(1., SEPARATOR)));
        after_add.setBoxType(NSBoxType::Separator);
        bar_body.addSubview(&after_add);
        let model = unsafe {
            NSButton::buttonWithTitle_target_action(&NSString::from_str("AI"), Some(&target), Some(sel!(press:)), mtm)
        };
        model.setBezelStyle(NSBezelStyle::Toolbar);
        model.setShowsBorderOnlyWhileMouseInside(true);
        model.setContentTintColor(Some(&NSColor::labelColor()));
        model.setFont(Some(&NSFont::systemFontOfSize_weight(TITLE, unsafe { NSFontWeightMedium })));
        if let Some(chevron) = symbol("chevron.up.chevron.down", "Choose", 10.) {
            model.setImage(Some(&chevron));
            model.setImagePosition(NSCellImagePosition::ImageTrailing);
        }
        model.setTag(MODEL);
        bar_body.addSubview(&model);
        let bar_root = slot_root(&bar_glass, mtm);
        let bar = Rc::new(NativeControlSlot::new(&gpui, bar_root.clone()));

        // The zoom pill: a fixed width that fits 1600 % in tabular figures.
        let (zoom_glass, zoom_body) = glass(PILL / 2., mtm);
        let zoom_button = title_button("100%", &target, sel!(zoomMenu:), mtm);
        zoom_button.setFont(Some(&NSFont::monospacedDigitSystemFontOfSize_weight(TITLE, unsafe { NSFontWeightMedium })));
        zoom_button.setTitle(&NSString::from_str("1600%"));
        zoom_button.sizeToFit();
        let zoom_w = (zoom_button.frame().size.width + 2. * TITLE_PAD).ceil();
        zoom_button.setTitle(&NSString::from_str("100%"));
        zoom_button.setFrame(NSRect::new(NSPoint::ZERO, NSSize::new(zoom_w, PILL)));
        zoom_button.setToolTip(Some(&NSString::from_str("Zoom")));
        zoom_body.addSubview(&zoom_button);
        let zoom_root = slot_root(&zoom_glass, mtm);
        place_capsule(&zoom_root, &zoom_glass, &zoom_body, zoom_w, PILL);
        let zoom = Rc::new(NativeControlSlot::new(&gpui, zoom_root));
        let menu = NSMenu::initWithTitle(NSMenu::alloc(mtm), &NSString::from_str("Zoom"));
        menu.setAutoenablesItems(false);
        for (title, key, shift, tag) in [
            ("Zoom In", "=", false, ZOOM_IN),
            ("Zoom Out", "-", false, ZOOM_OUT),
            ("", "", false, 0),
            ("Zoom to Fit", "1", true, ZOOM_FIT),
            ("Zoom to Selection", "2", true, ZOOM_SELECTION),
            ("Zoom to 100%", "0", false, ZOOM_ACTUAL),
        ] {
            if title.is_empty() {
                menu.addItem(&NSMenuItem::separatorItem(mtm));
                continue;
            }
            let item = unsafe {
                NSMenuItem::initWithTitle_action_keyEquivalent(
                    NSMenuItem::alloc(mtm),
                    &NSString::from_str(title),
                    Some(sel!(press:)),
                    &NSString::from_str(key),
                )
            };
            item.setKeyEquivalentModifierMask(if shift { NSEventModifierFlags::Shift } else { NSEventModifierFlags::Command });
            unsafe { item.setTarget(Some(&target)) };
            item.setTag(tag);
            menu.addItem(&item);
        }
        target.ivars().zoom_menu.replace(Some(menu));

        // The Library button.
        let (library_glass, library_body) = glass(PILL / 2., mtm);
        let library_button = title_button("Library", &target, sel!(press:), mtm);
        if let Some(folder) = symbol("folder", "Library", 15.) {
            library_button.setImage(Some(&folder));
            library_button.setImagePosition(NSCellImagePosition::ImageLeading);
            library_button.setImageHugsTitle(true);
        }
        library_button.setTag(LIBRARY);
        library_button.sizeToFit();
        let library_w = (library_button.frame().size.width + 2. * TITLE_PAD).ceil();
        library_button.setFrame(NSRect::new(NSPoint::ZERO, NSSize::new(library_w, PILL)));
        library_body.addSubview(&library_button);
        let library_root = slot_root(&library_glass, mtm);
        place_capsule(&library_root, &library_glass, &library_body, library_w, PILL);
        let library = Rc::new(NativeControlSlot::new(&gpui, library_root));

        let mut chrome = Chrome {
            bar,
            zoom,
            library,
            bar_root,
            bar_glass,
            bar_body,
            tools,
            chevrons,
            separators,
            active,
            add,
            after_add,
            model,
            zoom_button,
            bar_size: (0., BAR),
            zoom_size: (zoom_w, PILL),
            library_size: (library_w, PILL),
            shown_tool: None,
            shown_arrow: None,
            shown_zoom: 100,
            shown_model: String::new(),
            shown_tip: String::new(),
            bar_at: Rc::new(Cell::new(Bounds::default())),
            target,
            view: gpui,
        };
        chrome.layout_bar();
        Some(chrome)
    }

    /// An element's menu of `fixes` at `at` in the window, opened on the
    /// next turn of the run loop so its tracking never nests inside GPUI's
    /// event dispatch; a choice comes back as a press.
    pub(crate) fn element_menu(&self, fixes: &[Fix], at: Point<Pixels>) {
        let Some(mtm) = MainThreadMarker::new() else { return };
        let menu = NSMenu::initWithTitle(NSMenu::alloc(mtm), &NSString::from_str(""));
        menu.setAutoenablesItems(false);
        for (i, fix) in Fix::ALL.iter().enumerate().filter(|(_, f)| fixes.contains(f)) {
            let item = unsafe {
                NSMenuItem::initWithTitle_action_keyEquivalent(
                    NSMenuItem::alloc(mtm),
                    &NSString::from_str(fix.title()),
                    Some(sel!(press:)),
                    &NSString::from_str(""),
                )
            };
            unsafe { item.setTarget(Some(&self.target)) };
            item.setTag(FIX + i as isize);
            menu.addItem(&item);
        }
        let (x, y) = (f64::from(f32::from(at.x)), f64::from(f32::from(at.y)));
        let at = if self.view.isFlipped() {
            NSPoint::new(x, y)
        } else {
            NSPoint::new(x, self.view.bounds().size.height - y)
        };
        self.target.ivars().pending_menu.replace(Some((menu, at, self.view.clone())));
        unsafe {
            let _: () = msg_send![
                &*self.target,
                performSelector: sel!(showPendingMenu:),
                withObject: std::ptr::null::<AnyObject>(),
                afterDelay: 0.0f64
            ];
        }
    }

    /// Lays the bar out left to right: the tool groups between separators,
    /// then the + button and the AI, each after one.
    fn layout_bar(&mut self) {
        let mut x = PAD;
        let mut first = true;
        let mut sep = self.separators.iter().peekable();
        for (i, (_, b)) in self.tools.iter().enumerate() {
            if let Some((_, s)) = sep.next_if(|(at, _)| *at == i) {
                x += GAP;
                s.setFrame(NSRect::new(NSPoint::new(x, (BAR - SEPARATOR) / 2.), NSSize::new(1., SEPARATOR)));
                x += 1.;
            }
            if !first {
                x += GAP;
            }
            first = false;
            b.setFrame(NSRect::new(NSPoint::new(x, PAD), NSSize::new(BUTTON, BUTTON)));
            x += BUTTON;
        }
        if let Some((_, s)) = sep.next() {
            x += GAP;
            s.setFrame(NSRect::new(NSPoint::new(x, (BAR - SEPARATOR) / 2.), NSSize::new(1., SEPARATOR)));
            x += 1. + GAP;
        }
        self.add.setFrame(NSRect::new(NSPoint::new(x, PAD), NSSize::new(BUTTON, BUTTON)));
        x += BUTTON + GAP;
        self.after_add.setFrame(NSRect::new(NSPoint::new(x, (BAR - SEPARATOR) / 2.), NSSize::new(1., SEPARATOR)));
        x += 1. + GAP;
        self.model.sizeToFit();
        let w = (self.model.frame().size.width + 2. * (TITLE_PAD - GAP)).ceil();
        self.model.setFrame(NSRect::new(NSPoint::new(x, PAD), NSSize::new(w, BUTTON)));
        x += w + PAD;
        self.bar_size = (x, BAR);
        place_capsule(&self.bar_root, &self.bar_glass, &self.bar_body, x, BAR);
        if let Some(tool) = self.shown_tool {
            self.shown_tool = None;
            self.show_tool(tool);
        }
    }

    /// The active tool's fill moves under its button at once (tools switch
    /// in 0 ms).
    pub(crate) fn show_tool(&mut self, tool: Tool) {
        if self.shown_tool == Some(tool) {
            return;
        }
        self.shown_tool = Some(tool);
        self.target.ivars().comment_tool.set(tool == Tool::Comment);
        self.target.ivars().arrow_in_use.set(tool == Tool::Arrow);
        for (t, b) in &self.tools {
            let on = *t == tool;
            b.setState(if on { NSControlStateValueOn } else { NSControlStateValueOff });
            if on {
                self.active.setFrame(b.frame());
                self.active.setHidden(false);
            }
        }
        for (t, c) in &self.chevrons {
            c.pin(*t == tool);
        }
    }

    /// Whether the comment tool's menu checks Show Resolved Comments.
    pub(crate) fn show_resolved(&self, shown: bool) {
        let state = if shown { NSControlStateValueOn } else { NSControlStateValueOff };
        if let Some(item) = self.target.ivars().comment_menu.borrow().as_ref().and_then(|m| m.itemWithTag(SHOW_RESOLVED)) {
            item.setState(state);
        }
    }

    /// The style new arrows take, on the arrow tool's button (its symbol,
    /// tooltip and name) and checked in its menu.
    pub(crate) fn show_arrow_style(&mut self, style: ArrowStyle) {
        if self.shown_arrow == Some(style) {
            return;
        }
        self.shown_arrow = Some(style);
        let (name, _, glyph) = arrow_look(style);
        if let Some((_, b)) = self.tools.iter().find(|(t, _)| *t == Tool::Arrow) {
            if let Some(image) = symbol(glyph, name, SYMBOL) {
                b.setImage(Some(&image));
            }
            let other = match style {
                ArrowStyle::Curved => "straight",
                ArrowStyle::Straight => "curved",
            };
            let key = Tool::Arrow.key().to_uppercase();
            b.setToolTip(Some(&NSString::from_str(&format!("{name} ({key})\n{key} again: {other}"))));
            b.setAccessibilityLabel(Some(&NSString::from_str(name)));
        }
        if let Some(menu) = self.target.ivars().arrow_menu.borrow().as_ref() {
            for item in menu.itemArray() {
                let on = styled(item.tag()) == Some(style);
                item.setState(if on { NSControlStateValueOn } else { NSControlStateValueOff });
            }
        }
    }

    /// The zoom, a whole percent.
    pub(crate) fn show_zoom(&mut self, zoom: f64) {
        let percent = (zoom * 100.).round() as i64;
        if percent == self.shown_zoom {
            return;
        }
        self.shown_zoom = percent;
        self.zoom_button.setTitle(&NSString::from_str(&format!("{percent}%")));
    }

    /// The storyboard's AI, by name.
    pub(crate) fn show_model(&mut self, label: &str, tip: &str) {
        if self.shown_tip != tip {
            self.shown_tip = tip.to_owned();
            self.model.setToolTip(Some(&NSString::from_str(tip)));
        }
        if self.shown_model == label {
            return;
        }
        self.shown_model = label.to_owned();
        self.model.setTitle(&NSString::from_str(label));
        self.model.setAccessibilityLabel(Some(&NSString::from_str(&format!("AI: {label}"))));
        self.layout_bar();
    }

    /// The AI's button, in window points (where its chooser opens).
    pub(crate) fn model_anchor(&self) -> Bounds<Pixels> {
        let at = self.bar_at.get();
        let f = self.model.frame();
        let top = MARGIN + (self.bar_size.1 - (f.origin.y + f.size.height));
        Bounds::new(
            point(at.origin.x + px((MARGIN + f.origin.x) as f32), at.origin.y + px(top as f32)),
            size(px(f.size.width as f32), px(f.size.height as f32)),
        )
    }
}

/// A native slot's place in the layout: GPUI sizes it and stages it where it
/// is painted.
fn slot(id: &'static str, slot: Rc<NativeControlSlot>, capsule: (f64, f64), at: Option<Rc<Cell<Bounds<Pixels>>>>) -> Stateful<Div> {
    let (w, h) = ((capsule.0 + 2. * MARGIN) as f32, (capsule.1 + 2. * MARGIN) as f32);
    div().id(id).w(px(w)).h(px(h)).flex_none().child(
        canvas(
            |_, _, _| (),
            move |bounds, _, window, _| {
                if let Some(at) = &at {
                    at.set(bounds);
                }
                slot.stage_alpha(1.);
                match pm_shell::slot_stage::place(bounds, window.content_mask(), window) {
                    pm_shell::slot_stage::Place::Window { bounds, clip, fade } => slot.stage_with_scroll_fade(bounds, clip, fade),
                    pm_shell::slot_stage::Place::Region { id, bounds, clip } => slot.stage_in_region(id, bounds, clip),
                }
            },
        )
        .absolute()
        .inset_0(),
    )
}

impl Canvas {
    /// The bar, the zoom pill and the Library button, floating over the board.
    pub(crate) fn chrome_elements(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> Vec<AnyElement> {
        let Some(chrome) = self.chrome.as_ref() else { return Vec::new() };
        let edge = px((EDGE - MARGIN) as f32);
        vec![
            div()
                .absolute()
                .left_0()
                .right_0()
                .bottom(edge)
                .flex()
                .justify_center()
                .child(slot("storyboard-tools", chrome.bar.clone(), chrome.bar_size, Some(chrome.bar_at.clone())))
                .into_any_element(),
            div()
                .absolute()
                .left(edge)
                .bottom(edge)
                .child(slot("storyboard-library", chrome.library.clone(), chrome.library_size, None))
                .into_any_element(),
            div()
                .absolute()
                .right(edge)
                .bottom(edge)
                .child(slot("storyboard-zoom", chrome.zoom.clone(), chrome.zoom_size, None))
                .into_any_element(),
        ]
    }

    /// Shows the canvas's state in the chrome: the tool, the zoom and the AI.
    pub(crate) fn sync_chrome(&mut self, cx: &mut Context<Self>) {
        let label = self.model_label(cx);
        let tip = match self.image_maker(cx) {
            Maker::Ready(name) => format!("Project Agent: {label}\nImages: {name}"),
            Maker::Blocked(why) => format!("Project Agent: {label}\nImages: {why}"),
            Maker::Unknown => format!("Project Agent: {label}"),
        };
        let (tool, style, zoom) = (self.tool, self.arrow_style, self.camera.zoom);
        let resolved = self.show_resolved;
        if let Some(chrome) = self.chrome.as_mut() {
            chrome.show_tool(tool);
            chrome.show_resolved(resolved);
            chrome.show_arrow_style(style);
            chrome.show_zoom(zoom);
            chrome.show_model(&label, &tip);
        }
    }

    /// The storyboard's project agent as the bar names it: its own choice,
    /// or the one its host would use (a board that chose only its images
    /// names no agent model).
    fn model_label(&self, cx: &App) -> String {
        let doc = self.board.read(cx).doc();
        doc.model
            .as_ref()
            .filter(|m| !m.model.is_empty())
            .map(|m| m.label.clone().unwrap_or_else(|| m.model.clone()))
            .or_else(|| self.default_model.clone())
            .unwrap_or_else(|| "Choose AI".into())
    }

    fn chrome_pressed(&mut self, tag: isize, window: &mut Window, cx: &mut Context<Self>) {
        match tag {
            MODEL => {
                if let Some(chrome) = self.chrome.as_ref() {
                    cx.emit(CanvasEvent::Model { anchor: chrome.model_anchor() });
                }
            }
            LIBRARY => cx.emit(CanvasEvent::Library),
            GENERATE => self.begin_prompt(cx),
            SHOW_RESOLVED => self.set_show_resolved(!self.show_resolved, cx),
            ZOOM_IN => self.zoom_step(false, cx),
            ZOOM_OUT => self.zoom_step(true, cx),
            ZOOM_FIT => self.zoom_fit(cx),
            ZOOM_SELECTION => self.zoom_selection(cx),
            ZOOM_ACTUAL => self.zoom_actual(cx),
            index => {
                if let Some(item) = inserted(index) {
                    self.insert(item, window, cx);
                } else if let Some(fix) = fixed(index) {
                    self.element_menu_chosen(fix, window, cx);
                } else if let Some(style) = styled(index) {
                    self.set_arrow_style(style, cx);
                    self.set_tool(Tool::Arrow, cx);
                } else if let Some(tool) = usize::try_from(index).ok().and_then(|i| Tool::all().nth(i)) {
                    self.set_tool(tool, cx);
                }
            }
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    // `gpui::*` brings GPUI's own `test` attribute; these are plain tests.
    use core::prelude::v1::test;

    #[test]
    fn the_add_menus_import_items_keep_tags_of_their_own() {
        assert_eq!(inserted(INSERT), Some(Insert::Files));
        assert_eq!(inserted(INSERT + 1), Some(Insert::YouTube));
        assert_eq!(inserted(INSERT + Insert::items().len() as isize), None);
        for tag in [GENERATE, MODEL, LIBRARY, ZOOM_IN, ZOOM_ACTUAL, SHOW_RESOLVED] {
            assert_eq!(inserted(tag), None, "{tag}");
        }
        for tool in 0..Tool::all().count() as isize {
            assert_eq!(inserted(tool), None, "a tool's press is never an import");
        }
    }

    #[test]
    fn the_arrow_tools_styles_keep_tags_of_their_own() {
        assert_eq!(styled(ARROW_STYLE), Some(ArrowStyle::Curved));
        assert_eq!(styled(ARROW_STYLE + 1), Some(ArrowStyle::Straight));
        assert_eq!(styled(ARROW_STYLE + ArrowStyle::ALL.len() as isize), None);
        for tag in (0..Tool::all().count() as isize).chain([GENERATE, MODEL, LIBRARY, ZOOM_IN, ZOOM_ACTUAL, INSERT, INSERT + 1, SHOW_RESOLVED]) {
            assert_eq!(styled(tag), None, "{tag}");
        }
        for (i, _) in ArrowStyle::ALL.iter().enumerate() {
            assert_eq!(inserted(ARROW_STYLE + i as isize), None, "a style is never an import");
        }
    }

    #[test]
    fn an_element_menus_fixes_keep_tags_of_their_own() {
        assert_eq!(fixed(FIX), Some(Fix::Locate));
        assert_eq!(fixed(FIX + 1), Some(Fix::TryAgain));
        assert_eq!(fixed(FIX + Fix::ALL.len() as isize), None);
        for (i, _) in Fix::ALL.iter().enumerate() {
            let tag = FIX + i as isize;
            assert!(inserted(tag).is_none() && styled(tag).is_none(), "{tag}");
        }
        let others = [MODEL, LIBRARY, ZOOM_ACTUAL, GENERATE, INSERT, ARROW_STYLE + 1, SHOW_RESOLVED];
        for tag in (0..Tool::all().count() as isize).chain(others) {
            assert_eq!(fixed(tag), None, "{tag}");
        }
    }
}
