//! What the open shared project has to say of the extensions it uses: whose
//! each is, what someone changed in it here, and what can be done about it.
//! Settings › Extensions shows it on the extension's own page.
use super::{
    ask_sheet::{self, Said, Words},
    asking::{Say, person_named},
    invite_sheet::refused,
};
use crate::{session::Controller, sharing::Ask};
use gpui::{App, AppContext as _, Context};
use pm_cloud_client::{
    shared::{Answers, Extension, State},
    wire::{ExtensionCloudId, sync::Stamp},
};
use pm_ext_history::{
    History, diff,
    registry::{Place, Registry},
};
use serde_json::{Value, json};
use std::{collections::BTreeSet, path::Path};

/// An extension the project loads from outside the person's Library.
#[derive(Clone, Debug, PartialEq)]
pub struct Used {
    pub cloud_id: String,
    pub id: String,
    /// The project has a copy of its own, at the version somebody went back
    /// to or a guest made.
    pub own_copy: bool,
    /// The person has another of this name, which this project doesn't use.
    pub shadows: bool,
    /// The team's files are here, for the person's Library too.
    pub team: bool,
}
/// Blocking. Empty for a project that loads the person's own alone.
pub fn read(profile: &Path, project: &str) -> Vec<Used> {
    let Ok(registry) = Registry::read(profile) else {
        return vec![];
    };
    let library = pm_ext_history::folders(&registry.library_roots());
    let used = |found: pm_ext_history::registry::Outside| Used {
        own_copy: matches!(found.place, Place::Project { .. }),
        shadows: library.contains_key(&found.id),
        team: matches!(found.place, Place::Team { .. }),
        cloud_id: found.cloud_id,
        id: found.id,
    };
    registry.outside(project).into_iter().map(used).collect()
}
/// What the project's copy of `extension` changed since the version it was
/// made from. `None` when that isn't here to be read. Blocking.
pub fn changed(profile: &Path, project: &str, extension: &Extension) -> Option<Vec<diff::Changed>> {
    let registry = Registry::read(profile).ok()?;
    let id = extension.cloud_id.as_str();
    let outside = registry.outside(project).into_iter().find(|x| x.cloud_id == id)?;
    let new = pm_ext_history::read_folder(&outside.folder).ok()?;
    // Never another version than the one a yes is asked for.
    if pm_ext_history::registry::tree_of(&new).ok()? != extension.tree.0 {
        return None;
    }
    let key = registry.find(&outside.folder)?.key;
    let base = registry.copy(project, id)?.held.clone();
    let old = match base.and_then(|tree| pm_ext_history::ObjectId::from_hex(tree.as_bytes()).ok()) {
        Some(tree) => History::new(profile).files(&key, tree).ok()?,
        // Theirs from the start.
        None => Default::default(),
    };
    Some(diff::changes(&old, &new))
}

fn row(used: &Used, what: &str, label: String, detail: &str) -> Value {
    json!({
        "id": format!("workspaces.extension.{what}.{}", used.cloud_id),
        "section": "extensions", "extension": used.id, "label": label, "detail": detail, "reading": true,
    })
}
fn button(mut row: Value, action: &str, label: &str, target: &str) -> Value {
    row["control"] = json!("action");
    row["action"] = json!(format!("workspaces.{action}"));
    row["actionLabel"] = json!(label);
    row["target"] = json!(target);
    row
}
/// `state` and `workspace`: how the project is shared and whose it is, if it
/// is.
pub fn fact(used: &[Used], state: Option<&State>, workspace: Option<&str>) -> Value {
    let guest = state.is_some_and(|state| state.role.is_guest());
    let blocked = |id: &str| state.is_some_and(|state| state.blocked.iter().any(|x| x.as_str() == id));
    let changes = state.map_or(&[][..], |state| &state.guests_changes);
    let whose = workspace.unwrap_or("The workspace");
    let mut rows = vec![];
    let mut from = serde_json::Map::new();
    for used in used {
        if let Some(workspace) = workspace {
            from.insert(used.id.clone(), json!(workspace));
        }
        let change = changes.iter().find(|(id, ..)| id.as_str() == used.cloud_id);
        if blocked(&used.id) {
            let detail = format!("An owner of {whose} blocked this version, so it isn’t loaded.");
            rows.push(row(used, "blocked", "Blocked".into(), &detail));
        } else if let Some((_, _, _, by)) = change {
            let label = format!("Changed by {}", guests_name(by.as_ref()));
            let detail = "Only this project has the change.";
            let row = row(used, "change", label, detail);
            rows.push(match guest {
                true => row,
                false => button(row, "see-change", "Review…", &used.cloud_id),
            });
        } else if used.own_copy && !guest {
            let row = row(used, "held", "An Earlier Version".into(), "This project keeps its own copy. Changes to the library don’t reach it.");
            rows.push(button(row, "use-newest", "Use the Newest…", &used.cloud_id));
        }
        if used.team && !used.shadows && !guest {
            let row = row(used, "add", "Your Library".into(), &format!("{whose}’s library has it. Yours doesn’t."));
            rows.push(button(row, "add-to-mine", "Add to My Library…", &used.cloud_id));
        }
        if used.shadows && workspace.is_some() {
            let detail = format!("You have another “{}” in your Library. This project uses {whose}’s.", used.id);
            rows.push(row(used, "shadows", "Same Name as Yours".into(), &detail));
        }
    }
    json!({"rows": rows, "from": from})
}
fn guests_name(by: Option<&Stamp>) -> String {
    person_named(by).unwrap_or("a Guest").to_owned()
}

impl Controller {
    fn shared_file(&self) -> Option<String> {
        self.published.as_ref()?.file_project.clone()
    }
    /// Reads again what the project uses, after it changed.
    pub(super) fn read_used(&mut self, cx: &mut Context<Self>) {
        let Some(project) = self.shared_file() else {
            return;
        };
        let (profile, about) = (self.profile.clone(), project.clone());
        let used = cx.background_spawn(async move {
            #[cfg(debug_assertions)]
            if let Some(used) = super::fake_project::used() {
                return used;
            }
            read(&profile, &project)
        });
        cx.spawn(async move |this, cx| {
            let used = used.await;
            let _ = this.update(cx, |v, cx| {
                if v.shared_file().as_ref() == Some(&about) && v.sync.used != used {
                    v.sync.used = used;
                    v.tell_shadows(cx);
                    cx.notify();
                }
            });
        })
        .detach();
    }
    /// Says once a window that a team's extension stands in for the person's.
    fn tell_shadows(&mut self, cx: &mut Context<Self>) {
        let told = &mut self.sync.told;
        let new: Vec<String> =
            (self.sync.used.iter()).filter(|x| x.shadows && told.insert(x.id.clone())).map(|x| x.id.clone()).collect();
        let Some(whose) = self.shared_workspace(cx).filter(|_| !new.is_empty()) else {
            return;
        };
        let names: Vec<&str> = new.iter().map(String::as_str).collect();
        self.say(format!("This project uses {whose}’s {}, not yours.", super::share_sheet::listed(&names)), cx);
    }
    /// The name of the workspace the open project is shared in, if it is.
    fn shared_workspace(&self, cx: &App) -> Option<String> {
        #[cfg(debug_assertions)]
        if super::fake_project::used().is_some() {
            return Some("Studio".into());
        }
        let kept = self.published.as_ref().and_then(|p| super::history::of(&self.profile, p))?;
        let kept = kept.sidecar().ok()?;
        kept.cloud_project?;
        let name = kept.workspace.and_then(|id| super::workspace(&id, cx).map(|w| w.name.clone()));
        Some(name.unwrap_or_else(|| "The Workspace".into()))
    }
    /// Settings' facts: the account's workspaces, and what the open project
    /// says of its extensions.
    pub(crate) fn workspaces_fact(&self, cx: &App) -> Value {
        let mut fact = super::settings::fact(cx);
        if self.sync.used.is_empty() {
            return fact;
        }
        let status = self.session.as_ref().and_then(|s| crate::sharing::status(&s.project, cx));
        let state = status.and_then(|status| status.state.as_ref());
        let mut own = self::fact(&self.sync.used, state, self.shared_workspace(cx).as_deref());
        if let (Some(all), Some(own)) = (fact["rows"].as_array_mut(), own["rows"].as_array_mut()) {
            all.append(own);
        }
        fact["from"] = own["from"].take();
        fact
    }
    /// A button of one of those rows. False: it is another page's.
    pub(crate) fn extension_row(&mut self, input: &Value, cx: &mut Context<Self>) -> bool {
        let Some(id) = input["target"].as_str().and_then(ExtensionCloudId::new) else {
            return false;
        };
        match input["action"].as_str() {
            Some("workspaces.see-change") => {
                self.ask_cloud(Ask::AddGuestChange(id, Answers::default()), cx);
            }
            Some("workspaces.use-newest") => self.ask_for_newest(id, cx),
            Some("workspaces.add-to-mine") => self.ask_to_add(id, cx),
            _ => return false,
        }
        true
    }
    fn called(&self, id: &ExtensionCloudId) -> String {
        let used = self.sync.used.iter().find(|x| x.cloud_id == id.as_str());
        used.map(|x| x.id.clone()).unwrap_or_default()
    }
    /// A held copy may have edits only this project has.
    fn ask_for_newest(&mut self, id: ExtensionCloudId, cx: &mut Context<Self>) {
        let shared = self.shared_workspace(cx).is_some();
        let mut words = Words::new(
            format!("Use the Newest “{}”?", self.called(&id)),
            match shared {
                true => "This project goes back to the library’s version, and gets every change to it from now on. If this copy was edited here, add it to the library first, or those edits stay behind in its history.",
                false => "This project goes back to the version in your Library, and gets every change to it from now on. What was edited here stays behind in its history.",
            },
        );
        words.yes = Some(("Use the Newest", Some(false)));
        words.other = shared.then_some(("Add to Library First", true));
        let (mut at, this) = (self.at(), cx.entity().downgrade());
        at.window = self.settings_window(cx);
        cx.defer(move |cx| {
            ask_sheet::open(words, &at, cx, move |said, cx| {
                let Said::Answer(add) = said else { return };
                let _ = this.update(cx, |v, cx| match (add, shared) {
                    (true, _) => v.ask_cloud(Ask::AddGuestChange(id, Answers::default()), cx),
                    (_, true) => v.ask_cloud(Ask::UseNewest(id), cx),
                    _ => v.let_go(id, cx),
                });
            });
        });
    }
    /// The same for a project nobody shared, which needs no account.
    fn let_go(&mut self, id: ExtensionCloudId, cx: &mut Context<Self>) {
        let Some(project) = self.shared_file() else { return };
        let (profile, window) = (self.profile.clone(), self.settings_window(cx));
        let done = cx.background_spawn(async move { super::held::let_go(&profile, &project, id.as_str()) });
        cx.spawn(async move |this, cx| {
            let done = done.await;
            let _ = this.update(cx, |v, cx| match done {
                Ok(()) => v.read_used(cx),
                Err(why) => refused("Nothing was changed.", &why, &window),
            });
        })
        .detach();
    }
    /// A team's extension for the person's other projects too.
    fn ask_to_add(&mut self, id: ExtensionCloudId, cx: &mut Context<Self>) {
        let whose = self.shared_workspace(cx).unwrap_or_else(|| "The workspace".into());
        let mut words = Words::new(
            format!("Add “{}” to Your Library?", self.called(&id)),
            "You get a copy of your own, for all your projects.",
        );
        words.options = super::asking::together_or_not(&whose, true, false);
        words.yes = Some(("Add", None));
        let (mut at, this) = (self.at(), cx.entity().downgrade());
        at.window = self.settings_window(cx);
        cx.defer(move |cx| {
            let asks = at.clone();
            ask_sheet::open(words, &at, cx, move |said, cx| {
                let Said::Answer(together) = said else { return };
                let add = move |cx: &mut App| {
                    let ask = Ask::AddToMine(id, together, Answers::default());
                    let _ = this.update(cx, |v, cx| v.ask_cloud(ask, cx));
                };
                if !together {
                    return add(cx);
                }
                // The person signs for what then reaches both.
                let window = asks.window.clone();
                super::person::ready(asks, cx, move |ready, cx| match ready {
                    Ok(()) => add(cx),
                    Err(why) => refused("Nothing was changed.", &why, &window),
                });
            });
        });
    }
    fn ask_cloud(&mut self, ask: Ask, cx: &mut Context<Self>) {
        if !self.share(ask, cx) {
            let window = self.settings_window(cx);
            refused("Nothing was changed.", "Sign in, and wait for a push or a pull of this project to end. Then try again.", &window);
        }
    }
    /// A guest's change, with what it changed, to add or undo.
    pub(super) fn review_change(&mut self, words: Words<Say>, extension: Extension, cx: &mut Context<Self>, open: impl FnOnce(Words<Say>, &mut App) + 'static) {
        let (profile, project) = (self.profile.clone(), self.shared_file().unwrap_or_default());
        let read = cx.background_spawn(async move {
            #[cfg(debug_assertions)]
            if super::fake_project::used().is_some() {
                return Some(super::fake_project::changed());
            }
            changed(&profile, &project, &extension)
        });
        cx.spawn(async move |_, cx| {
            let mut words = words;
            match read.await {
                Some(changes) => words.code = changes,
                None => words.text.push_str(" Pull first to read what changed."),
            }
            cx.update(|cx| open(words, cx));
        })
        .detach();
    }
}
/// The ids told of so far, kept while the window is.
pub type Told = BTreeSet<String>;

#[cfg(test)]
mod tests {
    use super::*;
    use pm_cloud_client::{
        shared::Behind,
        wire::{ExtensionId, Sha1, people::Role},
    };
    const ID: &str = "ext_00000000-0000-4000-8000-000000000001";
    fn used(own_copy: bool, shadows: bool) -> Used {
        Used { cloud_id: ID.into(), id: "soft-glow".into(), own_copy, shadows, team: !own_copy }
    }
    fn state(role: Role, change: bool) -> State {
        let stamp = json!({"user": {"id": "kit", "name": "Kit"}, "as": "guest", "at": "2026-12-23T09:30:00.000Z"});
        let by = serde_json::from_value(stamp).ok();
        let one = (
            ExtensionCloudId::new(ID).unwrap(),
            ExtensionId::new("soft-glow").unwrap(),
            Sha1(pm_ext_history::ObjectId::from_hex("1".repeat(40).as_bytes()).unwrap()),
            by,
        );
        State {
            role,
            arriving: false,
            ahead: 0,
            behind: Behind::default(),
            waiting: false,
            guests_changes: if change { vec![one] } else { vec![] },
            blocked: vec![],
        }
    }
    #[test]
    fn a_teams_extension_says_whose_it_is_and_no_more() {
        let shown = fact(&[used(false, false)], Some(&state(Role::Guest, false)), Some("Studio"));
        assert_eq!(shown, json!({"rows": [], "from": {"soft-glow": "Studio"}}));
        // A member can have it for their other projects, unless they have
        // one of that name.
        let shown = fact(&[used(false, false)], Some(&state(Role::Member, false)), Some("Studio"));
        assert_eq!(shown["rows"][0]["action"], "workspaces.add-to-mine");
        let shown = fact(&[used(false, true)], Some(&state(Role::Member, false)), Some("Studio"));
        assert_eq!(shown["rows"].as_array().unwrap().len(), 1);
        assert_eq!(shown["rows"][0]["action"], Value::Null);
    }
    #[test]
    fn a_project_nobody_shared_can_let_go_of_an_earlier_version() {
        let shown = fact(&[used(true, true)], None, None);
        assert_eq!(shown["from"], json!({}));
        assert_eq!(shown["rows"].as_array().unwrap().len(), 1);
        assert_eq!(shown["rows"][0]["action"], "workspaces.use-newest");
    }
    #[test]
    fn a_guests_change_is_a_members_to_review() {
        let shown = fact(&[used(true, false)], Some(&state(Role::Member, true)), Some("Studio"));
        let row = &shown["rows"][0];
        assert_eq!((row["label"].as_str(), row["action"].as_str()), (Some("Changed by Kit"), Some("workspaces.see-change")));
        assert_eq!(shown["rows"].as_array().unwrap().len(), 1);
        // The guest reads of it and can't settle it.
        let shown = fact(&[used(true, false)], Some(&state(Role::Guest, true)), Some("Studio"));
        assert_eq!(shown["rows"][0]["action"], Value::Null);
    }
    #[test]
    fn a_held_version_can_be_let_go_and_a_blocked_one_only_says_so() {
        let mut state = state(Role::Member, false);
        let shown = fact(&[used(true, true)], Some(&state), Some("Studio"));
        assert_eq!(shown["rows"][0]["action"], "workspaces.use-newest");
        assert!(shown["rows"][1]["detail"].as_str().unwrap().contains("uses Studio’s"));
        state.blocked = vec![ExtensionId::new("soft-glow").unwrap()];
        let shown = fact(&[used(true, false)], Some(&state), Some("Studio"));
        assert_eq!((shown["rows"][0]["label"].as_str(), &shown["rows"][0]["action"]), (Some("Blocked"), &Value::Null));
    }
}
