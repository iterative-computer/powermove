//! Settings › Interface: every interface as its window's picture over its
//! name, three to a row, the one in use ringed. What else can be done with
//! one is its menu: a right click, the menu key, or the ••• on its picture.
use super::*;
use crate::settings_window::form::{cards::{self, Card}, previews::svg};
use pm_shell::{kit, symbol::{Weight, picture, symbol}};
use std::{cell::Cell, rc::Rc, sync::Arc};

const COLUMNS: u16 = 3;
/// The ••• on a picture, and its distance from the picture's corner.
const MORE: f32 = 20.;
const MORE_INSET: f32 = 4.;

pub(super) type Pictures = HashMap<(String, u32), Option<Arc<RenderImage>>>;

/// The file's window from its top left, filling `w` × `h` pixels.
fn load(path: &str, w: u32, h: u32) -> Option<Arc<RenderImage>> {
    let full = image::open(path).ok()?.into_rgb8();
    let (fw, fh) = full.dimensions();
    let scale = (f64::from(w) / f64::from(fw)).max(f64::from(h) / f64::from(fh));
    let side = |v: u32, full: u32| ((f64::from(v) / scale).round() as u32).clamp(1, full);
    let part = image::imageops::crop_imm(&full, 0, 0, side(w, fw), side(h, fh)).to_image();
    let small = image::imageops::resize(&part, w, h, image::imageops::FilterType::Triangle);
    picture(w, h, image::DynamicImage::ImageRgb8(small).into_rgba8().into_raw())
}

impl Draw<'_, '_> {
    pub(super) fn interfaces(&mut self, node: &Node) -> AnyElement {
        let t = self.t;
        let s = t.settings;
        let cards: Vec<(Id, Card)> = node
            .children
            .iter()
            .filter_map(|id| Some((*id, Card::read(self.surface, self.surface.node(*id)?)?)))
            .collect();
        let mut grid = div()
            .id(("settings-interfaces", node.id))
            .grid()
            .grid_cols(COLUMNS)
            .gap(px(t.space.lg))
            .p(px(s.row_inset))
            .role(Role::RadioGroup)
            .aria_label(label(node).to_owned());
        for (id, card) in cards {
            grid = grid.child(self.interface(id, card));
        }
        grid.into_any_element()
    }

    fn interface(&mut self, id: Id, card: Card) -> AnyElement {
        let (of, generation, t) = (self.form.of, self.generation, self.t);
        let (s, c) = (t.settings, &t.colors);
        let keys = self
            .window
            .use_keyed_state(("settings-interface-keys", id), self.cx, |_, cx| cx.focus_handle().tab_stop(true))
            .read(self.cx)
            .clone();
        let ringed = keys.is_focused(self.window) && self.window.last_input_was_keyboard();
        // As wide as a card is in the window's own width: sharp, not read again
        // while the window is sized.
        let page = (s.window_width - s.sidebar - 2. * s.page_inset).min(s.column);
        let gaps = 2. * s.row_inset + f32::from(COLUMNS - 1) * t.space.lg;
        let width = ((page - gaps) / f32::from(COLUMNS) * self.window.scale_factor()).round().max(1.) as u32;
        let height = (width as f32 * s.picker_height / s.picker_width).round() as u32;
        let dark = t.scheme == pm_design::Scheme::Dark;
        let mut read = |key: String, draw: &dyn Fn() -> Option<Arc<RenderImage>>| {
            self.form.pictures.entry((key, width)).or_insert_with(draw).clone()
        };
        // Half drawn or gone, it is as if there were none: a small window.
        let image = card
            .picture
            .as_ref()
            .and_then(|path| read(path.clone(), &|| load(path, width, height)))
            .or_else(|| {
                read(format!("interface:{dark}"), &|| {
                    let drawn = pm_shell::settings_window::svg_pixels(&svg("interface", "", dark), width, height)?;
                    picture(width, height, drawn.into_raw())
                })
            });
        let ring = s.picker_ring_gap + s.picker_ring;
        let group = SharedString::from(format!("settings-interface-{id}"));
        let options = cards::options(&card.menu);
        let mut shown = div()
            .relative()
            .w_full()
            .rounded(px(s.picker_radius))
            .children(image.map(|image| img(image).size_full().rounded(px(s.picker_radius))))
            .child(div().absolute().inset_0().rounded(px(s.picker_radius)).border_1().border_color(rgb(c.hairline)))
            .when(card.on, |d| {
                d.child(
                    div()
                        .absolute()
                        .inset(px(-ring))
                        .rounded(px(t.radius.around(s.picker_radius, s.picker_ring_gap) + s.picker_ring))
                        .border(px(s.picker_ring))
                        .border_color(rgb(c.accent)),
                )
            })
            .when(ringed, |d| {
                d.child(
                    div()
                        .absolute()
                        .inset_0()
                        .rounded(px(s.picker_radius))
                        .border(px(1.5))
                        .border_color(kit::ink(c.focus, 0.7)),
                )
            });
        shown.style().aspect_ratio = Some(s.picker_width / s.picker_height);
        if !options.is_empty() {
            let plate = div()
                .flex()
                .items_center()
                .justify_center()
                .size(px(MORE))
                .rounded_full()
                .bg(kit::ink(0, 0.55))
                .child(symbol("ellipsis", t.text_size.xs, Weight::Semibold, 0xffffff, self.window));
            let more = self.more(id, format!("Options for {}", card.name), options.clone(), plate);
            shown = shown.child(
                div()
                    .absolute()
                    .top(px(MORE_INSET))
                    .right(px(MORE_INSET))
                    .when(!ringed, |d| d.invisible().group_hover_style(group.clone(), |d| d.visible()))
                    .child(more),
            );
        }
        let (weight, ink) = if card.on { (s.heading_weight, c.text) } else { (t.typography.regular_weight, c.secondary) };
        let tile = div()
            .group(group)
            .flex()
            .flex_col()
            .min_w_0()
            .gap(px(ring + t.space.xs))
            .child(shown)
            .child(
                div()
                    .w_full()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .text_center()
                    .text_size(px(t.text_size.xs))
                    .font_weight(FontWeight(weight))
                    .text_color(rgb(ink))
                    .child(card.name.clone()),
            );
        let choose = (!card.on && !card.disabled).then_some(card.choose);
        let press = move |owner: &mut Controller, cx: &mut Context<Controller>| {
            if let Some(choose) = choose {
                owner.form_control(of, generation, choose, Kind::Push, Value::Null, cx);
            }
        };
        let (pointed, keyed) = (options.clone(), options);
        let owner = self.cx.weak_entity();
        let owner_keyed = owner.clone();
        let place = Rc::new(Cell::new(Bounds::default()));
        let at = place.clone();
        self.stop(id, tile, keys.clone())
            .on_prepaint(move |info, _, _| at.set(info.bounds))
            .track_focus(&keys)
            .role(Role::RadioButton)
            .aria_label(card.name)
            .aria_toggled(if card.on { Toggled::True } else { Toggled::False })
            .when(!card.detail.is_empty(), |d| d.tooltip(kit::tooltip(t, card.detail)))
            .on_click(self.cx.listener(move |owner, event: &ClickEvent, _, cx| {
                if !matches!(event, ClickEvent::Keyboard(_)) {
                    press(owner, cx);
                }
            }))
            .on_mouse_down(MouseButton::Right, move |_, window, cx| {
                if !pointed.is_empty() {
                    cx.stop_propagation();
                    open(&owner, of, generation, id, &pointed, pm_shell::PopupAt::Pointer, window, cx);
                }
            })
            .on_key_down(self.cx.listener(move |owner, event: &KeyDownEvent, window, cx| {
                let key = &event.keystroke;
                let menu = key.key == "menu" || key.key == "f10" && key.modifiers.shift;
                if menu && !keyed.is_empty() {
                    cx.stop_propagation();
                    let place = pm_shell::PopupAt::Below(place.get());
                    open(&owner_keyed, of, generation, id, &keyed, place, window, cx);
                } else if !key.modifiers.modified() && matches!(key.key.as_str(), "space" | "enter") {
                    window.prevent_default();
                    cx.stop_propagation();
                    if !event.is_held {
                        press(owner, cx);
                    }
                }
            }))
            .into_any_element()
    }

    /// A tweak's ••• beside its name.
    pub(super) fn tweak_menu(&mut self, node: &Node) -> AnyElement {
        let t = self.t;
        let (_, _, options) = control_value(self.surface, node, Component::of(node));
        let keys = self
            .window
            .use_keyed_state(("settings-tweak-keys", node.id), self.cx, |_, cx| cx.focus_handle().tab_stop(true))
            .read(self.cx)
            .clone();
        let ringed = keys.is_focused(self.window) && self.window.last_input_was_keyboard();
        let face = div()
            .flex()
            .items_center()
            .justify_center()
            .size(px(MORE))
            .rounded(px(t.radius.sm))
            .when(ringed, |d| d.border(px(1.5)).border_color(kit::ink(t.colors.focus, 0.7)))
            .child(symbol("ellipsis", t.text_size.sm, Weight::Medium, t.colors.secondary, self.window));
        if disabled(node) {
            return face.opacity(0.5).into_any_element();
        }
        let hover = kit::ink(t.colors.text, t.translucency.pressed);
        let more = self.more(node.id, label(node).to_owned(), options, face.hover_style(move |d| d.bg(hover)));
        self.stop(node.id, div().flex_none().child(more.track_focus(&keys)), keys).into_any_element()
    }

    /// `face`, whose press or keys open `options` below it.
    fn more(&mut self, id: Id, name: String, options: Vec<Value>, face: Div) -> Stateful<Div> {
        let (of, generation, owner) = (self.form.of, self.generation, self.cx.weak_entity());
        let place = Rc::new(Cell::new(Bounds::default()));
        let at = place.clone();
        face.id(("settings-more", id))
            .role(Role::Button)
            .aria_label(name)
            .on_prepaint(move |info, _, _| at.set(info.bounds))
            .on_click(move |_, window, cx| {
                cx.stop_propagation();
                open(&owner, of, generation, id, &options, pm_shell::PopupAt::Below(place.get()), window, cx);
            })
    }
}

/// `options` as a menu: one with a `press` is that button's click, any other
/// a value of the control `id`.
#[allow(clippy::too_many_arguments)]
fn open(
    owner: &WeakEntity<Controller>,
    of: Page,
    generation: u64,
    id: Id,
    options: &[Value],
    place: pm_shell::PopupAt,
    window: &mut Window,
    cx: &mut App,
) {
    let (owner, options) = (owner.clone(), options.to_vec());
    pm_shell::popup(window, &options.clone(), place, cx, move |index, cx| {
        let Some(option) = index.and_then(|index| cards::chosen(&options, index)) else {
            return;
        };
        let _ = owner.update(cx, |owner, cx| match option["press"].as_u64() {
            Some(press) => owner.form_control(of, generation, press as Id, Kind::Push, Value::Null, cx),
            None => owner.form_control(of, generation, id, Kind::Popup, option["v"].clone(), cx),
        });
    });
}
