//! Project History…: the versions the app keeps of the open project's saves,
//! and bringing one back as an edit.
use pm_environment::here;
use super::{
    extensions::called,
    held,
    history_sheet::{self, Back, Chosen, Entry, Listed},
    invite_sheet::refused,
};
use crate::{project_extensions::Inventory, see_changes::Pulled, session::Controller, sharing::Ask, versions::State};
use gpui::{AppContext as _, Context};
use pm_cloud_client::{
    shared::{Earlier, GoBack, Shared, WentBack},
    wire::{ExtensionCloudId, ExtensionId},
};
use pm_compat_runner::shared_mac::OpenProject;
use pm_kernel::{Snapshot, actor::Published};
use pm_mcp::extension_lock::{ExtensionLock, Locked};
use pm_panel_timeline::changes::Came;
use pm_project_history::{Error, ObjectId, ProjectHistory, SAVED};
use serde_json::{Value, json};
use std::{path::Path, sync::Arc};

/// How many versions are read at first, and again for each "Earlier Versions".
const PAGE: usize = 120;
pub(super) const NOT_RESTORED: &str = "The project wasn’t restored.";
pub(super) const NO_HISTORY: &str = "The project has no history yet.";
pub(super) const BUSY: &str = "Wait for what is done to this project now to end. Then try again.";

/// What a version was, by its message: nothing for a save.
pub(super) fn what(message: &str) -> String {
    match message.lines().next().unwrap_or_default().trim() {
        SAVED => String::new(),
        what if what.starts_with(pm_kernel::project_files::RESTORE) => "Restored an earlier version".into(),
        what => what.to_owned(),
    }
}
/// The history the open project's saves are kept in.
pub(crate) fn of(profile: &Path, published: &Published) -> Option<ProjectHistory> {
    ProjectHistory::open(profile, published.file_project.as_ref()?).ok()
}

/// Whose versions the sheet lists.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Looking {
    /// By cloud id; the first of them without.
    extension: Option<String>,
    limit: usize,
}
/// Reads the extensions the open project loads that can go back on their own.
pub(super) struct Loaded {
    inventory: Inventory,
    published: Arc<Published>,
}
impl Loaded {
    pub(super) fn new(of: &Controller, published: &Arc<Published>) -> Self {
        Self { inventory: Inventory::new(of, &published.snapshot), published: published.clone() }
    }
    pub(super) fn read(&self, history: &ProjectHistory) -> Vec<Locked> {
        let lock = |now: &Snapshot, before: &Value| self.inventory.lock(now, before).map_err(|e| e.to_string());
        let list = loaded(history, &self.published, lock);
        list.map(|list| list.entries.into_iter().filter(held::can_hold).collect()).unwrap_or_default()
    }
}

/// Why saves don't become versions, as a person reads it.
pub(super) fn trouble(why: &Error) -> String {
    let why = match why {
        Error::Storage => here!("The project itself is saved. Check that your Mac has free space.").to_owned(),
        why => why.to_string(),
    };
    format!("This project’s history can’t be saved. {why} Powermove keeps trying.")
}
/// What to say of the save of `project` just made: nothing new until one has
/// become a version again.
fn news(told: &mut Option<String>, project: &str, made: Result<bool, Error>) -> Option<String> {
    let same = told.as_deref() == Some(project);
    match made {
        Err(why) if !same => {
            *told = Some(project.to_owned());
            Some(trouble(&why))
        }
        Ok(true) if same => {
            *told = None;
            None
        }
        _ => None,
    }
}

impl Controller {
    /// Says so, once, when the save just made can't be written to the
    /// project's history: the file is fine, and the version is made as soon as
    /// it can be.
    pub(crate) fn tell_history_trouble(&mut self, cx: &mut Context<Self>) {
        let project = self.session.as_ref().and_then(|session| {
            self.kernel.published(&session.project)?.file_project.clone()
        });
        let (Some(project), Some(keeper), session) =
            (project, crate::mcp_services::keeper(), self.session.clone())
        else {
            return;
        };
        let made = cx.background_spawn(async move {
            let made = keeper.versioned(&project, std::time::Duration::from_secs(60));
            // Tried once more since, and it may be right by now.
            let made = made.or_else(|_| keeper.trouble(&project).map_or(Ok(true), Err));
            (project, made)
        });
        cx.spawn(async move |this, cx| {
            let (project, made) = made.await;
            let _ = this.update(cx, |v, cx| {
                // The window shows another project by now: not its notice.
                if v.session == session
                    && let Some(said) = news(&mut v.history_told, &project, made)
                {
                    v.errors.borrow_mut().push("Project History", &said);
                    v.message = said;
                    cx.notify();
                }
            });
        })
        .detach();
    }
    /// The versions of the extensions the project uses.
    pub(super) fn extension_history(&mut self, cx: &mut Context<Self>) {
        self.list_history(Looking { limit: PAGE, ..Default::default() }, cx);
    }
    fn list_history(&mut self, looking: Looking, cx: &mut Context<Self>) {
        let Some(published) = self.published.clone() else { return };
        let extensions = Loaded::new(self, &published);
        let (profile, at, this) = (self.profile.clone(), self.at(), cx.entity().downgrade());
        let asked = looking.clone();
        let read = cx.background_spawn(async move {
            let can = extensions.read(&of(&profile, &published).ok_or(NO_HISTORY)?);
            let one = can.iter().position(|x| Some(&x.cloud_id) == asked.extension.as_ref()).unwrap_or(0);
            let extension = can.get(one).ok_or("This project uses no extension of its own.")?;
            let (entries, older) = held::versions(&profile, extension, asked.limit)?;
            let mut listed = extension_listed(entries, older);
            (listed.whose, listed.of) = (one, can.iter().map(|x| called(&x.id)).collect());
            Ok::<_, String>((listed, can))
        });
        cx.spawn(async move |_, cx| {
            let (listed, can) = match read.await {
                Ok(read) => read,
                Err(why) => {
                    return cx.update(|_| refused("The versions can’t be read.", &why, &at.window));
                }
            };
            cx.update(|cx| {
                history_sheet::open(&listed, &at, cx, move |chosen, cx| {
                    let _ = this.update(cx, |v, cx| match chosen {
                        Chosen::Version(id) => v.use_here(can[listed.whose].clone(), &id, cx),
                        Chosen::Older => v.list_history(Looking { limit: looking.limit + PAGE, ..looking }, cx),
                        Chosen::Of(n) => {
                            let extension = can.get(n).map(|one| one.cloud_id.clone());
                            v.list_history(Looking { extension, limit: PAGE }, cx);
                        }
                    });
                });
            });
        })
        .detach();
    }
    /// Goes back to `version`, which was looked at and is `called` so. Where
    /// not all of it can be as it was, or extensions were others then, that is
    /// asked first.
    pub(super) fn ask_to_restore(&mut self, version: &str, called: String, cx: &mut Context<Self>) {
        let (Some(published), Ok(version)) = (self.published.clone(), ObjectId::from_hex(version.as_bytes())) else {
            return;
        };
        let inventory = Inventory::new(self, &published.snapshot);
        let (profile, at, this) = (self.profile.clone(), self.at(), cx.entity().downgrade());
        let prepared = cx.background_spawn(async move {
            let history = of(&profile, &published).ok_or(NO_HISTORY)?;
            let now = loaded(&history, &published, |now, before| inventory.lock(now, before).map_err(|e| e.to_string()));
            prepare(&profile, &history, &published, version, now)
        });
        cx.spawn(async move |_, cx| match prepared.await {
            Ok((back, to)) if back.inexact.is_empty() && back.extensions.is_empty() => {
                let _ = this.update(cx, |v, cx| v.go_back(to, Some(called), cx));
            }
            Ok((back, mut to)) => cx.update(|cx| {
                history_sheet::ask(&back, &at, cx, move |too, cx| {
                    if !too {
                        to.extensions.clear();
                    }
                    let _ = this.update(cx, |v, cx| v.go_back(to, Some(called), cx));
                });
            }),
            Err(why) => cx.update(|_| refused(NOT_RESTORED, &why, &at.window)),
        })
        .detach();
    }
    /// `called`: the version the project goes back to.
    fn go_back(&mut self, to: GoBack, called: Option<String>, cx: &mut Context<Self>) {
        let was = self.session.as_ref().and_then(|session| self.kernel.published(&session.project));
        if !self.share(Ask::GoBack(Box::new(to)), cx) {
            return refused(NOT_RESTORED, BUSY, &self.host.borrow().window);
        }
        self.sync.restores = called.zip(was);
    }
    /// What came of it.
    pub(super) fn went_back(&mut self, to: &GoBack, went: &WentBack, cx: &mut Context<Self>) {
        let not = stayed(went);
        if !not.is_empty() {
            refused("Not every extension went back.", &not.join("\n"), &self.host.borrow().window);
        } else if let (None, [one]) = (&to.to, &went.held[..]) {
            let id = called(one.as_str());
            self.say(format!("This project uses the earlier “{id}”. Your other projects don’t change."), cx);
        }
        let Some((called, was)) = self.sync.restores.take() else { return };
        let (Some(session), Some(versions)) = (self.session.clone(), self.versions()) else { return };
        let kernel = self.kernel.clone();
        // What is different now, to be looked through.
        let read = cx.background_spawn(async move {
            let now = kernel.published(&session.project)?;
            let was = State::Files(versions.files_of(&was).ok()?);
            let changes = versions.changes(&was, &State::Files(versions.files_of(&now).ok()?)).ok()?;
            Some((changes, (now.snapshot.doc_id, now.revision())))
        });
        cx.spawn(async move |this, cx| {
            let read = read.await;
            let _ = this.update(cx, |v, cx| {
                let said = format!("Restored {called}.");
                let shown = read.is_some_and(|(changes, at)| {
                    let changes = std::sync::Arc::new(changes.into_iter().map(|change| (change, None)).collect());
                    v.show_pulled(Pulled { came: Came::Restored(called), by: None, faces: vec![], changes, at, sent: false }, cx)
                });
                if !shown {
                    v.say(said, cx);
                }
            });
        })
        .detach();
    }
    /// An extension's version, for this project alone.
    fn use_here(&mut self, extension: Locked, version: &str, cx: &mut Context<Self>) {
        let Ok(version) = ObjectId::from_hex(version.as_bytes()) else { return };
        let label = format!("Use the earlier “{}”", called(&extension.id));
        self.go_back(GoBack { to: None, label, extensions: earlier(vec![(extension, version)]) }, None, cx);
    }
}
/// Each as a version to go back to.
fn earlier(extensions: Vec<(Locked, ObjectId)>) -> Vec<Earlier> {
    let ids = |x: &Locked| ExtensionCloudId::new(&x.cloud_id).zip(ExtensionId::new(&x.id));
    let of = |(x, version): (Locked, ObjectId)| {
        let (cloud_id, id) = ids(&x)?;
        Some(Earlier { cloud_id, id, key: x.key, version })
    };
    extensions.into_iter().filter_map(of).collect()
}
/// Why some of them didn't, a line each.
fn stayed(went: &WentBack) -> Vec<String> {
    went.not.iter().map(|(id, why)| format!("“{}”: {why}", called(id.as_str()))).collect()
}
/// The extensions the open project loads, each at the version it is now, as
/// `lock` reads them.
fn loaded(
    history: &ProjectHistory,
    published: &Published,
    lock: impl FnOnce(&Snapshot, &Value) -> Result<ExtensionLock, String>,
) -> Result<ExtensionLock, String> {
    let head = history.head().map_err(|e| e.to_string())?;
    let before = head.map(|head| held::list_of(history, head)).transpose()?.unwrap_or_default();
    lock(&published.snapshot, &before)
}
/// What going back to `version` changes, and what does it. `now`: the
/// extensions it loads.
fn prepare(
    profile: &Path,
    history: &ProjectHistory,
    published: &Published,
    version: ObjectId,
    now: Result<ExtensionLock, String>,
) -> Result<(Back, GoBack), String> {
    let said = |e: Error| e.to_string();
    let project = published.snapshot.root().ok_or("The project is empty.")?.to_value();
    let file = published.path.clone().unwrap_or_default();
    let restore = history.restore(version, &project, &file, &published.media).map_err(said)?;
    // Without them the project still goes back, and draws with what it has
    // now.
    let then = now
        .and_then(|now| held::then(profile, history.id(), &now, &held::list_of(history, version)?))
        .unwrap_or_default();
    let back = Back {
        at: history.version(version).map_err(said)?.time,
        inexact: restore.inexact.iter().map(ToString::to_string).chain(then.not).collect(),
        extensions: then.back.iter().map(|(x, _)| called(&x.id)).collect(),
    };
    let at = (published.snapshot.doc_id, published.revision());
    Ok((back, GoBack { label: restore.label.clone(), to: Some((restore, at)), extensions: earlier(then.back) }))
}
// ── For an agent ────────────────────────────────────────────────────────────

/// The project, its history and the extensions it loads.
type Opened = (Arc<Published>, ProjectHistory, Result<ExtensionLock, String>);
fn open(project: &OpenProject) -> Result<Opened, String> {
    let published = project.kernel.published(&project.session.project).ok_or("The project was closed.")?;
    let history = of(&project.profile, &published).ok_or(NO_HISTORY)?;
    let now = loaded(&history, &published, |now, before| project.window.extensions(now, before));
    Ok((published, history, now))
}
/// The extension called `id`, when the project can keep a version of its own.
fn holdable(now: Result<ExtensionLock, String>, id: &str) -> Result<Locked, String> {
    let mut can = now?.entries.into_iter().filter(held::can_hold);
    can.find(|x| x.id == id).ok_or_else(|| "This project uses no such extension of its own.".into())
}
/// `restore_version`: as the sheets do it, at once.
pub fn restore_now(shared: &Shared<'_>, project: &OpenProject, args: &Value) -> Result<Value, String> {
    let (published, history, now) = open(project)?;
    let id = args["version"].as_str().unwrap_or_default();
    let version = ObjectId::from_hex(id.as_bytes()).map_err(|_| "That isn’t a version.")?;
    let (mut to, mut inexact) = match args["extension"].as_str() {
        Some(extension) => {
            let label = format!("Use the earlier “{}”", called(extension));
            let extensions = earlier(vec![(holdable(now, extension)?, version)]);
            (GoBack { to: None, label, extensions }, vec![])
        }
        None => {
            let (back, to) = prepare(&project.profile, &history, &published, version, now)?;
            (to, back.inexact)
        }
    };
    if args["extensions"] == false && to.to.is_some() {
        to.extensions.clear();
    }
    let went = shared.go_back(&to).map_err(|e| e.to_string())?;
    let not = stayed(&went);
    if went.held.is_empty() && to.to.is_none() {
        return Err(not.join(" "));
    }
    inexact.extend(not);
    Ok(json!({"restored": id, "extensions": went.held, "inexact": inexact}))
}
/// `project_history` versions of one `extension`.
pub fn extension_versions(project: &OpenProject, args: &Value) -> Result<Value, String> {
    let (_, _, now) = open(project)?;
    let extension = holdable(now, args["extension"].as_str().unwrap_or_default())?;
    let (all, _) = held::versions(&project.profile, &extension, usize::MAX)?;
    let from = match args["before"].as_str() {
        None => 0,
        Some(id) => 1 + all.iter().position(|x| x.id == id).ok_or("That version isn’t in the extension’s history.")?,
    };
    let limit = args["limit"].as_u64().unwrap_or(50) as usize;
    let shown = all[from..].iter().take(limit);
    let versions: Vec<Value> = shown
        .map(|x| {
            let at = (x.at > 0).then(|| pm_mcp::utc(x.at as u64));
            json!({"id": x.id, "message": x.what, "author": x.by, "at": at})
        })
        .collect();
    Ok(json!({"more": all.len() > from + versions.len(), "versions": versions, "note": pm_mcp::sharing::NOTE}))
}
fn extension_listed(entries: Vec<Entry>, older: bool) -> Listed {
    Listed {
        title: "Versions of Extensions".into(),
        text: "Use an earlier version in this project only. Changes to the extension don’t reach the project from then on, until you choose Use the Newest in Settings › Mods & Extensions.".into(),
        entries,
        older,
        back: "Use Here",
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pm_compat_runner::shared_mac::{By, Here};
    use pm_kernel::{Call, Caller, Reply, Request};
    #[test]
    fn a_history_that_cant_be_saved_is_said_once() {
        let mut told = None;
        let said = news(&mut told, "p", Err(Error::Storage)).unwrap();
        assert!(said.starts_with("This project’s history can’t be saved. The project itself is saved."), "{said}");
        assert_eq!(news(&mut told, "p", Err(Error::Storage)), None);
        // Still on its way: not known to be right again.
        assert_eq!(news(&mut told, "p", Ok(false)), None);
        assert_eq!(news(&mut told, "p", Err(Error::Storage)), None);
        // Another project's is its own news, and so is one after it was right.
        assert!(news(&mut told, "o", Err(Error::Storage)).is_some());
        assert_eq!(news(&mut told, "o", Ok(true)), None);
        assert!(news(&mut told, "o", Err(Error::Storage)).is_some());
    }
    /// An open project's window, for one that uses no extensions.
    struct Bare;
    impl pm_compat_runner::shared_mac::Window for Bare {
        fn extensions(&self, _: &Snapshot, _: &Value) -> Result<ExtensionLock, String> {
            Err("no extensions here".into())
        }
        fn fonts(&self, _: u64, _: &pm_model::Document) -> Option<pm_text::project_fonts::FontsLock> {
            None
        }
        fn extensions_changed(&self) {}
        fn small_copy(&self, _: &Path, _: &dyn Fn(f64) -> bool) -> Result<Option<std::path::PathBuf>, String> {
            Ok(None)
        }
        fn take_small(&self, _: Vec<(String, std::path::PathBuf)>) {}
        fn files_arrived(&self) {}
    }
    #[test]
    fn an_agent_goes_back_to_a_version_as_one_undo_step() {
        use pm_cloud_client::shared::Mac as _;
        use pm_kernel::{KernelActor, KernelConfig, session::{SessionSource, ShellCall, ShellReply}};
        let dir = tempfile::tempdir().unwrap();
        let profile = dir.path().join("profile");
        let keeper = pm_project_history::Keeper::start(&profile);
        let actor = KernelActor::spawn(KernelConfig {
            journal_root: Some(profile.join("journals")),
            project_files: Some(pm_kernel::project_files::SharedProjectFiles(keeper.clone())),
            ..Default::default()
        });
        crate::mcp::attach(&actor.handle(), &profile).unwrap();
        let named = |name: &str| {
            json!({"id": "p", "name": name, "compId": "main", "compName": "Main", "w": 320, "h": 180, "fps": 30,
                "dur": 5, "bg": "#000000", "layers": [], "assets": {}, "comps": {}})
        };
        let file = dir.path().join("Titles.pmv");
        std::fs::write(&file, named("Monday").to_string()).unwrap();
        let open = ShellCall::Open { id: "p".into(), source: SessionSource::File(file), electron_profile: None };
        let ShellReply::Opened { session, .. } = actor.handle().shell(open).wait().unwrap().unwrap() else {
            panic!("the project opens")
        };
        let kernel = actor.handle();
        let project = kernel.published(&session.project).unwrap().file_project.clone().unwrap();
        let here = Here::alone(OpenProject {
            kernel: kernel.clone(),
            session: session.clone(),
            profile,
            project,
            keeper,
            window: Arc::new(Bare),
        });
        let restore_now = |args: Value| {
            here.shared(By::Agent, |shared| Ok(super::restore_now(shared, &here.mac, &args))).unwrap()
        };
        let published = || kernel.published(&session.project).unwrap();
        let name = || crate::node_string(published().snapshot.root().unwrap().get("name").unwrap()).unwrap().to_owned();
        let rename = |to: &str| {
            let at = published();
            let mut project: Value =
                serde_json::from_str(&pm_model::json::to_canonical_string(&at.snapshot.root().unwrap().to_value())).unwrap();
            project["name"] = json!(to);
            let call = Call::TakeShared {
                file_project: Some(here.mac.project.clone()),
                project: pm_model::json::parse(&project.to_string()).unwrap(),
                label: "Edit".into(),
                fonts: None,
                expected_revision: at.snapshot.revision,
                expected_document: at.snapshot.doc_id,
            };
            let done = kernel.call_blocking(&session.project, Request::new(Caller::native(), call)).unwrap();
            assert!(matches!(done.reply, Reply::Applied { .. }));
        };
        rename("Tuesday");
        here.mac.save().unwrap();
        let tuesday = ProjectHistory::open(&here.mac.profile, &here.mac.project).unwrap().head().unwrap().unwrap().to_string();
        rename("Wednesday");
        here.mac.save().unwrap();
        let said = restore_now(json!({"version": tuesday})).unwrap();
        assert_eq!((&said["restored"], &said["extensions"]), (&json!(tuesday), &json!([])));
        assert_eq!(name(), "Tuesday");
        let undo = Call::History(pm_kernel::HistoryCall::Undo);
        kernel.call_blocking(&session.project, Request::new(Caller::native(), undo)).unwrap();
        assert_eq!(name(), "Wednesday");
        assert_eq!(restore_now(json!({"version": "yesterday"})).unwrap_err(), "That isn’t a version.");
        assert!(restore_now(json!({"version": "0".repeat(40)})).is_err());
        let glow = json!({"version": tuesday, "extension": "glow"});
        assert!(restore_now(glow.clone()).is_err() && extension_versions(&here.mac, &glow).is_err());
        assert_eq!(name(), "Wednesday");
    }
    #[test]
    fn a_version_says_what_it_was_unless_it_was_a_save() {
        assert_eq!(what(SAVED), "");
        assert_eq!(what("Pulled 3 changes\n\nmore"), "Pulled 3 changes");
        assert_eq!(what(&format!("{} abc", pm_kernel::project_files::RESTORE)), "Restored an earlier version");
    }
}
