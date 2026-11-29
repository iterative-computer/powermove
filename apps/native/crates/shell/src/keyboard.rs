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
fn split_chord(chord: &str) -> (&str, &str) {
    // A literal plus is represented by a trailing + (cmd+shift++).
    let split = if chord.ends_with("++") {
        chord.len() - 1
    } else {
        chord.rfind('+').map_or(0, |i| i + 1)
    };
    (&chord[..split], &chord[split..])
}

fn parts(chord: &str) -> (BTreeSet<&str>, &str) {
    let (mods, key) = split_chord(chord);
    (mods.split('+').filter(|m| !m.is_empty()).collect(), key)
}

const PRIMARY: u8 = 1;
const ALT: u8 = 1 << 1;
const SHIFT: u8 = 1 << 2;
const CMD: u8 = 1 << 3;
const CTRL: u8 = 1 << 4;

/// The ordinary modifier chords, as bitsets. Command and Control stay distinct
/// in `raw` (for the resolver's specificity tie-break) and share `PRIMARY` in
/// `semantic` (for a loose alias). `None` is the compatibility fallback for a
/// hand-written chord using a modifier outside the shell's vocabulary.
fn fast_parts(chord: &str) -> Option<(u8, u8, &str)> {
    let (mods, key) = split_chord(chord);
    let mut raw = 0u8;
    for modifier in mods.split('+').filter(|m| !m.is_empty()) {
        raw |= match modifier {
            "cmd" => CMD,
            "ctrl" => CTRL,
            "alt" => ALT,
            "shift" => SHIFT,
            _ => return None,
        };
    }
    let semantic = (raw & (ALT | SHIFT)) | if raw & (CMD | CTRL) != 0 { PRIMARY } else { 0 };
    Some((raw, semantic, key))
}

fn modifier_count(chord: &str) -> usize {
    fast_parts(chord).map_or_else(
        || parts(chord).0.len(),
        |(raw, ..)| raw.count_ones() as usize,
    )
}

fn matches_with_key_parts(binding: &Binding, key: &Key, key_parts: Option<(u8, u8, &str)>) -> bool {
    if key.field && !binding.in_fields || key.repeat && !binding.repeat {
        return false;
    }
    if binding.chord == key.chord {
        return true;
    }
    if !binding.loose {
        return false;
    }
    if let (Some((_, bm, bk)), Some((_, km, kk))) = (fast_parts(&binding.chord), key_parts) {
        return bk == kk && (bm & !km) == 0;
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

fn matches(binding: &Binding, key: &Key) -> bool {
    matches_with_key_parts(binding, key, fast_parts(&key.chord))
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
        if matches!(key.chord.as_str(), "escape" | "cmd+." | "cmd+q")
            && !key.up
            && !self.bypass_lane
            && !typed_behind
        {
            if key.chord == "cmd+q" {
                return vec![Effect::Dispatch {
                    token: key.token,
                    command: "quit".into(),
                    args: vec![],
                    class: Class::NeverDeclines,
                }];
            }
            // The lane is only ever asked to resolve this one key. Keep just
            // its matching rows (in table order) rather than cloning the
            // whole keymap, arguments included, for every Escape or Cmd+.
            // Once `submit` runs, the candidates themselves are frozen in the
            // lane's pending decision exactly as they are after a full-table
            // scan, so a later keymap edit cannot reach it either way.
            let key_parts = fast_parts(&key.chord);
            let mut lane = Self {
                bindings: self
                    .bindings
                    .iter()
                    .filter(|b| matches_with_key_parts(b, &key, key_parts))
                    .cloned()
                    .collect(),
                bypass_lane: true,
                ..Default::default()
            };
            if key.chord == "cmd+." {
                lane.bindings.push(Binding {
                    id: "shell.cancel".into(),
                    chord: "cmd+.".into(),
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
            let key_parts = fast_parts(&key.chord);
            let mut bindings: Vec<_> = self
                .bindings
                .iter()
                .enumerate()
                .filter(|(_, b)| matches_with_key_parts(b, &key, key_parts))
                .map(|(i, b)| (i, b.clone()))
                .collect();
            bindings.sort_by_key(|(i, b)| {
                (
                    b.priority,
                    b.chord != key.chord,
                    std::cmp::Reverse(modifier_count(&b.chord)),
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
mod tests {
    use super::*;

    fn loose(chord: &str) -> Binding {
        Binding {
            id: format!("test.{chord}"),
            chord: chord.into(),
            command: "test".into(),
            args: vec![],
            priority: 0,
            in_fields: true,
            repeat: true,
            loose: true,
        }
    }

    fn press(chord: &str) -> Key {
        Key {
            token: 1,
            chord: chord.into(),
            field: false,
            repeat: false,
            up: false,
            compat: false,
        }
    }

    #[test]
    fn loose_modifier_matching_is_exactly_the_legacy_semantics() {
        // Command and Control are interchangeable only as a loose chord's
        // primary modifier, and every modifier in the binding must be down.
        assert!(matches(&loose("ctrl+shift+z"), &press("cmd+shift+z")));
        assert!(matches(&loose("cmd+z"), &press("ctrl+z")));
        assert!(!matches(&loose("ctrl+shift+z"), &press("cmd+z")));
        assert!(
            matches(&loose("ctrl+z"), &press("ctrl+shift+z")),
            "loose permits extra modifiers"
        );
        assert!(!matches(&loose("ctrl+z"), &press("ctrl+x")));
        // The literal-plus spelling still splits at its final plus.
        assert!(matches(&loose("ctrl+shift++"), &press("cmd+shift++")));
        // Unknown hand-written modifiers use the legacy set path rather than
        // being silently discarded.
        assert!(matches(&loose("hyper+cmd+a"), &press("hyper+ctrl+a")));
        assert!(!matches(&loose("hyper+cmd+a"), &press("ctrl+a")));
        // Specificity counts unique raw modifiers, as the resolver ordering has.
        assert_eq!(modifier_count("cmd+ctrl+alt+shift+a"), 4);
        assert_eq!(modifier_count("cmd+cmd+shift+a"), 2);
    }

    /// The allocating implementation this file used before the input-path
    /// optimization, retained inside the benchmark so before/after numbers are
    /// measured by the same build on the same host.
    fn legacy_matches(binding: &Binding, key: &Key) -> bool {
        use std::collections::BTreeSet;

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

    /// Explicit microbenchmark for the per-key candidate scan. It is ignored
    /// in ordinary runs because wall time is host dependent; run it with
    /// `cargo test -p pm-shell keyboard_match_scan -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn keyboard_match_scan() {
        let bindings = shipped();
        let key = press("ctrl+shift+z");
        fn scan_legacy(bindings: &[Binding], key: &Key) -> (std::time::Duration, usize) {
            for binding in bindings {
                std::hint::black_box(legacy_matches(binding, key));
            }
            let started = std::time::Instant::now();
            let mut matched = 0usize;
            for _ in 0..2_000 {
                for binding in bindings {
                    matched += usize::from(legacy_matches(
                        std::hint::black_box(binding),
                        std::hint::black_box(key),
                    ));
                }
            }
            (started.elapsed(), matched)
        }
        fn scan_current(bindings: &[Binding], key: &Key) -> (std::time::Duration, usize) {
            for binding in bindings {
                std::hint::black_box(matches(binding, key));
            }
            let started = std::time::Instant::now();
            let key_parts = fast_parts(&key.chord);
            let mut matched = 0usize;
            for _ in 0..2_000 {
                for binding in bindings {
                    matched += usize::from(matches_with_key_parts(
                        std::hint::black_box(binding),
                        std::hint::black_box(key),
                        key_parts,
                    ));
                }
            }
            (started.elapsed(), matched)
        }
        let mut legacy = Vec::new();
        let mut current = Vec::new();
        let mut matched = [0, 0];
        for round in 0..4 {
            let first_legacy = round % 2 == 0;
            for is_legacy in [first_legacy, !first_legacy] {
                let (time, count) = if is_legacy {
                    scan_legacy(&bindings, &key)
                } else {
                    scan_current(&bindings, &key)
                };
                matched[usize::from(is_legacy)] = count;
                if is_legacy {
                    legacy.push(time);
                } else {
                    current.push(time);
                }
            }
        }
        assert_eq!(
            matched[0], matched[1],
            "same candidates as the legacy matcher"
        );
        let legacy = legacy.into_iter().min().unwrap();
        let current = current.into_iter().min().unwrap();
        eprintln!(
            "keyboard_match_scan: legacy {legacy:?}, current {current:?} ({}x) for 2,000 scans of {} bindings",
            legacy.as_secs_f64() / current.as_secs_f64(),
            bindings.len()
        );
    }
}
