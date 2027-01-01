//! The controls as we draw them, from the recipes in `crate::kit`. What is
//! said to one without a context at hand (`focus`, `key`) reaches it on the
//! window's next turn.
use super::*;
use crate::{
    MenuEntry,
    kit::{self, Button, ButtonSize, Choice, Kit, Recipes},
    motion::Motion,
    symbol::{Weight, symbol},
    text::{TextEvent, TextField, TextKind},
};
use gpui::{accesskit::Action, prelude::*};
use pm_design::{ResolvedControlStyle, TEXT_FONT, Tokens};
use serde_json::json;
use std::{
    cell::{Cell, RefCell},
    sync::Arc,
    time::{Duration, Instant},
};

mod colour;
#[cfg(test)]
mod tests;

/// What a control is asked by a call that has no context.
enum Act {
    Key(String),
    Focus,
    Text(String),
}

/// How a push button stands apart from the regular ones.
#[derive(Clone, Copy, PartialEq)]
enum Shape {
    Regular,
    /// A row's own button, a small capsule.
    Small,
    /// A window's or a sheet's one action; its corners are the capsule's or,
    /// `square`, the sheet's.
    Large { square: bool },
    Capsule { strong: bool },
    Circle,
    /// In a floating bar, whose end its corner follows.
    Bar,
}

/// A slider's knob in the hand.
struct Pull {
    drag: SliderDrag,
    at: f64,
    /// The position its panel was told last.
    sent: f64,
}

pub struct NativeControl {
    kind: Kind,
    id: SharedString,
    name: RefCell<SharedString>,
    help: RefCell<Option<SharedString>>,
    title: SharedString,
    /// A pop-up's own title (`display`).
    shown: Option<SharedString>,
    value: Value,
    options: Vec<Value>,
    /// Rows and value that came while the menu was open and are more than new
    /// titles: shown once it has closed.
    waiting: Option<(Vec<Value>, Value)>,
    source: Option<RowSource>,
    disabled: bool,
    default: bool,
    destructive: bool,
    inline: bool,
    quiet: bool,
    pull: bool,
    well: bool,
    glass: bool,
    tint: Option<u32>,
    symbol: Option<String>,
    image: Option<Arc<RenderImage>>,
    shape: Shape,
    /// The width its caller set, and the least one.
    asked: (Option<f32>, Option<f32>),
    width: f32,
    height: f32,
    /// Fills a slot that may be narrower than `width` (its node has
    /// `flexShrink`); the title then fades out.
    pub fill: bool,
    stretch: bool,
    /// How opaque the control is (a code field drawn by its view is 0: it
    /// keeps the keyboard and pastes).
    pub alpha: f32,
    tokens: RefCell<Tokens>,
    style: RefCell<Option<ResolvedControlStyle>>,
    track: Option<u32>,
    text: Arc<WindowTextSystem>,
    motion: Motion<u64>,
    build: Option<BuildSnapshot>,
    busy: Option<Instant>,
    focus: FocusHandle,
    tab: isize,
    has_focus: bool,
    watching: Vec<Subscription>,
    acts: async_channel::Sender<Act>,
    /// Where it was painted.
    place: Rc<Cell<Bounds<Pixels>>>,
    /// The mouse button went down here; the part the pointer is on now.
    hold: Option<Option<usize>>,
    /// The part a key pressed, shown for a moment.
    tapped: Option<(usize, Task<()>)>,
    pulled: Option<Pull>,
    live: Cell<bool>,
    /// The slider was pressed and the pointer hasn't left it: the wheel is
    /// its own until then, and the panel's otherwise.
    aimed: bool,
    wheel: f32,
    /// Moves of the pointer are of interest wherever it is.
    follows: Rc<Cell<bool>>,
    menu_open: bool,
    field: Option<Entity<TextField>>,
    placeholder: RefCell<Option<String>>,
    bare: bool,
    shortcut: Option<SharedString>,
    host_revision: Option<u64>,
    picker: Option<colour::Picker>,
}
impl EventEmitter<Value> for NativeControl {}
impl Focusable for NativeControl {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.field.as_ref().map_or_else(|| self.focus.clone(), |field| field.focus_handle(cx))
    }
}

/// The words of a row or a segment.
fn row_label(option: &Value) -> &str {
    option["label"].as_str().or(option.as_str()).unwrap_or("")
}
fn is_rule(option: &Value) -> bool {
    option.is_null() || option["separator"] == true || row_label(option).is_empty()
}
fn quiet_symbol(name: &str, size: f32, ink: u32, window: &Window) -> AnyElement {
    symbol(name, size, Weight::Medium, ink, window)
}

impl NativeControl {
    pub fn new(spec: ControlSpec<'_>, t: &Tokens, window: &Window, cx: &mut Context<Self>) -> Self {
        let kind = spec.kind;
        let popup = matches!(kind, Kind::Popup | Kind::PopupTrigger);
        let typed = matches!(kind, Kind::Search | Kind::Text);
        let (acts, asked) = async_channel::unbounded();
        cx.spawn_in(window, async move |control, cx| {
            while let Ok(act) = asked.recv().await {
                if control.update_in(cx, |c, window, cx| c.act(act, window, cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
        let mut watching = vec![];
        let field = typed.then(|| {
            let text = spec.value.as_str().unwrap_or("");
            let field = cx.new(|cx| {
                let mut field =
                    TextField::new(TextKind::Form, spec.label, text, t.clone(), window, cx);
                field.set_bare(true);
                field.set_placeholder(spec.label);
                field.set_disabled(spec.disabled);
                field
            });
            watching.push(cx.subscribe(&field, Self::typed));
            watching.push(cx.observe(&field, |c, field, cx| {
                c.has_focus = field.read(cx).has_keyboard();
                cx.notify();
            }));
            field
        });
        let mut control = Self {
            kind,
            id: spec.identifier.to_owned().into(),
            help: RefCell::default(),
            name: RefCell::new(spec.label.to_owned().into()),
            title: spec.label.to_owned().into(),
            shown: None,
            value: spec.value.clone(),
            options: spec.options,
            waiting: None,
            source: None,
            disabled: spec.disabled,
            default: spec.default,
            destructive: spec.destructive,
            inline: spec.inline,
            quiet: spec.quiet,
            pull: spec.pull,
            well: spec.well,
            glass: spec.glass,
            tint: spec.tint,
            symbol: spec.symbol.map(str::to_owned),
            image: None,
            shape: Shape::Regular,
            asked: (None, None),
            width: 0.,
            height: match kind {
                _ if spec.well => t.metrics.field,
                Kind::Text => HEADER_SEARCH_HEIGHT,
                Kind::Search if spec.symbol.is_some() => HEADER_SEARCH_HEIGHT,
                _ => t.metrics.control,
            },
            fill: typed,
            stretch: spec.well && popup,
            alpha: 1.,
            tokens: RefCell::new(t.clone()),
            style: RefCell::new(None),
            track: t.look.styles.slider().fill,
            text: window.text_system().clone(),
            motion: Motion::default(),
            build: None,
            busy: None,
            focus: cx.focus_handle().tab_stop(!spec.disabled),
            tab: 0,
            has_focus: false,
            watching,
            acts,
            place: Rc::default(),
            hold: None,
            tapped: None,
            pulled: None,
            live: Cell::new(false),
            aimed: false,
            wheel: 0.,
            follows: Rc::default(),
            menu_open: false,
            field,
            placeholder: RefCell::new(None),
            bare: false,
            shortcut: spec.symbol.filter(|_| matches!(kind, Kind::Search)).map(|s| s.to_owned().into()),
            host_revision: None,
            picker: None,
        };
        control.fit();
        control
    }
    pub fn header_search(
        label: &str,
        id: &str,
        value: &str,
        t: &Tokens,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::header_search_with_shortcut(label, id, value, "Ctrl+F", t, window, cx)
    }
    /// The search field in a sidebar whose focus shortcut differs from Find.
    pub fn header_search_with_shortcut(
        label: &str,
        id: &str,
        value: &str,
        shortcut: &str,
        t: &Tokens,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut control = Self::new(
            ControlSpec {
                kind: Kind::Search,
                label,
                identifier: id,
                value: &Value::String(value.to_owned()),
                options: vec![],
                disabled: false,
                default: false,
                destructive: false,
                inline: false,
                quiet: false,
                pull: false,
                tint: None,
                symbol: None,
                glass: true,
                well: false,
            },
            t,
            window,
            cx,
        );
        control.shortcut = Some(shortcut.to_owned().into());
        control.height = HEADER_SEARCH_HEIGHT;
        control
    }

    pub fn set_build_snapshot(&mut self, build: Option<BuildSnapshot>) -> bool {
        let build = build.filter(|b| b.ready.unwrap_or(0.) < 1.);
        let changed = self.build != build;
        self.build = build;
        changed
    }
    /// It is drawn with everything else: there is no picture to wait for.
    pub fn snapshot_pending(&self) -> bool {
        false
    }
    /// The width the control fits its title in.
    pub fn width(&self) -> f32 {
        self.width
    }
    /// How far a mark's hit area reaches past what is seen, on each side.
    pub fn overhang(&self) -> f32 {
        if matches!(self.kind, Kind::Checkbox | Kind::Radio) { (self.width - MARK) / 2. } else { 0. }
    }
    pub fn height(&self) -> f32 {
        self.height
    }
    /// Other tokens (the look or the scheme changed).
    pub fn set_tokens(&mut self, t: &Tokens, cx: &mut Context<Self>) {
        self.tokens.replace(t.clone());
        self.track = t.look.styles.slider().fill;
        if let Some(field) = &self.field {
            field.update(cx, |field, _| field.set_tokens(t.clone()));
        }
        self.fit();
        cx.notify();
    }
    pub fn apply_look(&mut self, styles: &pm_design::look::Styles) {
        self.track = styles.slider().fill;
    }
    /// The style a developer or an extension gives it, or none again.
    pub fn apply_resolved_style(&self, resolved: &ResolvedControlStyle, t: &Tokens) {
        self.tokens.replace(t.clone());
        self.style.replace(resolved.has_override.then(|| resolved.clone()));
    }
    fn style(&self) -> ResolvedControlStyle {
        let style = self.style.borrow().clone();
        let mut style = style.unwrap_or_else(|| ResolvedControlStyle::unmodified(&self.tokens.borrow()));
        style.disabled |= self.disabled;
        style
    }
    fn enabled(&self) -> bool {
        !self.style().disabled && self.build.is_none()
    }

    /// Gives it the keyboard; a text is selected whole.
    pub fn focus(&self) {
        let _ = self.acts.try_send(Act::Focus);
    }
    /// Takes the keyboard when it is next on screen.
    pub fn focus_on_paint(&self) {
        self.focus();
    }
    /// Whether this control or its field has the keyboard.
    pub fn focused(&self) -> bool {
        self.has_focus
    }
    pub fn set_tab_index(&mut self, index: isize) {
        self.tab = index;
        let stop = index >= 0 && !self.disabled;
        if (self.focus.tab_index, self.focus.tab_stop) != (index.max(0), stop) {
            self.focus = self.focus.clone().tab_stop(stop).tab_index(index.max(0));
        }
    }
    /// A text the view's host set (a filter applied from outside) replaces
    /// what is typed, once per revision.
    pub fn host_text(&mut self, text: &str, revision: u64) {
        if self.host_revision.replace(revision) != Some(revision) {
            let _ = self.acts.try_send(Act::Text(text.to_owned()));
        }
    }
    pub fn clear_search(&self) {
        let _ = self.acts.try_send(Act::Text(String::new()));
    }
    /// The height its place gives it (a field under the cells its view draws).
    pub fn set_height(&mut self, height: f32) {
        self.height = height;
    }
    /// A text field whose view draws the well round it.
    pub fn borderless(&mut self) {
        if matches!(self.kind, Kind::Text) {
            self.bare = true;
            self.height = (self.tokens.borrow().typography.body * 1.35).ceil();
        }
    }
    /// What it is called, when that is not its title or its placeholder.
    pub fn describe(&self, label: &str) {
        self.name.replace(label.to_owned().into());
    }
    /// A push button at work: a spinner in place of its title, the button
    /// where it was and as wide; `false` gives the title back.
    pub fn set_busy(&mut self, busy: bool) {
        if busy != self.busy.is_some() {
            self.busy = busy.then(Instant::now);
        }
    }
    /// A search field's placeholder, when it is not its label.
    pub fn placeholder(&self, text: &str) {
        self.placeholder.replace(Some(text.to_owned()));
    }
    pub fn is_popup(&self) -> bool {
        matches!(self.kind, Kind::Popup | Kind::PopupTrigger)
    }
    pub fn is_search(&self) -> bool {
        matches!(self.kind, Kind::Search)
    }

    fn shaped(&mut self, shape: Shape, height: f32, width: Option<f32>) {
        if matches!(self.kind, Kind::Push) {
            self.shape = shape;
            self.height = height;
            self.asked.0 = width;
            self.fit();
        }
    }
    /// A window's one primary action, `width` wide.
    pub fn prominent(&mut self, width: f32) {
        self.shaped(Shape::Large { square: false }, LARGE, Some(width));
    }
    /// A push button at the small size, a capsule: a row's own button.
    pub fn small(&mut self) {
        self.shaped(Shape::Small, SMALL, None);
    }
    /// A full-width push button of a sheet's column; its corners follow the
    /// sheet's.
    pub fn wide(&mut self, width: f32) {
        self.shaped(Shape::Large { square: true }, LARGE, Some(width));
    }
    /// As high, as wide as its title needs but no narrower than `least`; that
    /// width.
    pub fn large(&mut self, least: f32) -> f32 {
        self.asked.1 = Some(least);
        self.shaped(Shape::Large { square: true }, LARGE, None);
        self.width
    }
    /// Onboarding's way on, or beside it: a capsule `height` high, as wide as
    /// given or as its title; a page's one action (`strong`) has a heavier one.
    pub fn glass_capsule(&mut self, width: Option<f32>, height: f32, strong: bool) {
        self.shaped(Shape::Capsule { strong }, height, width);
    }
    /// Back: a circle `side` across holding only the button's symbol.
    pub fn glass_circle(&mut self, side: f32, label: &str) {
        self.describe(label);
        self.shaped(Shape::Circle, side, Some(side));
    }
    /// A button of a floating bar (`glass_bar`), `width` wide: bare until the
    /// pointer is on it, unless it stands in a card.
    pub(crate) fn in_bar(&mut self, width: f32, height: f32, card: bool) {
        self.inline = !card;
        self.shaped(Shape::Bar, height, Some(width));
    }
    /// What it does, in words, for its tooltip.
    pub(crate) fn help(&self, help: &str) {
        self.help.replace(Some(help.to_owned().into()));
    }
    /// Another title on a button that stays while the page under it changes.
    pub fn stand_for(&mut self, label: &str, identifier: &str) {
        self.id = identifier.to_owned().into();
        self.title = label.to_owned().into();
        self.describe(label);
        self.fit();
    }
    /// A picture before the title (a sign-in provider's mark).
    pub fn set_leading_image(&mut self, image: Arc<RenderImage>) {
        self.image = Some(image);
        self.fit();
    }
    /// Whether the control takes the whole width of its row.
    pub fn stretches(&self) -> bool {
        self.stretch
    }
    /// A slider runs as far as its row goes; a segmented control fills its
    /// row with equal segments.
    pub fn stretch(&mut self) {
        self.stretch |= matches!(self.kind, Kind::Slider | Kind::Segmented);
    }
    pub fn keep(&self) {}
    /// A slider that reports each step of a pull as `{drag: value}`, then
    /// `{drag, end: true}` on release (`drag` is null when a right-click took
    /// it back). Keys and the wheel still send the plain value.
    pub fn live_slider(&self) {
        self.live.set(true);
    }
    /// Whether Return presses this button, which is then drawn in the accent.
    pub fn default_button(&mut self, on: bool, cx: &mut Context<Self>) {
        if matches!(self.kind, Kind::Push) && self.default != on {
            self.default = on;
            cx.notify();
        }
    }
    /// A push button's title follows the panel; its width follows the title.
    pub fn retitle(&mut self, title: &str, cx: &mut Context<Self>) {
        if matches!(self.kind, Kind::Push) && self.title != title {
            self.title = title.to_owned().into();
            self.describe(title);
            self.fit();
            cx.notify();
        }
    }
    pub fn popup_width(&mut self, width: Option<f32>, minimum: Option<f32>) {
        if self.is_popup() {
            self.asked = (width, minimum);
            self.fit();
        }
    }
    /// The panel's own menu for this trigger is open: it stays pressed.
    pub fn menu_open(&mut self, open: bool) {
        self.menu_open = open;
    }
    /// A pop-up's own title, shown instead of its row; the row keeps its
    /// tick. `None` shows the row.
    pub fn display(&mut self, title: Option<&str>) {
        self.shown = title.map(|t| t.to_owned().into());
        self.fit();
    }
    /// Rows this pop-up's menu lists when it opens, from `source` (a long
    /// list the panel never builds). `options` stay what the closed one shows.
    pub fn fill_rows(&mut self, source: Option<RowSource>) {
        self.source = source;
    }
    pub fn update(
        &mut self,
        value: &Value,
        options: &[Value],
        disabled: bool,
        cx: &mut Context<Self>,
    ) {
        if self.disabled != disabled {
            self.disabled = disabled;
            self.set_tab_index(self.tab);
            self.hold = None;
            if let Some(field) = &self.field {
                field.update(cx, |field, _| field.set_disabled(disabled));
            }
        }
        if self.field.is_some() {
            // The host's value can lag what is typed: only a new one counts.
            if self.value != *value {
                let text = value.as_str().unwrap_or("").to_owned();
                self.field.as_ref().unwrap().update(cx, |field, cx| field.set_value(&text, cx));
            }
        } else if self.is_popup() {
            self.set_rows(options, value);
        } else if self.options != options {
            self.options = options.to_vec();
        }
        if self.pulled.is_none() && self.waiting.is_none() {
            self.value = value.clone();
        }
        self.fit();
        cx.notify();
    }
    /// Rows for the same values in the same order only change their titles,
    /// open menu or not; others wait for an open menu to close, whose answer
    /// names a row by its place.
    fn set_rows(&mut self, options: &[Value], value: &Value) {
        let same = self.options.len() == options.len()
            && self.options.iter().zip(options).all(|(a, b)| row_value(a) == row_value(b));
        if self.menu_open && matches!(self.kind, Kind::Popup) && !same {
            self.waiting = Some((options.to_vec(), value.clone()));
        } else {
            self.waiting = None;
            self.options = options.to_vec();
        }
    }

    fn measure(&self, text: &str, size: f32, weight: f32) -> f32 {
        kit::text_width(&self.text, text, size, weight, false)
    }
    /// The room before a pop-up's title and after its chevrons.
    fn popup_pads(&self, t: &Tokens) -> (f32, f32) {
        match () {
            _ if self.inline => (t.space.xs, t.space.hair),
            _ if self.well => (t.metrics.gap, t.space.xs),
            _ => (t.space.lg, t.space.md),
        }
    }
    /// The type of a pop-up's title.
    fn popup_type(&self) -> (f32, f32) {
        let t = &self.tokens.borrow().typography;
        if self.pull && self.inline && !self.quiet {
            (t.heading, t.display_weight)
        } else {
            (t.body, t.regular_weight)
        }
    }
    /// How high it is drawn: a button, a pop-up and segments stand a little
    /// lower than the slot they are given.
    fn face_height(&self) -> f32 {
        let t = self.tokens.borrow();
        let low = match self.kind {
            Kind::Push => self.shape == Shape::Regular && !self.is_symbol_only(),
            Kind::Popup | Kind::PopupTrigger => true,
            Kind::Segmented => !self.glass && !t.aqua(),
            _ => false,
        };
        if low && self.height == t.metrics.control { t.metrics.field } else { self.height }
    }
    fn button_size(&self) -> ButtonSize {
        let t = self.tokens.borrow();
        let mut size = ButtonSize::regular(&t, self.button());
        size.height = self.face_height();
        size.flat = true;
        if self.button() != Button::Primary {
            size.weight = t.typography.regular_weight;
        }
        // What is glass on a Mac floats: it stays raised.
        match self.shape {
            Shape::Regular => size.radius = t.metrics.inner_radius,
            Shape::Small => {
                (size.radius, size.padding) = (self.height / 2., t.space.md);
                size.text = t.typography.minimum;
            }
            Shape::Large { square } => {
                size.radius = if square { t.metrics.control_radius } else { self.height / 2. };
                size.text = t.typography.title;
            }
            Shape::Capsule { strong } => {
                size.flat = false;
                (size.radius, size.padding) = (self.height / 2., t.space.xl);
                size.text = if self.height > 36. { t.typography.heading } else { t.typography.title };
                size.weight = if strong { t.typography.display_weight } else { t.typography.medium_weight };
            }
            Shape::Circle | Shape::Bar => {
                (size.radius, size.padding, size.flat) = (self.height / 2., 0., false);
            }
        }
        size
    }
    fn button(&self) -> Button {
        if self.is_symbol_only() || self.inline {
            Button::Quiet
        } else if self.destructive {
            Button::Destructive
        } else if self.default || (self.tint.is_some() && !self.disabled) {
            Button::Primary
        } else {
            Button::Neutral
        }
    }
    fn is_symbol_only(&self) -> bool {
        matches!(self.kind, Kind::Push)
            && self.title.is_empty()
            && self.symbol.is_some()
            && self.shape == Shape::Regular
    }
    fn segments(&self) -> Vec<Choice> {
        let t = self.tokens.borrow();
        let own = !self.stretch && !self.fill;
        let titles: Vec<f32> = self
            .options
            .iter()
            .map(|o| match o["symbol"].as_str() {
                Some(_) => t.metrics.symbol_panel,
                None => self.measure(row_label(o), t.typography.body, t.typography.regular_weight),
            })
            .collect();
        let room = 2. * match () {
            _ if self.well => t.space.md,
            _ => t.space.lg + t.space.hair,
        };
        self.options
            .iter()
            .zip(titles)
            .map(|(o, title)| Choice {
                label: row_label(o).to_owned().into(),
                symbol: o["symbol"].as_str().map(str::to_owned),
                tip: o["tip"].as_str().map(|s| s.to_owned().into()),
                on: o["disabled"] != true,
                width: own.then_some(title + room),
            })
            .collect()
    }
    /// Its width follows what is written on it.
    fn fit(&mut self) {
        let t = self.tokens.borrow().clone();
        let m = &t.metrics;
        let width = match self.kind {
            Kind::Checkbox | Kind::Radio => m.hit,
            Kind::Switch => kit::CONTROL_SWITCH.0,
            Kind::Slider | Kind::Search | Kind::Text => m.value_column,
            Kind::Well => colour::WIDTH,
            Kind::Push if self.is_symbol_only() || self.shape == Shape::Circle => self.height,
            Kind::Push => {
                let size = self.button_size();
                let lead = self.symbol.is_some() || self.image.is_some();
                let lead = if lead { m.symbol_panel + t.space.xs } else { 0. };
                self.measure(&self.title, size.text, size.weight) + lead + 2. * size.padding
            }
            Kind::Segmented => {
                let gap = kit::choice_gap(&t);
                let own = std::mem::take(&mut self.fill);
                let stretch = std::mem::take(&mut self.stretch);
                let widths = self.segments();
                (self.fill, self.stretch) = (own, stretch);
                gap + widths.iter().map(|c| c.width.unwrap_or(0.) + gap).sum::<f32>()
            }
            Kind::Popup | Kind::PopupTrigger => {
                let (size, weight) = self.popup_type();
                let words = if self.inline || self.shown.is_some() {
                    self.measure(&self.popup_title(), size, weight)
                } else {
                    self.options
                        .iter()
                        .map(|o| self.measure(row_label(o), size, weight))
                        .fold(self.measure(&self.popup_title(), size, weight), f32::max)
                };
                let (lead, trail) = self.popup_pads(&t);
                let pads = lead + trail;
                // A plain one keeps the words well clear of the chevrons.
                let gap = if self.inline || self.well { t.space.hair } else { t.space.xl };
                let fits = words + gap + CHEVRON + pads;
                if self.inline { fits } else { fits.max(m.value_column) }
            }
        };
        let (set, least) = self.asked;
        self.width = set.unwrap_or(width).max(least.unwrap_or(0.)).max(m.hit.min(self.height));
    }

    fn popup_title(&self) -> SharedString {
        if let Some(title) = &self.shown {
            return title.clone();
        }
        let row = self.options.iter().find(|o| !is_rule(o) && row_value(o) == &self.value);
        let title = match row {
            Some(row) => row_label(row),
            // A pull-down's title may be no row of its menu.
            None if self.pull => self.value.as_str().unwrap_or(""),
            // Rows with ticks of their own have no one value.
            None if self.options.iter().any(|o| o.get("checked").is_some()) => "",
            None => self.options.first().map_or("", row_label),
        };
        title.to_owned().into()
    }

    /// Full keyboard use. Space, Return and the vertical arrows open a
    /// pop-up; Space presses a button, a check or a switch; the arrows walk
    /// segments and step a slider. Returns whether the key was the control's.
    pub fn key(&self, key: &str) -> bool {
        let takes = self.takes(key);
        if takes {
            let _ = self.acts.try_send(Act::Key(key.to_owned()));
        }
        takes
    }
    fn takes(&self, key: &str) -> bool {
        let press = matches!(key, "space" | "enter");
        self.enabled()
            && match self.kind {
                Kind::Popup | Kind::PopupTrigger => press || matches!(key, "up" | "down"),
                Kind::Push | Kind::Checkbox | Kind::Radio | Kind::Well => press,
                Kind::Switch => key == "space",
                Kind::Segmented => matches!(key, "left" | "right"),
                Kind::Slider => matches!(
                    key,
                    "left" | "right" | "up" | "down" | "home" | "end" | "pageup" | "pagedown"
                ),
                Kind::Search | Kind::Text => false,
            }
    }
    fn act(&mut self, act: Act, window: &mut Window, cx: &mut Context<Self>) {
        match act {
            Act::Focus => match &self.field {
                Some(field) => field.update(cx, |field, cx| field.begin_editing_selecting_all(cx)),
                None => self.focus.focus(window, cx),
            },
            Act::Text(text) => {
                if let Some(field) = &self.field {
                    field.update(cx, |field, cx| {
                        if field.editing_text() != text {
                            field.replace_text(&text, cx);
                        }
                    });
                }
                self.value = json!(text);
            }
            // It may have been turned off since the key.
            Act::Key(key) if self.takes(&key) => self.pressed_key(&key, window, cx),
            Act::Key(_) => {}
        }
        cx.notify();
    }
    fn pressed_key(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) {
        match self.kind {
            Kind::Segmented => {
                let now = self.chosen();
                let on = |i: &usize| self.options[*i]["disabled"] != true;
                let next = if key == "right" {
                    (now.map_or(0, |i| i + 1)..self.options.len()).find(on)
                } else {
                    (0..now.unwrap_or(self.options.len())).rev().find(on)
                };
                if let Some(next) = next {
                    self.fire(next, window, cx);
                }
            }
            Kind::Slider => {
                let range = Range::of(&self.options);
                let now = self.number();
                let up = matches!(key, "right" | "up" | "pageup");
                let next = match key {
                    "home" => range.min,
                    "end" => range.max,
                    "pageup" | "pagedown" => (0..5).fold(now, |v, _| range.nudge(v, up)),
                    _ => range.nudge(now, up),
                };
                self.set_number(next, cx);
            }
            Kind::Popup | Kind::PopupTrigger | Kind::Well => self.fire(0, window, cx),
            _ => {
                let clear = cx.spawn(async move |control, cx| {
                    cx.background_executor().timer(Duration::from_millis(110)).await;
                    let _ = control.update(cx, |c, cx| {
                        c.tapped = None;
                        cx.notify();
                    });
                });
                self.tapped = Some((0, clear));
                self.fire(0, window, cx);
            }
        }
    }
    fn chosen(&self) -> Option<usize> {
        self.value.as_u64().map(|i| i as usize).filter(|i| *i < self.options.len())
    }
    fn number(&self) -> f64 {
        let range = Range::of(&self.options);
        self.value.as_f64().unwrap_or(range.min).clamp(range.min, range.max)
    }
    fn set_number(&mut self, next: f64, cx: &mut Context<Self>) {
        if next != self.number() {
            self.value = json!(next);
            cx.emit(json!(next));
            cx.notify();
        }
    }
    /// The control does what a press on `part` is for.
    fn fire(&mut self, part: usize, window: &mut Window, cx: &mut Context<Self>) {
        let value = match self.kind {
            Kind::Popup => return self.open(window, cx),
            Kind::Well => return self.open_picker(window, cx),
            Kind::Push if self.busy.is_some() => return,
            Kind::Push | Kind::PopupTrigger => return cx.emit(Value::Null),
            // One that is on in part turns on whole.
            Kind::Checkbox | Kind::Switch => json!(self.value != true),
            Kind::Radio => json!(true),
            Kind::Segmented => json!(part),
            Kind::Slider | Kind::Search | Kind::Text => return,
        };
        self.value = value.clone();
        cx.emit(value);
        cx.notify();
    }

    fn open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.menu_open {
            return;
        }
        // The rows its host lists now, and its own row among them.
        if let Some(mut rows) = self.source.as_ref().map(|list| list()).filter(|r| !r.is_empty()) {
            let own = self.options.iter().find(|o| row_value(o) == &self.value).cloned();
            if let Some(own) = own.filter(|own| !rows.iter().any(|r| row_value(r) == row_value(own))) {
                rows.insert(1, own);
            }
            self.options = rows;
        }
        let ticks = self.options.iter().any(|o| o.get("checked").is_some());
        let entries = self.options.iter().enumerate().map(|(i, o)| {
            if is_rule(o) {
                return MenuEntry::separator();
            }
            if o["header"] == true {
                return MenuEntry::header(row_label(o));
            }
            let on = if ticks { o["checked"] == true } else { row_value(o) == &self.value };
            let mut entry = MenuEntry::item(row_label(o), i.to_string()).checked(on);
            entry.enabled = o["disabled"] != true;
            entry
        });
        let (entries, details): (Vec<_>, Vec<_>) = entries
            .zip(self.options.iter().map(|o| o["detail"].as_str().unwrap_or("").to_owned()))
            .unzip();
        let selected = self.options.iter().position(|o| !is_rule(o) && row_value(o) == &self.value);
        self.menu_open = true;
        cx.notify();
        let (anchor, control) = (self.place.get(), cx.weak_entity());
        window.defer(cx, move |window, cx| {
            crate::native::show_choices(entries, anchor, window, cx, details, selected, move |row, _, cx| {
                let _ = control.update(cx, |c, cx| c.closed(row, cx));
            });
        });
    }
    fn closed(&mut self, row: Option<String>, cx: &mut Context<Self>) {
        self.menu_open = false;
        let row = row.and_then(|r| self.options.get(r.parse::<usize>().ok()?).cloned());
        if let Some((options, value)) = self.waiting.take() {
            (self.options, self.value) = (options, value);
        }
        if let Some(row) = row {
            let value = row_value(&row).clone();
            // A pull-down whose title is no row keeps it: its host says more.
            if !self.pull {
                self.value = value.clone();
            }
            cx.emit(value);
        }
        self.fit();
        cx.notify();
    }

    fn part_at(&self, p: Point<Pixels>) -> Option<usize> {
        let place = self.place.get();
        if !place.contains(&p) {
            return None;
        }
        if !matches!(self.kind, Kind::Segmented) {
            return Some(0);
        }
        let gap = kit::choice_gap(&self.tokens.borrow());
        let segments = self.segments();
        let share = (f32::from(place.size.width) - gap) / segments.len().max(1) as f32;
        let mut end = gap / 2.;
        let x = f32::from(p.x - place.left());
        let i = segments.iter().position(|s| {
            end += s.width.map_or(share, |w| w + gap);
            x < end
        });
        let i = i.unwrap_or(segments.len().saturating_sub(1));
        segments.get(i)?.on.then_some(i)
    }
    /// Where a position along the track is, and back.
    fn knob(&self) -> (f32, f32) {
        let place = self.place.get();
        let travel = f32::from(place.size.width) - kit::SLIDER_KNOB;
        (f32::from(place.left()) + kit::SLIDER_KNOB / 2., travel)
    }
    fn fraction(&self) -> f32 {
        let range = Range::of(&self.options);
        let (min, max) = (range.position(range.min), range.position(range.max));
        let at = self.pulled.as_ref().map_or_else(|| range.position(self.number()), |p| p.at);
        if max > min { ((at - min) / (max - min)) as f32 } else { 0. }
    }
    fn mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        // The keyboard stays where it is, and nothing under this is pressed.
        window.prevent_default();
        cx.stop_propagation();
        match self.kind {
            Kind::Popup | Kind::PopupTrigger => self.fire(0, window, cx),
            Kind::Slider => {
                let (left, travel) = self.knob();
                if travel <= 0. {
                    return;
                }
                let range = Range::of(&self.options);
                let (min, max) = (range.position(range.min), range.position(range.max));
                let start = range.position(self.number());
                let x = f32::from(event.position.x);
                let centre = left + travel * self.fraction();
                // Held by the knob it stays under the hand; the track brings
                // the knob to the pointer.
                let on_knob = (x - centre).abs() <= kit::SLIDER_KNOB / 2.;
                self.pulled = Some(Pull {
                    drag: SliderDrag {
                        start,
                        min,
                        max,
                        anchor: f64::from(if on_knob { x } else { centre }),
                        points_to_value: (max - min) / f64::from(travel),
                        cancelled: false,
                    },
                    at: start,
                    sent: start,
                });
                self.aimed = true;
                self.pull_to(Some(event.position), SliderStep::Moved, cx);
            }
            _ => self.hold = Some(self.part_at(event.position)),
        }
        self.follow();
        cx.notify();
    }
    fn pull_to(&mut self, p: Option<Point<Pixels>>, step: SliderStep, cx: &mut Context<Self>) {
        let range = Range::of(&self.options);
        let Some(pull) = &mut self.pulled else { return };
        if step == SliderStep::Cancelled {
            pull.at = pull.drag.cancel();
        } else if let Some(p) = p {
            let Some(at) = pull.drag.sample(f64::from(f32::from(p.x))) else { return };
            pull.at = at;
        }
        let start = pull.drag.start;
        let moved = step != SliderStep::Moved || pull.at != pull.sent;
        if self.live.get() && moved && (pull.sent != start || pull.at != start) {
            pull.sent = if step == SliderStep::Moved { pull.at } else { start };
            let value = json!(range.value(pull.at));
            cx.emit(match step {
                SliderStep::Moved => json!({"drag": value}),
                SliderStep::Ended => json!({"drag": value, "end": true}),
                SliderStep::Cancelled => json!({"drag": null, "end": true}),
            });
        }
        cx.notify();
    }
    /// A pull is on, or a press that has slid off: the pointer is this
    /// control's, wherever it is.
    fn pulling(&self) -> bool {
        self.pulled.is_some()
            || self.hold == Some(None)
            || self.picker.as_ref().is_some_and(|p| p.hand.is_some())
    }
    /// The pointer moved, anywhere in the window.
    fn mouse_moved(&mut self, event: &MouseMoveEvent, window: &mut Window, cx: &mut Context<Self>) {
        let held = event.pressed_button == Some(MouseButton::Left);
        if self.pulled.is_some() || self.hold.is_some() {
            // The button came up where no window saw it.
            if !held {
                self.released(None, window, cx);
            } else if self.pulled.is_some() {
                self.pull_to(Some(event.position), SliderStep::Moved, cx);
            } else {
                let on = self.part_at(event.position);
                if self.hold != Some(on) {
                    self.hold = Some(on);
                    cx.notify();
                }
            }
        } else if !self.place.get().contains(&event.position) {
            self.aimed = false;
        }
        self.follow();
    }
    fn released(&mut self, at: Option<Point<Pixels>>, window: &mut Window, cx: &mut Context<Self>) {
        if self.hold.take().is_some() {
            if let Some(part) = at.and_then(|at| self.part_at(at)) {
                self.fire(part, window, cx);
            }
        } else if self.pulled.is_some() {
            self.pull_to(at, SliderStep::Moved, cx);
            if !self.pulled.as_ref().unwrap().drag.cancelled {
                self.pull_to(None, SliderStep::Ended, cx);
            }
            let pull = self.pulled.take().unwrap();
            if !pull.drag.cancelled {
                let value = json!(Range::of(&self.options).value(pull.at));
                self.value = value.clone();
                if !self.live.get() {
                    cx.emit(value);
                }
            }
        }
        self.follow();
        cx.notify();
    }
    fn follow(&self) {
        self.follows.set(self.hold.is_some() || self.pulled.is_some() || self.aimed);
    }
    fn wheel(&mut self, event: &ScrollWheelEvent, window: &mut Window, cx: &mut Context<Self>) {
        // A notch, three lines, is one step, as an arrow key is.
        const NOTCH: f32 = 18.;
        if !self.enabled() || !(self.aimed || self.focus.is_focused(window)) {
            return;
        }
        cx.stop_propagation();
        self.wheel += f32::from(event.delta.pixel_delta(px(NOTCH / 3.)).y);
        let steps = (self.wheel / NOTCH).trunc();
        self.wheel -= steps * NOTCH;
        let range = Range::of(&self.options);
        let next = (0..steps.abs() as usize).fold(self.number(), |v, _| range.nudge(v, steps > 0.));
        self.set_number(next, cx);
    }

    fn typed(&mut self, field: Entity<TextField>, event: &TextEvent, cx: &mut Context<Self>) {
        let TextEvent::Changed(typed) = event else { return };
        let code = matches!(self.kind, Kind::Text) && self.symbol.as_deref() == Some("code");
        let text = if code {
            typed.chars().filter(char::is_ascii_digit).take(6).collect()
        } else {
            typed.clone()
        };
        if text != *typed {
            field.update(cx, |field, cx| field.replace_text(&text, cx));
        }
        self.value = json!(text);
        cx.emit(json!(text));
        cx.notify();
    }
    /// The keys that leave a field: its view acts on them.
    fn field_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(field) = self.field.clone() else { return };
        if event.keystroke.modifiers.modified() || field.read(cx).composing() {
            return;
        }
        let search = self.is_search();
        let name = match event.keystroke.key.as_str() {
            "enter" => "Enter",
            "escape" => "Escape",
            "down" if search => "ArrowDown",
            "tab" if !search => "Tab",
            _ => return,
        };
        window.prevent_default();
        cx.stop_propagation();
        if search {
            field.update(cx, |field, cx| field.blur(cx));
        } else if name == "Tab" {
            window.focus_next(cx);
        }
        cx.emit(json!({"key": name}));
    }
}

/// A check's side, and the heights of small and large buttons.
const MARK: f32 = 16.;
const SMALL: f32 = 22.;
const LARGE: f32 = 36.;
/// Its glyph has a little room of its own at each side.
const CHEVRON: f32 = 12.;

/// Drawing.
impl NativeControl {
    fn draw_push(&self, kit: &Kit, window: &mut Window) -> Stateful<Div> {
        let (t, style, size, kind) = (&kit.t, self.style(), self.button_size(), self.button());
        let ink = style.text().unwrap_or(match (kind, self.tint) {
            (Button::Quiet, Some(tint)) => tint,
            (Button::Quiet, _) if self.shape == Shape::Bar => t.colors.text,
            _ => Kit::button_ink(t, kind),
        });
        let mut content = vec![];
        if let Some(image) = &self.image {
            content.push(
                img(ImageSource::Render(image.clone()))
                    .flex_none()
                    .size(px(t.metrics.symbol_panel))
                    .into_any_element(),
            );
        } else if let Some(name) = &self.symbol {
            content.push(symbol(name, t.metrics.symbol_panel, Weight::Regular, ink, window));
        }
        if !self.title.is_empty() && self.shape != Shape::Circle {
            content.push(
                div()
                    .min_w(px(0.))
                    .whitespace_nowrap()
                    .text_fade(px(14.))
                    .child(self.title.clone())
                    .into_any_element(),
            );
        }
        if let Some(since) = self.busy {
            window.request_animation_frame();
            let spin = if t.accessibility.reduce_motion { 0. } else { since.elapsed().as_secs_f64() };
            let mut t = t.clone();
            t.colors.secondary = ink;
            content = vec![crate::spinner::spinner_sized(spin, &t, 14.).into_any_element()];
        }
        let lone = self.title.is_empty() || self.shape == Shape::Circle;
        let name = self.name.borrow().clone();
        kit.push_button(self.id.clone(), name.clone(), kind, size, content, &style)
            .w_full()
            .min_w(px(0.))
            .when(lone, |d| d.px(px(0.)))
            .when_some(
                self.help.borrow().clone().or((lone && !name.is_empty()).then_some(name)),
                |d, help| d.tooltip(kit.tooltip(help)),
            )
    }
    fn draw_popup(&self, kit: &Kit, window: &Window) -> Stateful<Div> {
        let (t, style) = (&kit.t, self.style());
        let c = &t.colors;
        let k = kit::key(&self.id);
        let radius = style.radius_or(t.metrics.inner_radius);
        let (lead, trail) = self.popup_pads(t);
        let ink = style.text().unwrap_or(if self.quiet { c.secondary } else { c.text });
        let (size, weight) = self.popup_type();
        let name = self.name.borrow().clone();
        let title = self.popup_title();
        // Over the look's own ground, whatever that is.
        let open = self.menu_open || self.hold.is_some();
        let d = div()
            .id(self.id.clone())
            .role(Role::ComboBox)
            .aria_label(if name.is_empty() { title.clone() } else { name })
            .aria_value(title.clone())
            .aria_expanded(self.menu_open)
            .w_full()
            .h(px(self.face_height()))
            .flex()
            .items_center()
            .gap(px(t.space.hair))
            .pl(px(lead))
            .pr(px(trail))
            .text_size(px(size))
            .font_weight(FontWeight(weight))
            .text_color(rgb(ink));
        // In a row the well is the row's.
        let d = d.rounded(px(radius)).when(!self.inline && !self.well, |d| d.bg(kit::plate(t, 0.)));
        let d = kit::apply_resolved_interactive(d, &style);
        let d = kit.wash(d, k, radius).when(open, |d| {
            d.child(
                div()
                    .absolute()
                    .inset_0()
                    .rounded(px(radius))
                    .bg(kit::ink(c.text, t.translucency.pressed)),
            )
        });
        d.child(
            div()
                .flex_1()
                .min_w(px(0.))
                .whitespace_nowrap()
                .text_fade(px(14.))
                .child(title),
        )
        .child(quiet_symbol(
            if self.pull { "popup.chevron" } else { "chevron.up.chevron.down" },
            CHEVRON,
            style.quiet_text().unwrap_or(if self.well { c.secondary } else { ink }),
            window,
        ))
    }
    fn draw_field(&self, field: &Entity<TextField>, kit: &Kit, window: &Window, cx: &mut Context<Self>) -> Stateful<Div> {
        let t = &kit.t;
        let c = &t.colors;
        let search = self.is_search();
        if let Some(text) = self.placeholder.take() {
            field.update(cx, |field, _| field.set_placeholder(&text));
        }
        let name = self.name.borrow().clone();
        field.read(cx).set_label(&name);
        let empty = field.read(cx).editing_text().is_empty();
        // The editor's panels draw the well of a plain search themselves.
        let own = !(self.bare || self.well || search && t.aqua() && !self.glass && self.shortcut.is_none());
        let radius = if self.glass { self.height / 2. } else { t.metrics.control_radius };
        let pad = if self.bare {
            0.
        } else if self.glass || self.shortcut.is_some() || !search {
            t.space.lg
        } else {
            t.space.md
        };
        let target = field.clone();
        let mut d = div()
            .id(self.id.clone())
            .size_full()
            .flex()
            .items_center()
            .gap(px(t.space.sm))
            .px(px(pad))
            .rounded(px(radius))
            .capture_key_down(cx.listener(Self::field_key));
        if own {
            d = d.well(t, radius);
            if self.has_focus {
                d = d.shadow(kit::editing_edge(t));
            }
        }
        d = kit::apply_resolved_box(d.cursor_text(), &self.style().clone());
        if self.enabled() {
            // Its margins are the field's too.
            d = d.on_mouse_down(MouseButton::Left, move |_, window, cx| {
                window.prevent_default();
                target.update(cx, |field, cx| field.begin_editing(cx));
            });
        }
        if search {
            d = d.child(quiet_symbol("magnifyingglass", t.metrics.symbol_inline, c.muted, window));
        }
        d = d.child(div().flex_1().min_w(px(0.)).child(field.clone()));
        if search && !empty && self.enabled() {
            let field = field.clone();
            let id: SharedString = format!("{}.clear", self.id).into();
            d = d.child(
                kit.track_hover(div().id(id.clone()), kit::key(&id))
                    .role(Role::Button)
                    .aria_label("Clear")
                    .flex_none()
                    .size(px(16.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_full()
                    .bg(kit::ink(c.text, t.translucency.hover * (1. + kit.hovered(kit::key(&id)))))
                    .cursor_default()
                    .on_mouse_down(MouseButton::Left, |_, window, cx| {
                        window.prevent_default();
                        cx.stop_propagation();
                    })
                    .on_click(cx.listener(move |c, _, _, cx| {
                        field.update(cx, |field, cx| field.replace_text("", cx));
                        c.value = json!("");
                        cx.emit(json!(""));
                        cx.notify();
                    }))
                    .child(symbol("xmark", 8., Weight::Semibold, c.secondary, window)),
            );
        } else if empty && let Some(keys) = &self.shortcut {
            d = d.child(
                div()
                    .flex_none()
                    .text_size(px(t.typography.minimum))
                    .text_color(rgb(c.faint))
                    .child(keys.clone()),
            );
        }
        d
    }
    /// The part of the control that is read out and has the keyboard.
    fn heard(&self, d: Stateful<Div>, cx: &mut Context<Self>) -> Stateful<Div> {
        if !self.enabled() {
            return d.aria_disabled(true);
        }
        let press = cx.weak_entity();
        // A click leaves the keyboard where it is, so Space still plays.
        d.capture_any_mouse_down(|_, window, _| window.prevent_default())
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|c, event: &KeyDownEvent, window, cx| {
                let key = event.keystroke.key.as_str();
                if event.keystroke.modifiers.modified() || !c.takes(key) {
                    return;
                }
                window.prevent_default();
                cx.stop_propagation();
                // A key held down presses once, and steps on and on.
                if !event.is_held || !matches!(key, "space" | "enter") {
                    c.pressed_key(key, window, cx);
                    cx.notify();
                }
            }))
            .on_a11y_action(Action::Click, move |_, window, cx| {
                let _ = press.update(cx, |c, cx| {
                    let part = c.chosen().unwrap_or(0);
                    c.fire(part, window, cx);
                });
            })
    }
    /// Where it is, and the pointer while it is pressed: also outside, so a
    /// press that slides off lets go, and takes hold again when it is back.
    fn followed(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let (place, follows, control) = (self.place.clone(), self.follows.clone(), cx.weak_entity());
        canvas(
            move |bounds, _, _| place.set(bounds),
            move |_, _, window, _| {
                window.on_mouse_event({
                    let (follows, control) = (follows.clone(), control.clone());
                    move |event: &MouseMoveEvent, phase, window, cx| {
                        if phase.capture() && follows.get() {
                            let _ = control.update(cx, |c, cx| c.mouse_moved(event, window, cx));
                        }
                    }
                });
                window.on_mouse_event({
                    let (follows, control) = (follows.clone(), control.clone());
                    move |event: &MouseUpEvent, phase, window, cx| {
                        if phase.capture() && follows.get() && event.button == MouseButton::Left {
                            let _ = control.update(cx, |c, cx| c.released(Some(event.position), window, cx));
                        }
                    }
                });
                window.on_mouse_event(move |event: &MouseDownEvent, phase, _, cx| {
                    if phase.capture() && follows.get() && event.button == MouseButton::Right {
                        let _ = control.update(cx, |c, cx| {
                            if c.pulled.as_ref().is_some_and(|p| !p.drag.cancelled) {
                                cx.stop_propagation();
                                c.pull_to(None, SliderStep::Cancelled, cx);
                            }
                        });
                    }
                });
            },
        )
        .absolute()
        .inset_0()
    }
}

impl Render for NativeControl {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.field.is_none() && self.watching.is_empty() {
            let focus = self.focus.clone();
            self.watching.push(cx.on_focus(&focus, window, |c, _, cx| {
                c.has_focus = true;
                cx.notify();
            }));
            self.watching.push(cx.on_blur(&focus, window, |c, _, cx| {
                c.has_focus = false;
                cx.notify();
            }));
        }
        self.motion.frame(window);
        let mut t = self.tokens.borrow().clone();
        if let Some(tint) = self.tint {
            t.colors.accent = tint;
        }
        let on = self.enabled();
        let pressed = match (&self.hold, &self.tapped) {
            (Some(part), _) => *part,
            (_, Some((part, _))) => Some(*part),
            _ => self.pulled.is_some().then_some(0),
        };
        let pressed = pressed.map(|part| match self.kind {
            Kind::Segmented => kit::key(&format!("{}.{part}", self.id)),
            _ => kit::key(&self.id),
        });
        let kit = Kit::new(&t, &self.motion, |c: &mut Self| &mut c.motion, window, cx).with_press(pressed);
        let (k, style, name) = (kit::key(&self.id), self.style(), self.name.borrow().clone());
        let state = match &self.value {
            Value::Bool(true) => Toggled::True,
            Value::String(s) if s == "mixed" => Toggled::Mixed,
            _ => Toggled::False,
        };
        let (face, corner) = match self.kind {
            Kind::Push => (self.draw_push(&kit, window), self.button_size().radius),
            Kind::Popup | Kind::PopupTrigger => {
                (self.draw_popup(&kit, window), t.metrics.inner_radius)
            }
            Kind::Checkbox | Kind::Radio => {
                let round = matches!(self.kind, Kind::Radio);
                // On, it is the accent with a white mark.
                let mut style = style.clone();
                style.accent = style.accent.or(Some(t.colors.accent));
                style.active_text_color = style.active_text_color.or(Some(0xffffff));
                let mark = kit.mark(self.id.clone(), state, round, style).relative().aria_label(name);
                (mark, if round { MARK / 2. } else { t.radius.xs })
            }
            Kind::Switch => {
                let on = state == Toggled::True;
                let face = kit.switch_with_resolved(self.id.clone(), on, &style, Some(t.colors.accent));
                (kit.track_hover(face.aria_label(name), k), kit::CONTROL_SWITCH.1 / 2.)
            }
            Kind::Segmented => {
                let height = self.face_height();
                let size = (height, height / 2.);
                let face = kit.choices(self.id.clone(), name, &self.segments(), self.chosen(), size, &style);
                (face.w_full(), size.1)
            }
            Kind::Slider => {
                let mut style = style.clone();
                style.accent = style.accent.or(self.track).or(Some(t.colors.accent));
                let range = Range::of(&self.options);
                let value = match &self.pulled {
                    Some(pull) => range.value(pull.at),
                    None => self.number(),
                };
                let face = kit
                    .slider_with_resolved(self.id.clone(), self.fraction(), &style, Some(style.text_color.unwrap_or(0xffffff)))
                    .w_full()
                    .h_full()
                    .aria_label(name)
                    .aria_numeric_value(value)
                    .aria_min_numeric_value(range.min)
                    .aria_max_numeric_value(range.max)
                    .aria_value(readable(value));
                let step = |up: bool, cx: &mut Context<Self>| {
                    let control = cx.weak_entity();
                    move |_: Option<&gpui::accesskit::ActionData>, _: &mut Window, cx: &mut App| {
                        let _ = control.update(cx, |c, cx| {
                            let next = Range::of(&c.options).nudge(c.number(), up);
                            c.set_number(next, cx);
                        });
                    }
                };
                let face = face.when(on, |d| {
                    d.on_a11y_action(Action::Increment, step(true, cx))
                        .on_a11y_action(Action::Decrement, step(false, cx))
                });
                (kit.track_hover(face, k), t.metrics.inner_radius)
            }
            Kind::Well => (self.draw_colour(&kit, window), t.metrics.inner_radius),
            Kind::Search | Kind::Text => {
                let field = self.field.clone().unwrap();
                (self.draw_field(&field, &kit, window, cx), 0.)
            }
        };
        let typed = self.field.is_some();
        let ringed = on && !typed && self.has_focus && window.last_input_was_keyboard();
        let face = if typed { face } else { self.heard(face, cx) };
        // A panel cuts off what reaches past a well or a control that gives way.
        let off = if self.well || self.fill { 0. } else { 3. };
        let face = face.when(ringed, |d| d.child(kit.focus_ring(corner, off)));

        let (filter, shown) = reveal_paint(self.build);
        let dim = if style.disabled { 0.45 } else { 1. };
        let wide = self.stretch || typed;
        let marks = matches!(self.kind, Kind::Checkbox | Kind::Radio);
        div()
            .id("native-control")
            .debug_selector(|| self.id.to_string())
            .relative()
            .flex()
            .items_center()
            .h(px(self.height))
            .map(|d| match (wide, self.fill) {
                (true, _) => d.w_full(),
                (_, true) => d.w_full().max_w(px(self.width)),
                _ => d.w(px(self.width)),
            })
            .when(marks, |d| {
                kit.track_hover(d.justify_center(), k)
            })
            .when(style.hidden, |d| d.invisible())
            .font_family(TEXT_FONT)
            .filter(filter)
            .opacity(self.alpha * shown * dim)
            .child(self.followed(cx))
            .child(face)
            .children(self.draw_picker(&kit, cx))
            .children(self.pulling().then(|| sheet(window)))
            .when(on && !typed, |d| {
                d.on_mouse_down(MouseButton::Left, cx.listener(Self::mouse_down))
            })
            .when(on && matches!(self.kind, Kind::Slider), |d| {
                d.on_scroll_wheel(cx.listener(Self::wheel))
            })
            .child(kit.settle())
    }
}

/// A clear sheet over the whole window: nothing under it lights up, says its
/// name or scrolls while a pull passes over it.
fn sheet(window: &Window) -> AnyElement {
    let room = window.viewport_size();
    deferred(
        anchored()
            .position(Point::default())
            .child(div().w(room.width).h(room.height).occlude()),
    )
    .priority(1000usize)
    .into_any_element()
}

/// What is drawn later lies over what is drawn before: nothing to hide.
pub fn occlude_native_overlay(_: Bounds<Pixels>, _: &Window) {}
pub fn keep_shown(_: &Window) {}
pub fn native_occlusion_backdrop() -> AnyElement {
    Empty.into_any_element()
}
