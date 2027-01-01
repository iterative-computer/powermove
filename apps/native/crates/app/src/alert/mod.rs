//! Every alert the app shows: its copy, its buttons and their keys, and the
//! sheet that answers with the chosen button's action. Closing or aborting a
//! sheet answers `None`, so a dismissed alert never chooses anything.
#[cfg(target_os = "macos")]
mod mac;
#[cfg(target_os = "macos")]
pub use mac::*;
#[cfg(not(target_os = "macos"))]
mod drawn;
#[cfg(not(target_os = "macos"))]
mod view;
#[cfg(not(target_os = "macos"))]
pub use drawn::*;

/// The key that presses a button, besides Return on the default one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    None,
    Escape,
    CommandD,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Button<A> {
    pub label: std::borrow::Cow<'static, str>,
    pub action: A,
    /// Return presses it.
    pub default: bool,
    pub key: Key,
    pub destructive: bool,
}
impl<A> Button<A> {
    pub fn new(label: impl Into<std::borrow::Cow<'static, str>>, action: A) -> Self {
        Self {
            label: label.into(),
            action,
            default: false,
            key: Key::None,
            destructive: false,
        }
    }
    pub fn default(mut self) -> Self {
        self.default = true;
        self
    }
    pub fn cancel(mut self) -> Self {
        self.key = Key::Escape;
        self
    }
    pub fn key(mut self, key: Key) -> Self {
        self.key = key;
        self
    }
    pub fn destructive(mut self) -> Self {
        self.destructive = true;
        self
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Alert<A> {
    pub message: String,
    pub informative: String,
    /// NSAlert order: the first is rightmost.
    pub buttons: Vec<Button<A>>,
    pub critical: bool,
    /// Asks nothing (OK, Show in Finder): closing its window or quitting
    /// dismisses it instead of being refused (`dismiss_notice`).
    pub notice: bool,
}
impl<A> Alert<A> {
    pub fn new(
        message: impl Into<String>,
        informative: impl Into<String>,
        buttons: Vec<Button<A>>,
    ) -> Self {
        Self {
            message: message.into(),
            informative: informative.into(),
            buttons,
            critical: false,
            notice: false,
        }
    }
    pub fn notice(mut self) -> Self {
        self.notice = true;
        self
    }
    pub fn critical(mut self) -> Self {
        self.critical = true;
        self
    }
    #[cfg(test)]
    pub fn labels(&self) -> Vec<&str> {
        self.buttons.iter().map(|b| b.label.as_ref()).collect()
    }
}
fn background_sheet_allowed(app_active: bool, key: bool, shown: bool, attached: bool) -> bool {
    app_active && key && shown && !attached
}

#[cfg(test)]
#[test]
fn window_jumps_only_the_front_window_and_selected_tab_can_show_a_sheet() {
    assert!(background_sheet_allowed(true, true, true, false));
    assert!(!background_sheet_allowed(false, true, true, false));
    assert!(!background_sheet_allowed(true, false, true, false));
    assert!(!background_sheet_allowed(true, true, false, false));
    assert!(!background_sheet_allowed(true, true, true, true));
}

/// The buttons with their keys as every alert answers them (HIG): Return
/// presses the default (the first when none is marked), and Escape the choice
/// that changes nothing: the button marked so, else a lone button, else one
/// titled Cancel (NSAlert's own rule, which setting every key would lose).
fn keyed<A: Clone>(buttons: &[Button<A>]) -> Vec<Button<A>> {
    let mut out = buttons.to_vec();
    if !out.iter().any(|b| b.default)
        && let Some(first) = out.first_mut()
    {
        first.default = true;
    }
    if !out.iter().any(|b| b.key == Key::Escape) {
        let lone = out.len() == 1;
        if let Some(b) = out
            .iter_mut()
            .find(|b| b.key == Key::None && (lone || b.label == "Cancel"))
        {
            b.key = Key::Escape;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    /// E3: every alert answers Return and Escape.
    #[test]
    fn every_alert_answers_return_and_escape() {
        fn escape(b: &[Button<&'static str>]) -> Vec<&'static str> {
            keyed(b)
                .iter()
                .filter(|b| b.key == Key::Escape)
                .map(|b| b.action)
                .collect()
        }
        fn default(b: &[Button<&'static str>]) -> Vec<&'static str> {
            keyed(b)
                .iter()
                .filter(|b| b.default)
                .map(|b| b.action)
                .collect()
        }
        // A lone OK answers both.
        let ok = [Button::new("OK", "ok")];
        assert_eq!((default(&ok), escape(&ok)), (vec!["ok"], vec!["ok"]));
        // A Cancel nobody marked still answers Escape, as NSAlert's would.
        let pair = [Button::new("Quit Anyway", "quit"), Button::new("Cancel", "cancel")];
        assert_eq!((default(&pair), escape(&pair)), (vec!["quit"], vec!["cancel"]));
        // What an alert marks wins; a Cancel that is the default keeps both.
        let marked = [
            Button::new("Cancel", "cancel").default().cancel(),
            Button::new("Delete", "delete").destructive(),
        ];
        assert_eq!((default(&marked), escape(&marked)), (vec!["cancel"], vec!["cancel"]));
        // Never two Escapes or two defaults.
        let both = [Button::new("Later", "later").cancel(), Button::new("Cancel", "c")];
        assert_eq!(escape(&both), vec!["later"]);
    }
}
