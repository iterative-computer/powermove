//! Sidebar and keyboard navigation for the Settings window.
use super::{Event, Section, tile_image_size, tile_pixels};
use crate::{
    kit::Kit,
    motion::Motion,
    native::preferences,
    text::{TextEvent, TextField, TextKind},
};
use gpui::{prelude::*, *};
use pm_design::{Scheme, Tokens};
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::Rc,
    sync::Arc,
};

const LAST_SECTION: &str = "settings.section";

pub fn remembered_section() -> Option<String> {
    preferences::text(LAST_SECTION)
}

pub fn remember_section(id: &str) {
    if remembered_section().as_deref() != Some(id) {
        preferences::set(LAST_SECTION, id.into());
    }
}

/// The page's ground as a colour: what a window GPUI draws has behind a form.
pub fn page_colour(scheme: Scheme) -> u32 {
    Tokens::new(scheme, crate::tokens().accessibility).colors.window
}

/// Below the usual width, narrow the sidebar and stack the row controls.
pub fn compact(window: &Window, s: &pm_design::Settings) -> bool {
    f32::from(window.viewport_size().width) < s.window_width - s.page_inset
}

/// A section's lit tile (or a kind of extension's), `side` points wide, the room
/// for its shadow around it.
pub fn tile(id: &str, side: f32, t: &Tokens) -> Option<Img> {
    // These are bundled drawings. Keep the decoded tiles across windows
    // so even the first frame has its icons, without a PNG round trip.
    thread_local! {
        static TILES: RefCell<HashMap<(String, bool, u32), Arc<RenderImage>>> = RefCell::default();
    }
    let dark = t.scheme == Scheme::Dark;
    let image = TILES.with_borrow_mut(|cache| {
        let key = (id.to_owned(), dark, side.to_bits());
        if let Some(image) = cache.get(&key) {
            return Some(image.clone());
        }
        let rgba = tile_pixels(id, dark, side as f64, 2.)?;
        let image = crate::symbol::picture(rgba.width(), rgba.height(), rgba.into_raw())?;
        cache.insert(key, image.clone());
        Some(image)
    })?;
    Some(
        img(image)
            .flex_none()
            .size(px(tile_image_size(side as f64).0 as f32)),
    )
}

/// Who is signed in, over their email, or where to do it.
fn account_lines(section: &Section, t: &Tokens) -> Div {
    let name = section.account_name.clone();
    let email = section.account_email.clone().filter(|email| !email.is_empty() && Some(email) != name.as_ref());
    div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .child(div().truncate().font_weight(FontWeight(t.settings.account_weight)).child(name.clone().unwrap_or_else(|| "Sign In".into())))
        .when(name.is_some(), |d| {
            d.child(
                div()
                    .truncate()
                    .text_size(px(t.text_size.xs))
                    .text_color(rgb(t.colors.secondary))
                    .child(email.unwrap_or_else(|| "Account".into())),
            )
        })
}

pub struct SettingsChrome {
    sender: async_channel::Sender<Event>,
    sections: RefCell<Vec<Section>>,
    active: RefCell<String>,
    motion: Entity<Motion<u64>>,
    navigation: FocusHandle,
    search: RefCell<Option<Entity<TextField>>>,
    focus_search: Cell<bool>,
    query: RefCell<String>,
    pending: Rc<RefCell<Option<String>>>,
}

impl SettingsChrome {
    pub fn install(sender: async_channel::Sender<Event>, cx: &mut App) -> Self {
        Self {
            sender,
            sections: RefCell::default(),
            active: RefCell::default(),
            motion: cx.new(|_| Motion::default()),
            navigation: cx.focus_handle().tab_stop(true),
            search: RefCell::default(),
            focus_search: Cell::default(),
            query: RefCell::default(),
            pending: Rc::default(),
        }
    }

    pub fn show(&self, sections: &[Section], active: &str) {
        self.sections.replace(sections.to_vec());
        active.clone_into(&mut self.active.borrow_mut());
    }

    pub fn update_sidebar_appearance(&self) {
        // Wayland also sends this on decoration and window-control changes.
        // The drawn sidebar picks its appearance from the tokens on each draw.
    }

    pub fn focus_search(&self) {
        self.focus_search.set(true);
    }

    pub fn set_search(&self, text: &str) {
        // A publication can be a few letters behind the field.
        if self.pending.borrow().as_deref() == Some(text) {
            self.pending.take();
        }
        text.clone_into(&mut self.query.borrow_mut());
    }

    fn search(&self, t: &Tokens, window: &Window, cx: &mut App) -> Entity<TextField> {
        let query = self.query.borrow();
        let field = self
            .search
            .borrow_mut()
            .get_or_insert_with(|| {
                let field = cx.new(|cx| {
                    let mut field =
                        TextField::new(TextKind::Form, "Search", &query, t.clone(), window, cx);
                    field.set_placeholder("Search");
                    field.set_escape_cancels(true);
                    field
                });
                let sender = self.sender.clone();
                let pending = self.pending.clone();
                cx.subscribe(&field, move |_, event, _| match event {
                    TextEvent::Changed(value) => {
                        pending.replace(Some(value.clone()));
                        let _ = sender.try_send(Event::Search(value.clone()));
                    }
                    TextEvent::Cancelled => {
                        pending.take();
                        let _ = sender.try_send(Event::Escape);
                    }
                    _ => {}
                })
                .detach();
                field
            })
            .clone();
        field.update(cx, |field, cx| {
            field.set_tokens(t.clone());
            if self.pending.borrow().is_none()
                && !field.composing()
                && field.editing_text() != *query
            {
                field.replace_text(&query, cx);
            }
            if self.focus_search.take() {
                field.begin_editing_selecting_all(cx);
            }
        });
        field
    }

    pub fn render(
        self: &Rc<Self>,
        page: AnyElement,
        t: &Tokens,
        window: &mut Window,
        cx: &mut App,
    ) -> Stateful<Div> {
        let s = t.settings;
        let c = &t.colors;
        let width = if compact(window, &s) {
            s.filter_width - s.page_inset
        } else {
            s.sidebar
        };
        // The shared window frame can already hold focus. Give the sidebar
        // the keyboard on its first draw, then respect focus within the form.
        if self.search.borrow().is_none() || window.focused(cx).is_none() {
            window.focus(&self.navigation, cx);
        }
        let search = self.search(t, window, cx);
        let kit = self.motion.update(cx, |motion, cx| {
            motion.frame(window);
            Kit::new(t, motion, |m| m, window, cx)
        });
        let close_left = cx
            .button_layout()
            .is_some_and(|layout| layout.left.contains(&Some(WindowButton::Close)));
        let close = || {
            kit.icon_button("settings-close", "xmark", "Close", false)
                .size(px(t.metrics.field))
                .on_click(|_, window, cx| window.request_close(cx))
        };
        let sidebar = div()
            .flex()
            .flex_col()
            .flex_none()
            .h_full()
            .w(px(width))
            .px(px(s.sidebar_inset))
            .py(px(s.section_gap))
            .gap(px(t.metrics.list_gap))
            .bg(rgb(c.panel_secondary))
            .border_r_1()
            .border_color(rgb(c.hairline))
            .child(
                div()
                    .h(px(t.metrics.field))
                    .flex_none()
                    .mb(px(t.space.md))
                    .flex()
                    .gap(px(t.space.sm))
                    .when(close_left, |d| d.child(close()))
                    .child(div().flex_1().min_w_0().child(search.clone())),
            );
        let active = self.active.borrow();
        let mut title = String::new();
        let mut list = div()
            .id("sections")
            .flex()
            .flex_col()
            .min_h_0()
            .overflow_y_scroll()
            .gap(px(t.metrics.list_gap))
            .track_focus(&self.navigation);
        for section in self.sections.borrow().iter() {
            let selected = section.id == *active;
            if selected {
                title.clone_from(&section.title);
            }
            let inset = (s.sidebar_row - s.sidebar_tile) / 2.;
            let account = section.id == "account";
            let mut row = div()
                .id(SharedString::from(section.id.clone()))
                .role(Role::Button)
                .aria_label(section.title.clone())
                .aria_selected(selected)
                .flex()
                .flex_none()
                .items_center()
                .rounded(px(s.tile_radius + inset));
            row = match account {
                true => row
                    .h(px(s.account_row))
                    .gap(px(t.space.md))
                    .px(px((s.account_row - s.avatar) / 2.))
                    .child(match &section.avatar {
                        Some(theirs) => crate::avatar::element(theirs, s.avatar).into_any_element(),
                        None => kit.symbol("person.crop.circle.fill", s.avatar, crate::symbol::Weight::Regular, s.tile.account_glyph),
                    })
                    .child(account_lines(section, t)),
                false => row
                    .h(px(s.sidebar_row))
                    .gap(px(t.space.sm))
                    .px(px((s.sidebar_row - tile_image_size(s.sidebar_tile as f64).0 as f32) / 2.))
                    .children(tile(&section.id, s.sidebar_tile, t))
                    .child(section.title.clone()),
            };
            if section.dim {
                row = row.opacity(t.translucency.faint);
            } else {
                let sender = self.sender.clone();
                let navigation = self.navigation.clone();
                let id = section.id.clone();
                row = row
                    .when(!selected, |d| d.hover_style(|style| style.bg(rgb(c.hover))))
                    .on_click(move |_, window, cx| {
                        window.focus(&navigation, cx);
                        let _ = sender.try_send(Event::Select(id.clone()));
                    });
            }
            if selected {
                // AppKit's quaternaryLabelColor in light mode is 10% black
                // over the sidebar, even when focus moves into the form.
                row = row.bg(rgb(match t.scheme {
                    Scheme::Light => {
                        pm_design::mix(c.panel_secondary, c.black, t.translucency.pressed)
                    }
                    Scheme::Dark if self.navigation.is_focused(window) => c.fill_strong,
                    Scheme::Dark => c.fill,
                }));
            }
            list = list.child(row);
        }
        if !self.query.borrow().trim().is_empty() {
            title = "Search Results".into();
        }
        let chrome = self.clone();
        let keys = self.clone();
        div()
            .id("settings-window")
            .size_full()
            .flex()
            .bg(rgb(c.window))
            .font_family(pm_design::TEXT_FONT)
            .text_size(px(t.text_size.base))
            .text_color(rgb(c.text))
            .child(sidebar.child(list))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .flex_none()
                            .px(px(s.page_inset))
                            .pt(px(s.section_gap))
                            .pb(px(t.space.sm))
                            .text_size(px(t.text_size.xl))
                            .font_weight(FontWeight(s.header_weight))
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(title)
                            .when(!close_left, |d| d.child(close())),
                    )
                    .child(page),
            )
            .capture_key_down(move |e, window, cx| {
                let k = &e.keystroke;
                if k.modifiers != Modifiers::control() {
                    return;
                }
                match k.key.as_str() {
                    "f" => search.update(cx, |f, cx| f.begin_editing_selecting_all(cx)),
                    "[" => {
                        let _ = chrome.sender.try_send(Event::Back);
                    }
                    "]" => {
                        let _ = chrome.sender.try_send(Event::Forward);
                    }
                    "w" | "," => window.request_close(cx),
                    _ => return,
                }
                cx.stop_propagation();
                window.prevent_default();
            })
            .on_key_down(move |event, window, cx| keys.key(event, window, cx))
    }

    fn key(&self, event: &KeyDownEvent, window: &mut Window, cx: &mut App) {
        let k = &event.keystroke;
        let key = k.key.as_str();
        if key == "tab" && (k.modifiers == Modifiers::none() || k.modifiers == Modifiers::shift()) {
            if k.modifiers.shift {
                window.focus_prev(cx);
            } else {
                window.focus_next(cx);
            }
        } else if key == "escape" {
            self.pending.take();
            let _ = self.sender.try_send(Event::Escape);
        } else if self.navigation.is_focused(window) && !k.modifiers.modified() {
            let sections = self.sections.borrow();
            let visible: Vec<_> = sections.iter().filter(|s| !s.dim).collect();
            let index = visible.iter().position(|s| s.id == *self.active.borrow());
            let next = match key {
                "home" => visible.first(),
                "end" => visible.last(),
                "up" => index
                    .and_then(|i| i.checked_sub(1))
                    .and_then(|i| visible.get(i)),
                "down" => visible.get(index.map_or(0, |i| i + 1)),
                _ => {
                    let Some(text) = k
                        .key_char
                        .as_deref()
                        .filter(|s| !s.is_empty() && !s.chars().any(char::is_control))
                    else {
                        return;
                    };
                    if let Some(field) = self.search.borrow().as_ref() {
                        field.update(cx, |f, cx| {
                            f.replace_text(text, cx);
                            f.begin_editing(cx);
                        });
                        self.pending.replace(Some(text.into()));
                        let _ = self.sender.try_send(Event::Search(text.into()));
                    }
                    None
                }
            };
            if let Some(section) = next {
                let _ = self.sender.try_send(Event::Select(section.id.clone()));
            }
        } else {
            return;
        }
        cx.stop_propagation();
        window.prevent_default();
    }
}
