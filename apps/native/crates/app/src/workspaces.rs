//! Saved panel layouts: the workspaces of code and stored settings. The
//! shell's store of them is the kernel's: the `workspaces`,
//! `workspace`, `defaultWorkspace` settings and the project's saved
//! workspace (`pm_shell::workspace`). Reads come from published state and
//! never wait; writes go to the kernel without waiting for its answer.
use crate::session::Controller;
use pm_kernel::{
    Caller, Request, WorkspaceCall,
    state::{StateOp, StateTransaction},
};
use pm_shell::workspace::{Store, Write, seeded};
use std::{cell::RefCell, rc::Rc};

/// The last store built and what it was built from: the kernel state
/// revision and the project's published workspace.
#[derive(Default)]
pub struct Cache(RefCell<Option<Built>>);
/// The state revision and project workspace a store was built from.
type Built = (u64, Option<pm_model::Value>, Rc<Store>);

fn json(v: &pm_model::Value) -> serde_json::Value {
    serde_json::from_str(&pm_model::json::to_canonical_string(v)).unwrap_or_default()
}
fn model(v: &serde_json::Value) -> Option<pm_model::Value> {
    pm_model::json::parse(&v.to_string()).ok()
}

impl Controller {
    /// The store as this window sees it; the same `Rc` until it changes.
    pub fn workspace_store(&self) -> Rc<Store> {
        let state = self.kernel.state();
        // While a project opens, its saved workspace (`opening_workspace`).
        let project = match &self.published {
            Some(p) => Some(p.workspace.clone()),
            None => self.opening_workspace.clone(),
        };
        let mut cache = self.workspace_store.0.borrow_mut();
        if let Some((revision, seen, store)) = &*cache
            && *revision == state.revision
            && *seen == project
        {
            return store.clone();
        }
        let setting = |key: &str| {
            state
                .settings
                .get(key)
                .and_then(pm_model::Value::as_str)
                .map(str::to_owned)
        };
        let stored = state
            .settings
            .get("workspaces")
            .map(json)
            .and_then(|v| v.as_array().cloned())
            .unwrap_or_default();
        let trashed = state
            .settings
            .get("workspaceTrash")
            .map(json)
            .and_then(|v| v.as_array().cloned())
            .unwrap_or_default()
            .iter()
            .filter_map(|w| w["id"].as_str().map(str::to_owned))
            .collect();
        let store = Rc::new(Store {
            trashed,
            records: seeded(&stored),
            current: setting("workspace"),
            default: setting("defaultWorkspace"),
            project: project.as_ref().map(json),
            project_id: self.session.as_ref().map(|s| s.project.clone()),
        });
        *cache = Some((state.revision, project, store.clone()));
        store
    }
    /// Sends `write` to the kernel. A window with a project writes its
    /// workspace there (the kernel files it in `workspaces` and makes it the
    /// active one); a window without one writes the setting.
    pub fn write_workspace(&self, write: Write) {
        let ops = match write {
            Write::Active { before, after } => {
                let (Some(expected), Some(next)) = (model(&before), model(&after)) else {
                    return;
                };
                let studio = (
                    pm_shell::workspace::extensions(&before),
                    pm_shell::workspace::extensions(&after),
                );
                if let Some(session) = &self.session {
                    let call = WorkspaceCall::Replace { expected, next };
                    let landed = self
                        .kernel
                        .call(&session.project, Request::new(Caller::native(), call));
                    drop(switch_studio(&self.kernel, studio, move || {
                        matches!(landed.wait(), Some(Ok(_)))
                    }));
                    return;
                }
                let id = after["id"].as_str().map(pm_model::Value::from);
                let landed = self.kernel.state_transaction(StateTransaction {
                    expected_revision: None,
                    ops: vec![
                        StateOp::Workspace {
                            record: next,
                            base: Some(expected),
                        },
                        StateOp::Setting {
                            key: "workspace".into(),
                            value: id,
                        },
                    ],
                });
                drop(switch_studio(&self.kernel, studio, move || {
                    matches!(landed.wait(), Some(Ok(_)))
                }));
                return;
            }
            Write::Upsert(record) => match model(&record) {
                Some(record) => vec![StateOp::Workspace { record, base: None }],
                None => return,
            },
            Write::Archive(id) => vec![StateOp::ArchiveWorkspace {
                id,
                deleted_at: std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0., |d| d.as_millis() as f64),
            }],
            Write::Catalog { before, after, trash } => {
                let (Some(before), Some(after)) = (
                    before.iter().map(model).collect::<Option<Vec<_>>>(),
                    after.iter().map(model).collect::<Option<Vec<_>>>(),
                ) else { return; };
                vec![StateOp::WorkspaceCatalog {
                    before, after, trash,
                    deleted_at: std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)
                        .map_or(0., |d| d.as_millis() as f64),
                }]
            }
            Write::Default(id) => vec![StateOp::Setting {
                key: "defaultWorkspace".into(),
                value: id.as_deref().map(pm_model::Value::from),
            }],
        };
        drop(self.kernel.state_transaction(StateTransaction {
            expected_revision: None,
            ops,
        }));
    }
}

/// A studio workspace's extensions follow it (`pm_kernel::state::switch_studio`)
/// once the workspace write `landed`: one state write, made again from the
/// newer state when another window's write landed first. A workspace write the
/// kernel refused switches nothing. Off the main thread: the kernel answers there.
fn switch_studio(
    kernel: &pm_kernel::KernelHandle,
    (before, after): (Vec<String>, Vec<String>),
    landed: impl FnOnce() -> bool + Send + 'static,
) -> Option<std::thread::JoinHandle<()>> {
    if before == after {
        return None;
    }
    let kernel = kernel.clone();
    Some(std::thread::spawn(move || {
        if !landed() {
            return;
        }
        for _ in 0..16 {
            let Some(tx) = pm_kernel::state::switch_studio(&kernel.state(), &before, &after) else {
                return;
            };
            match kernel.state_transaction(tx).wait() {
                Some(Err(pm_kernel::KernelFailure::Storage(e)))
                    if e == pm_kernel::state::STATE_CHANGED => {}
                Some(Err(e)) => return eprintln!("studio: {e}"),
                _ => return,
            }
        }
    }))
}

/// Window ▸ Panels ▸ Workspaces (S099): the workspaces, current one checked.
/// Click activates; right-click a saved one to delete it (asked first);
/// Save Layout… and Edit Layout JSON… act on the active one; Panel
/// Library… opens S101 for this window.
pub fn panel(
    v: &mut Controller,
    id: &str,
    bounds: pm_shell::layout::Rect,
    cx: &mut gpui::Context<Controller>,
) -> Option<gpui::AnyElement> {
    (id == "workspaces").then(|| render(v, bounds, cx))
}
fn render(
    v: &mut Controller,
    rect: pm_shell::layout::Rect,
    cx: &mut gpui::Context<Controller>,
) -> gpui::AnyElement {
    use gpui::{prelude::*, *};
    use pm_shell::workspace::{is_builtin, record_id, record_name};
    let t = v.host.borrow().tokens.clone();
    let (c, m, ty) = (&t.colors, &t.metrics, &t.typography);
    let store = v.workspace_store();
    let current = store
        .project
        .as_ref()
        .filter(|p| pm_shell::workspace::usable(p))
        .and_then(|p| record_id(p))
        .or(store.current.as_deref())
        .unwrap_or(pm_shell::workspace::FALLBACK)
        .to_owned();
    let button = |id: &'static str, label: &'static str, command: &'static str| {
        div()
            .id(id)
            .role(Role::Button)
            .aria_label(label)
            .flex_none()
            .h(px(m.control))
            .px(px(m.inset))
            .flex()
            .items_center()
            .rounded(px(m.control_radius))
            .bg(rgb(c.field))
            .hover_style(|s| s.bg(rgb(c.hover)))
            .text_size(px(ty.reading))
            .text_color(rgb(c.text))
            .child(label)
            .on_click(cx.listener(move |v, _, _, _| {
                v.host.borrow().send_command(command, vec![]);
            }))
    };
    let mut list = div()
        .id("workspaces-rows")
        .role(Role::List)
        .aria_label("Layouts")
        .flex()
        .flex_col()
        .flex_1()
        .min_h_0()
        .overflow_y_scroll();
    for r in store.offered() {
        let (Some(id), name) = (record_id(r), record_name(r)) else {
            continue;
        };
        let on = id == current;
        let (activate, menu, label) = (id.to_owned(), id.to_owned(), name.to_owned());
        let builtin = is_builtin(r);
        list = list.child(
            div()
                .id(SharedString::from(format!("workspace-{id}")))
                .role(Role::Row)
                .aria_label(if on {
                    format!("{name}, current")
                } else {
                    name.to_owned()
                })
                .flex()
                .items_center()
                .flex_none()
                .h(px(m.row))
                .px(px(m.gap))
                .gap(px(m.gap))
                .rounded(px(m.inner_radius))
                .hover_style(|s| s.bg(rgb(c.hover)))
                .child(
                    div()
                        .flex_none()
                        .w(px(ty.reading))
                        .text_color(rgb(c.text))
                        .child(if on { "✓" } else { "" }),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_color(rgb(c.text))
                        .child(name.to_owned()),
                )
                .on_click(cx.listener(move |v, _, _, cx| {
                    v.host
                        .borrow()
                        .send_command(&format!("workspace:{activate}"), vec![]);
                    v.workspaces_status = format!("Activated {}", activate_name(v, &activate));
                    cx.notify();
                }))
                .when(!builtin, |d| {
                    d.on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |v, _: &MouseDownEvent, _, cx| {
                            v.confirm_workspace_delete(menu.clone(), label.clone(), cx);
                        }),
                    )
                }),
        );
    }
    div()
        .id("workspaces")
        .flex()
        .flex_col()
        .w_full()
        .h(px((rect.h - m.header).max(0.)))
        .p(px(m.gap))
        .text_size(px(ty.body))
        .child(list)
        .child(
            div()
                .flex()
                .flex_wrap()
                .gap(px(m.gap))
                .pt(px(m.gap))
                .child(button("workspaces-save", "Save Layout…", "layout:save"))
                .child(button(
                    "workspaces-json",
                    "Edit Layout JSON…",
                    "layout:edit",
                ))
                .child(button(
                    "workspaces-library",
                    "Panel Library…",
                    "panelLibrary",
                )),
        )
        .child(
            div()
                .pt(px(m.gap))
                .text_size(px(ty.minimum))
                .text_color(rgb(c.muted))
                .child(v.workspaces_status.clone()),
        )
        .child(
            div()
                .text_size(px(ty.minimum))
                .text_color(rgb(c.muted))
                .child("Ask the Powermove agent to redesign or add an interface section."),
        )
        .into_any_element()
}
fn activate_name(v: &Controller, id: &str) -> String {
    v.workspace_store()
        .get(id)
        .map(|r| pm_shell::workspace::record_name(r).to_owned())
        .unwrap_or_else(|| id.to_owned())
}
impl Controller {
    /// Deletes a saved workspace immediately without showing a confirmation sheet.
    pub(crate) fn delete_workspace_now(
        &mut self,
        id: String,
        name: String,
        cx: &mut gpui::Context<Self>,
    ) {
        self.host
            .borrow()
            .send_command(&format!("layout:delete:{id}"), vec![]);
        self.workspaces_status = format!("Deleted {name}");
        cx.notify();
    }
    /// S012: `Delete the layout “{name}”?`, Cancel the default.
    pub fn confirm_workspace_delete(
        &mut self,
        id: String,
        name: String,
        cx: &mut gpui::Context<Self>,
    ) {
        let window = self.host.borrow().window.clone();
        self.confirm_workspace_delete_in(id, name, window, None, cx);
    }
    /// S012 confirmation attached to `window`, optionally invoking `on_confirm`
    /// when the user confirms deletion.
    pub(crate) fn confirm_workspace_delete_in(
        &mut self,
        id: String,
        name: String,
        window: objc2::rc::Retained<objc2_app_kit::NSWindow>,
        on_confirm: Option<Box<dyn FnOnce(&mut gpui::App)>>,
        cx: &mut gpui::Context<Self>,
    ) {
        use crate::alert::{Alert, Button};
        let alert = Alert::new(
            format!("Delete the layout “{name}”?"),
            "This removes the saved layout. Your project and its layers will not be deleted.",
            vec![
                Button::new("Cancel", false).default().cancel(),
                Button::new("Delete Layout", true).destructive(),
            ],
        );
        let answer = alert.sheet(&window);
        cx.spawn(async move |this, cx| {
            if answer.recv().await == Ok(Some(true)) {
                if let Some(on_confirm) = on_confirm {
                    let _ = cx.update(on_confirm);
                }
                let _ = this.update(cx, |v, cx| {
                    v.delete_workspace_now(id, name, cx);
                });
            }
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use pm_kernel::{
        Caller, KernelActor, KernelConfig, KernelHandle, OpenSource, Request, WorkspaceCall,
    };
    use pm_shell::workspace;
    use serde_json::{Value, json};

    fn model(v: &Value) -> pm_model::Value {
        pm_model::json::parse(&v.to_string()).unwrap()
    }
    fn json(v: &pm_model::Value) -> Value {
        serde_json::from_str(&pm_model::json::to_canonical_string(v)).unwrap()
    }
    fn open(kernel: &KernelHandle, id: &str) {
        let doc = pm_model::json::parse(&crate::v4_view_tests::project_json(1)).unwrap();
        kernel
            .open(id, OpenSource::Untitled(doc))
            .wait()
            .unwrap()
            .unwrap();
    }
    /// What a window sends for its project: `WorkspaceCall::Replace`.
    fn replace(kernel: &KernelHandle, id: &str, next: &Value) {
        let expected = kernel.published(id).unwrap().workspace.clone();
        let call = WorkspaceCall::Replace {
            expected,
            next: model(next),
        };
        kernel
            .call(id, Request::new(Caller::native(), call))
            .wait()
            .unwrap()
            .unwrap();
    }
    fn stored(kernel: &KernelHandle, id: &str) -> Value {
        json(&kernel.state().settings["workspaces"])
            .as_array()
            .unwrap()
            .iter()
            .find(|w| w["id"] == id)
            .cloned()
            .unwrap()
    }

    #[test]
    fn a_workspace_another_project_deleted_is_never_filed_again() {
        use pm_kernel::state::{StateOp, StateTransaction};
        let actor = KernelActor::spawn(KernelConfig::default());
        let kernel = actor.handle();
        for id in ["A", "B"] {
            open(&kernel, id);
        }
        // A saved workspace both projects show (as Save Layout… writes it).
        let mut mine = workspace::preset("edit").unwrap();
        mine["id"] = "mine".into();
        mine["name"] = "Mine".into();
        mine["builtin"] = false.into();
        replace(&kernel, "A", &mine);
        replace(&kernel, "B", &mine);
        // A deletes it (Write::Archive).
        kernel
            .state_transaction(StateTransaction {
                expected_revision: None,
                ops: vec![StateOp::ArchiveWorkspace {
                    id: "mine".into(),
                    deleted_at: 1.,
                }],
            })
            .wait()
            .unwrap()
            .unwrap();
        // B, not having heard yet, edits: unchanged, then a dock resize.
        replace(&kernel, "B", &mine);
        let mut layout = workspace::layout(&mine);
        layout.docks[0].size = Some(301.);
        replace(&kernel, "B", &workspace::write(&layout, &mine));
        let ids = |key: &str| -> Vec<String> {
            kernel
                .state()
                .settings
                .get(key)
                .map(json)
                .and_then(|v| v.as_array().cloned())
                .unwrap_or_default()
                .iter()
                .filter_map(|w| w["id"].as_str().map(str::to_owned))
                .collect()
        };
        assert!(
            !ids("workspaces").contains(&"mine".to_owned()),
            "resurrected"
        );
        assert_eq!(ids("workspaceTrash"), ["mine"]);
    }

    #[test]
    fn two_projects_resizing_different_docks_and_sections_keep_both() {
        let actor = KernelActor::spawn(KernelConfig::default());
        let kernel = actor.handle();
        for id in ["A", "B"] {
            open(&kernel, id);
        }
        // The Gradient workspace with a second generated section.
        let mut start = workspace::preset("gradient").unwrap();
        let mut knobs = start["custom"][0].clone();
        knobs["id"] = "knobs".into();
        knobs["title"] = "Knobs".into();
        start["custom"].as_array_mut().unwrap().push(knobs);
        replace(&kernel, "A", &start);
        replace(&kernel, "B", &start);
        // A resizes the first dock and sets a value in the first section;
        // B resizes the last dock and sets one in the second.
        let resized = |dock: usize, size: f32, section: usize, key: &str| {
            let mut layout = workspace::layout(&start);
            layout.docks[dock].size = Some(size);
            let mut next = workspace::write(&layout, &start);
            next["custom"][section]["state"][key] = json!(7);
            next
        };
        let last = workspace::layout(&start).docks.len() - 1;
        replace(&kernel, "A", &resized(0, 311., 0, "angle"));
        replace(&kernel, "B", &resized(last, 277., 1, "midpoint"));
        let ws = stored(&kernel, "gradient");
        let merged = workspace::layout(&ws);
        assert_eq!(merged.docks[0].size, Some(311.), "A's dock size was lost");
        assert_eq!(merged.docks[last].size, Some(277.));
        assert_eq!(
            ws["custom"][0]["state"]["angle"], 7,
            "A's section edit was lost"
        );
        assert_eq!(ws["custom"][1]["state"]["midpoint"], 7);
        assert_eq!(ws["custom"][0]["id"], "gradient-controls");
        assert_eq!(ws["custom"].as_array().unwrap().len(), 2);
    }

    fn extension(kernel: &KernelHandle, id: &str, enabled: bool) {
        use pm_kernel::state::{ExtensionEntry, StateOp, StateTransaction};
        let entry = ExtensionEntry {
            id: id.into(),
            installed: true,
            enabled,
            version: "1.0.0".into(),
            source: model(&json!({})),
        };
        let tx = StateTransaction {
            expected_revision: None,
            ops: vec![StateOp::Extension(entry)],
        };
        kernel.state_transaction(tx).wait().unwrap().unwrap();
    }
    fn on(kernel: &KernelHandle) -> Vec<String> {
        let state = kernel.state();
        state
            .extensions
            .values()
            .filter(|e| e.enabled)
            .map(|e| e.id.clone())
            .collect()
    }
    fn owned(kernel: &KernelHandle) -> Value {
        kernel
            .state()
            .settings
            .get("studioExtensions")
            .map(json)
            .unwrap_or(Value::Null)
    }
    fn ids(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    /// A workspace write the kernel refused switches no extension; one that
    /// landed switches them, and leaving the studio turns off only those.
    #[test]
    fn a_studio_switches_only_after_its_workspace_landed() {
        let actor = KernelActor::spawn(KernelConfig::default());
        let kernel = actor.handle();
        for (id, enabled) in [("pages", false), ("mine", true)] {
            extension(&kernel, id, enabled);
        }
        let studio = ids(&["pages", "mine"]);
        let refused = super::switch_studio(&kernel, (vec![], studio.clone()), || false);
        refused.unwrap().join().unwrap();
        assert_eq!(
            on(&kernel),
            ["mine"],
            "a refused layout write switched extensions"
        );
        assert_eq!(owned(&kernel), Value::Null);
        let landed = super::switch_studio(&kernel, (vec![], studio.clone()), || true);
        landed.unwrap().join().unwrap();
        assert_eq!(on(&kernel), ["mine", "pages"]);
        assert_eq!(owned(&kernel), json!(["pages"]));
        assert!(super::switch_studio(&kernel, (studio.clone(), studio.clone()), || true).is_none());
        let left = super::switch_studio(&kernel, (studio, vec![]), || true);
        left.unwrap().join().unwrap();
        assert_eq!(on(&kernel), ["mine"], "the person's own extension stays on");
        assert_eq!(owned(&kernel), Value::Null);
    }

    /// Two windows entering different studios at once: the write that loses
    /// the race is made again from the newer state, so both studios' extensions
    /// end up on and owned, and leaving both turns all of them off again.
    #[test]
    fn two_windows_switching_studios_at_once_keep_both() {
        let actor = KernelActor::spawn(KernelConfig::default());
        let kernel = actor.handle();
        let names: Vec<String> = (0..4).map(|i| format!("ext{i}")).collect();
        for id in &names {
            extension(&kernel, id, false);
        }
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(names.len()));
        let joins: Vec<_> = names
            .iter()
            .map(|id| {
                let barrier = barrier.clone();
                super::switch_studio(&kernel, (vec![], vec![id.clone()]), move || {
                    barrier.wait();
                    true
                })
                .unwrap()
            })
            .collect();
        joins.into_iter().for_each(|j| j.join().unwrap());
        assert_eq!(on(&kernel), names, "a window's studio was lost in the race");
        let mut held: Vec<String> = serde_json::from_value(owned(&kernel)).unwrap();
        held.sort();
        assert_eq!(held, names);
        let joins: Vec<_> = names
            .iter()
            .map(|id| super::switch_studio(&kernel, (vec![id.clone()], vec![]), || true).unwrap())
            .collect();
        joins.into_iter().for_each(|j| j.join().unwrap());
        assert!(on(&kernel).is_empty());
        assert_eq!(owned(&kernel), Value::Null);
    }
}
