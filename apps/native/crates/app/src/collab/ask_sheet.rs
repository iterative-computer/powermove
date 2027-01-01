//! A question a push or a pull stopped at: what it is about, what can be
//! said to it, and the buttons that say so. What each question reads is
//! [`super::asking`]'s; this lays any of them out.
use super::{form::Form, person::At};
use crate::dialogs::sheet_layout::native::Sheet;
use gpui::App;
#[cfg(target_os = "macos")]
use objc2::MainThreadMarker;
#[cfg(target_os = "macos")]
use objc2_app_kit::{NSButton, NSControlStateValueOff, NSControlStateValueOn};
#[cfg(target_os = "macos")]
use objc2_foundation::NSString;
use pm_ext_history::diff;
use std::rc::Rc;

/// How many rows a list shows before it says how many more there are.
const ROWS: usize = 200;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Row {
    pub label: String,
    pub value: String,
    pub note: String,
}
impl Row {
    pub fn new(label: impl Into<String>, value: impl Into<String>, note: impl Into<String>) -> Self {
        Self { label: label.into(), value: value.into(), note: note.into() }
    }
}
/// Rows under a heading; the only list of a sheet needs none.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Part {
    pub heading: String,
    pub rows: Vec<Row>,
}
/// One of the things to choose between.
#[derive(Clone, Debug, PartialEq)]
pub struct Pick<A> {
    pub answer: A,
    pub title: String,
    pub note: String,
}
/// Something to add to one of the answers, off until it is asked for.
#[derive(Clone, Debug, PartialEq)]
pub struct Also<A> {
    pub title: String,
    pub note: String,
    /// The answer it goes with, and what that is with it.
    pub to: A,
    pub answer: A,
}
#[derive(Clone, Debug, PartialEq)]
pub struct Words<A> {
    pub title: String,
    pub text: String,
    /// Radios over the list; the main button answers with the chosen one.
    pub options: Vec<Pick<A>>,
    /// Which of them is on at first.
    pub chosen: usize,
    pub parts: Vec<Part>,
    /// What changed in some files, to read over the lists.
    pub code: Vec<diff::Changed>,
    /// What the main button says, and answers when there are no options.
    /// `None`: nothing can be said to it but that it was read.
    pub yes: Option<(&'static str, Option<A>)>,
    /// Another way to go on, beside the main button.
    pub other: Option<(&'static str, A)>,
    /// Hands it to the agent instead.
    pub agent: bool,
    pub also: Option<Also<A>>,
}
impl<A> Words<A> {
    pub fn new(title: impl Into<String>, text: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            text: text.into(),
            options: vec![],
            chosen: 0,
            parts: vec![],
            code: vec![],
            yes: None,
            other: None,
            agent: false,
            also: None,
        }
    }
    /// `heading` parts the list from the options and from other lists.
    pub fn rows(mut self, heading: impl Into<String>, rows: Vec<Row>) -> Self {
        if !rows.is_empty() {
            self.parts.push(Part { heading: heading.into(), rows });
        }
        self
    }
}
/// What the person did with the sheet.
#[derive(Clone, Debug, PartialEq)]
pub enum Said<A> {
    Answer(A),
    AskTheAgent,
    /// Closed: nothing goes on.
    No,
}

#[cfg(target_os = "macos")]
fn radio(title: &str, on: bool, mtm: MainThreadMarker) -> objc2::rc::Retained<NSButton> {
    let title = NSString::from_str(title);
    let button = unsafe { NSButton::radioButtonWithTitle_target_action(&title, None, None, mtm) };
    button.setState(if on { NSControlStateValueOn } else { NSControlStateValueOff });
    button
}
#[cfg(target_os = "macos")]
fn sheet<A: Clone + PartialEq>(words: &Words<A>, tokens: &pm_design::Tokens) -> Sheet {
    let mtm = MainThreadMarker::new().expect("sheets are made on the main thread");
    let (body, c) = (tokens.typography.body.into(), &tokens.colors);
    let mut sheet = Sheet::new(&words.title, tokens, false, mtm);
    if !words.text.is_empty() {
        sheet.line(&words.text, body, c.secondary);
    }
    for (index, option) in words.options.iter().enumerate() {
        let control = radio(&option.title, index == words.chosen, mtm);
        sheet.option(&format!("option:{index}"), control.into_super());
        sheet.note(&option.note, &option.note, c.muted);
    }
    if let Some(also) = &words.also {
        sheet.toggle("also", &also.title, false, true);
        sheet.note(&also.note, &also.note, c.muted);
        sheet.show_row("also", answer(words, |index| index == words.chosen).as_ref() == Some(&also.to));
    }
    if !words.code.is_empty() {
        let text = changes(&words.code, tokens);
        sheet.reader("changes", "What Changed", &text, CODE_LINES);
    }
    sheet.scroll_from_here();
    for part in &words.parts {
        if !part.heading.is_empty() {
            sheet.heading(&part.heading);
        }
        for row in part.rows.iter().take(ROWS) {
            sheet.fact(&row.label, &row.value);
            if !row.note.is_empty() {
                sheet.note(&row.note, &row.note, c.muted);
            }
        }
        if let Some(more) = part.rows.len().checked_sub(ROWS).filter(|n| *n > 0) {
            sheet.fact(&format!("{more} more"), "");
        }
    }
    let leading = words.agent.then(|| {
        sheet.button("agent", "Ask the Agent", true, false, false);
        "agent"
    });
    let Some((yes, _)) = &words.yes else {
        sheet.button("cancel", "OK", true, true, true);
        sheet.footer(&["cancel"], leading);
        return sheet;
    };
    let mut order = vec!["cancel"];
    sheet.button("cancel", "Cancel", true, false, true);
    if let Some((title, _)) = &words.other {
        sheet.button("other", title, true, false, false);
        order.push("other");
    }
    sheet.button("apply", yes, true, true, false);
    order.push("apply");
    sheet.footer(&order, leading);
    sheet
}
/// How much of a change is seen at once.
const CODE_LINES: usize = 14;
/// The files that changed, each with its lines: what went and what came.
fn changes(files: &[diff::Changed], tokens: &pm_design::Tokens) -> Vec<(String, u32)> {
    let c = &tokens.colors;
    let mut out = vec![];
    for (index, file) in files.iter().enumerate() {
        if index > 0 {
            out.push((String::new(), c.muted));
        }
        out.push((file.path.clone(), c.text));
        match &file.lines {
            None => out.push(("  Not text that can be compared".into(), c.muted)),
            Some(lines) => out.extend(lines.iter().map(|line| match line {
                diff::Line::Same(text) => (format!("  {text}"), c.muted),
                diff::Line::Out(text) => (format!("− {text}"), c.danger),
                diff::Line::In(text) => (format!("+ {text}"), c.success),
                diff::Line::Skipped => ("  ⋯".into(), c.muted),
            })),
        }
    }
    out
}
/// What the main button answers, with the options `on` says are.
fn answer<A: Clone>(words: &Words<A>, on: impl Fn(usize) -> bool) -> Option<A> {
    let option = (0..words.options.len()).find(|index| on(*index)).map(|index| words.options[index].answer.clone());
    option.or_else(|| words.yes.as_ref()?.1.clone())
}
/// Nothing asks this off the Mac yet, so nothing goes on.
#[cfg(not(target_os = "macos"))]
pub fn open<A: Clone + PartialEq + 'static>(
    _: Words<A>,
    _: &At,
    cx: &mut App,
    said: impl FnOnce(Said<A>, &mut App) + 'static,
) {
    cx.defer(|cx| said(Said::No, cx));
}
/// Asks it on `at`. `said` gets one answer.
#[cfg(target_os = "macos")]
pub fn open<A: Clone + PartialEq + 'static>(
    words: Words<A>,
    at: &At,
    cx: &mut App,
    said: impl FnOnce(Said<A>, &mut App) + 'static,
) {
    let mut said = Some(said);
    let parts = (sheet(&words, &at.tokens), Default::default());
    Form::present(parts, &at.window, None, &at.tokens, cx, move |form: &Rc<Form>, action, cx| {
        let chosen = || answer(&words, |index| form.open.on(&format!("option:{index}")));
        let answer = match action {
            "apply" => match (chosen(), &words.also) {
                (Some(answer), Some(also)) if answer == also.to && form.open.on("also") => Said::Answer(also.answer.clone()),
                (Some(answer), _) => Said::Answer(answer),
                (None, _) => Said::No,
            },
            "other" => match &words.other {
                Some((_, answer)) => Said::Answer(answer.clone()),
                None => Said::No,
            },
            "agent" => Said::AskTheAgent,
            "cancel" => Said::No,
            _ => {
                if let Some(also) = &words.also {
                    form.open.sheet.show_row("also", chosen().as_ref() == Some(&also.to));
                }
                return;
            }
        };
        form.close();
        if let Some(said) = said.take() {
            said(answer, cx);
        }
    });
}
