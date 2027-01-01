//! File ▸ New Branch and the branch switcher in the title bar. Both use
//! the editor's local history, including when nobody is signed in.
use super::{Ask, Context, Controller, Written};
use crate::dialogs::{DialogId, Field, NativePiece, Surface, WindowId};
use crate::sheets::{OpenSheet, from_surface};

impl Controller {
    pub(in crate::collab) fn open_branches(
        &mut self,
        naming: Option<Written>,
        cx: &mut Context<Self>,
    ) {
        let Some(versions) = self.versions() else {
            return self.say(crate::collab::history::NO_HISTORY.into(), cx);
        };
        let creating = matches!(naming, Some(Written::New(_)));
        let (title, action, field, choices) = if creating {
            let name = Field::new("name", "Name", NativePiece::TextField, vec![String::new()]);
            ("New Branch", "Create", name, vec![])
        } else {
            // The title bar shows the branch only once this list has arrived.
            let Some(list) = self.sync.branches.as_ref() else {
                return;
            };
            let (names, ids): (Vec<_>, Vec<_>) = list
                .known
                .all
                .iter()
                .filter(|one| !one.branch.current)
                .map(|one| (one.branch.name.clone(), one.branch.id.clone()))
                .unzip();
            if ids.is_empty() {
                return self.say("There are no other branches.".into(), cx);
            }
            let to = Field::new("to", "Branch", NativePiece::PopUpButton, names);
            ("Switch Branch", "Switch", to, ids)
        };
        let mut form = Surface::sheet(
            DialogId("branch".into()),
            WindowId("editor".into()),
            title,
            vec![field],
            action,
        );
        form.buttons[1].enabled = !creating;
        let host = self.host.borrow();
        let sheet = OpenSheet::present(
            from_surface(&form, &host.tokens),
            &host.window,
            form.first_selected.as_deref(),
        );
        let document = self.open_now().0;
        cx.spawn(async move |this, cx| {
            while let Ok(action) = sheet.actions.recv().await {
                let ask = match action.as_str() {
                    "cancel" => break,
                    "changed:name" => {
                        sheet.enable(
                            "apply",
                            pm_project_history::label(&sheet.text("name")).is_some(),
                        );
                        continue;
                    }
                    "apply" => match &naming {
                        Some(Written::New(from)) => {
                            let Some(name) = pm_project_history::label(&sheet.text("name")) else {
                                continue;
                            };
                            Ask::NewBranch(name, *from)
                        }
                        _ => {
                            let Some(id) = sheet.popup("to").and_then(|at| choices.get(at)) else {
                                continue;
                            };
                            Ask::Switch(id.clone())
                        }
                    },
                    _ => continue,
                };
                sheet.close();
                let _ = this.update(cx, |v, cx| {
                    if v.open_now().0 == document
                        && v.versions().is_some_and(|current| {
                            current.history().id() == versions.history().id()
                        })
                    {
                        v.do_with_branch(ask, cx);
                    }
                });
                return;
            }
            sheet.close();
        })
        .detach();
    }
}
