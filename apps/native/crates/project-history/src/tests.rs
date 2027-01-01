use super::{
    keeper::{Look, record},
    pull::{Pull, Recovery, Steps, unfinished},
    undone::{Brought, Maker, undone},
    *,
};
use pm_kernel::{project_files::{ProjectFileSeen, ProjectFiles, Seen}, project_io::FileVersion};
use std::{
    cell::RefCell,
    os::unix::fs::MetadataExt,
    panic::{AssertUnwindSafe, catch_unwind},
    rc::Rc,
};

mod branches;

fn me() -> Author {
    Author::person(Some("Jo"))
}
fn files(entries: &[(&str, &str)]) -> Files {
    entries
        .iter()
        .map(|(p, d)| (p.to_string(), d.as_bytes().to_vec()))
        .collect()
}
fn project(text: &str) -> Files {
    files(&[("project.json", text), ("comps/a/comp.json", "{}\n")])
}
fn saved(path: &Path) -> SavedFile {
    let meta = fs::metadata(path).unwrap();
    SavedFile {
        path: path.into(),
        sha256: media::hash(path).unwrap(),
        device: meta.dev(),
        inode: meta.ino(),
    }
}
fn crash(at: Fault, work: impl FnOnce()) {
    FAULT.set(Some(at));
    assert!(catch_unwind(AssertUnwindSafe(work)).is_err(), "{at:?}");
}
struct Setup {
    profile: tempfile::TempDir,
    history: ProjectHistory,
}
fn setup() -> Setup {
    let profile = tempfile::tempdir().unwrap();
    let history = ProjectHistory::open(profile.path(), "p1").unwrap();
    Setup { profile, history }
}
/// A version read from `file`.
fn noted(history: &ProjectHistory, text: &str, message: &str, file: SavedFile) -> Result<Committed> {
    history.make(history.head()?, project(text), &me(), message, Some(file), None, false)
}
impl Setup {
    fn commit(&self, files: Files, author: &Author, message: &str) -> Result<Committed> {
        self.history.commit(self.history.head()?, files, author, message)
    }
    fn save(&self, text: &str) -> ObjectId {
        self.commit(project(text), &me(), SAVED)
            .unwrap()
            .id()
    }
    fn write(&self, name: &str, bytes: &str) -> PathBuf {
        let path = self.profile.path().join(name);
        fs::write(&path, bytes).unwrap();
        path
    }
}

#[test]
fn versions_come_back_exactly_and_the_same_files_make_no_version() {
    let s = setup();
    assert!(s.history.log(9).unwrap().is_empty());
    assert!(!s.history.dir().exists(), "reading makes nothing");
    let one = s.save("one");
    let two = s.save("two");
    let file = saved(&s.write("a.pmv", "two"));
    let again = noted(&s.history, "two", SAVED, file.clone()).unwrap();
    assert_eq!(again, Committed::Already(two));
    assert_eq!(s.history.sidecar().unwrap().file, Some(file));
    assert_eq!(s.history.files(one).unwrap(), project("one"));
    assert_eq!(s.history.files(two).unwrap(), project("two"));
    let log: Vec<_> = s.history.log(9).unwrap().iter().map(|v| v.id).collect();
    assert_eq!(log, [two, one]);
    // Another project is another history.
    let other = ProjectHistory::open(s.profile.path(), "p2").unwrap();
    assert_eq!(other.head().unwrap(), None);
    for bad in ["", "..", "a/b", ".hidden", "é"] {
        assert_eq!(
            ProjectHistory::open(s.profile.path(), bad).unwrap_err(),
            Error::BadId
        );
    }
}

#[test]
fn versions_that_are_much_alike_read_each_file_once() {
    let s = setup();
    let many = |last: &str| -> Files {
        let layers = (0..300).map(|n| (format!("comps/a/layers/{n}.json"), format!("layer {}", n % 200).into_bytes()));
        layers.chain([("project.json".to_owned(), last.as_bytes().to_vec())]).collect()
    };
    let [one, two] = ["one", "two"].map(|last| s.commit(many(last), &me(), SAVED).unwrap().id());
    let history = ProjectHistory::open(s.profile.path(), "p1").unwrap().remembering();
    let read = || history.read.as_ref().unwrap().lock().unwrap().len();
    assert_eq!(history.files(one).unwrap(), many("one"));
    assert_eq!(read(), 201, "the same file in two places is one");
    assert_eq!(history.files(two).unwrap(), many("two"));
    assert_eq!(read(), 202, "only what the other hasn't");
    // One that isn't there is said, however many are read at a time.
    let three = s.commit(many("three"), &me(), SAVED).unwrap().id();
    let objects = s.history.dir().join("history/objects");
    let gone = s.profile.path().join("gone");
    fs::rename(&objects, &gone).unwrap();
    fs::create_dir_all(objects.join("pack")).unwrap();
    assert!(history.files(three).is_err());
}

#[test]
fn a_lock_a_kill_left_behind_stops_no_later_version() {
    let s = setup();
    let first = s.commit(project("one"), &me(), SAVED);
    let first = first.unwrap().id();
    let lock = s.history.dir().join("history/refs/heads/main.lock");
    fs::write(&lock, "").unwrap();
    let second = s.commit(project("two"), &me(), SAVED);
    assert_ne!(second.unwrap().id(), first);
    assert_eq!(s.history.log(9).unwrap().len(), 2);
    assert!(!lock.exists());
    // One made from the version before it would take back what it says.
    let late = s.history.commit(Some(first), project("late"), &me(), SAVED);
    assert_eq!(late.unwrap_err(), Error::Moved);
    assert_eq!(s.history.log(9).unwrap().len(), 2);
}

#[test]
fn a_large_first_version_is_one_file_and_later_ones_only_what_changed() {
    let s = setup();
    let mut files = project("large");
    for n in 0..300 {
        files.insert(
            format!("comps/a/layers/{n}.json"),
            format!("{{\"n\":{n}}}").into_bytes(),
        );
    }
    let commit = |files: &Files| s.commit(files.clone(), &me(), SAVED);
    let first = commit(&files).unwrap().id();
    let objects = s.history.dir().join("history/objects");
    let count = |folder: &Path| {
        let mut n = 0;
        for entry in fs::read_dir(folder).unwrap().flatten() {
            if entry.file_name().len() == 2 {
                n += fs::read_dir(entry.path()).unwrap().count();
            }
        }
        n
    };
    assert_eq!(count(&objects), 1, "the version itself");
    // The pack and its index.
    assert_eq!(fs::read_dir(objects.join("pack")).unwrap().count(), 2);

    let before = files.clone();
    files.insert("comps/a/layers/7.json".into(), b"{}".to_vec());
    let second = commit(&files).unwrap().id();
    // The layer, the four folders above it and the version.
    assert_eq!(count(&objects), 1 + 6);
    assert_eq!(s.history.files(first).unwrap(), before);
    assert_eq!(s.history.files(second).unwrap(), files);
}

#[test]
fn paths_of_media_an_earlier_version_used_are_remembered() {
    let s = setup();
    let parse = |text: &str| pm_model::json::parse(text).unwrap();
    assert_eq!(s.history.local().unwrap(), Value::Null);
    s.history
        .remember_local(&parse(
            r#"{"values":[{"at":["assets","a","path"],"value":"/a","with":{"size":1}},{"at":["compId"],"value":"c1"}]}"#,
        ))
        .unwrap();
    // The clip was swapped for another, and another composition is open.
    s.history
        .remember_local(&parse(
            r#"{"values":[{"at":["assets","a","path"],"value":"/b","with":{"size":2}},{"at":["compId"],"value":"c2"}]}"#,
        ))
        .unwrap();
    assert_eq!(
        s.history.local().unwrap(),
        parse(
            r#"{"values":[{"at":["assets","a","path"],"value":"/b","with":{"size":2}},{"at":["compId"],"value":"c2"},{"at":["assets","a","path"],"value":"/a","with":{"size":1}}]}"#
        )
    );
}

#[test]
fn a_crash_while_committing_leaves_a_history_the_next_commit_completes() {
    for at in [Fault::BeforeNamed, Fault::BeforeNoted] {
        let s = setup();
        let one = s.save("one");
        let file = saved(&s.write("a.pmv", "two"));
        crash(at, || {
            let _ = noted(&s.history, "two", SAVED, file.clone());
        });
        let named = s.history.head().unwrap().unwrap();
        assert_eq!(named == one, at == Fault::BeforeNamed);
        assert_ne!(s.history.sidecar().unwrap().file, Some(file.clone()));
        let done = noted(&s.history, "two", SAVED_OUTSIDE, file.clone()).unwrap();
        assert_eq!(done.id() == named, at == Fault::BeforeNoted);
        assert_eq!(s.history.sidecar().unwrap().file, Some(file));
        assert_eq!(s.history.log(9).unwrap().len(), 2);
    }
}

#[test]
fn saves_close_together_read_as_one_entry() {
    let s = setup();
    for n in 0..5 {
        s.save(&format!("{n}"));
    }
    s.commit(project("agent"), &Author::agent("Claude"), SAVED)
        .unwrap();
    s.commit(project("back"), &me(), "Restored a version")
        .unwrap();
    s.save("after");
    let sizes: Vec<_> = s
        .history
        .sessions(99)
        .unwrap()
        .iter()
        .map(|e| e.versions.len())
        .collect();
    assert_eq!(sizes, [1, 1, 1, 5]);
}

#[test]
fn sharing_starts_a_history_with_nothing_before_it() {
    let s = setup();
    s.save("private");
    let last = s.save("now");
    crash(Fault::BetweenRefs, || {
        let _ = s.history.start_shared(&me(), "Shared");
    });
    assert_eq!(s.history.head().unwrap(), Some(last));
    let later = s.save("later");
    let root = s.history.start_shared(&me(), "Shared").unwrap();
    assert_eq!(s.history.head().unwrap(), Some(root));
    assert_eq!(s.history.version(root).unwrap().parent, None);
    assert_eq!(s.history.files(root).unwrap(), project("later"));
    let new = s.save("new");
    assert_eq!(s.history.start_shared(&me(), "Shared").unwrap(), root);
    let log: Vec<_> = s.history.log(99).unwrap().iter().map(|v| v.id).collect();
    assert_eq!((log.len(), log[0], log[1], log[2]), (5, new, root, later));
}

#[test]
fn what_a_client_was_sent_stays_a_version() {
    let s = setup();
    s.save("one");
    let saved = s.save("two");
    let keep = |video: &str, text: &str| s.history.keep_sent(video, project(text), &me()).unwrap();
    // As it was saved: that version. Edited since: one beside it.
    assert_eq!(keep("a", "two"), saved);
    let unsaved = keep("b", "three");
    assert_eq!(s.history.head().unwrap(), Some(saved));
    assert_eq!(s.history.version(unsaved).unwrap().parent, Some(saved));
    assert_eq!(s.history.files(unsaved).unwrap(), project("three"));
    // To two clients, or asked again after a quit.
    assert_eq!((keep("c", "three"), keep("b", "four")), (unsaved, unsaved));
    s.save("later");
    s.history.start_shared(&me(), "Shared").unwrap();
    assert_eq!(s.history.files(unsaved).unwrap(), project("three"));
}

#[test]
fn a_copy_gets_its_own_id_and_the_original_keeps_its() {
    let s = setup();
    let profile = s.profile.path();
    let original = s.write("film.pmv", "one");
    assert_eq!(place(profile, &original, "p1").unwrap(), Placed::Itself);
    noted(&s.history, "one", SAVED, saved(&original)).unwrap();
    let copy = profile.join("film copy.pmv");
    fs::copy(&original, &copy).unwrap();
    let Placed::Copy(id) = place(profile, &copy, "p1").unwrap() else {
        panic!("a copy is a project of its own");
    };
    assert_eq!(place(profile, &original, "p1").unwrap(), Placed::Itself);
    // The same id every time it opens, even before it is saved with it.
    let history = ProjectHistory::open(profile, &id).unwrap();
    noted(&history, "one", SAVED, saved(&copy)).unwrap();
    history
        .update_sidecar(|s| s.copy_of = Some("p1".into()))
        .unwrap();
    assert_eq!(
        place(profile, &copy, "p1").unwrap(),
        Placed::Copy(id.clone())
    );
    assert_eq!(place(profile, &copy, &id).unwrap(), Placed::Itself);
    // Renamed, or moved to another disk with the original gone: the same.
    let renamed = profile.join("renamed.pmv");
    fs::rename(&original, &renamed).unwrap();
    assert_eq!(place(profile, &renamed, "p1").unwrap(), Placed::Itself);
    let moved = profile.join("moved.pmv");
    fs::copy(&renamed, &moved).unwrap();
    fs::remove_file(&renamed).unwrap();
    assert_eq!(place(profile, &moved, "p1").unwrap(), Placed::Itself);
    // The original's disk is away: not taken for gone.
    s.history
        .update_sidecar(|s| {
            s.file.as_mut().unwrap().path = "/Volumes/No Such Disk/film.pmv".into();
        })
        .unwrap();
    assert!(matches!(
        place(profile, &moved, "p1").unwrap(),
        Placed::Copy(_)
    ));
    assert!(matches!(
        place(profile, &moved, "../p1").unwrap(),
        Placed::Copy(_)
    ));
}

#[test]
fn originals_are_kept_only_for_shared_projects_until_they_are_sent() {
    let s = setup();
    let clip = s.write("clip.mov", &"frame".repeat(50_000));
    let hash = media::hash(&clip).unwrap();
    let media = s.history.pending_media();
    s.save("private");
    assert_eq!(media.pin(&hash, &clip).unwrap(), Pinned::NotShared);
    assert!(!s.history.dir().join("pending-media").exists());

    s.history
        .update_sidecar(|s| s.cloud_project = Some("cloud".into()))
        .unwrap();
    // Off the Mac the copy itself shares the bytes where the disk can, unsaid.
    let shared = cfg!(target_os = "macos");
    assert_eq!(media.pin(&hash, &clip).unwrap(), Pinned::Kept { shared });
    assert_eq!(media.pin(&hash, &clip).unwrap(), Pinned::Already);
    assert_eq!(
        media.pin(&"0".repeat(64), &clip).unwrap_err(),
        Error::MediaChanged
    );
    assert!(media.pin("../../x", &clip).is_err());
    // Replaced on the person's disk: the version still has its bytes.
    fs::write(&clip, "something else").unwrap();
    assert_eq!(media::hash(&media.path(&hash).unwrap()).unwrap(), hash);

    let names = |hash: &str| {
        let mut files = project("clip");
        files.insert(
            "assets/a.json".into(),
            format!(r#"{{"kind":"asset","sha256":"{hash}"}}"#).into_bytes(),
        );
        files
    };
    let with = s.commit(names(&hash), &me(), SAVED)
        .unwrap()
        .id();
    let without = s.save("clip gone");
    // The newest version no longer has it, and an unsent one does.
    assert_eq!(media.release_sent().unwrap(), 0);
    assert_eq!(media.unsent().unwrap(), BTreeSet::from([hash.clone()]));
    s.history.set_cloud_head(with).unwrap();
    assert_eq!(media.release_sent().unwrap(), 1);
    assert_eq!(media.path(&hash), None);
    assert!(s.history.set_cloud_head(without).unwrap());
    assert!(!s.history.set_cloud_head(with).unwrap(), "never back");
    assert_eq!(s.history.cloud_head().unwrap(), Some(without));

    // One no version has named yet: hashed as it is kept, and once.
    let other = s.write("other.mov", "other");
    let hash = media::hash(&other).unwrap();
    let kept = media.pin_new(std::slice::from_ref(&other)).unwrap();
    assert_eq!(kept, Some(vec![(hash.clone(), 5)]));
    fs::remove_file(media.path(&hash).unwrap()).unwrap();
    assert_eq!(media.pin_new(std::slice::from_ref(&other)).unwrap(), kept);
    assert!(media.path(&hash).is_some());
    fs::write(&other, "OTHER").unwrap();
    assert_ne!(media.pin_new(std::slice::from_ref(&other)).unwrap(), kept, "changed since");

    // Media inside the project file.
    let file = s.write("p.pmv", "headBYTEStail");
    let bytes = s.write("bytes", "BYTES");
    let hash = media::hash(&bytes).unwrap();
    let open = fs::File::open(&file).unwrap();
    media.pin_embedded(&hash, &open, 4, 5).unwrap();
    assert_eq!(fs::read(media.path(&hash).unwrap()).unwrap(), b"BYTES");
}
use std::collections::BTreeSet;

/// A client whose steps change files, as the app's do, and that can be cut
/// off before or after any of them.
#[derive(Clone)]
struct Client {
    root: PathBuf,
    stop: Rc<RefCell<Option<(usize, bool, bool)>>>,
    edited: bool,
}
impl Client {
    /// Step `n`: `write` its result, stopping `(n, after, crash)`.
    fn step(&self, n: usize, write: impl FnOnce()) -> std::result::Result<(), String> {
        let stop = *self.stop.borrow();
        let hit = |after| matches!(stop, Some((at, when, _)) if at == n && when == after);
        let end = || {
            if matches!(stop, Some((_, _, true))) {
                self.stop.take();
                panic!("crash");
            }
            Err("The disk is full.".to_owned())
        };
        if hit(false) {
            return end();
        }
        write();
        if hit(true) {
            return end();
        }
        Ok(())
    }
    fn put(&self, stage: &Path, name: &str) {
        fs::copy(stage.join(name), self.root.join(name)).unwrap();
    }
    fn state(&self) -> Vec<String> {
        ["glow", "clip", "document", "film.pmv"]
            .iter()
            .map(|n| fs::read_to_string(self.root.join(n)).unwrap())
            .collect()
    }
}
impl Steps for Client {
    fn extensions(&mut self, _: &Pull, stage: &Path) -> std::result::Result<(), String> {
        self.step(0, || self.put(stage, "glow"))
    }
    fn media(&mut self, _: &Pull, stage: &Path) -> std::result::Result<(), String> {
        self.step(1, || self.put(stage, "clip"))
    }
    fn document(&mut self, _: &Pull, stage: &Path) -> std::result::Result<(), String> {
        self.step(2, || self.put(stage, "document"))
    }
    fn save(&mut self, pull: &Pull, _: &Path) -> std::result::Result<SavedFile, String> {
        let path = self.root.join("film.pmv");
        self.step(3, || {
            fs::copy(self.root.join("document"), &path).unwrap();
        })?;
        assert_eq!(pull.label, "Pulled 1 change from Sam");
        Ok(saved(&path))
    }
    fn edited(&self) -> bool {
        self.edited
    }
}
struct Pulling {
    s: Setup,
    client: Client,
    ours: ObjectId,
    theirs: ObjectId,
    merged: ObjectId,
}
/// Both sides moved from one version, and the merge is made.
fn pulling() -> Pulling {
    let s = setup();
    let base = s.save("base");
    s.history.set_cloud_head(base).unwrap();
    let ours = s.save("ours");
    let repo = s.history.existing().unwrap();
    let tree = repo.store(&plain(project("theirs"))).unwrap();
    let theirs = repo
        .commit(tree, &[base], &Author::person(Some("Sam")), SAVED, &[], &[])
        .unwrap();
    let merged = s
        .history
        .commit_merge(project("both"), [ours, theirs], None, Without::new(), &me(), "Pulled")
        .unwrap();
    assert_eq!(s.history.merge_base(ours, theirs).unwrap(), Some(base));
    assert_eq!(s.history.head().unwrap(), Some(ours));
    let root = s.profile.path().join("mac");
    fs::create_dir(&root).unwrap();
    for name in ["glow", "clip", "document", "film.pmv"] {
        fs::write(root.join(name), "old").unwrap();
    }
    let client = Client {
        root,
        stop: Rc::default(),
        edited: false,
    };
    Pulling {
        s,
        client,
        ours,
        theirs,
        merged,
    }
}
impl Pulling {
    fn ready(&self) -> Result<Pull> {
        let stage = self.s.history.stage()?;
        for name in ["glow", "clip", "document"] {
            fs::write(stage.dir().join(name), "new").unwrap();
        }
        stage.ready(
            self.merged,
            self.theirs,
            "Pulled 1 change from Sam",
            Brought { before: None, merged: None, changes: 1, by: vec![Maker { id: "sam".into(), name: "Sam".into(), ..Maker::default() }] },
            serde_json::json!({"extensions": ["glow"]}),
        )
    }
    fn untouched(&self) {
        assert_eq!(self.client.state(), ["old"; 4]);
        assert_eq!(self.s.history.head().unwrap(), Some(self.ours));
        assert!(!self.s.history.pull_waiting());
    }
    fn finished(&self) {
        let h = &self.s.history;
        assert_eq!(self.client.state(), ["new"; 4]);
        assert_eq!(h.head().unwrap(), Some(self.merged));
        assert_eq!(h.cloud_head().unwrap(), Some(self.theirs));
        let film = saved(&self.client.root.join("film.pmv"));
        assert_eq!(h.sidecar().unwrap().file, Some(film));
        assert!(!h.pull_waiting() && unfinished(self.s.profile.path()).is_empty());
        // Noted once, however often it was tried.
        let pulls = h.pulls().unwrap();
        assert_eq!((pulls.len(), pulls[0].from, pulls[0].to), (1, self.ours, self.merged));
        assert!(undone(&pulls, Some(self.merged)).is_empty());
        assert_eq!(undone(&pulls, None), [&pulls[0]]);
        self.s.save("after the pull");
    }
}

#[test]
fn a_crash_before_ready_leaves_everything_as_it_was() {
    let p = pulling();
    crash(Fault::BeforeReady, || {
        let _ = p.ready();
    });
    p.untouched();
    let left = unfinished(p.s.profile.path());
    assert_eq!(left.len(), 1);
    let mut client = p.client.clone();
    assert_eq!(left[0].recover(&mut client).unwrap(), Recovery::Nothing);
    p.untouched();
    assert!(unfinished(p.s.profile.path()).is_empty());
    // A stage let go changes nothing either, nor one the history moved past.
    drop(p.s.history.stage().unwrap());
    let stage = p.s.history.stage().unwrap();
    p.s.save("meanwhile");
    let moved = stage.ready(p.merged, p.theirs, "x", Brought::default(), serde_json::Value::Null);
    assert_eq!(moved.unwrap_err(), Error::Moved);
}

/// The next look at the file makes it a version, after a crash too.
/// The look at the place for a project may come after the project did.
#[test]
fn the_place_for_a_project_on_its_way_never_becomes_a_version() {
    let s = setup();
    let (profile, id) = (s.profile.path(), s.history.id());
    let path = profile.join("film.pmv");
    fs::write(&path, format!(r#"{{"id":"{id}","layers":[]}}"#)).unwrap();
    s.history
        .update_sidecar(|kept| {
            kept.cloud_project = Some("cloud".into());
            kept.file = Some(saved(&path));
        })
        .unwrap();
    let place = ProjectFileSeen {
        project: id.to_owned(),
        copy_of: None,
        version: FileVersion::read(&path).unwrap().unwrap().into(),
        why: Seen::Opened { ours: false },
        locks: Default::default(),
    };
    let keeper = Keeper::start(profile);
    let look = keeper.look(&place);
    assert_eq!(look, Look::Place);
    assert_eq!(record(profile, &place, look), Err(Error::Arriving));

    let came = s.save("theirs");
    let noted = s.history.sidecar().unwrap();
    assert_eq!(record(profile, &place, look), Err(Error::Arriving));
    assert_eq!(s.history.head().unwrap(), Some(came));
    assert_eq!(s.history.sidecar().unwrap(), noted);
    assert_eq!(keeper.look(&place), Look::New);
}
/// Whatever left the history saying another file, asking looks once more.
#[test]
fn a_file_its_history_lost_sight_of_is_looked_at_again() {
    let s = setup();
    let film = r##"{"id":"p1","name":"Film","compId":"c","compName":"Main","w":320,"h":180,"fps":30,"dur":1,"bg":"#000000","layers":[],"assets":{},"comps":{}}"##;
    let path = s.write("film.pmv", film);
    let keeper = Keeper::start(s.profile.path());
    keeper.seen(ProjectFileSeen {
        project: "p1".into(),
        copy_of: None,
        version: FileVersion::read(&path).unwrap().unwrap().into(),
        why: Seen::Saved { by: pm_kernel::Origin::Interface },
        locks: Default::default(),
    });
    let within = std::time::Duration::from_secs(20);
    assert_eq!(keeper.versioned("p1", within), Ok(true));
    let head = s.history.head().unwrap();
    let lost = |kept: &mut Sidecar| kept.file.as_mut().unwrap().sha256 = "another".into();
    s.history.update_sidecar(lost).unwrap();
    assert_eq!(keeper.versioned("p1", within), Ok(true));
    assert_eq!(s.history.head().unwrap(), head);
    assert_eq!(s.history.sidecar().unwrap().file, Some(saved(&path)));
}
#[test]
fn a_file_with_more_in_it_than_the_pull_is_no_version_yet() {
    let p = pulling();
    p.ready().unwrap();
    let mut client = Client { edited: true, ..p.client.clone() };
    p.s.history.finish(&mut client).unwrap();
    let noted = p.s.history.sidecar().unwrap().file.unwrap();
    let film = saved(&p.client.root.join("film.pmv"));
    assert_eq!((&noted.path, noted.inode), (&film.path, film.inode));
    assert_ne!(noted.sha256, film.sha256);
}

#[test]
fn a_crash_at_any_step_after_ready_finishes_the_pull() {
    for step in 0..4 {
        for after in [false, true] {
            let p = pulling();
            let pull = p.ready().unwrap();
            assert_eq!(pull.writes["extensions"][0], "glow");
            *p.client.stop.borrow_mut() = Some((step, after, true));
            let mut client = p.client.clone();
            let ran = catch_unwind(AssertUnwindSafe(|| p.s.history.finish(&mut client)));
            assert!(ran.is_err());
            // Nothing else moves the history meanwhile.
            assert_eq!(
                p.s.commit(project("x"), &me(), SAVED)
                    .unwrap_err(),
                Error::PullUnfinished
            );
            assert_eq!(p.s.history.stage().err(), Some(Error::PullUnfinished));
            let left = unfinished(p.s.profile.path());
            assert_eq!(
                left[0].recover(&mut client).unwrap(),
                Recovery::Finished(p.merged),
                "step {step}, after {after}"
            );
            p.finished();
        }
    }
    for at in [Fault::BeforeRefs, Fault::BetweenRefs, Fault::BeforeCleared] {
        let p = pulling();
        p.ready().unwrap();
        let mut client = p.client.clone();
        crash(at, || {
            let _ = p.s.history.finish(&mut client);
        });
        assert_eq!(
            p.s.history.recover(&mut client).unwrap(),
            Recovery::Finished(p.merged),
            "{at:?}"
        );
        p.finished();
    }
}

#[test]
fn a_pull_that_failed_twice_waits_for_the_person() {
    // A crash counts as a try, as a failure does.
    for crashes in [false, true] {
        let p = pulling();
        p.ready().unwrap();
        let mut client = p.client.clone();
        *p.client.stop.borrow_mut() = Some((1, false, crashes));
        let _ = catch_unwind(AssertUnwindSafe(|| {
            assert!(p.s.history.finish(&mut client).is_err());
        }));
        *p.client.stop.borrow_mut() = Some((1, false, false));
        let Recovery::Waiting(pull) = p.s.history.recover(&mut client).unwrap() else {
            panic!("it failed again");
        };
        assert_eq!(pull.failure(), Some("The disk is full."));
        p.client.stop.take();
        // The next launch doesn't try by itself, even if it would work now.
        assert!(matches!(
            p.s.history.recover(&mut client).unwrap(),
            Recovery::Waiting(_)
        ));
        if crashes {
            p.s.history.set_aside().unwrap();
            assert_eq!(p.s.history.head().unwrap(), Some(p.ours));
            assert!(!p.s.history.pull_waiting());
            p.s.save("on with the work");
            assert!(p.s.history.stage().is_ok());
        } else {
            p.s.history.finish(&mut client).unwrap();
            p.finished();
        }
    }
}

/// Nobody can tell what the file has then: it waits, and nothing goes on.
#[test]
fn a_journal_that_cannot_be_read_is_never_set_aside() {
    let p = pulling();
    p.ready().unwrap();
    let journal = p.s.history.dir().join("pull.json");
    let whole = fs::read(&journal).unwrap();
    fs::write(&journal, "{").unwrap();
    let mut client = p.client.clone();
    assert!(p.s.history.recover(&mut client).is_err());
    assert_eq!(p.s.history.set_aside().unwrap_err(), Error::PullUnreadable);
    assert!(p.s.history.pull_waiting());
    p.s.commit(project("saved meanwhile"), &me(), SAVED).unwrap_err();
    assert_eq!(p.s.history.head().unwrap(), Some(p.ours));
    // Once it can be read it is finished, or left out.
    fs::write(&journal, whole).unwrap();
    p.s.history.set_aside().unwrap();
    p.untouched();
}

/// Every object of `of` that `to` lacks, as a pull fetches them.
fn fetch(of: &ProjectHistory, to: &ProjectHistory) {
    for id in to.lacks(&of.unsent_objects(of.head().unwrap().unwrap()).unwrap()).unwrap() {
        let loose = of.object(id).unwrap();
        let mut frame = id.as_bytes().to_vec();
        frame.extend((loose.len() as u32).to_be_bytes());
        frame.extend(loose);
        to.receive(&frame).unwrap();
    }
}
#[test]
fn versions_go_from_one_mac_to_another_whole_or_not_at_all() {
    let s = setup();
    s.save("before sharing");
    let first = s.history.start_shared(&me(), "Shared").unwrap();
    let second = s.save("two");
    let there = ProjectHistory::open(s.profile.path(), "there").unwrap();
    fetch(&s.history, &there);
    there.received(second).unwrap();
    assert_eq!(there.files(second).unwrap(), project("two"));
    assert!(there.set_cloud_head(second).unwrap());
    // What came before sharing stays here.
    let sent: Vec<_> = s.history.unsent_versions().unwrap().iter().map(|v| v.id).collect();
    assert_eq!(sent, [first, second]);
    // A fetch cut short, and one whose bytes aren't what they say.
    let half = ProjectHistory::open(s.profile.path(), "half").unwrap();
    let loose = s.history.object(second).unwrap();
    let mut frame = second.as_bytes().to_vec();
    frame.extend((loose.len() as u32).to_be_bytes());
    frame.extend(&loose);
    half.receive(&frame).unwrap();
    assert!(half.received(second).is_err());
    frame[..20].copy_from_slice(first.as_bytes());
    assert!(half.receive(&frame).is_err());
    // Only what is new goes the next time.
    s.history.set_cloud_head(second).unwrap();
    let third = s.save("three");
    s.save("saved while the third is sent");
    let sent = s.history.unsent_objects(third).unwrap();
    assert_eq!(sent.len(), 3, "a file, its folder, a version");
}
#[test]
fn what_is_unsent_counts_what_somebody_changed() {
    let s = setup();
    let cloud = s.save("one");
    s.history.set_cloud_head(cloud).unwrap();
    assert_eq!(s.history.unsent_made().unwrap(), (0, false));
    // Which extensions are used now, on its own, still has to go.
    let mut noting = project("one");
    noting.insert("extensions.lock".into(), b"{}\n".to_vec());
    let noted = s.commit(noting.clone(), &me(), "Extensions and fonts").unwrap().id();
    assert_eq!(s.history.unsent_made().unwrap(), (0, true));
    noting.insert("comps/a/comp.json".into(), b"{\"x\":1}\n".to_vec());
    let mine = s.commit(noting.clone(), &me(), SAVED).unwrap().id();
    assert_eq!(s.history.unsent_made().unwrap(), (1, true));
    noting.insert("more.json".into(), b"{}\n".to_vec());
    // As a pull ends: a version of its own that joins the two.
    let joined = s.history.commit_merge(noting.clone(), [mine, noted], None, Without::new(), &me(), "Pulled 1 change").unwrap();
    s.history.existing().unwrap().point("refs/heads/main", joined, Some(mine)).unwrap();
    assert_eq!(s.history.unsent_made().unwrap(), (1, true));
    noting.remove("more.json");
    s.commit(noting, &me(), SAVED).unwrap();
    assert_eq!(s.history.unsent_made().unwrap(), (2, true), "one that only takes a file away");
}
#[test]
fn only_the_newest_version_can_be_sent_and_the_rest_stay_listed() {
    let s = setup();
    let cloud = s.save("one");
    s.history.set_cloud_head(cloud).unwrap();
    let secret = s.save("a key");
    let clean = s.save("no key");
    let sent = s.history.send_latest_only(&me(), "Saved").unwrap();
    let ids = |v: Vec<Version>| v.into_iter().map(|v| v.id).collect::<Vec<_>>();
    assert_eq!(ids(s.history.unsent_versions().unwrap()), [sent]);
    let objects = s.history.unsent_objects(sent).unwrap();
    assert!(!objects.contains(&s.history.version(secret).unwrap().tree));
    assert_eq!(s.history.files(sent).unwrap(), project("no key"));
    assert_eq!(ids(s.history.log(9).unwrap()), [sent, clean, secret, cloud]);
    // It says which it was made of, by their ids, where nobody reads.
    let repo = s.history.existing().unwrap();
    assert_eq!((repo.holds(sent).unwrap(), repo.version(sent).unwrap().message.as_str()), (vec![clean, secret], "Saved"));
    assert!(repo.versions(vec![]).unwrap().contains(&secret), "what they use stays");
    assert_eq!(s.history.send_latest_only(&me(), "Saved").unwrap(), sent, "once");
}

/// Versions sent in place of several, one after another: a page is what the
/// whole list says there, wherever it starts.
#[test]
fn a_page_of_the_history_is_part_of_the_whole() {
    let s = setup();
    let mut wanted = vec![s.save("start")];
    s.history.set_cloud_head(wanted[0]).unwrap();
    for push in 0..4 {
        for save in 0..3 {
            wanted.push(s.save(&format!("{push} {save}")));
        }
        wanted.push(s.history.send_latest_only(&me(), "Saved").unwrap());
        s.history.set_cloud_head(wanted[wanted.len() - 1]).unwrap();
    }
    wanted.reverse();
    let ids = |v: Vec<Version>| v.into_iter().map(|v| v.id).collect::<Vec<_>>();
    assert_eq!(ids(s.history.log(99).unwrap()), wanted);
    for (at, before) in wanted.iter().enumerate() {
        let page = s.history.log_before(*before, 3).unwrap().unwrap();
        assert_eq!(ids(page), wanted[at + 1..].iter().take(3).copied().collect::<Vec<_>>(), "after {at}");
    }
    let files = s.history.files(wanted[0]).unwrap();
    let elsewhere = s.history.commit_merge(files, [wanted[3]], None, Without::new(), &me(), "Elsewhere").unwrap();
    assert!(s.history.log_before(elsewhere, 3).unwrap().is_none());
}

#[test]
fn who_changed_a_file_is_who_made_the_change_not_who_pulled_it() {
    let s = setup();
    let with = |title: &str, other: &str| files(&[("project.json", other), ("title", title)]);
    let kit = Author::person(Some("Kit"));
    let commit = |parents: &[ObjectId], files: Files, author: &Author, message: &str| {
        let repo = s.history.existing().unwrap();
        let tree = repo.store(&plain(files)).unwrap();
        repo.commit(tree, parents, author, message, &[], &[]).unwrap()
    };
    let one = s.commit(with("Old", "1"), &me(), SAVED).unwrap().id();
    let theirs = commit(&[one], with("New", "1"), &kit, "Kit's");
    let ours = s.commit(with("Old", "2"), &me(), SAVED).unwrap().id();
    let both = s.history.commit_merge(with("New", "2"), [ours, theirs], None, Without::new(), &me(), "Pulled").unwrap();
    s.history.existing().unwrap().point("refs/heads/main", both, Some(ours)).unwrap();
    let last = s.commit(with("New", "3"), &me(), SAVED).unwrap().id();
    let touched = s.history.touched("title", 9).unwrap();
    let said: Vec<_> = touched.iter().map(|t| (t.version.id, t.version.author.as_str())).collect();
    assert_eq!(said, [(theirs, "Kit"), (one, "Jo")]);
    assert_eq!((touched[0].before.as_deref(), touched[0].after.as_deref()), (Some(&b"Old"[..]), Some(&b"New"[..])));
    assert_eq!(touched[1].before, None);
    // What an agent did is the person's it did it for.
    let robot = Author { name: "Kit’s agent".into(), ..Author::agent("Agent") };
    let by_agent = commit(&[last], with("Newer", "3"), &robot, SAVED);
    let authors = s.history.authors(Some(one), by_agent).unwrap();
    assert_eq!([&authors["title"], &authors["project.json"]], [&["Kit"], &["Jo"]]);
    let other: Vec<_> = s.history.touched("project.json", 2).unwrap().iter().map(|t| t.version.id).collect();
    assert_eq!(other, [last, ours]);
    assert!(both != last && s.history.touched("nothing", 9).unwrap().is_empty());
}

/// One layer that several people work on, each on a Mac of their own.
struct Shared(Setup);
impl Shared {
    fn new() -> Self {
        let s = setup();
        s.save("{}");
        Self(s)
    }
    fn layer(name: &str, x: u32, effects: &[(&str, u32)]) -> String {
        let effects: Vec<_> = effects.iter().map(|(id, amount)| serde_json::json!({ "id": id, "amount": amount })).collect();
        serde_json::json!({ "id": "a", "kind": "layer", "value": { "name": name, "p": { "x": x }, "effects": effects } }).to_string()
    }
    fn made(&self, parents: &[ObjectId], layer: Option<&str>, who: &str) -> ObjectId {
        let mut tree = files(&[("project.json", "{}")]);
        tree.extend(layer.map(|layer| (LAYER.to_owned(), layer.as_bytes().to_vec())));
        let repo = self.0.history.existing().unwrap();
        let tree = repo.store(&plain(tree)).unwrap();
        repo.commit(tree, parents, &Author::person(Some(who)), SAVED, &[], &[]).unwrap()
    }
    fn who(&self, known: ObjectId, to: ObjectId) -> Vec<String> {
        self.0.history.authors(Some(known), to).unwrap().remove(LAYER).unwrap_or_default()
    }
}
const LAYER: &str = "comps/main/layers/a.json";

#[test]
fn everybody_who_changed_a_layer_is_named_the_last_first() {
    let p = Shared::new();
    let layer = Shared::layer;
    let one = p.made(&[], Some(&layer("Title", 0, &[])), "Jo");
    let ana = p.made(&[one], Some(&layer("Dawn", 0, &[])), "Ana");
    let kit = p.made(&[ana], Some(&layer("Dawn", 9, &[])), "Kit");
    assert_eq!(p.who(one, kit), ["Kit", "Ana"]);
    assert_eq!(p.who(ana, kit), ["Kit"], "this Mac has Ana's");
    // Again by the same person, and by the agent of one of them.
    let again = p.made(&[kit], Some(&layer("Dawn", 9, &[("glow", 1)])), "Ana");
    assert_eq!(p.who(one, again), ["Ana", "Kit"]);
    let agent = p.made(&[again], Some(&layer("Dawn", 8, &[("glow", 1)])), "Kit’s agent");
    assert_eq!(p.who(one, agent), ["Kit", "Ana"]);
    // Four, of whom one took back what they did and one had theirs taken back.
    let sam = p.made(&[agent], Some(&layer("Dawn", 8, &[("glow", 1), ("blur", 3)])), "Sam");
    let lee = p.made(&[sam], Some(&layer("Dusk", 8, &[("glow", 1), ("blur", 3)])), "Lee");
    assert_eq!(p.who(one, lee), ["Lee", "Sam", "Kit", "Ana"]);
    let sams = p.made(&[lee], Some(&layer("Dusk", 8, &[("glow", 1)])), "Sam");
    assert_eq!(p.who(one, sams), ["Lee", "Kit", "Ana"]);
    let back = p.made(&[sams], Some(&layer("Dawn", 8, &[("glow", 1)])), "Kit");
    assert_eq!(p.who(one, back), ["Kit", "Ana"], "putting it back is no change of Kit's either");
    let all = p.made(&[back], Some(&layer("Title", 0, &[])), "Lee");
    assert!(p.who(one, all).is_empty());
    // What is gone was removed by one of them, whoever worked on it before.
    let gone = p.made(&[back], None, "Sam");
    assert_eq!(p.who(one, gone), ["Sam"]);
}

#[test]
fn a_merge_of_what_two_changed_of_a_layer_is_theirs_and_not_whose_merge_it_is() {
    let p = Shared::new();
    let layer = Shared::layer;
    // Two who worked at once: whoever was last, by the clock.
    let who = |known, to| {
        let mut who = p.who(known, to);
        who.sort();
        who
    };
    let one = p.made(&[], Some(&layer("Title", 0, &[])), "Jo");
    let ana = p.made(&[one], Some(&layer("Dawn", 0, &[])), "Ana");
    let kit = p.made(&[one], Some(&layer("Title", 9, &[])), "Kit");
    let both = p.made(&[ana, kit], Some(&layer("Dawn", 9, &[])), "Sam");
    assert_eq!(who(one, both), ["Ana", "Kit"]);
    assert_eq!(who(ana, both), ["Kit"]);
    // They go on after it, and Sam with them.
    let lee = p.made(&[both], Some(&layer("Dawn", 9, &[("glow", 1)])), "Lee");
    let sam = p.made(&[lee], Some(&layer("Dawn", 9, &[("glow", 2)])), "Sam");
    assert_eq!(who(one, sam), ["Ana", "Kit", "Lee", "Sam"]);
    assert_eq!(p.who(one, sam)[..2], ["Sam", "Lee"]);
    // Kit's is taken back after the merge that brought it.
    let less = p.made(&[sam], Some(&layer("Dawn", 0, &[("glow", 2)])), "Lee");
    assert_eq!(who(one, less), ["Ana", "Lee", "Sam"]);
    // Both changed the name, and Ana's was kept.
    let kits = p.made(&[one], Some(&layer("Noon", 0, &[])), "Kit");
    let kept = p.made(&[ana, kits], Some(&layer("Dawn", 0, &[])), "Sam");
    assert_eq!(who(one, kept), ["Ana"]);
    let third = p.made(&[ana, kits], Some(&layer("Dusk", 0, &[])), "Sam");
    assert_eq!(who(one, third), ["Ana", "Kit", "Sam"], "a third name is Sam's own");
}

/// Which pulls a project was taken back from, by what it says it holds.
#[test]
fn what_was_undone_is_told_from_what_the_project_holds() {
    let s = setup();
    s.save("{}\n");
    let id = |n: u8| ObjectId::from_hex(format!("{n:040x}").as_bytes()).unwrap();
    let brought = |before: Option<u8>| Brought { before: before.map(id), changes: 1, ..Brought::default() };
    let undone = |held: Option<u8>| -> Vec<ObjectId> {
        let pulls = s.history.pulls().unwrap();
        undone(&pulls, held.map(id)).into_iter().map(|pull| pull.to).collect()
    };
    assert!(undone(None).is_empty());
    s.history.note_pull(id(10), id(1), &brought(None)).unwrap();
    s.history.note_pull(id(20), id(2), &brought(Some(1))).unwrap();
    assert!(undone(Some(2)).is_empty());
    assert_eq!(undone(Some(1)), [id(2)]);
    assert_eq!(undone(None), [id(1), id(2)]);
    // Something no pull did, as in a copy of another project.
    assert!(undone(Some(9)).is_empty());
    // Pulled again after both were undone: they aren't missed on their own.
    s.history.note_pull(id(30), id(3), &brought(None)).unwrap();
    assert!(undone(Some(3)).is_empty());
    assert_eq!(undone(None), [id(3)]);
    // Redone, and the one after it wasn't.
    s.history.note_pull(id(40), id(4), &brought(Some(3))).unwrap();
    assert_eq!(undone(Some(3)), [id(4)]);
}

/// Alice brings back a version from before Sam's work, or from before hers.
#[test]
fn a_restored_version_says_what_of_the_others_it_takes_out() {
    let s = setup();
    let h = &s.history;
    let files = |text: &str, title: Option<&str>, own: Option<&str>| {
        let mut files = project(text);
        for (file, name) in [("comps/a/layers/t.json", title), ("comps/a/layers/o.json", own)] {
            if let Some(name) = name {
                files.insert(file.into(), format!("{{\"value\":{{\"name\":\"{name}\"}}}}").into_bytes());
            }
        }
        files
    };
    let (alice, sam) = (Author::person(Some("@alice")), Author::person(Some("@sam")));
    let first = s.commit(files("base", None, None), &alice, SAVED).unwrap().id();
    let theirs = s.commit(files("base", Some("Title"), None), &sam, SAVED).unwrap().id();
    let before_own = theirs;
    let over = s.commit(files("base", Some("Title"), Some("Hers")), &alice, SAVED).unwrap().id();
    h.set_cloud_head(over).unwrap();
    let restored = |to: ObjectId| {
        let Some(says) = h.restoring(to).unwrap() else { return None };
        let mut project = pm_model::Map::new();
        project.insert(crate::undone::RESTORED, says);
        Some(pm_model::Value::Object(project))
    };
    // Nobody else has it: nothing to say.
    assert!(restored(first).is_none());
    h.update_sidecar(|x| (x.cloud_project, x.me) = (Some("c".into()), Some("@alice".into()))).unwrap();
    let (old, newer) = (restored(first).unwrap(), restored(before_own).unwrap());
    s.commit(files("base", None, None), &alice, "Restored").unwrap();
    let out = h.taken_out(&old).unwrap().unwrap();
    assert_eq!((&out.names[..], out.others, &out.by[..]), (&["Title".to_owned()][..], 0, &["@sam".to_owned()][..]));
    // What she takes back of her own is hers to take back.
    s.commit(files("base", Some("Title"), None), &alice, "Restored").unwrap();
    assert_eq!(h.taken_out(&newer).unwrap(), None);
    // Undone, or put back by hand.
    s.commit(files("base", Some("Title"), Some("Hers")), &alice, SAVED).unwrap();
    assert_eq!(h.taken_out(&old).unwrap(), None);
    // Deleted without a restore.
    s.commit(files("base", None, Some("Hers")), &alice, SAVED).unwrap();
    assert_eq!(h.taken_out(&pm_model::Value::Null).unwrap(), None);
    // A copy of the project has a history that knows nothing of it.
    assert_eq!(setup().history.taken_out(&old).unwrap(), None);
}

#[test]
fn the_profiles_fonts_stay_while_anything_names_them() {
    let s = setup();
    let day = std::time::Duration::from_secs(24 * 60 * 60);
    let now = std::time::SystemTime::now();
    let cache = s.profile.path().join("font-cache");
    fs::create_dir_all(&cache).unwrap();
    let days = std::cell::Cell::new(40);
    // Each used a day after the one before it.
    let font = |text: &str| {
        let sha256 = pm_text::project_fonts::sha256_hex(text.as_bytes());
        fs::write(cache.join(&sha256), text).unwrap();
        let file = fs::File::open(cache.join(&sha256)).unwrap();
        file.set_modified(now - day * days.get()).unwrap();
        days.set(days.get().max(1) - 1);
        sha256
    };
    let lock = |sha256: &str| {
        let text = format!(r#"{{"fonts":{{"A":{{"Regular":{{"sha256":"{sha256}"}}}}}}}}"#);
        let mut files = project(sha256);
        files.insert(fonts::LOCK.into(), text.into_bytes());
        files
    };
    let version = |history: &ProjectHistory, sha256: &str| {
        history.commit(history.head().unwrap(), lock(sha256), &me(), SAVED).unwrap().id()
    };
    // An earlier version's, and the newest's, which no push has sent.
    let earlier = font("an earlier version's font");
    version(&s.history, &earlier);
    let unsent = font("a font to send");
    version(&s.history, &unsent);
    // From before the project was shared, in another project.
    let other = ProjectHistory::open(s.profile.path(), "p2").unwrap();
    let before = font("a font from before it was shared");
    version(&other, &before);
    let none = project("shared without it");
    other.commit(other.head().unwrap(), none, &me(), SAVED).unwrap();
    other.start_shared(&me(), "Shared").unwrap();
    // A pull's that isn't finished: no reference leads to it.
    let arriving = font("a pulled font");
    let (base, repo) = (s.history.head().unwrap(), s.history.existing().unwrap());
    let theirs = version(&s.history, &arriving);
    let back = |to| {
        let main = crate::BranchId::default().here();
        let now = repo.named(&main).unwrap();
        repo.point(&main, to, now).unwrap();
    };
    back(base.unwrap());
    let pull = s.history.stage().unwrap();
    pull.ready(theirs, theirs, "Pull", Brought::default(), serde_json::Value::Null).unwrap();
    // The work a crash left, and an export that waits.
    let write = |folder: &str, sha256: &str| {
        let folder = s.profile.path().join(folder);
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("0"), format!(r#"0123 {{"sha256":"{sha256}"}}"#)).unwrap();
    };
    let left = font("a font to go back to");
    write("journals/p3/session", &left);
    let waits = font("a waiting export's font");
    write("render-jobs", &waits);
    let (old, newer) = (font("nobody's"), font("nobody's either"));
    let unfinished = cache.join(".half");
    fs::write(&unfinished, "").unwrap();
    fs::File::open(&unfinished).unwrap().set_modified(now - day * 2).unwrap();
    fs::write(cache.join("told.json"), "{}").unwrap();
    days.set(0);
    let lately = font("just opened");

    let there = |sha256: &String| cache.join(sha256).is_file();
    let named = [&earlier, &unsent, &before, &arriving, &left, &waits];
    let tidy = |limit| fonts::tidy(s.profile.path(), limit, now);
    tidy(fonts::LIMIT).unwrap();
    assert!(there(&old) && there(&newer) && !unfinished.exists());
    // Room for one of the two: the one used last stays.
    tidy("nobody's either".len() as u64).unwrap();
    assert!(!there(&old) && there(&newer));
    // What can't be read may name it.
    let head = s.history.dir().join("pull.json");
    let pull = fs::read(&head).unwrap();
    fs::write(&head, "{").unwrap();
    assert!(tidy(0).is_err() && there(&newer));
    fs::write(&head, pull).unwrap();
    tidy(0).unwrap();
    assert!(!there(&newer));
    for sha256 in named {
        assert!(there(sha256));
    }
    assert!(there(&lately) && cache.join("told.json").is_file());
}

#[test]
fn files_named_and_given_at_the_same_time_are_all_noted() {
    let s = setup();
    let name = |n: usize| format!("{n:064x}");
    s.history.came(&BTreeSet::new(), &(0..20).map(name).collect()).unwrap();
    std::thread::scope(|scope| {
        for n in 0..20 {
            let history = &s.history;
            scope.spawn(move || {
                let (gave, named) = ([name(n)].into(), [name(100 + n)].into());
                history.came(&gave, &named).unwrap();
            });
        }
    });
    assert_eq!(s.history.not_ours().unwrap(), (100..120).map(name).collect());
    assert_eq!(s.history.brought().files, (0..20).map(name).collect());
}
