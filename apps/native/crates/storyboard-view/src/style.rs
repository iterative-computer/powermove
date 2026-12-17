//! A selection's style from a right-click: its notes' paper as the system's
//! colour palette and its texts' size and weight, in a compact native menu
//! at the pointer, never a standing inspector. The colours are the notes'
//! own (the board's palette, [`theme::note_colors`]); each choice is one
//! edit and one undo step for every selected element it applies to, a
//! text's box following its new type. Selected arrows convert between
//! curved and straight here, and only here: the arrow tool's style is for
//! the arrows drawn next.
use crate::{canvas::Canvas, chrome, edit, theme};
use gpui::*;
use objc2::{
    DefinedClass, MainThreadMarker, MainThreadOnly, Message, define_class, msg_send,
    rc::Retained,
    runtime::AnyObject,
    sel,
};
use objc2_app_kit::*;
use objc2_foundation::{NSArray, NSObject, NSObjectProtocol, NSPoint, NSString};
use pm_storyboard::{ArrowStyle, Document, Element, Id, Kind, NoteColor, Op, Text, Weight};
use std::cell::RefCell;

/// A style the menu gives the selection.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Style {
    /// A note's paper.
    Color(NoteColor),
    /// A text's size, in points at 100 %.
    Size(f64),
    Weight(Weight),
    /// A selected arrow's path.
    Arrow(ArrowStyle),
}

/// The notes' colours, in the palette's order.
pub const COLORS: [NoteColor; 7] = [
    NoteColor::Gray,
    NoteColor::Pink,
    NoteColor::Orange,
    NoteColor::Yellow,
    NoteColor::Green,
    NoteColor::Blue,
    NoteColor::Violet,
];

/// The weights a text takes, lightest first.
pub const WEIGHTS: [Weight; 4] = [Weight::Regular, Weight::Medium, Weight::Semibold, Weight::Bold];

/// The menu's tags: an item's index in its list, from these.
const COLOR: isize = 100;
const SIZE: isize = 200;
const WEIGHT: isize = 300;
const ARROW: isize = 400;

impl Style {
    fn tag(self) -> isize {
        let at = |i: Option<usize>| i.map_or(-1, |i| i as isize);
        match self {
            Style::Color(c) => COLOR + at(COLORS.iter().position(|x| *x == c)),
            Style::Size(s) => SIZE + at(theme::TEXT_SIZES.iter().position(|x| (x - s).abs() < 0.01)),
            Style::Weight(w) => WEIGHT + at(WEIGHTS.iter().position(|x| *x == w)),
            Style::Arrow(a) => ARROW + at(ArrowStyle::ALL.iter().position(|x| *x == a)),
        }
    }

    /// The style a menu item's tag names.
    fn of(tag: isize) -> Option<Style> {
        let at = |from: isize| usize::try_from(tag - from).ok();
        match tag {
            t if t >= ARROW => at(ARROW).and_then(|i| ArrowStyle::ALL.get(i)).map(|a| Style::Arrow(*a)),
            t if t >= WEIGHT => at(WEIGHT).and_then(|i| WEIGHTS.get(i)).map(|w| Style::Weight(*w)),
            t if t >= SIZE => at(SIZE).and_then(|i| theme::TEXT_SIZES.get(i)).map(|s| Style::Size(*s)),
            t if t >= COLOR => at(COLOR).and_then(|i| COLORS.get(i)).map(|c| Style::Color(*c)),
            _ => None,
        }
    }

    /// What the menu calls it.
    pub fn title(self) -> String {
        match self {
            Style::Color(c) => capitalized(c.name()),
            Style::Size(s) => format!("{s} pt"),
            Style::Weight(w) => capitalized(w.name()),
            Style::Arrow(ArrowStyle::Curved) => "Convert to Curved".into(),
            Style::Arrow(ArrowStyle::Straight) => "Convert to Straight".into(),
        }
    }
}

fn capitalized(name: &str) -> String {
    let mut chars = name.chars();
    chars.next().map(|c| c.to_uppercase().chain(chars).collect()).unwrap_or_default()
}

/// A colour's swatch in the palette: its ink, the colour the note reads
/// as (the gray note's, a gray that reads as one).
fn swatch(color: NoteColor) -> u32 {
    theme::note_colors(color).swatch
}

/// What a selection's notes and texts have now: how many of each, and the
/// colour, size and weight they all share, when they share one.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Styled {
    pub notes: usize,
    pub texts: usize,
    pub color: Option<NoteColor>,
    pub size: Option<f64>,
    pub weight: Option<Weight>,
    pub arrows: usize,
    pub arrow: Option<ArrowStyle>,
}

pub fn styled(doc: &Document, ids: &[Id]) -> Styled {
    fn shared<T: Copy + PartialEq>(all: &[T]) -> Option<T> {
        let first = *all.first()?;
        all.iter().all(|x| *x == first).then_some(first)
    }
    let (mut colors, mut sizes, mut weights, mut arrows) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for e in ids.iter().filter_map(|id| doc.element(*id)) {
        match &e.kind {
            Kind::Note(n) => colors.push(n.color),
            Kind::Text(t) => {
                sizes.push(t.size);
                weights.push(t.weight);
            }
            Kind::Arrow(a) => arrows.push(a.style),
            _ => {}
        }
    }
    Styled {
        notes: colors.len(),
        texts: sizes.len(),
        color: shared(&colors),
        size: shared(&sizes),
        weight: shared(&weights),
        arrows: arrows.len(),
        arrow: shared(&arrows),
    }
}

/// The ops that give the selection `style`: a colour to its notes, a size
/// or weight to its texts, each text's box as `fit` measures it (its width
/// and height for the new type). Elements it does not apply to, or that
/// have it already, are left alone.
pub fn ops(doc: &Document, ids: &[Id], style: Style, mut fit: impl FnMut(&Element, &Text) -> (f64, f64)) -> Vec<Op> {
    let mut ops = Vec::new();
    for e in ids.iter().filter_map(|id| doc.element(*id)) {
        let set = |key: &str, value: serde_json::Value| {
            let mut set = serde_json::Map::new();
            set.insert(key.into(), value);
            Op::Update { id: e.id, set }
        };
        match (&e.kind, style) {
            (Kind::Note(n), Style::Color(c)) if n.color != c => ops.push(set("color", c.name().into())),
            (Kind::Arrow(a), Style::Arrow(s)) if a.style != s => ops.push(set("style", serde_json::to_value(s).unwrap_or_default())),
            (Kind::Text(t), Style::Size(_) | Style::Weight(_)) => {
                let mut new = t.clone();
                match style {
                    Style::Size(s) => new.size = s,
                    Style::Weight(w) => new.weight = w,
                    Style::Color(_) | Style::Arrow(_) => {}
                }
                if new == *t {
                    continue;
                }
                ops.push(match style {
                    Style::Size(s) => set("size", s.into()),
                    _ => set("weight", new.weight.name().into()),
                });
                let (w, h) = fit(e, &new);
                ops.push(Op::Resize { id: e.id, x: e.x, y: e.y, w, h });
            }
            _ => {}
        }
    }
    ops
}

struct MenuState {
    sender: async_channel::Sender<isize>,
    /// The menu to show on the next turn of the run loop, where, and in what.
    pending: RefCell<Option<(Retained<NSMenu>, NSPoint, Retained<NSView>)>>,
    /// The menu on screen, while it is.
    open: RefCell<Option<Retained<NSMenu>>>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "PMStoryboardStyleMenu"]
    #[ivars = MenuState]
    struct MenuTarget;

    unsafe impl NSObjectProtocol for MenuTarget {}

    impl MenuTarget {
        #[unsafe(method(press:))]
        fn press(&self, sender: &AnyObject) {
            let tag: isize = unsafe { msg_send![sender, tag] };
            let _ = self.ivars().sender.try_send(tag);
        }

        /// Shows the menu waiting, outside GPUI's event dispatch.
        #[unsafe(method(showPending:))]
        fn show_pending(&self, _sender: Option<&AnyObject>) {
            let pending = self.ivars().pending.borrow_mut().take();
            if let Some((menu, at, view)) = pending {
                self.ivars().open.replace(Some(menu.clone()));
                menu.popUpMenuPositioningItem_atLocation_inView(None, at, Some(&view));
                self.ivars().open.replace(None);
            }
        }
    }
);

/// The style menu's AppKit side: the target its items press, and the view
/// it opens over.
pub(crate) struct StyleMenu {
    target: Retained<MenuTarget>,
    view: Retained<NSView>,
}

impl StyleMenu {
    pub(crate) fn new(window: &mut Window, cx: &mut Context<Canvas>) -> Option<StyleMenu> {
        let view = chrome::gpui_view(window)?;
        let mtm = MainThreadMarker::new()?;
        let (tx, rx) = async_channel::bounded::<isize>(8);
        let target: Retained<MenuTarget> =
            unsafe { msg_send![super(MenuTarget::alloc(mtm).set_ivars(MenuState { sender: tx, pending: RefCell::new(None), open: RefCell::new(None) })), init] };
        cx.spawn_in(window, async move |this, cx| {
            while let Ok(tag) = rx.recv().await {
                let Some(style) = Style::of(tag) else { continue };
                if this.update_in(cx, |c, window, cx| c.give_style(style, window, cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
        Some(StyleMenu { target, view })
    }

    fn item(&self, title: &str, tag: isize, on: bool, mtm: MainThreadMarker) -> Retained<NSMenuItem> {
        let item = unsafe {
            NSMenuItem::initWithTitle_action_keyEquivalent(
                NSMenuItem::alloc(mtm),
                &NSString::from_str(title),
                Some(sel!(press:)),
                &NSString::from_str(""),
            )
        };
        unsafe { item.setTarget(Some(&self.target)) };
        item.setTag(tag);
        item.setState(if on { NSControlStateValueOn } else { NSControlStateValueOff });
        item
    }

    /// The notes' colours as the system's palette row, `current` checked.
    /// Each swatch presses the menu's target with its colour's tag, as every
    /// other item does.
    fn palette(&self, current: Option<NoteColor>, mtm: MainThreadMarker) -> Retained<NSMenu> {
        let colors: Vec<Retained<NSColor>> = COLORS.iter().map(|c| chrome::ns_color(swatch(*c))).collect();
        let titles: Vec<Retained<NSString>> = COLORS.iter().map(|c| NSString::from_str(&Style::Color(*c).title())).collect();
        let palette = NSMenu::paletteMenuWithColors_titles_selectionHandler(
            &NSArray::from_retained_slice(&colors),
            &NSArray::from_retained_slice(&titles),
            None,
            mtm,
        );
        palette.setSelectionMode(NSMenuSelectionMode::SelectOne);
        for (i, color) in COLORS.iter().enumerate() {
            let Some(item) = palette.itemAtIndex(i as isize) else { continue };
            unsafe {
                item.setTarget(Some(&self.target));
                item.setAction(Some(sel!(press:)));
            }
            item.setTag(Style::Color(*color).tag());
            item.setState(if current == Some(*color) { NSControlStateValueOn } else { NSControlStateValueOff });
        }
        palette
    }

    /// A submenu of `styles`, the one the selection has checked.
    fn choices(&self, title: &str, styles: impl Iterator<Item = Style>, has: impl Fn(Style) -> bool, mtm: MainThreadMarker) -> Retained<NSMenuItem> {
        let menu = NSMenu::initWithTitle(NSMenu::alloc(mtm), &NSString::from_str(title));
        menu.setAutoenablesItems(false);
        for s in styles {
            menu.addItem(&self.item(&s.title(), s.tag(), has(s), mtm));
        }
        let holder = unsafe {
            NSMenuItem::initWithTitle_action_keyEquivalent(NSMenuItem::alloc(mtm), &NSString::from_str(title), None, &NSString::from_str(""))
        };
        holder.setSubmenu(Some(&menu));
        holder
    }

    /// The menu for a selection that has `styled`: the notes' palette, the
    /// texts' size and weight.
    fn menu(&self, styled: &Styled, mtm: MainThreadMarker) -> Retained<NSMenu> {
        let menu = NSMenu::initWithTitle(NSMenu::alloc(mtm), &NSString::from_str("Style"));
        menu.setAutoenablesItems(false);
        if let Some(dark) = NSAppearance::appearanceNamed(unsafe { NSAppearanceNameDarkAqua }) {
            menu.setAppearance(Some(&dark));
        }
        if styled.notes > 0 {
            let holder = unsafe {
                NSMenuItem::initWithTitle_action_keyEquivalent(NSMenuItem::alloc(mtm), &NSString::from_str("Color"), None, &NSString::from_str(""))
            };
            holder.setSubmenu(Some(&self.palette(styled.color, mtm)));
            menu.addItem(&holder);
        }
        if styled.texts > 0 {
            if styled.notes > 0 {
                menu.addItem(&NSMenuItem::separatorItem(mtm));
            }
            let size = styled.size;
            let sizes = theme::TEXT_SIZES.iter().map(|s| Style::Size(*s));
            menu.addItem(&self.choices("Size", sizes, |s| matches!(s, Style::Size(v) if size.is_some_and(|z| (z - v).abs() < 0.01)), mtm));
            let weight = styled.weight;
            let weights = WEIGHTS.iter().map(|w| Style::Weight(*w));
            menu.addItem(&self.choices("Weight", weights, |s| matches!(s, Style::Weight(w) if Some(w) == weight), mtm));
        }
        if styled.arrows > 0 {
            if styled.notes > 0 || styled.texts > 0 {
                menu.addItem(&NSMenuItem::separatorItem(mtm));
            }
            for s in ArrowStyle::ALL.iter().copied() {
                let item = self.item(&Style::Arrow(s).title(), Style::Arrow(s).tag(), false, mtm);
                item.setEnabled(styled.arrow != Some(s));
                menu.addItem(&item);
            }
        }
        menu
    }

    /// Chooses the item titled `title` in the menu on screen, as a click on
    /// it does, and closes the menu. Whether there was one.
    fn pick(&self, title: &str) -> bool {
        fn find(menu: &NSMenu, title: &str) -> Option<(Retained<NSMenu>, isize)> {
            let at = menu.indexOfItemWithTitle(&NSString::from_str(title));
            if at >= 0 {
                return Some((menu.retain(), at));
            }
            menu.itemArray().iter().filter_map(|item| item.submenu()).find_map(|sub| find(&sub, title))
        }
        let open = self.target.ivars().open.borrow().clone();
        let Some(root) = open else { return false };
        let Some((menu, at)) = find(&root, title) else { return false };
        menu.performActionForItemAtIndex(at);
        root.cancelTracking();
        true
    }

    /// Opens the menu for `styled` at window point `at` on the run loop's
    /// next turn, so its tracking never nests inside GPUI's event dispatch.
    fn open(&self, styled: &Styled, at: Point<Pixels>) {
        let Some(mtm) = MainThreadMarker::new() else { return };
        let menu = self.menu(styled, mtm);
        let (x, y) = (f64::from(f32::from(at.x)), f64::from(f32::from(at.y)));
        let p = if self.view.isFlipped() { NSPoint::new(x, y) } else { NSPoint::new(x, self.view.bounds().size.height - y) };
        self.target.ivars().pending.replace(Some((menu, p, self.view.clone())));
        unsafe {
            let _: () = msg_send![&*self.target, performSelector: sel!(showPending:), withObject: std::ptr::null::<AnyObject>(), afterDelay: 0.0f64];
        }
    }
}

impl Canvas {
    /// A secondary click at window point `at` on element `on`: it becomes
    /// the selection unless it is in it already, and the selection's style
    /// menu opens when it holds a note, a text or an arrow.
    pub(crate) fn style_menu(&mut self, at: Point<Pixels>, on: Id, window: &mut Window, cx: &mut Context<Self>) {
        if !self.selected.contains(&on) {
            self.selected = vec![on];
        }
        cx.notify();
        let styled = styled(&self.board.read(cx).shared(), &self.selected);
        if styled.notes == 0 && styled.texts == 0 && styled.arrows == 0 {
            return;
        }
        if self.style_menu.is_none() {
            self.style_menu = StyleMenu::new(window, cx);
        }
        if let Some(menu) = &self.style_menu {
            menu.open(&styled, at);
        }
    }

    /// Chooses `title` in the style menu on screen (a test's click).
    pub fn pick_style(&self, title: &str) -> bool {
        self.style_menu.as_ref().is_some_and(|m| m.pick(title))
    }

    /// Gives the selection `style`: one edit, one undo step.
    pub fn give_style(&mut self, style: Style, window: &mut Window, cx: &mut Context<Self>) {
        let doc = self.board.read(cx).shared();
        let ts = self.text_system.clone();
        let ops = ops(&doc, &self.selected, style, |e, t| {
            let w = if t.hug { edit::hug_width(&ts, t, &t.text) } else { e.w };
            (w, edit::text_height(&t.text, t.size, t.weight, w, window, cx))
        });
        if ops.is_empty() {
            return;
        }
        self.seal(cx);
        self.apply(ops, None, cx);
        self.seal(cx);
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    // `gpui::*` brings GPUI's own `test` attribute; these are plain tests.
    use core::prelude::v1::test;
    use pm_storyboard::{History, Note};

    fn board() -> (Document, Vec<Id>) {
        let mut doc = Document::new("Styles");
        let ids: Vec<Id> = ["Note0001", "Note0002", "Text0001", "Shape001"].iter().map(|s| Id::parse(s).unwrap()).collect();
        let note = |id: Id, color| Element::new(id, 0., 0., 180., 180., Kind::Note(Note { text: "Hold two beats".into(), color }));
        let text = Element::new(ids[2], 0., 300., 320., 31.2, Kind::Text(Text { text: "Spring launch".into(), ..Default::default() }));
        let shape = Element::new(ids[3], 400., 0., 120., 80., Kind::Shape(Default::default()));
        let ops: Vec<Op> = [note(ids[0], NoteColor::Gray), note(ids[1], NoteColor::Yellow), text, shape]
            .into_iter()
            .map(|element| Op::Add { element, index: None })
            .collect();
        doc.apply(&ops).unwrap();
        (doc, ids)
    }

    #[test]
    fn tags_name_their_styles_and_nothing_else() {
        let all = COLORS.map(Style::Color).into_iter().chain(theme::TEXT_SIZES.map(Style::Size)).chain(WEIGHTS.map(Style::Weight));
        for s in all.chain(ArrowStyle::ALL.iter().copied().map(Style::Arrow)) {
            assert_eq!(Style::of(s.tag()), Some(s), "{s:?}");
        }
        for tag in [0, 1, 99, COLOR + COLORS.len() as isize, SIZE + 4, WEIGHT + 4, ARROW + ArrowStyle::ALL.len() as isize] {
            assert_eq!(Style::of(tag), None, "{tag}");
        }
        assert_eq!(Style::Weight(Weight::Semibold).title(), "Semibold");
        assert_eq!(Style::Color(NoteColor::Violet).title(), "Violet");
        assert_eq!(Style::Size(40.).title(), "40 pt");
        assert_eq!(Style::Arrow(ArrowStyle::Straight).title(), "Convert to Straight");
    }

    #[test]
    fn the_palette_is_the_notes_own_colours() {
        assert_eq!(swatch(NoteColor::Pink), 0xf089aa);
        assert_eq!(swatch(NoteColor::Yellow), 0xd0a83e);
        assert!(COLORS.iter().all(|c| swatch(*c) == theme::note_colors(*c).swatch));
        assert_eq!(COLORS.len(), NoteColor::ALL.len());
        assert!(NoteColor::ALL.iter().all(|c| COLORS.contains(c)));
    }

    #[test]
    fn what_a_selection_shares_shows_checked() {
        let (doc, ids) = board();
        let s = styled(&doc, &ids);
        assert_eq!((s.notes, s.texts), (2, 1));
        assert_eq!(s.color, None, "gray and yellow differ");
        assert_eq!((s.size, s.weight), (Some(24.), Some(Weight::Regular)));
        assert_eq!(styled(&doc, &ids[..1]).color, Some(NoteColor::Gray));
        assert_eq!(styled(&doc, &ids[3..]), Styled::default(), "a shape has no style here");
    }

    #[test]
    fn a_colour_goes_to_the_notes_that_lack_it_in_one_undo_step() {
        let (mut doc, ids) = board();
        let ops = ops(&doc, &ids, Style::Color(NoteColor::Yellow), |_, _| unreachable!("no text changes"));
        assert_eq!(ops.len(), 1, "the yellow note keeps its paper: {ops:?}");
        let mut history = History::default();
        let change = doc.apply(&ops).unwrap();
        history.record(&change, None);
        assert!(styled(&doc, &ids[..2]).color == Some(NoteColor::Yellow));
        assert!(history.undo(&mut doc).unwrap().is_some());
        assert_eq!(styled(&doc, &ids[..1]).color, Some(NoteColor::Gray), "one undo puts it back");
        assert!(history.undo(&mut doc).unwrap().is_none(), "and it was one step");
    }

    #[test]
    fn a_text_takes_a_size_or_weight_and_its_box_follows() {
        let (mut doc, ids) = board();
        let ops = ops(&doc, &ids, Style::Size(40.), |e, t| {
            assert_eq!(t.size, 40.);
            (e.w, t.size * 1.3)
        });
        assert_eq!(ops.len(), 2, "{ops:?}");
        doc.apply(&ops).unwrap();
        let e = doc.element(ids[2]).unwrap();
        assert_eq!((e.w, e.h), (320., 52.));
        let Kind::Text(t) = &e.kind else { panic!() };
        assert_eq!((t.size, t.weight, t.text.as_str()), (40., Weight::Regular, "Spring launch"));
        let bold = super::ops(&doc, &ids, Style::Weight(Weight::Bold), |e, _| (e.w, e.h));
        doc.apply(&bold).unwrap();
        assert_eq!(styled(&doc, &ids).weight, Some(Weight::Bold));
        assert!(super::ops(&doc, &ids, Style::Weight(Weight::Bold), |_, _| unreachable!()).is_empty(), "nothing to change");
    }

    #[test]
    fn a_selected_arrow_converts_only_by_its_own_command_in_one_undo_step() {
        let (mut doc, ids) = board();
        let arrow = Id::parse("Arrow001").unwrap();
        let k = pm_storyboard::Arrow {
            from: pm_storyboard::End::element(ids[0]),
            to: pm_storyboard::End::element(ids[1]),
            style: ArrowStyle::Curved,
            label: None,
            color: None,
        };
        doc.apply(&[Op::Add { element: Element::new(arrow, 0., 0., 1., 1., Kind::Arrow(k)), index: None }]).unwrap();
        let s = styled(&doc, &[arrow, ids[0]]);
        assert_eq!((s.arrows, s.arrow), (1, Some(ArrowStyle::Curved)));
        assert!(ops(&doc, &[arrow], Style::Arrow(ArrowStyle::Curved), |_, _| unreachable!()).is_empty(), "already curved");
        let straighten = ops(&doc, &[arrow, ids[0]], Style::Arrow(ArrowStyle::Straight), |_, _| unreachable!());
        assert_eq!(straighten.len(), 1, "the note is not an arrow: {straighten:?}");
        let mut history = History::default();
        history.record(&doc.apply(&straighten).unwrap(), None);
        assert_eq!(styled(&doc, &[arrow]).arrow, Some(ArrowStyle::Straight));
        assert!(history.undo(&mut doc).unwrap().is_some());
        assert_eq!(styled(&doc, &[arrow]).arrow, Some(ArrowStyle::Curved), "one undo curves it again");
    }
}
