//! What the open shared project has to say of the extensions it uses: whose
//! each is, what someone changed in it here, and what can be done about it.
//! Settings › Extensions shows it on the extension's own page.
use super::{
    ask_sheet::{self, Said, Words},
    asking::guests_named,
    invite_sheet::refused,
};
use crate::{session::Controller, sharing::Ask};
use gpui::{App, AppContext as _, Context};
use pm_cloud_client::{
    shared::{Answers, Extension, GuestChange, State},
    wire::{ExtensionCloudId, Time},
};
use pm_ext_history::{
    History, diff,
    registry::{Place, Registry},
};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::Mutex,
};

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
/// The profile [`called`] looks in, and what it found.
static NAMES: Mutex<(Option<PathBuf>, BTreeMap<String, String>)> = Mutex::new((None, BTreeMap::new()));
/// Looks in `profile` from now on, and afresh.
pub fn read_names(profile: &Path) {
    *NAMES.lock().unwrap() = (Some(profile.to_owned()), BTreeMap::new());
}
/// What the extension `id` is called: its manifest's name, wherever this Mac
/// has it, else the id.
pub fn called(id: &str) -> String {
    let mut kept = NAMES.lock().unwrap();
    let (Some(profile), known) = &mut *kept else { return id.to_owned() };
    if let Some(name) = known.get(id) {
        return name.clone();
    }
    let own = pm_ext_history::folders(&crate::extensions::roots(profile)).remove(id);
    let theirs = pm_ext_history::registry::outside_folders(profile).into_iter();
    let folders = own.into_iter().chain(theirs.filter(|(theirs, _)| theirs == id).map(|(_, folder)| folder));
    let mut names = folders.filter_map(|folder| {
        let manifest: Value = serde_json::from_slice(&std::fs::read(folder.join("manifest.json")).ok()?).ok()?;
        Some(manifest["name"].as_str()?.trim().to_owned()).filter(|name| !name.is_empty())
    });
    match names.next() {
        Some(name) => known.entry(id.to_owned()).or_insert(name).clone(),
        // One that arrives later has its name then.
        None => id.to_owned(),
    }
}
/// When version `tree` of what `workspace` calls `cloud_id` was made, if its
/// history here has it. Blocking.
pub fn made(workspace: &str, cloud_id: &str, tree: &str) -> Option<Time> {
    let profile = NAMES.lock().unwrap().0.clone()?;
    let registry = Registry::read(&profile).ok()?;
    let own = registry.library_folder(Some(workspace), cloud_id).and_then(|folder| registry.find(&folder));
    let theirs = || {
        let mut folders = pm_ext_history::registry::outside_folders(&profile).into_iter();
        folders.find_map(|(_, folder)| registry.find(&folder).filter(|found| found.cloud_id == cloud_id))
    };
    let key = own.or_else(theirs)?.key;
    let log = History::new(&profile).log(&key, usize::MAX).ok()?;
    let version = log.iter().find(|version| version.tree.to_string() == tree)?;
    Some(Time(version.time * 1000))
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
    let blocked = |id: &str| state.is_some_and(|state| state.blocked.iter().any(|x| x.id.as_str() == id));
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
            let label = format!("Changed by {}", guests_named(by));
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
            let detail = format!("You have another “{}” in your Library. This project uses {whose}’s.", self::called(&used.id));
            rows.push(row(used, "shadows", "Same Name as Yours".into(), &detail));
        }
    }
    json!({"rows": rows, "from": from})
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
        read_names(&profile);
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
        let names: Vec<String> = new.iter().map(|id| self::called(id)).collect();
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
        if let Some(all) = fact["rows"].as_array_mut() {
            // Over the Macs it is about.
            all.splice(0..0, super::library::rows(cx));
        }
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
                self.review_change(id, cx);
            }
            Some("workspaces.use-newest") => self.ask_for_newest(id, cx),
            Some("workspaces.add-to-mine") => self.ask_to_add(id, cx),
            _ => return false,
        }
        true
    }
    fn called(&self, id: &ExtensionCloudId) -> String {
        let used = self.sync.used.iter().find(|x| x.cloud_id == id.as_str());
        used.map(|x| self::called(&x.id)).unwrap_or_default()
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
    /// Reads the guests' changes, to then ask about the one of `id`.
    pub(super) fn review_change(&mut self, id: ExtensionCloudId, cx: &mut Context<Self>) {
        self.sync.reviewing = Some(id);
        self.ask_cloud(Ask::ReadGuestChanges, cx);
    }
    pub(super) fn guest_changes(&mut self, changes: Vec<GuestChange>, cx: &mut Context<Self>) {
        let Some(id) = self.sync.reviewing.take() else { return };
        self.sync.change = changes.into_iter().find(|change| change.extension.cloud_id == id);
        if self.sync.change.is_none() {
            return self.say("Someone has settled that change already.".into(), cx);
        }
        self.ask_cloud(Ask::AddGuestChange(id, Answers::default()), cx);
    }
    /// What `extension`'s change is, line by line. `None` for another
    /// version than the one just read: a yes is never asked for unseen code.
    pub(super) fn changed(&mut self, extension: &Extension) -> Option<Vec<diff::Changed>> {
        let change = self.sync.change.take().filter(|change| change.extension == *extension)?;
        Some(diff::changes(&change.before, &change.after))
    }
}
/// The ids told of so far, kept while the window is.
pub type Told = BTreeSet<String>;

#[cfg(test)]
mod tests {
    use super::*;
    use pm_cloud_client::{
        shared::Behind,
        wire::{ExtensionId, Sha1, people::Role, sync::Guests},
    };
    const ID: &str = "ext_00000000-0000-4000-8000-000000000001";
    fn used(own_copy: bool, shadows: bool) -> Used {
        Used { cloud_id: ID.into(), id: "soft-glow".into(), own_copy, shadows, team: !own_copy }
    }
    fn state(role: Role, change: bool) -> State {
        let stamp = json!({"user": {"id": "kit", "name": "Kit"}, "as": "guest", "at": "2026-12-23T09:30:00.000Z"});
        let by = Guests::from(vec![serde_json::from_value(stamp).unwrap()]);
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
        let (cloud_id, id, tree, _) = self::state(Role::Member, true).guests_changes.remove(0);
        state.blocked = vec![Extension { cloud_id, id, tree }];
        let shown = fact(&[used(true, false)], Some(&state), Some("Studio"));
        assert_eq!((shown["rows"][0]["label"].as_str(), &shown["rows"][0]["action"]), (Some("Blocked"), &Value::Null));
    }
}
