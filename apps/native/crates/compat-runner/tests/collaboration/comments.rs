//! Files attached to a comment: a picture, a recording, anything. They reach
//! everyone the comment does.
use super::{from_here::{linked, stored}, *};
use pm_cloud_client::shared::kept_files;

impl MacAt {
    /// A file the app keeps with comment `id`, as when someone attaches one.
    fn attaches(&self, id: &str, name: &str, says: &str) -> Value {
        let folder = self.profile().join("comment-files/session").join(id);
        fs::create_dir_all(&folder).unwrap();
        let path = folder.join(name);
        fs::write(&path, says).unwrap();
        let mime = if name.ends_with(".mp4") { "video/mp4" } else { "image/png" };
        json!({ "name": name, "type": mime, "path": path })
    }
}
impl Desk {
    /// Writes comment `id` with `files`, as an agent or a file might.
    fn says_with(&self, id: &str, files: &[Value]) {
        let message = json!({ "id": format!("{id}-1"), "author": "user", "name": "", "text": "Like in the attached clip", "at": 1 });
        let thread = json!({
            "id": id, "comp": "main", "t": 1, "status": "open", "box": [10, 10, 0, 0], "createdAt": 1, "updatedAt": 1,
            "messages": [message], "files": files,
        });
        self.edit(|project| match project["comments"].as_array_mut() {
            Some(all) => all.push(thread),
            None => project["comments"] = json!([thread]),
        });
    }
    /// The same, as the person at this Mac.
    fn comments(&self, id: &str, files: &[Value]) {
        let paths: Vec<_> = files.iter().map(|file| Path::new(file["path"].as_str().unwrap())).collect();
        self.brings(&paths, &[]);
        self.says_with(id, files);
    }
    fn attached(&self, id: &str) -> Vec<Value> {
        let project = self.project();
        let all = project["comments"].as_array().unwrap();
        all.iter().find(|thread| thread["id"] == id).unwrap()["files"].as_array().unwrap().clone()
    }
    fn wrote(&self, id: &str) -> Vec<String> {
        let project = self.project();
        let all = project["comments"].as_array().unwrap();
        let messages = all.iter().find(|thread| thread["id"] == id).unwrap()["messages"].as_array().unwrap().clone();
        messages.iter().map(|message| message["name"].as_str().unwrap_or_default().to_owned()).collect()
    }
    fn replies(&self, id: &str, message: &str) {
        self.edit(|project| {
            let thread = project["comments"].as_array_mut().unwrap().iter_mut().find(|thread| thread["id"] == id).unwrap();
            let reply = json!({ "id": message, "author": "user", "text": "Yes", "at": 2 });
            thread["messages"].as_array_mut().unwrap().push(reply);
        });
    }
    /// What the files of comment `id` say here, by name.
    fn reads(&self, id: &str) -> Vec<(String, Option<String>)> {
        let read = |file: &Value| {
            let says = file["path"].as_str().and_then(|path| fs::read_to_string(path).ok());
            (file["name"].as_str().unwrap().to_owned(), says)
        };
        self.attached(id).iter().map(read).collect()
    }
    fn renames(&self, layer: &str, to: &str) {
        self.edit(|project| interrupted::layers_of(project, layer, to));
    }
}
fn both(picture: &str, recording: &str) -> Vec<(String, Option<String>)> {
    vec![("frame.png".into(), Some(picture.into())), ("Recording.mp4".into(), Some(recording.into()))]
}

#[test]
fn files_of_a_comment_reach_everyone() {
    let p = pair("film", &[layer("a", None), layer("b", None)], |_| {});
    let (picture, mut recording) = (p.sam.attaches("one", "frame.png", "a frame"), p.sam.attaches("one", "Recording.mp4", "a take"));
    recording["note"] = json!("0–4 s: 12–16 s");
    p.one.comments("one", &[picture.clone(), recording]);
    p.one.push();
    // Meanwhile the other wrote one too.
    p.two.comments("two", &[p.ada.attaches("two", "frame.png", "Ada's frame")]);
    assert_eq!(p.two.pull().files, []);
    assert_eq!(p.two.reads("one"), both("a frame", "a take"));
    let there = p.two.attached("one");
    assert_eq!((&there[0]["type"], &there[1]["note"]), (&json!("image/png"), &json!("0–4 s: 12–16 s")));
    assert!(there[0]["path"].as_str().unwrap().ends_with(".png") && there[1]["path"].as_str().unwrap().ends_with(".mp4"));
    p.two.push();
    assert_eq!(p.one.pull().files, []);
    assert_eq!(p.one.reads("two"), [("frame.png".to_owned(), Some("Ada's frame".to_owned()))]);
    // Their own are where they were.
    assert_eq!(p.one.attached("one")[0]["path"], picture["path"]);
    same(&p.one, &p.two);

    // The file it was made from goes, and the comment still has it.
    fs::remove_file(picture["path"].as_str().unwrap()).unwrap();
    p.one.renames("a", "Later");
    p.one.push();
    p.two.pull();
    same(&p.one, &p.two);
    assert_eq!(p.two.reads("one"), both("a frame", "a take"));

    // The comment goes, not what older versions have of it.
    p.one.edit(|project| project["comments"].as_array_mut().unwrap().retain(|thread| thread["id"] != "one"));
    p.one.push();
    p.two.pull();
    assert_eq!(p.two.project()["comments"].as_array().unwrap().len(), 1);
    let kept = kept_files(&p.ada.profile());
    for says in ["a frame", "a take"] {
        assert!(stored(&p.ada, &p.two.link(), says) && kept.contains(&hash(says.as_bytes())), "{says}");
    }
    same(&p.one, &p.two);
}

#[test]
fn files_of_a_comment_on_a_branch_come_once_online() {
    let mut p = pair("film", &[layer("a", None), layer("b", None)], |_| {});
    p.two.branch_off("Short");
    p.two.comments("one", &[p.ada.attaches("one", "frame.png", "a frame"), p.ada.attaches("one", "Recording.mp4", "a take")]);
    let mine = p.two.attached("one");
    p.two.switch("Main");
    p.two.renames("a", "Main's");
    p.two.push();
    p.two.switch("Short");
    let path = |files: &[Value]| files.iter().map(|file| file["path"].clone()).collect::<Vec<_>>();
    assert_eq!(path(&p.two.attached("one")), path(&mine));
    p.two.push();

    // Sam goes there signed out: the comment is there, its files aren't.
    p.one.pull();
    p.one.state();
    let account = std::mem::replace(&mut p.one.here.account, Account { id: String::new(), name: String::new() });
    p.one.switch("Short");
    let none = vec![("frame.png".to_owned(), None), ("Recording.mp4".to_owned(), None)];
    assert_eq!(p.one.reads("one"), none);
    // Sam goes on working meanwhile.
    p.one.renames("b", "Sam's");
    p.one.switch("Main");
    p.one.switch("Short");
    assert_eq!(p.one.reads("one"), none);
    p.one.here.account = account;
    assert_eq!(p.one.shared(|shared| shared.fetch_rest(&BTreeSet::new())).unwrap(), []);
    assert_eq!(p.one.reads("one"), both("a frame", "a take"));
    p.one.push();
    p.two.pull();
    same(&p.one, &p.two);
    // On Main once that has it too.
    let Pulled::Done(_) = p.two.merge("Short", "Main", &Answers::default()) else { panic!("asked") };
    p.two.push();
    p.one.switch("Main");
    p.one.pull();
    assert_eq!(p.one.reads("one"), both("a frame", "a take"));
    same(&p.one, &p.two);
}

#[test]
fn everyone_sees_who_wrote_a_comment() {
    let p = pair("film", &[layer("a", None)], |_| {});
    let (sam, ada) = (&p.sam.1.account.name, &p.ada.1.account.name);
    p.one.comments("one", &[]);
    p.one.push();
    p.two.pull();
    assert_eq!(p.two.wrote("one"), [&**sam]);
    // Both answer at once.
    p.two.replies("one", "two-1");
    p.two.push();
    p.one.replies("one", "one-2");
    p.one.pull();
    p.one.push();
    p.two.pull();
    let mut all = p.two.wrote("one");
    all.sort();
    let mut said = vec![sam.clone(), sam.clone(), ada.clone()];
    said.sort();
    assert_eq!(all, said);
    same(&p.one, &p.two);
}

/// One that came without a name is nobody's here to sign.
#[test]
fn a_comment_that_came_unsigned_stays_so() {
    let p = pair("film", &[layer("a", None)], |_| {});
    p.one.history().update_sidecar(|sidecar| sidecar.me = None).unwrap();
    p.one.comments("one", &[]);
    pm_cloud_client::shared::Mac::save(&p.one.here.mac).unwrap();
    p.one.push();
    p.two.pull();
    assert_eq!(p.two.wrote("one"), [""]);
    p.two.replies("one", "two-1");
    p.two.push();
    p.one.pull();
    assert_eq!(p.one.wrote("one"), ["", &*p.ada.1.account.name]);
}

/// The same picture with a later comment is there at once, too.
#[test]
fn a_file_that_is_here_already_is_found_for_another_comment() {
    let p = pair("film", &[layer("a", None)], |_| {});
    for id in ["one", "two"] {
        p.one.comments(id, &[p.sam.attaches(id, "frame.png", "a frame")]);
        p.one.push();
        p.two.pull();
        assert_eq!(p.two.reads(id), [("frame.png".to_owned(), Some("a frame".to_owned()))]);
    }
    // One of Ada's own, written before Sam's came.
    p.two.comments("mine", &[p.ada.attaches("mine", "still.png", "a still")]);
    p.one.comments("three", &[p.sam.attaches("three", "frame.png", "a still")]);
    p.one.push();
    p.two.pull();
    assert_eq!(p.two.reads("three"), [("frame.png".to_owned(), Some("a still".to_owned()))]);
}

/// Footage that so far plays from a small copy, which the person meanwhile
/// put with a comment of their own: it is here, so it plays whole.
#[test]
fn footage_that_is_here_with_a_comment_plays_whole() {
    let p = pair("film", &[layer("a", None)], |_| {});
    let (linked, kept) = ("film one, all of it", "film two, kept by the app");
    let path = p.sam.0.path().join("linked.mov");
    fs::write(&path, linked).unwrap();
    let retained = |mac: &MacAt| mac.profile().join("media/retained").join(hash(kept.as_bytes()));
    fs::create_dir_all(retained(&p.sam).parent().unwrap()).unwrap();
    fs::write(retained(&p.sam), kept).unwrap();
    p.one.brings(&[&path], &[kept.as_bytes()]);
    p.one.edit(|project| {
        project["assets"]["linked"] =
            json!({ "id": "linked", "name": "linked.mov", "kind": "video", "sourcePath": path, "size": linked.len() });
        project["assets"]["kept"] =
            json!({ "id": "kept", "name": "kept.mov", "kind": "video", "originalVersion": "v1" });
        project["nativeMediaVersions"] = json!({
            "version": 1, "baselines": {}, "owners": {},
            "originals": { "v1": { "sha256": hash(kept.as_bytes()), "length": kept.len(), "mime": "video/quicktime" } },
        });
    });
    p.one.push();
    p.two.pull();
    let there = || {
        let path = p.two.project()["assets"]["linked"]["sourcePath"].as_str().unwrap().to_owned();
        (fs::read_to_string(path).ok(), fs::read_to_string(retained(&p.ada)).ok())
    };
    assert_eq!(there(), (None, None));
    p.two.comments("mine", &[p.ada.attaches("mine", "one.mov", linked), p.ada.attaches("mine", "two.mov", kept)]);
    p.two.push();
    let rest = || p.two.shared(|shared| shared.fetch_rest(&BTreeSet::new())).unwrap();
    assert_eq!(rest(), []);
    assert_eq!(there(), (Some(linked.into()), Some(kept.into())));
    assert_eq!(rest(), []);
}

/// One an agent, or a project file from elsewhere, put with a comment.
#[test]
fn a_file_nobody_here_attached_is_asked_about_once() {
    let p = pair("film", &[layer("a", None)], |_| {});
    for (id, says, reply) in [("no", "a letter of Sam's", Reply::Withhold), ("yes", "a page of Sam's", Reply::Yes)] {
        let path = p.sam.0.path().join(format!("{id}.png"));
        fs::write(&path, says).unwrap();
        p.one.says_with(id, &[json!({ "name": format!("{id}.png"), "type": "image/png", "path": path })]);
        let mut asked = 0;
        p.one.push_as(None, |question| {
            let Question::FromHere(files) = question else { return None };
            assert_eq!(files.iter().map(|file| &*file.name).collect::<Vec<_>>(), [format!("{id}.png")]);
            asked += 1;
            Some(reply.clone())
        });
        p.one.renames("a", id);
        p.one.push();
        let goes = reply == Reply::Yes;
        assert_eq!((asked, stored(&p.sam, &p.one.link(), says)), (1, goes), "{id}");
        // One left out isn't an error there: the comment says it isn't here.
        assert_eq!(p.two.pull().files, []);
        assert_eq!(p.two.reads(id), [(format!("{id}.png"), goes.then(|| says.to_owned()))]);
        same(&p.one, &p.two);
    }
}

#[test]
fn files_of_a_comment_go_whole_where_only_small_copies_do() {
    let p = pair("film", &[layer("a", None)], |_| {});
    p.sam.cloud().set_proxies_only(&p.sam.1.workspace, true).unwrap();
    p.one.comments("one", &[p.sam.attaches("one", "frame.png", "a frame"), p.sam.attaches("one", "Recording.mp4", "a take")]);
    p.one.push();
    assert_eq!(p.two.pull().files, []);
    assert_eq!(p.two.reads("one"), both("a frame", "a take"));
}

/// There, footage somebody attaches to a comment stays where that footage
/// does, whether the project still has it or once did, and holds up nothing.
/// Whoever has that footage has the comment's, too.
#[test]
fn footage_attached_to_a_comment_stays_where_only_small_copies_go() {
    let p = pair("film", &[layer("a", None)], |_| {});
    p.sam.cloud().set_proxies_only(&p.sam.1.workspace, true).unwrap();
    let clip = p.sam.0.path().join("clip.mov");
    fs::write(&clip, "film one, all of it").unwrap();
    p.one.brings(&[&clip], &[]);
    p.one.edit(|project| project["assets"]["clip"] = linked("clip", &clip, 19));
    p.one.push();
    p.two.pull();
    let says = |id: &str| p.two.comments(id, &[p.ada.attaches(id, "frame.png", id), p.ada.attaches(id, "clip.mp4", "film one, all of it")]);
    let there = |id: &str| [("frame.png", id), ("clip.mp4", "film one, all of it")].map(|(name, says)| (name.to_owned(), Some(says.to_owned())));
    says("now");
    p.two.push();
    p.one.pull();
    assert_eq!(p.one.reads("now"), there("now"));
    p.one.edit(|project| {
        project["assets"].as_object_mut().unwrap().remove("clip");
        project["comments"] = json!([]);
    });
    p.one.push();
    p.two.pull();
    says("since");
    p.two.push();
    p.one.pull();
    assert_eq!(p.one.reads("since"), there("since"));
    assert!(!stored(&p.sam, &p.one.link(), "film one, all of it"));
    same(&p.one, &p.two);
    // Once the workspace takes everything, it comes too.
    p.sam.cloud().set_proxies_only(&p.sam.1.workspace, false).unwrap();
    p.one.push();
    assert!(stored(&p.sam, &p.one.link(), "film one, all of it"));
}

/// Those written before the project was shared, or offline, go with it.
#[test]
fn files_of_a_comment_from_before_sharing_go_with_the_project() {
    let world = World::start();
    let sam = MacAt::new(&world, &world.person("Sam", Some("aero")));
    let ada = MacAt::new(&world, &world.person("Ada", None));
    let one = sam.open(&sam.file("film.pmv", &project("film", &[layer("a", None)])));
    one.comments("one", &[sam.attaches("one", "frame.png", "a frame"), sam.attaches("one", "Recording.mp4", "a take")]);
    one.push_as(Some(&sam.1.workspace), |_| None);
    one.share_with(&sam, &ada);
    let two = ada.join("film");
    assert_eq!(two.reads("one"), both("a frame", "a take"));
    assert_eq!(two.wrote("one"), [&*sam.1.account.name]);
    same(&one, &two);
}
