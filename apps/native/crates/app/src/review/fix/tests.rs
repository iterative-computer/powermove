//! What an agent does about a note, from the start to the undo after it is
//! kept, with an agent whose every step is written here.
use super::{run::{Given, Heard, Running}, *};
use crate::{
    agent_changes::own_edit,
    collab::{fake::{Fake, ME, id}, fake_reviews::{ALDER, Scene}},
    versions::tests::{opened as open_file, titles},
};
use gpui::TestAppContext;
use pm_cloud_client::Cloud;
use pm_kernel::HistoryCall;
use serde_json::{Value, json};

/// What the agent does in its draft; its last words.
type Does = fn(&KernelHandle, &str) -> Result<String, String>;
struct Acts {
    /// `None` works on until it is stopped.
    ends: Option<Result<String, String>>,
    stopped: Arc<AtomicBool>,
}
impl Running for Acts {
    fn hear(&self) -> Heard {
        self.ends.clone().map_or(Heard::Nothing, Heard::Ended)
    }
    fn stop(&self) {
        self.stopped.store(true, Ordering::Relaxed);
    }
}
/// A run that ended with `text`.
pub(super) fn says(text: &str) -> Box<dyn Running> {
    Box::new(Acts { ends: Some(Ok(text.into())), stopped: Arc::default() })
}
fn read(kernel: &KernelHandle, session: &str) -> Value {
    let root = kernel.published(session).unwrap().snapshot.root().unwrap().to_value();
    serde_json::from_str(&pm_model::json::to_canonical_string(&root)).unwrap()
}
fn edit(kernel: &KernelHandle, session: &str, change: impl Fn(&mut Value)) {
    let mut project = read(kernel, session);
    change(&mut project);
    let at = kernel.published(session).unwrap();
    let call = Call::Restore {
        project: pm_model::json::parse(&project.to_string()).unwrap(),
        label: "Edit".into(),
        fonts: None,
        expected_revision: at.revision(),
        expected_document: at.snapshot.doc_id,
    };
    kernel.call_blocking(session, Request::new(Caller::native(), call)).unwrap();
}
/// The one title's layer, wherever this form of the project has it.
fn title(project: &mut Value) -> &mut Value {
    let has = project["comps"]["main"]["layers"].is_array();
    if has { &mut project["comps"]["main"]["layers"][0] } else { &mut project["layers"][0] }
}
fn larger(kernel: &KernelHandle, draft: &str) -> Result<String, String> {
    edit(kernel, draft, |project| title(project)["d"]["size"] = json!(84));
    Ok("The line is **bigger** now.\nLOOK 1.5".into())
}

pub(super) struct Rig {
    pub cx: TestAppContext,
    pub at: Place,
    given: Arc<Mutex<Vec<Given>>>,
    stopped: Arc<AtomicBool>,
    said: Arc<Mutex<Vec<String>>>,
    _actor: pm_kernel::KernelActor,
    pub dir: tempfile::TempDir,
}
impl Rig {
    pub fn new() -> Self {
        let (cx, dir) = (TestAppContext::single(), tempfile::tempdir().unwrap());
        let (actor, versions) = open_file(dir.path(), &titles("Anna"));
        let (kernel, profile) = (actor.handle(), dir.path().join("profile"));
        let commit = versions.history().head().unwrap().unwrap().to_string();
        let scene = Scene { document: "p".into(), size: [320, 180], rate: [30, 1], frames: 150, commit: Some(commit), ..Default::default() };
        let fake = Fake::studio();
        fake.reviews("footage", &scene);
        cx.update(|cx| {
            collab::signed_in_to(Cloud::new(Arc::new(fake)), cx);
            links::signed_in(Some(ME.into()), &profile, cx);
            init(kernel.clone(), &profile, cx);
            opened("p", "p", cx);
            links::look("p", cx);
        });
        let at = Place { kernel, project: "p".into(), versions: Some(versions), preview: Preview::default() };
        let mut rig = Self { cx, at, given: Arc::default(), stopped: Arc::default(), said: Arc::default(), _actor: actor, dir };
        rig.until(|cx| !links::notes(&alder(), cx).is_empty());
        rig
    }
    fn until(&mut self, there: impl Fn(&App) -> bool) {
        self.within(Duration::from_secs(20), there);
    }
    fn within(&mut self, long: Duration, there: impl Fn(&App) -> bool) {
        let began = Instant::now();
        while !self.cx.update(|cx| there(cx)) {
            assert!(began.elapsed() < long, "it never came");
            self.cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(2));
        }
    }
    /// The notes nobody saw to yet.
    pub fn notes(&mut self) -> Vec<Uuid> {
        let notes = self.cx.update(|cx| links::notes(&alder(), cx));
        notes.into_iter().filter(|note| note.state == NoteState::Open && note.frame.is_some()).map(|note| note.id).collect()
    }
    fn start(&mut self, notes: &[Uuid], does: Option<Does>) {
        let (kernel, given, stopped) = (self.at.kernel.clone(), self.given.clone(), self.stopped.clone());
        let starts: Starts = Arc::new(move |to: &Given| {
            let ends = does.map(|does| does(&kernel, &to.draft));
            lock(&given).push(Given { id: to.id.clone(), draft: to.draft.clone(), prompt: to.prompt.clone(), picture: to.picture.clone(), time: to.time });
            Ok(Box::new(Acts { ends, stopped: stopped.clone() }) as Box<dyn Running>)
        });
        let at = self.at.clone();
        self.cx.update(|cx| begin(&at, &alder(), notes.to_vec(), &Ok(starts), cx));
    }
    fn state(&mut self, note: &Uuid) -> Option<Fix> {
        self.cx.update(|cx| state(note, cx))
    }
    fn ended(&mut self, note: &Uuid) -> Fix {
        self.ended_within(note, Duration::from_secs(20))
    }
    pub fn ended_within(&mut self, note: &Uuid, long: Duration) -> Fix {
        self.within(long, |cx| state(note, cx) != Some(Fix::Works));
        self.state(note).unwrap()
    }
    pub fn keep(&mut self, note: &Uuid) {
        let (at, said) = (self.at.clone(), self.said.clone());
        self.cx.update(|cx| {
            let was = at.preview.end(&at.kernel);
            let made = made(note, cx).expect("something to keep");
            keep_in(at, was, "p".into(), note, made, cx, move |says, _| lock(&said).push(says));
        });
        self.until(|cx| cx.global::<Fixes>().notes.get(note).is_none_or(|one| !one.keeps));
    }
    pub fn size(&self) -> f64 {
        title(&mut read(&self.at.kernel, "p"))["d"]["size"].as_f64().unwrap()
    }
    fn history(&self, call: HistoryCall) {
        self.at.kernel.call_blocking("p", Request::new(Caller::native(), Call::History(call))).unwrap();
    }
    /// No draft is left behind.
    pub fn drafts(&self) -> usize {
        self.at.kernel.sync().wait();
        self.at.kernel.state().drafts.len()
    }
}
pub(super) fn alder() -> Uuid {
    Uuid::new(id(ALDER)).unwrap()
}

#[test]
fn a_fix_stands_apart_until_it_is_kept_in_one_step() {
    let mut rig = Rig::new();
    let note = rig.notes()[0].clone();
    let before = rig.at.kernel.published("p").unwrap().revision();
    rig.cx.update(|cx| {
        let note = links::notes(&alder(), cx).into_iter().find(|one| one.id == note).unwrap();
        let mut frame = std::io::Cursor::new(vec![]);
        image::RgbImage::new(64, 36).write_to(&mut frame, image::ImageFormat::Jpeg).unwrap();
        links::keep_still(&alder(), &note, frame.into_inner(), cx);
    });
    rig.start(&[note.clone()], Some(larger));
    let Fix::Ready { says, changes, at, after } = rig.ended(&note) else { panic!("not ready") };
    assert_eq!((says.as_str(), changes, after), ("The line is bigger now.", vec![], false));
    assert!(at.is_some_and(|at| (1. ..3.).contains(&at)), "{at:?}");
    assert_eq!((rig.size(), rig.drafts()), (60., 0));
    assert_eq!(rig.at.kernel.published("p").unwrap().revision(), before);

    let given = std::mem::take(&mut *lock(&rig.given));
    let [given] = &given[..] else { panic!("one run") };
    assert!(given.prompt.contains("Can this line be bigger?") && given.prompt.contains("The edit is still as it was"), "{}", given.prompt);
    let seen = image::load_from_memory(given.picture.as_ref().expect("the frame they wrote on")).unwrap().to_rgb8();
    assert!(seen.pixels().any(|pixel| pixel.0 == [255, 0, 200]), "with their drawing");

    // The editor works on; then looks at it, and at the edit without it.
    edit(&rig.at.kernel, "p", |project| title(project)["name"] = json!("Mine"));
    let made = rig.cx.update(|cx| made(&note, cx)).unwrap();
    let at = rig.at.clone();
    rig.cx.update(|cx| look(at, &note, made, cx));
    let kernel = rig.at.kernel.clone();
    rig.until(|_| kernel.published("p").unwrap().entry.is_some());
    assert_eq!(rig.size(), 84.);
    assert!(matches!(rig.state(&note), Some(Fix::Ready { after: true, .. })));
    // What is sent meanwhile, and the version kept of it, are the editor's own.
    let sent = own_edit(kernel.published("p").unwrap());
    let mut root = serde_json::from_str(&pm_model::json::to_canonical_string(&sent.snapshot.root().unwrap().to_value())).unwrap();
    assert_eq!((title(&mut root)["d"]["size"].clone(), title(&mut root)["name"].clone()), (json!(60), json!("Mine")));
    let files = rig.at.versions.as_ref().unwrap().files_of(&sent).unwrap();
    rig.at.preview.end(&kernel).expect("it was shown").join().unwrap();
    assert!(matches!(rig.state(&note), Some(Fix::Ready { after: false, .. })));
    let now = kernel.published("p").unwrap();
    assert_eq!((rig.size(), now.history.undo_label.as_deref()), (60., Some("Edit")));
    assert_eq!(files, rig.at.versions.as_ref().unwrap().files_of(&now).unwrap());
    assert!(Arc::ptr_eq(&own_edit(now.clone()), &now));

    rig.keep(&note);
    assert_eq!((rig.size(), rig.state(&note)), (84., None));
    assert_eq!(title(&mut read(&kernel, "p"))["name"], "Mine");
    assert_eq!(kernel.published("p").unwrap().history.undo_label.as_deref(), Some(LABEL));
    let done = |rig: &mut Rig| rig.cx.update(|cx| links::notes(&alder(), cx)).into_iter().find(|one| one.id == note).unwrap();
    assert_eq!(done(&mut rig).state, NoteState::Done);
    let stands = |rig: &mut Rig| rig.cx.update(|cx| still_there(&note, cx));
    assert!(stands(&mut rig));
    rig.history(HistoryCall::Undo);
    assert_eq!((rig.size(), title(&mut read(&kernel, "p"))["name"].clone()), (60., json!("Mine")));
    assert!(!stands(&mut rig));
    rig.history(HistoryCall::Redo);
    assert!(stands(&mut rig));

    // What was kept is known after a quit, and is told its version once.
    let profile = rig.dir.path().join("profile");
    rig.cx.update(|cx| {
        init(kernel.clone(), &profile, cx);
        assert!(still_there(&note, cx), "its project isn't open yet");
        opened("p", "p", cx);
    });
    edit(&kernel, "p", |project| title(project)["d"]["size"] = json!(90));
    assert!(!stands(&mut rig));
    rig.history(HistoryCall::Undo);
    let published = kernel.published("p").unwrap();
    let version = Sha1(rig.at.versions.as_ref().unwrap().history().head().unwrap().unwrap());
    rig.cx.update(|cx| {
        let notes = untold(&published, cx);
        assert_eq!(notes, [(alder(), note.clone())]);
        tell_version(notes, version, cx);
        assert!(untold(&published, cx).is_empty());
    });
    let told = note.clone();
    rig.until(move |cx| links::notes(&alder(), cx).iter().any(|one| one.id == told && one.seen_to.as_ref().is_some_and(|seen| seen.commit == Some(version))));
    assert!(lock(&rig.said).is_empty());
}

#[test]
fn what_the_editor_calls_done_is_done_without_the_fix() {
    let mut rig = Rig::new();
    let note = rig.notes()[0].clone();
    rig.start(&[note.clone()], Some(larger));
    rig.ended(&note);
    rig.keep(&note);
    let stands = |rig: &mut Rig| rig.cx.update(|cx| still_there(&note, cx));
    rig.history(HistoryCall::Undo);
    assert!(!stands(&mut rig));
    rig.cx.update(|cx| by_hand(&note, cx));
    assert!(stands(&mut rig));
    // Not after a quit either is it the fix that counts.
    let (kernel, profile) = (rig.at.kernel.clone(), rig.dir.path().join("profile"));
    rig.cx.update(|cx| {
        init(kernel, &profile, cx);
        opened("p", "p", cx);
    });
    assert!(stands(&mut rig));
}

#[test]
fn the_editors_own_value_stays() {
    let mut rig = Rig::new();
    let note = rig.notes()[0].clone();
    rig.start(&[note.clone()], Some(|kernel, draft| {
        edit(kernel, draft, |project| {
            title(project)["d"]["size"] = json!(84);
            title(project)["d"]["color"] = json!("#ff0000");
        });
        Ok("Bigger and red.".into())
    }));
    rig.ended(&note);
    edit(&rig.at.kernel, "p", |project| title(project)["d"]["size"] = json!(70));
    rig.keep(&note);
    assert_eq!((rig.size(), title(&mut read(&rig.at.kernel, "p"))["d"]["color"].clone()), (70., json!("#ff0000")));

    // Nothing of the next one is left to keep.
    let note = rig.notes()[0].clone();
    rig.start(&[note.clone()], Some(larger));
    rig.ended(&note);
    edit(&rig.at.kernel, "p", |project| title(project)["d"]["size"] = json!(72));
    let steps = rig.at.kernel.published("p").unwrap().revision();
    rig.keep(&note);
    assert_eq!(rig.state(&note), Some(Fix::Failed { says: OVERTAKEN.into() }));
    assert_eq!((rig.size(), rig.at.kernel.published("p").unwrap().revision()), (72., steps));
}

#[test]
fn each_note_has_its_turn_and_a_stopped_one_leaves_nothing() {
    let mut rig = Rig::new();
    let notes = rig.notes();
    let [first, second, ..] = &notes[..] else { panic!("two notes") };
    rig.start(&[first.clone()], None);
    rig.start(&[second.clone()], Some(larger));
    let given = rig.given.clone();
    rig.until(|_| lock(&given).len() == 1);
    // Half done, seen by nobody.
    let draft = lock(&given)[0].draft.clone();
    edit(&rig.at.kernel, &draft, |project| title(project)["d"]["size"] = json!(10));
    assert_eq!((rig.state(first), rig.state(second)), (Some(Fix::Works), Some(Fix::Works)));
    rig.cx.update(|cx| stop(first, cx));
    assert_eq!(rig.state(first), None);
    assert!(matches!(rig.ended(second), Fix::Ready { .. }));
    assert!(rig.stopped.load(Ordering::Relaxed));
    assert_eq!((rig.state(first), rig.size(), rig.drafts()), (None, 60., 0));
}

#[test]
fn it_may_change_nothing_or_fail() {
    let mut rig = Rig::new();
    let note = rig.notes()[0].clone();
    rig.start(&[note.clone()], Some(|_, _| Ok("It is 84 already.\nLOOK 2".into())));
    assert_eq!(rig.ended(&note), Fix::Nothing { says: "It is 84 already.".into(), at: Some(2.) });
    // Half done when it broke off.
    rig.start(&[note.clone()], Some(|kernel, draft| larger(kernel, draft).and(Err("The connection was lost.".into()))));
    assert_eq!(rig.ended(&note), Fix::Failed { says: "The connection was lost.".into() });
    rig.start(&[note.clone()], None);
    let given = rig.given.clone();
    rig.until(|_| lock(&given).len() == 3);
    rig.at.kernel.close("p").wait();
    assert_eq!(rig.ended(&note), Fix::Failed { says: CLOSED.into() });
    assert_eq!(rig.drafts(), 0);
}

#[test]
fn what_a_picture_doesnt_show_is_said() {
    let dir = tempfile::tempdir().unwrap();
    let (actor, _versions) = open_file(dir.path(), &titles("Anna"));
    let kernel = actor.handle();
    let said = |change: fn(&mut Value)| {
        let draft = apart::Draft::open(&kernel, "p").unwrap();
        edit(&kernel, &draft.id, change);
        let made = draft.made().unwrap().expect("a change");
        made.unseen(&made.changes().unwrap(), "main", [0., 5.])
    };
    assert_eq!(said(|project| title(project)["d"]["size"] = json!(84)), [""; 0]);
    assert!(said(|project| title(project)["name"] = json!("Call me")).iter().any(|line| line.contains("name")), "a name");
    assert!(said(|project| title(project)["on"] = json!(false)).iter().any(|line| line.contains("hidden")), "hidden");
    let expression = said(|project| title(project)["p"]["opacity"]["expr"] = json!("50"));
    assert_eq!(expression.len(), 1, "{expression:?}");
    let elsewhere = said(|project| project["comps"]["end"]["bg"] = json!("#112233"));
    assert_eq!(elsewhere.len(), 1, "{elsewhere:?}");
    let late = said(|project| {
        let mut two = title(project).clone();
        (two["id"], two["name"], two["from"]) = (json!("late"), json!("Late"), json!(60));
        let layers = if project["comps"]["main"]["layers"].is_array() { &mut project["comps"]["main"]["layers"] } else { &mut project["layers"] };
        layers.as_array_mut().unwrap().push(two);
    });
    assert!(late.iter().any(|line| line.contains("Late") && line.contains("at 1:00")), "{late:?}");
}

/// Whatever else the picture shows of the same layer.
#[test]
fn what_a_picture_shows_only_part_of_is_said() {
    let dir = tempfile::tempdir().unwrap();
    let mut project = titles("Anna");
    let clip = title(&mut project);
    (clip["type"], clip["name"], clip["d"]) = (json!("video"), json!("Clip"), json!({"asset": "a", "trim": 0}));
    project["assets"] = json!({"a": {"id": "a", "kind": "video", "name": "Clip.mp4", "duration": 5}});
    let (actor, _versions) = open_file(dir.path(), &project);
    let kernel = actor.handle();
    let said = |change: fn(&mut Value)| {
        let draft = apart::Draft::open(&kernel, "p").unwrap();
        edit(&kernel, &draft.id, |project| change(title(project)));
        let made = draft.made().unwrap().expect("a change");
        made.unseen(&made.changes().unwrap(), "main", [0., 5.])
    };
    let line = |change: fn(&mut Value)| said(change).join("\n");
    // Seen, all of it.
    assert_eq!(line(|clip| clip["p"]["rotation"] = json!({"v": 20, "kf": []})), "");
    // Seen and heard.
    assert_eq!(line(|clip| {
        clip["p"]["rotation"] = json!({"v": 20, "kf": []});
        clip["d"]["audioMuted"] = json!(true);
    }), "Clip: muted and rotation changed");
    // Only heard.
    assert_eq!(line(|clip| clip["d"]["audioMuted"] = json!(true)), "Clip muted");
    // Neither.
    assert_eq!(line(|clip| clip["shy"] = json!(true)), "Clip: shy on");
    assert!(line(|clip| clip["lock"] = json!(true)).starts_with("Clip"));
    assert!(line(|clip| clip["color"] = json!("#ff0000")).starts_with("Clip"));
}
