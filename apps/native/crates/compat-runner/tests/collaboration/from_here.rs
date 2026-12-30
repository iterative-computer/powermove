//! What leaves a Mac is what its person put in the project there. A project
//! file, a pull or a sequence can name any file of theirs.
use super::*;
use pm_cloud_client::shared::Mac as _;
use pm_model::shared_tree::{SEQUENCE_MIME, Sequence};

pub(super) fn stored(who: &MacAt, project: &Uuid, bytes: impl AsRef<[u8]>) -> bool {
    let hash = [Sha256::new(hash(bytes.as_ref())).unwrap()];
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

/// Sam worked on it in an app that kept no record of who put what in.
#[test]
fn a_project_from_before_goes_along_without_a_question() {
    let world = World::start();
    let sam = MacAt::new(&world, &world.person("Sam", Some("aero")));
    let clip = sam.0.path().join("clip.mov");
    fs::write(&clip, "a clip of Sam's").unwrap();
    let file = |name: &str| {
        let mut made = project(name, &[layer("a", None)]);
        made["assets"]["clip"] = linked("clip", &clip, 15);
        sam.file(&format!("{name}.pmv"), &made)
    };
    let (mine, sent) = (file("mine"), file("sent"));
    let old = KernelActor::spawn(KernelConfig::default());
    let attach = ShellCall::AttachLibrary {
        profile: sam.profile(),
        format: DiskFormat::V1_2,
        electron_profile: None,
    };
    old.handle().shell(attach).wait().unwrap().unwrap();
    let open = ShellCall::Open {
        id: pm_kernel::new_id("p"),
        source: SessionSource::File(mine.clone()),
        electron_profile: None,
    };
    old.handle().shell(open).wait().unwrap().unwrap();
    drop(old);

    // The other came after it, and says the same of the clip.
    for (file, asked) in [(mine, 0), (sent, 1)] {
        let (desk, mut asks) = (sam.open(&file), 0);
        desk.push_as(Some(&sam.1.workspace), |question| match question {
            Question::FromHere(files) => {
                asks += files.len();
                Some(Reply::Withhold)
            }
            _ => None,
        });
        assert_eq!(asks, asked, "{file:?}");
        assert_eq!(stored(&sam, &desk.link(), "a clip of Sam's"), asked == 0, "{file:?}");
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

impl Desk {
    /// The text of the project is drawn with the installed font `family`.
    fn draws(&self, family: &str, file: &[u8]) {
        let fonts = self.profile.join("font-cache");
        fs::create_dir_all(&fonts).unwrap();
        fs::write(fonts.join(hash(file)), file).unwrap();
        let mut drawn = self._app.fonts.0.lock().unwrap().take().unwrap_or_default().to_value();
        drawn["fonts"][family]["Regular"] = json!({
            "sha256": hash(file), "faceIndex": 0,
            "descriptors": { "postscriptName": family, "asked": [{ "family": family, "weight": 400.0, "italic": false }] },
        });
        let (lock, unread) = FontsLock::from_value(&drawn);
        assert_eq!(unread, []);
        *self._app.fonts.0.lock().unwrap() = Some(lock);
    }
    /// Those the newest version sends along.
    fn font_files(&self) -> BTreeSet<String> {
        let history = self.history();
        let lock = history.file(history.head().unwrap().unwrap(), "fonts.lock").unwrap().unwrap();
        let lock = FontsLock::from_value(&serde_json::from_slice(&lock).unwrap()).0;
        lock.hashes().into_iter().map(str::to_owned).collect()
    }
}
fn set_in(id: &str, family: &str) -> Value {
    let mut text = layer(id, None);
    text["type"] = json!("text");
    text["d"] = json!({ "text": "Title", "font": family });
    text
}

/// The file of a font like no other: `name` is past all it says it has.
fn font(name: &str) -> Vec<u8> {
    [include_bytes!("../../../recorder/tests/fixtures/recorder-test.ttf"), name.as_bytes()].concat()
}

/// Ada's Mac keeps the fonts of Sam's text once they are known to be fonts.
#[test]
fn only_a_font_is_kept_with_the_fonts() {
    let p = pair("signs", &[layer("a", None)], |_| {});
    let (good, not) = (font("Quay Serif"), b"not the file of a font");
    p.one.draws("Quay Serif", &good);
    p.one.draws("Harbour Grotesk", not);
    p.one.edit(|project| {
        let layers = layers(project).as_array_mut().unwrap();
        layers.extend([set_in("b", "Quay Serif"), set_in("c", "Harbour Grotesk")]);
    });
    p.one.push();
    let not_here = p.two.pull().files;
    assert!(matches!(&not_here[..], [file] if file.why == Fetched::Unreadable), "{not_here:?}");
    let history = p.two.history();
    let kept = |bytes: &[u8]| {
        let everywhere = p.ada.profile().join("font-cache").join(hash(bytes));
        assert_eq!(everywhere.exists(), history.dir().join("fonts").join(hash(bytes)).exists());
        everywhere.exists()
    };
    assert_eq!((kept(&good), kept(not)), (true, false));
    let left = fs::read_dir(p.ada.profile().join("media-cache/incoming")).unwrap();
    assert_eq!(left.count(), 0);
}

/// Sam sets a text in a font only Ada has.
#[test]
fn a_font_goes_along_when_the_person_who_has_it_chose_it() {
    let p = pair("titles", &[layer("a", None)], |_| {});
    let (named, chosen) = (font("Harbour Grotesk"), font("Quay Serif"));
    p.one.edit(|project| layers(project).as_array_mut().unwrap().push(set_in("b", "Harbour Grotesk")));
    p.one.push();
    p.two.pull();
    p.two.draws("Harbour Grotesk", &named);
    // Ada's own goes with what Ada set in it.
    p.two.draws("Quay Serif", &chosen);
    p.two.edit(|project| layers(project).as_array_mut().unwrap().push(set_in("c", "Quay Serif")));
    let mut asked = vec![];
    p.two.push_as(None, |question| match question {
        Question::FromHere(files) => {
            asked.extend(files.iter().map(|file| (file.name.clone(), file.font)));
            Some(Reply::Withhold)
        }
        _ => None,
    });
    assert_eq!(asked, [("Harbour Grotesk".to_owned(), true)]);
    let went = |bytes: &[u8]| stored(&p.ada, &p.two.link(), bytes);
    assert_eq!((went(&named), went(&chosen)), (false, true));
    assert_eq!(p.two.font_files(), [hash(&chosen)].into());
    // Later versions leave it out too, without another word.
    p.two.edit(|project| project["name"] = json!("Titles"));
    p.two.push();
    assert_eq!(p.two.font_files(), [hash(&chosen)].into());
    assert!(!went(&named));
    // Ada may choose to share it after all.
    p.two.history().bring(|brought| brought.left.clear()).unwrap();
    p.two.edit(|project| project["name"] = json!("Titles 2"));
    p.two.push_as(None, |question| matches!(question, Question::FromHere(_)).then_some(Reply::Yes));
    assert!(went(&named));
    p.one.pull();
    let theirs = p.sam.profile().join("font-cache").join(hash(&named));
    assert_eq!(fs::read(theirs).unwrap(), named);
}

/// Two people began with the same file, so both projects have one id.
#[test]
fn a_shared_project_never_takes_the_place_of_ones_own_file() {
    let world = World::start();
    let sam = MacAt::new(&world, &world.person("Sam", Some("aero")));
    let ada = MacAt::new(&world, &world.person("Ada", Some("aero")));
    let kit = MacAt::new(&world, &world.person("Kit", Some("aero")));
    let studio = team(&world, &sam, &[&ada, &kit]);
    let start = |mac: &MacAt| mac.open(&mac.file("film.pmv", &project("film", &[layer("a", None)])));
    let (one, own) = (start(&sam), start(&ada));
    one.push_as(Some(&studio), yes_to_all);
    own.edit(|project| layers(project)[0]["name"] = json!("Ada's own"));
    own.here.mac.save().unwrap();
    let (file, before, was) = (own.file(), own.project(), fs::read(own.file()).unwrap());

    let shared = ada.receive(&studio, "film");
    assert_ne!((shared.file(), &shared.here.mac.project), (file.clone(), &own.here.mac.project));
    same(&one, &shared);
    assert_eq!(own.project(), before);
    assert_eq!(fs::read(&file).unwrap(), was);
    assert!(own.history().sidecar().unwrap().cloud_project.is_none());
    // It is the shared one from now on, which goes by one id for everyone.
    let id = |desk: &Desk| {
        let history = desk.history();
        let project = history.file(history.head().unwrap().unwrap(), "project.json").unwrap().unwrap();
        pm_model::shared_tree::id(&project).unwrap()
    };
    shared.edit(|project| layers(project)[0]["name"] = json!("Together"));
    shared.push();
    assert_eq!(id(&shared), "film");
    one.pull();
    same(&one, &shared);
    assert_eq!((id(&one), shared.state().ahead), ("film".to_owned(), 0));

    // A file that is the shared version as it was is that project.
    let copy = kit.0.path().join("copy.pmv");
    fs::copy(one.file(), &copy).unwrap();
    let copy = kit.open(&copy);
    let all = kit.cloud().workspace_projects(&studio, false).unwrap();
    let project = all.into_iter().find(|project| project.name == "film").unwrap();
    let found = receive(&kit.cloud(), &kit.profile(), &project, &kit.0.path().join("Projects")).unwrap();
    assert_eq!(found, (copy.file(), "film".to_owned()));
    let pull = Pull { answers: &Answers::default() };
    copy.here.shared(By::Person, |shared| shared.receive(&project, pull)).unwrap();
    same(&one, &copy);
}

/// Sam shares a project before the extension it draws with is on Sam's Mac.
/// Both hear of it, once, and it goes along as soon as Sam has it.
#[test]
fn an_extension_the_sharers_mac_doesnt_have_is_said_to_both() {
    let world = World::start();
    let (sam, ada) = (MacAt::new(&world, &world.person("Sam", Some("aero"))), MacAt::new(&world, &world.person("Ada", None)));
    let one = sam.open(&sam.file("film.pmv", &project("film", &[layer("a", Some("glow.look"))])));
    let workspace = Some(&sam.1.workspace);
    let Pushed::Ask(asked) = one.try_push(&Answers::default(), workspace) else { panic!("sent") };
    assert!(matches!(&asked.question, Question::Lacks(lacks) if *lacks == ["glow"]), "{asked:?}");
    one.push_as(workspace, |question| matches!(question, Question::Lacks(_)).then_some(Reply::Yes));
    one.edit(|project| project["name"] = json!("film two"));
    one.push();

    one.share_with(&sam, &ada);
    let shared = ada.cloud().shared_projects().unwrap().remove(0).project;
    let file = receive(&ada.cloud(), &ada.profile(), &shared, &ada.0.path().join("Projects")).unwrap().0;
    let two = ada.open(&file);
    let pull = Pull { answers: &Answers::default() };
    let Pulled::Done(arrived) = two.here.shared(By::Person, |x| x.receive(&shared, pull)).unwrap() else { panic!("not here") };
    let names = |arrived: &Arrived| arrived.missing.iter().map(|id| id.to_string()).collect::<Vec<_>>();
    assert_eq!(names(&arrived), ["glow"]);
    one.edit(|project| project["name"] = json!("film three"));
    one.push();
    assert!(names(&two.pull()).is_empty());

    sam.extension("glow", &[("index.js", "// glow")]);
    assert_eq!(one.state().going.iter().map(|goes| goes.id.as_str()).collect::<Vec<_>>(), ["glow"]);
    one.push_as(None, |question| matches!(question, Question::Joins { .. } | Question::GuestsRead(_)).then_some(Reply::Yes));
    assert!(names(&two.pull()).is_empty());
    assert_eq!(two.extension("glow", "index.js"), "// glow");
}
