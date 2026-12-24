use super::*;
use std::time::SystemTime;

fn first() -> (&'static Author, &'static str) {
    (&APP, "History started")
}
fn edit() -> (&'static Author, &'static str) {
    (&YOU, "Edited on this Mac")
}
static APP: std::sync::LazyLock<Author> = std::sync::LazyLock::new(Author::app);
static YOU: std::sync::LazyLock<Author> = std::sync::LazyLock::new(|| Author::person(None));

fn extension(root: &Path, id: &str, body: &str) -> PathBuf {
    let dir = root.join(id);
    fs::create_dir_all(dir.join("src")).unwrap();
    fs::write(
        dir.join("manifest.json"),
        format!(
            r#"{{"id":"{id}","name":"{id}","version":"1.0.0","apiVersion":4,"entry":"index.tsx"}}"#
        ),
    )
    .unwrap();
    fs::write(dir.join("index.tsx"), body).unwrap();
    fs::write(dir.join("src/rows.tsx"), "export const rows = [];\n").unwrap();
    dir
}

/// Every file under `dir` with its bytes, mode and modification time.
pub(super) fn fingerprint(dir: &Path) -> BTreeMap<String, (Vec<u8>, u32, SystemTime)> {
    fn walk(dir: &Path, prefix: &str, out: &mut BTreeMap<String, (Vec<u8>, u32, SystemTime)>) {
        for entry in fs::read_dir(dir).unwrap().flatten() {
            let name = entry.file_name().into_string().unwrap();
            let path = format!("{prefix}{name}");
            let meta = fs::symlink_metadata(entry.path()).unwrap();
            if meta.is_dir() {
                out.insert(
                    format!("{path}/"),
                    (vec![], meta.permissions().mode(), meta.modified().unwrap()),
                );
                walk(&entry.path(), &format!("{path}/"), out);
            } else {
                out.insert(
                    path,
                    (
                        if meta.file_type().is_symlink() {
                            fs::read_link(entry.path())
                                .unwrap()
                                .into_os_string()
                                .into_encoded_bytes()
                        } else {
                            fs::read(entry.path()).unwrap()
                        },
                        meta.permissions().mode(),
                        meta.modified().unwrap(),
                    ),
                );
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(dir, "", &mut out);
    out
}

fn no_history_inside(root: &Path) {
    for (id, folder) in folders(&[root.to_owned()]) {
        for path in fingerprint(&folder).keys() {
            assert!(
                !path.contains("objects/") || path.starts_with(".git/"),
                "{id}: {path}"
            );
            assert!(!path.ends_with(".making/"), "{id}: {path}");
        }
    }
}

#[test]
fn migration_gives_plain_folders_one_first_version_and_writes_nothing_in_them() {
    let profile = tempfile::tempdir().unwrap();
    let root = profile.path().join("extensions");
    let a = extension(&root, "alpha", "export const v = 1;\n");
    let b = extension(&root, "beta", "export const v = 2;\n");
    fs::create_dir_all(a.join("node_modules/pkg")).unwrap();
    fs::write(a.join("node_modules/pkg/index.js"), "x").unwrap();
    fs::write(a.join(".DS_Store"), "x").unwrap();
    fs::create_dir_all(root.join(".archive/old-1")).unwrap();
    let before = (fingerprint(&a), fingerprint(&b));
    let history = History::new(profile.path());

    let report = sync(&history, std::slice::from_ref(&root), first(), edit());
    assert_eq!((report.extensions, report.recorded), (2, 2), "{report:?}");
    assert!(report.failed.is_empty());
    assert_eq!((fingerprint(&a), fingerprint(&b)), before);
    assert_eq!(history.keys(), ["local~alpha", "local~beta"]);
    let head = history.head("local~alpha").unwrap().unwrap();
    assert_eq!(head.author, "Powermove");
    assert!(head.parent.is_none());
    let files = history.files("local~alpha", head.tree).unwrap();
    assert_eq!(
        files.keys().collect::<Vec<_>>(),
        ["index.tsx", "manifest.json", "src/rows.tsx"]
    );
    no_history_inside(&root);
    // The history sits outside the folder and names it as its work tree.
    let config = fs::read_to_string(history.root().join("local~alpha/config")).unwrap();
    assert!(
        config.contains(&format!("worktree = \"{}\"", a.display())),
        "{config}"
    );

    // A second pass is a no-op.
    let again = sync(&history, std::slice::from_ref(&root), first(), edit());
    assert_eq!(again.recorded, 0);
    assert_eq!(history.log("local~alpha", 10).unwrap().len(), 1);
}

#[test]
fn a_developers_own_repository_and_remote_stay_byte_for_byte() {
    let profile = tempfile::tempdir().unwrap();
    let root = profile.path().join("extensions");
    let dev = extension(&root, "cloned", "export const v = 1;\n");
    let git = dev.join(".git");
    fs::create_dir_all(git.join("objects/ab")).unwrap();
    fs::create_dir_all(git.join("refs/heads")).unwrap();
    fs::write(git.join("HEAD"), "ref: refs/heads/main\n").unwrap();
    fs::write(
        git.join("config"),
        "[core]\n\tbare = false\n[remote \"origin\"]\n\turl = https://example.invalid/me/cloned.git\n\tfetch = +refs/heads/*:refs/remotes/origin/*\n",
    )
    .unwrap();
    fs::write(git.join("objects/ab/cdef"), [0u8, 1, 2, 3]).unwrap();
    fs::write(
        git.join("refs/heads/main"),
        "0123456789abcdef0123456789abcdef01234567\n",
    )
    .unwrap();
    let before = fingerprint(&dev);
    let history = History::new(profile.path());

    sync(&history, std::slice::from_ref(&root), first(), edit());
    // A saved edit is recorded; `.git` stays out of the history and untouched.
    fs::write(dev.join("index.tsx"), "export const v = 2;\n").unwrap();
    sync(&history, std::slice::from_ref(&root), first(), edit());
    let log = history.log("local~cloned", 10).unwrap();
    assert_eq!(log.len(), 2);
    assert_eq!(log[0].author, "You");
    let first = history.files("local~cloned", log[1].tree).unwrap();

    let after = fingerprint(&dev);
    let git_part = |f: &BTreeMap<String, (Vec<u8>, u32, SystemTime)>| {
        f.iter()
            .filter(|(k, _)| k.starts_with(".git/"))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect::<Vec<_>>()
    };
    assert_eq!(git_part(&after), git_part(&before));
    assert!(!first.keys().any(|k| k.starts_with(".git")));
}

#[test]
fn a_history_made_halfway_is_finished_without_a_second_first_version() {
    let profile = tempfile::tempdir().unwrap();
    let root = profile.path().join("extensions");
    extension(&root, "alpha", "export const v = 1;\n");
    extension(&root, "beta", "export const v = 1;\n");
    let history = History::new(profile.path());
    // The app quit while making alpha's history (a hidden half-made folder),
    // and after beta's files were stored but before its first version was named.
    fs::create_dir_all(history.root().join(".local~alpha.making/objects")).unwrap();
    let beta = root.join("beta");
    let tree = history
        .store("local~beta", &beta, &read_folder(&beta).unwrap())
        .unwrap();
    assert!(history.head("local~beta").unwrap().is_none());

    let report = sync(&history, std::slice::from_ref(&root), first(), edit());
    assert_eq!(report.recorded, 2, "{report:?}");
    assert!(!history.root().join(".local~alpha.making").exists());
    for key in ["local~alpha", "local~beta"] {
        let log = history.log(key, 10).unwrap();
        assert_eq!(log.len(), 1, "{key}");
    }
    assert_eq!(history.head("local~beta").unwrap().unwrap().tree, tree);
    assert_eq!(sync(&history, &[root], first(), edit()).recorded, 0);
}

#[test]
fn authors_are_kept_per_version_and_store_installs_have_their_own_owner() {
    let profile = tempfile::tempdir().unwrap();
    let root = profile.path().join("extensions");
    let dir = extension(&root, "tool", "a\n");
    let history = History::new(profile.path());
    let key = key(&dir, "tool");
    assert_eq!(key, "local~tool");
    history
        .record(&key, &dir, &Author::person(Some("Ada")), "Started")
        .unwrap();
    fs::write(dir.join("index.tsx"), "b\n").unwrap();
    history
        .record(
            &key,
            &dir,
            &Author::agent("Claude"),
            "Changed\n\nChange-Set: run-1",
        )
        .unwrap();
    let log = history.log(&key, 10).unwrap();
    assert_eq!(log[0].author, "Claude via Powermove");
    assert_eq!(log[0].trailer("Change-Set"), Some("run-1"));
    assert_eq!(log[1].author, "Ada");

    let store = extension(&root, "bought", "a\n");
    fs::write(
        store.join(STORE_MARKER),
        r#"{"repoId":"r-1","releaseId":"x"}"#,
    )
    .unwrap();
    assert_eq!(super::key(&store, "bought"), "store-r-1~bought");
}

#[test]
fn migration_cost_on_a_realistic_library() {
    let profile = tempfile::tempdir().unwrap();
    let root = profile.path().join("extensions");
    // 48 extensions of 40 source files each (~10 KB per file).
    for n in 0..48 {
        let dir = extension(&root, &format!("ext-{n:02}"), "export const v = 1;\n");
        for f in 0..40 {
            fs::write(
                dir.join(format!("src/part-{f}.ts")),
                format!("// {n}/{f}\n{}", "export const x = 1;\n".repeat(500)),
            )
            .unwrap();
        }
    }
    let history = History::new(profile.path());
    let initial = sync(&history, std::slice::from_ref(&root), first(), edit());
    let again = sync(&history, &[root], first(), edit());
    eprintln!(
        "migration: {} extensions, first pass {:?}, unchanged pass {:?}",
        initial.extensions, initial.elapsed, again.elapsed
    );
    assert_eq!((initial.recorded, again.recorded), (48, 0));
}

#[test]
fn a_developers_repository_is_protected_in_any_case() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir_all(dir.path().join(".git")).unwrap();
    fs::write(dir.path().join(".git/config"), "mine").unwrap();
    fs::create_dir_all(dir.path().join("Node_Modules/x")).unwrap();
    fs::write(dir.path().join("Node_Modules/x/a.js"), "x").unwrap();
    assert!(ignored(".GIT") && ignored("Node_Modules") && ignored(".ds_store"));
    fs::create_dir_all(dir.path().join("src/.GIT")).unwrap();
    fs::write(dir.path().join("src/.GIT/config"), "mine").unwrap();
    assert!(read_folder(dir.path()).unwrap().is_empty());
}

#[test]
fn a_history_that_fails_to_open_is_never_deleted() {
    let profile = tempfile::tempdir().unwrap();
    let root = profile.path().join("extensions");
    let dir = extension(&root, "alpha", "a\n");
    let history = History::new(profile.path());
    history
        .record("local~alpha", &dir, &Author::app(), "Started")
        .unwrap();
    let repo = history.root().join("local~alpha");
    fs::write(repo.join("config"), "[core\n\tbroken").unwrap();
    fs::write(dir.join("index.tsx"), "b\n").unwrap();
    let error = history
        .record("local~alpha", &dir, &Author::app(), "Edited")
        .unwrap_err();
    assert!(
        !error.0.contains("repository") && !error.0.contains("git"),
        "{error}"
    );
    assert!(repo.join("objects").is_dir());
    assert!(repo.join("refs/heads/main").is_file());
}

#[test]
fn identical_trees_still_record_a_change_set_when_asked() {
    let profile = tempfile::tempdir().unwrap();
    let dir = extension(&profile.path().join("extensions"), "alpha", "a\n");
    let history = History::new(profile.path());
    let tree = history
        .store("local~alpha", &dir, &read_folder(&dir).unwrap())
        .unwrap();
    history
        .commit("local~alpha", &dir, tree, &Author::app(), "Started", false)
        .unwrap();
    let id = history
        .commit(
            "local~alpha",
            &dir,
            tree,
            &Author::agent("Claude"),
            "x\n\nChange-Set: r",
            true,
        )
        .unwrap();
    assert!(id.is_some());
    assert_eq!(history.log("local~alpha", 5).unwrap().len(), 2);
}

/// Killed while it moved a reference, the app leaves git's lock file.
#[test]
fn a_lock_a_kill_left_behind_stops_no_later_version() {
    let profile = tempfile::tempdir().unwrap();
    let dir = extension(&profile.path().join("extensions"), "alpha", "a\n");
    let history = History::new(profile.path());
    let tree = history
        .store("local~alpha", &dir, &read_folder(&dir).unwrap())
        .unwrap();
    let refs = history.dir("local~alpha").join("refs");
    let left = [refs.join("heads/main.lock"), refs.join("tags/1.0.0.lock")];
    for lock in &left {
        fs::create_dir_all(lock.parent().unwrap()).unwrap();
        fs::write(lock, "").unwrap();
    }
    let id = history
        .commit("local~alpha", &dir, tree, &Author::app(), "Started", false)
        .unwrap()
        .unwrap();
    history.set_tag("local~alpha", "1.0.0", id).unwrap();
    assert!(left.iter().all(|lock| !lock.exists()));
}

#[test]
fn recording_never_creates_changes_or_deletes_a_file_in_an_extension_folder() {
    let profile = tempfile::tempdir().unwrap();
    let root = profile.path().join("extensions");
    let plain = extension(&root, "plain", "a\n");
    let dev = extension(&root, "dev", "b\n");
    fs::create_dir_all(dev.join(".git/refs")).unwrap();
    fs::write(dev.join(".git/config"), "[remote \"origin\"]\n").unwrap();
    fs::create_dir_all(dev.join("node_modules/x")).unwrap();
    fs::write(dev.join("node_modules/x/a.js"), "x").unwrap();
    fs::write(dev.join(".index.tsx.pm-writing"), "keep").unwrap();
    std::os::unix::fs::symlink("/nonexistent", dev.join("link")).unwrap();
    let before = (fingerprint(&plain), fingerprint(&dev));
    let history = History::new(profile.path());
    for _ in 0..2 {
        sync(&history, std::slice::from_ref(&root), first(), edit());
    }
    let _lock = history.lock().unwrap();
    for (id, folder) in [("plain", &plain), ("dev", &dev)] {
        let key = key(folder, id);
        history
            .record(&key, folder, &Author::agent("Claude"), "x")
            .unwrap();
        let tree = history
            .store(&key, folder, &read_folder(folder).unwrap())
            .unwrap();
        history
            .commit(
                &key,
                folder,
                tree,
                &Author::store(),
                "y\n\nChange-Set: r",
                true,
            )
            .unwrap();
        stamp(folder);
        history.log(&key, 10).unwrap();
    }
    assert_eq!((fingerprint(&plain), fingerprint(&dev)), before);
    assert_eq!(
        fs::read_dir(&root).unwrap().count(),
        2,
        "nothing new beside the extensions"
    );
}

#[test]
fn a_change_deep_in_a_large_extension_is_noticed() {
    let profile = tempfile::tempdir().unwrap();
    let dir = extension(&profile.path().join("extensions"), "big", "a\n");
    for d in 0..30 {
        fs::create_dir_all(dir.join(format!("assets/{d}"))).unwrap();
        for f in 0..800 {
            fs::write(dir.join(format!("assets/{d}/{f}.txt")), "x").unwrap();
        }
    }
    let before = stamp(&dir);
    fs::write(dir.join("assets/29/799.txt"), "y").unwrap();
    assert_ne!(stamp(&dir), before);
}

/// The Store stand-in: releases recorded one after another in its own history.
const SERVER: &str = "store~tool";
fn release(server: &History, folder: &Path) -> ObjectId {
    server
        .record(SERVER, folder, &Author::store(), "Release")
        .unwrap();
    server.head(SERVER).unwrap().unwrap().id
}
/// Every object of a release as the Store keeps it: the commit, then each
/// folder and its files, as loose objects.
fn objects(server: &History, commit: ObjectId) -> Vec<(ObjectId, Vec<u8>)> {
    fn add(repo: &gix::Repository, id: ObjectId, out: &mut Vec<(ObjectId, Vec<u8>)>) {
        let hex = id.to_string();
        let path = repo
            .git_dir()
            .join("objects")
            .join(&hex[..2])
            .join(&hex[2..]);
        out.push((id, fs::read(path).unwrap()));
    }
    fn walk(repo: &gix::Repository, tree: ObjectId, out: &mut Vec<(ObjectId, Vec<u8>)>) {
        add(repo, tree, out);
        for entry in repo.find_tree(tree).unwrap().decode().unwrap().entries {
            if entry.mode.kind() == EntryKind::Tree {
                walk(repo, entry.oid.to_owned(), out);
            } else {
                add(repo, entry.oid.to_owned(), out);
            }
        }
    }
    let repo = server.open(SERVER).unwrap().unwrap();
    let mut out = vec![];
    add(&repo, commit, &mut out);
    walk(&repo, version(&repo, commit).unwrap().tree, &mut out);
    out
}
fn frames(objects: &[(ObjectId, Vec<u8>)]) -> Vec<u8> {
    let mut out = vec![];
    for (id, data) in objects {
        out.extend_from_slice(id.as_bytes());
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        out.extend_from_slice(data);
    }
    out
}
/// A Store, a first release of `tool` with an executable script, and a Mac.
fn store_and_mac() -> (tempfile::TempDir, History, PathBuf, ObjectId, History) {
    let dir = tempfile::tempdir().unwrap();
    let server = History::new(&dir.path().join("store"));
    let folder = extension(&dir.path().join("published"), "tool", "1\n2\n3\n4\n5\n");
    fs::create_dir_all(folder.join("bin")).unwrap();
    fs::write(folder.join("bin/run.sh"), "#!/bin/sh\n").unwrap();
    fs::set_permissions(folder.join("bin/run.sh"), fs::Permissions::from_mode(0o755)).unwrap();
    let first = release(&server, &folder);
    let mac = History::new(&dir.path().join("mac"));
    (dir, server, folder, first, mac)
}
/// Writes a release (or version) into a new folder `id` under `root`.
fn checkout(history: &History, key: &str, tree: ObjectId, root: &Path, id: &str) -> PathBuf {
    let folder = root.join(id);
    fs::create_dir_all(&folder).unwrap();
    history.write_tree(key, tree, &folder).unwrap();
    folder
}
pub(super) fn parents_of(history: &History, key: &str, id: ObjectId) -> Vec<ObjectId> {
    let repo = history.open(key).unwrap().unwrap();
    let commit = repo.find_commit(id).unwrap();
    commit.parent_ids().map(|p| p.detach()).collect()
}

#[test]
fn a_release_is_imported_whole_and_anything_damaged_is_refused() {
    let (_dir, server, folder, first, mac) = store_and_mac();
    let key = "store-r~tool";
    let good = objects(&server, first);
    let repo = server.open(SERVER).unwrap().unwrap();
    let blob = good
        .iter()
        .position(|(id, _)| repo.find_object(*id).unwrap().kind == Kind::Blob)
        .unwrap();

    let mut tampered = good.clone();
    let middle = tampered[blob].1.len() / 2;
    tampered[blob].1[middle] ^= 0x40;
    let mut wrong_sha = good.clone();
    wrong_sha[blob].0 = good[0].0;
    let mut missing_blob = good.clone();
    missing_blob.remove(blob);
    fs::write(folder.join("index.tsx"), "1\n2\n3\n4\nfive\n").unwrap();
    let second = release(&server, &folder);
    let mut two_commits = good.clone();
    two_commits.extend(objects(&server, second));
    let mut cut = frames(&good);
    cut.pop();
    for (what, bad) in [
        ("tampered byte", frames(&tampered)),
        ("wrong sha", frames(&wrong_sha)),
        ("missing blob", frames(&missing_blob)),
        ("two commits", frames(&two_commits)),
        ("cut short", cut),
        ("no commit", frames(&good[1..])),
    ] {
        let error = mac.import(&mac.lock().unwrap(), key, &bad).expect_err(what);
        assert!(!error.0.contains("git"), "{what}: {error}");
    }
    assert!(mac.open(key).unwrap().is_none(), "nothing was stored");

    let imported = mac
        .import(&mac.lock().unwrap(), key, &frames(&good))
        .unwrap();
    assert_eq!(imported.commit, first);
    assert_eq!(imported.tree, version(&repo, first).unwrap().tree);
    assert!(imported.parents.is_empty());
    assert_eq!(
        mac.files(key, imported.tree).unwrap(),
        server.files(SERVER, imported.tree).unwrap()
    );
    // A later release needs only what's new: the rest is already here.
    let known: HashSet<ObjectId> = good.iter().map(|(id, _)| *id).collect();
    let new: Vec<_> = objects(&server, second)
        .into_iter()
        .filter(|(id, _)| !known.contains(id))
        .collect();
    let imported = mac
        .import(&mac.lock().unwrap(), key, &frames(&new))
        .unwrap();
    assert_eq!((imported.commit, imported.parents), (second, vec![first]));
    // Importing the same release again changes nothing.
    mac.import(&mac.lock().unwrap(), key, &frames(&good))
        .unwrap();
    assert!(
        mac.head(key).unwrap().is_none(),
        "importing records no version"
    );
}

#[test]
fn a_release_read_in_memory_is_checked_whole_and_makes_no_history() {
    let (dir, server, folder, first, mac) = store_and_mac();
    let good = objects(&server, first);
    let release = Release::parse(&frames(&good)).unwrap();
    assert_eq!(release.imported.commit, first);
    assert_eq!(
        release.files().unwrap(),
        server.files(SERVER, release.imported.tree).unwrap()
    );
    assert!(release.files().unwrap()["bin/run.sh"].executable);
    // Only whole: a release can't lean on objects a history has.
    assert!(Release::parse(&frames(&good[..good.len() - 1])).is_err());
    assert!(!dir.path().join("mac").exists(), "no history was made");
    // Stored as an import stores it.
    let imported = mac
        .import_release(&mac.lock().unwrap(), "store-r~tool", &release)
        .unwrap();
    assert_eq!(imported, release.imported);
    assert!(mac.head("store-r~tool").unwrap().is_none());
    // A Store install's key is known before its folder has a marker.
    fs::write(folder.join(STORE_MARKER), r#"{"repoId":"r/1"}"#).unwrap();
    assert_eq!(key(&folder, "tool"), store_key("r/1", "tool"));
    assert_eq!(store_key("r/1", "tool"), "store-r1~tool");
}

#[test]
fn the_stores_head_and_releases_are_named() {
    let (_dir, server, _folder, first, mac) = store_and_mac();
    let key = "store-r~tool";
    assert_eq!(mac.remote_head(key).unwrap(), None);
    mac.import(&mac.lock().unwrap(), key, &frames(&objects(&server, first)))
        .unwrap();
    mac.set_remote_head(key, first).unwrap();
    mac.set_tag(key, "1.0.0", first).unwrap();
    assert_eq!(mac.remote_head(key).unwrap(), Some(first));
    assert_eq!(mac.tag(key, "1.0.0").unwrap(), Some(first));
    assert_eq!(mac.tag(key, "1.0.1").unwrap(), None);
    assert!(mac.set_tag(key, "bad..name", first).is_err());
    let tree = version(&mac.open(key).unwrap().unwrap(), first)
        .unwrap()
        .tree;
    assert!(
        mac.set_remote_head(key, tree).is_err(),
        "only a release is named"
    );
}

#[test]
fn linking_adopts_starts_on_merges_with_or_leaves_a_release() {
    let (dir, server, folder, first, mac) = store_and_mac();
    let installed = dir.path().join("extensions");
    let you = Author::person(None);
    mac.import(
        &mac.lock().unwrap(),
        "store-r~tool",
        &frames(&objects(&server, first)),
    )
    .unwrap();

    // No history, the folder is the release: the release is the history.
    let tool = checkout(&mac, "store-r~tool", first, &installed, "tool");
    let linked = mac.link(
        &mac.lock().unwrap(),
        "store-r~tool",
        &tool,
        first,
        &you,
        "Linked to the Store",
    );
    assert_eq!(linked.unwrap(), Linked::Adopted);
    assert_eq!(mac.head("store-r~tool").unwrap().unwrap().id, first);
    // Linking again changes nothing.
    let linked = mac.link(
        &mac.lock().unwrap(),
        "store-r~tool",
        &tool,
        first,
        &you,
        "Linked to the Store",
    );
    assert_eq!(linked.unwrap(), Linked::Already);

    // No history, the folder was edited: a version on top of the release.
    mac.import(
        &mac.lock().unwrap(),
        "store-r~edited",
        &frames(&objects(&server, first)),
    )
    .unwrap();
    let edited = checkout(&mac, "store-r~edited", first, &installed, "edited");
    fs::write(edited.join("notes.txt"), "mine").unwrap();
    let Linked::Started(started) = mac
        .link(
            &mac.lock().unwrap(),
            "store-r~edited",
            &edited,
            first,
            &you,
            "Linked to the Store",
        )
        .unwrap()
    else {
        panic!("started")
    };
    assert_eq!(parents_of(&mac, "store-r~edited", started), [first]);

    // Edits here, then a new release: a version joins both, holding the folder.
    fs::write(tool.join("notes.txt"), "mine").unwrap();
    let edit = mac
        .record("store-r~tool", &tool, &you, "Edited on this Mac")
        .unwrap()
        .unwrap();
    fs::write(folder.join("index.tsx"), "1\n2\n3\n4\nfive\n").unwrap();
    let second = release(&server, &folder);
    mac.import(
        &mac.lock().unwrap(),
        "store-r~tool",
        &frames(&objects(&server, second)),
    )
    .unwrap();
    let Linked::Merged(merged) = mac
        .link(
            &mac.lock().unwrap(),
            "store-r~tool",
            &tool,
            second,
            &you,
            "Linked to the Store",
        )
        .unwrap()
    else {
        panic!("merged")
    };
    assert_eq!(parents_of(&mac, "store-r~tool", merged), [edit, second]);
    let head = mac.head("store-r~tool").unwrap().unwrap();
    assert_eq!(
        mac.files("store-r~tool", head.tree).unwrap(),
        read_folder(&tool).unwrap()
    );
    assert_eq!(
        mac.merge_base("store-r~tool", head.id, second).unwrap(),
        Some(second)
    );
}

#[test]
fn a_new_release_fast_forwards_only_without_edits() {
    let (dir, server, folder, first, mac) = store_and_mac();
    mac.import(
        &mac.lock().unwrap(),
        "store-r~tool",
        &frames(&objects(&server, first)),
    )
    .unwrap();
    assert!(mac.fast_forward("store-r~tool", first).unwrap());
    assert!(mac.fast_forward("store-r~tool", first).unwrap());
    fs::write(folder.join("index.tsx"), "1\n2\n3\n4\nfive\n").unwrap();
    let second = release(&server, &folder);
    mac.import(
        &mac.lock().unwrap(),
        "store-r~tool",
        &frames(&objects(&server, second)),
    )
    .unwrap();
    assert!(mac.fast_forward("store-r~tool", second).unwrap());
    assert_eq!(mac.head("store-r~tool").unwrap().unwrap().id, second);
    // Back to an older release, or past edits made here: never.
    assert!(!mac.fast_forward("store-r~tool", first).unwrap());
    let tool = checkout(&mac, "store-r~tool", second, &dir.path().join("x"), "tool");
    fs::write(tool.join("notes.txt"), "mine").unwrap();
    let edit = mac
        .record("store-r~tool", &tool, &Author::person(None), "Edited")
        .unwrap()
        .unwrap();
    fs::write(folder.join("index.tsx"), "1\n2\n3\n4\n6\n").unwrap();
    let third = release(&server, &folder);
    mac.import(
        &mac.lock().unwrap(),
        "store-r~tool",
        &frames(&objects(&server, third)),
    )
    .unwrap();
    assert!(!mac.fast_forward("store-r~tool", third).unwrap());
    assert_eq!(mac.head("store-r~tool").unwrap().unwrap().id, edit);
}

#[test]
fn history_begins_where_a_fetched_release_has_no_past() {
    let (dir, server, folder, _first, mac) = store_and_mac();
    fs::write(folder.join("index.tsx"), "1\n2\n3\n4\nfive\n").unwrap();
    let second = release(&server, &folder);
    let imported = mac
        .import(
            &mac.lock().unwrap(),
            "store-r~tool",
            &frames(&objects(&server, second)),
        )
        .unwrap();
    assert_eq!(imported.parents.len(), 1, "names a parent that isn't here");
    assert!(mac.fast_forward("store-r~tool", second).unwrap());
    let head = mac.head("store-r~tool").unwrap().unwrap();
    assert_eq!((head.id, head.parent), (second, None));
    let tool = checkout(&mac, "store-r~tool", second, &dir.path().join("x"), "tool");
    fs::write(tool.join("notes.txt"), "mine").unwrap();
    let edit = mac
        .record("store-r~tool", &tool, &Author::person(None), "Edited")
        .unwrap()
        .unwrap();
    let log = mac.log("store-r~tool", 10).unwrap();
    assert_eq!(log.iter().map(|v| v.id).collect::<Vec<_>>(), [edit, second]);
    assert_eq!(
        mac.merge_base("store-r~tool", edit, second).unwrap(),
        Some(second)
    );
}

#[test]
fn an_update_merges_edits_made_here_with_the_new_release() {
    let (dir, server, folder, first, mac) = store_and_mac();
    let key = "store-r~tool";
    mac.import(&mac.lock().unwrap(), key, &frames(&objects(&server, first)))
        .unwrap();
    mac.fast_forward(key, first).unwrap();
    let tool = checkout(&mac, key, first, &dir.path().join("x"), "tool");
    fs::write(tool.join("index.tsx"), "one\n2\n3\n4\n5\n").unwrap();
    let ours = mac
        .record(key, &tool, &Author::person(None), "Edited")
        .unwrap()
        .unwrap();
    fs::write(folder.join("index.tsx"), "1\n2\n3\n4\nfive\n").unwrap();
    let theirs = release(&server, &folder);
    mac.import(
        &mac.lock().unwrap(),
        key,
        &frames(&objects(&server, theirs)),
    )
    .unwrap();

    let base = mac.merge_base(key, ours, theirs).unwrap();
    assert_eq!(base, Some(first));
    let merge = mac.merge(key, base, ours, theirs, Sides::Release, &Choices::new()).unwrap();
    assert!(merge.clashes.is_empty(), "{merge:?}");
    let tree = merge.tree.unwrap();
    assert_eq!(
        mac.files(key, tree).unwrap()["index.tsx"].data,
        b"one\n2\n3\n4\nfive\n"
    );
    let merged = mac
        .commit_with_parents(key, tree, &[ours, theirs], &Author::app(), "Updated")
        .unwrap();
    assert_eq!(mac.head(key).unwrap().unwrap().id, merged);
    assert_eq!(parents_of(&mac, key, merged), [ours, theirs]);
    assert_eq!(mac.merge_base(key, merged, theirs).unwrap(), Some(theirs));
    // The first parent must be the newest version.
    assert!(
        mac.commit_with_parents(key, tree, &[theirs], &Author::app(), "x")
            .is_err()
    );
}

fn files(list: &[(&str, &str)]) -> Files {
    list.iter()
        .map(|(path, data)| {
            let file = File {
                data: data.as_bytes().to_vec(),
                executable: false,
            };
            (path.to_string(), file)
        })
        .collect()
}
/// Merges three sets of files: the merged files, or the paths that clash.
fn three_way(
    base: &Files,
    ours: &Files,
    theirs: &Files,
) -> std::result::Result<Files, Vec<String>> {
    let profile = tempfile::tempdir().unwrap();
    let history = History::new(profile.path());
    let folder = profile.path().join("tool");
    let [b, o, t] = [base, ours, theirs].map(|f| history.store("local~tool", &folder, f).unwrap());
    let merge = history
        .merge("local~tool", Some(b), o, t, Sides::Release, &Choices::new())
        .unwrap();
    match merge.tree {
        Some(tree) => {
            assert!(merge.clashes.is_empty());
            Ok(history.files("local~tool", tree).unwrap())
        }
        None => Err(merge.clashes.into_iter().map(|clash| clash.path).collect()),
    }
}

#[test]
fn changes_to_different_files_and_lines_merge() {
    let base = files(&[
        ("a.ts", "1\n2\n3\n4\n5\n"),
        ("b.ts", "b\n"),
        ("gone.ts", "x\n"),
    ]);
    let mut ours = files(&[
        ("a.ts", "one\n2\n3\n4\n5\n"),
        ("b.ts", "b\n"),
        ("gone.ts", "x\n"),
    ]);
    ours.get_mut("b.ts").unwrap().executable = true;
    let theirs = files(&[
        ("a.ts", "1\n2\n3\n4\nfive\n"),
        ("b.ts", "B\n"),
        ("src/new.ts", "n\n"),
    ]);
    let merged = three_way(&base, &ours, &theirs).unwrap();
    let mut want = files(&[
        ("a.ts", "one\n2\n3\n4\nfive\n"),
        ("b.ts", "B\n"),
        ("src/new.ts", "n\n"),
    ]);
    want.get_mut("b.ts").unwrap().executable = true;
    assert_eq!(merged, want);
}

#[test]
fn clashing_changes_name_their_paths() {
    let base = files(&[("a.ts", "1\n2\n3\n"), ("b.ts", "b\n"), ("c.png", "\0x")]);
    // The same line changed two ways.
    let ours = files(&[("a.ts", "1\nours\n3\n"), ("b.ts", "b\n"), ("c.png", "\0x")]);
    let theirs = files(&[
        ("a.ts", "1\ntheirs\n3\n"),
        ("b.ts", "b\n"),
        ("c.png", "\0x"),
    ]);
    assert_eq!(three_way(&base, &ours, &theirs), Err(vec!["a.ts".into()]));
    // Deleted on one side, changed on the other (either way round).
    let deleted = files(&[("a.ts", "1\n2\n3\n"), ("c.png", "\0x")]);
    let changed = files(&[("a.ts", "1\n2\n3\n"), ("b.ts", "B\n"), ("c.png", "\0x")]);
    assert_eq!(
        three_way(&base, &deleted, &changed),
        Err(vec!["b.ts".into()])
    );
    assert_eq!(
        three_way(&base, &changed, &deleted),
        Err(vec!["b.ts".into()])
    );
    // Deleted on one side, unchanged on the other: deleted.
    assert_eq!(three_way(&base, &deleted, &base), Ok(deleted.clone()));
    // A binary file both changed.
    let ours = files(&[("a.ts", "1\n2\n3\n"), ("b.ts", "b\n"), ("c.png", "\0y")]);
    let theirs = files(&[("a.ts", "1\n2\n3\n"), ("b.ts", "b\n"), ("c.png", "\0z")]);
    assert_eq!(three_way(&base, &ours, &theirs), Err(vec!["c.png".into()]));
    // A file where the other side made a folder.
    let ours = files(&[("x", "file\n")]);
    let theirs = files(&[("x/y", "inside\n")]);
    assert_eq!(
        three_way(&Files::new(), &ours, &theirs),
        Err(vec!["x".into(), "x/y".into()])
    );
}

#[test]
fn a_file_both_sides_added_merges_only_when_the_same() {
    let base = files(&[("a.ts", "a\n")]);
    let same = files(&[("a.ts", "a\n"), ("new.ts", "n\n")]);
    assert_eq!(three_way(&base, &same, &same), Ok(same.clone()));
    let other = files(&[("a.ts", "a\n"), ("new.ts", "m\n")]);
    assert_eq!(three_way(&base, &same, &other), Err(vec!["new.ts".into()]));
    let empty = files(&[("a.ts", "a\n"), ("new.ts", "")]);
    assert_eq!(three_way(&base, &empty, &other), Err(vec!["new.ts".into()]));
}

#[test]
fn a_version_written_out_is_the_folder_it_came_from() {
    let profile = tempfile::tempdir().unwrap();
    let root = profile.path().join("extensions");
    let tool = extension(&root, "tool", "a\n");
    fs::create_dir_all(tool.join("bin/deep")).unwrap();
    fs::write(tool.join("bin/deep/run.sh"), "#!/bin/sh\n").unwrap();
    fs::set_permissions(
        tool.join("bin/deep/run.sh"),
        fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    fs::write(tool.join(".DS_Store"), "x").unwrap();
    fs::write(tool.join(STORE_MARKER), r#"{"repoId":"r"}"#).unwrap();
    let before = fingerprint(&tool);
    let history = History::new(profile.path());
    history
        .record("local~tool", &tool, &Author::app(), "Started")
        .unwrap();
    let head = history.head("local~tool").unwrap().unwrap();

    let staging = root.join(".tool.install");
    fs::create_dir_all(&staging).unwrap();
    history.write_tree("local~tool", head.id, &staging).unwrap();
    assert_eq!(read_folder(&staging).unwrap(), read_folder(&tool).unwrap());
    let mode = fs::metadata(staging.join("bin/deep/run.sh"))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o111, 0o111);
    assert!(!staging.join(STORE_MARKER).exists() && !staging.join(".DS_Store").exists());
    assert_eq!(
        fingerprint(&tool),
        before,
        "the folder it came from is untouched"
    );
    // Only into an empty folder.
    let error = history
        .write_tree("local~tool", head.tree, &staging)
        .unwrap_err();
    assert!(error.0.contains("isn't empty"), "{error}");
}

#[test]
fn the_store_marker_never_enters_a_version_and_writers_keep_their_own() {
    let profile = tempfile::tempdir().unwrap();
    let root = profile.path().join("extensions");
    let tool = extension(&root, "tool", "a\n");
    let marker = r#"{"repoId":"r-1","releaseId":"x"}"#;
    fs::write(tool.join(STORE_MARKER), marker).unwrap();
    fs::create_dir_all(tool.join("src/deep")).unwrap();
    fs::write(tool.join("src/deep").join(STORE_MARKER), "source").unwrap();
    let history = History::new(profile.path());
    let key = key(&tool, "tool");
    let names = |tree: ObjectId| -> Vec<String> {
        let repo = history.open(&key).unwrap().unwrap();
        let tree = repo.find_tree(tree).unwrap();
        tree.decode()
            .unwrap()
            .entries
            .iter()
            .map(|e| e.filename.to_string())
            .collect()
    };

    // An older history kept the marker in its versions.
    let mut old = read_folder(&tool).unwrap();
    old.insert(
        STORE_MARKER.into(),
        File {
            data: marker.into(),
            executable: false,
        },
    );
    let old_tree = history.store(&key, &tool, &old).unwrap();
    history
        .commit(&key, &tool, old_tree, &Author::store(), "Installed", false)
        .unwrap();
    assert!(names(old_tree).contains(&STORE_MARKER.to_owned()));
    assert!(
        !history
            .files(&key, old_tree)
            .unwrap()
            .contains_key(STORE_MARKER)
    );

    // The marker leaving the recorded files is nobody's edit: recording
    // the unchanged folder makes no version, so no one is named for it.
    assert_eq!(
        history
            .record(&key, &tool, &Author::person(None), "Edited on this Mac")
            .unwrap(),
        None
    );
    assert_eq!(history.head(&key).unwrap().unwrap().tree, old_tree);
    // A real edit is recorded without the marker; only one deeper in is source.
    fs::write(tool.join("index.tsx"), "b\n").unwrap();
    history
        .record(&key, &tool, &Author::app(), "Recorded")
        .unwrap()
        .unwrap();
    let head = history.head(&key).unwrap().unwrap();
    assert!(!names(head.tree).contains(&STORE_MARKER.to_owned()));
    fs::write(tool.join("index.tsx"), "a\n").unwrap();
    let files = history.files(&key, old_tree).unwrap();
    assert_eq!(files["src/deep/.powermove-store.json"].data, b"source");
    assert_eq!(fs::read_to_string(tool.join(STORE_MARKER)).unwrap(), marker);

    // Writing out the old version never writes its stale marker: the caller
    // adds its own, which recording leaves out again.
    let staging = root.join(".tool.install");
    fs::create_dir_all(&staging).unwrap();
    history.write_tree(&key, old_tree, &staging).unwrap();
    assert!(!staging.join(STORE_MARKER).exists());
    fs::write(
        staging.join(STORE_MARKER),
        r#"{"repoId":"r-1","releaseId":"y"}"#,
    )
    .unwrap();
    assert_eq!(read_folder(&staging).unwrap(), files);
}

/// Audit 5: an object already here is hashed again before it is reused,
/// and a checkout never hands on bytes that aren't what their id says.
#[test]
fn an_import_never_reuses_a_wrong_object_already_here() {
    let (_dir, server, _folder, first, mac) = store_and_mac();
    let key = "store-r~tool";
    let good = objects(&server, first);
    // A different, valid object planted where one of the release's blobs goes.
    let (blob, _) = good
        .iter()
        .find(|(id, _)| {
            server
                .open(SERVER)
                .unwrap()
                .unwrap()
                .find_object(*id)
                .unwrap()
                .kind
                == Kind::Blob
        })
        .cloned()
        .unwrap();
    let planted = mac
        .store(key, &mac.root().join("x"), &files(&[("a", "planted\n")]))
        .unwrap();
    let repo = mac.open(key).unwrap().unwrap();
    let planted_blob = repo.find_tree(planted).unwrap().decode().unwrap().entries[0]
        .oid
        .to_owned();
    let path = |id: ObjectId| {
        let hex = id.to_string();
        repo.git_dir()
            .join("objects")
            .join(&hex[..2])
            .join(&hex[2..])
    };
    fs::create_dir_all(path(blob).parent().unwrap()).unwrap();
    fs::copy(path(planted_blob), path(blob)).unwrap();
    let imported = mac
        .import(&mac.lock().unwrap(), key, &frames(&good))
        .unwrap();
    assert_eq!(
        mac.files(key, imported.tree).unwrap(),
        server.files(SERVER, imported.tree).unwrap(),
        "the genuine bytes, not the planted ones"
    );
    // Damage after import: checkout refuses instead of writing it.
    fs::remove_file(path(blob)).unwrap();
    fs::copy(path(planted_blob), path(blob)).unwrap();
    assert!(mac.files(key, imported.tree).is_err());
    let out = mac.root().join("out");
    fs::create_dir_all(&out).unwrap();
    assert!(mac.write_tree(key, imported.tree, &out).is_err());
}

/// Audit 6: what history leaves out of a folder is carried into a staged
/// version unchanged.
#[test]
fn files_history_leaves_out_are_carried_into_a_staged_version() {
    let dir = tempfile::tempdir().unwrap();
    let live = extension(dir.path(), "tool", "a\n");
    fs::create_dir_all(live.join(".git/refs")).unwrap();
    fs::write(live.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
    fs::create_dir_all(live.join("src/node_modules/dep")).unwrap();
    fs::write(live.join("src/node_modules/dep/index.js"), "x").unwrap();
    fs::write(live.join("big.bin"), vec![7u8; (MAX_FILE + 1) as usize]).unwrap();
    std::os::unix::fs::symlink("index.tsx", live.join("alias")).unwrap();
    fs::write(live.join(STORE_MARKER), "{}").unwrap();
    let staging = dir.path().join(".tool.stage");
    fs::create_dir_all(staging.join("src")).unwrap();
    fs::write(staging.join("index.tsx"), "b\n").unwrap();
    carry_untracked(&live, &staging).unwrap();
    assert_eq!(
        fs::read(staging.join(".git/HEAD")).unwrap(),
        b"ref: refs/heads/main\n"
    );
    assert_eq!(
        fs::read(staging.join("src/node_modules/dep/index.js")).unwrap(),
        b"x"
    );
    assert_eq!(
        fs::metadata(staging.join("big.bin")).unwrap().len(),
        MAX_FILE + 1
    );
    assert_eq!(
        fs::read_link(staging.join("alias")).unwrap(),
        Path::new("index.tsx")
    );
    // What the version holds stays as staged; the marker is the caller's.
    assert_eq!(fs::read(staging.join("index.tsx")).unwrap(), b"b\n");
    assert!(!staging.join("src/rows.tsx").exists());
    assert!(!staging.join(STORE_MARKER).exists());
}

/// Audit 14: names this Mac takes for one never merge or check out silently.
#[test]
fn names_that_differ_only_in_case_clash() {
    assert_eq!(case_clashes(["Lib/b", "lib/a", "x"]), ["Lib", "lib"]);
    assert_eq!(case_clashes(["Note.ts", "note.ts"]), ["Note.ts", "note.ts"]);
    assert!(case_clashes(["a/b", "a/c", "ab"]).is_empty());
    let base = files(&[("index.ts", "1\n")]);
    let ours = files(&[("index.ts", "1\n"), ("Note.ts", "mine\n")]);
    let theirs = files(&[("index.ts", "1\n"), ("note.ts", "theirs\n")]);
    let clashes = three_way(&base, &ours, &theirs).unwrap_err();
    assert_eq!(clashes, ["Note.ts", "note.ts"]);
    // A tree holding both spellings is refused at checkout, nothing written.
    let profile = tempfile::tempdir().unwrap();
    let history = History::new(profile.path());
    let both = files(&[("Lib/b", "b"), ("lib/a", "a")]);
    let tree = history
        .store("local~tool", &profile.path().join("tool"), &both)
        .unwrap();
    let out = profile.path().join("out");
    fs::create_dir_all(&out).unwrap();
    assert!(history.write_tree("local~tool", tree, &out).is_err());
    assert_eq!(fs::read_dir(&out).unwrap().count(), 0);
}

/// Audit 16: a tree that repeats folders can't expand past the limits.
#[test]
fn a_tree_of_repeated_folders_expands_within_the_limits() {
    let (_dir, server, _folder, _first, _mac) = store_and_mac();
    let repo = server.open(SERVER).unwrap().unwrap();
    let blob = repo.write_blob(b"x").unwrap().detach();
    let mut tree = gix::objs::Tree::empty();
    for i in 0..200 {
        tree.entries.push(Entry {
            mode: EntryKind::Blob.into(),
            filename: format!("f{i:03}").into(),
            oid: blob,
        });
    }
    tree.entries.sort();
    let leaf = repo.write_object(&tree).unwrap().detach();
    let mut top = gix::objs::Tree::empty();
    for i in 0..200 {
        top.entries.push(Entry {
            mode: EntryKind::Tree.into(),
            filename: format!("d{i:03}").into(),
            oid: leaf,
        });
    }
    top.entries.sort();
    let wide = repo.write_object(&top).unwrap().detach();
    // 40,000 paths from a few kilobytes.
    assert!(server.files(SERVER, wide).is_err());
    // And nesting deeper than any extension needs.
    let mut deep = leaf;
    for _ in 0..=MAX_DEPTH {
        let mut t = gix::objs::Tree::empty();
        t.entries.push(Entry {
            mode: EntryKind::Tree.into(),
            filename: "d".into(),
            oid: deep,
        });
        deep = repo.write_object(&t).unwrap().detach();
    }
    assert!(server.files(SERVER, deep).is_err());
    assert_eq!(server.files(SERVER, leaf).unwrap().len(), 200);
}

/// Audit 13: the Store's newest release this Mac has seen only moves forward.
#[test]
fn the_stores_newest_release_never_moves_back() {
    let (_dir, server, folder, first, mac) = store_and_mac();
    let key = "store-r~tool";
    fs::write(folder.join("index.tsx"), "two\n").unwrap();
    let second = release(&server, &folder);
    let lock = mac.lock().unwrap();
    mac.import(&lock, key, &frames(&objects(&server, first)))
        .unwrap();
    mac.import(&lock, key, &frames(&objects(&server, second)))
        .unwrap();
    assert!(mac.set_remote_head(key, second).unwrap());
    assert!(!mac.set_remote_head(key, first).unwrap());
    assert_eq!(mac.remote_head(key).unwrap(), Some(second));
    assert!(mac.contains(key, second, first).unwrap());
    assert!(!mac.contains(key, first, second).unwrap());
}

/// A shipped built-in's version is kept aside, named, without becoming the
/// newest version.
#[test]
fn a_version_kept_aside_is_named_but_not_the_newest() {
    let dir = tempfile::tempdir().unwrap();
    let history = History::new(dir.path());
    let folder = extension(dir.path(), "tool", "a\n");
    let mine = history
        .record("local~tool", &folder, &Author::app(), "First")
        .unwrap()
        .unwrap();
    let tree = history
        .store("local~tool", &folder, &files(&[("x", "1")]))
        .unwrap();
    let aside = history
        .commit_aside("local~tool", &folder, tree, &[], &Author::app(), "Shipped")
        .unwrap();
    history.set_builtin_head("local~tool", aside).unwrap();
    assert_eq!(history.builtin_head("local~tool").unwrap(), Some(aside));
    assert_eq!(history.head("local~tool").unwrap().unwrap().id, mine);
    assert_eq!(history.version("local~tool", aside).unwrap().tree, tree);
}

/// Hand run 2: Settings' History stayed as first read. Every new version
/// and every name moved counts as a change a view reads again on.
#[test]
fn every_new_version_and_name_counts_as_a_change() {
    let root = tempfile::tempdir().unwrap();
    let profile = tempfile::tempdir().unwrap();
    let folder = extension(root.path(), "tool", "export default 1;\n");
    let history = History::new(profile.path());
    let key = key(&folder, "tool");
    let before = changes();
    let first = history.record(&key, &folder, &YOU, "Edited on this Mac").unwrap().unwrap();
    let recorded = changes();
    assert!(recorded > before);
    history.set_tag(&key, "1.0.0", first).unwrap();
    assert!(changes() > recorded);
}
