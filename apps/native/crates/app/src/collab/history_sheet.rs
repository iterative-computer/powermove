//! Project History: a project's versions newest first, who made each and
//! when, and going back to one. An extension's versions in this project read
//! the same way. What is listed, and what going back does, is
//! [`super::history`]'s; this lays it out and asks before it happens.
use super::{form::Form, person::At};
use crate::dialogs::sheet_layout::native::Sheet;
use gpui::App;
#[cfg(target_os = "macos")]
use objc2::{MainThreadMarker, MainThreadOnly};
#[cfg(target_os = "macos")]
use objc2_app_kit::{NSButton, NSPopUpButton};
#[cfg(target_os = "macos")]
use objc2_foundation::{NSRect, NSString};
use std::rc::Rc;

/// One version as it is read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub id: String,
    /// Seconds since 1970, or 0 when nothing says when.
    pub at: i64,
    pub by: String,
    /// What it was, when it was more than a save.
    pub what: String,
    /// What the project is now.
    pub now: bool,
}
/// Whose versions a sheet lists.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Listed {
    pub title: String,
    /// A line under the title.
    pub text: String,
    pub entries: Vec<Entry>,
    /// There are older ones than these.
    pub older: bool,
    /// The buttons of its versions.
    pub back: &'static str,
    /// Whose versions can be listed, by name, and which of them these are.
    pub of: Vec<String>,
    pub whose: usize,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Chosen {
    /// Go back to this one.
    Version(String),
    /// List more.
    Older,
    /// List another's ([`Listed::of`]).
    Of(usize),
}

/// "14:02" and the day it is under: "Today", "Yesterday", "Dec 3", as this
/// Mac writes them.
#[cfg(target_os = "macos")]
pub(super) fn when(at: i64) -> (String, String) {
    use objc2_foundation::{NSDate, NSDateFormatter, NSDateFormatterStyle};
    let date = NSDate::dateWithTimeIntervalSince1970(at as f64);
    let time = NSDateFormatter::new();
    time.setDateStyle(NSDateFormatterStyle::NoStyle);
    time.setTimeStyle(NSDateFormatterStyle::ShortStyle);
    let day = NSDateFormatter::new();
    day.setDateStyle(NSDateFormatterStyle::MediumStyle);
    day.setTimeStyle(NSDateFormatterStyle::NoStyle);
    day.setDoesRelativeDateFormatting(true);
    (time.stringFromDate(&date).to_string(), day.stringFromDate(&date).to_string())
}
#[cfg(target_os = "linux")]
pub(super) fn when(at: i64) -> (String, String) {
    use crate::platform::{Date, date};
    (date(Date::Clock, at), date(Date::RelativeDay, at))
}
/// A version's quiet line, as Settings › Extensions › History writes one.
fn meta(entry: &Entry) -> String {
    let current = if entry.now { "Current" } else { "" };
    let parts = [entry.by.as_str(), entry.what.as_str(), current];
    parts.into_iter().filter(|p| !p.is_empty()).collect::<Vec<_>>().join(" · ")
}
#[cfg(target_os = "macos")]
fn button(title: &str, mtm: MainThreadMarker) -> objc2::rc::Retained<objc2_app_kit::NSControl> {
    let title = NSString::from_str(title);
    unsafe { NSButton::buttonWithTitle_target_action(&title, None, None, mtm) }.into_super()
}
#[cfg(target_os = "macos")]
fn sheet(listed: &Listed, tokens: &pm_design::Tokens) -> Sheet {
    let mtm = MainThreadMarker::new().expect("sheets are made on the main thread");
    let (body, c) = (tokens.typography.body.into(), &tokens.colors);
    let mut sheet = Sheet::new(&listed.title, tokens, false, mtm);
    if !listed.text.is_empty() {
        sheet.line(&listed.text, body, c.secondary);
    }
    if listed.of.len() > 1 {
        let of = NSPopUpButton::initWithFrame_pullsDown(NSPopUpButton::alloc(mtm), NSRect::ZERO, false);
        for name in &listed.of {
            of.addItemWithTitle(&NSString::from_str(name));
        }
        of.selectItemAtIndex(listed.whose as isize);
        sheet.control("of", "Versions Of", of.into_super().into_super());
    }
    sheet.scroll_from_here();
    let mut under = String::new();
    for entry in &listed.entries {
        // Without a time it is under the day of the one above, and read by
        // what it was.
        let (time, day) = match entry.at {
            0 => (entry.what.clone(), under.clone()),
            at => when(at),
        };
        if day != under {
            sheet.heading(&day);
            under = day;
        }
        if entry.now {
            sheet.fact(&time, "");
        } else {
            sheet.control(&format!("version:{}", entry.id), &time, button(listed.back, mtm));
        }
        let line = meta(entry);
        if entry.at != 0 {
            sheet.note(&line, &line, c.muted);
        }
    }
    if listed.older {
        sheet.control("older", "Earlier Versions", button("Show", mtm));
    }
    sheet.button("cancel", "Done", true, true, true);
    sheet.footer(&["cancel"], None);
    sheet
}
/// The list isn't drawn off the Mac yet.
#[cfg(not(target_os = "macos"))]
pub fn open(_: &Listed, _: &At, _: &mut App, _: impl FnOnce(Chosen, &mut App) + 'static) {}
/// Shows `listed` on `at`. `chosen` gets what is pressed; the sheet is gone by
/// then, except for Done, which says nothing.
#[cfg(target_os = "macos")]
pub fn open(
    listed: &Listed,
    at: &At,
    cx: &mut App,
    chosen: impl FnOnce(Chosen, &mut App) + 'static,
) {
    let parts = (sheet(listed, &at.tokens), Default::default());
    let mut chosen = Some(chosen);
    Form::present(parts, &at.window, None, &at.tokens, cx, move |form: &Rc<Form>, action, cx| {
        let what = match action {
            "older" => Chosen::Older,
            "of" => Chosen::Of(form.open.popup("of").unwrap_or_default()),
            other => match other.strip_prefix("version:") {
                Some(id) => Chosen::Version(id.to_owned()),
                None => return,
            },
        };
        form.close();
        if let Some(chosen) = chosen.take() {
            chosen(what, cx);
        }
    });
}

/// What going back to a version of the project would do, to be said first.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Back {
    pub at: i64,
    /// What can't be as it was, a sentence each.
    pub inexact: Vec<String>,
    /// Extensions that were at another version then.
    pub extensions: Vec<String>,
}
#[cfg(target_os = "macos")]
fn back_sheet(back: &Back, tokens: &pm_design::Tokens) -> Sheet {
    let mtm = MainThreadMarker::new().expect("sheets are made on the main thread");
    let (body, c) = (tokens.typography.body.into(), &tokens.colors);
    let (time, day) = when(back.at);
    let mut sheet = Sheet::new("Restore This Version", tokens, false, mtm);
    let text = format!(
        "The project goes back to how it was on {day} at {time}, in one step you can undo. The versions since stay in its history."
    );
    // "Today" reads as a day, not as "on Today".
    let text = match day.chars().any(|c| c.is_ascii_digit()) {
        true => text,
        false => text.replacen(&format!("on {day} at {time}"), &format!("{} at {time}", day.to_lowercase()), 1),
    };
    sheet.line(&text, body, c.secondary);
    if !back.extensions.is_empty() {
        sheet.toggle("extensions", "Also Use the Extensions From Then", false, true);
        let names: Vec<&str> = back.extensions.iter().map(String::as_str).collect();
        let (names, were) = match names.len() {
            1 => (names[0].to_owned(), "was"),
            2..=4 => (super::share_sheet::listed(&names), "were"),
            n => (format!("{n} extensions"), "were"),
        };
        let note = format!(
            "{names} {were} different then. Only this project goes back to it, until you choose Use the Newest in Settings › Mods & Extensions."
        );
        sheet.note(&note, &note, c.muted);
    }
    if !back.inexact.is_empty() {
        sheet.scroll_from_here();
        sheet.heading("What Won’t Be the Same");
        for line in &back.inexact {
            sheet.fact(line, "");
        }
    }
    sheet.button("cancel", "Cancel", true, false, true);
    sheet.button("apply", "Restore", true, true, false);
    sheet.footer(&["cancel", "apply"], None);
    sheet
}
/// Nobody can say yes off the Mac yet.
#[cfg(not(target_os = "macos"))]
pub fn ask(_: &Back, _: &At, _: &mut App, _: impl FnOnce(bool, &mut App) + 'static) {}
/// Asks before the project goes back. `yes` gets whether its extensions from
/// then come too.
#[cfg(target_os = "macos")]
pub fn ask(back: &Back, at: &At, cx: &mut App, yes: impl FnOnce(bool, &mut App) + 'static) {
    let parts = (back_sheet(back, &at.tokens), Default::default());
    let mut yes = Some(yes);
    Form::present(parts, &at.window, None, &at.tokens, cx, move |form: &Rc<Form>, action, cx| {
        if action != "apply" {
            return;
        }
        let extensions = form.open.on("extensions");
        form.close();
        if let Some(yes) = yes.take() {
            yes(extensions, cx);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_version_says_who_made_it_and_what_it_was() {
        let entry = |what: &str, now| Entry { id: "a".into(), at: 0, by: "Kit".into(), what: what.into(), now };
        assert_eq!(meta(&entry("", false)), "Kit");
        assert_eq!(meta(&entry("Pulled 3 changes", true)), "Kit · Pulled 3 changes · Current");
    }
    #[test]
    fn a_day_reads_from_here() {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64;
        let (_, today) = when(now);
        let (_, long_ago) = when(86_400 * 400);
        assert!(!today.chars().any(|c| c.is_ascii_digit()), "{today}");
        assert!(long_ago.chars().any(|c| c.is_ascii_digit()), "{long_ago}");
    }
}
