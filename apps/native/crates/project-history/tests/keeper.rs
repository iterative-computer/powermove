//! The keeper with the real kernel: saves become versions, a version comes
//! back as an edit, and a kill at any moment leaves the file and its history
//! telling the same story. Nobody is signed in anywhere here. Synthetic
//! projects only.
use pm_kernel::project_files::{ProjectFiles as _, SharedProjectFiles, Sources};
use pm_kernel::{persistence::DiskFormat, session::*, *};
use pm_kernel::project_fonts::*;
use pm_model::json::to_canonical_string;
use pm_model::{Document, Value, json::parse, shared_tree};
use pm_project_history::{
    Inexact, Keeper, ProjectHistory, SAVED, SAVED_OUTSIDE, SavedFile, Version,
};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const PROJECT: &str = r##"{"id":"p","name":"Base","compId":"c","compName":"Main","w":320,"h":180,"fps":30,"dur":1,"bg":"#000000","layers":[],"assets":{},"comps":{},"notes":"mine"}"##;

struct App {
    kernel: Option<Kernel>,
    keeper: Arc<Keeper>,
    profile: PathBuf,
}
impl App {
    fn start(profile: &Path) -> App {
        App::start_with(profile, None)
    }
    fn start_with(profile: &Path, fonts: Option<&Arc<Fonts>>) -> App {
        let keeper = Keeper::start(profile);
        let fonts = fonts.map(|f| SharedProjectFonts(f.clone()));
        let kernel = kernel(profile, Some(SharedProjectFiles(keeper.clone())), fonts);
        App {
            kernel: Some(kernel),
            keeper,
            profile: profile.to_owned(),
        }
    }
    fn kernel(&mut self) -> &mut Kernel {
        self.kernel.as_mut().unwrap()
    }
    fn log(&self, project: &str) -> Vec<Version> {
        assert!(self.keeper.settle(Duration::from_secs(20)));
        history(&self.profile, project).log(100).unwrap()
    }
    /// Newest first: author and message.
    fn said(&self, project: &str) -> Vec<(String, String)> {
        let log = self.log(project).into_iter();
        log.map(|v| (v.author, v.message.trim().to_owned()))
            .collect()
    }
}
fn history(profile: &Path, project: &str) -> ProjectHistory {
    ProjectHistory::open(profile, project).unwrap()
}
/// As importing the file at `path` into it does.
fn brings(profile: &Path, project: &str, path: &Path) {
    history(profile, project).bring(|brought| _ = brought.links.insert(path.into())).unwrap();
}
fn kernel(
    profile: &Path,
    project_files: Option<SharedProjectFiles>,
    fonts: Option<SharedProjectFonts>,
) -> Kernel {
    let mut k = Kernel::new(KernelConfig {
        journal_root: Some(profile.join("journals")),
        project_files,
        fonts,
        ..Default::default()
    });
    k.shell(ShellCall::AttachLibrary {
        profile: profile.into(),
        format: DiskFormat::V1_2,
        electron_profile: None,
    })
    .unwrap();
    k
}
fn open(k: &mut Kernel, id: &str, source: SessionSource) -> SessionHandle {
    let call = ShellCall::Open {
        id: id.into(),
        source,
        electron_profile: None,
    };
    match k.shell(call).unwrap() {
        ShellReply::Opened { session, .. } => session,
        other => panic!("{other:?}"),
    }
}
fn save(k: &mut Kernel, s: &SessionHandle) {
    k.shell(ShellCall::Save(s.clone())).unwrap();
}
fn save_as(k: &mut Kernel, s: &SessionHandle, path: &Path) {
    k.shell(ShellCall::SaveAs {
        session: s.clone(),
        path: path.into(),
        replace: false,
    })
    .unwrap();
}
fn call(k: &mut Kernel, s: &SessionHandle, by: Caller, call: Call) {
    let reply = k.handle(&s.project, Request::new(by, call)).unwrap();
    assert!(!matches!(reply.reply.unwrap().reply, Reply::Throw(_)));
}
fn rename(k: &mut Kernel, s: &SessionHandle, name: &str, by: Caller) {
    let patch = commands::comps::CompPatch {
        name: Some(name.into()),
        ..Default::default()
    };
    let set = CompCommand::Set {
        patch: Box::new(patch),
    };
    let edit = Call::Transact {
        label: Some("Rename".into()),
        body: vec![set.into()].into(),
        expected_revision: None,
    };
    call(k, s, by, edit);
}
fn agent() -> Caller {
    Caller::realm(7, 1, Origin::Agent)
}
fn project(k: &Kernel, s: &SessionHandle) -> Value {
    k.project(&s.project)
        .unwrap()
        .store()
        .root()
        .unwrap()
        .to_value()
}
fn text<'v>(project: &'v Value, key: &str) -> Option<&'v str> {
    project.get(key).and_then(Value::as_str)
}
fn name(project: &Value) -> String {
    text(project, "name").unwrap().to_owned()
}

#[test]
fn every_save_is_a_version_and_an_earlier_one_comes_back_as_an_edit() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = App::start(dir.path());
    let (one, two) = (dir.path().join("one.pmv"), dir.path().join("two.pmv"));

    let s = open(
        app.kernel(),
        "p",
        SessionSource::New(parse(PROJECT).unwrap()),
    );
    save_as(app.kernel(), &s, &one);
    app.log("p");
    rename(app.kernel(), &s, "By an agent", agent());
    save(app.kernel(), &s);
    app.log("p");
    // Nothing changed: no version.
    save(app.kernel(), &s);
    let you = |m: &str| ("You".to_owned(), m.to_owned());
    let agent = ("Agent via Powermove".to_owned(), SAVED.to_owned());
    assert_eq!(app.said("p"), [agent.clone(), you(SAVED)]);
    // To the person it is their own.
    assert_eq!(pm_project_history::person(&agent.0), "You");

    // Another project, saved beside it.
    let other = open(
        app.kernel(),
        "o",
        SessionSource::New(parse(&PROJECT.replace(r#""id":"p""#, r#""id":"o""#)).unwrap()),
    );
    save_as(app.kernel(), &other, &two);
    let others = (app.log("o")[0].id, std::fs::read(&two).unwrap());

    // The first version comes back, as one step that can be undone.
    let first = app.log("p").pop().unwrap();
    let now = project(app.kernel(), &s);
    let media = Default::default();
    let history = history(dir.path(), "p");
    let restore = history.restore(first.id, &now, &one, &media).unwrap();
    assert_eq!(restore.inexact, []);
    let label = restore.label.clone();
    assert!(label.starts_with("Restore the version from "), "{label}");
    let store = app.kernel().project(&s.project).unwrap().store();
    let (revision, doc) = (store.revision(), store.doc_id());
    call(
        app.kernel(),
        &s,
        Caller::native(),
        restore.clone().call(revision, doc),
    );
    let back = project(app.kernel(), &s);
    assert_ne!(name(&now), name(&back));
    assert_eq!(text(&back, "id"), Some("p"));
    assert_eq!(text(&back, "notes"), Some("mine"), "notes stay on this Mac");
    call(
        app.kernel(),
        &s,
        Caller::native(),
        Call::History(HistoryCall::Undo),
    );
    assert_eq!(name(&project(app.kernel(), &s)), "By an agent");
    call(
        app.kernel(),
        &s,
        Caller::native(),
        Call::History(HistoryCall::Redo),
    );
    save(app.kernel(), &s);
    assert_eq!(app.said("p"), [you(&label), agent, you(SAVED)]);
    let log = app.log("p");
    assert_eq!(log[0].tree, first.tree, "exactly the files it had");

    assert_eq!(app.log("o")[0].id, others.0);
    assert_eq!(std::fs::read(&two).unwrap(), others.1);
}

#[test]
fn a_file_saved_without_history_is_committed_when_it_is_opened() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("one.pmv");
    {
        let mut app = App::start(dir.path());
        let s = open(
            app.kernel(),
            "p",
            SessionSource::New(parse(PROJECT).unwrap()),
        );
        save_as(app.kernel(), &s, &file);
        app.kernel().shell(ShellCall::Close(s)).unwrap();
    }
    // Another Mac, or an app before this one, changes it.
    let elsewhere = tempfile::tempdir().unwrap();
    {
        let mut k = kernel(elsewhere.path(), None, None);
        let s = open(&mut k, "x", SessionSource::File(file.clone()));
        rename(&mut k, &s, "Elsewhere", Caller::native());
        save(&mut k, &s);
        k.shell(ShellCall::Close(s)).unwrap();
    }
    let mut app = App::start(dir.path());
    let s = open(app.kernel(), "p", SessionSource::File(file.clone()));
    let said = app.said("p");
    let outside = ("Powermove".to_owned(), SAVED_OUTSIDE.to_owned());
    assert_eq!(said[0], outside);
    assert_eq!(said.len(), 2);
    app.kernel().shell(ShellCall::Close(s)).unwrap();
    // Opened again as it is: nothing new.
    open(app.kernel(), "p", SessionSource::File(file));
    assert_eq!(app.said("p").len(), 2);
}

#[test]
fn a_copy_in_finder_and_a_save_as_have_histories_of_their_own() {
    let dir = tempfile::tempdir().unwrap();
    let at = |name: &str| dir.path().join(name);
    let mut app = App::start(dir.path());
    let s = open(
        app.kernel(),
        "p",
        SessionSource::New(parse(PROJECT).unwrap()),
    );
    save_as(app.kernel(), &s, &at("one.pmv"));
    let first = app.log("p")[0].id;
    app.kernel().shell(ShellCall::Close(s)).unwrap();
    std::fs::copy(at("one.pmv"), at("one copy.pmv")).unwrap();
    // A copy is its original's workspace's, until it is moved.
    let belongs = |id: &str, to: &str| {
        let to = Some(to.to_owned());
        history(dir.path(), id).update_sidecar(|s| s.workspace = to).unwrap();
    };
    let whose = |id: &str| history(dir.path(), id).sidecar().unwrap().workspace;
    belongs("p", "studio");

    let s = open(app.kernel(), "q", SessionSource::File(at("one copy.pmv")));
    let copy = app.kernel().file_project(&s.project).unwrap().to_owned();
    assert_ne!(copy, "p");
    assert_eq!(whose(&copy).as_deref(), Some("studio"));
    belongs(&copy, "mine");
    assert_eq!(app.log(&copy).len(), 1);
    // Reopened before it was ever saved, it is the same copy.
    app.kernel().shell(ShellCall::Close(s)).unwrap();
    let s = open(app.kernel(), "q", SessionSource::File(at("one copy.pmv")));
    assert_eq!(app.kernel().file_project(&s.project), Some(&*copy));
    rename(app.kernel(), &s, "Copy", Caller::native());
    save(app.kernel(), &s);
    assert_eq!(app.log(&copy).len(), 2);
    assert_eq!(text(&project(app.kernel(), &s), "id"), Some(&*copy));

    save_as(app.kernel(), &s, &at("two.pmv"));
    let two = app.kernel().file_project(&s.project).unwrap().to_owned();
    assert!(two != copy && two != "p");
    assert_eq!(whose(&two).as_deref(), Some("mine"));
    assert_eq!(app.log(&two).len(), 1);
    assert_eq!(app.log(&copy).len(), 2);

    let s = open(app.kernel(), "p", SessionSource::File(at("one.pmv")));
    assert_eq!(app.kernel().file_project(&s.project), Some("p"));
    assert_eq!(app.log("p")[0].id, first);
    assert_eq!(app.log("p").len(), 1);
}

#[test]
fn a_restore_says_what_it_cannot_bring_back() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = App::start(dir.path());
    for name in ["gone.mov", "changed.mov", "same.mov"] {
        std::fs::write(dir.path().join(name), "12345").unwrap();
    }
    let asset = |name: &str| {
        let path = dir.path().join(name);
        format!(
            r#""{name}":{{"id":"{name}","name":"{name}","kind":"video","size":5,"sourcePath":{:?}}}"#,
            path.to_str().unwrap()
        )
    };
    let assets = [asset("gone.mov"), asset("changed.mov"), asset("same.mov")].join(",");
    let with = PROJECT.replace(r#""assets":{}"#, &format!(r#""assets":{{{assets}}}"#));
    let s = open(app.kernel(), "p", SessionSource::New(parse(&with).unwrap()));
    let file = dir.path().join("one.pmv");
    save_as(app.kernel(), &s, &file);
    let first = app.log("p")[0].id;
    let without = parse(PROJECT).unwrap();
    std::fs::remove_file(dir.path().join("gone.mov")).unwrap();
    std::fs::write(dir.path().join("changed.mov"), "changed since").unwrap();

    let history = history(dir.path(), "p");
    let media = Default::default();
    let restore = history.restore(first, &without, &file, &media).unwrap();
    let mut inexact = restore.inexact;
    inexact.sort_by_key(|i| i.to_string());
    let name = |name: &str| name.to_owned();
    assert_eq!(
        inexact,
        [
            Inexact::MediaMissing {
                name: name("gone.mov")
            },
            Inexact::MediaChanged {
                name: name("changed.mov")
            }
        ]
        .into_iter()
        .rev()
        .collect::<Vec<_>>()
    );
    // The paths, which no version holds, came back from this Mac's list.
    let assets = restore.project.get("assets").unwrap();
    assert!(text(assets.get("same.mov").unwrap(), "sourcePath").is_some());
}

#[test]
fn a_save_keeps_the_lists_of_extensions_and_fonts() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = App::start(dir.path());
    let s = open(
        app.kernel(),
        "p",
        SessionSource::New(parse(PROJECT).unwrap()),
    );
    save_as(app.kernel(), &s, &dir.path().join("one.pmv"));
    let first = app.log("p")[0].id;
    let history = history(dir.path(), "p");
    let mut files = history.files(first).unwrap();
    let list = b"{\"extensions\":{}}\n".to_vec();
    files.insert("extensions.lock".into(), list.clone());
    let you = pm_project_history::Author::person(None);
    history.commit(history.head().unwrap(), files, &you, SAVED).unwrap();
    rename(app.kernel(), &s, "Next", Caller::native());
    save(app.kernel(), &s);
    let log = app.log("p");
    assert_eq!(log.len(), 3);
    assert_eq!(
        history.file(log[0].id, "extensions.lock").unwrap(),
        Some(list)
    );
    assert_eq!(history.file(log[0].id, "fonts.lock").unwrap(), None);
}

#[test]
fn an_extension_that_changed_is_a_version_of_its_own() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = App::start(dir.path());
    let uses = Arc::new(std::sync::Mutex::new(r#"{"extensions":{}}"#.to_owned()));
    let now = uses.clone();
    app.keeper.ask_extensions(Box::new(move |_, _, _| Some(parse(&now.lock().unwrap()).unwrap())));
    let glow = |tree: &str| format!(r#"{{"extensions":{{"ext_1":{{"id":"glow","tree":"{tree}"}}}}}}"#);
    let s = open(app.kernel(), "p", SessionSource::New(parse(PROJECT).unwrap()));
    save_as(app.kernel(), &s, &dir.path().join("one.pmv"));
    let history = history(dir.path(), "p");
    let list = |version: &Version| {
        let list = history.file(version.id, "extensions.lock").unwrap();
        list.map(|list| String::from_utf8(list).unwrap())
    };
    assert_eq!(list(&app.log("p")[0]), None, "it uses none");

    // Nothing in the file changes.
    for tree in ["one", "one", "two"] {
        *uses.lock().unwrap() = glow(tree);
        save(app.kernel(), &s);
        app.log("p");
    }
    let log = app.log("p");
    assert_eq!(log.iter().map(list).collect::<Vec<_>>(), [Some(glow("two") + "\n"), Some(glow("one") + "\n"), None]);
    assert_eq!(app.keeper.versioned("p", Duration::from_secs(20)), Ok(true));

    // Once shared, the list is what a push said: only it asks who may know.
    history.update_sidecar(|s| s.cloud_project = Some("cloud".into())).unwrap();
    *uses.lock().unwrap() = glow("private");
    rename(app.kernel(), &s, "Next", Caller::native());
    save(app.kernel(), &s);
    let log = app.log("p");
    assert_eq!((log.len(), list(&log[0])), (4, Some(glow("two") + "\n")));

    // And a save says whose it is, by the name the others know.
    history.update_sidecar(|s| s.me = Some("@ada".into())).unwrap();
    for (name, by, said) in [("Hers", Caller::native(), "@ada"), ("Its", agent(), "@ada’s agent")] {
        rename(app.kernel(), &s, name, by);
        save(app.kernel(), &s);
        assert_eq!(app.log("p")[0].author, said);
    }
}

#[test]
fn a_save_as_takes_the_projects_own_extensions_along_after_a_crash_too() {
    use pm_ext_history::{History, registry::Registry};
    const GLOW: &str = "ext_00000000-0000-4000-8000-000000000001";
    let dir = tempfile::tempdir().unwrap();
    let mut app = App::start(dir.path());
    let s = open(app.kernel(), "p", SessionSource::New(parse(PROJECT).unwrap()));
    save_as(app.kernel(), &s, &dir.path().join("one.pmv"));
    app.log("p");
    let change = |f: &dyn Fn(&mut Registry) -> pm_ext_history::Result<PathBuf>| {
        let held = History::new(dir.path()).lock().unwrap();
        Registry::change(dir.path(), &held, |r| f(r)).unwrap()
    };
    let glow = change(&|r| r.put_copy("p", GLOW, "glow", None));
    std::fs::create_dir_all(&glow).unwrap();
    std::fs::write(glow.join("manifest.json"), "{}").unwrap();

    // The app quits before the keeper gets to it.
    app.keeper.settle(Duration::from_secs(20));
    let busy = History::new(dir.path()).lock().unwrap();
    let two = dir.path().join("two.pmv");
    save_as(app.kernel(), &s, &two);
    let new = app.kernel().file_project(&s.project).unwrap().to_owned();
    let noted = history(dir.path(), &new).sidecar().unwrap().other;
    assert_eq!(noted["copiesFrom"], "p");
    drop(busy);
    app.log(&new);
    let own = |project: &str| Registry::read(dir.path()).unwrap().outside(project);
    assert_eq!(own(&new).len(), 1);
    assert_ne!(own(&new)[0].folder, own("p")[0].folder);
    assert!(own(&new)[0].folder.join("manifest.json").is_file());
    assert!(history(dir.path(), &new).sidecar().unwrap().other.is_empty());

    // As the next start finds one that had only been noted.
    let other = PROJECT.replace(r#""id":"p""#, r#""id":"o""#);
    let file = dir.path().join("three.pmv");
    std::fs::write(&file, &other).unwrap();
    pm_kernel::project_files::ProjectFiles::saved_as(&*app.keeper, "p", "o");
    drop(app);
    let mut app = App::start(dir.path());
    open(app.kernel(), "o", SessionSource::File(file));
    app.log("o");
    assert_eq!(own("o").len(), 1);
}

#[test]
fn a_save_keeps_what_a_pull_said_about_media_that_is_not_here() {
    let dir = tempfile::tempdir().unwrap();
    let with = PROJECT.replace(
        r#""assets":{}"#,
        r#""assets":{"a":{"id":"a","name":"clip","kind":"video","size":6}}"#,
    );
    let mut app = App::start(dir.path());
    let s = open(app.kernel(), "p", SessionSource::New(parse(&with).unwrap()));
    save_as(app.kernel(), &s, &dir.path().join("one.pmv"));
    app.log("p");
    // A version that says what the clip is made of, as a pull leaves it.
    let media = shared_tree::Media::Bytes {
        sha256: "1".repeat(64),
        length: 6,
    };
    let mut facts = shared_tree::Facts::default();
    facts.assets.insert("a".into(), media);
    facts.proxies.insert("a".into(), ("2".repeat(64), 3));
    let now = project(app.kernel(), &s);
    let pulled = shared_tree::split_with(&now, &facts).unwrap().files;
    let history = history(dir.path(), "p");
    let you = pm_project_history::Author::person(None);
    history.commit(history.head().unwrap(), pulled.clone(), &you, SAVED).unwrap();

    rename(app.kernel(), &s, "Next", Caller::native());
    save(app.kernel(), &s);
    let newest = app.log("p")[0].id;
    let files = history.files(newest).unwrap();
    assert_ne!(files["project.json"], pulled["project.json"]);
    assert_eq!(files["assets/a.json"], pulled["assets/a.json"]);
}

#[test]
fn a_shared_project_keeps_the_originals_its_versions_name() {
    let dir = tempfile::tempdir().unwrap();
    let clip = dir.path().join("clip.mov");
    std::fs::write(&clip, "frames").unwrap();
    let with = PROJECT.replace(
        r#""assets":{}"#,
        &format!(
            r#""assets":{{"a":{{"id":"a","name":"clip","kind":"video","size":6,"sourcePath":{:?}}}}}"#,
            clip.to_str().unwrap()
        ),
    );
    let mut app = App::start(dir.path());
    brings(dir.path(), "p", &clip);
    let s = open(app.kernel(), "p", SessionSource::New(parse(&with).unwrap()));
    save_as(app.kernel(), &s, &dir.path().join("one.pmv"));
    app.log("p");
    let history = history(dir.path(), "p");
    let kept = history.dir().join("pending-media");
    assert!(!kept.exists(), "a project that isn't shared keeps nothing");

    history
        .update_sidecar(|s| s.cloud_project = Some("cloud".into()))
        .unwrap();
    rename(app.kernel(), &s, "Shared", Caller::native());
    save(app.kernel(), &s);
    app.log("p");
    let sha256 = history.pending_media().unsent().unwrap();
    let sha256 = sha256.first().expect("the version names the clip").clone();
    // Replaced on the disk before it was sent.
    std::fs::write(&clip, "other").unwrap();
    let kept = history.pending_media().path(&sha256).unwrap();
    assert_eq!(std::fs::read(kept).unwrap(), b"frames");
}

/// Whether anything can be added to the history of `project`, as on a full
/// disk.
fn writable(profile: &Path, project: &str, can: bool) {
    use std::os::unix::fs::PermissionsExt;
    let objects = history(profile, project).dir().join("history/objects");
    let mode = std::fs::Permissions::from_mode(if can { 0o755 } else { 0o555 });
    for folder in std::fs::read_dir(&objects).unwrap().flatten() {
        if folder.path().is_dir() {
            std::fs::set_permissions(folder.path(), mode.clone()).unwrap();
        }
    }
    std::fs::set_permissions(objects, mode).unwrap();
}

#[test]
fn a_version_that_could_not_be_written_is_said_and_made_later() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = App::start(dir.path());
    let s = open(app.kernel(), "p", SessionSource::New(parse(PROJECT).unwrap()));
    save_as(app.kernel(), &s, &dir.path().join("one.pmv"));
    app.log("p");
    let other = PROJECT.replace(r#""id":"p""#, r#""id":"o""#);
    let o = open(app.kernel(), "o", SessionSource::New(parse(&other).unwrap()));

    writable(dir.path(), "p", false);
    rename(app.kernel(), &s, "Not kept yet", Caller::native());
    save(app.kernel(), &s);
    assert!(!app.keeper.settle(Duration::from_secs(20)), "the newest version is an older save");
    let said = app.keeper.versioned("p", Duration::from_secs(20)).unwrap_err();
    assert_eq!(said, pm_project_history::Error::Storage);
    assert_eq!(app.keeper.trouble("p"), Some(said));
    assert_eq!(history(dir.path(), "p").log(9).unwrap().len(), 1);
    // Another project's versions don't wait for it.
    save_as(app.kernel(), &o, &dir.path().join("two.pmv"));
    let until = std::time::Instant::now() + Duration::from_secs(20);
    while history(dir.path(), "o").head().unwrap().is_none() {
        assert!(std::time::Instant::now() < until);
        std::thread::sleep(Duration::from_millis(20));
    }

    // Nobody does anything: it is tried again by itself.
    writable(dir.path(), "p", true);
    while history(dir.path(), "p").log(9).unwrap().len() < 2 {
        assert!(std::time::Instant::now() < until);
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(app.log("p").len(), 2);
    assert_eq!(app.keeper.versioned("p", Duration::from_secs(20)), Ok(true));
    assert_eq!(app.keeper.trouble("p"), None);
}

#[test]
fn a_push_leaves_what_a_save_in_progress_has_kept() {
    let dir = tempfile::tempdir().unwrap();
    let clip = dir.path().join("clip.mov");
    std::fs::write(&clip, "first").unwrap();
    let with = PROJECT.replace(
        r#""assets":{}"#,
        &format!(
            r#""assets":{{"a":{{"id":"a","name":"clip","kind":"video","size":6,"sourcePath":{:?}}}}}"#,
            clip.to_str().unwrap()
        ),
    );
    let mut app = App::start(dir.path());
    brings(dir.path(), "p", &clip);
    let s = open(app.kernel(), "p", SessionSource::New(parse(&with).unwrap()));
    save_as(app.kernel(), &s, &dir.path().join("one.pmv"));
    app.log("p");
    let history = history(dir.path(), "p");
    history.update_sidecar(|s| s.cloud_project = Some("cloud".into())).unwrap();
    rename(app.kernel(), &s, "Shared", Caller::native());
    save(app.kernel(), &s);
    let sent = app.log("p")[0].id;

    // The save has kept the clip and its version isn't written yet.
    std::fs::write(&clip, "second").unwrap();
    writable(dir.path(), "p", false);
    rename(app.kernel(), &s, "Replaced", Caller::native());
    save(app.kernel(), &s);
    app.keeper.settle(Duration::from_secs(20));
    history.set_cloud_head(sent).unwrap();
    history.pending_media().release_sent().unwrap();
    let kept = std::fs::read_dir(history.dir().join("pending-media")).unwrap().flatten();
    let mut kept = kept.map(|file| std::fs::read(file.path()).unwrap());
    assert!(kept.any(|bytes| bytes == b"second"), "the one the save kept");

    writable(dir.path(), "p", true);
    app.log("p");
    let unsent = history.pending_media().unsent().unwrap();
    let sha256 = unsent.first().expect("the version names the clip");
    let kept = history.pending_media().path(sha256).expect("and its bytes are here");
    assert_eq!(std::fs::read(kept).unwrap(), b"second");

    // A small copy waits for the version that names it, too.
    let small = dir.path().join("small.mp4");
    std::fs::write(&small, "tiny").unwrap();
    let newest = |app: &App| history.files(app.log("p")[0].id).unwrap();
    let footage = shared_tree::media(&newest(&app)).unwrap();
    let of = pm_project_history::known_as(&footage["a"]);
    history.note_small(&of, Some(&small)).unwrap();
    let small = history.small_copies()[&of].clone().unwrap().sha256;
    history.set_cloud_head(app.log("p")[0].id).unwrap();
    history.pending_media().release_sent().unwrap();
    assert!(history.pending_media().path(&small).is_some());
    app.keeper.again("p").unwrap();
    assert_eq!(shared_tree::proxies(&newest(&app)).unwrap()["a"].0, small);
    history.set_cloud_head(app.log("p")[0].id).unwrap();
    history.pending_media().release_sent().unwrap();
    assert!(history.pending_media().path(&small).is_none(), "sent");
}

/// The document doesn't hold what small copy an asset has, so a save takes it
/// from the version before.
#[test]
fn a_shared_project_keeps_a_small_copy_until_its_original_is_replaced() {
    let dir = tempfile::tempdir().unwrap();
    let clip = dir.path().join("clip.mov");
    std::fs::write(&clip, "frames").unwrap();
    let with = PROJECT.replace(
        r#""assets":{}"#,
        &format!(
            r#""assets":{{"a":{{"id":"a","name":"clip","kind":"video","size":6,"sourcePath":{:?}}}}}"#,
            clip.to_str().unwrap()
        ),
    );
    let mut app = App::start(dir.path());
    brings(dir.path(), "p", &clip);
    let s = open(app.kernel(), "p", SessionSource::New(parse(&with).unwrap()));
    save_as(app.kernel(), &s, &dir.path().join("one.pmv"));
    app.log("p");
    let history = history(dir.path(), "p");
    history
        .update_sidecar(|s| s.cloud_project = Some("cloud".into()))
        .unwrap();
    rename(app.kernel(), &s, "Shared", Caller::native());
    save(app.kernel(), &s);
    let mut files = history.files(app.log("p")[0].id).unwrap();
    let small = ("d".repeat(64), 2);
    let facts = shared_tree::Facts {
        assets: shared_tree::media(&files).unwrap(),
        proxies: [("a".to_owned(), small.clone())].into(),
        ..Default::default()
    };
    let made = shared_tree::split_with(&parse(&with).unwrap(), &facts).unwrap();
    let asset = "assets/a.json".to_owned();
    files.insert(asset.clone(), made.files[&asset].clone());
    let you = pm_project_history::Author::person(None);
    history.commit(history.head().unwrap(), files, &you, SAVED).unwrap();

    let proxies = |app: &App| {
        let newest = app.log("p")[0].id;
        shared_tree::proxies(&history.files(newest).unwrap()).unwrap()
    };
    rename(app.kernel(), &s, "Next", Caller::native());
    save(app.kernel(), &s);
    assert_eq!(proxies(&app), [("a".to_owned(), small)].into());

    std::fs::write(&clip, "other frames").unwrap();
    rename(app.kernel(), &s, "Replaced", Caller::native());
    save(app.kernel(), &s);
    assert!(proxies(&app).is_empty());
}

/// Stands in for the application's fonts: what the one open project is set in.
#[derive(Default)]
struct Fonts {
    now: Mutex<(Option<Value>, BTreeMap<String, Vec<u8>>)>,
    /// The profile's, of files a project brought.
    cache: Mutex<BTreeMap<String, Vec<u8>>>,
}
impl Fonts {
    /// The project's text is set in these from now on: a font file per
    /// family, or the version of one of Apple's.
    fn set(&self, fonts: &[(&str, Result<&[u8], &str>)]) -> String {
        let mut files = BTreeMap::new();
        let families: Vec<String> = (fonts.iter())
            .map(|(family, font)| match font {
                Ok(file) => {
                    let sha256 = pm_text::project_fonts::sha256_hex(file);
                    files.insert(sha256.clone(), file.to_vec());
                    format!(r#""{family}":{{"Regular":{{"faceIndex":0,"sha256":"{sha256}"}}}}"#)
                }
                Err(version) => format!(
                    r#""{family}":{{"400":{{"system":{{"fingerprint":"f","version":"{version}"}}}}}}"#
                ),
            })
            .collect();
        let lock = format!(r#"{{"fonts":{{{}}}}}"#, families.join(","));
        *self.now.lock().unwrap() = (Some(parse(&lock).unwrap()), files);
        format!("{lock}\n")
    }
    /// The families drawn now, with the files they are drawn from.
    fn drawn(&self) -> (String, Vec<Vec<u8>>) {
        let now = self.now.lock().unwrap();
        let lock = to_canonical_string(now.0.as_ref().unwrap());
        (format!("{lock}\n"), now.1.values().cloned().collect())
    }
}
impl ProjectFonts for Fonts {
    fn opened(&self, _: u64, member: Option<&Value>, file: &dyn Fn(&str) -> Option<Vec<u8>>) {
        let empty = || parse(r#"{"fonts":{}}"#).unwrap();
        let lock = member.cloned().unwrap_or_else(empty);
        let text = to_canonical_string(&lock);
        let files = (text.split('"'))
            .filter(|s| pm_text::project_fonts::is_sha256(s))
            .filter_map(|s| Some((s.to_owned(), file(s).or_else(|| self.file(s))?)))
            .collect::<BTreeMap<_, _>>();
        self.cache.lock().unwrap().extend(files.clone());
        *self.now.lock().unwrap() = (Some(lock), files);
    }
    fn carried(&self, _: u64, _: &Arc<Document>, _: bool) -> Option<CarriedFonts> {
        let now = self.now.lock().unwrap();
        let files: BTreeMap<_, _> = (now.1.iter())
            .map(|(sha256, bytes)| (sha256.clone(), bytes.as_slice().into()))
            .collect();
        Some(CarriedFonts {
            member: now.0.clone().filter(|_| !files.is_empty()),
            files,
            lock: now.0.clone(),
        })
    }
    fn now(&self, _: u64) -> Option<Value> {
        self.now.lock().unwrap().0.clone()
    }
    fn file(&self, sha256: &str) -> Option<Vec<u8>> {
        self.cache.lock().unwrap().get(sha256).cloned()
    }
    fn closed(&self, _: u64) {}
    fn look(&self, _: u64, _: &Document) -> Result<FontReport, String> {
        Ok(FontReport::default())
    }
    fn report(&self, _: u64) -> FontReport {
        FontReport::default()
    }
    fn families(&self, _: u64) -> Vec<String> {
        vec![]
    }
    fn accept(&self, _: u64, _: &str) {}
    fn axes(&self, _: u64, _: &str) -> Option<Vec<Axis>> {
        None
    }
}

#[test]
fn a_version_keeps_the_fonts_it_was_set_in_and_brings_them_back() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("one.pmv");
    let fonts = Arc::new(Fonts::default());
    let mut app = App::start_with(dir.path(), Some(&fonts));
    let s = open(
        app.kernel(),
        "p",
        SessionSource::New(parse(PROJECT).unwrap()),
    );
    let lock_of = |id| {
        let bytes = history(dir.path(), "p").file(id, "fonts.lock").unwrap();
        bytes.map(|b| String::from_utf8(b).unwrap())
    };

    // Apple's fonts, which the file itself doesn't name.
    let apple = fonts.set(&[("Avenir", Err("1"))]);
    save_as(app.kernel(), &s, &file);
    assert_eq!(lock_of(app.log("p")[0].id), Some(apple));
    // A font file, another version of Apple's, and nothing else changed.
    let studio: &[u8] = b"a studio's font";
    let with_studio = fonts.set(&[("Avenir", Err("1")), ("Studio", Ok(studio))]);
    save(app.kernel(), &s);
    let second = app.log("p")[0].clone();
    assert_eq!(lock_of(second.id).as_ref(), Some(&with_studio));
    fonts.set(&[("Avenir", Err("1"))]);
    save(app.kernel(), &s);
    app.log("p");
    let newer = fonts.set(&[("Avenir", Err("2"))]);
    save(app.kernel(), &s);
    assert_eq!(lock_of(app.log("p")[0].id).as_ref(), Some(&newer));
    assert_eq!(app.log("p").len(), 4);
    save(app.kernel(), &s);
    assert_eq!(app.log("p").len(), 4, "the same fonts make no version");

    // No project file has the studio's font now: the history does.
    let sha256 = pm_text::project_fonts::sha256_hex(studio);
    let kept = history(dir.path(), "p").fonts().path(&sha256).unwrap();
    assert!(kept.starts_with(dir.path().join("project-history/p")));
    assert_eq!(std::fs::read(&kept).unwrap(), studio);

    let restore = |app: &mut App, s: &SessionHandle| {
        let now = project(app.kernel(), s);
        let history = history(dir.path(), "p");
        let restore = history.restore(second.id, &now, &file, &Default::default());
        let restore = restore.unwrap();
        assert_eq!(restore.inexact, []);
        let store = app.kernel().project(&s.project).unwrap().store();
        let restore = restore.call(store.revision(), store.doc_id());
        call(app.kernel(), s, Caller::native(), restore);
    };
    let step = |k: &mut Kernel, s: &SessionHandle, step| {
        call(k, s, Caller::native(), Call::History(step))
    };
    let studios = (with_studio.clone(), vec![studio.to_vec()]);
    let without = (newer, vec![]);
    restore(&mut app, &s);
    assert_eq!(fonts.drawn(), studios);
    step(app.kernel(), &s, HistoryCall::Undo);
    assert_eq!(fonts.drawn(), without);
    step(app.kernel(), &s, HistoryCall::Redo);
    assert_eq!(fonts.drawn(), studios);

    // A crash before it is saved: the fonts come back with the work.
    app.kernel().durability_barrier().unwrap();
    drop(app);
    let mut app = App::start_with(dir.path(), Some(&fonts));
    let s = open(app.kernel(), "p", SessionSource::File(file.clone()));
    assert_eq!(fonts.drawn().0, studios.0);
    step(app.kernel(), &s, HistoryCall::Undo);
    restore(&mut app, &s);
    save(app.kernel(), &s);
    let log = app.log("p");
    assert_eq!(log[0].tree, second.tree, "exactly the files it had");

    // Undone and saved, the file keeps what the step goes forward to.
    step(app.kernel(), &s, HistoryCall::Undo);
    save(app.kernel(), &s);
    app.log("p");
    app.kernel().shell(ShellCall::Close(s.clone())).unwrap();
    std::fs::remove_file(&kept).unwrap();
    fonts.cache.lock().unwrap().clear();
    let s = open(app.kernel(), "p", SessionSource::File(file.clone()));
    step(app.kernel(), &s, HistoryCall::Redo);
    assert_eq!(fonts.drawn(), studios);

    // A font that is gone is said before anything is restored.
    let now = project(app.kernel(), &s);
    let history = history(dir.path(), "p");
    let restore = history.restore(second.id, &now, &file, &Default::default());
    let gone = restore.unwrap().inexact;
    let family = "Studio".to_owned();
    assert_eq!(gone, [Inexact::FontMissing { family }]);
    assert_eq!(gone[0].to_string(), "The font “Studio” can’t be found.");
}

/// Not a test on its own: saves until it is killed.
#[test]
fn saving_child() {
    let Some(profile) = std::env::var_os("PM_HISTORY_CHILD").map(PathBuf::from) else {
        return;
    };
    let mut app = App::start(&profile);
    let file = profile.join("one.pmv");
    let s = if file.exists() {
        open(app.kernel(), "p", SessionSource::File(file))
    } else {
        let s = open(
            app.kernel(),
            "p",
            SessionSource::New(parse(PROJECT).unwrap()),
        );
        save_as(app.kernel(), &s, &file);
        s
    };
    for n in 0.. {
        let name = format!("{n} of {}", std::process::id());
        rename(app.kernel(), &s, &name, Caller::native());
        save(app.kernel(), &s);
    }
}
#[test]
fn a_kill_while_saving_leaves_the_file_and_its_history_consistent() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("one.pmv");
    let mut versions = 0;
    for round in 0..8u64 {
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "saving_child", "--nocapture"])
            .env("PM_HISTORY_CHILD", dir.path())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        while !file.exists() {
            assert!(child.try_wait().unwrap().is_none(), "the child ended");
            std::thread::sleep(Duration::from_millis(5));
        }
        // However slow the Mac is now, the child saves a few versions first.
        let made = || history(dir.path(), "p").log(1000).unwrap().len();
        let until = Instant::now() + Duration::from_secs(60);
        while made() < versions + 2 {
            assert!(Instant::now() < until, "the child makes no versions");
            std::thread::sleep(Duration::from_millis(5));
        }
        std::thread::sleep(Duration::from_millis(round * 37));
        child.kill().unwrap();
        child.wait().unwrap();

        // Opened as the app opens it next: the newest version is the file.
        let mut app = App::start(dir.path());
        open(app.kernel(), "p", SessionSource::File(file.clone()));
        let log = app.log("p");
        assert!(log.len() >= versions, "no version is lost");
        versions = log.len();
        let history = history(dir.path(), "p");
        let known: SavedFile = history.sidecar().unwrap().file.unwrap();
        let bytes = std::fs::read(&file).unwrap();
        assert_eq!(known.path, file);
        let read = pm_model::container::read_container(&bytes[..], Default::default()).unwrap();
        let split = shared_tree::split(&read.document).unwrap();
        assert_eq!(history.files(log[0].id).unwrap(), split.files);
        for version in &log {
            history.files(version.id).unwrap();
        }
    }
    assert!(versions > 8, "{versions}");
}

/// Who put what in a project goes with it to a file made from it, and only
/// with the very same file outside the app.
#[test]
fn a_copy_knows_what_was_put_in_its_original() {
    let dir = tempfile::tempdir().unwrap();
    let at = |name: &str| dir.path().join(name);
    let mut app = App::start(dir.path());
    let s = open(app.kernel(), "p", SessionSource::New(parse(PROJECT).unwrap()));
    save_as(app.kernel(), &s, &at("one.pmv"));
    app.log("p");
    brings(dir.path(), "p", &at("clip.mov"));
    let brought = |id: &str| history(dir.path(), id).brought();
    let theirs = brought("p");

    save_as(app.kernel(), &s, &at("two.pmv"));
    let two = app.kernel().file_project(&s.project).unwrap().to_owned();
    assert_eq!((two == "p", brought(&two)), (false, theirs.clone()));

    std::fs::copy(at("one.pmv"), at("same.pmv")).unwrap();
    let changed = PROJECT.replace("mine", "someone's");
    std::fs::write(at("says so.pmv"), changed).unwrap();
    let nothing = pm_project_history::Brought { made_here: Some(false), ..Default::default() };
    for (id, file, known) in [("q", "same.pmv", theirs), ("r", "says so.pmv", nothing)] {
        let s = open(app.kernel(), id, SessionSource::File(at(file)));
        let copy = app.kernel().file_project(&s.project).unwrap().to_owned();
        app.log(&copy);
        assert_eq!((copy == "p", brought(&copy)), (false, known), "{file}");
    }
}

/// An import says what it brought the moment it is in the project.
#[test]
fn what_is_imported_is_noted_as_the_persons() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = App::start(dir.path());
    let s = open(app.kernel(), "p", SessionSource::New(parse(PROJECT).unwrap()));
    save_as(app.kernel(), &s, &dir.path().join("one.pmv"));
    let clip = dir.path().join("clip.mov");
    std::fs::write(&clip, "frames").unwrap();
    let archive = media_archive::Archive::open(dir.path()).unwrap();
    let going = std::sync::atomic::AtomicBool::new(false);
    let original = archive.retain_path(&clip, "video/quicktime", &going).unwrap();
    let sha256 = original.hash().to_owned();
    let asset = format!(
        r#""assets":{{"a":{{"id":"a","name":"clip","kind":"video","size":6,"sourcePath":{:?},"originalVersion":{:?}}}}}"#,
        clip.to_str().unwrap(),
        original.version()
    );
    let mut with = project(app.kernel(), &s);
    let assets = parse(&format!("{{{asset}}}")).unwrap().get("assets").unwrap().clone();
    with.as_object_mut().unwrap().insert("assets", assets);
    let admission = MediaAdmission {
        expected_revision: app.kernel().project(&s.project).unwrap().store().revision(),
        project: with,
        label: "Import".into(),
        bindings: vec![MediaBinding { asset: "a".into(), expected: None, original, previous: None }],
        place: vec![],
    };
    let import = Request::new(Caller::native(), Call::AdmitMedia(admission));
    let import = import.with_document(app.kernel().project(&s.project).unwrap().store().doc_id());
    let reply = app.kernel().handle(&s.project, import).unwrap().reply.unwrap().reply;
    assert!(!matches!(reply, Reply::Throw(_)), "{reply:?}");
    let brought = history(dir.path(), "p").brought();
    assert_eq!(brought.files, [sha256].into());
    assert_eq!(brought.links, [clip].into());
    assert!(brought.sequences.is_empty());
}

/// Projects from before any of this was kept name files nobody noted.
#[test]
fn what_the_library_had_before_is_the_persons_own() {
    let dir = tempfile::tempdir().unwrap();
    let at = |name: &str| dir.path().join(name);
    let clip = at("clip.mov");
    std::fs::write(&clip, "frames").unwrap();
    let of = |id: &str| {
        let asset = format!(r#""assets":{{"a":{{"id":"a","name":"clip","kind":"video","sourcePath":{clip:?}}}}}"#);
        PROJECT.replace(r#""id":"p""#, &format!(r#""id":"{id}""#)).replace(r#""assets":{}"#, &asset)
    };
    let mut old = kernel(dir.path(), None, None);
    for id in ["mine", "changed", "moved"] {
        std::fs::write(at(id), of(id)).unwrap();
        open(&mut old, id, SessionSource::File(at(id)));
    }
    for id in ["unsaved", "mixed", "from"] {
        open(&mut old, id, SessionSource::New(parse(&of(id)).unwrap()));
    }
    drop(old);

    let mut app = App::start(dir.path());
    let kept = || std::fs::read_dir(at("project-history")).unwrap().count();
    assert_eq!(kept(), 1, "only noted");
    std::fs::rename(at("moved"), at("moved-too")).unwrap();
    std::fs::write(at("changed"), of("changed").replace("mine", "changed")).unwrap();
    std::fs::write(at("sent"), of("sent")).unwrap();
    std::fs::copy(at("mine"), at("copy")).unwrap();
    let asks = |app: &App, id: &str| {
        app.log(id);
        history(&app.profile, id).unasked().unwrap().len()
    };
    // The copy is opened first, as if it were the project it says it is.
    for (file, id, asked) in [
        ("copy", "mine", 1), ("changed", "changed", 1), ("sent", "sent", 1), ("moved-too", "moved", 0),
    ] {
        open(app.kernel(), file, SessionSource::File(at(file)));
        assert_eq!(asks(&app, id), asked, "{file}");
    }
    let elsewhere = tempfile::tempdir().unwrap();
    std::fs::write(elsewhere.path().join("mine"), of("mine")).unwrap();
    let mut other = App::start(elsewhere.path());
    open(other.kernel(), "mine", SessionSource::File(elsewhere.path().join("mine")));
    assert_eq!(asks(&other, "mine"), 1);

    // Pasting between two of them brings nothing in; from another file it may.
    let sources = Sources::link(&clip);
    app.keeper.copied("from", "unsaved", &sources);
    app.keeper.copied("sent", "mixed", &sources);
    for (id, asked) in [("unsaved", 0), ("mixed", 1)] {
        let library = SessionSource::Library { profile: dir.path().into(), project: id.into() };
        let s = open(app.kernel(), id, library);
        save_as(app.kernel(), &s, &at(&format!("{id}.pmv")));
        assert_eq!(asks(&app, id), asked, "{id}");
    }
}

#[test]
fn a_project_from_before_stays_the_persons_own() {
    let dir = tempfile::tempdir().unwrap();
    let (file, clip) = (dir.path().join("one"), dir.path().join("clip.mov"));
    let asset = format!(r#""assets":{{"a":{{"id":"a","sourcePath":{clip:?}}}}}"#);
    std::fs::write(&file, PROJECT.replace(r#""assets":{}"#, &asset)).unwrap();
    let mut old = kernel(dir.path(), None, None);
    open(&mut old, "p", SessionSource::File(file.clone()));
    drop(old);
    let mut app = App::start(dir.path());
    open(app.kernel(), "p", SessionSource::File(file.clone()));
    drop(app);

    let mut app = App::start(dir.path());
    // Each open finds the media an old project left in the library.
    app.keeper.found(&file, "p", &["a".into()]);
    let s = open(app.kernel(), "p", SessionSource::File(file));
    app.log("p");
    assert!(history(dir.path(), "p").brought().found.is_empty());
    // On a disk that was away, and known all the same.
    std::fs::write(&clip, "frames").unwrap();
    assert!(history(dir.path(), "p").unasked().unwrap().is_empty());
    rename(app.kernel(), &s, "Later", Caller::native());
    save(app.kernel(), &s);
    app.log("p");
    assert!(history(dir.path(), "p").unasked().unwrap().is_empty());
}
