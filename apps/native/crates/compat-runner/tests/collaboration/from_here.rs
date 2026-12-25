//! What leaves a Mac is what its person put in the project there. A project
//! file, a pull or a sequence can name any file of theirs.
use super::*;
use pm_model::shared_tree::{SEQUENCE_MIME, Sequence};

pub(super) fn stored(who: &MacAt, project: &Uuid, bytes: &str) -> bool {
    let hash = [Sha256::new(hash(bytes.as_bytes())).unwrap()];
    let found = who.cloud().downloads(project, &hash);
    matches!(found.as_deref(), Ok([Download::Stored { .. }]))
}
pub(super) fn linked(id: &str, path: &Path, size: usize) -> Value {
    json!({ "id": id, "name": format!("{id}.mov"), "kind": "video", "sourcePath": path, "size": size })
}
/// Frames in a folder of this Mac's, and the file that says so.
fn frames(folder: &Path, says: &str) -> Vec<u8> {
    fs::create_dir_all(folder).unwrap();
    fs::write(folder.join("shot_1.png"), says).unwrap();
    let (prefix, suffix) = ("shot_".into(), ".png".into());
    let sequence = Sequence { prefix, suffix, padding: 1, first: 1, last: 1, rate: [24, 1], frames: vec![] };
    sequence.to_local(folder.to_str().unwrap())
}
fn in_place(id: &str) -> Value {
    let sequence = json!({ "fps": 24, "frames": 1, "first": 1, "last": 1 });
    json!({ "id": id, "name": id, "kind": "video", "imageSequence": sequence })
}

/// Sam opens a project file someone sent, which names files of Sam's.
#[test]
fn files_a_project_from_elsewhere_names_are_asked_about_once() {
    let world = World::start();
    let sam = MacAt::new(&world, &world.person("Sam", Some("aero")));
    let at = |name: &str| sam.0.path().join(name);
    fs::write(at("letter.mov"), "a letter of Sam's").unwrap();
    let says = frames(&at("Pictures"), "a picture of Sam's");
    fs::write(at("pictures.json"), &says).unwrap();
    // One the app keeps for another project of Sam's.
    let other = "from another project";
    let retained = sam.profile().join("media/retained");
    fs::create_dir_all(&retained).unwrap();
    fs::write(retained.join(hash(other.as_bytes())), other).unwrap();

    for (name, reply) in [("without", Reply::Withhold), ("with", Reply::Yes)] {
        let mut made = project(name, &[layer("a", None)]);
        made["assets"]["letter"] = linked("letter", &at("letter.mov"), 17);
        made["assets"]["pictures"] = in_place("pictures");
        made["assets"]["pictures"]["sourcePath"] = json!(at("pictures.json"));
        made["assets"]["other"] =
            json!({ "id": "other", "name": "other", "kind": "video", "originalVersion": "v1" });
        made["nativeMediaVersions"] = json!({
            "version": 1, "baselines": {}, "owners": {},
            "originals": { "v1": { "sha256": hash(other.as_bytes()), "length": other.len(), "mime": "video/quicktime" } },
        });
        let desk = sam.open(&sam.file(&format!("{name}.pmv"), &made));
        let mut asked = vec![];
        let workspace = Some(&sam.1.workspace);
        // An agent can neither answer nor get past it.
        let Pushed::Ask(first) = desk.try_push(&Answers::default(), workspace) else { panic!("sent") };
        let mut answers = Answers::default();
        answers.replies.insert(first.id, Reply::Yes);
        let push = Push { answers: &answers, workspace };
        let agents = desk.here.shared(By::Agent, |shared| shared.push(push)).unwrap();
        assert!(matches!(agents, Pushed::Ask(_)), "{agents:?}");
        assert!(desk.history().sidecar().unwrap().cloud_project.is_none());

        let sent = desk.push_as(workspace, |question| match question {
            Question::FromHere(files) => {
                asked.extend(files.clone());
                Some(reply.clone())
            }
            _ => None,
        });
        assert!(sent.versions > 0, "{sent:?}");
        let real = |path: PathBuf| path.canonicalize().unwrap();
        let mut shown: Vec<_> = asked.iter().map(|file| (&*file.name, file.path.clone())).collect();
        shown.sort();
        assert_eq!(shown, [
            ("letter.mov", Some(real(at("letter.mov")))),
            ("other", None),
            ("pictures", Some(real(at("Pictures/shot_1.png")))),
        ]);
        let went = |bytes: &str| stored(&sam, &desk.link(), bytes);
        let yes = reply == Reply::Yes;
        for file in ["a letter of Sam's", "a picture of Sam's", other] {
            assert_eq!(went(file), yes, "{name}: {file}");
        }
        // Nor is anything of them sent, or asked about again, later.
        desk.edit(|project| {
            for asset in ["letter", "pictures", "other"] {
                project["assets"][asset]["folder"] = json!("Moved");
            }
        });
        desk.push();
        for file in ["a letter of Sam's", "a picture of Sam's", other] {
            assert_eq!(went(file), yes, "{name}: {file}, later");
        }
    }
}

/// Sam's clip is a file that says it is frames, in a folder on Ada's Mac.
#[test]
fn an_original_that_came_is_never_read_as_a_sequence() {
    let p = pair("reel", &[layer("a", None)], |_| {});
    let pictures = p.ada.0.path().join("Pictures");
    let says = frames(&pictures, "a picture of Ada's");
    let clip = p.sam.0.path().join("clip.mov");
    fs::write(&clip, &says).unwrap();
    p.one.brings(&[&clip], &[]);
    p.one.edit(|project| project["assets"]["clip"] = linked("clip", &clip, says.len()));
    p.one.push();
    // As if it had never been shared.
    let not_here = p.two.pull().files;
    assert!(matches!(&not_here[..], [file] if file.why == Fetched::NotShared), "{not_here:?}");

    // One that came before that was looked at is in the project.
    let cache = p.ada.profile().join("media-cache/objects");
    let kept = cache.join(format!("{}.mov", hash(&says)));
    fs::create_dir_all(&cache).unwrap();
    fs::write(&kept, &says).unwrap();
    let retained = p.ada.profile().join("media/retained");
    fs::create_dir_all(&retained).unwrap();
    fs::write(retained.join(hash(&says)), &says).unwrap();
    p.two.edit(|project| {
        project["assets"]["clip"]["sourcePath"] = json!(kept);
        project["assets"]["clip"]["imageSequence"] = in_place("clip")["imageSequence"].clone();
        project["assets"]["again"] = in_place("again");
        project["assets"]["again"]["originalVersion"] = json!("v1");
        project["nativeMediaVersions"] = json!({
            "version": 1, "baselines": {}, "owners": {},
            "originals": { "v1": { "sha256": hash(&says), "length": says.len(), "mime": SEQUENCE_MIME } },
        });
    });
    let mut asked = 0;
    p.two.push_as(None, |question| match question {
        Question::FromHere(files) => {
            let real = pictures.join("shot_1.png").canonicalize().unwrap();
            assert!(files.iter().all(|file| file.path.as_ref() == Some(&real)), "{files:?}");
            asked += 1;
            Some(Reply::Withhold)
        }
        _ => None,
    });
    assert_eq!(asked, 1);
    assert!(!stored(&p.ada, &p.two.link(), "a picture of Ada's"));
}

/// Sam's originals stay on Sam's drive. That Ada has the same bytes in a
/// project of Ada's own is nobody else's business.
#[test]
fn a_file_kept_on_a_drive_is_matched_to_the_projects_own_only() {
    let p = pair("rushes", &[layer("a", None)], |_| {});
    assert!(p.sam.cloud().set_proxies_only(&p.sam.1.workspace, true).unwrap().proxies_only);
    let (shared, own) = ("film three", "film four");
    let retained = p.ada.profile().join("media/retained");
    fs::create_dir_all(&retained).unwrap();
    for bytes in [shared, own] {
        fs::write(retained.join(hash(bytes.as_bytes())), bytes).unwrap();
    }
    // Ada put one of the two in this project, too.
    p.two.brings(&[], &[own.as_bytes()]);
    for (id, bytes) in [("three", shared), ("four", own)] {
        let path = p.sam.0.path().join(format!("{id}.mov"));
        fs::write(&path, bytes).unwrap();
        p.one.brings(&[&path], &[]);
        p.one.edit(|project| project["assets"][id] = linked(id, &path, bytes.len()));
    }
    p.one.push();
    p.two.pull();
    let rest = p.two.here.shared(By::Person, |shared| shared.fetch_rest(&BTreeSet::new())).unwrap();
    assert!(matches!(&rest[..], [file] if file.name == "three.mov" && matches!(file.why, Fetched::Drive(_))), "{rest:?}");
    let path = |id: &str| p.two.project()["assets"][id]["sourcePath"].as_str().map(str::to_owned);
    assert!(path("three").is_none_or(|path| !Path::new(&path).is_file()));
    assert_eq!(fs::read_to_string(path("four").unwrap()).unwrap(), own);
    assert!(p.two.history().not_ours().unwrap().contains(&hash(shared.as_bytes())));
    // Ada's next change to it sends nothing of Ada's.
    p.two.edit(|project| project["assets"]["three"]["name"] = json!("Three"));
    p.two.push();
    assert!(!stored(&p.ada, &p.two.link(), shared));
}
