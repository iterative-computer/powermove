//! Which look a window shows (`ui-customization.md` §0.5, slice 2).
//!
//! Three paths can ask for a look, and none overwrites another's choice:
//!
//! 1. **The person** (the palette's Theme: …, View ▸ Reset Look to
//!    Powermove): sticky. Only the person changes it again.
//! 2. **An extension** (`themes.activate(id)` in a v4 extension): honoured
//!    unless the person has chosen. Each request acts once per extension
//!    source, so the same source asking again on every launch, rescan or in
//!    another window changes nothing; a newly published source asks anew.
//!    `activate(null)` clears only that extension's own request.
//! 3. **A v1–3 theme** the compat realm activated: the base under any v4
//!    choice. It shows only while nothing is selected, and it can never
//!    replace a v4 choice.
//!
//! The selection is the app preference: `activeTheme` holds the key
//! (`"<extension>:<theme>"`, or [`STOCK`] after a Reset) and
//! `themeRequests` holds who chose it and the requests already acted on.
//! It is global; each window resolves it against its own registered themes
//! ([`Selection::resolve`]). A key whose theme is gone (disabled, removed,
//! undone) resolves as if nothing were selected but stays, so the look comes
//! back with its extension. Undo Extension Change restores folders only:
//! it never changes the selection.
use serde_json::{Value, json};
use std::collections::BTreeMap;

/// The key a person's Reset stores: the built-in Powermove look, with every
/// extension look suppressed (v1–3 themes included).
pub const STOCK: &str = "powermove";
/// Requests remembered per extension; more are dropped oldest-name first.
const MAX_SEEN: usize = 256;

/// Who made the current selection.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum By {
    #[default]
    Extension,
    Person,
}

/// The persisted selection.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Selection {
    /// `"<extension>:<theme>"`, [`STOCK`], or nothing chosen.
    pub theme: Option<String>,
    pub by: By,
    /// Per extension, the last request acted on: `"<theme>@<source>"`
    /// (empty theme for `activate(null)`).
    seen: BTreeMap<String, String>,
}

/// What a window draws with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Effective {
    /// The built-in look.
    Stock,
    /// A v4 theme by its key.
    Theme(String),
    /// The window's active v1–3 theme.
    Compat,
}

impl Selection {
    /// From the two settings. A plain `activeTheme` string with no record
    /// (written by an older app, or a v1 theme id) is an extension's choice,
    /// so it never blocks requests.
    pub fn from_settings(active: Option<&Value>, record: Option<&Value>) -> Self {
        let theme = active
            .and_then(Value::as_str)
            .filter(|k| !k.is_empty() && k.len() <= 300)
            .map(str::to_owned);
        let record = record.filter(|r| r.is_object());
        let by = match record.and_then(|r| r["by"].as_str()) {
            Some("person") if theme.is_some() => By::Person,
            _ => By::Extension,
        };
        let seen = record
            .and_then(|r| r["seen"].as_object())
            .map(|m| {
                m.iter()
                    .filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_owned())))
                    .take(MAX_SEEN)
                    .collect()
            })
            .unwrap_or_default();
        Selection { theme, by, seen }
    }
    /// `(activeTheme, themeRequests)`; `None` removes the setting.
    pub fn to_settings(&self) -> (Option<Value>, Option<Value>) {
        let record = (self.by == By::Person || !self.seen.is_empty()).then(|| {
            json!({
                "by": if self.by == By::Person { "person" } else { "extension" },
                "seen": self.seen,
            })
        });
        (self.theme.clone().map(Value::from), record)
    }
    /// The person chose `theme` (a key), or Reset (`None`): the built-in look
    /// and nothing an extension asks for until the person chooses again.
    pub fn choose(&mut self, theme: Option<&str>) {
        self.theme = Some(theme.unwrap_or(STOCK).to_owned());
        self.by = By::Person;
    }
    /// Whether the person's Reset is in force.
    pub fn is_reset(&self) -> bool {
        self.by == By::Person && self.theme.as_deref() == Some(STOCK)
    }
    /// `themes.activate(theme)` from extension `owner`, whose source is
    /// `source` (its compiled graph's hash). Returns whether the selection
    /// changed. A request is remembered even when the person's choice keeps
    /// it from showing, so it does not act later on its own.
    pub fn request(&mut self, owner: &str, theme: Option<&str>, source: &str) -> bool {
        let print = format!("{}@{source}", theme.unwrap_or_default());
        if self.seen.get(owner) == Some(&print) {
            return false;
        }
        if self.seen.len() >= MAX_SEEN && !self.seen.contains_key(owner) {
            self.seen.pop_first();
        }
        self.seen.insert(owner.to_owned(), print);
        if self.by == By::Person {
            return false;
        }
        let before = self.theme.clone();
        match theme {
            Some(id) => self.theme = Some(format!("{owner}:{id}")),
            None if self.owned_by(owner) => self.theme = None,
            None => {}
        }
        self.theme != before
    }
    /// Whether the selected key belongs to extension `owner`.
    fn owned_by(&self, owner: &str) -> bool {
        self.theme
            .as_deref()
            .and_then(|k| k.strip_prefix(owner))
            .is_some_and(|rest| rest.starts_with(':'))
    }
    /// What a window shows, given whether it has the v4 theme `key`
    /// registered and whether its compat realm has an active v1–3 theme.
    pub fn resolve(&self, registered: impl Fn(&str) -> bool, compat: bool) -> Effective {
        match self.theme.as_deref() {
            Some(STOCK) if self.by == By::Person => Effective::Stock,
            Some(key) if registered(key) => Effective::Theme(key.to_owned()),
            // Nothing chosen, or a theme that is gone: the base.
            _ if compat => Effective::Compat,
            _ => Effective::Stock,
        }
    }
    /// The selected key when its theme is not registered in this window.
    pub fn dangling(&self, registered: impl Fn(&str) -> bool) -> Option<&str> {
        self.theme
            .as_deref()
            .filter(|k| !(*k == STOCK && self.by == By::Person) && !registered(k))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SRC: &str = "h1";

    /// A window: the v4 theme keys registered in it and whether its compat
    /// realm has an active v1–3 theme.
    fn show(s: &Selection, registered: &[&str], compat: bool) -> Effective {
        s.resolve(|k| registered.contains(&k), compat)
    }
    fn theme(key: &str) -> Effective {
        Effective::Theme(key.into())
    }

    enum Step {
        Person(Option<&'static str>),
        Ask(&'static str, Option<&'static str>, &'static str),
    }
    use Step::*;

    /// The precedence table: steps from an empty selection, then what a
    /// window with `a:warm` and `b:cool` registered (and a v1 theme active)
    /// shows.
    #[test]
    fn selection_precedence_table() {
        let all = ["a:warm", "a:cold", "b:cool"];
        let table: Vec<(&str, Vec<Step>, Effective)> = vec![
            ("nothing chosen: the v1 base", vec![], Effective::Compat),
            ("an extension asks", vec![Ask("a", Some("warm"), SRC)], theme("a:warm")),
            ("the later extension wins", vec![Ask("a", Some("warm"), SRC), Ask("b", Some("cool"), SRC)], theme("b:cool")),
            ("the person's choice beats a later request",
                vec![Person(Some("a:warm")), Ask("b", Some("cool"), SRC)], theme("a:warm")),
            ("the person's choice beats an earlier one",
                vec![Ask("b", Some("cool"), SRC), Person(Some("a:warm"))], theme("a:warm")),
            ("Reset beats every extension and the v1 base",
                vec![Ask("a", Some("warm"), SRC), Person(None), Ask("b", Some("cool"), "h2")], Effective::Stock),
            ("Reset, then the person chooses again", vec![Person(None), Person(Some("b:cool"))], theme("b:cool")),
            ("activate(null) clears its own request: the base again",
                vec![Ask("a", Some("warm"), SRC), Ask("a", None, "h2")], Effective::Compat),
            ("activate(null) leaves another extension's request",
                vec![Ask("b", Some("cool"), SRC), Ask("a", None, SRC)], theme("b:cool")),
            ("activate(null) leaves the person's choice of its theme",
                vec![Person(Some("a:warm")), Ask("a", None, SRC)], theme("a:warm")),
            ("an owner prefix is not ownership",
                vec![Ask("b", Some("cool"), SRC), Ask("b:c", None, SRC)], theme("b:cool")),
            ("the same source asking again acts once",
                vec![Ask("a", Some("warm"), SRC), Ask("b", Some("cool"), SRC), Ask("a", Some("warm"), SRC)], theme("b:cool")),
            ("a new source asks anew",
                vec![Ask("a", Some("warm"), SRC), Ask("b", Some("cool"), SRC), Ask("a", Some("warm"), "h2")], theme("a:warm")),
            ("another theme from the same source asks anew",
                vec![Ask("a", Some("warm"), SRC), Ask("a", Some("cold"), SRC)], theme("a:cold")),
        ];
        for (name, steps, want) in table {
            let mut s = Selection::default();
            for step in steps {
                match step {
                    Person(t) => s.choose(t),
                    Ask(owner, t, src) => {
                        s.request(owner, t, src);
                    }
                }
            }
            assert_eq!(show(&s, &all, true), want, "{name}");
        }
    }

    /// A v1–3 theme is the base: it never replaces a v4 choice, and a v4
    /// choice that goes away shows it again. Without one, the base is stock.
    #[test]
    fn a_v1_theme_never_replaces_a_v4_choice() {
        let mut s = Selection::default();
        assert_eq!(show(&s, &[], false), Effective::Stock);
        s.request("a", Some("warm"), SRC);
        assert_eq!(show(&s, &["a:warm"], true), theme("a:warm"), "v1 active underneath");
        assert_eq!(show(&s, &[], true), Effective::Compat, "a:warm disabled: the base");
        assert_eq!(show(&s, &[], false), Effective::Stock);
        assert_eq!(s.dangling(|_| false), Some("a:warm"), "the id stays");
        assert_eq!(show(&s, &["a:warm"], true), theme("a:warm"), "re-enabled: back");
    }

    /// Restart: the selection round-trips through the two settings, and the
    /// extension asking again at launch (same source) changes nothing,
    /// including after a Reset.
    #[test]
    fn restart_keeps_the_choice_and_a_reset() {
        let restart = |s: &Selection| {
            let (active, record) = s.to_settings();
            Selection::from_settings(active.as_ref(), record.as_ref())
        };
        let mut s = Selection::default();
        assert!(s.request("a", Some("warm"), SRC));
        let mut after = restart(&s);
        assert_eq!(after, s);
        assert!(!after.request("a", Some("warm"), SRC), "launch re-asks: no change");
        assert_eq!(show(&after, &["a:warm"], false), theme("a:warm"));
        after.choose(None);
        let mut again = restart(&after);
        assert!(again.is_reset());
        assert!(!again.request("a", Some("warm"), SRC));
        assert!(!again.request("a", Some("warm"), "h2"), "even a new source: the person's Reset stands");
        assert_eq!(show(&again, &["a:warm"], true), Effective::Stock);
        assert_eq!(restart(&Selection::default()).to_settings(), (None, None), "nothing written for the default");
    }

    /// Two windows share the preference and resolve it against their own
    /// themes. Both load the same extension and ask: the second ask is the
    /// same request, so a person's choice made in between in either window
    /// stands.
    #[test]
    fn two_windows_share_one_choice() {
        let mut shared = Selection::default();
        shared.request("a", Some("warm"), SRC); // window 1 loads `a`
        shared.choose(Some("b:cool")); // the person, in window 1
        assert!(!shared.request("a", Some("warm"), SRC), "window 2 loads `a` later");
        assert_eq!(show(&shared, &["a:warm", "b:cool"], false), theme("b:cool"), "window 1");
        assert_eq!(show(&shared, &["a:warm", "b:cool"], true), theme("b:cool"), "window 2");
        // A window where `b` has not registered yet shows its base meanwhile.
        assert_eq!(show(&shared, &["a:warm"], true), Effective::Compat);
        assert_eq!(show(&shared, &["a:warm"], false), Effective::Stock);
    }

    /// Undo Extension Change restores folders, never the selection: undoing a
    /// newly published theme leaves its key dangling (the base shows); a
    /// person's choice made after the publish survives the undo.
    #[test]
    fn undo_restores_folders_not_the_selection() {
        let mut s = Selection::default();
        s.request("new", Some("ink"), SRC); // published with themes.activate
        assert_eq!(show(&s, &["new:ink"], true), theme("new:ink"));
        // Undo removes the folder: nothing registers `new:ink`.
        assert_eq!(show(&s, &[], true), Effective::Compat);
        assert_eq!(s.theme.as_deref(), Some("new:ink"));
        // Redo (republish, the same source): it shows again without asking anew.
        assert!(!s.request("new", Some("ink"), SRC));
        assert_eq!(show(&s, &["new:ink"], true), theme("new:ink"));
        // The person switches looks, then undoes the publish: their choice stays.
        s.choose(Some("b:cool"));
        assert_eq!(show(&s, &["b:cool"], true), theme("b:cool"));
    }

    /// Settings written by older builds and odd values read safely.
    #[test]
    fn settings_read_defensively() {
        let v1 = Value::from("midnight");
        let s = Selection::from_settings(Some(&v1), None);
        assert_eq!((s.theme.as_deref(), s.by), (Some("midnight"), By::Extension));
        assert_eq!(show(&s, &[], true), Effective::Compat, "a v1 id here is not a v4 theme");
        let s = Selection::from_settings(Some(&json!(3)), Some(&json!({"by":"person","seen":{"a":1}})));
        assert_eq!(s, Selection::default(), "no key: nobody chose");
        let s = Selection::from_settings(Some(&json!("powermove")), Some(&json!({"by":"person"})));
        assert!(s.is_reset());
        let s = Selection::from_settings(Some(&json!("powermove")), None);
        assert!(!s.is_reset(), "only the person's record makes a Reset");
        assert_eq!(show(&s, &[], true), Effective::Compat);
    }
}
