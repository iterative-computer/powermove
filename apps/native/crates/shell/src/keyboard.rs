//! Ordered, asynchronous resolution. A pending decision has no deadline.
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashMap, VecDeque};
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Binding {
    pub id: String,
    pub chord: String,
    pub command: String,
    pub args: Vec<serde_json::Value>,
    pub priority: i32,
    pub in_fields: bool,
    pub repeat: bool,
    pub loose: bool,
}
pub fn shipped() -> Vec<Binding> {
    serde_json::from_str(include_str!("../data/keymap.json")).expect("frozen W1 table")
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Class {
    NeverDeclines,
    MayDecline,
}
pub fn class(command: &str) -> Class {
    if matches!(
        command,
        "settings"
            | "palette"
            | "toggleSidebar"
            | "toggleInspector"
            | "fieldMenu"
            | "newWindow"
            | "quit"
    ) {
        Class::NeverDeclines
    } else {
        Class::MayDecline
    }
}
/// An explicit transition refusal must not become the loose Duplicate chord.
fn transition_refusal_is_consumed(binding: Option<&Binding>) -> bool {
    binding.is_some_and(|binding| binding.command == "addDefaultTransition")
}
/// The chord of a press (and the rest of its gesture) queued behind keys
/// still waiting: no binding has it, so it replays in its turn.
pub const POINTER: &str = "pointer";
#[derive(Clone, Debug, PartialEq)]
pub struct Key {
    pub token: u64,
    pub chord: String,
    pub field: bool,
    pub repeat: bool,
    pub up: bool,
    pub compat: bool,
}
#[derive(Clone, Debug, PartialEq)]
pub enum Effect {
    Dispatch {
        token: u64,
        command: String,
        args: Vec<serde_json::Value>,
        class: Class,
    },
    Replay(u64),
    Consumed(u64),
}
#[derive(Default)]
pub struct Resolver {
    pub bindings: Vec<Binding>,
    queue: VecDeque<Key>,
    pending: Option<(Key, Vec<Binding>, usize)>,
    bypassed: HashMap<u64, Box<Resolver>>,
    bypass_lane: bool,
    waiting_replay: Option<u64>,
}
fn parts(chord: &str) -> (BTreeSet<&str>, &str) {
    // A literal plus is represented by a trailing + (cmd+shift++).
    let split = if chord.ends_with("++") {
        chord.len() - 1
    } else {
        chord.rfind('+').map_or(0, |i| i + 1)
    };
    let key = &chord[split..];
    let mods = chord[..split]
        .split('+')
        .filter(|m| !m.is_empty())
        .collect();
    (mods, key)
}
fn matches(binding: &Binding, key: &Key) -> bool {
    if key.field && !binding.in_fields || key.repeat && !binding.repeat {
        return false;
    }
    if binding.chord == key.chord {
        return true;
    }
    if !binding.loose {
        return false;
    }
    let (bm, bk) = parts(&binding.chord);
    let (km, kk) = parts(&key.chord);
    let semantic = |s: BTreeSet<&str>| {
        s.into_iter()
            .map(|m| {
                if m == "cmd" || m == "ctrl" {
                    "primary"
                } else {
                    m
                }
            })
            .map(str::to_string)
            .collect::<BTreeSet<_>>()
    };
    let (bm, km) = (semantic(bm), semantic(km));
    bk == kk && bm.is_subset(&km)
}
impl Resolver {
    pub fn new() -> Self {
        Self::with(shipped())
    }
    /// A resolver over `bindings` (the shell gives it the keymap in use).
    pub fn with(bindings: Vec<Binding>) -> Self {
        Self {
            bindings,
            ..Default::default()
        }
    }
    pub fn submit(&mut self, key: Key) -> Vec<Effect> {
        if key.compat {
            return vec![Effect::Replay(key.token)];
        }
        // Escape typed into a text field waits behind the keys typed before
        // it: ahead of them it ended the edit (blurField) with the last keys
        // still queued, and they then reached the editor as shortcuts.
        let typed_behind = key.field
            && key.chord == "escape"
            && (!self.queue.is_empty() || self.pending.is_some() || self.waiting_replay.is_some());
        let quit = key.chord == "cmd+q" || (cfg!(not(target_os = "macos")) && key.chord == "ctrl+q");
        let cancel = key.chord == "cmd+." || (cfg!(not(target_os = "macos")) && key.chord == "ctrl+.");
        if (key.chord == "escape" || quit || cancel)
            && !key.up
            && !self.bypass_lane
            && !typed_behind
        {
            if quit {
                return vec![Effect::Dispatch {
                    token: key.token,
                    command: "quit".into(),
                    args: vec![],
                    class: Class::NeverDeclines,
                }];
            }
            let mut lane = Self {
                bindings: self.bindings.clone(),
                bypass_lane: true,
                ..Default::default()
            };
            if cancel {
                lane.bindings.push(Binding {
                    id: "shell.cancel".into(),
                    chord: key.chord.clone(),
                    command: "cancel".into(),
                    args: vec![],
                    priority: i32::MAX,
                    in_fields: true,
                    repeat: false,
                    loose: false,
                });
            }
            let token = key.token;
            let effects = lane.submit(key);
            if lane.pending_token().is_some() || lane.waiting_replay.is_some() {
                self.bypassed.insert(token, Box::new(lane));
            }
            return effects;
        }
        self.queue.push_back(key);
        self.drain()
    }
    fn drain(&mut self) -> Vec<Effect> {
        let mut out = vec![];
        while self.pending.is_none() && self.waiting_replay.is_none() {
            let Some(key) = self.queue.pop_front() else {
                break;
            };
            if key.up || key.chord == POINTER {
                self.waiting_replay = Some(key.token);
                out.push(Effect::Replay(key.token));
                break;
            }
            let mut bindings: Vec<_> = self
                .bindings
                .iter()
                .enumerate()
                .filter(|(_, b)| matches(b, &key))
                .map(|(i, b)| (i, b.clone()))
                .collect();
            bindings.sort_by_key(|(i, b)| {
                (
                    b.priority,
                    b.chord != key.chord,
                    std::cmp::Reverse(parts(&b.chord).0.len()),
                    *i,
                )
            });
            let candidates = bindings.into_iter().map(|(_, b)| b).collect();
            self.pending = Some((key, candidates, 0));
            out.extend(self.advance());
        }
        out
    }
    fn advance(&mut self) -> Vec<Effect> {
        let Some((key, bindings, index)) = self.pending.as_mut() else {
            return vec![];
        };
        if let Some(binding) = bindings.get(*index) {
            let class = class(&binding.command);
            let effect = Effect::Dispatch {
                token: key.token,
                command: binding.command.clone(),
                args: binding.args.clone(),
                class,
            };
            if class == Class::NeverDeclines {
                self.pending = None;
            }
            vec![effect]
        } else {
            let token = key.token;
            self.pending = None;
            self.waiting_replay = Some(token);
            vec![Effect::Replay(token)]
        }
    }
    pub fn resolve(&mut self, token: u64, handled: bool) -> Vec<Effect> {
        if let Some(mut lane) = self.bypassed.remove(&token) {
            let effects = lane.resolve(token, handled);
            if lane.pending_token().is_some() || lane.waiting_replay.is_some() {
                self.bypassed.insert(token, lane);
            }
            return effects;
        }
        let Some((key, bindings, index)) = self.pending.as_mut() else {
            return vec![];
        };
        if key.token != token {
            return vec![];
        }
        // Wait for the transition result, preserving input order, but never
        // turn its refusal into the older loose Cmd+D Duplicate binding.
        let handled = handled || transition_refusal_is_consumed(bindings.get(*index));
        let mut out = vec![];
        if handled {
            self.pending = None;
            out.push(Effect::Consumed(token));
        } else {
            *index += 1;
            out.extend(self.advance());
        }
        out.extend(self.drain());
        out
    }
    /// What the key of `token` offers next, should what it offers now decline.
    pub fn later(&self, token: u64) -> impl Iterator<Item = &str> {
        let lane = self.bypassed.get(&token).map_or(self, |lane| lane);
        let pending = lane.pending.iter().filter(move |(key, ..)| key.token == token);
        pending.flat_map(|(_, bindings, index)| bindings.iter().skip(index + 1)).map(|binding| binding.command.as_str())
    }
    pub fn replayed(&mut self, token: u64) -> Vec<Effect> {
        if let Some(mut lane) = self.bypassed.remove(&token) {
            let effects = lane.replayed(token);
            if lane.pending.is_some() || lane.waiting_replay.is_some() {
                self.bypassed.insert(token, lane);
            }
            return effects;
        }
        if self.waiting_replay == Some(token) {
            self.waiting_replay = None;
            self.drain()
        } else {
            vec![]
        }
    }
    /// Input still waiting its turn: keys queued, a command not yet answered,
    /// or one posted for replay. A press made now joins the queue rather
    /// than act before them (a click after ⌘T acts with the new tool).
    pub fn busy(&self) -> bool {
        !self.queue.is_empty() || self.pending.is_some() || self.waiting_replay.is_some()
    }
    /// A press has been delivered and may have moved the keyboard (a click
    /// that opened a text): the keys queued behind it go where it now is.
    pub fn retarget(&mut self, field: bool) {
        for key in self.queue.iter_mut().filter(|k| k.chord != POINTER) {
            key.field = field;
        }
    }
    /// The keys queued and not yet looked at, in order, taken out (a press
    /// delivered just now opens a text they were typed for).
    pub fn take_queued(&mut self) -> Vec<Key> {
        self.queue.drain(..).collect()
    }
    /// The key posted for replay that has not been reported replayed.
    pub fn waiting_replay(&self) -> Option<u64> {
        self.waiting_replay
    }
    pub fn pending_token(&self) -> Option<u64> {
        self.pending.as_ref().map(|p| p.0.token)
    }
}

/// US physical fallback only for the shifted keys named by W1; ordinary letters
/// keep their layout/IME characters. Native function key codes are layout independent.
pub fn physical_fallback(key: String, code: u16, shift: bool) -> String {
    if let Some(f) = match code {
        122 => Some(1),
        120 => Some(2),
        99 => Some(3),
        118 => Some(4),
        96 => Some(5),
        97 => Some(6),
        98 => Some(7),
        100 => Some(8),
        101 => Some(9),
        109 => Some(10),
        103 => Some(11),
        111 => Some(12),
        _ => None,
    } {
        return format!("f{f}");
    }
    if shift {
        let fallback = match code {
            18 => Some("1"),
            19 => Some("2"),
            20 => Some("3"),
            21 => Some("4"),
            23 => Some("5"),
            22 => Some("6"),
            26 => Some("7"),
            28 => Some("8"),
            25 => Some("9"),
            29 => Some("0"),
            33 => Some("["),
            30 => Some("]"),
            44 => Some("/"),
            // Shift-comma, period, backslash, semicolon and quote name
            // their keys (cmd+shift+, Project Settings, alt+shift+. Slide):
            // AppKit hands over "<", ">", "|", ":" and "\"" otherwise.
            43 => Some(","),
            47 => Some("."),
            42 => Some("\\"),
            41 => Some(";"),
            39 => Some("'"),
            // Shift-` names its key (Fly navigation), not "~".
            50 => Some("`"),
            _ => None,
        };
        if let Some(k) = fallback {
            return k.into();
        }
    }
    key
}

#[cfg(test)]
mod vector_tests {
    use super::*;

    #[test]
    fn vector_panel_shortcuts_yield_to_existing_commands_outside_the_panels() {
        for (chord, first, fallbacks) in [
            (
                "k",
                "vector.panelKeyPath",
                &["vector.keyPath", "shuttleStop", "nextVisibleEvent"][..],
            ),
            ("tab", "vector.stepPoint", &["composition.flowchart"][..]),
            ("escape", "blurField", &["vector.escape", "deselect"][..]),
            ("enter", "text.editSelected", &["vector.enter", "renameLayer"][..]),
            ("alt+left", "vector.jumpKey", &["nudgeKeyframes"][..]),
            ("alt+right", "vector.jumpKey", &["nudgeKeyframes"][..]),
        ] {
            let key = Key {
                token: 1,
                chord: chord.into(),
                field: false,
                repeat: false,
                up: false,
                compat: false,
            };
            for handled in [true, false] {
                let mut resolver = Resolver::new();
                assert!(matches!(resolver.submit(key.clone()).as_slice(),
                    [Effect::Dispatch { command, .. }] if command == first));
                if handled {
                    assert_eq!(resolver.resolve(key.token, true), vec![Effect::Consumed(key.token)]);
                } else {
                    for &fallback in fallbacks {
                        assert!(matches!(resolver.resolve(key.token, false).as_slice(),
                            [Effect::Dispatch { command, .. }] if command == fallback));
                    }
                }
            }
            let field = Resolver::new().submit(Key { field: true, ..key });
            match chord {
                "tab" => assert!(matches!(field.as_slice(),
                    [Effect::Dispatch { command, .. }] if command == "composition.flowchart")),
                "escape" => assert!(matches!(field.as_slice(),
                    [Effect::Dispatch { command, .. }] if command == "blurField")),
                _ => assert_eq!(field, vec![Effect::Replay(1)]),
            }
        }
    }
}
