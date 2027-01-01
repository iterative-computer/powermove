//! The pill as we draw it: a raised capsule with the kit's own buttons.
use super::*;
use crate::{
    kit::{self, Kit, Recipes},
    native_control::{ControlSpec, Kind, NativeControl},
    rolling::Rolling,
    symbol::Weight,
};
use gpui::{prelude::*, *};
use pm_design::{Elevation, TEXT_FONT, Tokens, motion::Preset, stack};
use serde_json::Value;
use std::{cell::RefCell, sync::Arc, time::Instant};

/// Room round a button's title.
const TITLE: f64 = 10.;
const BUTTON: f64 = PILL - 2. * INSET;

struct Press {
    control: Entity<NativeControl>,
    title: String,
    symbol: bool,
    width: f64,
    help: RefCell<Option<String>>,
    _pressed: Subscription,
}
/// Where everything in the capsule stands.
#[derive(Clone, Copy, Default)]
struct Layout {
    width: f64,
    height: f64,
    radius: f64,
    /// The lead's and the lines' left, the first line's top, and how wide the
    /// lines show.
    pad: f64,
    text: f64,
    top: f64,
    room: f64,
    /// The tail's right end.
    tail: f64,
}

pub struct GlassBar {
    id: SharedString,
    t: Tokens,
    system: Arc<WindowTextSystem>,
    items: Vec<Press>,
    label: String,
    detail: String,
    colour: Option<u32>,
    tail: (String, u32),
    lead: Lead,
    tone: Option<u32>,
    stacked: bool,
    /// The widest the text may stand before it fades.
    room: f64,
    /// Everything it has to say and the width there is for it, and how wide
    /// what stands before the buttons is kept for that.
    all: (Vec<(usize, String, String)>, f64),
    hold: f64,
    /// The words a button may come to say, and how wide it is with them.
    later: (usize, String, f64),
    there: f32,
    layout: Layout,
    said: [Rolling; 2],
    motion: crate::motion::Motion<u64>,
    began: Instant,
}
/// A button was pressed: its index.
impl EventEmitter<usize> for GlassBar {}

impl GlassBar {
    pub fn new(
        label: &str,
        items: &[Item<'_>],
        identifier: &str,
        t: &Tokens,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let items = items.iter().enumerate().map(|(i, item)| {
            let (icon, name, title) = match *item {
                Item::Symbol(icon, name) => (Some(icon), name, ""),
                Item::Text(title) => (None, title, title),
                Item::Titled(icon, title) => (Some(icon), title, title),
            };
            let spec = ControlSpec {
                kind: Kind::Push,
                label: title,
                identifier: &format!("{identifier}.{i}"),
                value: &Value::Null,
                options: vec![],
                disabled: false,
                default: false,
                destructive: false,
                inline: true,
                quiet: false,
                pull: false,
                tint: None,
                symbol: icon,
                glass: false,
                well: false,
            };
            let control = cx.new(|cx| {
                let control = NativeControl::new(spec, t, window, cx);
                control.describe(name);
                control
            });
            Press {
                _pressed: cx.subscribe(&control, move |_, _, _, cx| cx.emit(i)),
                control,
                title: title.into(),
                symbol: icon.is_some(),
                width: 0.,
                help: RefCell::default(),
            }
        });
        let mut bar = Self {
            id: identifier.to_owned().into(),
            items: items.collect(),
            t: t.clone(),
            system: window.text_system().clone(),
            label: label.into(),
            detail: String::new(),
            colour: None,
            tail: Default::default(),
            lead: Lead::None,
            tone: None,
            stacked: false,
            room: f64::MAX,
            all: Default::default(),
            hold: 0.,
            later: Default::default(),
            there: 1.,
            layout: Layout::default(),
            said: Default::default(),
            motion: Default::default(),
            began: Instant::now(),
        };
        for i in 0..bar.items.len() {
            bar.items[i].width = bar.width_of(i, &bar.items[i].title);
        }
        bar.fit();
        bar
    }
    /// The theme's own colours and measures, when they change.
    pub fn set_tokens(&mut self, t: &Tokens, cx: &mut Context<Self>) {
        self.t = t.clone();
        for item in &self.items {
            item.control.update(cx, |c, cx| c.set_tokens(t, cx));
        }
        self.fit();
        cx.notify();
    }
    /// The capsule is of one colour, whatever it lies over.
    pub fn set_ground(&mut self, _ground: u32) {}
    /// `there` (0 to 1) of it shows, as it comes and goes.
    pub fn set_there(&mut self, there: f32) {
        self.there = there;
    }
    /// The label's text; the capsule fits it.
    pub fn set_label(&mut self, label: &str) {
        self.set_lines(label, "", None);
    }
    /// A label and a quieter line under it (in `color`, 0xRRGGBB, or the
    /// secondary ink); the capsule fits them.
    pub fn set_lines(&mut self, label: &str, detail: &str, color: Option<u32>) {
        self.colour = color;
        if self.label != label || self.detail != detail {
            (self.label, self.detail) = (label.into(), detail.into());
            self.fit();
        }
    }
    /// A status capsule's lead, tone (0xRRGGBB) and whether its buttons
    /// stand under its lines in a card; the capsule fits them.
    pub fn set_status(&mut self, lead: Lead, tone: Option<u32>, stacked: bool) {
        self.tone = tone;
        if self.lead != lead || self.stacked != stacked {
            (self.lead, self.stacked) = (lead, stacked);
            self.fit();
        }
    }
    /// The widest the text may stand; longer text fades out at its end.
    pub fn set_text_room(&mut self, room: f64) {
        if (self.room - room).abs() > 0.5 {
            self.room = room;
            self.fit();
        }
    }
    /// What is said quietly after the label, in `ink` (0xRRGGBB).
    pub fn set_tail(&mut self, tail: &str, ink: u32) {
        let other = self.tail.0 != tail;
        self.tail = (tail.into(), ink);
        if other {
            self.fit();
        }
    }
    /// One width for `all` it gets to say, each by the faces that lead it, its
    /// label and its tail: no wider than `within`, and its text no longer than
    /// `most`.
    pub fn hold(&mut self, all: Vec<(usize, String, String)>, within: f64, most: f64) {
        if self.all.0 == all && (self.all.1 - within).abs() < 0.5 {
            return;
        }
        let wide = |(faces, text, tail): &(usize, String, String)| {
            let lead = if *faces > 0 { stack::width(*faces, FACE).ceil() + LEAD_GAP } else { 0. };
            lead + self.line(text) + if tail.is_empty() { 0. } else { self.line(tail) + TAIL_GAP }
        };
        let widest = all.iter().map(wide).fold(0., f64::max);
        let around = (PILL - FACE) / 2. + LEAD / 2. + self.buttons() + INSET;
        self.hold = widest.min(most).min(within - around).max(FADE * 3.);
        self.all = (all, within);
        self.fit();
    }
    /// The title of the button at `index`; the capsule fits it.
    pub fn set_title(&mut self, index: usize, title: &str) {
        if self.items.get(index).is_some_and(|item| item.title != title) {
            self.items[index].width = self.width_of(index, title);
            self.items[index].title = title.into();
            // There is less or more room for the rest.
            self.all = Default::default();
            self.fit();
        }
    }
    /// The button at `index` may come to say `title`: [`Self::spare`].
    pub fn expect(&mut self, index: usize, title: &str) {
        if (self.later.0, self.later.1.as_str()) != (index, title) {
            self.later = (index, title.into(), self.width_of(index, title));
        }
    }
    /// How much wider it gets once that button says so.
    pub fn spare(&self) -> f64 {
        let now = self.items.get(self.later.0).map_or(0., |item| item.width);
        (self.later.2 - now).max(0.)
    }
    /// What the button at `index` does, in words.
    pub fn set_help(&self, index: usize, help: &str) {
        if let Some(item) = self.items.get(index) {
            item.help.replace(Some(help.into()));
        }
    }
    /// The slot's size: the capsule and its margin all round.
    pub fn size(&self) -> (f32, f32) {
        ((self.layout.width + 2. * MARGIN) as f32, (self.layout.height + 2. * MARGIN) as f32)
    }
    pub fn keep(&self) {}
    /// The capsule's height.
    pub fn height(&self) -> f32 {
        self.layout.height as f32
    }

    /// How wide a button is with `title` on it.
    fn width_of(&self, index: usize, title: &str) -> f64 {
        let (Some(item), ty) = (self.items.get(index), &self.t.typography) else { return 0. };
        if title.is_empty() {
            return if self.items.len() == 1 { f64::from(self.t.metrics.hit) } else { SYMBOL_SEGMENT };
        }
        let lead = if item.symbol { self.t.metrics.symbol_panel + self.t.space.xs } else { 0. };
        let words = kit::text_width(&self.system, title, ty.label, ty.medium_weight, false);
        f64::from(words + lead) + 2. * TITLE
    }
    fn buttons(&self) -> f64 {
        let gaps = if self.stacked { CARD_GAP * self.items.len().saturating_sub(1) as f64 } else { 0. };
        self.items.iter().map(|item| item.width).sum::<f64>() + gaps
    }
    fn line(&self, text: &str) -> f64 {
        let ty = &self.t.typography;
        kit::text_width(&self.system, text, ty.body, ty.regular_weight, true).into()
    }
    /// The line heights of the label and of the detail.
    fn lines(&self) -> [f64; 2] {
        let high = |role| {
            let style = self.t.text(role);
            f64::from((style.size * style.leading).round())
        };
        [high(pm_design::Text::Body), high(pm_design::Text::Caption)]
    }
    /// How wide and high the detail stands, wrapped at `wrap` in a card.
    fn detail(&self, wrap: Option<f64>) -> (f64, f64) {
        if self.detail.is_empty() {
            return (0., 0.);
        }
        let (ty, high) = (&self.t.typography, self.lines()[1]);
        let Some(wrap) = wrap else {
            return (kit::text_width(&self.system, &self.detail, ty.minimum, ty.regular_weight, false).into(), high);
        };
        let run = kit::text_style(ty.regular_weight, false).to_run(self.detail.len());
        let text = self.system.shape_text(self.detail.clone(), px(ty.minimum), &[run], Some(px(wrap as f32)), Some(3));
        text.map_or((wrap, high), |text| {
            let size = text.size(px(high as f32));
            (f64::from(f32::from(size.width).ceil()), f64::from(f32::from(size.height)))
        })
    }
    fn fit(&mut self) {
        let buttons = self.buttons();
        let lead = match &self.lead {
            Lead::None => 0.,
            Lead::Faces(faces) => stack::width(faces.len(), FACE).ceil() + LEAD_GAP,
            Lead::Spinner | Lead::Symbol(_) => f64::from(self.t.metrics.symbol_panel) + LEAD_GAP,
        };
        let stacked = self.stacked && buttons > 0.;
        let (first, high) = (self.line(&self.label), self.lines()[0]);
        // A card's second line wraps under its first, as wide as the first or
        // its buttons.
        let wrap = stacked.then(|| first.max(buttons - lead).min(self.room.max(FADE * 3.)));
        let detail = self.detail(wrap);
        let after = if self.tail.0.is_empty() { 0. } else { self.line(&self.tail.0) + TAIL_GAP };
        let fitted = first.max(detail.0);
        let room = if self.hold > 0. {
            fitted.min((self.hold - lead - after).max(0.))
        } else {
            fitted.min(self.room.max(FADE * 3.))
        };
        // What the text and what is after it take, or the room kept for them.
        let held = (self.hold - lead).max(room + if self.hold > 0. { 0. } else { after });
        let block = high + detail.1;
        let pad = match &self.lead {
            _ if stacked => CARD_PAD,
            // As far from the end as from its top and foot.
            Lead::Faces(_) => (PILL - FACE) / 2.,
            _ => LEAD,
        };
        let text = pad + lead;
        let bare = fitted == 0. && lead == 0. && buttons > 0.;
        let (width, height, radius) = if stacked {
            let width = (text + room + pad).max(buttons + 2. * CARD_INSET);
            (width, CARD_PAD + block + CARD_GAP + BUTTON + CARD_INSET, BUTTON / 2. + CARD_INSET)
        } else {
            let height = PILL.max(block + 2. * BLOCK_INSET);
            let width = if bare {
                // A lone symbol stands in a circle.
                (buttons + 2. * INSET).max(height)
            } else if buttons > 0. {
                text + held + LEAD / 2. + buttons + INSET
            } else {
                text + room + LEAD
            };
            (width, height, height / 2.)
        };
        self.layout = Layout {
            width: width.ceil(),
            height,
            radius,
            pad,
            text,
            top: if stacked { CARD_PAD } else { (height - block) / 2. },
            room,
            tail: text + held,
        };
    }
}

impl Render for GlassBar {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (t, at) = (self.t.clone(), self.layout);
        let (c, still) = (&t.colors, t.accessibility.reduce_motion);
        self.motion.frame(window);
        let stacked = self.stacked && !self.items.is_empty();
        let lone = self.items.len() == 1 && at.width == at.height;
        let side = if lone { at.height - 2. * INSET } else { BUTTON };
        for item in &self.items {
            let title = item.title.clone();
            let (wide, help) = (if lone { side } else { item.width }, item.help.borrow_mut().take());
            item.control.update(cx, |control, cx| {
                if !title.is_empty() {
                    control.retitle(&title, cx);
                }
                control.in_bar(wide as f32, side as f32, stacked);
                if let Some(help) = help {
                    control.help(&help);
                }
            });
        }
        let ink = self.tone.unwrap_or(c.text);
        let [high, _] = self.lines();
        self.said[0].say(&self.label, !still);
        self.said[1].say(&self.tail.0, !still);
        let size = t.typography.body;
        let long = |words: f64| words > at.room + 0.5;
        // It gets longer or shorter as its words change; as high as before.
        let kit = Kit::new(&t, &self.motion, |bar: &mut Self| &mut bar.motion, window, cx);
        let width = kit.animate(0, at.width as f32, Some(Preset::Layout));
        let lead = match &self.lead {
            Lead::None => None,
            Lead::Spinner => {
                window.request_animation_frame();
                let turn = if still { 0. } else { self.began.elapsed().as_secs_f64() };
                Some((crate::spinner::spinner_sized(turn, &t, t.metrics.symbol_panel).into_any_element(), t.metrics.symbol_panel))
            }
            Lead::Symbol(name) => {
                Some((kit.symbol(name, t.metrics.symbol_panel, Weight::Regular, ink), t.metrics.symbol_panel))
            }
            Lead::Faces(faces) => {
                let wide = stack::width(faces.len(), FACE) as f32;
                // Drawn for the sharpest screen; they are small.
                let drawn = crate::avatar::faded(faces, 2 * FACE as u32, 1.);
                let drawn = drawn.map(|drawn| img(drawn).w(px(wide)).h(px(FACE as f32)));
                Some((div().children(drawn).into_any_element(), FACE as f32))
            }
        };
        let capsule = div()
            .id(self.id.clone())
            .role(Role::Group)
            .aria_label(self.label.clone())
            .absolute()
            .left(px(MARGIN as f32))
            .top(px(MARGIN as f32))
            .w(px(width))
            .h(px(at.height as f32))
            .rounded(px(at.radius as f32))
            .bg(rgb(c.floating))
            .elevated(&t, Elevation::Menu)
            .overflow_hidden()
            .font_features(kit::even_digits())
            .children(lead.map(|(lead, side)| {
                let top = at.top + (high - f64::from(side)) / 2.;
                div().absolute().left(px(at.pad as f32)).top(px(top.round() as f32)).child(lead)
            }))
            .child(
                div()
                    .absolute()
                    .left(px(at.text as f32))
                    .top(px(at.top as f32))
                    .w(px(at.room as f32))
                    .h(px(high as f32))
                    .line_height(px(high as f32))
                    .map(|d| match long(self.line(&self.label)) {
                        true => d
                            .whitespace_nowrap()
                            .text_fade(px(FADE as f32))
                            .text_size(px(size))
                            .text_color(rgb(ink))
                            .child(self.label.clone()),
                        false => d.child(self.said[0].element(size, ink)),
                    }),
            )
            .when(!self.tail.0.is_empty(), |d| {
                d.child(
                    div()
                        .absolute()
                        .right(px(width - at.tail as f32))
                        .top(px(at.top as f32))
                        .line_height(px(high as f32))
                        .child(self.said[1].element(size, self.tail.1)),
                )
            })
            .when(!self.detail.is_empty(), |d| {
                d.child(
                    div()
                        .absolute()
                        .left(px(at.text as f32))
                        .top(px((at.top + high) as f32))
                        .w(px(at.room as f32))
                        .text_role(&t, pm_design::Text::Caption)
                        .text_color(rgb(self.colour.unwrap_or(c.secondary)))
                        .map(|d| if stacked { d.line_clamp(3) } else { d.whitespace_nowrap().text_fade(px(FADE as f32)) })
                        .child(self.detail.clone()),
                )
            })
            .child(
                div()
                    .absolute()
                    .right(px(if stacked { CARD_INSET } else { INSET } as f32))
                    .bottom(px(if stacked { CARD_INSET } else { (at.height - side) / 2. } as f32))
                    .flex()
                    .when(stacked, |d| d.gap(px(CARD_GAP as f32)))
                    .children(self.items.iter().map(|item| item.control.clone())),
            );
        let (w, h) = self.size();
        div()
            .relative()
            .w(px(w))
            .h(px(h))
            .font_family(TEXT_FONT)
            .opacity(self.there)
            .child(capsule)
            .child(kit.settle())
    }
}
