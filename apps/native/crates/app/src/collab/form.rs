//! A sheet whose button does something in the cloud: it stays up while that
//! runs, says there why it couldn't, and closes when it is done.
use crate::sheets::{OpenSheet, SheetParts};
use gpui::App;
use objc2_app_kit::NSWindow;
use pm_design::Tokens;
use std::{cell::Cell, rc::Rc};

pub struct Form {
    pub open: OpenSheet,
    pub tokens: Tokens,
    closed: Cell<bool>,
}
impl Form {
    /// Shows `parts` on `window`. `on` gets each control's id as it is used;
    /// "cancel" also closes the sheet.
    pub fn present(
        parts: SheetParts,
        window: &NSWindow,
        first: Option<&str>,
        tokens: &Tokens,
        cx: &mut App,
        mut on: impl FnMut(&Rc<Form>, &str, &mut App) + 'static,
    ) -> Rc<Form> {
        let form = Rc::new(Form {
            open: OpenSheet::present(parts, window, first),
            tokens: tokens.clone(),
            closed: Cell::new(false),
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
