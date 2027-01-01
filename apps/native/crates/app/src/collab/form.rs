//! A sheet whose button does something in the cloud: it stays up while that
//! runs, says there why it couldn't, and closes when it is done.
use crate::sheets::{OpenSheet, SheetParts};
use crate::dialogs::sheet_layout::native::Sheet;
use gpui::App;
use pm_design::Tokens;
use std::{cell::Cell, rc::Rc};

/// A sheet to fill, on the main thread.
pub fn blank(title: &str, tokens: &Tokens) -> Sheet {
    #[cfg(target_os = "macos")]
    return Sheet::new(title, tokens, false, objc2::MainThreadMarker::new().expect("sheets are made on the main thread"));
    #[cfg(not(target_os = "macos"))]
    Sheet::new(title, tokens, false)
}

/// As `blank`, for two sides next to each other.
pub fn blank_wide(title: &str, tokens: &Tokens) -> Sheet {
    #[cfg(target_os = "macos")]
    return Sheet::new(title, tokens, true, objc2::MainThreadMarker::new().expect("sheets are made on the main thread"));
    #[cfg(not(target_os = "macos"))]
    Sheet::new(title, tokens, true)
}

pub struct Form {
    pub open: OpenSheet,
    pub tokens: Tokens,
    closed: Cell<bool>,
    /// Sheets drawn over a window all belong to it.
    #[cfg(not(target_os = "macos"))]
    under: pm_shell::OsWindow,
}
impl Form {
    /// Shows `parts` on `window`. `on` gets each control's id as it is used;
    /// "cancel" also closes the sheet.
    pub fn present(
        parts: SheetParts,
        window: &pm_shell::OsWindowRef,
        first: Option<&str>,
        tokens: &Tokens,
        cx: &mut App,
        mut on: impl FnMut(&Rc<Form>, &str, &mut App) + 'static,
    ) -> Rc<Form> {
        let form = Rc::new(Form {
            open: OpenSheet::present(parts, window, first),
            tokens: tokens.clone(),
            closed: Cell::new(false),
            #[cfg(not(target_os = "macos"))]
            under: window.clone(),
        });
        let (shown, actions) = (form.clone(), form.open.actions.clone());
        cx.spawn(async move |cx| {
            while let Ok(action) = actions.recv().await {
                cx.update(|cx| on(&shown, &action, cx));
                if action == "cancel" {
                    shown.close();
                }
                if shown.closed.get() {
                    break;
                }
            }
        })
        .detach();
        form
    }
    /// The window a question about this sheet goes on.
    pub fn window(&self) -> pm_shell::OsWindow {
        #[cfg(target_os = "macos")]
        return self.open.sheet.window.clone();
        #[cfg(not(target_os = "macos"))]
        self.under.clone()
    }
    pub fn close(&self) {
        if !self.closed.replace(true) {
            self.open.close();
        }
    }
    /// `button` waits for the cloud.
    pub fn wait(&self, button: &str) {
        self.open.sheet.set_footer_message("", self.tokens.colors.muted);
        self.open.enable(button, false);
    }
    /// It worked, and the sheet stays for another.
    pub fn said(&self, text: &str) {
        self.open.sheet.set_footer_message(text, self.tokens.colors.secondary);
    }
    /// It didn't work: why, and the button again.
    pub fn failed(&self, button: &str, why: &str) {
        self.open.sheet.set_footer_message(why, self.tokens.colors.danger);
        self.open.enable(button, true);
    }
}

/// Asks for one line of text on a sheet. Nothing comes when the person cancels.
#[cfg(not(target_os = "macos"))]
pub fn ask_line(
    title: &str,
    says: &str,
    value: &str,
    window: &pm_shell::OsWindowRef,
    tokens: &Tokens,
    cx: &mut App,
) -> async_channel::Receiver<String> {
    let (tx, rx) = async_channel::bounded(1);
    let mut sheet = blank(title, tokens);
    if !says.is_empty() {
        sheet.line(says, tokens.typography.body.into(), tokens.colors.secondary);
    }
    sheet.text("value", title, value, false, true);
    sheet.button("cancel", "Cancel", true, false, true);
    sheet.button("apply", "Set", true, true, false);
    sheet.footer(&["cancel", "apply"], None);
    let open = OpenSheet::present((sheet, Default::default()), window, Some("value"));
    cx.spawn(async move |_| {
        while let Ok(action) = open.actions.recv().await {
            if action == "apply" {
                let _ = tx.try_send(open.text("value"));
            }
            if matches!(action.as_str(), "apply" | "cancel") {
                break;
            }
        }
        open.close();
    })
    .detach();
    rx
}
