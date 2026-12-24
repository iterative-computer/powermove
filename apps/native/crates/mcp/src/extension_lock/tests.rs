use super::*;
use crate::project_extensions::{installed, library_roots};
use pm_ext_history::STORE_MARKER;
use std::fs;

struct Fixture {
    dir: tempfile::TempDir,
    /// What only the project loads.
    roots: Vec<PathBuf>,
    uses: Vec<&'static str>,
}
impl Fixture {
    fn new(uses: &[&'static str]) -> Self {
        Self { dir: tempfile::tempdir().unwrap(), roots: vec![], uses: uses.to_vec() }
    }
    fn profile(&self) -> &Path {
        self.dir.path()
    }
    fn write(&self, id: &str, depends: &[&str], body: &str) -> PathBuf {
        let folder = self.profile().join("extensions").join(id);
        put(&folder, id, depends, body);
        folder
    }
    fn lock(&self, before: &Value) -> ExtensionLock {
        let mut roots = library_roots(self.profile());
        roots.extend(self.roots.iter().cloned());
        let items = (self.uses.iter())
            .map(|definition| Usage {
                composition: "c".into(),
                layer: "l".into(),
                kind: "effect".into(),
                definition: (*definition).into(),
            })
            .collect();
        let builtins = BTreeSet::from([("effect".to_owned(), "blur".to_owned())]);
        let used = Used {
            items,
            installed: &installed(&roots),
            owners: &BTreeMap::new(),
            builtins: &builtins,
        };
        lock(self.profile(), "p1", used, before).unwrap()
    }
    /// As a commit or a pull leaves it.
    fn commit(&self, lock: &ExtensionLock) {
        self.change(|r| r.set_trees("p1", lock.trees()));
    }
    fn change<T>(&self, change: impl FnOnce(&mut Registry) -> pm_ext_history::Result<T>) -> T {
        let held = History::new(self.profile()).lock().unwrap();
        Registry::change(self.profile(), &held, change).unwrap()
    }
}
fn put(folder: &Path, id: &str, depends: &[&str], body: &str) {
    fs::create_dir_all(folder).unwrap();
    let manifest = json!({"id":id,"name":id,"version":"1.0.0","dependsOn":depends});
    fs::write(folder.join("manifest.json"), manifest.to_string()).unwrap();
    fs::write(folder.join("index.ts"), body).unwrap();
}
fn entry<'a>(lock: &'a ExtensionLock, id: &str) -> (&'a str, &'a Value) {
    let entries = lock.json["extensions"].as_object().unwrap();
    let (cloud_id, entry) = entries.iter().find(|(_, e)| e["id"] == id).unwrap();
    (cloud_id, entry)
}

#[test]
fn a_lock_holds_what_the_project_uses_and_all_it_depends_on() {
    let f = Fixture::new(&["text.title", "text.fade", "blur", "gone.effect"]);
    f.write("text", &["rig", "viewer"], "a");
    f.write("rig", &["core"], "b");
    f.write("core", &["text"], "c");
    f.write("unused", &[], "d");
    let lock = f.lock(&Value::Null);
    let ids: Vec<_> = lock.entries.iter().map(|e| e.id.as_str()).collect();
    assert_eq!(ids, ["core", "rig", "text"]);
    assert_eq!(lock.missing, ["gone"]);
    assert_eq!(entry(&lock, "text").1["provides"], json!(["text.fade", "text.title"]));
    assert!(entry(&lock, "core").1.get("provides").is_none());
    let history = History::new(f.profile());
    for e in &lock.entries {
        assert_eq!(entry(&lock, &e.id), (e.cloud_id.as_str(), &lock.json["extensions"][&e.cloud_id]));
        assert_eq!(entry(&lock, &e.id).1["tree"], e.tree.to_string());
        assert_eq!(history.head(&e.key).unwrap().unwrap().tree, e.tree);
        assert_eq!(history.files(&e.key, e.tree).unwrap().len(), 2);
    }
    // The same project again is the same lock.
    assert_eq!(f.lock(&lock.json), lock);
}

#[test]
fn an_entry_changes_only_when_this_macs_own_copy_did() {
    let f = Fixture::new(&["text.title", "rig.pose"]);
    let text = f.write("text", &[], "a");
    f.write("rig", &[], "b");
    let first = f.lock(&Value::Null);
    f.commit(&first);
    // Another Mac's commit named its own version, and an extension that
    // isn't here.
    let mut theirs = first.json.clone();
    let (cloud_id, _) = entry(&first, "text");
    theirs["extensions"][cloud_id]["tree"] = "0".repeat(40).into();
    let away = json!({"id":"rig","tree":"1".repeat(40),"provides":["rig.pose"]});
    fs::remove_dir_all(f.profile().join("extensions/rig")).unwrap();
    let (rig, _) = entry(&first, "rig");
    theirs["extensions"][rig] = away;
    let kept = f.lock(&theirs);
    assert_eq!(kept.json, theirs);
    assert!(kept.missing.is_empty());
    // Changed here: written again.
    fs::write(text.join("index.ts"), "edited here").unwrap();
    let edited = f.lock(&theirs);
    let tree = edited.entries[0].tree.to_string();
    assert_eq!(edited.json["extensions"][cloud_id]["tree"], tree);
    assert_ne!(tree, first.entries[0].tree.to_string());
}

#[test]
fn a_store_extension_is_named_by_its_release_and_says_when_it_was_edited() {
    let f = Fixture::new(&["glow.pro"]);
    let glow = f.write("glow", &[], "a");
    fs::write(glow.join(STORE_MARKER), r#"{"repoId":"r1","releaseId":"rel1"}"#).unwrap();
    fs::write(
        f.profile().join("extensions-provenance.json"),
        r#"{"glow":{"publisherHandle":"mara"}}"#,
    )
    .unwrap();
    let lock = f.lock(&Value::Null);
    let expected = json!({"extensions":{"store:r1":
        {"id":"glow","version":"1.0.0","release":"rel1","publisher":"mara","provides":["glow.pro"]}}});
    assert_eq!(lock.json, expected);
    let history = History::new(f.profile());
    let release = history.head("store-r1~glow").unwrap().unwrap().id;
    history.set_tag("store-r1~glow", "1.0.0", release).unwrap();
    fs::write(glow.join("index.ts"), "edited").unwrap();
    assert_eq!(f.lock(&lock.json).json["extensions"]["store:r1"]["edited"], true);
}

#[test]
fn a_held_copy_and_one_the_file_brought_are_their_own_extensions() {
    let mut f = Fixture::new(&["glow.soft", "tint.warm"]);
    let mine = f.write("glow", &[], "mine");
    f.write("tint", &[], "mine");
    let theirs = "ext_00000000-0000-4000-8000-000000000001";
    let copy = f.change(|r| r.put_copy("p1", theirs, "glow", Some("c0")));
    put(&copy, "glow", &[], "held");
    let brought = f.profile().join("unpacked");
    put(&brought.join("tint"), "tint", &[], "brought");
    f.roots = vec![brought, copy.parent().unwrap().into()];
    let lock = f.lock(&Value::Null);
    assert_eq!(entry(&lock, "glow").0, theirs);
    assert_eq!(entry(&lock, "glow").1["held"], json!({"base":"c0"}));
    let tint = lock.entries.iter().find(|e| e.id == "tint").unwrap();
    assert_eq!(tint.key, format!("{}~tint", tint.cloud_id));
    // Neither touched the Library's own.
    let history = History::new(f.profile());
    assert!(history.head("local~tint").unwrap().is_none());
    assert_eq!(Registry::read(f.profile()).unwrap().find(&mine), None);
    assert_eq!(f.lock(&lock.json).json, lock.json);
}

#[test]
fn a_shared_project_goes_on_loading_what_an_undo_may_bring_back() {
    let mut f = Fixture::new(&["glow.soft"]);
    f.write("glow", &[], "a");
    f.write("tint", &[], "b");
    f.lock(&Value::Null);
    // Not shared: nothing to keep.
    assert_eq!(Registry::read(f.profile()).unwrap().uses("p1"), None);
    f.change(|r| r.set_uses("p1", BTreeMap::new()));
    f.lock(&Value::Null);
    f.uses = vec!["tint.warm"];
    f.lock(&Value::Null);
    let needs = Registry::read(f.profile()).unwrap().needs("p1");
    assert_eq!(needs, ["glow".to_owned(), "tint".to_owned()].into());
}

/// A copied project (`PM_PROJECT_COPY`) with the copied Library it was made
/// with (`PM_PROFILE_COPY`): every extension it uses is in its lock, and
/// everything those depend on.
#[test]
#[ignore = "needs a copied profile and project"]
fn a_real_projects_lock_is_whole() {
    let from = |name| PathBuf::from(std::env::var_os(name).expect(name));
    let f = Fixture::new(&[]);
    let copied = std::process::Command::new("cp")
        .args(["-Rc".into(), from("PM_PROFILE_COPY").join("extensions"), f.profile().to_owned()])
        .status();
    assert!(copied.unwrap().success());
    let actor = pm_kernel::KernelActor::spawn(pm_kernel::KernelConfig::default());
    let kernel = actor.handle();
    let opened = pm_kernel::project_io::open_project(&from("PM_PROJECT_COPY"), Default::default()).unwrap();
    kernel.open("real", pm_kernel::OpenSource::File(opened)).wait().unwrap().unwrap();
    let published = kernel.published("real").unwrap();
    let root = published.snapshot.document.root().unwrap();
    let scope = crate::app_host::ProjectExtensions::default();
    let found = || crate::project_extensions::find(root, &kernel.state(), f.profile(), "real", &scope);
    let library = found().library;
    let started = std::time::Instant::now();
    let lock = found().lock(f.profile(), "real", &Value::Null).unwrap();
    let first = started.elapsed();
    let ids: BTreeSet<_> = lock.entries.iter().map(|e| e.id.as_str()).collect();
    assert!(!ids.is_empty());
    for id in &ids {
        let manifest = library[*id].manifest.as_ref().unwrap();
        for needs in manifest["dependsOn"].as_array().into_iter().flatten() {
            let needs = needs.as_str().unwrap();
            assert!(ids.contains(needs) || !library.contains_key(needs), "{id} needs {needs}");
        }
    }
    f.commit(&lock);
    let started = std::time::Instant::now();
    let again = found().lock(f.profile(), "real", &lock.json).unwrap();
    eprintln!("{ids:?}, missing {:?}; {first:?}, then {:?}", lock.missing, started.elapsed());
    assert_eq!(again.json, lock.json);
}
