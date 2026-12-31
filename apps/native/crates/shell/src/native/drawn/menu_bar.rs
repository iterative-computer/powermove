//! The window's one menu button and its keys.
use super::{Host, MenuEntry, MenuState};
use crate::keyboard::Binding;

/// What the window's keyboard shortcuts remember between two keys.
#[derive(Default)]
pub(super) struct Keys {}

impl Host {
    pub fn add_bindings(&mut self, _bindings: impl IntoIterator<Item = Binding>) {}
    /// A new keymap: keys resolve against `table` (with the extensions' rows).
    pub fn set_keymap(&mut self, _table: Vec<Binding>) {}
    /// The next key pressed is sent as `shortcuts.recorded` with its chord
    /// instead of running anything.
    pub fn record_next_key(&mut self, _on: bool) {}
    /// Hands a key to whoever records the next one. False when nobody does.
    pub fn record_key(&mut self, _event: &gpui::KeyDownEvent) -> bool {
        false
    }
    pub fn set_contributed_bindings(&mut self, _owner: &str, _bindings: impl IntoIterator<Item = Binding>) {}
    pub fn resolve(&mut self, _token: u64, _handled: bool) {}
    pub fn replayed(&mut self, _token: u64) {}
    pub(crate) fn shell_owns_history(&self) -> bool {
        true
    }
    /// The shortcut that dispatched a command, while it awaits resolution.
    pub(crate) fn shortcut_chord(&self, _token: u64) -> Option<String> {
        None
    }
    /// Whether the key pressed as `token` offers one of these after what it
    /// offers now.
    pub fn offers_later(&self, _token: u64, _one: impl Fn(&str) -> bool) -> bool {
        false
    }
    /// Sends `name` once when the key that sent the pending `token` comes up.
    /// False: the token has no key event.
    pub fn on_release(&self, _token: u64, _name: &str, _args: Vec<serde_json::Value>) -> bool {
        false
    }
    pub fn context_menu(&self, items: &[MenuEntry], x: f32, y: f32) {
        self.context_menu_with_completion(items, x, y, None);
    }
    pub fn context_menu_with_completion(&self, _items: &[MenuEntry], _x: f32, _y: f32, completion: Option<String>) {
        if let Some(name) = completion {
            self.send_command(&name, vec![]);
        }
    }
    /// Opens the command palette with this window's dynamic rows.
    pub fn open_palette(&mut self, _state: &MenuState) {}
}
