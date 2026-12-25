//! New Workspace…: a name, and Home stands in the new one.
use super::{form::Form, told::Told};
use crate::{
    dialogs::{DialogId, Field, NativePiece, Surface, WindowId},
    library_surface::places::Place,
    sheets::from_surface,
};
use gpui::App;
use objc2_app_kit::NSWindow;
use pm_design::Tokens;
use serde_json::json;
use std::{cell::Cell, rc::Rc};

/// Under the name: it is no use for sharing before it has a plan.
const PLAN: &str = "Everyone in a workspace works on all its projects. Each has a plan of its own, which its owners choose in Settings.";

/// With `called` in it already.
pub fn surface(called: &str) -> Surface {
    let mut name = Field::new("name", "Name", NativePiece::TextField, vec![called.to_owned()]);
    name.placeholder = Some("Studio");
    let mut sheet = Surface::sheet(
        DialogId("new-team".into()),
        WindowId("library".into()),
        "New Workspace",
        vec![name],
        "Create",
    );
    sheet.line = Some(PLAN.into());
    if let Some(create) = sheet.buttons.iter_mut().find(|b| b.id == "apply") {
        create.enabled = !called.is_empty();
    }
    sheet
}
/// `made` gets where the new workspace's projects are listed.
pub fn open(
    called: &str,
    told: Told,
    window: &NSWindow,
    tokens: &Tokens,
    cx: &mut App,
    made: impl FnOnce(Place, &mut App) + 'static,
) {
    let made = Rc::new(Cell::new(Some(made)));
    let parts = from_surface(&surface(called), tokens);
    Form::present(parts, window, Some("name"), tokens, cx, move |form, action, cx| {
        let name = form.open.text("name").trim().to_owned();
        match action {
            "changed:name" => form.open.enable("apply", !name.is_empty()),
            "apply" if !name.is_empty() => {
                form.wait("apply");
                let (form, made, told) = (form.clone(), made.clone(), told.clone());
                super::run(
                    cx,
                    move |cloud| cloud.create_workspace(&name),
                    move |answer, cx| match answer {
                        Ok(team) => {
                            told.done(json!({"id": team.id, "name": team.name}));
                            form.close();
                            super::joined(&team, cx);
                            if let Some(made) = made.take() {
                                made(Place::Team(team.id.to_string()), cx);
                            }
                        }
                        Err(error) => {
                            told.failed(&super::why(&error));
                            form.failed("apply", &super::why(&error));
                        }
                    },
                );
            }
            _ => {}
        }
    });
}
