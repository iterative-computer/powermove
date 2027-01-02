//! The What's New sheet as Powermove draws it, standing over its window.
use super::*;
use crate::sheets::layer::{self, Card};
use gpui::{prelude::*, *};
use pm_design::{Colors, Elevation, Ink, Scheme, Text, Tokens};
use pm_shell::{
    kit::{Kit, Recipes, ink},
    motion::Motion,
    native_control::{ControlSpec, Kind, NativeControl},
    symbol::Weight,
};
use std::{cell::Cell, rc::Rc, sync::Arc};

/// How much of the sheet's own colour lies over the cover, from the top down.
const FADE: [(f32, f32); 5] = [(0., 0.), (0.36, 0.04), (0.58, 0.36), (0.8, 0.82), (1., 1.)];

/// Shows the sheet over `owner`, unless something stands there.
pub fn present(owner: &pm_shell::OsWindowRef, content: WhatsNewContent, tokens: &Tokens) {
    if layer::shown(owner) {
        return;
    }
    let (url, id) = (content.releases_url.clone(), Rc::new(Cell::new(0)));
    let own = id.clone();
    id.set(ask(owner, content, tokens, vec!["Release Notes ↗", "Continue"], true, move |chosen| match chosen {
        Some(0) => {
            crate::platform::open_url(&url);
        }
        Some(_) => layer::leave(own.get()),
        None => {}
    }));
}
/// Stands the sheet over `owner` with buttons of the caller's: the first at
/// the leading edge, the last the default one, and the second what Escape
/// means. `choose` hears which was pressed and takes the sheet away; None, if
/// it goes without an answer. With `notice` it asks nothing.
pub fn ask(
    owner: &pm_shell::OsWindowRef,
    content: WhatsNewContent,
    tokens: &Tokens,
    labels: Vec<&'static str>,
    notice: bool,
    choose: impl Fn(Option<usize>) + 'static,
) -> u64 {
    let (tokens, choose) = (tokens.clone(), Rc::new(choose));
    let gone = choose.clone();
    layer::stand(owner, notice, move || gone(None), move |window, cx| {
        WhatsNew::new(content, tokens, &labels, move |at| choose(Some(at)), window, cx)
    })
}

struct WhatsNew {
    content: WhatsNewContent,
    cover: Option<Arc<Image>>,
    tokens: Tokens,
    buttons: Vec<Entity<NativeControl>>,
    choose: Rc<dyn Fn(usize)>,
    focus: FocusHandle,
    motion: Motion<u64>,
}
impl WhatsNew {
    fn new(
        mut content: WhatsNewContent,
        tokens: Tokens,
        labels: &[&'static str],
        choose: impl Fn(usize) + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let buttons = labels.iter().enumerate().map(|(at, label)| {
            let default = at + 1 == labels.len();
            let button = cx.new(|cx| {
                let spec = ControlSpec {
                    kind: Kind::Push,
                    label,
                    identifier: label,
                    value: &serde_json::Value::Null,
                    options: Vec::new(),
                    disabled: false,
                    default,
                    destructive: false,
                    inline: false,
                    quiet: !default,
                    pull: false,
                    tint: None,
                    symbol: None,
                    glass: false,
                    well: false,
                };
                NativeControl::new(spec, &tokens, window, cx)
            });
            cx.subscribe(&button, move |this: &mut Self, _, _: &serde_json::Value, _| (this.choose)(at)).detach();
            button
        });
        let buttons = buttons.collect();
        let cover = content.cover_image.take().and_then(|bytes| {
            let format = match image::guess_format(&bytes).ok()? {
                image::ImageFormat::Jpeg => ImageFormat::Jpeg,
                image::ImageFormat::Png => ImageFormat::Png,
                _ => return None,
            };
            Some(Arc::new(Image::from_bytes(format, bytes)))
        });
        Self {
            content,
            cover,
            tokens,
            buttons,
            choose: Rc::new(choose),
            focus: cx.focus_handle(),
            motion: Motion::default(),
        }
    }
    /// The version, `over` the cover or beside the title.
    fn badge(&self, over: bool) -> Div {
        let (t, edge) = (&self.tokens, Ink::new().edge);
        let (fill, line, text) = if over {
            let dark = Colors::of(Scheme::Dark);
            (ink(dark.window, 0.62), ink(dark.text, 0.16), ink(dark.text, 0.9))
        } else {
            (rgb(t.colors.panel), ink(t.colors.text, edge), rgb(t.colors.muted))
        };
        div()
            .flex_none()
            .px(px(t.space.md))
            .py(px(3.))
            .rounded(px(t.radius.sm))
            .bg(fill)
            .border(px(0.5))
            .border_color(line)
            .text_role(t, Text::Caption)
            .text_color(text)
            .child(self.content.version_badge.clone())
    }
    fn header(&self, scale: f32) -> AnyElement {
        let (t, c) = (&self.tokens, &self.tokens.colors);
        let (title, summary) = (self.content.title.clone(), self.content.summary.clone());
        let sides = (SIDE_INSET + TITLE_INSET) as f32;
        let Some(cover) = &self.cover else {
            return div()
                .flex()
                .items_center()
                .gap(px(10.))
                .pt(px(22.))
                .px(px(sides))
                .child(pm_shell::brand::app_icon(APP_TILE as f32, t.scheme == Scheme::Dark, scale))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(div().text_role(t, Text::Heading).text_color(rgb(c.text)).child(title))
                        .child(div().text_role(t, Text::Caption).text_color(rgb(c.muted)).child(summary)),
                )
                .child(self.badge(false))
                .into_any_element();
        };
        let (width, height) = (SHEET_WIDTH as f32, HERO_HEIGHT as f32);
        div()
            .relative()
            .child(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .w(px(width))
                    .h(px(height))
                    .child(
                        img(ImageSource::Image(cover.clone()))
                            .size_full()
                            .rounded_t(px(t.radius.xl))
                            .object_fit(ObjectFit::Cover),
                    )
                    .children(FADE.windows(2).map(|step| {
                        let [(from, above), (to, below)] = [step[0], step[1]];
                        div()
                            .absolute()
                            .left_0()
                            .w_full()
                            .top(px(from * height))
                            .h(px((to - from) * height))
                            .bg(linear_gradient(
                                180.,
                                linear_color_stop(ink(c.window, above), 0.),
                                linear_color_stop(ink(c.window, below), 1.),
                            ))
                    }))
                    .child(div().absolute().top(px(14.)).right(px(14.)).child(self.badge(true))),
            )
            .child(
                div()
                    .relative()
                    .pt(px((HERO_HEIGHT - HERO_OVERLAP) as f32))
                    .px(px(sides))
                    .child(div().text_role(t, Text::Caption).text_color(rgb(c.muted)).child("What’s New"))
                    .child(
                        div().mt(px(t.space.xs)).text_role(t, Text::Headline).text_color(rgb(c.text)).child(title),
                    )
                    .child(
                        div().mt(px(t.space.sm)).text_role(t, Text::Body).text_color(rgb(c.secondary)).child(summary),
                    ),
            )
            .into_any_element()
    }
}
impl Focusable for WhatsNew {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}
impl Card for WhatsNew {
    fn tokens(&self) -> &Tokens {
        &self.tokens
    }
    fn key(&mut self, key: &Keystroke, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let (count, plain) = (self.buttons.len(), !key.modifiers.modified());
        let focused = self.buttons.iter().position(|button| button.focus_handle(cx).is_focused(window));
        match key.key.as_str() {
            "tab" if plain || key.modifiers == Modifiers::shift() => {
                let next = match (focused, key.modifiers.shift) {
                    (None, false) => 0,
                    (None, true) => count - 1,
                    (Some(at), false) => (at + 1) % count,
                    (Some(at), true) => (at + count - 1) % count,
                };
                self.buttons[next].focus_handle(cx).focus(window, cx);
            }
            "enter" if plain => (self.choose)(focused.unwrap_or(count - 1)),
            "escape" if plain => (self.choose)(1),
            _ => return false,
        }
        true
    }
}
impl Render for WhatsNew {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = self.tokens.clone();
        let (t, c, inks) = (&tokens, &tokens.colors, Ink::new());
        let scale = window.scale_factor();
        let room = window.viewport_size().height - px(2. * t.space.lg);
        let kit = Kit::new(t, &self.motion, |v| &mut v.motion, window, cx);
        let rows = self.content.highlights.iter().enumerate().map(|(at, item)| {
            div()
                .relative()
                .flex()
                .items_center()
                .gap(px(ICON_GAP as f32))
                .px(px(ROW_PAD_X as f32))
                .py(px(ROW_PAD_Y as f32))
                .when(at > 0, |d| {
                    d.child(
                        div()
                            .absolute()
                            .top_0()
                            .left(px((ROW_PAD_X + ICON_BOX + ICON_GAP) as f32))
                            .right(px(ROW_PAD_X as f32))
                            .h(px(0.5))
                            .bg(ink(c.text, inks.edge)),
                    )
                })
                .child(
                    div()
                        .flex_none()
                        .size(px(ICON_BOX as f32))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(t.radius.sm))
                        .bg(ink(c.text, inks.well))
                        .border(px(0.5))
                        .border_color(ink(c.text, inks.edge))
                        .child(kit.symbol(&item.symbol, 14., Weight::Regular, c.secondary)),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(div().text_role(t, Text::Label).text_color(rgb(c.text)).child(item.title.clone()))
                        .when(!item.subtitle.is_empty(), |d| {
                            d.child(
                                div()
                                    .mt(px(2.))
                                    .text_role(t, Text::Caption)
                                    .text_color(rgb(c.muted))
                                    .child(item.subtitle.clone()),
                            )
                        }),
                )
        });
        div()
            .id("whats-new")
            .track_focus(&self.focus)
            .role(Role::Dialog)
            .aria_label(self.content.title.clone())
            .occlude()
            .w(px(SHEET_WIDTH as f32))
            .max_h(room)
            .flex()
            .flex_col()
            .corner(t, t.radius.xl)
            .bg(rgb(c.window))
            .elevated(t, Elevation::Sheet)
            .child(
                div()
                    .id("whats-new-page")
                    .flex()
                    .flex_col()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(self.header(scale))
                    .child(
                        div()
                            .flex_none()
                            .mt(px(14.))
                            .mx(px(SIDE_INSET as f32))
                            .rounded(px(CARD_RADIUS as f32))
                            .bg(rgb(c.panel))
                            .border(px(0.5))
                            .border_color(ink(c.text, 0.09))
                            .children(rows),
                    ),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(t.space.md))
                    .pt(px(16.))
                    .px(px(SIDE_INSET as f32))
                    .pb(px(SIDE_INSET as f32))
                    .child(self.buttons[0].clone())
                    .child(div().flex_1())
                    .children(self.buttons[1..].to_vec()),
            )
    }
}
