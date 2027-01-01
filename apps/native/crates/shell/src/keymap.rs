//! The keys a person works with: the shipped table, Powermove's own preset
//! over it, and the person's changes over that.
//!
//! A person's keymap is plain data an extension or the agent can write:
//! `{"bindings": [{"command": "rippleTrimIn", "args": [], "keys": ["q"]}]}`.
//! One stored or shared with another `preset` keeps every key: that preset's
//! keys become the person's own changes (`Keymap::own`), so Reset All goes to
//! Powermove's. An entry gives a command (with its
//! arguments) exactly the keys listed, none when the list is empty, and takes
//! each of those keys from whatever had it, as the other editors' shortcut
//! editors do.
use crate::keyboard::{Binding, shipped};
use pm_design::presets;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::cell::RefCell;
use std::sync::LazyLock;

/// One command's keys.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Assign {
    pub command: String,
    #[serde(default)]
    pub args: Vec<Value>,
    pub keys: Vec<String>,
}
/// A preset's id and the person's changes over it. Read from JSON, it is
/// always Powermove's own preset (`own`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(from = "Written")]
pub struct Keymap {
    pub preset: String,
    pub bindings: Vec<Assign>,
}
#[derive(Deserialize)]
struct Written {
    #[serde(default = "default_preset")]
    preset: String,
    #[serde(default)]
    bindings: Vec<Assign>,
}
impl From<Written> for Keymap {
    fn from(Written { preset, bindings }: Written) -> Self {
        Self { preset, bindings }.own()
    }
}
const DEFAULT: &str = presets::EDITORS[0];
fn default_preset() -> String {
    DEFAULT.into()
}
impl Default for Keymap {
    fn default() -> Self {
        Self {
            preset: default_preset(),
            bindings: vec![],
        }
    }
}
/// Every preset, the default first: id and name.
pub static PRESETS: LazyLock<Vec<(&str, &str)>> = LazyLock::new(|| {
    let name = |id| presets::section(id, "name").expect("shipped preset");
    presets::EDITORS.iter().map(|&id| (id, name(id))).collect()
});
/// A preset's entries over the shipped table.
pub fn preset(id: &str) -> Option<Vec<Assign>> {
    presets::section(if id == "powermove" { DEFAULT } else { id }, "bindings")
}
/// Every preset a keymap can name: [`PRESETS`] after `powermove`.
pub fn list_presets() -> Vec<(&'static str, &'static str)> {
    [("powermove", "Powermove")].into_iter().chain(PRESETS.iter().copied()).collect()
}
fn is_known_preset(id: &str) -> bool {
    id == "powermove" || presets::EDITORS.contains(&id)
}
/// A keymap as stored or imported: a known preset, commands named, every key
/// a valid chord (written the way `normalize` reads them).
pub fn parse(value: &Value) -> Result<Keymap, String> {
    let mut map: Keymap = serde_json::from_value(value.clone())
        .map_err(|_| "This is not a Powermove keyboard shortcuts file.".to_owned())?;
    if !is_known_preset(&map.preset) {
        return Err(format!("Unknown shortcut preset “{}”.", map.preset));
    }
    for assign in &mut map.bindings {
        if assign.command.trim().is_empty() {
            return Err("A shortcut names no command.".into());
        }
        let mut keys = vec![];
        for key in &assign.keys {
            let chord = normalize(key).ok_or_else(|| format!("“{key}” is not a shortcut."))?;
            if !keys.contains(&chord) {
                keys.push(chord);
            }
        }
        assign.keys = keys;
    }
    Ok(map)
}
/// The stored form (what Export writes and the agent reads back).
pub fn to_value(map: &Keymap) -> Value {
    serde_json::to_value(map).expect("plain data")
}
/// A chord as the table writes it (`cmd+ctrl+alt+shift+key`), from that form,
/// from glyphs (`⌥⇧[`) or from words (`Option-Shift-[`, `opt+shift+[`).
pub fn normalize(text: &str) -> Option<String> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    let mut mods = [false; 4];
    let mut rest = text;
    // Glyph modifiers lead (⌃⌥⇧⌘ in any order).
    while let Some(c) = rest.chars().next() {
        let at = match c {
            '⌘' => 0,
            '⌃' => 1,
            '⌥' => 2,
            '⇧' => 3,
            _ => break,
        };
        mods[at] = true;
        rest = &rest[c.len_utf8()..];
    }
    // Word modifiers, each followed by + or - (a trailing + or - is the key).
    loop {
        let lower = rest.to_ascii_lowercase();
        let found = [
            ("command", 0),
            ("cmd", 0),
            ("meta", 0),
            ("super", 0),
            ("control", 1),
            ("ctrl", 1),
            ("option", 2),
            ("opt", 2),
            ("alt", 2),
            ("shift", 3),
        ]
        .into_iter()
        .find(|(word, _)| {
            lower.starts_with(word)
                && matches!(lower.as_bytes().get(word.len()), Some(b'+' | b'-'))
                && lower.len() > word.len() + 1
        });
        let Some((word, at)) = found else { break };
        mods[at] = true;
        rest = &rest[word.len() + 1..];
    }
    let key = key_name(rest)?;
    let mut chord = String::new();
    for (on, name) in mods.iter().zip(["cmd+", "ctrl+", "alt+", "shift+"]) {
        if *on {
            chord.push_str(name);
        }
    }
    chord.push_str(&key);
    Some(chord)
}
/// The physical chord. Keep the portable spelling in the file and in the
/// shortcut editor, including when recording a replacement.
#[cfg(not(target_os = "macos"))]
pub fn platform_chord(chord: &str) -> String {
    if let Some(rest) = chord.strip_prefix("cmd+ctrl+") {
        format!("ctrl+alt+{}", rest.strip_prefix("alt+").unwrap_or(rest))
    } else if let Some(rest) = chord.strip_prefix("cmd+") {
        format!("ctrl+{rest}")
    } else {
        chord.to_owned()
    }
}

/// Collapse the old Control twins only after applying the preset and edits.
/// A reassigned Command key supersedes its old twin, even if they now name
/// different commands. Keep the table's ordered fallbacks on the same key.
#[cfg(not(target_os = "macos"))]
pub fn platform_assignments(mut table: Vec<Binding>) -> Vec<Binding> {
    use std::collections::HashMap;
    let mut owners = HashMap::new();
    let commands: HashMap<_, _> = table
        .iter()
        .filter_map(|b| Some((b.chord.strip_prefix("cmd+")?.to_owned(), b.command.clone())))
        .collect();
    let priority = |b: &Binding| (b.id.starts_with("user."), b.chord.starts_with("cmd+"));
    for b in &mut table {
        // F10 opens the menu, including in the Resolve preset.
        if b.command == "timeline.overwriteClip" && b.chord == "f10" {
            b.chord = "ctrl+f10".into();
        }
        // These are independent Control shortcuts, not aliases. Keep the
        // frame keys and Save As, and give their neighbours unused keys.
        if b.chord
            .strip_prefix("ctrl+")
            .is_some_and(|key| commands.get(key).is_some_and(|cmd| *cmd != b.command))
        {
            match (b.command.as_str(), b.chord.as_str()) {
                ("timeline.adjacentKeyframe:prev", "ctrl+left") => b.chord = "ctrl+pageup".into(),
                ("timeline.adjacentKeyframe:next", "ctrl+right") => {
                    b.chord = "ctrl+pagedown".into()
                }
                ("timeline.toggleLink", "ctrl+shift+s") => b.chord = "ctrl+alt+l".into(),
                ("lockSelectedLayers", "ctrl+l") => b.chord = "ctrl+alt+l".into(),
                ("zoomIn", "ctrl+=") => b.chord = "ctrl+alt+=".into(),
                ("zoomOut", "ctrl+-") => b.chord = "ctrl+alt+-".into(),
                _ => {}
            }
        }
        let rank = priority(b);
        let owner = owners.entry(platform_chord(&b.chord)).or_insert(rank);
        *owner = (*owner).max(rank);
    }
    table.retain(|b| priority(b) == owners[&platform_chord(&b.chord)]);
    table
}

/// Give the resolver physical chords. Settings keeps the portable spelling.
#[cfg(not(target_os = "macos"))]
pub fn platform_bindings(table: Vec<Binding>) -> Vec<Binding> {
    let mut table = platform_assignments(table);
    for binding in &mut table {
        binding.chord = platform_chord(&binding.chord);
    }
    table
}

#[cfg(not(target_os = "macos"))]
pub(crate) fn shortcut_label(chord: &str) -> String {
    let Some(normalized) = normalize(&chord.replace("CommandOrControl+", "cmd+")) else {
        return chord.into();
    };
    let physical = platform_chord(&normalized);
    let mut key = physical.as_str();
    let mut label = String::new();
    for (prefix, name) in [("ctrl+", "Ctrl+"), ("alt+", "Alt+"), ("shift+", "Shift+")] {
        if let Some(rest) = key.strip_prefix(prefix) {
            label.push_str(name);
            key = rest;
        }
    }
    match key {
        "pageup" => label.push_str("Page Up"),
        "pagedown" => label.push_str("Page Down"),
        "escape" => label.push_str("Esc"),
        _ => {
            let mut chars = key.chars();
            if let Some(first) = chars.next() {
                label.extend(first.to_uppercase());
                label.push_str(chars.as_str());
            }
        }
    }
    label
}

fn key_name(text: &str) -> Option<String> {
    let lower = text.to_lowercase();
    let named = match lower.as_str() {
        "return" | "enter" | "↩" | "⏎" => "enter",
        "tab" | "⇥" => "tab",
        "space" | "␣" => "space",
        "backspace" | "⌫" => "backspace",
        "delete" | "forward delete" | "⌦" => "delete",
        "escape" | "esc" | "⎋" => "escape",
        "up" | "↑" => "up",
        "down" | "↓" => "down",
        "left" | "←" => "left",
        "right" | "→" => "right",
        "home" | "↖" => "home",
        "end" | "↘" => "end",
        "pageup" | "page up" | "⇞" => "pageup",
        "pagedown" | "page down" | "⇟" => "pagedown",
        other => {
            if let Some(n) = other.strip_prefix('f').and_then(|n| n.parse::<u32>().ok()) {
                return (1..=12).contains(&n).then(|| format!("f{n}"));
            }
            let mut chars = other.chars();
            let c = chars.next()?;
            return (chars.next().is_none() && !c.is_whitespace()).then(|| c.to_string());
        }
    };
    Some(named.into())
}
/// The table with a preset and a person's changes applied.
pub fn effective(map: &Keymap) -> Vec<Binding> {
    let mut table = shipped();
    apply(
        &mut table,
        &preset(&map.preset).unwrap_or_default(),
        "preset",
    );
    apply(&mut table, &map.bindings, "user");
    table
}
fn apply(table: &mut Vec<Binding>, entries: &[Assign], tag: &str) {
    for entry in entries {
        let same = |b: &Binding| b.command == entry.command && b.args == entry.args;
        // The command's own first row keeps how it behaves (its priority,
        // whether it repeats while held, whether it works in a text field).
        let template = table.iter().find(|b| same(b)).cloned();
        table.retain(|b| !same(b) && !entry.keys.contains(&b.chord));
        for (i, chord) in entry.keys.iter().enumerate() {
            table.push(Binding {
                id: format!(
                    "{tag}.{}{}.{i}",
                    entry.command,
                    serde_json::Value::from(entry.args.clone())
                ),
                chord: chord.clone(),
                command: entry.command.clone(),
                args: entry.args.clone(),
                priority: template.as_ref().map_or(100, |b| b.priority),
                in_fields: template.as_ref().is_some_and(|b| b.in_fields),
                repeat: template.as_ref().is_some_and(|b| b.repeat),
                loose: false,
            });
        }
    }
}
/// Two or more commands on one key, in the order the key tries them: the
/// first that applies runs (Option-Shift-S adds a Scale key with a layer
/// selected and turns Audio Skimming on otherwise). `menu` is a key the menu
/// bar answers after the table declines it (Option-Command-H, Hide Others).
#[derive(Clone, Debug, PartialEq)]
pub struct Clash {
    pub chord: String,
    pub commands: Vec<(String, Vec<Value>)>,
    pub menu: Option<String>,
}
pub fn conflicts(table: &[Binding]) -> Vec<Clash> {
    let menu_keys = menu_bar_keys();
    let mut chords: Vec<&str> = table.iter().map(|b| b.chord.as_str()).collect();
    chords.sort_unstable();
    chords.dedup();
    let mut out = vec![];
    for chord in chords {
        let mut rows: Vec<&Binding> = table.iter().filter(|b| b.chord == chord).collect();
        rows.sort_by_key(|b| b.priority);
        let mut commands: Vec<(String, Vec<Value>)> = vec![];
        for b in rows {
            let pair = (b.command.clone(), b.args.clone());
            if !commands.contains(&pair) {
                commands.push(pair);
            }
        }
        let menu = menu_keys
            .iter()
            .find(|(c, command, _)| c == chord && !commands.iter().any(|(own, _)| own == command))
            .map(|(_, _, label)| label.clone());
        if commands.len() > 1 || (menu.is_some() && !commands.is_empty()) {
            out.push(Clash {
                chord: chord.into(),
                commands,
                menu,
            });
        }
    }
    out
}
/// Keys the menu bar itself owns (AppKit roles and its key equivalents):
/// chord, command and label.
fn menu_bar_keys() -> Vec<(String, String, String)> {
    crate::menu::menus()
        .into_iter()
        .flat_map(|(_, items)| items)
        .filter(|i| i.role.is_some() || crate::menu::is_equivalent(&i.command))
        .filter(|i| cfg!(target_os = "macos") || i.role.is_none()
            || matches!(i.role, Some("performMiniaturize:" | crate::menu::QUIT_ACTION)))
        .filter_map(|i| Some((normalize(&i.chord)?, i.command, i.label)))
        .collect()
}

thread_local! {
    static CURRENT: RefCell<Option<Vec<Binding>>> = const { RefCell::new(None) };
    static USER: RefCell<Vec<Assign>> = const { RefCell::new(Vec::new()) };
    static ACTIVE_KEYMAP: RefCell<Option<Keymap>> = const { RefCell::new(None) };
}
/// The person's own keys over the preset, for the menu bar: a menu item whose
/// command they gave keys (or took them from) shows theirs, not its own.
pub fn set_user(bindings: &[Assign]) {
    USER.with(|u| *u.borrow_mut() = bindings.to_vec());
}
/// The keys the person gave `command` (no arguments), if they changed it.
pub fn user_keys(command: &str) -> Option<Vec<String>> {
    USER.with(|u| {
        u.borrow()
            .iter()
            .rfind(|a| a.command == command && a.args.is_empty())
            .map(|a| a.keys.clone())
    })
}
/// The table in use on this thread (the default keymap until one is set).
pub fn current() -> Vec<Binding> {
    CURRENT.with(|c| {
        c.borrow_mut()
            .get_or_insert_with(|| effective(&Keymap::default()))
            .clone()
    })
}
/// Makes `table` the one menus, the palette and new resolvers read.
pub fn set_current(table: Vec<Binding>) {
    CURRENT.with(|c| *c.borrow_mut() = Some(table));
}

/// Returns the active [`Keymap`] (preset + user overrides) on this thread.
pub fn active_keymap() -> Keymap {
    ACTIVE_KEYMAP.with(|k| k.borrow_mut().get_or_insert_with(Keymap::default).clone())
}

/// Builds a pure [`Keymap`] with preset `id`'s keys without touching
/// thread-local state.
pub fn from_preset(id: &str) -> Result<Keymap, String> {
    if !is_known_preset(id) {
        return Err(format!("Unknown shortcut preset “{id}”."));
    }
    Ok(Keymap {
        preset: id.to_owned(),
        bindings: Vec::new(),
    }
    .own())
}

/// Validates a [`Keymap`] without mutating thread-local state.
pub fn validate(map: &Keymap) -> Result<Keymap, String> {
    parse(&to_value(map))
}

/// Validates and activates `map`, updating [`active_keymap`], [`set_user`],
/// and [`set_current`] atomically.
pub fn set_active_keymap(map: Keymap) -> Result<Vec<Binding>, String> {
    let validated = validate(&map)?;
    let table = effective(&validated);
    set_user(&validated.bindings);
    set_current(table.clone());
    ACTIVE_KEYMAP.with(|k| *k.borrow_mut() = Some(validated));
    Ok(table)
}

impl Keymap {
    /// The same keys over Powermove's own preset: another preset's entries
    /// become the person's changes, under the ones they made themselves. What
    /// the default preset moves goes back first, so nothing of it shows.
    fn own(self) -> Self {
        if self.preset == DEFAULT || self.preset == "powermove" || !is_known_preset(&self.preset) {
            return self;
        }
        let table = shipped();
        let shipped_keys = preset(DEFAULT).unwrap_or_default().into_iter().map(|entry| Assign {
            keys: table
                .iter()
                .filter(|b| b.command == entry.command && b.args == entry.args)
                .map(|b| b.chord.clone())
                .collect(),
            ..entry
        });
        let bindings = shipped_keys
            .chain(preset(&self.preset).unwrap_or_default())
            .chain(self.bindings)
            .collect();
        Self { preset: default_preset(), bindings }
    }

    /// Binds `command` (with `args`) to `keys` on this keymap without touching
    /// thread-local state. Passing an empty `keys` list unbinds `command`.
    pub fn bind(
        &mut self,
        command: &str,
        keys: &[String],
        args: Vec<Value>,
    ) -> Result<Keymap, String> {
        let cmd = command.trim();
        if cmd.is_empty() {
            return Err("A shortcut names no command.".into());
        }
        let mut normalized = Vec::with_capacity(keys.len());
        for key in keys {
            let chord = normalize(key).ok_or_else(|| format!("“{key}” is not a shortcut."))?;
            if !normalized.contains(&chord) {
                normalized.push(chord);
            }
        }
        let mut next = self.clone();
        // Remove colliding chords from existing user overrides so exported JSON stays clean.
        for existing in &mut next.bindings {
            if !(existing.command == cmd && existing.args == args) {
                existing.keys.retain(|k| !normalized.contains(k));
            }
        }
        next.bindings.retain(|a| !(a.command == cmd && a.args == args));
        next.bindings.push(Assign {
            command: cmd.to_owned(),
            args,
            keys: normalized,
        });
        let validated = validate(&next)?;
        *self = validated.clone();
        Ok(validated)
    }

    /// Unbinds `keys` (or all keys if `keys` is empty) from `command` across any
    /// args variants on this keymap without touching thread-local state.
    pub fn unbind(&mut self, command: &str, keys: &[String]) -> Result<Keymap, String> {
        let cmd = command.trim();
        if cmd.is_empty() {
            return Err("A shortcut names no command.".into());
        }
        let table = effective(self);
        let mut arg_groups: Vec<Vec<Value>> = Vec::new();
        for b in table.iter().filter(|b| b.command == cmd) {
            if !arg_groups.contains(&b.args) {
                arg_groups.push(b.args.clone());
            }
        }
        for a in self.bindings.iter().filter(|a| a.command == cmd) {
            if !arg_groups.contains(&a.args) {
                arg_groups.push(a.args.clone());
            }
        }
        if arg_groups.is_empty() {
            arg_groups.push(Vec::new());
        }
        let mut next = self.clone();
        for args in &arg_groups {
            next.unbind_with_args(cmd, keys, args)?;
        }
        *self = next.clone();
        Ok(next)
    }

    /// Unbinds `keys` (or all keys if `keys` is empty) from `(command, args)`.
    pub fn unbind_with_args(
        &mut self,
        command: &str,
        keys: &[String],
        args: &[Value],
    ) -> Result<Keymap, String> {
        let cmd = command.trim();
        if cmd.is_empty() {
            return Err("A shortcut names no command.".into());
        }
        let mut remove = Vec::with_capacity(keys.len());
        for key in keys {
            let chord = normalize(key).ok_or_else(|| format!("“{key}” is not a shortcut."))?;
            if !remove.contains(&chord) {
                remove.push(chord);
            }
        }
        let next_keys = if remove.is_empty() {
            Vec::new()
        } else {
            effective(self)
                .into_iter()
                .filter(|b| b.command == cmd && b.args.as_slice() == args)
                .map(|b| b.chord)
                .filter(|chord| !remove.contains(chord))
                .fold(Vec::new(), |mut acc, chord| {
                    if !acc.contains(&chord) {
                        acc.push(chord);
                    }
                    acc
                })
        };
        let mut next = self.clone();
        next.bindings
            .retain(|a| !(a.command == cmd && a.args.as_slice() == args));
        next.bindings.push(Assign {
            command: cmd.to_owned(),
            args: args.to_vec(),
            keys: next_keys,
        });
        let validated = validate(&next)?;
        *self = validated.clone();
        Ok(validated)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn keys(table: &[Binding], command: &str, args: Value) -> Vec<String> {
        let args = args.as_array().cloned().unwrap();
        table
            .iter()
            .filter(|b| b.command == command && b.args == args)
            .map(|b| b.chord.clone())
            .collect()
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn control_shortcuts_keep_their_commands_and_find_physical_clashes() {
        assert_eq!(shortcut_label("cmd+shift+s"), "Ctrl+Shift+S");
        assert_eq!(shortcut_label("Command+Control+F"), "Ctrl+Alt+F");
        assert_eq!(shortcut_label("cmd+shift++"), "Ctrl+Shift++");
        for (id, _) in list_presets() {
            let map = from_preset(id).unwrap();
            let original = effective(&map);
            let physical = platform_bindings(original.clone());
            for b in &original {
                assert!(
                    physical
                        .iter()
                        .any(|p| p.command == b.command && p.args == b.args),
                    "{id} lost {b:?}"
                );
            }
            // A deliberate fallback already shares a portable key. Detect
            // new collisions, even where the two rows have equal priority.
            for (i, a) in physical.iter().enumerate() {
                assert!(
                    !matches!(a.chord.as_str(), "f10" | "f11" | "ctrl+m" | "ctrl+q"
                        | "ctrl+tab" | "ctrl+shift+tab"),
                    "{id}: {a:?} is taken by the window"
                );
                for b in &physical[..i] {
                    if a.chord == b.chord {
                        let source = |row: &Binding| {
                            &original.iter().find(|o| o.id == row.id).unwrap().chord
                        };
                        assert_eq!(source(a), source(b), "{id}: {a:?} clashes with {b:?}");
                    }
                }
            }
        }
        let mut map = Keymap::default();
        map.bind("mine", &["cmd+s".into()], vec![]).unwrap();
        let bindings = platform_bindings(effective(&map));
        let mut save = bindings.iter().filter(|b| b.chord == "ctrl+s");
        assert_eq!(save.next().unwrap().command, "mine");
        assert!(save.next().is_none());
        assert_eq!(map.bindings[0].keys, ["cmd+s"]);
    }

    #[test]
    fn chords_read_from_the_table_form_glyphs_and_words() {
        for (text, chord) in [
            ("alt+shift+[", "alt+shift+["),
            ("⌥⇧[", "alt+shift+["),
            ("⇧⌥[", "alt+shift+["),
            ("Option-Shift-[", "alt+shift+["),
            ("opt+shift+[", "alt+shift+["),
            ("Command-Option-T", "cmd+alt+t"),
            ("⌘-", "cmd+-"),
            ("cmd+-", "cmd+-"),
            ("Control-J", "ctrl+j"),
            ("Q", "q"),
            ("Space", "space"),
            ("F9", "f9"),
            ("⇧F3", "shift+f3"),
            ("⌥↑", "alt+up"),
        ] {
            assert_eq!(normalize(text).as_deref(), Some(chord), "{text}");
        }
        for text in ["", "cmd+", "Option-", "f13", "ab"] {
            assert_eq!(normalize(text), None, "{text}");
        }
    }

    #[test]
    fn the_default_is_after_effects_with_keys_for_the_commands_that_had_none() {
        let table = effective(&Keymap::default());
        assert_eq!(keys(&table, "fitView", json!([])), ["shift+\\"]);
        assert_eq!(keys(&table, "prevEdge", json!([])), ["alt+up"]);
        assert_eq!(keys(&table, "nextEdge", json!([])), ["alt+down"]);
        assert_eq!(
            keys(&table, "prevSelectedEvent", json!([])),
            ["alt+shift+up"]
        );
        assert_eq!(
            keys(&table, "nextSelectedEvent", json!([])),
            ["alt+shift+down"]
        );
        // Edit ▸ Keyboard Shortcuts… on After Effects' own key.
        assert_eq!(keys(&table, "keyboardShortcuts", json!([])), ["cmd+alt+'"]);
        // Layer ▸ Fit to Frame on After Effects' Fit to Comp key.
        assert_eq!(keys(&table, "frameLayers", json!(["fit"])), ["cmd+alt+f"]);
        // Everything else is the shipped table.
        assert_eq!(table.len(), shipped().len() + 7);
        assert_eq!(keys(&table, "workIn", json!([])), ["b", "shift+b"]);
    }

    #[test]
    fn each_preset_names_real_commands_and_takes_the_keys_it_gives() {
        let shipped = shipped();
        let known = |command: &str| {
            shipped.iter().any(|b| b.command == command)
                || crate::menu::palette_rows()
                    .iter()
                    .any(|(_, c, _)| crate::menu::split_palette_command(c).0 == command)
        };
        for &(id, _) in PRESETS.iter() {
            let entries = preset(id).unwrap();
            for e in &entries {
                assert!(known(&e.command), "{id}: {} is not a command", e.command);
                for key in &e.keys {
                    assert_eq!(normalize(key).as_deref(), Some(key.as_str()), "{id}: {key}");
                }
            }
            // Every preset covers the commands that had no key.
            let table = effective(&Keymap {
                preset: id.into(),
                bindings: vec![],
            });
            for command in [
                "fitView",
                "prevEdge",
                "nextEdge",
                "prevSelectedEvent",
                "nextSelectedEvent",
            ] {
                assert!(
                    !keys(&table, command, json!([])).is_empty(),
                    "{id}: {command}"
                );
            }
        }
        let premiere = effective(&Keymap {
            preset: "premiere-pro".into(),
            bindings: vec![],
        });
        assert_eq!(keys(&premiere, "workIn", json!([])), ["i"]);
        assert_eq!(keys(&premiere, "rippleTrimIn", json!([])), ["q"]);
        assert_eq!(keys(&premiere, "nextFrame", json!([])), ["right"]);
        // I marks In: Go to Layer In Point gave its key up, and Q is no longer
        // the Shape tool's.
        assert!(keys(&premiere, "gotoLayerIn", json!([])).is_empty());
        assert_eq!(keys(&premiere, "toolShape", json!([])), ["shift+q"]);
        // J is the shuttle alone, keeping its priority.
        let j: Vec<_> = premiere.iter().filter(|b| b.chord == "j").collect();
        assert_eq!(j.len(), 1);
        assert_eq!(
            (j[0].command.as_str(), j[0].priority),
            ("shuttleBackward", 90)
        );
        // Final Cut's B is the Blade; it and Resolve zoom the timeline on
        // Command-= and Command-minus.
        let final_cut = effective(&Keymap {
            preset: "final-cut-pro".into(),
            bindings: vec![],
        });
        assert_eq!(keys(&final_cut, "timeline.tool:split", json!([])), ["b"]);
        for id in ["final-cut-pro", "davinci-resolve"] {
            let table = effective(&Keymap {
                preset: id.into(),
                bindings: vec![],
            });
            assert_eq!(keys(&table, "timeline.zoomIn", json!([]))[0], "cmd+=", "{id}");
            assert_eq!(keys(&table, "timeline.zoomOut", json!([]))[0], "cmd+-", "{id}");
        }
        // The palette keeps Command-K in every preset.
        assert!(
            premiere
                .iter()
                .any(|b| b.chord == "cmd+k" && b.command == "palette")
        );
        // The pro presets' track-editing shortcuts.
        assert_eq!(keys(&premiere, "timeline.toggleSnapping", json!([])), ["s"]);
        assert_eq!(keys(&premiere, "timeline.moveTrackUp", json!([])), ["alt+up"]);
        assert_eq!(
            keys(&premiere, "timeline.moveTrackDown", json!([])),
            ["alt+down"]
        );
        let resolve = effective(&Keymap {
            preset: "davinci-resolve".into(),
            bindings: vec![],
        });
        assert_eq!(keys(&resolve, "timeline.tool:split", json!([])), ["b"]);
        assert_eq!(keys(&resolve, "timeline.toggleSnapping", json!([])), ["n"]);
        assert_eq!(keys(&resolve, "timeline.fit", json!([])), ["shift+z"]);
        assert_eq!(keys(&resolve, "fitView", json!([])), ["z"]);
        assert_eq!(keys(&resolve, "timeline.moveTrackUp", json!([])), ["alt+up"]);
        assert_eq!(
            keys(&resolve, "timeline.moveTrackDown", json!([])),
            ["alt+down"]
        );
    }

    #[test]
    fn a_persons_change_takes_its_key_and_an_empty_list_unbinds() {
        let map = parse(&json!({"preset": "after-effects", "bindings": [
            {"command": "rippleTrimIn", "keys": ["Q"]},
            {"command": "trimOut", "args": [], "keys": []},
        ]}))
        .unwrap();
        let table = effective(&map);
        assert_eq!(keys(&table, "rippleTrimIn", json!([])), ["q"]);
        assert!(keys(&table, "toolShape", json!([])) == ["shift+q"]);
        assert!(keys(&table, "trimOut", json!([])).is_empty());
        // It round-trips as plain data.
        assert_eq!(parse(&to_value(&map)).unwrap(), map);
        assert!(parse(&json!({"preset": "avid"})).is_err());
        assert!(parse(&json!({"bindings": [{"command": "play", "keys": ["cmd+"]}]})).is_err());
        assert!(parse(&json!("not a keymap")).is_err());
    }

    /// Someone who had chosen another editor's keys keeps every one of them,
    /// with their own changes on top; Reset All then goes to Powermove's.
    #[test]
    fn a_stored_presets_keys_become_the_persons_own() {
        let row = |b: &Binding| {
            (b.chord.clone(), b.command.clone(), json!(b.args).to_string(), b.priority, b.in_fields, b.repeat)
        };
        let rows = |map: &Keymap| {
            let mut rows: Vec<_> = effective(map).iter().map(row).collect();
            rows.sort();
            rows
        };
        let changes = [
            vec![],
            vec![
                Assign { command: "extendEdit".into(), args: vec![], keys: vec!["cmd+ctrl+e".into()] },
                Assign { command: "play".into(), args: vec![], keys: vec![] },
                Assign { command: "frameLayers".into(), args: vec![json!("fit")], keys: vec!["q".into()] },
                Assign { command: "keyboardShortcuts".into(), args: vec![], keys: vec!["cmd+alt+'".into()] },
            ],
        ];
        for &(id, _) in PRESETS.iter() {
            for bindings in &changes {
                let before = Keymap { preset: id.into(), bindings: bindings.clone() };
                let after = parse(&to_value(&before)).unwrap();
                assert_eq!(after.preset, DEFAULT, "{id}");
                assert_eq!(rows(&after), rows(&before), "{id}");
                assert_eq!(parse(&to_value(&after)).unwrap(), after, "{id} settles");
                // The menu bar shows the last word on a command.
                set_user(&after.bindings);
                for change in bindings.iter().filter(|c| c.args.is_empty()) {
                    assert_eq!(user_keys(&change.command).as_ref(), Some(&change.keys), "{id}");
                }
                set_user(&[]);
            }
        }
    }

    #[test]
    fn conflicts_list_each_key_with_its_commands_in_the_order_they_are_tried() {
        let table = effective(&Keymap::default());
        let clashes = conflicts(&table);
        let at = |chord: &str| clashes.iter().find(|c| c.chord == chord).cloned();
        // Option-Shift-S: the Scale key with a layer selected, else Audio Skimming.
        let s = at("alt+shift+s").expect("⌥⇧S is shared");
        assert_eq!(s.commands[0].0, "timeline.keyProperty:s");
        assert_eq!(s.commands[1].0, "toggleAudioSkimming");
        // Option-Command-H: Toggle Hold Keyframe, then the menu bar's Hide Others.
        #[cfg(target_os = "macos")]
        {
            let h = at("cmd+alt+h").expect("⌥⌘H is shared");
            assert_eq!(h.commands, [("timeline.toggleHold".to_owned(), vec![])]);
            assert_eq!(h.menu.as_deref(), Some("Hide Others"));
        }
        #[cfg(not(target_os = "macos"))]
        assert!(at("cmd+alt+h").is_none());
        // A Control alias of the same command is not a conflict.
        assert!(at("ctrl+s").is_none());
    }

    /// Shift with comma, period, backslash, semicolon or quote names the key
    /// (AppKit gives "<", ">", "|", ":" and a double quote): Command-Shift-Comma
    /// and Option-Shift-Period reach their commands.
    #[test]
    fn shifted_punctuation_keeps_its_key_name() {
        use crate::keyboard::physical_fallback;
        for (typed, code, key) in [
            ("<", 43, ","),
            (">", 47, "."),
            ("|", 42, "\\"),
            (":", 41, ";"),
            ("\"", 39, "'"),
            ("{", 33, "["),
        ] {
            assert_eq!(physical_fallback(typed.into(), code, true), key, "{typed}");
        }
        // Shift-= stays "+" (Command-Shift-+ zooms in).
        assert_eq!(physical_fallback("+".into(), 24, true), "+");
    }

    /// The viewer's keys (channels, Zoom to 200%, rulers, grid) are the same
    /// in every preset (Premiere Pro, Final Cut Pro and Resolve have none of
    /// their own for these), no preset key lands on them, and Keyboard
    /// Shortcuts (Option-Command-' or -K) never meets the grid's Command-'.
    #[test]
    fn the_viewer_keys_hold_in_every_preset() {
        let viewer = [
            ("viewer.showRed", "alt+1"),
            ("viewer.showGreen", "alt+2"),
            ("viewer.showBlue", "alt+3"),
            ("viewer.showAlpha", "alt+4"),
            ("viewer.showAlphaOverlay", "alt+5"),
            ("viewer.zoom200", "cmd+2"),
            ("viewer.rulers", "cmd+r"),
            ("viewer.grid", "cmd+'"),
        ];
        for &(id, _) in PRESETS.iter() {
            let table = effective(&Keymap {
                preset: id.into(),
                bindings: vec![],
            });
            for (command, chord) in viewer {
                assert_eq!(keys(&table, command, json!([])), [chord], "{id}: {command}");
                let on: Vec<&str> = table
                    .iter()
                    .filter(|b| b.chord == chord)
                    .map(|b| b.command.as_str())
                    .collect();
                assert_eq!(on, [command], "{id}: {chord} is {command}'s alone");
            }
            let shortcuts = keys(&table, "keyboardShortcuts", json!([]));
            assert!(
                shortcuts.len() == 1 && shortcuts[0] != "cmd+'",
                "{id}: {shortcuts:?}"
            );
        }
    }

    #[test]
    fn after_effects_layerstrip_shortcuts_do_not_conflict_with_pen_or_vector_commands() {
        let table = effective(&Keymap::default());
        // Pen tool uses G (never P, which belongs to Position).
        assert_eq!(keys(&table, "toolPen", json!([])), ["g"]);
        assert_eq!(keys(&table, "timeline.revealProperty:p", json!([])), ["p"]);
        // Every After Effects layerstrip shortcut (plain and Shift+ additive)
        // keeps its reveal command without tools or vector commands ahead of it.
        for letter in ["p", "s", "r", "t", "a", "u", "m", "f", "e", "l"] {
            let reveal = format!("timeline.revealProperty:{letter}");
            let mut plain: Vec<_> = table.iter().filter(|b| b.chord == letter).collect();
            plain.sort_by_key(|b| b.priority);
            let plain_cmds: Vec<&str> = plain.iter().map(|b| b.command.as_str()).collect();
            assert!(
                plain_cmds.contains(&reveal.as_str()),
                "{letter}: missing {reveal} in {plain_cmds:?}"
            );
            for cmd in &plain_cmds {
                assert!(
                    !cmd.starts_with("tool") && !cmd.starts_with("vector."),
                    "{letter}: unexpected conflict {cmd} in {plain_cmds:?}"
                );
            }

            let shifted = format!("shift+{letter}");
            let shifted_cmds: Vec<&str> = table
                .iter()
                .filter(|b| b.chord == shifted)
                .map(|b| b.command.as_str())
                .collect();
            assert_eq!(
                shifted_cmds,
                [reveal.as_str()],
                "{shifted}: must map solely to {reveal}"
            );
        }
        // Alt+Shift+P/S/R/T/A key the transform property first.
        for letter in ["p", "s", "r", "t", "a"] {
            let chord = format!("alt+shift+{letter}");
            let expected = format!("timeline.keyProperty:{letter}");
            let mut on: Vec<_> = table.iter().filter(|b| b.chord == chord).collect();
            on.sort_by_key(|b| b.priority);
            assert_eq!(
                on.first().map(|b| b.command.as_str()),
                Some(expected.as_str()),
                "{chord}: first binding must be {expected}"
            );
        }
    }

    #[test]
    fn keymap_control_plane_presets_bind_unbind_conflicts_and_json_roundtrip() {
        let presets = list_presets();
        assert!(presets.iter().any(|(id, _)| *id == "powermove"));
        assert!(presets.iter().any(|(id, _)| *id == "after-effects"));
        assert!(presets.iter().any(|(id, _)| *id == "premiere-pro"));
        assert!(presets.iter().any(|(id, _)| *id == "davinci-resolve"));

        let ae = from_preset("after-effects").unwrap();
        assert_eq!(ae.preset, "after-effects");
        let ae_clashes = conflicts(&effective(&ae));
        assert!(
            !ae_clashes.is_empty(),
            "after-effects preset should expose expected multi-command/menu conflicts"
        );
        let mut pm = from_preset("powermove").unwrap();
        assert_eq!(pm.preset, "powermove");

        let bound = pm
            .bind(
                "timeline.split",
                &["cmd+shift+d".into()],
                vec![serde_json::json!({})],
            )
            .unwrap();
        assert!(
            bound
                .bindings
                .iter()
                .any(|b| b.command == "timeline.split" && b.keys == vec!["cmd+shift+d"])
        );

        let exported = to_value(&pm);
        let mut imported = parse(&exported).unwrap();
        assert_eq!(imported.preset, "powermove");
        assert!(
            imported
                .bindings
                .iter()
                .any(|b| b.command == "timeline.split" && b.keys == vec!["cmd+shift+d"])
        );

        let unbound = imported
            .unbind("timeline.split", &["meta+shift+d".into()])
            .unwrap();
        assert!(
            !unbound
                .bindings
                .iter()
                .any(|b| b.command == "timeline.split" && b.keys == vec!["cmd+shift+d"])
        );
    }
}
