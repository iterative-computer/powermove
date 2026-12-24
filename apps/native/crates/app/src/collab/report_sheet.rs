//! Report…: what is wrong with an invite, a project or a workspace, for the
//! people who run the cloud.
use super::form::Form;
use crate::{
    dialogs::{DialogId, Field, NativePiece, Surface, WindowId},
    sheets::from_surface,
};
use gpui::App;
use objc2_app_kit::NSWindow;
use pm_cloud_client::wire::{Uuid, people::About};
use pm_design::Tokens;
use std::{cell::Cell, rc::Rc};

/// The most a report may say.
const LONGEST: usize = 1000;

fn surface(what: &str) -> Surface {
    let reason = Field::new("reason", "What’s Wrong", NativePiece::TextArea, vec![String::new()]);
    let mut sheet = Surface::sheet(
        DialogId("report".into()),
        WindowId("collab".into()),
        "Report",
        vec![reason],
        "Send Report",
    );
    sheet.line = Some(format!("Powermove’s team reads this. {what} isn’t told."));
    if let Some(send) = sheet.buttons.iter_mut().find(|b| b.id == "apply") {
        send.enabled = false;
    }
    sheet
}
/// `who` is who isn't told; `sent` follows once the report is in.
pub fn open(
    (about, id, who): (About, Uuid, String),
    window: &NSWindow,
    tokens: &Tokens,
    cx: &mut App,
    sent: impl FnOnce(&mut App) + 'static,
) {
    let sent = Rc::new(Cell::new(Some(sent)));
    let parts = from_surface(&surface(&who), tokens);
    Form::present(parts, window, Some("reason"), tokens, cx, move |form, action, cx| {
        let reason: String = form.open.text("reason").trim().chars().take(LONGEST).collect();
        match action {
            "changed:reason" => form.open.enable("apply", !reason.is_empty()),
            "apply" if !reason.is_empty() => {
                form.wait("apply");
                let (form, sent, id) = (form.clone(), sent.clone(), id.clone());
                let call = move |cloud: &pm_cloud_client::Cloud| cloud.report(about, &id, &reason);
                super::run(cx, call, move |answer, cx| match answer {
                    Ok(()) => {
                        form.close();
                        if let Some(sent) = sent.take() {
                            sent(cx);
                        }
                    }
                    Err(error) => form.failed("apply", &super::why(&error)),
                });
            }
            _ => {}
        }
    });
}
