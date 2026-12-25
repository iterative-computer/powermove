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
use pm_kernel::{Caller, Reply, Request, actor::Published};
use pm_mcp::extension_lock::{ExtensionLock, Locked};
use pm_project_history::{Error, ObjectId, ProjectHistory, SAVED, Session};

/// How many versions are read at first, and again for each "Earlier Versions".
const PAGE: usize = 120;
const NOT_RESTORED: &str = "The project wasn’t restored.";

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
pub(super) fn of(profile: &std::path::Path, published: &Published) -> Option<ProjectHistory> {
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
            let can: Vec<Locked> = match loaded(&history, &inventory, &published) {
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
            let said = |e: pm_project_history::Error| e.to_string();
            let history = of(&profile, &published).ok_or("The project has no history yet.")?;
            let now = published.snapshot.root().ok_or("The project is empty.")?.to_value();
            let file = published.path.clone().unwrap_or_default();
            let restore = history.restore(version, &now, &file, &published.media).map_err(said)?;
            // Without them the project still goes back, and draws with what
            // it has now.
            let then = loaded(&history, &inventory, &published)
                .and_then(|now| held::then(&profile, history.id(), &now, &held::list_of(&history, version)?))
                .unwrap_or_default();
            let back = Back {
                at: history.version(version).map_err(said)?.time,
                inexact: restore.inexact.iter().map(ToString::to_string).chain(then.not).collect(),
                extensions: then.back.iter().map(|(x, _)| called(&x.id)).collect(),
            };
            let call = restore.call(published.revision(), published.snapshot.doc_id);
            Ok::<_, String>((back, call, then.back))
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
        let done = cx.background_spawn(async move {
            let request = Request::new(Caller::native(), call);
            match kernel.call_blocking(&session.project, request) {
                Ok(done) => match done.reply {
                    Reply::Applied { .. } => Ok(()),
                    Reply::Throw(error) => Err(error.to_string()),
                    _ => Err("The project can’t be changed now.".into()),
                },
                Err(error) => Err(error.to_string()),
            }
        });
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
        let done = cx.background_spawn(async move {
            let workspace = history.sidecar().ok().and_then(|kept| kept.workspace);
            let mut not = vec![];
            for (extension, version) in &extensions {
                if let Err(why) = held::hold(&profile, history.id(), workspace.as_deref(), extension, *version) {
                    not.push(format!("“{}”: {why}", called(&extension.id)));
                }
            }
            pm_compat_runner::host::rescan_all();
            not
        });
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
/// The extensions the open project loads, each at the version it is now.
fn loaded(history: &ProjectHistory, inventory: &Inventory, published: &Published) -> Result<ExtensionLock, String> {
    let head = history.head().map_err(|e| e.to_string())?;
    let before = head.map(|head| held::list_of(history, head)).transpose()?.unwrap_or_default();
    inventory.lock(&published.snapshot, &before).map_err(|e| e.to_string())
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
    #[test]
    fn the_list_says_that_saves_dont_reach_it() {
        let id = ObjectId::from_hex("1".repeat(40).as_bytes()).unwrap();
        let version = pm_project_history::Version {
            id,
            tree: id,
            parent: None,
            author: "Kit".into(),
            local: true,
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
