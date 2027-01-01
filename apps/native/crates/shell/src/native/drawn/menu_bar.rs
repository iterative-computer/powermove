//! The menu button and shortcut resolver share the editor's command queue.
use super::{Host, popup};
use crate::{
    Command, MenuEntry,
    keyboard::{Binding, Class, Effect, Key, Resolver},
    keymap,
    layout::Rect,
    menu,
    native::MenuState,
};
use gpui::{App, Bounds, KeyDownEvent, KeyUpEvent, Pixels, PlatformInput, Window};
use pm_telemetry::Via;
use serde_json::Value;
use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    rc::Rc,
};

fn role(name: &str) -> Option<&'static str> {
    match name {
        "orderFrontStandardAboutPanel:" => Some("about"),
        menu::QUIT_ACTION => Some("quit"),
        "toggleFullScreen:" => Some("fullscreen"),
        "performMiniaturize:" => Some("minimize"),
        "performZoom:" => Some("zoomWindow"),
        "toggleTabOverview:" => Some("showAllTabs"),
        _ => None,
    }
}

fn dynamic(name: &str, state: &MenuState) -> Vec<MenuEntry> {
    match name {
        "panels" => state
            .panels
            .iter()
            .map(|(id, title)| {
                let mut item = MenuEntry::item(title, format!("panel:toggle:{id}"))
                    .checked(state.open.contains(id));
                item.enabled = !item.checked || crate::layout::closable(id);
                item
            })
            .collect(),
        "openRecent" => state
            .recent
            .iter()
            .map(|(id, name)| MenuEntry::item(name, format!("openRecentProject:{id}")))
            .collect(),
        "workspaces" => {
            let mut rows = vec![];
            let mut delete = vec![];
            for (id, name, builtin) in &state.workspaces {
                if !builtin {
                    if delete.is_empty() && !rows.is_empty() {
                        rows.push(MenuEntry::separator());
                    }
                    delete.push(MenuEntry::item(name, format!("layout:delete:{id}")));
                }
                rows.push(
                    MenuEntry::item(name, format!("workspace:{id}"))
                        .checked(*id == state.workspace),
                );
            }
            if !rows.is_empty() {
                rows.push(MenuEntry::separator());
            }
            rows.extend([
                MenuEntry::item("Save Layout…", "layout:save"),
                MenuEntry::item("Edit Layout JSON…", "layout:edit"),
                MenuEntry::submenu("Delete Layout", delete),
                MenuEntry::item("Reset Layout", "layout:reset"),
            ]);
            rows
        }
        _ => vec![],
    }
}

pub(super) fn entries(state: &MenuState) -> Vec<MenuEntry> {
    fn rows(items: Vec<menu::Item>, state: &MenuState, keys: &[Binding]) -> Vec<MenuEntry> {
        let mut out = Vec::new();
        let mut separator = false;
        for item in items {
            if item.label.is_empty() {
                separator = !out.is_empty();
                continue;
            }
            let mut command = item.command.as_str();
            if let Some(r) = item.role {
                let Some(mapped) = role(r) else {
                    continue;
                };
                command = mapped;
            }
            let mut entry = if item.args.is_empty() && menu::SUBMENUS.contains(&command) {
                let children = match command {
                    "tools" => rows(menu::tools(), state, keys),
                    "timelineTools" => rows(menu::timeline_tools(), state, keys),
                    "view3d" => rows(menu::view3d(), state, keys),
                    "new3d" => rows(menu::new3d(), state, keys),
                    "newLayers" => rows(menu::new_layers(), state, keys),
                    "newFile" => rows(menu::new_file(), state, keys),
                    _ => dynamic(command, state),
                };
                MenuEntry::submenu(item.label, children)
            } else {
                let mut entry =
                    MenuEntry::item(item.label, menu::palette_command(command, &item.args));
                entry.enabled = !state.disabled.contains(command);
                if let Some(i) = ["contextUndo", "contextRedo"]
                    .iter()
                    .position(|c| *c == command)
                {
                    let description = if state.interface_history[i] {
                        Some("Interface changes".to_owned())
                    } else if state.workspace_history[i] {
                        Some("Move Panel".to_owned())
                    } else {
                        super::HISTORY.with_borrow(|history| history[i].clone())
                    };
                    if let Some(what) = description {
                        entry.label = format!("{} {what}", entry.label);
                    }
                    entry.enabled |= state.workspace_history[i];
                }
                entry.checked = state.checked.contains(command)
                    || match command {
                        "toggleSidebar" => state.sidebar,
                        "toggleInspector" => state.inspector,
                        _ => command.starts_with("tool") && command == state.tool,
                    };
                entry.shortcut = keys
                    .iter()
                    .find(|b| b.command == command && b.args == item.args)
                    .map(|b| b.chord.clone())
                    .or_else(|| {
                        (!item.chord.is_empty()).then(|| keymap::platform_chord(&item.chord))
                    });
                // Ctrl+Alt+F is Fit Layers in the default preset.
                if command == "fullscreen" {
                    entry.shortcut = Some("f11".into());
                }
                entry
            };
            if separator {
                out.push(MenuEntry::separator());
                separator = false;
            }
            entry.label = crate::strings::apply(&entry.label).into_owned();
            out.push(entry);
        }
        out
    }
    let keys = keymap::platform_bindings(keymap::current());
    menu::menus()
        .into_iter()
        .map(|(title, items)| {
            let mut children = rows(items, state, &keys);
            if title == "View" {
                // These are installed separately by the viewer on macOS.
                let viewer = menu::extras()
                    .into_iter()
                    .filter(|(_, item)| {
                        item.command.starts_with("viewer.")
                            || matches!(
                                item.command.as_str(),
                                "toggleSkimming" | "toggleAudioSkimming"
                            )
                    })
                    .map(|(_, item)| item)
                    .collect();
                let (channels, mut viewer): (Vec<_>, Vec<_>) = rows(viewer, state, &keys)
                    .into_iter()
                    .partition(|item| item.command.starts_with("viewer.show"));
                let media = [
                    ("Automatic", "viewer.media.automatic"),
                    ("Originals", "viewer.media.originals"),
                    ("Proxy Preferred", "viewer.media.preferred"),
                    ("Proxy Only", "viewer.media.proxy"),
                ]
                .into_iter()
                .map(|(label, name)| {
                    MenuEntry::item(label, name).checked(state.checked.contains(name))
                })
                .collect();
                viewer.insert(0, MenuEntry::submenu("Channels", channels));
                viewer.insert(0, MenuEntry::submenu("Media", media));
                let mut interpret = vec![MenuEntry::item("As the File Says", "viewer.interpret")];
                // The viewer's action takes the index in colour::CAMERA_LOGS.
                for (i, label) in [
                    "Apple Log",
                    "Apple Log 2 (Apple Wide Gamut)",
                    "S-Log3 (S-Gamut3.Cine)",
                    "S-Log3 (S-Gamut3)",
                    "V-Log (V-Gamut)",
                    "LogC3 EI 800 (AWG3)",
                    "LogC4 (AWG4)",
                ]
                .into_iter()
                .enumerate()
                {
                    interpret.push(MenuEntry::item(label, format!("viewer.interpret.{i}")));
                }
                viewer.push(MenuEntry::item(
                    "Interpret Footage…",
                    "viewer.interpretFootage",
                ));
                viewer.push(MenuEntry::submenu("Interpret Selection As", interpret));
                children.push(MenuEntry::separator());
                children.push(MenuEntry::submenu("Viewer", viewer));
            }
            MenuEntry::submenu(title, children)
        })
        .collect()
}

/// Sends what a person chose, and where, which is counted (`via`; `None`: not
/// a command of theirs).
pub(super) fn send(
    sender: &async_channel::Sender<Command>,
    key: &str,
    via: Option<Via>,
    window: &mut Window,
) {
    let (name, args) = menu::split_palette_command(key);
    if let Some(via) = via {
        crate::telemetry::command(name, via);
    }
    match name {
        "fullscreen" => window.toggle_fullscreen(),
        "minimize" => window.minimize_window(),
        "zoomWindow" => window.zoom_window(),
        _ => {
            let command = Command { name: name.into(), args, token: None };
            if name == "panelLibrary" {
                // Covers use the last painted frame. Paint once with the menu
                // or command palette closed before taking them.
                let sender = sender.clone();
                window.on_next_frame(move |window, _| {
                    window.on_next_frame(move |_, _| {
                        let _ = sender.try_send(command);
                    });
                });
            } else {
                let _ = sender.try_send(command);
            }
        }
    }
}

pub(super) fn open_at(
    host: &Rc<RefCell<Host>>,
    anchor: Option<Bounds<Pixels>>,
    window: &mut Window,
    cx: &mut App,
) {
    let host = host.borrow();
    let sender = host.sender.clone();
    let items = entries(&host.menu_state.borrow().clone().unwrap_or_default());
    let anchor = anchor.map_or(
        Rect {
            x: 6.,
            y: 36.,
            ..Default::default()
        },
        popup::rect,
    );
    let chrome = host.chrome.clone();
    let popup = popup::Popup::new(items, anchor, move |key, window, cx| {
        match key.as_deref() {
            Some("showAllTabs") => {
                if let Some(chrome) = chrome {
                    chrome.update(cx, |bar, cx| bar.all_tabs(window, cx));
                }
            }
            Some(key) => send(&sender, key, Some(Via::Menu), window),
            None => {}
        }
    });
    popup::show(window, cx, popup);
}

impl Host {
    pub fn context_menu(&self, items: &[MenuEntry], x: f32, y: f32) {
        self.context_menu_with_completion(items, x, y, None);
    }

    pub fn context_menu_with_completion(
        &self,
        items: &[MenuEntry],
        x: f32,
        y: f32,
        completion: Option<String>,
    ) {
        let sender = self.sender.clone();
        let on_close = completion.clone();
        let menu = popup::Popup::new(
            items.to_vec(),
            Rect {
                x,
                y,
                ..Default::default()
            },
            move |chosen, window, _| {
                if let Some(key) = chosen {
                    send(&sender, &key, Some(Via::ContextMenu), window);
                }
                if let Some(key) = on_close {
                    send(&sender, &key, None, window);
                }
            },
        );
        if !popup::post(
            self.window.handle().window_id(),
            move |layer, window, cx| layer.show(menu, window, cx),
        ) && let Some(name) = completion
        {
            self.send_command(&name, vec![]);
        }
    }
}

pub(super) struct Keys {
    resolver: Resolver,
    contributed: Vec<Binding>,
    pub(super) recording: bool,
    token: u64,
    events: HashMap<u64, KeyDownEvent>,
    released: HashSet<u64>,
    releases: RefCell<HashMap<String, Command>>,
    in_field: bool,
}

impl Default for Keys {
    fn default() -> Self {
        Self {
            resolver: Resolver::with(bindings(keymap::current())),
            contributed: vec![],
            recording: false,
            token: 0,
            events: HashMap::new(),
            released: HashSet::new(),
            releases: RefCell::default(),
            in_field: false,
        }
    }
}

fn bindings(mut table: Vec<Binding>) -> Vec<Binding> {
    table.retain(|b| menu::is_here(&b.command));
    // The menu bar answers these after the editor declines them.
    for (_, items) in menu::menus() {
        for item in items {
            if item.role.is_some()
                || item.chord.is_empty()
                || table
                    .iter()
                    .any(|b| b.command == item.command && b.args == item.args)
                || keymap::user_keys(&item.command).is_some()
            {
                continue;
            }
            table.push(Binding {
                id: format!("menu.{}", item.command),
                command: item.command,
                args: item.args,
                chord: item.chord,
                priority: i32::MAX,
                in_fields: true,
                repeat: false,
                loose: false,
            });
        }
    }
    // A text field owns editing keys. File and window shortcuts follow
    // their commands even after reassignment in Settings.
    for binding in &mut table {
        binding.in_fields = matches!(
            binding.command.as_str(),
            "save"
                | "saveAs"
                | "open"
                | "newProject"
                | "newWindow"
                | "closeTab"
                | "closeWindow"
                | "settings"
        );
    }
    keymap::platform_bindings(table)
}

fn chord(event: &KeyDownEvent) -> String {
    let stroke = &event.keystroke;
    let m = stroke.modifiers;
    let mut chord = String::new();
    if m.secondary() {
        chord.push_str("ctrl+");
    }
    if m.alt {
        chord.push_str("alt+");
    }
    // XKB reports a shifted symbol with its Shift bit cleared. The table
    // names the base key, except for the literal plus used by Zoom In.
    let key = stroke.key.as_str();
    let shifted = match key {
        "{" => "[",
        "}" => "]",
        "<" => ",",
        ">" => ".",
        "?" => "/",
        "|" => "\\",
        ":" => ";",
        "\"" => "'",
        "~" => "`",
        "_" => "-",
        other => other,
    };
    if m.shift || shifted != key || key == "+" {
        chord.push_str("shift+");
    }
    chord.push_str(&shifted.to_lowercase());
    chord
}

thread_local! {
    static REPLAY: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

pub(super) fn key_down(
    host: &Rc<RefCell<Host>>,
    event: &KeyDownEvent,
    window: &mut Window,
    cx: &mut App,
) -> bool {
    if REPLAY.get() {
        return false;
    }
    if popup::key_down(event, window, cx) {
        return true;
    }
    if window.has_active_prompt() || event.keystroke.modifiers.platform {
        return false;
    }
    if host.borrow_mut().record_key(event) {
        return true;
    }
    let chord = chord(event);
    match chord.as_str() {
        "f10" => {
            let anchor = host
                .borrow()
                .chrome
                .as_ref()
                .and_then(|bar| bar.read(cx).place("shell.toolbar.menu"));
            open_at(host, anchor, window, cx);
            return true;
        }
        "f11" => {
            if !event.is_held {
                window.toggle_fullscreen();
            }
            return true;
        }
        "ctrl+m" => {
            window.minimize_window();
            return true;
        }
        _ => {}
    }
    let mut h = host.borrow_mut();
    let keys = &mut h.keys;
    let field = window
        .context_stack()
        .iter()
        .any(|c| c.contains("TextField"));
    keys.in_field = field;
    if field
        && chord != "ctrl+q"
        && !(event.keystroke.modifiers.secondary()
            && keys
                .resolver
                .bindings
                .iter()
                .any(|b| b.in_fields && b.chord == chord))
    {
        return false;
    }
    keys.token += 1;
    let token = keys.token;
    let effects = keys.resolver.submit(Key {
        token,
        chord,
        field,
        repeat: event.is_held,
        up: false,
        compat: false,
    });
    if effects == [Effect::Replay(token)] {
        let next = keys.resolver.replayed(token);
        h.effects(next);
        return false;
    }
    keys.events.insert(token, event.clone());
    h.effects(effects);
    true
}

pub(super) fn key_up(
    host: &Rc<RefCell<Host>>,
    event: &KeyUpEvent,
    _: &mut Window,
    _: &mut App,
) -> bool {
    let mut h = host.borrow_mut();
    let key = &event.keystroke.key;
    if let Some(command) = h.keys.releases.borrow_mut().remove(key) {
        let _ = h.sender.try_send(command);
    }
    let keys = &mut h.keys;
    keys.released.extend(
        keys.events
            .iter()
            .filter_map(|(&token, e)| (&e.keystroke.key == key).then_some(token)),
    );
    false
}

pub(super) fn release_all(h: &mut Host) {
    for (_, command) in h.keys.releases.borrow_mut().drain() {
        let _ = h.sender.try_send(command);
    }
    h.keys.released.extend(h.keys.events.keys().copied());
}

impl Host {
    pub fn record_next_key(&mut self, on: bool) {
        self.keys.recording = on;
    }
    pub fn record_key(&mut self, event: &KeyDownEvent) -> bool {
        if !self.keys.recording {
            return false;
        }
        if event.is_held || event.keystroke.modifiers.platform {
            return true;
        }
        self.keys.recording = false;
        let chord = chord(event).replacen("ctrl+", "cmd+", 1);
        self.send_command("shortcuts.recorded", vec![Value::String(chord)]);
        true
    }
    pub fn add_bindings(&mut self, bindings: impl IntoIterator<Item = Binding>) {
        self.keys.contributed.extend(bindings);
        self.rebuild_bindings(keymap::current());
    }
    pub fn set_contributed_bindings(
        &mut self,
        owner: &str,
        bindings: impl IntoIterator<Item = Binding>,
    ) {
        self.keys.contributed.retain(|b| !b.id.starts_with(owner));
        self.add_bindings(
            bindings
                .into_iter()
                .filter(|b| keymap::platform_chord(&b.chord) != "ctrl+,"),
        );
    }
    pub fn set_keymap(&mut self, table: Vec<Binding>) {
        keymap::set_current(table.clone());
        self.rebuild_bindings(table);
    }
    fn rebuild_bindings(&mut self, mut table: Vec<Binding>) {
        table.extend(self.keys.contributed.iter().cloned());
        self.keys.resolver.bindings = bindings(table);
    }
    pub(crate) fn shell_owns_history(&self) -> bool {
        !self.keys.in_field
    }
    pub(crate) fn shortcut_chord(&self, token: u64) -> Option<String> {
        self.keys.events.get(&token).map(chord)
    }
    pub fn offers_later(&self, token: u64, one: impl Fn(&str) -> bool) -> bool {
        self.keys.resolver.later(token).any(one)
    }
    pub fn on_release(&self, token: u64, name: &str, args: Vec<Value>) -> bool {
        let Some(event) = self.keys.events.get(&token) else {
            return false;
        };
        if self.keys.released.contains(&token) {
            return false;
        }
        self.keys.releases.borrow_mut().insert(
            event.keystroke.key.clone(),
            Command {
                name: name.into(),
                args,
                token: None,
            },
        );
        true
    }
    pub fn resolve(&mut self, token: u64, handled: bool) {
        let next = self.keys.resolver.resolve(token, handled);
        self.effects(next);
    }
    pub fn replayed(&mut self, token: u64) {
        let next = self.keys.resolver.replayed(token);
        self.effects(next);
    }
    fn effects(&mut self, effects: Vec<Effect>) {
        for effect in effects {
            let token = match effect {
                Effect::Dispatch {
                    token,
                    command,
                    args,
                    class,
                } => {
                    crate::telemetry::command(&command, Via::Shortcut);
                    let _ = self.sender.try_send(Command {
                        name: command,
                        args,
                        token: Some(token),
                    });
                    if class == Class::MayDecline {
                        continue;
                    }
                    token
                }
                Effect::Replay(token) => {
                    let event = self.keys.events.remove(&token);
                    let sender = self.sender.clone();
                    if !popup::post(self.window.handle().window_id(), move |_, window, cx| {
                        window.defer(cx, move |window, cx| {
                            if let Some(event) = event {
                                REPLAY.set(true);
                                window.dispatch_event(PlatformInput::KeyDown(event), cx);
                                REPLAY.set(false);
                            }
                            let _ = sender.try_send(Command {
                                name: "shellReplayComplete".into(),
                                args: vec![],
                                token: Some(token),
                            });
                        });
                    }) {
                        self.replayed(token);
                    }
                    token
                }
                Effect::Consumed(token) => token,
            };
            self.keys.events.remove(&token);
            self.keys.released.remove(&token);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{Keystroke, Modifiers};

    #[test]
    fn the_about_panel_has_a_drawn_action() {
        assert_eq!(role("orderFrontStandardAboutPanel:"), Some("about"));
    }

    #[test]
    fn the_editor_menus_offer_local_comments_and_window_tools() {
        let menus = entries(&MenuState::default());
        let children = |name: &str| &menus.iter().find(|m| m.label == name).unwrap().children;
        let file = children("File");
        assert!(file.iter().any(|i| i.command == "newBranch"));
        let new = file.iter().find(|m| m.label == "New").unwrap();
        assert!(new.children.iter().any(|i| i.command == "newExtension"));
        let window = children("Window");
        for command in ["showAllTabs", "panelLibrary", "store", "migrationReport"] {
            assert!(window.iter().any(|i| i.command == command), "{command}");
        }
        let view = children("View");
        assert!(view.iter().any(|i| i.command == "look.reset"));
        for (name, command) in [("Viewer", "viewer.comments"), ("Tools", "toolComment")] {
            let child = view.iter().find(|m| m.label == name).unwrap();
            assert!(child.children.iter().any(|i| i.command == command));
        }
        assert!(view.iter().any(|i| i.command == "agent"));
    }

    #[test]
    fn fields_keep_their_editing_keys_and_follow_reassigned_save() {
        let mut map = keymap::Keymap::default();
        map.bind("save", &["cmd+shift+f8".into()], vec![]).unwrap();
        let bindings = bindings(keymap::effective(&map));
        let field = |chord: &str| bindings.iter().find(|b| b.chord == chord && b.in_fields);
        assert_eq!(field("ctrl+shift+f8").unwrap().command, "save");
        for chord in [
            "ctrl+z",
            "ctrl+shift+z",
            "ctrl+c",
            "ctrl+v",
            "ctrl+a",
            "tab",
            "space",
        ] {
            assert!(field(chord).is_none(), "{chord} belongs to the text field");
        }
    }

    #[test]
    fn a_linux_key_press_reaches_the_displayed_action() {
        for (key, modifiers, name) in [
            ("s", Modifiers::secondary_key(), "save"),
            ("s", Modifiers::control_shift(), "saveAs"),
            (
                "pageup",
                Modifiers::secondary_key(),
                "timeline.adjacentKeyframe:prev",
            ),
            ("{", Modifiers::secondary_key(), "sendToBack"),
            ("+", Modifiers::secondary_key(), "zoomIn"),
            ("k", Modifiers::secondary_key(), "palette"),
            ("w", Modifiers::secondary_key(), "closeTab"),
            ("q", Modifiers::secondary_key(), "quit"),
        ] {
            let event = KeyDownEvent {
                keystroke: Keystroke {
                    key: key.into(),
                    modifiers,
                    key_char: None,
                },
                is_held: false,
                prefer_character_input: false,
            };
            let mut keys = Keys::default();
            let key = Key {
                token: 1,
                chord: chord(&event),
                field: false,
                repeat: false,
                up: false,
                compat: false,
            };
            let actions = keys.resolver.submit(key.clone());
            assert!(
                matches!(actions.first(),Some(Effect::Dispatch{command,..}) if command==name),
                "{key:?} expected {name}, got {actions:?}"
            );
        }
    }
}
