//! What two people, or one on two Macs, changed at once: by layer and property, with both values,
//! kept as mine or theirs, or handed to the agent. What didn't clash is
//! merged already.
use super::{form::Form, person::At, share_sheet::listed};
use crate::dialogs::sheet_layout::native::Sheet;
use gpui::App;
use objc2::MainThreadMarker;
use std::{collections::BTreeMap, rc::Rc};

/// Which answer a clash's choice becomes.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Key {
    /// A value, layer, keyframe or order in the project, by its id.
    Project(String),
    /// A file of an extension's.
    Extension(String),
    Font(String),
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Mine,
    Theirs,
}
#[derive(Clone, Debug, PartialEq)]
pub struct Clash {
    /// More than one for the axes of one value.
    pub keys: Vec<Key>,
    /// The layer and its composition, or the extension.
    pub place: String,
    pub what: String,
    pub mine: String,
    pub theirs: String,
}
pub type Choices = BTreeMap<Key, Side>;
#[derive(Clone, Debug, PartialEq)]
pub enum Settled {
    Choices(Choices),
    AskTheAgent,
    /// Later: the pull waits, and the titlebar says so.
    NotNow,
}

/// The colour `#FF8800` is.
fn colour(text: &str) -> Option<u32> {
    let hex = text.strip_prefix('#').filter(|hex| hex.len() == 6)?;
    u32::from_str_radix(hex, 16).ok()
}
/// A value as a person reads it: `48`, `On`, `#FF8800`, `3 keyframes`.
pub fn said(value: &serde_json::Value) -> String {
    use serde_json::Value as V;
    match value {
        V::Null => "None".into(),
        V::Bool(on) => if *on { "On" } else { "Off" }.into(),
        V::Number(n) => match n.as_f64() {
            Some(n) => {
                let n = (n * 100.).round() / 100.;
                // Never `-0`.
                format!("{}", if n == 0. { 0. } else { n })
            }
            None => n.to_string(),
        },
        V::String(s) if s.trim().is_empty() => "Empty".into(),
        V::String(s) => one_line(s),
        V::Array(items) if items.is_empty() => "Nothing".into(),
        V::Array(items) if items.len() <= 4 && items.iter().all(V::is_number) => {
            items.iter().map(said).collect::<Vec<_>>().join(", ")
        }
        V::Array(items) => counted(items.len(), "item"),
        V::Object(of) => {
            let keys = of.get("kf").and_then(V::as_array).map_or(0, Vec::len);
            if of.get("expr").and_then(V::as_str).is_some_and(|e| !e.is_empty()) {
                "An expression".into()
            } else if keys > 0 {
                counted(keys, "keyframe")
            } else if let Some(v) = of.get("v") {
                said(v)
            } else if let Some(V::String(name)) = of.get("name") {
                one_line(name)
            } else {
                "Changed".into()
            }
        }
    }
}
pub(super) fn counted(n: usize, what: &str) -> String {
    format!("{n} {what}{}", if n == 1 { "" } else { "s" })
}
/// The start of a text, on one line.
fn one_line(text: &str) -> String {
    const LONGEST: usize = 60;
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    match line.char_indices().nth(LONGEST) {
        Some((end, _)) => format!("{}…", line[..end].trim_end()),
        None => line,
    }
}

const ALL: &str = "all";
/// From this many on, one choice for all of them stands on top.
const MANY: usize = 4;
fn row(index: usize) -> String {
    format!("clash:{index}")
}
/// Whose the two sides are, and how the sheet says so.
pub struct Between {
    text: String,
    keep: [&'static str; 2],
    sides: [String; 2],
    finish: &'static str,
}
impl Between {
    /// The person and `who`, by name; none for someone nobody can name.
    pub fn people(who: &[String]) -> Self {
        let both = match who {
            [] => "You and someone else".to_owned(),
            [one] => format!("You and {one}"),
            some => format!("You, {}", listed(some)),
        };
        // "Kit’s", but never "Sam and Ada’s".
        let theirs = match who {
            [one] => super::whose(one),
            _ => "Theirs".to_owned(),
        };
        Self {
            text: format!("{both} changed the same things. Choose what to keep. Everything else is merged."),
            keep: ["Keep Mine", "Keep Theirs"],
            sides: ["Mine".into(), theirs],
            finish: "Finish Pull",
        }
    }
    /// The person and whoever made the version they take.
    pub fn taking(who: &str) -> Self {
        Self { finish: "Finish", ..Self::people(&[who.to_owned()]) }
    }
    /// The person's own two Macs.
    pub fn macs() -> Self {
        Self {
            text: "These changed on this Mac and on another one. Choose what to keep. Everything else is merged.".into(),
            keep: ["Keep This Mac’s", "Keep the Other"],
            sides: ["This Mac".into(), "The other".into()],
            finish: "Finish",
        }
    }
}
fn sheet(clashes: &[Clash], between: &Between, tokens: &pm_design::Tokens) -> Sheet {
    let mtm = MainThreadMarker::new().expect("sheets are made on the main thread");
    let c = &tokens.colors;
    let title = counted(clashes.len(), "Conflict");
    let mut sheet = Sheet::new(&title, tokens, true, mtm);
    sheet.line(&between.text, tokens.typography.body.into(), c.secondary);
    if clashes.len() >= MANY {
        sheet.choice(ALL, "All of Them", &between.keep);
    }
    sheet.scroll_from_here();
    let [mine, theirs] = &between.sides;
    let mut place = "";
    for (index, clash) in clashes.iter().enumerate() {
        if index == 0 || clash.place != place {
            place = &clash.place;
            sheet.heading(place);
        }
        sheet.choice(&row(index), &clash.what, &between.keep);
        for (whose, value) in [(mine, &clash.mine), (theirs, &clash.theirs)] {
            match colour(value) {
                Some(rgb) => sheet.colour_note(&format!("{whose}: "), rgb, value, c.muted),
                None => {
                    let note = format!("{whose}: {value}");
                    sheet.note(&note, &note, c.muted);
                }
            }
        }
    }
    sheet.button("agent", "Ask the Agent", true, false, false);
    sheet.button("cancel", "Not Now", true, false, true);
    sheet.button("apply", between.finish, false, true, false);
    sheet.footer(&["cancel", "apply"], Some("agent"));
    sheet
}
/// Asks about `clashes`.
pub fn open(
    mut clashes: Vec<Clash>,
    between: &Between,
    at: &At,
    cx: &mut App,
    settled: impl FnOnce(Settled, &mut App) + 'static,
) {
    // One layer's under one heading.
    clashes.sort_by(|a, b| a.place.cmp(&b.place));
    let mut settled = Some(settled);
    let parts = (sheet(&clashes, between, &at.tokens), Default::default());
    Form::present(parts, &at.window, None, &at.tokens, cx, move |form: &Rc<Form>, action, cx| {
        let open = &form.open;
        let answer = match action {
            ALL => {
                if let Some(side) = open.chosen(ALL) {
                    (0..clashes.len()).for_each(|i| open.choose(&row(i), side));
                    open.enable("apply", true);
                }
                return;
            }
            "agent" => Settled::AskTheAgent,
            "cancel" => Settled::NotNow,
            "apply" => {
                let side = |index| match open.chosen(&row(index)) {
                    Some(1) => Side::Theirs,
                    _ => Side::Mine,
                };
                let each = clashes.iter().enumerate();
                let keys = each.flat_map(|(i, c)| c.keys.iter().map(move |key| (key.clone(), side(i))));
                Settled::Choices(keys.collect())
            }
            _ => {
                let every = (0..clashes.len()).all(|i| open.chosen(&row(i)).is_some());
                return open.enable("apply", every);
            }
        };
        form.close();
        if let Some(settled) = settled.take() {
            settled(answer, cx);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn a_value_reads_as_the_app_shows_it() {
        for (value, text) in [
            (json!(48.0), "48"),
            (json!(-0.001), "0"),
            (json!(960.717), "960.72"),
            (json!({"v": 50, "kf": [], "expr": null}), "50"),
            (json!({"v": 50, "kf": [{"t": 0}, {"t": 1}], "expr": null}), "2 keyframes"),
            (json!({"v": 50, "kf": [], "expr": "time * 2"}), "An expression"),
            (json!("#FF8800"), "#FF8800"),
            (json!("Two\n lines"), "Two lines"),
            (json!(""), "Empty"),
            (json!([1920, 1080]), "1920, 1080"),
            (json!(["a", "b"]), "2 items"),
            (json!(true), "On"),
            (json!(null), "None"),
        ] {
            assert_eq!(said(&value), text, "{value}");
        }
        assert!(said(&json!("word ".repeat(40))).ends_with('…'));
    }
}
