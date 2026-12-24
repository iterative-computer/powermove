//! Two Macs and a workspace that share one extension: every rule of a line,
//! and the ones that keep what was never shared on the Mac it was made on.
use super::{
    tests::{fingerprint, parents_of},
    *,
};

const WS: &str = "team";
const OWN: &str = "own";
const KEY: &str = "local~tool";

/// The workspace's side: it takes a push only when it follows its newest.
struct Workspace {
    history: History,
}
impl Workspace {
    fn newest(&self, ws: &str) -> Option<ObjectId> {
        self.history.line(KEY, ws).unwrap()
    }
    fn take(&self, ws: &str, from: &Mac, commits: &[ObjectId]) {
        let head = *commits.last().unwrap();
        let ids = from.history.objects_of(KEY, commits).unwrap();
        let frames = from.history.frames(KEY, &ids).unwrap();
        let held = self.history.lock().unwrap();
        let taken = self
            .history
            .import_line(&held, KEY, ws, &frames, head, &HashSet::new());
        assert!(taken.unwrap(), "the push follows the line's newest");
    }
    /// Every commit of the line, newest first.
    fn log(&self, ws: &str) -> Vec<ObjectId> {
        let repo = self.history.open(KEY).unwrap().unwrap();
        let mut out = Vec::new();
        let mut next: Vec<_> = self.newest(ws).into_iter().collect();
        while let Some(id) = next.pop() {
            if !out.contains(&id) {
                out.push(id);
                next.extend(parents(&repo, id).unwrap());
            }
        }
        out
    }
}
struct Mac {
    history: History,
    folder: PathBuf,
}
impl Mac {
    fn new(dir: &Path, name: &str) -> Self {
        let folder = dir.join(name).join("extensions/tool");
        fs::create_dir_all(&folder).unwrap();
        Self {
            history: History::new(&dir.join(name)),
            folder,
        }
    }
    /// Saves a file and records it, as the recorder does.
    fn save(&self, path: &str, text: &str) -> ObjectId {
        fs::write(self.folder.join(path), text).unwrap();
        let you = Author::person(None);
        self.history
            .record(KEY, &self.folder, &you, "Edited in Secret Launch")
            .unwrap();
        self.tree()
    }
    fn tree(&self) -> ObjectId {
        self.head().tree
    }
    fn head(&self) -> Version {
        self.history.head(KEY).unwrap().unwrap()
    }
    fn text(&self, path: &str) -> String {
        fs::read_to_string(self.folder.join(path)).unwrap()
    }
    fn commits(&self, ws: &str, trees: &[ObjectId]) -> Result<Vec<ObjectId>> {
        let changes: Vec<_> = trees.iter().map(|tree| change(*tree)).collect();
        self.steps(ws, &changes)
    }
    fn steps(&self, ws: &str, changes: &[LineChange]) -> Result<Vec<ObjectId>> {
        let held = self.history.lock().unwrap();
        self.history
            .line_commits(&held, KEY, ws, &self.folder, changes)
    }
    fn push(&self, workspace: &Workspace, ws: &str, trees: &[ObjectId]) -> Vec<ObjectId> {
        let commits = self.commits(ws, trees).unwrap();
        if let Some(last) = commits.last() {
            workspace.take(ws, self, &commits);
            self.accepted(ws, *last);
        }
        commits
    }
    fn accepted(&self, ws: &str, commit: ObjectId) {
        let held = self.history.lock().unwrap();
        self.history.line_accepted(&held, KEY, ws, commit).unwrap();
    }
    fn fetch(&self, workspace: &Workspace, ws: &str) {
        let commits = workspace.log(ws);
        let ids = workspace.history.objects_of(KEY, &commits).unwrap();
        let frames = workspace.history.frames(KEY, &ids).unwrap();
        let held = self.history.lock().unwrap();
        let moved = self
            .history
            .import_line(&held, KEY, ws, &frames, commits[0], &HashSet::new());
        assert!(moved.unwrap());
    }
    fn incoming(&self, ws: &str, choices: &Choices) -> Option<Incoming> {
        let held = self.history.lock().unwrap();
        self.history.incoming(&held, KEY, ws, choices).unwrap()
    }
    /// Takes in what the line has: the folder, then the version.
    fn take(&self, incoming: &Incoming) {
        let tree = incoming.merge.tree.expect("nothing left to settle");
        fs::remove_dir_all(&self.folder).unwrap();
        fs::create_dir_all(&self.folder).unwrap();
        self.history.write_tree(KEY, tree, &self.folder).unwrap();
        let you = Author::person(None);
        self.history
            .commit_with_parents(KEY, tree, &incoming.parents(), &you, "Pulled")
            .unwrap();
    }
    fn pull(&self, workspace: &Workspace, ws: &str) -> bool {
        self.fetch(workspace, ws);
        let incoming = self.incoming(ws, &Choices::new());
        if let Some(incoming) = &incoming {
            assert!(incoming.merge.clashes.is_empty(), "{:?}", incoming.merge);
            self.take(incoming);
        }
        incoming.is_some()
    }
}
fn change(tree: ObjectId) -> LineChange {
    LineChange { tree, merged: None }
}
fn two_macs() -> (tempfile::TempDir, Workspace, Mac, Mac) {
    let dir = tempfile::tempdir().unwrap();
    let workspace = Workspace {
        history: History::new(&dir.path().join("workspace")),
    };
    let (a, b) = (Mac::new(dir.path(), "a"), Mac::new(dir.path(), "b"));
    (dir, workspace, a, b)
}
/// Both Macs have the same shared version of a tool with five lines.
fn shared() -> (tempfile::TempDir, Workspace, Mac, Mac) {
    let (dir, workspace, a, b) = two_macs();
    let tree = a.save("index.tsx", "1\n2\n3\n4\n5\n");
    a.push(&workspace, WS, &[tree]);
    b.pull(&workspace, WS);
    (dir, workspace, a, b)
}

#[test]
fn a_line_starts_without_a_parent_and_never_carries_earlier_history() {
    let (_dir, workspace, a, _b) = two_macs();
    let secret = a.save("index.tsx", "const key = 'never shared';\n");
    let before = a.head().id;
    let tree = a.save("index.tsx", "const key = load();\n");
    let made = a.push(&workspace, WS, &[tree]);
    assert_eq!(made.len(), 1);
    let first = workspace.history.version(KEY, made[0]).unwrap();
    assert!(parents_of(&workspace.history, KEY, made[0]).is_empty());
    assert_eq!(first.tree, tree);
    let repo = workspace.history.open(KEY).unwrap().unwrap();
    for never in [secret, before, a.head().id] {
        assert!(repo.find_object(never).is_err(), "{never} left the Mac");
    }
    let raw = repo.find_object(made[0]).unwrap().data.clone();
    // Exactly what the workspace takes, naming nobody and no project.
    let who = "Powermove <library@users.trypowermove.com> 0 +0000";
    let line = format!("tree {tree}\nauthor {who}\ncommitter {who}\n\nVersion");
    assert_eq!(String::from_utf8(raw).unwrap(), line);
    // This Mac's own past is still under its newest version.
    let ours = parents_of(&a.history, KEY, a.head().id);
    assert_eq!(ours.len(), 2);
    assert_eq!(ours[1], made[0]);
    assert!(a.history.contains(KEY, ours[0], before).unwrap());
}

/// The workspace refuses a line commit by any other name.
#[test]
fn line_commits_say_what_the_workspace_expects() {
    let wire = include_str!("../../../../../packages/registry/src/wire/sync.ts");
    let identity = wire
        .lines()
        .find(|line| line.starts_with("export const LINE_IDENTITY"))
        .unwrap();
    let ours =
        "{ name: 'Powermove', email: 'library@users.trypowermove.com', time: 0, tz: '+0000' }";
    assert!(identity.contains(ours), "{identity}");
}

#[test]
fn a_new_line_is_one_commit_and_no_line_starts_twice() {
    let (_dir, workspace, a, b) = two_macs();
    let first = a.save("index.tsx", "one\n");
    let tree = a.save("index.tsx", "two\n");
    let made = a.push(&workspace, WS, &[first, tree]);
    assert_eq!(made.len(), 1);
    assert_eq!(workspace.history.version(KEY, made[0]).unwrap().tree, tree);
    // A folder from before it had anything of the line.
    let own = b.save("notes.md", "own\n");
    b.fetch(&workspace, WS);
    assert_eq!(b.commits(WS, &[own]).unwrap_err().0, LINE_MOVED);
    assert!(b.pull(&workspace, WS));
    let merged = LineChange {
        merged: Some(made[0]),
        ..change(b.tree())
    };
    let next = b.steps(WS, &[change(own), merged]).unwrap();
    assert_eq!(next.len(), 1);
    assert_eq!(parents_of(&b.history, KEY, next[0]), made);
}

#[test]
fn a_line_that_starts_again_is_followed_without_what_was_before() {
    let (_dir, workspace, a, b) = shared();
    let tree = a.save("index.tsx", "1\n2\n3\n4\nfive\n");
    a.push(&workspace, WS, &[tree]);
    b.pull(&workspace, WS);
    b.save("index.tsx", "one\n2\n3\n4\nfive\n");
    let old = workspace.log(WS);
    let again = a.history.restart_line(KEY, WS, tree).unwrap();
    assert!(!old.contains(&again));
    assert!(parents_of(&a.history, KEY, again).is_empty());
    let ids = a.history.objects_of(KEY, &[again]).unwrap();
    let frames = a.history.frames(KEY, &ids).unwrap();
    for history in [&a.history, &b.history, &workspace.history] {
        let held = history.lock().unwrap();
        // It doesn't follow what was here, so it is never taken for a push.
        let none = HashSet::new();
        assert!(
            !history
                .import_line(&held, KEY, WS, &frames, again, &none)
                .unwrap()
        );
        history
            .line_restarted(&held, KEY, WS, &frames, again)
            .unwrap();
        assert_eq!(history.line(KEY, WS).unwrap(), Some(again));
    }
    // Nothing to take: its files were here. An edit goes on from there.
    assert!(a.incoming(WS, &Choices::new()).is_none());
    assert!(b.incoming(WS, &Choices::new()).is_none());
    let made = b.push(&workspace, WS, &[b.tree()]);
    assert_eq!(parents_of(&b.history, KEY, made[0]), [again]);
    assert_eq!(workspace.log(WS), [made[0], again]);
    assert!(a.pull(&workspace, WS));
    assert_eq!(a.text("index.tsx"), "one\n2\n3\n4\nfive\n");
}

#[test]
fn fetching_moves_only_the_lines_name() {
    let (_dir, workspace, a, b) = shared();
    let (head, files) = (b.head().id, fingerprint(&b.folder));
    let tree = a.save("index.tsx", "one\n2\n3\n4\n5\n");
    let made = a.push(&workspace, WS, &[tree]);
    b.fetch(&workspace, WS);
    assert_eq!(b.history.line(KEY, WS).unwrap(), made.last().copied());
    assert_eq!(b.head().id, head);
    assert_eq!(fingerprint(&b.folder), files);
    assert_eq!(b.history.remote_head(KEY).unwrap(), None);
    // An answer from before the last one never moves the line back.
    let old = workspace.log(WS)[1];
    let ids = workspace.history.objects_of(KEY, &[old]).unwrap();
    let frames = workspace.history.frames(KEY, &ids).unwrap();
    let held = b.history.lock().unwrap();
    let moved = b
        .history
        .import_line(&held, KEY, WS, &frames, old, &HashSet::new());
    assert!(!moved.unwrap());
    assert_eq!(b.history.line(KEY, WS).unwrap(), made.last().copied());
}

#[test]
fn both_sides_edits_merge_from_the_last_version_both_had() {
    let (_dir, workspace, a, b) = shared();
    for round in 0..3 {
        let tree = a.save("index.tsx", &format!("a{round}\n2\n3\n4\n{}\n", b_line(&b)));
        a.push(&workspace, WS, &[tree]);
        b.save("index.tsx", &b.text("index.tsx").replace('5', "five"));
        let mine = b.save("notes.md", &format!("round {round}\n"));
        assert_ne!(mine, tree);
        assert!(b.pull(&workspace, WS));
        assert!(
            b.text("index.tsx")
                .starts_with(&format!("a{round}\n2\n3\n"))
        );
        assert_eq!(b.text("notes.md"), format!("round {round}\n"));
        let line = b.history.line(KEY, WS).unwrap().unwrap();
        assert_eq!(parents_of(&b.history, KEY, b.head().id)[1], line);
        assert!(b.incoming(WS, &Choices::new()).is_none(), "taken in once");
        let merged = LineChange {
            merged: Some(line),
            ..change(b.tree())
        };
        let made = b.steps(WS, &[change(mine), merged]).unwrap();
        workspace.take(WS, &b, &made);
        b.accepted(WS, *made.last().unwrap());
        assert!(a.pull(&workspace, WS));
        assert_eq!(a.tree(), b.tree());
    }
}
fn b_line(b: &Mac) -> String {
    b.text("index.tsx").lines().last().unwrap().to_owned()
}

#[test]
fn a_push_sends_every_change_and_a_return_to_an_earlier_version() {
    let (_dir, workspace, a, b) = shared();
    let first = a.tree();
    let second = a.save("index.tsx", "two\n");
    let back = a.save("index.tsx", "1\n2\n3\n4\n5\n");
    assert_eq!(back, first);
    let third = a.save("index.tsx", "three\n");
    let again = a.save("index.tsx", "1\n2\n3\n4\n5\n");
    let trees = [second, second, back, third, again];
    let made = a.commits(WS, &trees).unwrap();
    // One that changed nothing makes no commit of its own.
    let sent: Vec<_> = made
        .iter()
        .map(|id| a.history.version(KEY, *id).unwrap().tree)
        .collect();
    assert_eq!(sent, [second, first, third, first]);
    assert_eq!(
        a.commits(WS, &trees).unwrap(),
        made,
        "the same when asked again"
    );
    workspace.take(WS, &a, &made);
    a.accepted(WS, made[3]);
    assert!(a.commits(WS, &trees[4..]).unwrap().is_empty());
    assert_eq!(workspace.log(WS).len(), 5);
    // The other Mac's own edit isn't undone by it: nothing changed in all.
    b.save("notes.md", "mine\n");
    assert!(b.pull(&workspace, WS));
    assert_eq!(b.text("index.tsx"), "1\n2\n3\n4\n5\n");
    assert_eq!(b.text("notes.md"), "mine\n");
}

#[test]
fn a_push_is_refused_when_the_line_or_the_folder_moved() {
    let (_dir, workspace, a, b) = shared();
    let tree = a.save("index.tsx", "from a\n");
    a.push(&workspace, WS, &[tree]);
    let mine = b.save("index.tsx", "from b\n");
    b.fetch(&workspace, WS);
    let refs = b.history.named(KEY, "refs/offered/ws/team/main").unwrap();
    assert_eq!(b.commits(WS, &[mine]).unwrap_err().0, LINE_MOVED);
    // Saved after the push was checked: what was checked isn't what is there.
    fs::write(b.folder.join("index.tsx"), "saved since\n").unwrap();
    assert_eq!(b.commits(WS, &[mine]).unwrap_err().0, LINE_SAVED);
    let now = b.history.named(KEY, "refs/offered/ws/team/main").unwrap();
    assert_eq!(now, refs, "a refused push offers nothing");
}

#[test]
fn a_taken_push_whose_answer_was_lost_is_recognised() {
    for made_since in [false, true] {
        let (_dir, workspace, a, b) = shared();
        let tree = a.save("index.tsx", "1\n2\n3\n4\nfive\n");
        let made = a.commits(WS, &[tree]).unwrap();
        // Taken, and the app quit before it heard.
        workspace.take(WS, &a, &made);
        if made_since {
            b.pull(&workspace, WS);
            let theirs = b.save("index.tsx", "one\n2\n3\n4\nfive\n");
            b.push(&workspace, WS, &[theirs]);
        }
        // An edit to the very lines it sent, made since.
        a.save("index.tsx", "1\n2\n3\n4\ncinq\n");
        a.fetch(&workspace, WS);
        let incoming = a.incoming(WS, &Choices::new());
        assert_eq!(incoming.is_some(), made_since);
        if let Some(incoming) = incoming {
            assert!(incoming.merge.clashes.is_empty(), "{:?}", incoming.merge);
            a.take(&incoming);
            assert_eq!(a.text("index.tsx"), "one\n2\n3\n4\ncinq\n");
        } else {
            let next = a.commits(WS, &[a.tree()]).unwrap();
            assert_eq!(parents_of(&a.history, KEY, next[0]), made);
        }
    }
}

#[test]
fn clashes_name_both_sides_and_each_choice_settles_one() {
    let (_dir, workspace, a, b) = shared();
    a.save("both.md", "base\n");
    let tree = a.save("gone.md", "base\n");
    a.push(&workspace, WS, &[tree]);
    b.pull(&workspace, WS);
    a.save("index.tsx", "theirs\n");
    a.save("both.md", "theirs\n");
    let tree = a.save("gone.md", "theirs\n");
    a.push(&workspace, WS, &[tree]);
    b.save("index.tsx", "ours\n");
    fs::remove_file(b.folder.join("gone.md")).unwrap();
    b.save("both.md", "ours\n");
    b.fetch(&workspace, WS);

    let clashes = b.incoming(WS, &Choices::new()).unwrap().merge.clashes;
    let paths: Vec<_> = clashes.iter().map(|c| c.path.as_str()).collect();
    assert_eq!(paths, ["both.md", "gone.md", "index.tsx"]);
    let data = |file: &Option<File>| file.as_ref().map(|f| f.data.clone());
    assert_eq!(data(&clashes[0].base).unwrap(), b"base\n");
    assert_eq!(data(&clashes[0].ours).unwrap(), b"ours\n");
    assert_eq!(data(&clashes[0].theirs).unwrap(), b"theirs\n");
    assert_eq!(clashes[1].ours, None);

    let own = File {
        data: b"ours and theirs\n".to_vec(),
        executable: false,
    };
    let mut choices = Choices::from([
        (clashes[0].id.clone(), Choice::Theirs),
        (clashes[1].id.clone(), Choice::Ours),
    ]);
    let left = b.incoming(WS, &choices).unwrap().merge;
    assert!(left.tree.is_none());
    assert_eq!(left.clashes, clashes[2..]);
    // A choice made for a file that changed since settles nothing.
    choices.insert(clashes[2].id.clone(), Choice::File(Some(own)));
    b.save("index.tsx", "ours, later\n");
    let left = b.incoming(WS, &choices).unwrap().merge.clashes;
    assert_eq!(left.len(), 1);
    assert_ne!(left[0].id, clashes[2].id);
    b.save("index.tsx", "ours\n");
    b.take(&b.incoming(WS, &choices).unwrap());
    assert_eq!(b.text("both.md"), "theirs\n");
    assert!(!b.folder.join("gone.md").exists());
    assert_eq!(b.text("index.tsx"), "ours and theirs\n");
}

#[test]
fn a_choice_that_makes_two_paths_collide_is_asked_about() {
    let one = |path: &str, text: &str| {
        let data = text.as_bytes().to_vec();
        Files::from([(
            path.to_owned(),
            File {
                data,
                executable: false,
            },
        )])
    };
    let merge = |choices: &Choices| {
        merge_files(
            &one("lib", "base"),
            &Files::from_iter(one("lib", "ours").into_iter().chain(one("a", "a"))),
            &one("lib/rows.ts", "theirs"),
            Sides::People,
            choices,
        )
    };
    let clashes = merge(&Choices::new()).unwrap_err();
    assert_eq!(clashes[0].path, "lib");
    let choices = Choices::from([(clashes[0].id.clone(), Choice::Ours)]);
    let left = merge(&choices).unwrap_err();
    let file = left
        .iter()
        .find(|clash| clash.path == "lib/rows.ts")
        .unwrap();
    let mut choices = choices;
    choices.insert(file.id.clone(), Choice::Ours);
    let merged = merge(&choices).unwrap();
    assert_eq!(merged.keys().collect::<Vec<_>>(), ["a", "lib"]);
}

#[test]
fn between_people_a_manifests_version_is_an_edit_like_any_other() {
    let manifest = |version: &str, name: &str| {
        let data = format!("{{\n  \"version\": \"{version}\",\n  \"name\": \"{name}\"\n}}\n");
        let file = File {
            data: data.into_bytes(),
            executable: false,
        };
        Files::from([("manifest.json".to_owned(), file)])
    };
    let base = manifest("1.0.0", "Tool");
    let none = Choices::new();
    let ours = manifest("1.1.0", "Tool");
    let theirs = manifest("1.0.0", "Better tool");
    let merged = merge_files(&base, &ours, &theirs, Sides::People, &none).unwrap();
    let merged: serde_json::Value = serde_json::from_slice(&merged["manifest.json"].data).unwrap();
    assert_eq!(merged["version"], "1.1.0");
    assert_eq!(merged["name"], "Better tool");
    let theirs = manifest("1.2.0", "Tool");
    let clashes = merge_files(&base, &ours, &theirs, Sides::People, &none).unwrap_err();
    assert_eq!(clashes[0].path, "manifest.json");
    let released = merge_files(&base, &ours, &theirs, Sides::Release, &none).unwrap();
    assert_eq!(released, theirs);
}

#[test]
fn commits_whose_files_this_person_may_not_read_come_without_them() {
    let (dir, workspace, a, _b) = shared();
    let hidden = a.save("index.tsx", "before they could read it\n");
    a.push(&workspace, WS, &[hidden]);
    let tree = a.save("index.tsx", "now\n");
    a.push(&workspace, WS, &[tree]);
    let log = workspace.log(WS);
    let mac = Mac::new(dir.path(), "late");
    let old: HashSet<ObjectId> = log[1..].iter().copied().collect();
    let mut ids = workspace.history.objects_of(KEY, &log[..1]).unwrap();
    ids.extend(&log[1..]);
    let frames = workspace.history.frames(KEY, &ids).unwrap();
    let import = |frames: &[u8], without: &HashSet<ObjectId>| {
        let held = mac.history.lock().unwrap();
        mac.history
            .import_line(&held, KEY, WS, frames, log[0], without)
    };
    // Files missing without the workspace saying so is damage.
    assert!(import(&frames, &HashSet::new()).is_err());
    // So is an old commit that didn't come at all, or the newest's files.
    let cut = workspace
        .history
        .frames(KEY, &ids[..ids.len() - 1])
        .unwrap();
    assert!(import(&cut, &old).is_err());
    assert!(import(&frames, &log.iter().copied().collect()).is_err());
    assert_eq!(mac.history.line(KEY, WS).unwrap(), None);
    assert!(import(&frames, &old).unwrap());
    mac.take(&mac.incoming(WS, &Choices::new()).unwrap());
    assert_eq!(mac.text("index.tsx"), "now\n");
    let repo = mac.history.open(KEY).unwrap().unwrap();
    assert!(repo.find_object(hidden).is_err());
    // It works from there like any other Mac.
    let mine = mac.save("index.tsx", "now, and later\n");
    let made = mac.push(&workspace, WS, &[mine]);
    assert_eq!(parents_of(&mac.history, KEY, made[0]), [log[0]]);
    a.pull(&workspace, WS);
    assert_eq!(a.text("index.tsx"), "now, and later\n");
}

/// A workspace kept current with one person's own Library: the same folder
/// is on their own line and on the team's.
#[test]
fn a_folder_on_two_lines_passes_each_ones_changes_to_the_other() {
    // Ada has two Macs on their own line; one of them keeps the team current.
    let (dir, workspace, desk, laptop) = two_macs();
    let team = Mac::new(dir.path(), "teammate");
    // Their own line has a version the team never sees.
    let private = desk.save("index.tsx", "mine alone\n");
    desk.push(&workspace, OWN, &[private]);
    let tree = desk.save("index.tsx", "1\n2\n3\n4\n5\n");
    desk.push(&workspace, OWN, &[tree]);
    laptop.pull(&workspace, OWN);
    let first = desk.push(&workspace, WS, &[tree]);
    assert!(parents_of(&desk.history, KEY, first[0]).is_empty());
    team.pull(&workspace, WS);

    // An edit on the laptop reaches the desk by Ada's line, goes out to the
    // team, and the team's answer comes back the other way.
    let tree = laptop.save("index.tsx", "one\n2\n3\n4\n5\n");
    laptop.push(&workspace, OWN, &[tree]);
    assert!(desk.pull(&workspace, OWN));
    desk.push(&workspace, WS, &[desk.tree()]);
    team.pull(&workspace, WS);
    let tree = team.save("index.tsx", "one\n2\n3\n4\nfive\n");
    team.push(&workspace, WS, &[tree]);
    assert!(desk.pull(&workspace, WS));
    desk.push(&workspace, OWN, &[desk.tree()]);
    laptop.pull(&workspace, OWN);
    assert_eq!(laptop.text("index.tsx"), "one\n2\n3\n4\nfive\n");

    // The laptop joins the team too: what it had by Ada's line is not a
    // clash with what the team's line says of it.
    laptop.fetch(&workspace, WS);
    let joined = laptop.incoming(WS, &Choices::new()).unwrap();
    assert!(joined.merge.clashes.is_empty(), "{:?}", joined.merge);
    laptop.take(&joined);
    // From here a change that comes by one line, then by the other with more
    // on top, merges from the version both had.
    let tree = desk.save("index.tsx", "one\ntwo\n3\n4\nfive\n");
    desk.push(&workspace, OWN, &[tree]);
    desk.push(&workspace, WS, &[tree]);
    laptop.pull(&workspace, OWN);
    laptop.save("index.tsx", "one\ntwo, mine\n3\n4\nfive\n");
    assert!(laptop.pull(&workspace, WS));
    assert_eq!(laptop.text("index.tsx"), "one\ntwo, mine\n3\n4\nfive\n");
    // Neither line ever holds the other's commits.
    let (own, team) = (workspace.log(OWN), workspace.log(WS));
    assert!(own.iter().all(|id| !team.contains(id)));
    let has_private = |ids: &[ObjectId]| {
        ids.iter()
            .any(|id| workspace.history.version(KEY, *id).unwrap().tree == private)
    };
    assert!(has_private(&own) && !has_private(&team));
}

#[test]
fn a_folder_that_shares_nothing_with_a_line_clashes_where_they_differ() {
    let (_dir, workspace, a, b) = two_macs();
    a.save("same.md", "same\n");
    let tree = a.save("index.tsx", "theirs\n");
    a.push(&workspace, WS, &[tree]);
    b.save("same.md", "same\n");
    b.save("index.tsx", "mine\n");
    b.fetch(&workspace, WS);
    let merge = b.incoming(WS, &Choices::new()).unwrap().merge;
    let paths: Vec<_> = merge.clashes.iter().map(|c| c.path.as_str()).collect();
    assert_eq!(paths, ["index.tsx"]);
}

#[test]
fn a_line_damaged_or_misnamed_moves_nothing() {
    let (_dir, workspace, a, b) = shared();
    let before = b.history.line(KEY, WS).unwrap();
    let tree = a.save("index.tsx", "next\n");
    let made = a.push(&workspace, WS, &[tree]);
    let ids = workspace.history.objects_of(KEY, &made).unwrap();
    let good = workspace.history.frames(KEY, &ids).unwrap();
    let mut flipped = good.clone();
    let last = flipped.len() - 3;
    flipped[last] ^= 0x10;
    let held = b.history.lock().unwrap();
    for bad in [&flipped[..], &good[..good.len() - 1], &[]] {
        let none = HashSet::new();
        assert!(
            b.history
                .import_line(&held, KEY, WS, bad, made[0], &none)
                .is_err()
        );
        assert_eq!(b.history.line(KEY, WS).unwrap(), before);
    }
    for ws in ["", "../../heads", "a/b", "a.lock", "x".repeat(81).as_str()] {
        assert!(b.history.line(KEY, ws).is_err(), "{ws}");
    }
    // Stored, but cut off before the name moved: fetching again finishes it.
    b.history
        .import_commits(&held, KEY, &good, made[0], &HashSet::new())
        .unwrap();
    assert_eq!(b.history.line(KEY, WS).unwrap(), before);
    let none = HashSet::new();
    assert!(
        b.history
            .import_line(&held, KEY, WS, &[], made[0], &none)
            .unwrap()
    );
}
