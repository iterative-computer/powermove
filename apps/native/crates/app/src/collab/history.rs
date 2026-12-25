//! Project History…: the versions the app keeps of the open project's saves,
//! and bringing one back as an edit.
use super::{
    extensions::called,
    held,
    history_sheet::{self, Back, Chosen, Entry, Listed},
    invite_sheet::refused,
};
use crate::{project_extensions::Inventory, session::Controller};
use gpui::{AppContext as _, Context};
use pm_compat_runner::shared_mac::OpenProject;
use pm_kernel::{Call, Caller, KernelHandle, Reply, Request, Snapshot, actor::Published};
use pm_mcp::extension_lock::{ExtensionLock, Locked};
use pm_project_history::{Error, ObjectId, ProjectHistory, SAVED, Session};
use serde_json::{Value, json};
use std::{path::Path, sync::Arc};

/// How many versions are read at first, and again for each "Earlier Versions".
const PAGE: usize = 120;
const NOT_RESTORED: &str = "The project wasn’t restored.";
const NO_HISTORY: &str = "The project has no history yet.";

/// What the versions of a project say, newest first. `behind`: the project was
/// saved since the newest.
fn entries(sessions: &[Session], behind: bool) -> Vec<Entry> {
    let entry = |(n, session): (usize, &Session)| {
        let version = session.newest();
        let what = version.message.lines().next().unwrap_or_default().trim();
        Entry {
            id: version.id.to_string(),
            at: version.time,
            by: version.author.clone(),
            what: match what {
                SAVED => String::new(),
                _ if what.starts_with(pm_kernel::project_files::RESTORE) => "Restored an earlier version".into(),
                _ => what.to_owned(),
            },
            now: n == 0 && !behind,
        }
    };
    sessions.iter().enumerate().map(entry).collect()
}
/// The history the open project's saves are kept in.
pub(crate) fn of(profile: &Path, published: &Published) -> Option<ProjectHistory> {
    ProjectHistory::open(profile, published.file_project.as_ref()?).ok()
}

/// Whose versions the sheet lists: the project's, or one's of its extensions.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Looking {
    /// By cloud id.
    extension: Option<String>,
    limit: usize,
}

/// Why saves don't become versions, as a person reads it.
fn trouble(why: &Error) -> String {
    let why = match why {
        Error::Storage => "The project itself is saved. Check that your Mac has free space.".to_owned(),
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
    /// File ▸ Project History….
    pub(crate) fn project_history(&mut self, cx: &mut Context<Self>) {
        self.list_history(Looking { limit: PAGE, ..Default::default() }, cx);
    }
    fn list_history(&mut self, looking: Looking, cx: &mut Context<Self>) {
        let Some(published) = self.published.clone() else { return };
        let inventory = Inventory::new(self, &published.snapshot);
        let (profile, at, this) = (self.profile.clone(), self.at(), cx.entity().downgrade());
        let asked = looking.clone();
        let read = cx.background_spawn(async move {
            let Some(history) = of(&profile, &published) else {
                return Ok((project_listed(&[], false, None), vec![]));
            };
            let can: Vec<Locked> = match loaded(&history, &published, |now, before| inventory.lock(now, before).map_err(|e| e.to_string())) {
                Ok(list) => list.entries.into_iter().filter(held::can_hold).collect(),
                // Its own versions can still be read.
                Err(_) => vec![],
            };
            let one = can.iter().position(|x| Some(&x.cloud_id) == asked.extension.as_ref());
            let mut listed = match one {
                Some(n) => {
                    let (entries, older) = held::versions(&profile, &can[n], asked.limit)?;
                    extension_listed(entries, older)
                }
                None => {
                    let sessions = history.sessions(asked.limit).map_err(|e| e.to_string())?;
                    let read: usize = sessions.iter().map(|s| s.versions.len()).sum();
                    let stuck = crate::mcp_services::keeper().and_then(|keeper| keeper.trouble(history.id()));
                    project_listed(&sessions, read >= asked.limit, stuck)
                }
            };
            listed.whose = one.map_or(0, |n| n + 1);
            listed.of = ["This Project".to_owned()].into_iter().chain(can.iter().map(|x| x.id.clone())).collect();
            Ok::<_, String>((listed, can))
        });
        cx.spawn(async move |_, cx| {
            let (listed, can) = match read.await {
                Ok(read) => read,
                Err(why) => {
                    return cx.update(|_| refused("The project’s history can’t be read.", &why, &at.window));
                }
            };
            cx.update(|cx| {
                history_sheet::open(&listed, &at, cx, move |chosen, cx| {
                    let _ = this.update(cx, |v, cx| match chosen {
                        Chosen::Version(id) => match listed.whose.checked_sub(1) {
                            Some(n) => v.use_here(can[n].clone(), &id, cx),
                            None => v.ask_to_restore(&id, cx),
                        },
                        Chosen::Older => v.list_history(Looking { limit: looking.limit + PAGE, ..looking }, cx),
                        Chosen::Of(n) => {
                            let extension = n.checked_sub(1).map(|n| can[n].cloud_id.clone());
                            v.list_history(Looking { extension, limit: PAGE }, cx);
                        }
                    });
                });
            });
        })
        .detach();
    }
    /// Works out what going back to `version` changes, says it, and does it.
    fn ask_to_restore(&mut self, version: &str, cx: &mut Context<Self>) {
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
            Ok((back, call, extensions)) => cx.update(|cx| {
                history_sheet::ask(&back, &at, cx, move |too, cx| {
                    let extensions = if too { extensions } else { vec![] };
                    let _ = this.update(cx, |v, cx| v.apply_restore(call, extensions, cx));
                });
            }),
            Err(why) => cx.update(|_| refused(NOT_RESTORED, &why, &at.window)),
        })
        .detach();
    }
    fn apply_restore(&mut self, call: pm_kernel::Call, extensions: Vec<(Locked, ObjectId)>, cx: &mut Context<Self>) {
        let Some(session) = self.session.clone() else { return };
        let (kernel, window) = (self.kernel.clone(), self.host.borrow().window.clone());
        let done = cx.background_spawn(async move { apply(&kernel, &session.project, call) });
        cx.spawn(async move |this, cx| match done.await {
            Ok(()) if extensions.is_empty() => {}
            Ok(()) => {
                let _ = this.update(cx, |v, cx| v.hold(extensions, None, cx));
            }
            Err(why) => cx.update(|_| refused(NOT_RESTORED, &why, &window)),
        })
        .detach();
    }
    /// An extension's version, for this project alone.
    fn use_here(&mut self, extension: Locked, version: &str, cx: &mut Context<Self>) {
        let Ok(version) = ObjectId::from_hex(version.as_bytes()) else { return };
        let said = format!("This project uses the earlier “{}”. Your other projects don’t change.", called(&extension.id));
        self.hold(vec![(extension, version)], Some(said), cx);
    }
    /// Has the project load each at its version, then says `said`.
    fn hold(&mut self, extensions: Vec<(Locked, ObjectId)>, said: Option<String>, cx: &mut Context<Self>) {
        let Some(history) = self.published.as_ref().and_then(|p| of(&self.profile, p)) else { return };
        let (profile, window) = (self.profile.clone(), self.host.borrow().window.clone());
        let done = cx.background_spawn(async move { hold_all(&profile, &history, &extensions).1 });
        cx.spawn(async move |this, cx| {
            let not = done.await;
            let _ = this.update(cx, |v, cx| {
                v.sharing_changed(cx);
                match said {
                    _ if !not.is_empty() => refused("Not every extension went back.", &not.join("\n"), &window),
                    Some(said) => v.say(said, cx),
                    None => {}
                }
            });
        })
        .detach();
    }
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
/// What going back to `version` changes, the edit that does it, and the
/// extensions that go back with it. `now`: those it loads.
type Prepared = (Back, Call, Vec<(Locked, ObjectId)>);
fn prepare(
    profile: &Path,
    history: &ProjectHistory,
    published: &Published,
    version: ObjectId,
    now: Result<ExtensionLock, String>,
) -> Result<Prepared, String> {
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
    Ok((back, restore.call(published.revision(), published.snapshot.doc_id), then.back))
}
fn apply(kernel: &KernelHandle, project: &str, call: Call) -> Result<(), String> {
    match kernel.call_blocking(project, Request::new(Caller::native(), call)).map_err(|e| e.to_string())?.reply {
        Reply::Applied { .. } => Ok(()),
        Reply::Throw(error) => Err(error.to_string()),
        _ => Err("The project can’t be changed now.".into()),
    }
}
/// Has the project load each at its version: those it does, and why it
/// doesn't the others.
fn hold_all(profile: &Path, history: &ProjectHistory, extensions: &[(Locked, ObjectId)]) -> (Vec<String>, Vec<String>) {
    let workspace = history.sidecar().ok().and_then(|kept| kept.workspace);
    let (mut held, mut not) = (vec![], vec![]);
    for (extension, version) in extensions {
        match held::hold(profile, history.id(), workspace.as_deref(), extension, *version) {
            Ok(()) => held.push(extension.id.clone()),
            Err(why) => not.push(format!("“{}”: {why}", called(&extension.id))),
        }
    }
    pm_compat_runner::host::rescan_all();
    (held, not)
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
pub fn restore_now(project: &OpenProject, args: &Value) -> Result<Value, String> {
    let (published, history, now) = open(project)?;
    let id = args["version"].as_str().unwrap_or_default();
    let version = ObjectId::from_hex(id.as_bytes()).map_err(|_| "That isn’t a version.")?;
    let (extensions, mut inexact) = match args["extension"].as_str() {
        Some(extension) => (vec![(holdable(now, extension)?, version)], vec![]),
        None => {
            let (back, call, extensions) = prepare(&project.profile, &history, &published, version, now)?;
            apply(&project.kernel, &project.session.project, call)?;
            (if args["extensions"] == false { vec![] } else { extensions }, back.inexact)
        }
    };
    let mut held = vec![];
    if !extensions.is_empty() {
        let (done, not) = hold_all(&project.profile, &history, &extensions);
        if done.is_empty() && !args["extension"].is_null() {
            return Err(not.join(" "));
        }
        held = done;
        inexact.extend(not);
    }
    Ok(json!({"restored": id, "extensions": held, "inexact": inexact}))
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
        .map(|x| json!({"id": x.id, "message": x.what, "author": x.by, "at": pm_mcp::utc(x.at.max(0) as u64)}))
        .collect();
    Ok(json!({"more": all.len() > from + versions.len(), "versions": versions, "note": pm_mcp::sharing::NOTE}))
}
fn project_listed(sessions: &[Session], older: bool, stuck: Option<Error>) -> Listed {
    let entries = entries(sessions, stuck.is_some());
    let text = match (stuck, sessions.is_empty()) {
        (Some(why), _) => trouble(&why),
        (None, true) => "Every save of this project becomes a version you can go back to. There are none yet.".into(),
        (None, false) => "Every save is a version you can go back to.".into(),
    };
    Listed {
        title: "Project History".into(),
        text,
        entries,
        older,
        back: "Restore…",
        ..Default::default()
    }
}
fn extension_listed(entries: Vec<Entry>, older: bool) -> Listed {
    Listed {
        title: "Project History".into(),
        text: "Use an earlier version in this project only. Changes to the extension don’t reach the project from then on, until you choose Use the Newest in Settings › Extensions.".into(),
        entries,
        older,
        back: "Use Here",
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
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
        let here = OpenProject { kernel, session, profile, project, keeper, window: Arc::new(Bare) };
        let published = || here.kernel.published(&here.session.project).unwrap();
        let name = || crate::node_string(published().snapshot.root().unwrap().get("name").unwrap()).unwrap().to_owned();
        let rename = |to: &str| {
            let at = published();
            let mut project: Value =
                serde_json::from_str(&pm_model::json::to_canonical_string(&at.snapshot.root().unwrap().to_value())).unwrap();
            project["name"] = json!(to);
            apply(&here.kernel, &here.session.project, Call::TakeShared {
                file_project: Some(here.project.clone()),
                project: pm_model::json::parse(&project.to_string()).unwrap(),
                label: "Edit".into(),
                fonts: None,
                expected_revision: at.snapshot.revision,
                expected_document: at.snapshot.doc_id,
            })
            .unwrap();
        };
        rename("Tuesday");
        here.save().unwrap();
        let tuesday = ProjectHistory::open(&here.profile, &here.project).unwrap().head().unwrap().unwrap().to_string();
        rename("Wednesday");
        here.save().unwrap();
        let said = restore_now(&here, &json!({"version": tuesday})).unwrap();
        assert_eq!((&said["restored"], &said["extensions"]), (&json!(tuesday), &json!([])));
        assert_eq!(name(), "Tuesday");
        let undo = Call::History(pm_kernel::HistoryCall::Undo);
        here.kernel.call_blocking(&here.session.project, Request::new(Caller::native(), undo)).unwrap();
        assert_eq!(name(), "Wednesday");
        assert_eq!(restore_now(&here, &json!({"version": "yesterday"})).unwrap_err(), "That isn’t a version.");
        assert!(restore_now(&here, &json!({"version": "0".repeat(40)})).is_err());
        let glow = json!({"version": tuesday, "extension": "glow"});
        assert!(restore_now(&here, &glow).is_err() && extension_versions(&here, &glow).is_err());
        assert_eq!(name(), "Wednesday");
    }
    #[test]
    fn the_list_says_that_saves_dont_reach_it() {
        let id = ObjectId::from_hex("1".repeat(40).as_bytes()).unwrap();
        let version = pm_project_history::Version {
            id,
            tree: id,
            parent: None,
            author: "Kit".into(),
            local: true,
            agent: false,
            time: 0,
            message: SAVED.into(),
        };
        let sessions = [Session { versions: vec![version] }];
        let stuck = project_listed(&sessions, false, Some(Error::Storage));
        assert!(stuck.text.contains("can’t be saved"));
        // The project has moved on from it, so it can be gone back to.
        assert!(!stuck.entries[0].now);
        let right = project_listed(&sessions, false, None);
        assert!(!right.text.contains("can’t be saved") && right.entries[0].now);
    }
}
