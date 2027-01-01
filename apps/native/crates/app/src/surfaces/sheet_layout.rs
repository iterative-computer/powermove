//! AppKit sheets in the Settings anatomy: a title, then cards of rows on one
//! text column. A row is its title over its notes, with a real control of its
//! natural width at the trailing edge. Every dimension is a design token;
//! controls publish through the caller's ID-addressed input target.
use pm_design::Tokens;
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SheetLayout {
    pub width: f64,
    /// The sheet's margin: where its cards and its buttons end.
    pub inset: f64,
    /// A row's inset inside its card.
    pub pad: f64,
    /// How far the text column stands in from the margin: a row's inset, for
    /// the titles over cards to start where their rows do.
    pub lead: f64,
    /// What stands beside the cards, and the gap after it (`Sheet::beside`).
    pub beside: f64,
    /// The widest a trailing control stands.
    pub value_column: f64,
    /// The least height of a row that carries a control.
    pub row: f64,
    pub field: f64,
    pub gap: f64,
}
impl SheetLayout {
    pub fn resolve(t: &Tokens, wide: bool) -> Self {
        Self {
            width: f64::from(if wide {
                t.metrics.sheet_width_wide
            } else {
                t.metrics.sheet_width
            }),
            inset: t.metrics.sheet_inset.into(),
            pad: t.metrics.inset.into(),
            lead: t.metrics.inset.into(),
            beside: 0.,
            value_column: t.metrics.sheet_value_column.into(),
            row: t.metrics.form_row.into(),
            field: t.metrics.field.into(),
            gap: t.metrics.gap.into(),
        }
    }
    /// Where the cards start.
    pub fn card_x(self) -> f64 {
        self.inset + self.beside
    }
    /// The one x every line of text starts on: section headings, row titles
    /// and notes, and the sheet's title with nothing beside the cards.
    pub fn text_x(self) -> f64 {
        self.card_x() + self.lead
    }
    /// Where a label's frame starts so that its first glyph stands on
    /// `text_x`: AppKit sets a label's text this far inside its frame.
    pub fn label_x(self) -> f64 {
        self.text_x() - LABEL_LEAD
    }
    /// Where trailing controls end, a row inset inside the card.
    pub fn control_right(self) -> f64 {
        self.width - self.inset - self.pad
    }
    pub fn card_width(self) -> f64 {
        self.width - self.card_x() - self.inset
    }
    /// A text field: the value column, never more than half its card.
    pub fn text_width(self) -> f64 {
        self.value_column.min((self.card_width() / 2.).floor())
    }
    /// A number field: a third of the value column, so a size's two fields
    /// and their `×` stand inside it (`1920 × 1080`).
    pub fn number_width(self) -> f64 {
        (self.value_column / 3.).floor()
    }
    pub fn cross_width(self) -> f64 {
        (self.field / 2.).round()
    }
}
/// The inset AppKit gives a label's text inside its frame.
const LABEL_LEAD: f64 = 2.;
#[cfg(target_os = "macos")]
pub mod native {
    use super::*;
    use objc2::{
        MainThreadMarker, MainThreadOnly,
        rc::Retained,
        runtime::{AnyObject, Sel},
    };
    use objc2_app_kit::*;
    use objc2_foundation::{
        NSAttributedString, NSMutableAttributedString, NSPoint, NSRange, NSRect, NSSize, NSString,
    };
    use std::{
        cell::{Cell, OnceCell, RefCell},
        collections::BTreeMap,
    };
    /// A note under a row's title: its label, and the longest text it will
    /// show while the sheet is open (its height is kept for that).
    struct Note {
        label: Retained<NSTextField>,
        reserve: String,
    }
    /// One row of a card.
    struct Row {
        /// The title, or a control that is its own title (a radio, a checkbox).
        lead: Retained<NSView>,
        /// Before the title and its notes: whoever the row is about.
        picture: Option<Retained<NSImageView>>,
        /// How far notes stand in from the title's edge (under a radio's title).
        indent: f64,
        notes: Vec<Note>,
        /// Controls from the trailing edge inwards, each at its own size.
        trailing: Vec<(Retained<NSView>, NSSize)>,
        /// A number's unit, or a small control in its place (a size's link).
        unit: Option<Retained<NSView>>,
        /// Numbers end before the sheet's unit column, so their right edges
        /// line up whatever their unit.
        numeric: bool,
        /// Left out of the card while its choice doesn't apply (`show_row`).
        hidden: Cell<bool>,
    }
    impl Row {
        fn views(&self) -> impl Iterator<Item = &NSView> {
            std::iter::once(&*self.lead)
                .chain(self.notes.iter().map(|n| &***n.label))
                .chain(self.trailing.iter().map(|(v, _)| &**v))
                .chain(self.unit.as_deref())
                .chain(self.picture.iter().map(|p| &***p as &NSView))
        }
    }
    enum Item {
        /// Text on the text column outside the cards: the title, a section
        /// heading, a line of introduction or warning. `true`: a heading.
        Line(Note, bool),
        Row(Row),
        /// A multi-line editor that is a card of its own, this high.
        Editor(Retained<NSScrollView>, f64),
        /// A view in a card's place, on no card.
        Own(Retained<NSView>, NSSize),
    }
    /// Real AppKit sheet, retained with its controls until the owner closes it.
    /// Control keys are stable field/action IDs, never translated labels.
    /// Rows are gathered as the caller names them and laid out by `footer`.
    pub struct Sheet {
        pub window: Retained<NSWindow>,
        pub content: Retained<NSView>,
        pub fields: BTreeMap<String, Retained<NSTextField>>,
        /// Multi-line editors, by id.
        pub editors: BTreeMap<String, Retained<NSTextView>>,
        pub buttons: BTreeMap<String, Retained<NSButton>>,
        pub controls: BTreeMap<String, Retained<NSControl>>,
        pub layout: SheetLayout,
        items: Vec<Item>,
        /// At the trailing end of the title's line (`title_control`).
        title_control: Option<Retained<NSControl>>,
        /// On a card of its own before the others, and its width (`beside`).
        beside: Option<(Retained<NSView>, f64)>,
        /// Items from here on scroll once the sheet would be too tall.
        scroll_from: Option<usize>,
        footer_message: OnceCell<Retained<NSTextField>>,
        /// The height the message adds to the sheet.
        footer_grown: Cell<f64>,
        /// The footer's button order and leading buttons, once laid out.
        buttons_order: RefCell<Option<(Vec<String>, Vec<String>)>>,
        /// The cards and hairlines of the last layout, replaced by the next.
        placed: RefCell<Vec<Retained<NSBox>>>,
        mtm: MainThreadMarker,
        tokens: Tokens,
    }
    pub fn colour(rgb: u32) -> Retained<NSColor> {
        NSColor::colorWithRed_green_blue_alpha(
            f64::from((rgb >> 16) & 255) / 255.,
            f64::from((rgb >> 8) & 255) / 255.,
            f64::from(rgb & 255) / 255.,
            1.,
        )
    }
    fn fitting(view: &NSView) -> NSSize {
        let size = view.fittingSize();
        NSSize::new(size.width.ceil(), size.height.ceil())
    }
    impl Sheet {
        pub fn new(title: &str, tokens: &Tokens, wide: bool, mtm: MainThreadMarker) -> Self {
            let layout = SheetLayout::resolve(tokens, wide);
            let rect = NSRect::new(NSPoint::new(0., 0.), NSSize::new(layout.width, layout.row));
            let window = unsafe {
                NSWindow::initWithContentRect_styleMask_backing_defer(
                    NSWindow::alloc(mtm),
                    rect,
                    NSWindowStyleMask::Titled,
                    NSBackingStoreType::Buffered,
                    false,
                )
            };
            window.setTitle(&NSString::from_str(title));
            // The title is in the sheet. A development copy in the background
            // shows the window by itself, where it would be there twice.
            window.setTitleVisibility(objc2_app_kit::NSWindowTitleVisibility::Hidden);
            window.setTitlebarAppearsTransparent(true);
            // Settings' page ground, painted by the sheet itself: AppKit
            // draws a sheet's own material over the window's background
            // colour, and the cards then barely showed on it in dark.
            let page = colour(pm_shell::settings_window::page_colour(tokens.scheme));
            window.setBackgroundColor(Some(&page));
            let content = NSView::initWithFrame(NSView::alloc(mtm), rect);
            content.setWantsLayer(true);
            if let Some(layer) = content.layer() {
                layer.setBackgroundColor(Some(&page.CGColor()));
            }
            window.setContentView(Some(&content));
            let mut sheet = Self {
                window,
                content,
                fields: BTreeMap::new(),
                editors: BTreeMap::new(),
                buttons: BTreeMap::new(),
                controls: BTreeMap::new(),
                layout,
                items: Vec::new(),
                title_control: None,
                beside: None,
                scroll_from: None,
                footer_message: OnceCell::new(),
                footer_grown: Cell::new(0.),
                buttons_order: RefCell::new(None),
                placed: RefCell::new(Vec::new()),
                mtm,
                tokens: tokens.clone(),
            };
            let heading = sheet.line(title, tokens.typography.heading.into(), tokens.colors.text);
            heading.setFont(Some(&NSFont::systemFontOfSize_weight(
                tokens.typography.heading.into(),
                unsafe { NSFontWeightSemibold },
            )));
            sheet
        }
        fn wrapping(&self, text: &str, size: f64, rgb: u32) -> Retained<NSTextField> {
            let label = NSTextField::wrappingLabelWithString(&NSString::from_str(text), self.mtm);
            label.setFont(Some(&NSFont::systemFontOfSize(size)));
            label.setTextColor(Some(&colour(rgb)));
            label
        }
        /// A line on the text column, outside the cards.
        pub fn line(&mut self, text: &str, size: f64, rgb: u32) -> Retained<NSTextField> {
            self.line_reserving(text, text, size, rgb)
        }
        /// A line tall enough for `reserve` too, for text that changes while
        /// the sheet is open.
        pub fn line_reserving(
            &mut self,
            text: &str,
            reserve: &str,
            size: f64,
            rgb: u32,
        ) -> Retained<NSTextField> {
            let label = self.wrapping(text, size, rgb);
            self.items.push(Item::Line(Note {
                label: label.clone(),
                reserve: reserve.into(),
            }, false));
            label
        }
        /// A view of its own size in a card's place, on no card: as wide as
        /// one, it ends where the buttons do, and with no card beside it the
        /// text starts there too.
        pub fn own(&mut self, view: &NSView) {
            if !self.items.iter().any(|item| matches!(item, Item::Row(_))) {
                self.layout.lead = 0.;
            }
            self.items.push(Item::Own(view.into(), view.frame().size));
        }
        /// A switch at the trailing end of the title's line, where the sheet's
        /// whole form turns on it.
        pub fn title_control(&mut self, id: &str, label: &str, control: Retained<NSControl>) {
            control.setControlSize(NSControlSize::Large);
            control.sizeToFit();
            control.setFocusRingType(NSFocusRingType::None);
            control.setAccessibilityLabel(Some(&NSString::from_str(label)));
            control.setIdentifier(Some(&NSString::from_str(id)));
            self.controls.insert(id.into(), control.clone());
            self.title_control = Some(control);
        }
        /// A view on a card of its own, this wide, before the cards of rows
        /// and as tall as they stand.
        pub fn beside(&mut self, view: &NSView, width: f64) {
            self.layout.beside = width + self.layout.pad;
            self.beside = Some((view.into(), width));
        }
        /// A quiet heading over the card of rows that follows it.
        pub fn heading(&mut self, text: &str) {
            let (size, rgb) = (
                f64::from(self.tokens.typography.label),
                self.tokens.colors.secondary,
            );
            let label = self.line(text, size, rgb);
            label.setFont(Some(&NSFont::systemFontOfSize_weight(size, unsafe {
                NSFontWeightMedium
            })));
            if let Some(Item::Line(_, heading)) = self.items.last_mut() {
                *heading = true;
            }
        }
        /// A note under the last row's title: its description, or what is
        /// wrong with its value. Its height is kept for `reserve` too.
        pub fn note(&mut self, text: &str, reserve: &str, rgb: u32) -> Retained<NSTextField> {
            let size = self.tokens.typography.label.into();
            let Some(Item::Row(_)) = self.items.last() else {
                return self.line_reserving(text, reserve, size, rgb);
            };
            let label = self.wrapping(text, size, rgb);
            if let Some(Item::Row(row)) = self.items.last_mut() {
                row.notes.push(Note {
                    label: label.clone(),
                    reserve: reserve.into(),
                });
            }
            label
        }
        /// A note naming a colour: `before`, a swatch of it, and `name`.
        pub fn colour_note(&mut self, before: &str, swatch: u32, name: &str, rgb: u32) {
            let size = f64::from(self.tokens.typography.label);
            // The swatch's place, for the height.
            let label = self.note(&format!("{before}      {name}"), "", rgb);
            let (side, edge) = (size.round(), self.tokens.colors.hairline);
            let svg = format!(
                r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 12 12"><rect x=".5" y=".5" width="11" height="11" rx="2.5" fill="#{swatch:06x}" stroke="#{edge:06x}"/></svg>"##
            );
            let Some(image) = pm_shell::settings_window::svg_image(&svg, NSSize::new(side, side)) else {
                return;
            };
            let attachment = NSTextAttachment::new();
            attachment.setImage(Some(&image));
            attachment.setBounds(NSRect::new(NSPoint::new(0., -size / 6.), NSSize::new(side, side)));
            let text = NSMutableAttributedString::new();
            text.appendAttributedString(&NSAttributedString::from_nsstring(&NSString::from_str(before)));
            text.appendAttributedString(&NSAttributedString::attributedStringWithAttachment(&attachment));
            text.appendAttributedString(&NSAttributedString::from_nsstring(&NSString::from_str(&format!(" {name}"))));
            let all = NSRange::new(0, text.length());
            // SAFETY: a font and a colour are what these two attributes take.
            unsafe {
                text.addAttribute_value_range(NSFontAttributeName, &NSFont::systemFontOfSize(size), all);
                text.addAttribute_value_range(NSForegroundColorAttributeName, &colour(rgb), all);
            }
            label.setAttributedStringValue(&text);
        }
        /// Starts a row with its title; controls are added to it after.
        fn titled(&mut self, label: &str) -> &mut Row {
            let title = NSTextField::labelWithString(&NSString::from_str(label), self.mtm);
            title.setFont(Some(&NSFont::systemFontOfSize(
                self.tokens.typography.title.into(),
            )));
            title.setTextColor(Some(&colour(self.tokens.colors.text)));
            title.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
            self.items.push(Item::Row(Row {
                lead: title.into_super().into_super(),
                picture: None,
                indent: 0.,
                notes: Vec::new(),
                trailing: Vec::new(),
                unit: None,
                numeric: false,
                hidden: Cell::new(false),
            }));
            match self.items.last_mut() {
                Some(Item::Row(row)) => row,
                _ => unreachable!(),
            }
        }
        /// A row whose control stands at its own fitting size.
        pub fn row(&mut self, label: &str, view: &NSView) {
            let mut size = fitting(view);
            if size.width < 1. {
                size.width = self.layout.text_width();
            }
            size.width = size.width.min(self.layout.value_column);
            size.height = size.height.max(self.layout.field);
            self.titled(label).trailing.push((view.into(), size));
        }
        /// A row that says something and has no control: its value is text,
        /// on the middle of the row as its label is.
        pub fn fact(&mut self, label: &str, value: &str) {
            let value = NSTextField::labelWithString(&NSString::from_str(value), self.mtm);
            value.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
            let mut size = fitting(&value);
            size.width = size.width.min(self.layout.value_column);
            self.titled(label).trailing.push((value.into_super().into_super(), size));
        }
        /// A right-aligned number field, its id and AX label set.
        fn number_field(
            &self,
            id: &str,
            label: &str,
            value: &str,
            enabled: bool,
        ) -> Retained<NSTextField> {
            let field = NSTextField::textFieldWithString(&NSString::from_str(value), self.mtm);
            field.setFocusRingType(NSFocusRingType::None);
            field.setAlignment(NSTextAlignment::Right);
            field.setIdentifier(Some(&NSString::from_str(id)));
            field.setAccessibilityLabel(Some(&NSString::from_str(label)));
            field.setEnabled(enabled);
            field
        }
        fn small_label(&self, text: &str) -> Retained<NSTextField> {
            let label = NSTextField::labelWithString(&NSString::from_str(text), self.mtm);
            label.setFont(Some(&NSFont::systemFontOfSize(
                self.tokens.typography.label.into(),
            )));
            label.setTextColor(Some(&colour(self.tokens.colors.muted)));
            label
        }
        /// Somebody's picture before the last row's title.
        pub fn picture(&mut self, of: &pm_shell::avatar::Avatar) {
            let image = pm_shell::avatar::image(std::slice::from_ref(of), self.layout.field);
            let view = NSImageView::imageViewWithImage(&image, self.mtm);
            view.setAccessibilityElement(false);
            if let Some(Item::Row(row)) = self.items.last_mut() {
                row.picture = Some(view);
            }
        }
        /// A small control in the last row's unit column (a size's aspect link).
        pub fn trailing(&mut self, view: &NSView) {
            if let Some(Item::Row(row)) = self.items.last_mut() {
                row.unit = Some(view.into());
            }
        }
        fn field_size(&self, field: &NSTextField, width: f64) -> NSSize {
            NSSize::new(width, fitting(field).height.max(self.layout.field))
        }
        pub fn text(&mut self, id: &str, label: &str, value: &str, secure: bool, enabled: bool) {
            let field: Retained<NSTextField> = if secure {
                let field = NSSecureTextField::initWithFrame(
                    NSSecureTextField::alloc(self.mtm),
                    NSRect::ZERO,
                );
                field.into_super()
            } else {
                NSTextField::textFieldWithString(&NSString::from_str(""), self.mtm)
            };
            field.setStringValue(&NSString::from_str(value));
            // Owner rule: no accent focus rings; the bezel and caret show focus.
            field.setFocusRingType(NSFocusRingType::None);
            field.setIdentifier(Some(&NSString::from_str(id)));
            field.setAccessibilityLabel(Some(&NSString::from_str(label)));
            field.setEnabled(enabled);
            let size = self.field_size(&field, self.layout.text_width());
            self.titled(label)
                .trailing
                .push((field.clone().into_super().into_super(), size));
            self.fields.insert(id.into(), field);
        }
        /// An editor for source text (an expression): a card of its own on
        /// the sheet's width, `lines` high, in the fixed-width face, with
        /// nothing that rewrites what is typed (quotes, dashes, spelling).
        /// The card is the well: its text starts on the sheet's text column.
        pub fn editor(&mut self, id: &str, label: &str, value: &str, lines: usize) {
            self.text_view(id, label, value, lines, true);
        }
        /// Code to read and copy, `lines` tall, each line in its colour.
        pub fn reader(&mut self, id: &str, label: &str, text: &[(String, u32)], lines: usize) {
            let whole: Vec<&str> = text.iter().map(|(line, _)| line.as_str()).collect();
            self.text_view(id, label, &whole.join("\n"), lines.min(text.len()), true);
            let Some(view) = self.editors.remove(id) else { return };
            view.setEditable(false);
            let Some(storage) = (unsafe { view.textStorage() }) else { return };
            let mut at = 0;
            for (line, rgb) in text {
                let length = line.encode_utf16().count();
                let range = NSRange::new(at, length);
                unsafe { storage.addAttribute_value_range(NSForegroundColorAttributeName, &colour(*rgb), range) };
                at += length + 1;
            }
        }
        /// Several lines of prose under its title, on the sheet's width:
        /// the system face, with spelling checked as any text field's is.
        pub fn prose(&mut self, id: &str, label: &str, value: &str, lines: usize) {
            self.heading(label);
            self.text_view(id, label, value, lines, false);
        }
        fn text_view(&mut self, id: &str, label: &str, value: &str, lines: usize, code: bool) {
            let t = &self.tokens;
            let scroll = NSTextView::scrollableTextView(self.mtm);
            scroll.setDrawsBackground(false);
            scroll.setBorderType(NSBorderType::NoBorder);
            scroll.setFocusRingType(NSFocusRingType::None);
            scroll.setHasVerticalScroller(true);
            scroll.setAutohidesScrollers(true);
            let Some(view) = scroll
                .documentView()
                .and_then(|v| v.downcast::<NSTextView>().ok())
            else {
                return;
            };
            view.setFocusRingType(NSFocusRingType::None);
            let size = f64::from(t.typography.body);
            let font = if code {
                NSFont::monospacedSystemFontOfSize_weight(size, unsafe { NSFontWeightRegular })
            } else {
                NSFont::systemFontOfSize(size)
            };
            view.setFont(Some(&font));
            view.setTextColor(Some(&colour(t.colors.text)));
            view.setInsertionPointColor(Some(&colour(t.colors.text)));
            view.setDrawsBackground(false);
            view.setRichText(false);
            view.setAllowsUndo(true);
            if code {
                view.setContinuousSpellCheckingEnabled(false);
                view.setGrammarCheckingEnabled(false);
                view.setAutomaticSpellingCorrectionEnabled(false);
                view.setAutomaticQuoteSubstitutionEnabled(false);
                view.setAutomaticDashSubstitutionEnabled(false);
                view.setAutomaticTextReplacementEnabled(false);
                view.setAutomaticTextCompletionEnabled(false);
            } else {
                view.setContinuousSpellCheckingEnabled(true);
            }
            let line = (size * f64::from(t.typography.dense_leading)).ceil();
            let above = f64::from(t.space.md);
            // The view sets its text a line-fragment padding inside its inset.
            let padding = unsafe { view.textContainer() }.map_or(5., |c| c.lineFragmentPadding());
            view.setTextContainerInset(NSSize::new((self.layout.pad - padding).max(0.), above));
            view.setString(&NSString::from_str(value));
            view.setIdentifier(Some(&NSString::from_str(id)));
            view.setAccessibilityLabel(Some(&NSString::from_str(label)));
            self.items.push(Item::Editor(
                scroll,
                (lines as f64 * line + 2. * above).ceil(),
            ));
            self.editors.insert(id.into(), view);
        }
        pub fn number(&mut self, id: &str, label: &str, value: &str, unit: &str, enabled: bool) {
            let field = self.number_field(id, label, value, enabled);
            let size = self.field_size(&field, self.layout.number_width());
            let unit = (!unit.is_empty()).then(|| self.small_label(unit));
            let row = self.titled(label);
            row.numeric = true;
            row.unit = unit.map(|u| u.into_super().into_super());
            row.trailing
                .push((field.clone().into_super().into_super(), size));
            self.fields.insert(id.into(), field);
        }
        /// Two numbers on one row, `a × b` (a size), each its own field and id.
        pub fn pair(
            &mut self,
            label: &str,
            [(a, a_label, a_value), (b, b_label, b_value)]: [(&str, &str, &str); 2],
            unit: &str,
            enabled: bool,
        ) {
            let first = self.number_field(a, a_label, a_value, enabled);
            let second = self.number_field(b, b_label, b_value, enabled);
            let size = self.field_size(&first, self.layout.number_width());
            let cross = self.small_label("×");
            cross.setAlignment(NSTextAlignment::Center);
            let cross_size = NSSize::new(self.layout.cross_width(), fitting(&cross).height);
            let unit = (!unit.is_empty()).then(|| self.small_label(unit));
            let row = self.titled(label);
            row.numeric = true;
            row.unit = unit.map(|u| u.into_super().into_super());
            row.trailing
                .push((second.clone().into_super().into_super(), size));
            row.trailing
                .push((cross.into_super().into_super(), cross_size));
            row.trailing
                .push((first.clone().into_super().into_super(), size));
            self.fields.insert(a.into(), first);
            self.fields.insert(b.into(), second);
        }
        /// A colour well as a swatch at the trailing edge.
        pub fn swatch(&mut self, id: &str, label: &str, well: Retained<NSColorWell>) {
            well.setColorWellStyle(NSColorWellStyle::Minimal);
            well.setFocusRingType(NSFocusRingType::None);
            well.setAccessibilityLabel(Some(&NSString::from_str(label)));
            well.setIdentifier(Some(&NSString::from_str(id)));
            let size = NSSize::new(
                2. * self.layout.field,
                self.layout.field + self.layout.gap / 2.,
            );
            self.titled(label)
                .trailing
                .push((well.clone().into_super().into_super(), size));
            self.controls.insert(id.into(), well.into_super());
        }
        /// A radio or checkbox whose title is its own: one row of a card.
        pub fn option(&mut self, id: &str, control: Retained<NSControl>) {
            control.setFocusRingType(NSFocusRingType::None);
            control.setIdentifier(Some(&NSString::from_str(id)));
            self.items.push(Item::Row(Row {
                lead: control.clone().into_super(),
                picture: None,
                // Notes start under the title, past the mark.
                indent: self.layout.field - self.layout.gap / 3. - LABEL_LEAD,
                notes: Vec::new(),
                trailing: Vec::new(),
                unit: None,
                numeric: false,
                hidden: Cell::new(false),
            }));
            self.controls.insert(id.into(), control);
        }
        /// A yes-or-no row: its title, and the system switch at the trailing edge.
        pub fn toggle(&mut self, id: &str, label: &str, on: bool, enabled: bool) {
            let switch = NSSwitch::initWithFrame(NSSwitch::alloc(self.mtm), NSRect::ZERO);
            switch.setState(if on {
                NSControlStateValueOn
            } else {
                NSControlStateValueOff
            });
            switch.setEnabled(enabled);
            self.control(id, label, switch.into_super());
        }
        /// A choice between a few things named in the control itself, none of
        /// them made until one is clicked.
        pub fn choice(&mut self, id: &str, label: &str, options: &[&str]) {
            let control = pm_shell::native_control::segments(self.mtm, options);
            self.control(id, label, control);
        }
        pub fn control(&mut self, id: &str, label: &str, control: Retained<NSControl>) {
            control.setFocusRingType(NSFocusRingType::None);
            control.setAccessibilityLabel(Some(&NSString::from_str(label)));
            control.setIdentifier(Some(&NSString::from_str(id)));
            self.row(label, &control);
            self.controls.insert(id.into(), control);
        }
        pub fn button(
            &mut self,
            id: &str,
            title: &str,
            enabled: bool,
            default: bool,
            cancel: bool,
        ) {
            let button = unsafe {
                NSButton::buttonWithTitle_target_action(
                    &NSString::from_str(title),
                    None,
                    None,
                    self.mtm,
                )
            };
            button.setEnabled(enabled);
            button.setFocusRingType(NSFocusRingType::None);
            button.setIdentifier(Some(&NSString::from_str(id)));
            button.setKeyEquivalentModifierMask(NSEventModifierFlags::empty());
            button.setKeyEquivalent(&NSString::from_str(if cancel {
                "\u{1b}"
            } else if default {
                "\r"
            } else {
                ""
            }));
            button.sizeToFit();
            if default {
                let cell = button
                    .cell()
                    .and_then(|c| c.downcast::<NSButtonCell>().ok());
                self.window.setDefaultButtonCell(cell.as_deref());
            }
            self.buttons.insert(id.into(), button);
        }
        /// Lays the sheet out: the title, then lines and cards of rows down the
        /// one text column, then the buttons at the trailing edge in the spec's
        /// reading order (Cancel before the default), with `leading` tertiary
        /// ones at the other edge. Call it last.
        pub fn footer<'a>(&self, order: &[&str], leading: impl IntoIterator<Item = &'a str>) {
            *self.buttons_order.borrow_mut() = Some((
                order.iter().map(|id| (*id).to_owned()).collect(),
                leading.into_iter().map(str::to_owned).collect(),
            ));
            self.place(false);
        }
        /// Shows or leaves out the row of control or field `id` (a choice that applies
        /// only to another's value). Once laid out, the sheet's height eases
        /// to fit, its top edge still.
        pub fn show_row(&self, id: &str, shown: bool) {
            let control = self.controls.get(id).map(|control| &***control as &NSView);
            let Some(control) = control.or_else(|| self.fields.get(id).map(|field| &****field as &NSView)) else {
                return;
            };
            let Some(row) = self.items.iter().find_map(|item| match item {
                Item::Row(row) if row.views().any(|v| std::ptr::eq(v, control)) => Some(row),
                _ => None,
            }) else {
                return;
            };
            if row.hidden.replace(!shown) != shown {
                return;
            }
            for view in row.views() {
                view.setHidden(!shown);
            }
            if self.buttons_order.borrow().is_some() {
                self.place(true);
            }
        }
        /// What follows is a list as long as it has to be: it scrolls between
        /// the lines above and the buttons once the sheet would be taller
        /// than it is wide. Not for a sheet that uses [`Sheet::show_row`].
        pub fn scroll_from_here(&mut self) {
            self.scroll_from = Some(self.items.len());
        }
        /// The view that scrolls `length` of the sheet from `top`, `shown` of
        /// it at a time, and what it scrolls.
        fn scroller(&self, top: f64, length: f64, shown: f64, total: f64) -> Retained<NSView> {
            let width = self.layout.width;
            let frame = NSRect::new(NSPoint::new(0., total - top - shown), NSSize::new(width, shown));
            let scroll = NSScrollView::initWithFrame(NSScrollView::alloc(self.mtm), frame);
            scroll.setDrawsBackground(false);
            scroll.setHasVerticalScroller(true);
            scroll.setAutohidesScrollers(true);
            let list = NSRect::new(NSPoint::new(0., 0.), NSSize::new(width, length));
            let list = NSView::initWithFrame(NSView::alloc(self.mtm), list);
            scroll.setDocumentView(Some(&list));
            self.content.addSubview(&scroll);
            list.scrollPoint(NSPoint::new(0., length));
            list
        }
        fn place(&self, animate: bool) {
            let order = self.buttons_order.borrow();
            let Some((order, leading)) = order.as_ref() else {
                return;
            };
            let (l, t) = (self.layout, &self.tokens);
            let space = (
                f64::from(t.space.xs),
                f64::from(t.space.md),
                f64::from(t.space.xl),
            );
            let border = f64::from(t.metrics.border);
            // One unit column for the sheet: as wide as its widest unit.
            let unit = self
                .items
                .iter()
                .filter_map(|item| match item {
                    Item::Row(row) if !row.hidden.get() => {
                        row.unit.as_ref().map(|u| fitting(u).width)
                    }
                    Item::Row(_) => None,
                    Item::Line(..) | Item::Editor(..) | Item::Own(..) => None,
                })
                .fold(0., f64::max);
            let measure = |note: &Note, width: f64| {
                note.label.setPreferredMaxLayoutWidth(width);
                let fit = |label: &NSTextField| {
                    label
                        .sizeThatFits(NSSize::new(width, f64::MAX))
                        .height
                        .ceil()
                };
                let height = fit(&note.label);
                // Setting its text would take a colour's swatch from it.
                if note.reserve.is_empty() {
                    return height;
                }
                let shown = note.label.stringValue();
                note.label
                    .setStringValue(&NSString::from_str(&note.reserve));
                let reserved = fit(&note.label);
                note.label.setStringValue(&shown);
                height.max(reserved)
            };
            // Frames from the top of the sheet; flipped once its height is known.
            let mut frames: Vec<(Retained<NSView>, NSRect)> = Vec::new();
            let mut cards: Vec<(f64, f64)> = Vec::new();
            // A hairline between two rows of one card, as Settings' groups.
            let mut rules: Vec<f64> = Vec::new();
            let (mut y, mut card, mut after_line) = (l.inset, None::<f64>, false);
            let mut list_top = None;
            for (index, item) in self.items.iter().enumerate() {
                if self.scroll_from == Some(index) {
                    list_top = Some(y);
                }
                match item {
                    Item::Editor(scroll, height) => {
                        if let Some(top) = card.take() {
                            cards.push((top, y));
                            y += l.pad;
                        } else {
                            y += if index == 1 { l.pad } else { l.gap };
                        }
                        cards.push((y, y + height));
                        frames.push((
                            scroll.clone().into_super(),
                            NSRect::new(
                                NSPoint::new(l.card_x(), y),
                                NSSize::new(l.card_width(), *height),
                            ),
                        ));
                        y += height + l.gap;
                        after_line = false;
                    }
                    Item::Own(view, size) => {
                        if let Some(top) = card.take() {
                            cards.push((top, y));
                        }
                        y += space.2;
                        frames.push((view.clone(), NSRect::new(NSPoint::new(l.card_x(), y), *size)));
                        y += size.height;
                        after_line = false;
                    }
                    Item::Line(note, heading) => {
                        if let Some(top) = card.take() {
                            cards.push((top, y));
                            y += l.pad;
                        } else if index == 1 {
                            // Under the sheet's title.
                            y += space.1;
                        } else if after_line {
                            // A heading belongs to what follows it.
                            y += if *heading { l.pad } else { space.0 };
                        }
                        // The title stands over whatever is beside the cards.
                        let x = l.label_x() - if index == 0 { l.beside } else { 0. };
                        let control = self.title_control.as_ref().filter(|_| index == 0);
                        let control = control.map(|view| (view, view.frame().size));
                        let width = l.width - l.label_x() + l.beside - x
                            - control.map_or(0., |(_, size)| size.width);
                        let height = measure(note, width);
                        let line = control.map_or(height, |(_, size)| size.height.max(height));
                        let middle = |height: f64| y + ((line - height) / 2.).round();
                        frames.push((
                            note.label.clone().into_super().into_super(),
                            NSRect::new(NSPoint::new(x, middle(height)), NSSize::new(width, height)),
                        ));
                        if let Some((view, size)) = control {
                            let x = l.width - l.inset - size.width;
                            let at = NSPoint::new(x, middle(size.height));
                            frames.push((view.clone().into_super(), NSRect::new(at, size)));
                        }
                        y += line;
                        after_line = true;
                    }
                    Item::Row(row) if row.hidden.get() => {}
                    Item::Row(row) => {
                        if card.is_none() {
                            // A card stands a row inset under the title, and
                            // closer under its own heading.
                            y += if index == 1 { l.pad } else { l.gap };
                            card = Some(y);
                        } else {
                            rules.push(y);
                        }
                        after_line = false;
                        let mut right = l.control_right();
                        let unit_x = right - unit;
                        if row.numeric && unit > 0. {
                            right = unit_x - l.gap;
                        }
                        let mut trailing = Vec::new();
                        for (view, size) in &row.trailing {
                            right -= size.width;
                            trailing.push((view.clone(), right, *size));
                            right -= l.gap;
                        }
                        // A title is a label; a radio or checkbox draws its own mark.
                        let lead_x = if row.indent > 0. {
                            l.text_x()
                        } else {
                            l.label_x()
                        };
                        let picture = row.picture.as_ref().map(|view| (view, view.frame().size));
                        let lead_x = lead_x + picture.map_or(0., |(_, size)| size.width + l.gap);
                        let lead_width = right - (l.pad - l.gap) - lead_x;
                        let lead_height = fitting(&row.lead).height.max(1.);
                        let notes: Vec<f64> = row
                            .notes
                            .iter()
                            .map(|note| measure(note, lead_width - row.indent))
                            .collect();
                        let copy = lead_height + notes.iter().map(|h| h + border).sum::<f64>();
                        let least = if row.trailing.is_empty() && row.notes.is_empty() {
                            f64::from(t.metrics.row)
                        } else {
                            l.row
                        };
                        let height = (copy + 2. * l.gap).max(least);
                        if let Some((view, size)) = picture {
                            let at = NSPoint::new(lead_x - l.gap - size.width, y + ((height - size.height) / 2.).round());
                            frames.push((view.clone().into_super().into_super(), NSRect::new(at, size)));
                        }
                        let mut top = y + ((height - copy) / 2.).round();
                        frames.push((
                            row.lead.clone(),
                            NSRect::new(
                                NSPoint::new(lead_x, top),
                                NSSize::new(lead_width, lead_height),
                            ),
                        ));
                        top += lead_height;
                        for (note, note_height) in row.notes.iter().zip(notes) {
                            top += border;
                            frames.push((
                                note.label.clone().into_super().into_super(),
                                NSRect::new(
                                    NSPoint::new(lead_x + row.indent, top),
                                    NSSize::new(lead_width - row.indent, note_height),
                                ),
                            ));
                            top += note_height;
                        }
                        let middle = |size: NSSize| y + ((height - size.height) / 2.).round();
                        // In reading order (Width, ×, Height): VoiceOver and
                        // the key view loop follow the subviews' order.
                        for (view, x, size) in trailing.into_iter().rev() {
                            frames.push((view, NSRect::new(NSPoint::new(x, middle(size)), size)));
                        }
                        if let Some(view) = &row.unit {
                            let size = fitting(view);
                            frames.push((
                                view.clone(),
                                NSRect::new(NSPoint::new(unit_x, middle(size)), size),
                            ));
                        }
                        y += height;
                    }
                }
            }
            if let Some(top) = card {
                cards.push((top, y));
            }
            let beside = self.beside.as_ref().zip(cards.first().zip(cards.last()));
            let beside = beside.map(|((view, width), (first, last))| {
                let size = NSSize::new(*width, last.1 - first.0);
                (view.clone(), NSRect::new(NSPoint::new(l.inset, first.0), size))
            });
            frames.extend(beside.clone());
            // What of the list doesn't fit is scrolled to; the rest moves up.
            let list_end = y;
            // The buttons: a Mac sheet's, at the trailing edge under the form.
            let tallest = self
                .buttons
                .values()
                .map(|b| b.frame().size.height)
                .fold(l.field, f64::max);
            y += space.2;
            let mut x = l.width - l.inset;
            for id in order.iter().rev() {
                let b = &self.buttons[id];
                let mut size = b.frame().size;
                size.width = size.width.max(2. * l.row);
                x -= size.width;
                frames.push((
                    b.clone().into_super().into_super(),
                    NSRect::new(NSPoint::new(x, y), size),
                ));
                x -= space.1;
            }
            let mut x = l.inset;
            for id in leading {
                let b = &self.buttons[id.as_str()];
                let size = b.frame().size;
                frames.push((b.clone().into_super().into_super(), NSRect::new(NSPoint::new(x, y), size)));
                x += size.width + space.1;
            }
            let mut total = (y + tallest + l.inset).ceil();
            let list = list_top.map(|top| (top, list_end - top, (total - l.width).max(0.)));
            let list = list.filter(|(_, length, over)| *over > 0. && length > over);
            total -= list.map_or(0., |(.., over)| over);
            // A relayout places everything from the top of the sheet as it
            // stands, then eases the sheet to its new height: every view
            // keeps its distance from the top while it does.
            let height = if animate {
                self.content.frame().size.height
            } else {
                let size = NSSize::new(l.width, total);
                self.window.setContentSize(size);
                self.content.setFrameSize(size);
                total
            };
            let flipped = |r: NSRect| {
                NSRect::new(
                    NSPoint::new(
                        r.origin.x.round(),
                        (height - r.origin.y - r.size.height).round(),
                    ),
                    r.size,
                )
            };
            let list = list.map(|(top, length, over)| {
                (top, length, over, self.scroller(top, length, length - over, total))
            });
            // Where a view goes, and where in it.
            let place = |frame: NSRect| -> (Retained<NSView>, NSRect) {
                let at = frame.origin.y;
                match &list {
                    Some((top, length, _, list)) if at >= *top && at < top + length => {
                        let up = length - (at - top) - frame.size.height;
                        let origin = NSPoint::new(frame.origin.x.round(), up.round());
                        (list.clone(), NSRect::new(origin, frame.size))
                    }
                    Some((top, _, over, _)) if at >= *top => {
                        let origin = NSPoint::new(frame.origin.x, at - over);
                        (self.content.clone(), flipped(NSRect::new(origin, frame.size)))
                    }
                    _ => (self.content.clone(), flipped(frame)),
                }
            };
            for stale in self.placed.borrow_mut().drain(..) {
                stale.removeFromSuperview();
            }
            let mut boxes = Vec::new();
            let cards = cards.into_iter().map(|(top, bottom)| {
                let size = NSSize::new(l.card_width(), bottom - top);
                NSRect::new(NSPoint::new(l.card_x(), top), size)
            });
            for frame in cards.chain(beside.map(|(_, frame)| frame)) {
                let card = NSBox::new(self.mtm);
                card.setBoxType(NSBoxType::Custom);
                card.setTitlePosition(NSTitlePosition::NoTitle);
                card.setBorderWidth(0.);
                card.setCornerRadius(t.metrics.group_radius.into());
                card.setFillColor(&pm_shell::settings_window::form_background(true));
                boxes.push((card, frame));
            }
            let hairline = 1. / self.window.backingScaleFactor().max(1.);
            for top in rules {
                let rule = NSBox::new(self.mtm);
                rule.setBoxType(NSBoxType::Custom);
                rule.setTitlePosition(NSTitlePosition::NoTitle);
                rule.setBorderWidth(0.);
                rule.setFillColor(&NSColor::separatorColor());
                boxes.push((rule, NSRect::new(
                    NSPoint::new(l.text_x(), top),
                    NSSize::new(l.card_width() - 2. * l.pad, hairline),
                )));
            }
            // Cards, then hairlines, under every control.
            for (placed, frame) in boxes.iter().rev() {
                let (parent, frame) = place(*frame);
                placed.setFrame(frame);
                parent.addSubview_positioned_relativeTo(placed, NSWindowOrderingMode::Below, None);
            }
            *self.placed.borrow_mut() = boxes.into_iter().map(|(placed, _)| placed).collect();
            let mut previous: Option<Retained<NSView>> = None;
            for (view, frame) in frames {
                let (parent, frame) = place(frame);
                view.setFrame(frame);
                // A view already in the sheet stays put: re-adding it would
                // end an edit. A row left out until now joins it in reading
                // order, after the view laid out before it.
                if !animate {
                    parent.addSubview(&view);
                } else if unsafe { view.superview() }.is_none() {
                    self.content.addSubview_positioned_relativeTo(
                        &view,
                        NSWindowOrderingMode::Above,
                        previous.as_deref(),
                    );
                }
                previous = Some(view);
            }
            if animate {
                for view in self.content.subviews().iter() {
                    view.setAutoresizingMask(NSAutoresizingMaskOptions::ViewMinYMargin);
                }
                let mut frame = self.window.frame();
                let grow = total - height;
                frame.size.height += grow;
                frame.origin.y -= grow;
                self.window.setFrame_display_animate(frame, true, true);
            }
        }
        /// Shows a message in the buttons' line, before them. One too long for
        /// that stands between the rows and the buttons, and the sheet is
        /// taller while it does.
        pub fn set_footer_message(&self, text: &str, rgb: u32) {
            if text.is_empty() && self.footer_message.get().is_none() {
                return;
            }
            let label = self.footer_message.get_or_init(|| {
                let label = self.wrapping("", self.tokens.typography.label.into(), rgb);
                self.content.addSubview(&label);
                label
            });
            label.setStringValue(&NSString::from_str(text));
            label.setTextColor(Some(&colour(rgb)));
            label.setHidden(text.is_empty());
            let order = self.buttons_order.borrow();
            let Some((order, leading)) = order.as_ref() else {
                return;
            };
            let footer: Vec<_> = order.iter().chain(leading).map(|id| &self.buttons[id]).collect();
            let frames = |ids: &[String]| -> Vec<NSRect> {
                ids.iter().map(|id| self.buttons[id].frame()).collect()
            };
            let (order, leading) = (frames(order), frames(leading));
            let end = |f: &NSRect| f.origin.x + f.size.width;
            let left = self.layout.label_x() - self.layout.beside;
            let x = leading.iter().map(|f| end(f) + self.layout.gap).fold(left, f64::max);
            let right = order.iter().map(|f| f.origin.x).fold(self.layout.width - left, f64::min);
            let fits = |width: f64| {
                label.setPreferredMaxLayoutWidth(width);
                let size = label.sizeThatFits(NSSize::new(width, f64::MAX));
                NSSize::new(size.width.ceil(), size.height.ceil())
            };
            let line = fits(f64::MAX);
            let beside = line.width <= right - self.layout.pad - x;
            let wide = self.layout.width - 2. * left;
            let size = if beside { line } else { NSSize::new(wide, fits(wide).height) };
            // What the message adds to the sheet, under everything else.
            let grown = if beside || text.is_empty() { 0. } else { size.height };
            let shift = grown - self.footer_grown.replace(grown);
            if shift != 0. {
                let mut content = self.content.frame().size;
                content.height += shift;
                self.window.setContentSize(content);
                self.content.setFrameSize(content);
                for view in self.content.subviews().iter() {
                    if !footer.iter().any(|b| std::ptr::eq(&***b as &NSView, &*view)) {
                        let mut origin = view.frame().origin;
                        origin.y += shift;
                        view.setFrameOrigin(origin);
                    }
                }
            }
            let buttons = order.iter().chain(&leading);
            let top = buttons.map(|f| f.origin.y + f.size.height).fold(0., f64::max);
            let middle = order.first().map_or(0., |f| f.origin.y + f.size.height / 2.);
            let origin = if beside {
                NSPoint::new(x, (middle - size.height / 2.).round())
            } else {
                NSPoint::new(left, top + f64::from(self.tokens.space.md))
            };
            label.setFrame(NSRect::new(origin, size));
        }
        /// Main-thread shell binds native targets that only enqueue typed IDs.
        /// # Safety
        /// The target must implement selector(control:) and outlive this sheet.
        pub unsafe fn bind(&self, target: &AnyObject, action: Sel) {
            for control in self
                .buttons
                .values()
                .map(|v| &**v as &NSControl)
                .chain(self.fields.values().map(|v| &**v as &NSControl))
                .chain(self.controls.values().map(|v| &**v))
            {
                unsafe {
                    control.setTarget(Some(target));
                    control.setAction(Some(action));
                }
            }
        }
        /// Puts the sheet on `owner`. `cancel` answers whatever waits on it
        /// if the sheet never begins (a development lane holds sheets while
        /// the app is inactive: `child_window::sheet`).
        pub fn present(
            &self,
            owner: &NSWindow,
            first: Option<&str>,
            cancel: impl FnOnce() + 'static,
        ) {
            let (on, sheet) = (objc2::Message::retain(owner), self.window.clone());
            gpui_macos::child_window::sheet(
                owner,
                &self.window,
                move || on.beginSheet_completionHandler(&sheet, None),
                cancel,
            );
            if let Some(field) = first.and_then(|id| self.fields.get(id)) {
                self.window.makeFirstResponder(Some(field));
                unsafe { field.selectText(None) };
            } else if let Some(editor) = first.and_then(|id| self.editors.get(id)) {
                self.window.makeFirstResponder(Some(editor));
                unsafe { editor.selectAll(None) };
            }
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn geometry_uses_host_tokens_in_every_appearance() {
        for scheme in [pm_design::Scheme::Light, pm_design::Scheme::Dark] {
            for increase_contrast in [false, true] {
                let mut t = Tokens::new(
                    scheme,
                    pm_design::Accessibility {
                        increase_contrast,
                        ..Default::default()
                    },
                );
                t.metrics.sheet_inset += 3.;
                t.metrics.sheet_value_column += 5.;
                for wide in [false, true] {
                    let g = SheetLayout::resolve(&t, wide);
                    assert_eq!(g.inset, f64::from(t.metrics.sheet_inset));
                    assert_eq!(g.value_column, f64::from(t.metrics.sheet_value_column));
                    assert_eq!(
                        g.width,
                        f64::from(if wide {
                            t.metrics.sheet_width_wide
                        } else {
                            t.metrics.sheet_width
                        })
                    );
                    // One text column, a row inset inside the cards; controls
                    // end the same inset inside the other edge.
                    assert_eq!(g.text_x(), g.inset + f64::from(t.metrics.inset));
                    assert_eq!(g.text_x() + g.control_right(), g.width);
                    assert_eq!(g.card_width() + 2. * g.inset, g.width);
                    // Something beside the cards narrows them from the leading
                    // edge alone: controls still end where they did.
                    let beside = SheetLayout { beside: 100., ..g };
                    assert_eq!(beside.card_x(), g.card_x() + 100.);
                    assert_eq!(beside.card_x() + beside.card_width(), g.width - g.inset);
                    assert_eq!(beside.control_right(), g.control_right());
                    // A size's two fields and their cross fit the value column.
                    assert!(2. * g.number_width() + g.cross_width() + 2. * g.gap <= g.value_column);
                    assert!(g.text_width() <= g.card_width() / 2.);
                }
            }
        }
    }
}
