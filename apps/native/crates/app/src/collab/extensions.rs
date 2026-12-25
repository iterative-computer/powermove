//! What the open shared project has to say of the extensions it uses: whose
//! each is, what someone changed in it here, and what can be done about it.
//! Settings › Extensions shows it on the extension's own page.
use super::{
    ask_sheet::{self, Said, Words},
    asking::guests_named,
    invite_sheet::refused,
    told::Told,
};
use crate::{session::Controller, sharing::Ask};
use gpui::{App, AppContext as _, Context};
use pm_cloud_client::{
    shared::{Answers, Extension, GuestChange, State},
    wire::{ExtensionCloudId, Sha1, Time, Uuid, people::Role, sync::ExtensionTree},
};
use pm_ext_history::{
    History, ObjectId, diff,
    registry::{Place, Registry},
};
use pm_project_history::Sidecar;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::Mutex,
};

/// An extension the project loads from outside the person's Library, or a
/// shared project from it.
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
    /// The person's own, which the team's is kept together with.
    pub own: bool,
    /// The version everyone in the project has, as far as this Mac knows.
    pub tree: Option<String>,
}
/// The profile [`called`] looks in, and what it found.
static NAMES: Mutex<(Option<PathBuf>, BTreeMap<String, Manifest>)> = Mutex::new((None, BTreeMap::new()));
/// What an extension's manifest says of it.
#[derive(Clone, Default)]
struct Manifest {
    name: String,
    about: Value,
    contributes: Value,
}
/// Looks in `profile` from now on, and afresh.
pub fn read_names(profile: &Path) {
    *NAMES.lock().unwrap() = (Some(profile.to_owned()), BTreeMap::new());
}
/// What the extension `id` is called: its manifest's name, wherever this Mac
/// has it, else its id as words.
pub fn called(id: &str) -> String {
    manifest(id).map_or_else(|| pm_surface::label::humanize(id), |manifest| manifest.name)
}
/// The same by its cloud id; "an extension" where this Mac knows none.
pub fn called_in_cloud(id: &str) -> String {
    let (profile, name) = {
        let kept = NAMES.lock().unwrap();
        (kept.0.clone(), kept.1.get(id).map(|found| found.name.clone()))
    };
    if let Some(name) = name {
        return name;
    }
    let known = profile.and_then(|profile| Registry::read(&profile).ok()?.id_of(id));
    let name = known.map_or_else(|| "an extension".to_owned(), |id| called(&id));
    NAMES.lock().unwrap().1.insert(id.to_owned(), Manifest { name: name.clone(), ..Manifest::default() });
    name
}
/// One that isn't here has none, and one that arrives later has it then.
fn manifest(id: &str) -> Option<Manifest> {
    let mut kept = NAMES.lock().unwrap();
    let (Some(profile), known) = &mut *kept else { return None };
    if let Some(manifest) = known.get(id) {
        return Some(manifest.clone());
    }
    let own = pm_ext_history::folders(&crate::extensions::roots(profile)).remove(id);
    let theirs = pm_ext_history::registry::outside_folders(profile).into_iter();
    let folders = own.into_iter().chain(theirs.filter(|(theirs, _)| theirs == id).map(|(_, folder)| folder));
    let found = folders.into_iter().find_map(|folder| {
        let mut manifest: Value = serde_json::from_slice(&std::fs::read(folder.join("manifest.json")).ok()?).ok()?;
        let name = Some(manifest["name"].as_str()?.trim().to_owned()).filter(|name| !name.is_empty())?;
        Some(Manifest { name, about: manifest["description"].take(), contributes: manifest["contributes"].take() })
    })?;
    Some(known.entry(id.to_owned()).or_insert(found).clone())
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
/// Blocking. Empty for a project nobody shares that loads the person's own.
pub fn read(profile: &Path, project: &str) -> Vec<Used> {
    let Ok(registry) = Registry::read(profile) else {
        return vec![];
    };
    let library = pm_ext_history::folders(&registry.library_roots());
    let tree = |id: &str| registry.trees(project)?.get(id).cloned();
    let own = |cloud_id: &str| registry.library_folder(registry.workspace(project), cloud_id).is_some();
    let used = |found: pm_ext_history::registry::Outside| Used {
        own: false,
        tree: tree(&found.cloud_id),
        own_copy: matches!(found.place, Place::Project { .. }),
        // Theirs, kept together with it, is no other.
        shadows: library.contains_key(&found.id) && !own(&found.cloud_id),
        team: matches!(found.place, Place::Team { .. }),
        cloud_id: found.cloud_id,
        id: found.id,
    };
    let outside: Vec<Used> = registry.outside(project).into_iter().map(used).collect();
    let mine = registry.uses(project).into_iter().flatten().filter(|(cloud_id, _)| {
        outside.iter().all(|used| used.cloud_id != **cloud_id) && own(cloud_id)
    });
    let mine = mine.map(|(cloud_id, id)| Used {
        cloud_id: cloud_id.clone(),
        id: id.clone(),
        own_copy: false,
        shadows: false,
        team: false,
        own: true,
        tree: tree(cloud_id),
    });
    let mine: Vec<Used> = mine.collect();
    outside.into_iter().chain(mine).collect()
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
    let owner = state.is_some_and(|state| state.role == Role::Owner);
    let mut rows = vec![];
    let mut from = serde_json::Map::new();
    let mut outside = vec![];
    for used in used {
        if !used.own {
            // The Library's list never holds it, so Settings has only this.
            let manifest = manifest(&used.id).unwrap_or_default();
            let name = if manifest.name.is_empty() { used.id.clone() } else { manifest.name };
            outside.push(json!({"id": used.id, "name": name, "about": manifest.about, "contributes": manifest.contributes}));
        }
        let change = changes.iter().find(|(id, ..)| id.as_str() == used.cloud_id);
        if let Some(workspace) = workspace.filter(|_| !used.own) {
            // In the list too, where it waits to be reviewed.
            let by = change.map(|(_, _, _, by)| format!(" · Changed by {}", guests_named(by)));
            from.insert(used.id.clone(), json!(format!("{workspace}{}", by.unwrap_or_default())));
        }
        if blocked(&used.id) {
            let again = if owner { " You can unblock it in Settings › Workspaces." } else { "" };
            let detail = format!("An owner of {whose} blocked this version, so it isn’t loaded.{again}");
            rows.push(row(used, "blocked", "Blocked".into(), &detail));
        } else if let Some((_, _, _, by)) = change {
            let label = format!("Changed by {}", guests_named(by));
            let row = |detail| row(used, "change", label, detail);
            rows.push(match guest {
                true => row("Only this project has the change."),
                false => {
                    let row = row("Only this project has the change. It runs in the sandbox until you add it to the library.");
                    button(row, "see-change", "Review…", &used.cloud_id)
                }
            });
        } else if used.own_copy && !guest {
            let row = row(used, "held", "An Earlier Version".into(), "This project keeps its own copy. Changes to the library don’t reach it.");
            rows.push(button(row, "use-newest", "Use the Newest…", &used.cloud_id));
        }
        if used.team && !used.shadows && !guest {
            let row = row(used, "add", "Your Library".into(), &format!("{} library has it. Yours doesn’t.", super::whose(whose)));
            rows.push(button(row, "add-to-mine", "Add to My Library…", &used.cloud_id));
        }
        if used.shadows && workspace.is_some() {
            let detail = format!("You have another “{}” in your Library. This project uses {}.", self::called(&used.id), super::whose(whose));
            rows.push(row(used, "shadows", "Same Name as Yours".into(), &detail));
        }
        if owner && workspace.is_some() && used.tree.is_some() && !blocked(&used.id) {
            let detail = format!("Blocked, it stops running for everyone in {whose}.");
            rows.push(button(row(used, "block", "This Version".into(), &detail), "block", "Block…", &used.cloud_id));
        }
    }
    json!({"rows": rows, "from": from, "outside": outside})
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
        self.say(format!("This project uses {} {}, not yours.", super::whose(&whose), super::share_sheet::listed(&names)), cx);
    }
    /// Said once a window: what an owner blocked, which stops drawing here.
    pub(crate) fn newly_blocked(&mut self, cx: &mut Context<Self>) -> Option<String> {
        let state = self.sharing_status(cx)?.state.as_ref()?;
        let blocked: Vec<_> = state.blocked.iter().map(|x| (format!("{} {:?}", x.cloud_id, x.tree), called(x.id.as_str()))).collect();
        let told = &mut self.sync.told;
        let new: Vec<String> = blocked.into_iter().filter(|(version, _)| told.insert(version.clone())).map(|(_, name)| name).collect();
        let whose = self.shared_workspace(cx).filter(|_| !new.is_empty())?;
        Some(format!("An owner of {whose} blocked {}, so it doesn’t run.", super::share_sheet::listed(&new)))
    }
    /// The name of the workspace the open project is shared in, if it is.
    pub(super) fn shared_workspace(&self, cx: &App) -> Option<String> {
        #[cfg(debug_assertions)]
        if super::fake_project::used().is_some() {
            return Some("Studio".into());
        }
        let kept = self.shared_sidecar()?;
        let theirs = kept.workspace.and_then(|id| super::workspace(&id, cx).map(|w| w.name.clone()));
        // A guest is in none, and still reads whose the project is.
        let named = || super::lists(cx)?.shared.iter().find(|x| Some(&x.id) == kept.cloud_project.as_ref()).map(|x| x.workspace.clone());
        let name = theirs.or_else(named);
        Some(name.unwrap_or_else(|| "The Workspace".into()))
    }
    fn shared_with(&self, cx: &App) -> Option<(Uuid, String)> {
        Some((super::id(&self.shared_sidecar()?.workspace?).ok()?, self.shared_workspace(cx)?))
    }
    fn shared_sidecar(&self) -> Option<Sidecar> {
        let kept = self.published.as_ref().and_then(|p| super::history::of(&self.profile, p))?;
        kept.sidecar().ok().filter(|kept| kept.cloud_project.is_some())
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
        fact["outside"] = own["outside"].take();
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
            Some("workspaces.add-to-mine") => self.ask_to_add(id, true, cx),
            Some("workspaces.block") => self.ask_to_block(id, cx),
            _ => return false,
        }
        true
    }
    /// The extension called `id` that `is`, for `ask` to put to the person.
    fn for_agent(
        &mut self,
        id: Option<ExtensionCloudId>,
        not: &str,
        told: Told,
        cx: &mut Context<Self>,
        ask: impl FnOnce(&mut Self, ExtensionCloudId, &mut Context<Self>),
    ) {
        match id {
            Some(id) => self.telling(told, cx, |v, cx| ask(v, id, cx)),
            None => told.failed(not),
        }
    }
    fn used_as(&self, id: &str, is: impl Fn(&Used) -> bool) -> Option<ExtensionCloudId> {
        let used = self.sync.used.iter().find(|used| used.id == id && is(used))?;
        ExtensionCloudId::new(&used.cloud_id)
    }
    pub(super) fn agent_reviews(&mut self, id: &str, told: Told, cx: &mut Context<Self>) {
        let changes = self.sharing_status(cx).and_then(|status| Some(&status.state.as_ref()?.guests_changes));
        let change = changes.and_then(|all| all.iter().find(|(_, name, ..)| name.as_str() == id));
        let change = change.map(|(cloud_id, ..)| cloud_id.clone());
        self.for_agent(change, "No guest’s change to that extension waits here.", told, cx, Self::review_change);
    }
    pub(super) fn agent_uses_newest(&mut self, id: &str, told: Told, cx: &mut Context<Self>) {
        let held = self.used_as(id, |used| used.own_copy);
        self.for_agent(held, "This project already uses the newest version of that extension.", told, cx, Self::ask_for_newest);
    }
    pub(super) fn agent_adds(&mut self, id: &str, together: bool, told: Told, cx: &mut Context<Self>) {
        let theirs = self.used_as(id, |used| used.team && !used.shadows);
        self.for_agent(theirs, "This project has no extension of its workspace’s with that id that could be added.", told, cx, |v, id, cx| {
            v.ask_to_add(id, together, cx)
        });
    }
    pub(super) fn agent_keeps_together(&mut self, id: &str, told: Told, cx: &mut Context<Self>) {
        let theirs = self.used_as(id, |used| used.team);
        self.for_agent(theirs, "This project uses no extension of its workspace’s with that id.", told, cx, |v, id, cx| {
            v.ask_cloud(Ask::KeepTogether(id, Answers::default()), cx)
        });
    }
    /// Stops the version everyone has now, for the whole workspace.
    fn ask_to_block(&mut self, id: ExtensionCloudId, cx: &mut Context<Self>) {
        let used = self.sync.used.iter().find(|x| x.cloud_id == id.as_str());
        let tree = used.and_then(|used| ObjectId::from_hex(used.tree.as_ref()?.as_bytes()).ok()).map(Sha1);
        let (Some(tree), Some((workspace, whose))) = (tree, self.shared_with(cx)) else { return };
        let version = ExtensionTree::new(&id, tree);
        let window = self.settings_window(cx);
        let message = format!("Block this version of “{}”?", self.called(&id));
        let why = format!(
            "It stops running for everyone in {whose}, in every project, and so does anything made from it. An owner can unblock it in Settings › Workspaces."
        );
        let this = cx.entity().downgrade();
        super::settings::confirm(&window.clone(), message, why, "Block", cx, move |cx| {
            let block = move |cloud: &pm_cloud_client::Cloud| cloud.block(&workspace, &version);
            super::run(cx, block, move |answer, cx| match answer {
                Ok(()) => {
                    super::settings::refresh(cx);
                    let _ = this.update(cx, |v, cx| v.look_again(cx));
                }
                Err(error) => refused("Nothing was blocked.", &super::why(&error), &window),
            });
        });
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
        let told = std::mem::take(&mut self.sync.agent);
        let (at, this) = (self.at_extensions(&told, cx), cx.entity().downgrade());
        cx.defer(move |cx| {
            ask_sheet::open(words, &at, cx, move |said, cx| {
                let Said::Answer(add) = said else { return };
                let _ = this.update(cx, |v, cx| match (add, shared) {
                    (true, _) => v.telling(told, cx, |v, cx| v.ask_cloud(Ask::AddGuestChange(id, Answers::default()), cx)),
                    (_, true) => v.telling(told, cx, |v, cx| v.ask_cloud(Ask::UseNewest(id), cx)),
                    _ => v.let_go(id, told, cx),
                });
            });
        });
    }
    /// The same for a project nobody shared, which needs no account.
    fn let_go(&mut self, id: ExtensionCloudId, told: Told, cx: &mut Context<Self>) {
        let Some(project) = self.shared_file() else { return };
        let (profile, window) = (self.profile.clone(), self.at_extensions(&told, cx).window);
        let done = cx.background_spawn(async move { super::held::let_go(&profile, &project, id.as_str()) });
        cx.spawn(async move |this, cx| {
            let done = done.await;
            let _ = this.update(cx, |v, cx| match done {
                Ok(()) => {
                    told.done(Value::Null);
                    v.read_used(cx)
                }
                Err(why) => {
                    told.failed(&why);
                    refused("Nothing was changed.", &why, &window)
                }
            });
        })
        .detach();
    }
    /// A team's extension for the person's other projects too.
    fn ask_to_add(&mut self, id: ExtensionCloudId, together: bool, cx: &mut Context<Self>) {
        let whose = self.shared_workspace(cx).unwrap_or_else(|| "The workspace".into());
        let mut words = Words::new(
            format!("Add “{}” to Your Library?", self.called(&id)),
            "You get a copy of your own, for all your projects.",
        );
        words.options = super::asking::together_or_not(&whose, true, false);
        words.chosen = words.options.iter().position(|option| option.answer == together).unwrap_or_default();
        words.yes = Some(("Add", None));
        let told = std::mem::take(&mut self.sync.agent);
        let (at, this) = (self.at_extensions(&told, cx), cx.entity().downgrade());
        cx.defer(move |cx| {
            let asks = at.clone();
            ask_sheet::open(words, &at, cx, move |said, cx| {
                let Said::Answer(together) = said else { return };
                let add = move |told: Told, cx: &mut App| {
                    let ask = Ask::AddToMine(id, together, Answers::default());
                    let _ = this.update(cx, |v, cx| v.telling(told, cx, |v, cx| v.ask_cloud(ask, cx)));
                };
                if !together {
                    return add(told, cx);
                }
                // The person signs for what then reaches both.
                let window = asks.window.clone();
                super::person::ready(asks, cx, move |ready, cx| match ready {
                    Ok(()) => add(told, cx),
                    Err(why) => {
                        told.failed(&why);
                        refused("Nothing was changed.", &why, &window)
                    }
                });
            });
        });
    }
    fn ask_cloud(&mut self, ask: Ask, cx: &mut Context<Self>) {
        if !self.share(ask, cx) {
            const WHY: &str = "Sign in, and wait for a push or a pull of this project to end. Then try again.";
            let told = std::mem::take(&mut self.sync.agent);
            told.failed(WHY);
            refused("Nothing was changed.", WHY, &self.at_extensions(&told, cx).window);
        }
    }
    /// Reads the guests' changes, to then ask about the one of `id`.
    pub(super) fn review_change(&mut self, id: ExtensionCloudId, cx: &mut Context<Self>) {
        self.sync.reviewing = Some(id);
        self.ask_cloud(Ask::ReadGuestChanges, cx);
    }
    pub(super) fn guest_changes(&mut self, changes: Vec<GuestChange>, cx: &mut Context<Self>) {
        let Some(id) = self.sync.reviewing.take() else {
            self.sync.agent = Told::default();
            return;
        };
        self.sync.change = changes.into_iter().find(|change| change.extension.cloud_id == id);
        if self.sync.change.is_none() {
            const SETTLED: &str = "Someone has settled that change already.";
            std::mem::take(&mut self.sync.agent).failed(SETTLED);
            return self.say(SETTLED.into(), cx);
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

#[cfg(test)]
mod tests {
    use super::*;
    use pm_cloud_client::{
        shared::Behind,
        wire::{ExtensionId, Sha1, people::Role, sync::Guests},
    };
    const ID: &str = "ext_00000000-0000-4000-8000-000000000001";
    fn used(own_copy: bool, shadows: bool) -> Used {
        let tree = Some("a".repeat(40));
        Used { cloud_id: ID.into(), id: "soft-glow".into(), own_copy, shadows, team: !own_copy, own: false, tree }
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
        let outside = json!([{"id": "soft-glow", "name": "soft-glow", "about": null, "contributes": null}]);
        assert_eq!(shown, json!({"rows": [], "from": {"soft-glow": "Studio"}, "outside": outside}));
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
        assert_eq!(shown["from"]["soft-glow"], "Studio · Changed by Kit");
        // The guest reads of it and can't settle it.
        let shown = fact(&[used(true, false)], Some(&state(Role::Guest, true)), Some("Studio"));
        assert_eq!(shown["rows"][0]["action"], Value::Null);
    }
    #[test]
    fn an_owner_can_block_what_a_project_uses_their_own_too() {
        let shown = fact(&[used(true, false)], Some(&state(Role::Owner, true)), Some("Studio"));
        let actions: Vec<_> = shown["rows"].as_array().unwrap().iter().map(|row| row["action"].as_str()).collect();
        assert_eq!(actions, [Some("workspaces.see-change"), Some("workspaces.block")]);
        let own = Used { team: false, own: true, ..used(false, false) };
        let shown = fact(std::slice::from_ref(&own), Some(&state(Role::Owner, false)), Some("Studio"));
        assert_eq!((shown["rows"].as_array().unwrap().len(), &shown["rows"][0]["action"]), (1, &json!("workspaces.block")));
        assert_eq!((&shown["from"], &shown["outside"]), (&json!({}), &json!([])));
        // Nothing to block with nobody to stop it for, or for a member.
        assert_eq!(fact(std::slice::from_ref(&own), None, None)["rows"], json!([]));
        assert_eq!(fact(&[own], Some(&state(Role::Member, false)), Some("Studio"))["rows"], json!([]));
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
