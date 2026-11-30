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
fn fingerprint(dir: &Path) -> BTreeMap<String, (Vec<u8>, u32, SystemTime)> {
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
