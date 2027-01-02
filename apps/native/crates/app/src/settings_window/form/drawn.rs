//! Draw the published Settings tree. Keep controls by node so typing,
//! recording and focus survive a new value or a conflict below the row.
use super::*;
use gpui::{prelude::*, *};
use pm_builtins::Publication;
use pm_design::Tokens;
use pm_shell::{
    native_control::{ControlSpec, NativeControl},
    text::{TextEvent, TextField, TextKind},
};
use std::collections::HashMap;

mod extensions;
mod interfaces;
mod previews;
mod rows;

#[derive(Default)]
pub(crate) struct Form {
    of: Page,
    pub(super) publication: Option<Publication>,
    changed: bool,
    controls: HashMap<Id, Entity<NativeControl>>,
    fields: HashMap<Id, Entity<TextField>>,
    scroll: ScrollHandle,
    focused: Option<Id>,
    reveal: Option<String>,
    recorder: Option<Id>,
    status: Option<(String, bool)>,
    appearance: Option<(pm_design::Scheme, pm_design::Accessibility)>,
    /// The node shown: another one starts at its top.
    shown: Option<Id>,
    /// The interfaces' pictures, by file and width.
    pictures: interfaces::Pictures,
    /// The running panels' pictures.
    panels: previews::Panels,
}

impl Form {
    pub(crate) fn new(of: Page) -> Self {
        Self {
            of,
            ..Self::default()
        }
    }

    pub(crate) fn reset(&mut self) {
        let reveal = self.reveal.take();
        *self = Self {
            of: self.of,
            reveal,
            ..Default::default()
        };
    }

    pub(crate) fn publish(
        &mut self,
        publication: Publication,
        _: &Tokens,
        cx: &mut Context<Controller>,
    ) {
        if self
            .publication
            .as_ref()
            .is_some_and(|p| p.generation != publication.generation)
        {
            self.reset();
        }
        self.controls
            .retain(|id, _| publication.surface.node(*id).is_some());
        self.fields
            .retain(|id, _| publication.surface.node(*id).is_some());
        self.changed = true;
        if self.status.take().is_some() {
            self.controls.remove(&0);
        }
        let shown = publication.surface.nodes().values().find(|node| self.of.shows(node));
        if let Some(id) = shown.map(|node| node.id)
            && self.shown.replace(id).is_some_and(|before| before != id)
            && self.of == Page::Export
        {
            self.scroll.set_offset(Point::default());
        }
        self.publication = Some(publication);
        // Export is part of the editor. Settings redraws its own window
        // once mounted (see Controller::refresh_settings_window).
        if self.of == Page::Export {
            cx.notify();
        }
    }

    pub(crate) fn take_publication(&mut self) -> Option<Publication> {
        let publication = self.publication.take();
        self.reset();
        publication
    }

    pub(crate) fn reveal(&mut self, section: &str) {
        self.reveal = Some(if section.starts_with("settings.") {
            section.to_owned()
        } else {
            format!("settings.section.{section}")
        });
    }

    pub(crate) fn show_memory_status(
        &mut self,
        message: &str,
        retry: bool,
        _: &Tokens,
        cx: &mut Context<Controller>,
    ) {
        self.reset();
        self.status = Some((message.into(), retry));
        cx.notify();
    }

    pub(crate) fn render(
        &mut self,
        t: &Tokens,
        window: &mut Window,
        cx: &mut Context<Controller>,
    ) -> AnyElement {
        let appearance = (t.scheme, t.accessibility);
        if self.appearance != Some(appearance) {
            for control in self.controls.values() {
                control.update(cx, |control, cx| control.set_tokens(t, cx));
            }
            self.appearance = Some(appearance);
        }
        let s = t.settings;
        let of = self.of;
        let mut page = div()
            .id(of.panel())
            .min_h_0()
            .flex()
            .flex_col()
            .gap(px(s.section_gap))
            .when(of == Page::Settings, |page| {
                page.flex_1()
                    .px(px(s.page_inset))
                    .pt(px(s.page_top))
                    .pb(px(s.page_bottom))
            })
            .track_scroll(&self.scroll)
            .overflow_y_scroll()
            .scroll_edge_fade_y(px(pm_design::DOCK_SCROLL_FADE));
        if let Some((message, retry)) = &self.status {
            page = page.child(message.clone());
            if *retry {
                let reload = self.controls.entry(0).or_insert_with(|| {
                    let control = cx.new(|cx| {
                        NativeControl::new(
                            reload_settings(),
                            t,
                            window,
                            cx,
                        )
                    });
                    cx.subscribe(&control, |owner, _, _, cx| {
                        owner.reload_builtin("settings", cx)
                    })
                    .detach();
                    control
                });
                page = page.child(reload.clone());
            }
        } else if let Some(p) = self.publication.clone()
            && let Some(detail) = p
                .surface
                .nodes()
                .values()
                .find(|n| of.shows(n))
        {
            let previous = self.recorder.take();
            let narrow = of == Page::Settings && pm_shell::settings_window::compact(window, &s);
            let mut draw = Draw {
                previous_focus: self.focused.take(),
                form: self,
                surface: &p.surface,
                generation: p.generation,
                t,
                window,
                cx,
                narrow,
            };
            for &id in &detail.children {
                page = page.child(draw.node(id));
            }
            self.changed = false;
            if previous != self.recorder
                && let Some(control) = self.recorder.and_then(|id| self.controls.get(&id))
            {
                control.read(cx).focus_on_paint();
            }
        }
        page.into_any_element()
    }
}

struct Draw<'a, 'cx> {
    form: &'a mut Form,
    surface: &'a pm_surface::Surface,
    generation: u64,
    t: &'a Tokens,
    window: &'a mut Window,
    cx: &'a mut Context<'cx, Controller>,
    narrow: bool,
    previous_focus: Option<Id>,
}

impl Draw<'_, '_> {
    fn node(&mut self, id: Id) -> AnyElement {
        let Some(node) = self.surface.node(id) else {
            return div().into_any_element();
        };
        let style = layout(node);
        if let Some(row) = self.row_kind(node, style) {
            return row;
        }
        let component = Component::of(node);
        let (kind, value, options) = control_value(self.surface, node, component);
        let t = self.t;
        let s = t.settings;
        let c = &t.colors;
        if let Some(kind) = kind {
            let (control, focus) = if matches!(kind, Kind::Search) {
                // An input echoed by the panel need not change its value prop.
                // Keep the observed filter when Tab moves to a command.
                let filter = node.input.as_ref().map(|input| input.displayed.as_str());
                self.field(node, filter.or_else(|| value.as_str()).unwrap_or_default())
            } else {
                self.control(node, kind, &value, options)
            };
            return self
                .stop(id, control, focus)
                // A page's filter takes what its line has left.
                .when(style == "filterField", |d| d.flex_1().min_w(px(s.filter_width)))
                .into_any_element();
        }
        let mut view = div()
            .id(("settings-node", id))
            .flex()
            .flex_col()
            .flex_none()
            .min_w_0()
            .when_some(self.tip(node), |d, tip| d.tooltip(pm_shell::kit::tooltip(t, tip)));
        // A new Wayland window lays out before the compositor configures
        // its frame. Rows can still reflow at that point. Measure a deep
        // link on activation, when the form has its actual width.
        if let Some(target) = self.form.reveal.as_deref()
            && semantic(node) == Some(target)
            && (target.starts_with("settings.section.") || self.window.is_window_active())
        {
            let scroll = self.form.scroll.clone();
            let anchor = ScrollAnchor::for_handle(scroll.clone());
            anchor.scroll_to(self.window, self.cx);
            // The anchor puts a row at the very top. Keep the row out of
            // the fade that marks more content above it.
            self.window.on_next_frame(move |window, _| {
                let mut offset = scroll.offset();
                offset.y = (offset.y + px(pm_design::DOCK_SCROLL_FADE)).min(px(0.));
                scroll.set_offset(offset);
                window.refresh();
            });
            view = view.anchor_scroll(Some(anchor));
            self.form.reveal = None;
        }

        // A text with no words takes no room, and no rule.
        let blank = |id: &Id| {
            self.surface.node(*id).is_some_and(|n| n.r#type == "text" && n.text.is_empty() && n.children.is_empty())
        };
        let children: Vec<Id> = node.children.iter().copied().filter(|id| !blank(id)).collect();

        if component == Some(Component::FormGroup) {
            view = view
                .rounded(px(s.group_radius))
                .bg(rgb(c.panel))
                .border_1()
                .border_color(rgb(c.hairline));
            for (i, &child) in children.iter().enumerate() {
                if i != 0 {
                    view = view.child(
                        div()
                            .mx(px(s.row_inset))
                            .h(px(t.metrics.border))
                            .bg(rgb(c.hairline)),
                    );
                }
                view = view.child(self.node(child));
            }
        } else if style == "row" {
            // The first two children are the copy and its controls. A
            // recording conflict and other status lines span both columns.
            let mut line = div()
                .flex()
                .min_w_0()
                .gap(px(t.space.md))
                .when(self.narrow, |d| d.flex_col())
                .when(!self.narrow, |d| d.items_center());
            for (i, &child) in children.iter().take(2).enumerate() {
                line = line.child(
                    div()
                        .min_w_0()
                        .when(i == 0 && !self.narrow, |d| d.flex_1())
                        .child(self.node(child)),
                );
            }
            view = view
                .min_h(px(s.row))
                .justify_center()
                .gap(px(t.space.xs))
                .px(px(s.row_inset))
                .py(px(s.row_padding))
                .child(line);
            for &child in children.iter().skip(2) {
                view = view.child(self.node(child));
            }
        } else if node.r#type == "text" || !node.text.is_empty() || style == "error" {
            let heading = node.props.get("role").and_then(Value::as_str) == Some("heading");
            view = view
                .when(heading, |d| d.font_weight(FontWeight(s.heading_weight)))
                .when(
                    matches!(style, "help" | "secondary" | "footer" | "error"),
                    |d| {
                        d.text_size(px(t.text_size.sm))
                            .text_color(rgb(if style == "error" { c.danger } else { c.muted }))
                    },
                )
                .child(text(self.surface, node));
        } else {
            view = match style {
                "section" => view
                    .gap(px(s.section_gap))
                    .w_full()
                    .max_w(px(s.column))
                    .self_center(),
                "group" => view.gap(px(t.space.sm)),
                // A group's name over its card, and what is done to all of it.
                "headingLine" => view
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(s.row_inset))
                    .px(px(s.row_inset)),
                "line" => view
                    .flex_row()
                    .items_center()
                    .gap(px(t.space.sm))
                    .flex_wrap(),
                _ => view.gap(px(t.space.xs)),
            };
            for &child in &children {
                view = view.child(self.node(child));
            }
        }
        view.into_any_element()
    }

    /// What the sheet says of a part under the pointer.
    fn tip(&self, node: &Node) -> Option<String> {
        let tip = node.props.get("title").and_then(Value::as_str)?;
        (self.form.of == Page::Export && !tip.is_empty()).then(|| tip.to_owned())
    }

    // Tab can land on a control beyond the viewport. Move only when focus
    // changes so scrolling away from a focused control is still possible.
    fn stop(&mut self, id: Id, control: Div, focus: FocusHandle) -> Stateful<Div> {
        let view = control.id(("settings-stop", id));
        if !focus.is_focused(self.window) {
            return view;
        }
        self.form.focused = Some(id);
        if self.previous_focus == Some(id) {
            return view;
        }
        let scroll = self.form.scroll.clone();
        let margin = px(pm_design::DOCK_SCROLL_FADE);
        view.on_prepaint(move |info, window, _| {
            let viewport = scroll.bounds();
            let above = viewport.top() + margin - info.bounds.top();
            let below = info.bounds.bottom() + margin - viewport.bottom();
            if above > px(0.) || below > px(0.) {
                let mut offset = scroll.offset();
                offset.y += if above > px(0.) { above } else { -below };
                scroll.set_offset(offset);
                window.on_next_frame(|window, _| window.refresh());
            }
        })
    }

    fn field(&mut self, node: &Node, value: &str) -> (Div, FocusHandle) {
        let (of, id, generation, t) = (self.form.of, node.id, self.generation, self.t);
        let field = self.form.fields.entry(id).or_insert_with(|| {
            let field = self.cx.new(|cx| {
                let mut field = TextField::new(
                    TextKind::Form,
                    label(node),
                    value,
                    t.clone(),
                    self.window,
                    cx,
                );
                field.set_placeholder(
                    metadata(node)["placeholder"]
                        .as_str()
                        .unwrap_or(label(node)),
                );
                field
            });
            self.cx
                .subscribe(&field, move |owner, _, event, cx| {
                    if let TextEvent::Changed(value) = event {
                        owner.form_control(of, generation, id, Kind::Search, json!(value), cx);
                    }
                })
                .detach();
            field
        });
        field.update(self.cx, |field, cx| {
            field.set_tokens(t.clone());
            field.set_disabled(disabled(node));
            if !field.is_editing() && field.value() != value {
                field.set_value(value, cx);
            }
        });
        (
            div().w_full().h(px(t.metrics.field)).child(field.clone()),
            field.focus_handle(self.cx),
        )
    }

    fn control(
        &mut self,
        node: &Node,
        kind: Kind,
        value: &Value,
        options: Vec<Value>,
    ) -> (Div, FocusHandle) {
        let (of, id, generation, t) = (self.form.of, node.id, self.generation, self.t);
        let style = layout(node);
        // What a row does, as its symbol alone: its tip and its name say it.
        let bare = matches!(style, "rowAction" | "detailChevron");
        let title = if bare {
            String::new()
        } else if matches!(kind, Kind::Push) {
            button_title(self.surface, node)
        } else {
            label(node).to_owned()
        };
        let tip = self.tip(node);
        if style == "shortcutRecorder" {
            self.form.recorder = Some(id);
        }
        let control = self.form.controls.entry(id).or_insert_with(|| {
            let role = metadata(node)["pmKit"]["buttonRole"].as_str();
            let control = self.cx.new(|cx| {
                let mut control = NativeControl::new(
                    ControlSpec {
                        kind,
                        label: &title,
                        identifier: semantic(node).unwrap_or(label(node)),
                        value,
                        options: options.clone(),
                        disabled: disabled(node),
                        default: role == Some("default"),
                        destructive: role == Some("destructive"),
                        inline: style == "nameButton",
                        quiet: style == "nameButton",
                        pull: false,
                        tint: bare.then_some(t.colors.secondary),
                        symbol: metadata(node)["symbol"].as_str(),
                        glass: false,
                        well: false,
                    },
                    t,
                    self.window,
                    cx,
                );
                // The command title yields room to its keys. Let the shared
                // button fade the title when the remaining space runs out.
                if style == "nameButton" {
                    control.set_tab_index(-1);
                    control.fill = true;
                } else if bare {
                    control.describe(label(node));
                } else if matches!(kind, Kind::Push) {
                    control.small();
                }
                if let Some(tip) = &tip {
                    control.help(tip);
                }
                control
            });
            self.cx
                .subscribe(&control, move |owner, _, value, cx| {
                    owner.form_control(of, generation, id, kind, value.clone(), cx);
                })
                .detach();
            control
        });
        if self.form.changed {
            control.update(self.cx, |control, cx| {
                if matches!(kind, Kind::Push) {
                    control.retitle(&title, cx);
                    control.describe(label(node));
                }
                control.update(value, &options, disabled(node), cx);
            });
        }
        let width = control.read(self.cx).width();
        let height = control.read(self.cx).height();
        let view = div()
            .h(px(height))
            .max_w_full()
            .when(style == "nameButton", |d| d.w_full())
            .when(style != "nameButton", |d| d.w(px(width)))
            .child(control.clone());
        (view, control.focus_handle(self.cx))
    }
}
