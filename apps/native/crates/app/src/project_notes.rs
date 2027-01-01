//! Settings › Project › Old Notes: what an earlier version kept in the project
//! file, to read, copy or delete. Nothing else in the app reads them.
use crate::{
    action_toast::ToastView,
    alert::{Alert, Button},
    session::Controller,
};
use gpui::{prelude::*, *};
use pm_kernel::{Caller, MemoryCall, Reply, Request};
use pm_model::Value;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Read {
    Done,
    Copy,
}

/// Every stored note as plain text, the removed ones after the rest. A note
/// in a shape this version doesn't know shows as stored, so nothing the file
/// holds is left out.
fn notes_text([notes, removed]: [Option<Value>; 2]) -> String {
    fn note(value: &Value) -> String {
        const KNOWN: [&str; 8] =
            ["id", "kind", "text", "why", "author", "createdAt", "updatedAt", "resolved"];
        let text = |key: &str| value.get(key).and_then(Value::as_str);
        let known = value
            .as_object()
            .is_some_and(|m| m.keys().all(|k| k.as_str().is_some_and(|k| KNOWN.contains(&k))));
        match text("text") {
            Some(body) if known => {
                let mut kind = text("kind").unwrap_or_default().chars();
                let mut out = match kind.next() {
                    Some(first) => format!("{}{}: {body}", first.to_uppercase(), kind.as_str()),
                    None => body.to_owned(),
                };
                if let Some(why) = value.get("why") {
                    let why = why.as_str().map_or_else(|| raw(why), str::to_owned);
                    out.push_str(&format!("\nWhy: {why}"));
                }
                out
            }
            _ => raw(value),
        }
    }
    fn raw(value: &Value) -> String {
        pm_model::json::to_canonical_string(value)
    }
    let list = |value: &Value| match value.as_array() {
        Some(items) => items.iter().map(note).collect::<Vec<_>>().join("\n\n"),
        None => note(value),
    };
    [notes.as_ref().map(list), removed.map(|v| format!("Removed Notes\n\n{}", list(&v)))]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join("\n\n")
}
fn read_alert(text: &str) -> Alert<Read> {
    let intro = "An earlier version of Powermove kept these in the project file.";
    // AppKit has a separate text view. The drawn question scrolls its own body.
    let body = if cfg!(target_os = "macos") {
        intro.to_owned()
    } else {
        format!("{intro}\n\n{text}")
    };
    Alert::new(
        "Old Notes",
        body,
        vec![
            Button::new("Done", Read::Done).default().cancel(),
            Button::new("Copy All", Read::Copy),
        ],
    )
    .notice()
}
fn delete_alert() -> Alert<bool> {
    Alert::new(
        "Delete the old notes in this project?",
        "They leave the project file the next time it’s saved. Save backups and earlier undo history may still contain them.",
        vec![
            Button::new("Cancel", false).default().cancel(),
            Button::new("Delete Notes", true).destructive(),
        ],
    )
}
/// A scrolling text view to read, select and copy from, never to type in.
#[cfg(target_os = "macos")]
fn text_view(text: &str) -> objc2::rc::Retained<objc2_app_kit::NSScrollView> {
    use objc2_app_kit::NSAccessibility as _;
    use objc2_foundation::{NSPoint, NSRect, NSSize, NSString};
    let mtm = objc2::MainThreadMarker::new().expect("main thread");
    let scroll = objc2_app_kit::NSTextView::scrollableTextView(mtm);
    scroll.setFrame(NSRect::new(NSPoint::new(0., 0.), NSSize::new(420., 240.)));
    scroll.setBorderType(objc2_app_kit::NSBorderType::BezelBorder);
    if let Some(view) = scroll
        .documentView()
        .and_then(|view| view.downcast::<objc2_app_kit::NSTextView>().ok())
    {
        view.setEditable(false);
        view.setSelectable(true);
        view.setRichText(false);
        view.setTextContainerInset(NSSize::new(4., 6.));
        view.setFont(Some(&objc2_app_kit::NSFont::systemFontOfSize(
            objc2_app_kit::NSFont::systemFontSize(),
        )));
        view.setString(&NSString::from_str(text));
        view.setAccessibilityLabel(Some(&NSString::from_str("Old Notes")));
    }
    scroll
}

impl Controller {
    /// A press on the row, for the document it showed.
    pub(crate) fn project_notes(&mut self, input: &serde_json::Value, cx: &mut Context<Self>) {
        let Some(p) = self.published.clone().filter(|p| {
            input["project"] == p.project.as_str() && input["document"] == p.snapshot.doc_id
        }) else {
            return;
        };
        let Some(root) = p.snapshot.root() else { return };
        if !pm_kernel::memory_metadata::has_notes(root) {
            return;
        }
        let window = self.settings_window(cx);
        if input["action"] == "notes.show" {
            let text = notes_text(pm_kernel::memory_metadata::notes(root));
            #[cfg(target_os = "macos")]
            let view = text_view(&text);
            let question = read_alert(&text);
            #[cfg(target_os = "macos")]
            let answer = question.sheet_with(&window, |a| a.setAccessoryView(Some(&view)));
            #[cfg(not(target_os = "macos"))]
            let answer = question.sheet(&window);
            cx.spawn(async move |_, cx| {
                if answer.recv().await == Ok(Some(Read::Copy)) {
                    cx.update(|cx| cx.write_to_clipboard(ClipboardItem::new_string(text)));
                }
            })
            .detach();
            return;
        }
        let answer = delete_alert().sheet(&window);
        let (project, document) = (p.project.clone(), p.snapshot.doc_id);
        cx.spawn(async move |this, cx| {
            if answer.recv().await != Ok(Some(true)) {
                return;
            }
            let _ = this.update(cx, |v, cx| v.delete_notes(project, document, cx));
        })
        .detach();
    }
    /// Deletes them, then offers Undo until it is used or closed: Edit › Undo
    /// can't bring them back, and Settings may be over the message.
    pub(crate) fn delete_notes(&mut self, project: String, document: u64, cx: &mut Context<Self>) {
        let request = Request::new(Caller::native(), MemoryCall::Clear).with_document(document);
        let pending = self.kernel.call(&project, request);
        cx.spawn(async move |this, cx| {
            let result = pending.await;
            let _ = this.update(cx, |v, cx| {
                if let Some(why) = failure(result) {
                    v.message = format!("Couldn’t delete the notes. {why}");
                    cx.notify();
                    return;
                }
                if v.published.as_ref().is_none_or(|p| p.snapshot.doc_id != document) {
                    return;
                }
                let owner = cx.weak_entity();
                let toast = cx.new(|cx| {
                    ToastView::closable(
                        "Deleted old notes".into(),
                        ("Undo", move |cx: &mut App| {
                            let _ = owner.update(cx, |v, cx| {
                                v.restore_notes(project.clone(), document, cx)
                            });
                        }),
                        |_| {},
                        cx,
                    )
                });
                v.action_toast = Some(toast.clone());
                v.notes_toast = Some((document, toast));
                cx.notify();
            });
        })
        .detach();
    }
    fn restore_notes(&mut self, project: String, document: u64, cx: &mut Context<Self>) {
        self.notes_toast = None;
        if self.published.as_ref().is_none_or(|p| p.snapshot.doc_id != document) {
            return;
        }
        let request =
            Request::new(Caller::native(), MemoryCall::RestoreCleared).with_document(document);
        let pending = self.kernel.call(&project, request);
        cx.spawn(async move |this, cx| {
            let result = pending.await;
            let _ = this.update(cx, |v, cx| {
                if let Some(why) = failure(result) {
                    v.message = format!("Couldn’t put the notes back. {why}");
                    cx.notify();
                }
            });
        })
        .detach();
    }
    /// The message offering Undo goes when another document is shown.
    pub(crate) fn end_notes_undo(&mut self, document: u64) {
        if self.notes_toast.as_ref().is_some_and(|(from, _)| *from != document) {
            let (_, toast) = self.notes_toast.take().expect("checked above");
            if self.action_toast.as_ref() == Some(&toast) {
                self.action_toast = None;
            }
        }
    }
}
fn failure(result: Option<Result<pm_kernel::Ack, pm_kernel::KernelFailure>>) -> Option<String> {
    match result {
        Some(Ok(ack)) => match ack.reply {
            Reply::Throw(e) => Some(e.to_string()),
            _ => None,
        },
        Some(Err(e)) => Some(format!("{e:?}")),
        None => Some("The project closed.".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::{Value, delete_alert, notes_text};
    fn stored(json: &str) -> Option<Value> {
        Some(pm_model::json::parse(json).unwrap())
    }
    #[test]
    fn old_notes_show_everything_the_file_holds() {
        let text = notes_text([
            stored(r#"[{"id":"a","kind":"goal","text":"Synthetic goal","why":"Synthetic reason","author":"user","createdAt":1,"updatedAt":1},{"id":"b","kind":"fact","text":"Known","extra":"Unknown field"}]"#),
            stored(r#"[{"id":"c","kind":"fact","text":"Synthetic removed"}]"#),
        ]);
        assert!(text.starts_with("Goal: Synthetic goal\nWhy: Synthetic reason\n\n"), "{text}");
        assert!(text.contains("Unknown field"), "{text}");
        #[cfg(not(target_os = "macos"))]
        assert!(super::read_alert(&text).informative.ends_with(&text));
        assert!(text.ends_with("Removed Notes\n\nFact: Synthetic removed"), "{text}");
        // A shape no version of the notes model wrote, and an empty kind.
        assert!(notes_text([stored(r#"{"goal":"Odd"}"#), None]).contains("Odd"));
        assert_eq!(notes_text([stored(r#"[{"kind":"","text":"Plain"}]"#), None]), "Plain");
    }
    #[test]
    fn deleting_names_what_goes_and_where_it_may_remain() {
        let alert = delete_alert();
        assert_eq!(alert.labels(), ["Cancel", "Delete Notes"]);
        assert!(alert.informative.contains("backups") && alert.informative.contains("undo history"));
        assert!(alert.buttons[1].destructive && alert.buttons[0].default);
    }
}
