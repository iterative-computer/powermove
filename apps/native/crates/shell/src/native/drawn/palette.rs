//! Searchable menus use the same rows and navigation as the menu button.
//! Picker owns ranking, aliases, recent commands and layer/effect searches.
use super::{
    Host, menu_bar,
    popup::{self, Popup},
};
use crate::{
    Command, MenuEntry, OsWindow, keymap,
    layout::Rect,
    menu,
    native::MenuState,
    symbol,
    transient::{Choice, ComposerPicker, Picker, remember_command},
};
use gpui::{prelude::*, *};
use pm_design::Tokens;
use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    rc::Rc,
};

thread_local! {
    static RECENTS: RefCell<Vec<String>> = const { RefCell::new(vec![]) };
}

pub(super) struct Search {
    pub palette: bool,
    model: Picker,
    placeholder: String,
    shortcuts: HashMap<String, String>,
    sender: async_channel::Sender<Command>,
    dismiss: Rc<RefCell<Option<String>>>,
}

impl Search {
    pub fn width(&self) -> f32 {
        if self.palette { 492. } else { 300. }
    }
    pub fn height(&self) -> f32 {
        28. * if self.palette { 12. } else { 10. }
    }

    pub fn header(&self, t: &Tokens, window: &Window) -> Div {
        let c = &t.colors;
        let query = &self.model.query;
        div()
            .w_full()
            .h(px(42.))
            .flex()
            .items_center()
            .px(px(10.))
            .gap(px(10.))
            .border_b_1()
            .border_color(rgb(c.hairline))
            .child(symbol::symbol(
                "magnifyingglass",
                14.,
                symbol::Weight::Medium,
                c.muted,
                window,
            ))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(px(t.typography.label))
                    .whitespace_nowrap()
                    .text_fade(px(14.))
                    .text_color(rgb(if query.is_empty() { c.muted } else { c.text }))
                    .child(if query.is_empty() {
                        self.placeholder.clone()
                    } else {
                        query.clone()
                    }),
            )
            .child(
                div()
                    .text_size(px(t.typography.minimum))
                    .text_color(rgb(c.muted))
                    .child("Esc"),
            )
    }

    pub fn items(&self) -> Vec<MenuEntry> {
        let mut items = Vec::new();
        let mut category = "";
        for i in self.model.filtered() {
            let choice = &self.model.choices[i];
            if category != choice.category {
                category = &choice.category;
                if !category.is_empty() {
                    items.push(MenuEntry::header(category));
                }
            }
            let mut item =
                MenuEntry::item(choice.display_label(&self.model.query), &choice.command)
                    .checked(choice.checked.unwrap_or(false));
            item.shortcut = self.shortcuts.get(&choice.command).cloned();
            items.push(item);
        }
        if items.is_empty() {
            items.push(MenuEntry::header("No matches"));
        }
        items
    }

    pub fn edit(&mut self, key: &str, text: Option<&str>) -> bool {
        let mut query = self.model.query.clone();
        match key {
            "backspace" => {
                query.pop();
            }
            "space" => query.push(' '),
            _ => {
                if let Some(text) = text.filter(|s| !s.chars().any(char::is_control)) {
                    query.push_str(text);
                } else {
                    return false;
                }
            }
        }
        self.model.search(query);
        true
    }

    pub fn choose(&self, key: &str, window: &mut Window, _: &mut App) -> bool {
        if self.palette {
            RECENTS.with_borrow_mut(|list| remember_command(list, key));
        }
        if self
            .model
            .choices
            .iter()
            .any(|c| c.command == key && c.stays)
        {
            menu_bar::send(&self.sender, key, window);
            return true;
        }
        false
    }
}

fn choices(state: &MenuState, contributed: &[Choice]) -> Vec<Choice> {
    fn add(rows: Vec<MenuEntry>, category: &str, out: &mut Vec<Choice>) {
        for item in rows.into_iter().filter(|i| i.enabled) {
            if !item.children.is_empty() {
                add(item.children, &item.label, out);
            } else if !item.command.is_empty() && item.command != "palette" {
                out.push(
                    Choice::new(item.label, item.command)
                        .checked(item.checked)
                        .within(category)
                        .with_after_effects_terms(),
                );
            }
        }
    }
    let mut choices = vec![];
    add(menu_bar::entries(state), "", &mut choices);
    for (category, item) in menu::extras() {
        if menu_bar::available(&item.command) && !state.disabled.contains(&item.command) {
            choices.push(
                Choice::new(item.label, menu::palette_command(&item.command, &item.args))
                    .within(category)
                    .with_after_effects_terms(),
            );
        }
    }
    choices.extend(contributed.iter().cloned());
    for (id, name) in state.palette_effects.iter() {
        choices.push(
            Choice::new(
                format!("Effect · {name}"),
                menu::palette_command("palette.addEffect", &[id.clone().into()]),
            )
            .within("Effect")
            .on_search(),
        );
    }
    for (id, name) in state.palette_layers.iter() {
        choices.push(
            Choice::new(
                name,
                menu::palette_command("palette.selectLayer", &[id.clone().into()]),
            )
            .within("Layer")
            .on_search(),
        );
    }
    let mut seen = HashSet::new();
    choices.retain(|c| seen.insert(c.command.clone()));
    choices
}

impl Host {
    pub fn open_palette(&mut self, state: &MenuState) {
        self.search(
            self.window,
            choices(state, &self.contributed_choices),
            None,
            None,
            None,
            "Find a command, layer or effect",
            true,
        );
    }

    pub fn popup(&mut self, field: bool) {
        if field {
            let choices = ["Position", "Scale", "Rotation", "Opacity"]
                .into_iter()
                .map(|label| Choice::new(label, format!("field:{label}")))
                .collect();
            self.search(
                self.window,
                choices,
                None,
                None,
                None,
                "Find a field",
                false,
            );
        } else {
            let state = self.menu_state.borrow().clone().unwrap_or_default();
            self.open_palette(&state);
        }
    }

    pub fn open_add_menu(&mut self, choices: Vec<Choice>, anchor: Option<Rect>) {
        self.search(self.window, choices, anchor, None, None, "Search", false);
    }

    pub fn open_menu(
        &mut self,
        owner: Option<OsWindow>,
        choices: Vec<Choice>,
        anchor: Option<Rect>,
        _other_triggers: Vec<Rect>,
        page: Option<usize>,
        dismiss: Option<String>,
        placeholder: &str,
        _composer: Option<(ComposerPicker, bool)>,
    ) {
        self.search(
            owner.unwrap_or(self.window),
            choices,
            anchor,
            page,
            dismiss,
            placeholder,
            false,
        );
    }

    pub fn open_typed_menu(
        &mut self,
        owner: Option<OsWindow>,
        choices: Vec<Choice>,
        anchor: Option<Rect>,
        dismiss: Option<String>,
        placeholder: &str,
    ) {
        self.search(
            owner.unwrap_or(self.window),
            choices,
            anchor,
            None,
            dismiss,
            placeholder,
            false,
        );
    }

    fn search(
        &self,
        owner: OsWindow,
        choices: Vec<Choice>,
        anchor: Option<Rect>,
        page: Option<usize>,
        dismiss: Option<String>,
        placeholder: &str,
        palette: bool,
    ) {
        let sender = self.sender.clone();
        let mut shortcuts = HashMap::new();
        if palette {
            for b in keymap::platform_bindings(keymap::current()) {
                shortcuts
                    .entry(menu::palette_command(&b.command, &b.args))
                    .or_insert(b.chord);
            }
        }
        let dismiss = Rc::new(RefCell::new(dismiss));
        let search = Search {
            palette,
            placeholder: placeholder.into(),
            shortcuts,
            sender: sender.clone(),
            dismiss: dismiss.clone(),
            model: Picker {
                choices,
                page,
                open: true,
                recents: if palette {
                    RECENTS.with_borrow(Clone::clone)
                } else {
                    vec![]
                },
                ..Default::default()
            },
        };
        let mut popup = Popup::new(vec![], anchor.unwrap_or_default(), move |key, window, _| {
            if let Some(key) = key.or_else(|| dismiss.borrow_mut().take()) {
                menu_bar::send(&sender, &key, window);
            }
        });
        popup.search = Some(search);
        popup.refresh_search();
        popup::post(owner.handle().window_id(), move |layer, window, cx| {
            if palette
                && layer
                    .popup
                    .as_ref()
                    .and_then(|p| p.search.as_ref())
                    .is_some_and(|s| s.palette)
            {
                layer.finish(None, window, cx);
            } else {
                layer.show(popup, window, cx);
            }
        });
    }

    pub fn update_menu(
        &mut self,
        choices: Vec<Choice>,
        _search: Option<bool>,
        dismiss: Option<String>,
    ) -> bool {
        let id = self.window.handle().window_id();
        if !popup::picker_open(id) {
            return false;
        }
        popup::post(id, move |layer, _, cx| {
            if let Some(popup) = layer.popup.as_mut()
                && let Some(search) = popup.search.as_mut().filter(|s| !s.palette)
            {
                if dismiss.is_some() {
                    *search.dismiss.borrow_mut() = dismiss;
                }
                search.model.replace_choices(choices);
                popup.refresh_search();
                cx.notify();
            }
        })
    }

    pub fn set_model_picker_profile(&mut self, _: &std::path::Path) {}

    pub fn dismiss_transients(&self) {
        popup::post(self.window.handle().window_id(), |layer, window, cx| {
            layer.finish(None, window, cx)
        });
    }
}

#[cfg(test)]
mod tests {
    use super::{MenuState, Picker, choices, menu};

    #[test]
    fn palette_skips_disabled_commands_and_finds_content_by_name() {
        let mut state = MenuState {
            palette_layers: vec![("layer-one".into(), "Sunrise".into())].into(),
            palette_effects: vec![("fx-one".into(), "Ripple Glass".into())].into(),
            ..Default::default()
        };
        state.disabled.insert("save".into());
        let mut model = Picker {
            choices: choices(&state, &[]),
            ..Default::default()
        };
        assert!(
            !model
                .choices
                .iter()
                .any(|c| c.command == "save" || c.command == "palette")
        );
        assert!(model.choices.iter().any(|c| c.command == "saveAs"));
        assert!(
            model
                .filtered()
                .iter()
                .all(|&i| !model.choices[i].search_only)
        );
        for (name, command, id) in [
            ("sunrise", "palette.selectLayer", "layer-one"),
            ("ripple glass", "palette.addEffect", "fx-one"),
        ] {
            model.search(name.into());
            let key = menu::palette_command(command, &[id.into()]);
            assert!(
                model
                    .filtered()
                    .iter()
                    .any(|&i| model.choices[i].command == key)
            );
        }
    }
}
