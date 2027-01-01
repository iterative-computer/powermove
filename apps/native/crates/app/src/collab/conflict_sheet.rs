//! What two people, or one on two Macs, changed at once: by layer and property, with both values,
//! kept as mine or theirs, or handed to the agent. What didn't clash is
//! merged already.
use super::{form::Form, person::At, share_sheet::listed};
use crate::dialogs::sheet_layout::native::Sheet;
use gpui::App;
#[cfg(target_os = "macos")]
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
    /// One side's gap, where it is asked whether what the other added after
    /// it moves too: choosing that side moves it.
    pub gap: Option<Gap>,
}
/// Closed where `by` is less than nothing; seconds.
#[derive(Clone, Debug, PartialEq)]
pub struct Gap {
    pub side: Side,
    pub at: f64,
    pub by: f64,
    pub gaps: usize,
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
#[derive(Debug)]
pub struct Between {
    text: String,
    keep: [String; 2],
    sides: [String; 2],
    /// Each, at the start of a sentence and inside one.
    called: [[String; 2]; 2],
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
        let other = match who {
            [one] => [one.clone(), one.clone()],
            _ => ["They".into(), "they".into()],
        };
        Self {
            text: format!("{both} changed the same things. Choose what to keep. Everything else is merged."),
            keep: ["Keep Mine", "Keep Theirs"].map(Into::into),
            sides: ["Mine".into(), theirs],
            called: [["You".into(), "you".into()], other],
            finish: "Finish Pull",
        }
    }
    /// Two branches, the one that is merged into first.
    pub fn branches(names: &[String; 2]) -> Self {
        let [into, from] = names;
        Self {
            text: format!("“{into}” and “{from}” changed the same things. Choose what to keep. Everything else is merged."),
            keep: names.each_ref().map(|name| {
                // It stands in a button.
                let short = name.char_indices().nth(16).map(|(end, _)| format!("{}…", name[..end].trim_end()));
                format!("Keep {}", short.as_ref().unwrap_or(name))
            }),
            sides: names.clone(),
            called: names.each_ref().map(|name| [name.clone(), name.clone()]),
            finish: "Finish Merge",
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
            keep: ["Keep This Mac’s", "Keep the Other"].map(Into::into),
            sides: ["This Mac".into(), "The other".into()],
            called: [["You".into(), "you".into()], ["They".into(), "they".into()]],
            finish: "Finish",
        }
    }
    pub(super) fn about(&self, gap: &Gap) -> String {
        let number = |n: f64| said(&n.into());
        let [mine, theirs] = &self.called;
        let ([who, _], [_, other]) = match gap.side {
            Side::Mine => (mine, theirs),
            Side::Theirs => (theirs, mine),
        };
        let did = if gap.by < 0. { "closed" } else { "opened" };
        let (at, by) = (number(gap.at), number(gap.by.abs()));
        if gap.gaps > 1 {
            let gaps = gap.gaps;
            return format!("{who} {did} {gaps} gaps from {at} s on, {by} s in all. Move what {other} added after them too?");
        }
        let an = matches!(by.split('.').next(), Some("11" | "18")) || by.starts_with('8');
        let a = if an { "an" } else { "a" };
        format!("{who} {did} {a} {by}-second gap at {at} s. Move what {other} added after it too?")
    }
}
#[cfg(target_os = "macos")]
fn sheet(clashes: &[Clash], between: &Between, tokens: &pm_design::Tokens) -> Sheet {
    let mtm = MainThreadMarker::new().expect("sheets are made on the main thread");
    let c = &tokens.colors;
    let ([mine, theirs], keep) = (&between.sides, between.keep.each_ref().map(String::as_str));
    let title = counted(clashes.len(), "Conflict");
    let mut sheet = Sheet::new(&title, tokens, true, mtm);
    sheet.line(&between.text, tokens.typography.body.into(), c.secondary);
    if clashes.iter().filter(|c| c.gap.is_none()).count() >= MANY {
        sheet.choice(ALL, "All of Them", &keep);
    }
    sheet.scroll_from_here();
    let mut place = "";
    for (index, clash) in clashes.iter().enumerate() {
        if index == 0 || clash.place != place {
            place = &clash.place;
            sheet.heading(place);
        }
        if let Some(gap) = &clash.gap {
            sheet.choice(&row(index), &clash.what, &["Move", "Leave"]);
            let about = between.about(gap);
            sheet.note(&about, &about, c.muted);
            continue;
        }
        sheet.choice(&row(index), &clash.what, &keep);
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
    let chosen = clashes.iter().all(|c| c.gap.is_some());
    sheet.button("apply", between.finish, chosen, true, false);
    sheet.footer(&["cancel", "apply"], Some("agent"));
    sheet
}
/// Nothing asks this off the Mac yet, so nothing is settled.
#[cfg(not(target_os = "macos"))]
pub fn open(
    _: Vec<Clash>,
    _: &Between,
    _: &At,
    cx: &mut App,
    settled: impl FnOnce(Settled, &mut App) + 'static,
) {
    cx.defer(|cx| settled(Settled::NotNow, cx));
}
/// Asks about `clashes`.
#[cfg(target_os = "macos")]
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
    let gaps: Vec<usize> = (0..clashes.len()).filter(|i| clashes[*i].gap.is_some()).collect();
    let form = Form::present(parts, &at.window, None, &at.tokens, cx, move |form: &Rc<Form>, action, cx| {
        let open = &form.open;
        let answer = match action {
            ALL => {
                if let Some(side) = open.chosen(ALL) {
                    let sides = (0..clashes.len()).filter(|i| clashes[*i].gap.is_none());
                    sides.for_each(|i| open.choose(&row(i), side));
                    open.enable("apply", true);
                }
                return;
            }
            "agent" => Settled::AskTheAgent,
            "cancel" => Settled::NotNow,
            "apply" => {
                let side = |index: usize| match (open.chosen(&row(index)), &clashes[index].gap) {
                    (Some(1), Some(gap)) if gap.side == Side::Theirs => Side::Mine,
                    (Some(1), _) => Side::Theirs,
                    (_, Some(gap)) => gap.side,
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
    gaps.into_iter().for_each(|i| form.open.choose(&row(i), 0));
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn a_gap_is_asked_about_as_what_someone_did() {
        let gap = |side, by| Gap { side, at: 4., by, gaps: 1 };
        let alice = Between::people(&["Alice".into()]);
        assert_eq!(
            alice.about(&gap(Side::Theirs, -2.)),
            "Alice closed a 2-second gap at 4 s. Move what you added after it too?"
        );
        assert_eq!(
            alice.about(&gap(Side::Mine, 8.5)),
            "You opened an 8.5-second gap at 4 s. Move what Alice added after it too?"
        );
        assert_eq!(
            Between::people(&[]).about(&Gap { gaps: 3, ..gap(Side::Theirs, -1.5) }),
            "They closed 3 gaps from 4 s on, 1.5 s in all. Move what you added after them too?"
        );
    }
    #[test]
    fn a_merge_is_asked_about_as_between_its_branches() {
        let merge = Between::branches(&["Main".into(), "Blue Hour".into()]);
        assert!(merge.text.starts_with("“Main” and “Blue Hour” changed the same things."));
        assert_eq!(merge.keep, ["Keep Main", "Keep Blue Hour"]);
        assert_eq!((merge.sides[1].as_str(), merge.finish), ("Blue Hour", "Finish Merge"));
        let gap = Gap { side: Side::Theirs, at: 4., by: -2., gaps: 1 };
        assert_eq!(merge.about(&gap), "Blue Hour closed a 2-second gap at 4 s. Move what Main added after it too?");
        let long = Between::branches(&["Main".into(), "Titles for the long version".into()]);
        assert_eq!(long.keep[1], "Keep Titles for the l…");
    }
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
