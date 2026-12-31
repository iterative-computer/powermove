//! What the cloud says of a project's links and their notes, read again when
//! it changes and kept on this Mac, so that it is there offline.
//!
//! It is looked at when a project opens, when the app comes to the front and
//! when the live line names a link; views follow [`Links`]. A watcher's words
//! are a stranger's: they are in no answer of our own agent tools, and their
//! file only this person's account on the Mac can read.
use crate::{collab, takes_panel::document_id};
use gpui::{App, Global};
use pm_cloud_client::{
    Cloud, Error,
    wire::{
        Sha1, Uuid,
        reviews::{NoteState, Review, ReviewNote, ReviewVideo, VideoState},
    },
};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

/// In the profile: `<account>/<document>/links.json`, and beside it the notes'
/// pictures.
const FOLDER: &str = "reviews";
const FILE: &str = "links.json";
/// Going from window to window doesn't ask the cloud each time.
const SOON: Duration = Duration::from_secs(10);

/// What is known of one project's links.
#[derive(Clone, Default, Serialize, Deserialize)]
struct Known {
    /// Newest first.
    reviews: Vec<Review>,
    notes: BTreeMap<Uuid, Vec<ReviewNote>>,
    /// The notices of a watcher's round that this Mac has told.
    #[serde(default)]
    told: BTreeSet<Uuid>,
}
#[derive(Default)]
struct Project {
    known: Known,
    /// `Some` while the cloud is asked: whether what it answers is old by
    /// then, so that it is asked once more.
    asking: Option<bool>,
    asked: Option<Instant>,
}
/// What this person said of a note, until the cloud has it.
struct Said {
    state: NoteState,
    commit: Option<Sha1>,
}
#[derive(Default)]
pub struct Links {
    profile: PathBuf,
    /// `None` signed out: then nothing is known.
    account: Option<String>,
    /// By the projects' own ids.
    projects: BTreeMap<String, Project>,
    said: BTreeMap<Uuid, Said>,
    /// Pictures that were asked for since the last look.
    pictures: BTreeSet<Uuid>,
}
impl Global for Links {}

impl Links {
    fn folder(&self, document: &str) -> Option<PathBuf> {
        let account = self.account.as_ref()?;
        Some(self.profile.join(FOLDER).join(named(account)).join(named(document)))
    }
    fn of(&self, review: &Uuid) -> Option<(&String, &Project)> {
        self.projects.iter().find(|(_, project)| project.known.reviews.iter().any(|one| one.id == *review))
    }
    /// The project of `review`. An answer on its way to it is old from here on.
    fn changes(&mut self, review: &Uuid) -> Option<&mut Known> {
        let document = self.of(review)?.0.clone();
        let project = self.projects.get_mut(&document)?;
        project.asking = project.asking.map(|_| true);
        Some(&mut project.known)
    }
    /// With what was kept of it, so that it shows at once, also where the
    /// cloud is out of reach.
    fn project(&mut self, document: &str) -> &mut Project {
        let folder = self.folder(document);
        self.projects.entry(document.to_owned()).or_insert_with(|| {
            let kept = folder.and_then(|folder| serde_json::from_slice(&fs::read(folder.join(FILE)).ok()?).ok());
            Project { known: kept.unwrap_or_default(), ..Default::default() }
        })
    }
    fn keep(&self, document: &str) {
        let (Some(folder), Some(project)) = (self.folder(document), self.projects.get(document)) else { return };
        if let Err(e) = keep(&folder, &project.known) {
            eprintln!("{FILE}: {e}");
        }
    }
}
/// A folder's name for an id that may be anything.
fn named(id: &str) -> String {
    Sha256::digest(id).iter().take(16).map(|byte| format!("{byte:02x}")).collect()
}
fn keep(folder: &Path, known: &Known) -> std::io::Result<()> {
    if known.reviews.is_empty() {
        return match fs::remove_dir_all(folder) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        };
    }
    fs::create_dir_all(folder)?;
    pm_agents::runtime::atomic_write(&folder.join(FILE), &serde_json::to_vec(known)?)?;
    // A note that is gone takes its picture with it.
    let there: BTreeSet<_> = known.notes.values().flatten().map(|note| picture(&note.id)).collect();
    for file in fs::read_dir(folder)?.flatten() {
        let name = file.file_name().to_string_lossy().into_owned();
        if name.ends_with(".jpg") && !there.contains(&name) {
            fs::remove_file(file.path())?;
        }
    }
    Ok(())
}
fn picture(note: &Uuid) -> String {
    format!("{note}.jpg")
}

/// Once, at launch; again whenever someone else signs in.
pub fn signed_in(account: Option<String>, profile: &Path, cx: &mut App) {
    if cx.try_global::<Links>().is_none_or(|links| links.account != account) {
        cx.set_global(Links { profile: profile.to_owned(), account, ..Default::default() });
        look_at_open(cx);
    }
}
/// The links of the project whose own id is `document`, newest first.
pub fn of(document: &str, cx: &App) -> Vec<Review> {
    let links = cx.try_global::<Links>();
    links.and_then(|links| links.projects.get(document)).map(|project| project.known.reviews.clone()).unwrap_or_default()
}
pub fn review(id: &Uuid, cx: &App) -> Option<Review> {
    let (_, project) = cx.try_global::<Links>()?.of(id)?;
    project.known.reviews.iter().find(|one| one.id == *id).cloned()
}
/// The videos the watcher can have seen, newest first.
pub fn seen(review: &Review) -> Vec<&ReviewVideo> {
    let mut seen: Vec<_> = review.videos.iter().filter(|video| matches!(video.state, VideoState::Ready | VideoState::Removed)).collect();
    seen.sort_by_key(|video| std::cmp::Reverse(video.number));
    seen
}
/// The notes the watcher was shown as done, with a video that came after them.
pub fn told(review: &Review) -> BTreeSet<&Uuid> {
    review.videos.iter().filter(|video| video.state != VideoState::Withdrawn).flat_map(|video| &video.done).collect()
}
/// Every note of a link, by when it was written.
pub fn notes(review: &Uuid, cx: &App) -> Vec<ReviewNote> {
    let Some(links) = cx.try_global::<Links>() else { return vec![] };
    let known = links.of(review).and_then(|(_, project)| project.known.notes.get(review));
    let mut notes = known.cloned().unwrap_or_default();
    for note in &mut notes {
        if let Some(said) = links.said.get(&note.id) {
            note.state = said.state;
        }
    }
    notes
}
/// What a call answered, newer than what was read.
pub fn put(review: Review, cx: &mut App) {
    if !cx.has_global::<Links>() {
        return;
    }
    let document = review.document_id.clone();
    let links = cx.global_mut::<Links>();
    let project = links.project(&document);
    project.asking = project.asking.map(|_| true);
    match project.known.reviews.iter_mut().find(|one| one.id == review.id) {
        Some(one) => *one = review,
        None => project.known.reviews.insert(0, review),
    }
    links.keep(&document);
}

/// Whether the watcher's round that `notice` is about wasn't told here yet. From
/// now on it was.
pub fn is_news(document: &str, notice: &Uuid, cx: &mut App) -> bool {
    let known = |links: &Links| links.projects.get(document).map(|project| project.known.told.contains(notice));
    // Not through `global_mut`, unless it is: views follow that.
    if cx.try_global::<Links>().and_then(known) != Some(false) {
        return false;
    }
    let links = cx.global_mut::<Links>();
    links.project(document).known.told.insert(notice.clone());
    links.keep(document);
    true
}

/// The projects open in a window.
fn open(cx: &App) -> BTreeSet<String> {
    let editors = crate::entry::editors(cx).into_iter();
    editors.filter_map(|editor| document_id(editor.read(cx).published.as_deref()?)).collect()
}
/// The live line was away, or somebody else is signed in.
pub fn look_at_open(cx: &mut App) {
    for document in open(cx) {
        look(&document, cx);
    }
}
/// The app came to the front, or a project opened.
pub fn look_if_old(document: &str, cx: &mut App) {
    let asked = cx.try_global::<Links>().and_then(|links| links.projects.get(document)?.asked);
    if asked.is_none_or(|at| at.elapsed() > SOON) {
        look(document, cx);
    }
}
/// The live line named these links. One nobody here knows is new in some
/// project, maybe in an open one.
pub fn heard(reviews: &BTreeSet<String>, cx: &mut App) {
    let Some(links) = cx.try_global::<Links>() else { return };
    let known = |id: &String| links.of(&Uuid::new(id.as_str())?).map(|(document, _)| document.clone());
    let of: Vec<_> = reviews.iter().map(known).collect();
    if of.iter().any(Option::is_none) {
        look_at_open(cx);
    }
    for document in of.into_iter().flatten().collect::<BTreeSet<_>>() {
        look(&document, cx);
    }
}
fn read(cloud: &Cloud, document: &str) -> Result<Known, Error> {
    let reviews = cloud.reviews(document)?;
    let mut notes = BTreeMap::new();
    for review in reviews.iter().filter(|review| review.notes.all > 0) {
        match cloud.review_notes(&review.id) {
            Ok(all) => drop(notes.insert(review.id.clone(), all)),
            // Ended since it was listed.
            Err(Error::Refused(_)) => {}
            Err(error) => return Err(error),
        }
    }
    Ok(Known { reviews, notes, told: BTreeSet::new() })
}
/// Asks the cloud again.
pub fn look(document: &str, cx: &mut App) {
    let Some(account) = cx.try_global::<Links>().and_then(|links| links.account.clone()) else { return };
    let links = cx.global_mut::<Links>();
    links.pictures.clear();
    let project = links.project(document);
    if let Some(old) = &mut project.asking {
        *old = true;
        return;
    }
    (project.asking, project.asked) = (Some(false), Some(Instant::now()));
    let (asks, document) = (document.to_owned(), document.to_owned());
    collab::run(cx, move |cloud| read(cloud, &asks), move |answer, cx| {
        let links = cx.global_mut::<Links>();
        // Someone else signed in meanwhile.
        if links.account.as_ref() != Some(&account) {
            return;
        }
        let Some(project) = links.projects.get_mut(&document) else { return };
        if project.asking.take() == Some(true) {
            return look(&document, cx);
        }
        if let Ok(known) = answer {
            let told = std::mem::take(&mut project.known.told);
            project.known = Known { told, ..known };
            links.keep(&document);
        }
    });
}

/// The editor's word on a note, made in version `commit` of the edit. It
/// stands at once; `failed` hears why it couldn't stay so.
pub fn see_to(review: &Uuid, note: &Uuid, state: NoteState, commit: Option<Sha1>, cx: &mut App, failed: impl FnOnce(String, &mut App) + 'static) {
    if !cx.has_global::<Links>() {
        return;
    }
    // One is on its way: this goes after it, so the last word is the last.
    if cx.global_mut::<Links>().said.insert(note.clone(), Said { state, commit }).is_none() {
        tell(review.clone(), note.clone(), cx, failed);
    }
}
fn tell(review: Uuid, note: Uuid, cx: &mut App, failed: impl FnOnce(String, &mut App) + 'static) {
    let links = cx.global::<Links>();
    let (account, Some(said)) = (links.account.clone(), links.said.get(&note)) else { return };
    let (state, commit) = (said.state, said.commit);
    let (of, about) = (review.clone(), note.clone());
    collab::run(cx, move |cloud| cloud.see_to_note(&of, &about, state, commit.as_ref()), move |answer, cx| {
        let links = cx.global_mut::<Links>();
        if links.account != account {
            return;
        }
        match answer {
            Ok(seen) => {
                if let Some(known) = links.changes(&review) {
                    let one = known.notes.get_mut(&review).and_then(|all| all.iter_mut().find(|one| one.id == note));
                    if let Some(one) = one {
                        *one = seen;
                    }
                }
                if links.said.get(&note).is_some_and(|said| (said.state, said.commit) != (state, commit)) {
                    return tell(review, note, cx, failed);
                }
                links.said.remove(&note);
                if let Some(document) = links.of(&review).map(|(document, _)| document.clone()) {
                    links.keep(&document);
                }
            }
            Err(error) => {
                links.said.remove(&note);
                failed(collab::why(&error), cx);
            }
        }
    });
}

/// The frame a note was written on, as a JPEG on this Mac. `None` until it
/// is here: then [`Links`] changes. One that nobody made yet comes from the
/// video ([`keep_still`]).
pub fn still(review: &Uuid, note: &ReviewNote, cx: &mut App) -> Option<PathBuf> {
    let links = cx.try_global::<Links>()?;
    let file = links.folder(links.of(review)?.0)?.join(picture(&note.id));
    if file.exists() {
        return Some(file);
    }
    if note.still && !links.pictures.contains(&note.id) {
        // Not through `global_mut`: that a picture is asked for is no news.
        let (account, of, id) = (links.account.clone(), review.clone(), note.id.clone());
        cx.defer(move |cx| {
            if !cx.global_mut::<Links>().pictures.insert(id.clone()) {
                return;
            }
            let asks = (of, id.clone());
            collab::run(cx, move |cloud| cloud.note_still(&asks.0, &asks.1), move |jpeg, cx| {
                if let Ok(jpeg) = jpeg && cx.global::<Links>().account == account {
                    write_still(&file, &jpeg);
                    cx.global_mut::<Links>();
                }
            });
        });
    }
    None
}
fn write_still(file: &Path, jpeg: &[u8]) {
    let folder = file.parent().map_or(Ok(()), fs::create_dir_all);
    if let Err(e) = folder.and_then(|()| pm_agents::runtime::atomic_write(file, jpeg)) {
        eprintln!("a note's picture: {e}");
    }
}
/// The frame of `note`, made on this Mac from the video: kept here, and in
/// the cloud where it has none.
pub fn keep_still(review: &Uuid, note: &ReviewNote, jpeg: Vec<u8>, cx: &mut App) {
    let Some(links) = cx.try_global::<Links>() else { return };
    let Some(folder) = links.of(review).and_then(|(document, _)| links.folder(document)) else { return };
    write_still(&folder.join(picture(&note.id)), &jpeg);
    cx.global_mut::<Links>();
    if !note.still {
        let (review, note) = (review.clone(), note.id.clone());
        collab::run(cx, move |cloud| cloud.set_note_still(&review, &note, jpeg), |_, _| {});
    }
}

/// Development review link `powermove://review/notes/<story>`: the made-up
/// cloud's watchers wrote on the composition that is open (`fake_reviews`).
/// `<story>/reader`: as someone who only reads them.
#[cfg(debug_assertions)]
pub fn review_story(story: &str, cx: &mut App) {
    use collab::{fake, fake_reviews::Scene};
    let (story, as_) = story.split_once('/').unwrap_or((story, ""));
    let Some(editor) = crate::entry::editors(cx).into_iter().next() else { return };
    let Some(published) = editor.read(cx).published.clone() else { return };
    let root = published.snapshot.root();
    let Some(document) = document_id(&published) else { return };
    let node = root.and_then(|root| pm_kernel::model::comp_node(root, published.snapshot.open_comp().as_deref()));
    let number = |key: &str| node.and_then(|node| crate::node_number(node.get(key)?)).unwrap_or(0.);
    let rate = number("fps").max(1.).round() as u32;
    let scene = Scene {
        document: document.clone(),
        comp: published.snapshot.render_comp(),
        size: ["w", "h"].map(|side| number(side) as u32 & !1),
        rate: [rate, 1],
        frames: (number("dur") * f64::from(rate)).round().max(1.) as u32,
        reads: as_ == "reader",
        // What the watcher watched, a video of what is open.
        film: std::env::var_os("PM_NATIVE_REVIEW_FILM").and_then(|film| super::files::own(&editor.read(cx).profile, Path::new(&film))),
        commit: editor.update(cx, |v, _| crate::collab::history::of(&v.profile, v.published.as_ref()?)?.head().ok()?.map(|commit| commit.to_string())),
        // `1.jpg`, `2.jpg` and so on, in the folder this names.
        stills: std::env::var_os("PM_NATIVE_REVIEW_STILLS").map_or(vec![], |folder| {
            (1..).map_while(|n| fs::read(Path::new(&folder).join(format!("{n}.jpg"))).ok()).collect()
        }),
        ..Scene::default()
    };
    fake::tell_reviews(story, &scene);
    super::stand_in::stand_in(cx);
    // Its rounds count from the start again in each launch.
    cx.global_mut::<Links>().project(&document).known = Known::default();
    look(&document, cx);
    collab::refresh(cx);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::collab::{fake::{Fake, ME, id}, fake_reviews::{ALDER, LUMEN, STORIES, Scene}};
    use gpui::TestAppContext;
    use pm_cloud_client::{Failed, Moved, Reply, Request, Transport};
    use std::sync::{Arc, Mutex};

    /// The made-up cloud behind a line that can be cut, and what was asked.
    struct Line {
        fake: Fake,
        cut: Mutex<bool>,
        asked: Mutex<Vec<String>>,
    }
    impl Transport for Line {
        fn send(&self, request: Request, moved: &mut dyn FnMut(Moved) -> bool) -> Result<Reply, Failed> {
            self.asked.lock().unwrap().push(format!("{} {}", request.method, request.path));
            if *self.cut.lock().unwrap() { Err(Failed::Offline) } else { self.fake.send(request, moved) }
        }
    }
    fn cloud(story: &str) -> Arc<Line> {
        let fake = Fake::studio();
        fake.reviews(story, &Scene::default());
        Arc::new(Line { fake, cut: Mutex::default(), asked: Mutex::default() })
    }
    fn sign_in(who: Option<&str>, line: &Arc<Line>, profile: &Path, cx: &mut TestAppContext) {
        cx.update(|cx| {
            collab::signed_in_to(Cloud::new(line.clone()), cx);
            signed_in(who.map(str::to_owned), profile, cx);
        });
    }
    /// Until `there`, which the answers on other threads bring about.
    fn until(cx: &mut TestAppContext, there: impl Fn(&App) -> bool) {
        let start = Instant::now();
        while !cx.update(|cx| there(cx)) {
            assert!(start.elapsed() < Duration::from_secs(10), "it never came");
            cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(2));
        }
    }
    fn uuid(n: u32) -> Uuid {
        Uuid::new(id(n)).unwrap()
    }
    fn quiet(cx: &App) -> bool {
        let links = cx.global::<Links>();
        links.said.is_empty() && links.projects.values().all(|project| project.asking.is_none())
    }

    #[test]
    fn every_story_is_read_whole() {
        for story in STORIES {
            let (mut cx, dir) = (TestAppContext::single(), tempfile::tempdir().unwrap());
            let line = cloud(story);
            sign_in(Some(ME), &line, dir.path(), &mut cx);
            cx.update(|cx| look("P1", cx));
            until(&mut cx, |cx| !of("P1", cx).is_empty() && quiet(cx));
            cx.update(|cx| {
                for review in of("P1", cx) {
                    let notes = notes(&review.id, cx);
                    let open = notes.iter().filter(|note| note.state == NoteState::Open).count();
                    assert_eq!((review.notes.open as usize, review.notes.all as usize), (open, notes.len()), "{story}");
                    let videos: BTreeSet<_> = seen(&review).iter().map(|video| video.id.clone()).collect();
                    assert!(notes.iter().all(|note| videos.contains(&note.video_id)), "{story}");
                }
                assert!(of("P2", cx).is_empty(), "another project's");
            });
        }
    }
    #[test]
    fn what_was_read_is_there_offline_for_this_account_only() {
        let (mut cx, dir) = (TestAppContext::single(), tempfile::tempdir().unwrap());
        let line = cloud("two");
        sign_in(Some(ME), &line, dir.path(), &mut cx);
        cx.update(|cx| look("P1", cx));
        until(&mut cx, |cx| of("P1", cx).len() == 2 && quiet(cx));
        let read = cx.update(|cx| (of("P1", cx), notes(&uuid(ALDER), cx), notes(&uuid(LUMEN), cx)));
        assert_eq!((read.1.len(), read.2.len()), (5, 1));

        *line.cut.lock().unwrap() = true;
        sign_in(Some("ana"), &line, dir.path(), &mut cx);
        cx.update(|cx| look("P1", cx));
        until(&mut cx, quiet);
        assert!(cx.update(|cx| of("P1", cx)).is_empty());
        sign_in(Some(ME), &line, dir.path(), &mut cx);
        cx.update(|cx| look("P1", cx));
        until(&mut cx, quiet);
        assert_eq!(cx.update(|cx| (of("P1", cx), notes(&uuid(ALDER), cx), notes(&uuid(LUMEN), cx))), read);
        sign_in(None, &line, dir.path(), &mut cx);
        assert!(cx.update(|cx| of("P1", cx)).is_empty());

        // Nobody else on this Mac reads the file, and it goes with its links.
        let folder = dir.path().join(FOLDER).join(named(ME)).join(named("P1"));
        use std::os::unix::fs::PermissionsExt as _;
        assert_eq!(fs::metadata(folder.join(FILE)).unwrap().permissions().mode() & 0o077, 0);
        *line.cut.lock().unwrap() = false;
        sign_in(Some(ME), &line, dir.path(), &mut cx);
        for n in [ALDER, LUMEN] {
            line.fake.answer("DELETE", &format!("/v2/reviews/{}", id(n)), &serde_json::Value::Null).unwrap();
        }
        cx.update(|cx| look("P1", cx));
        until(&mut cx, |cx| of("P1", cx).is_empty() && quiet(cx));
        assert!(!folder.exists());
    }
    #[test]
    fn the_last_word_on_a_note_is_the_last_and_one_not_taken_goes_back() {
        let (mut cx, dir) = (TestAppContext::single(), tempfile::tempdir().unwrap());
        let line = cloud("footage");
        sign_in(Some(ME), &line, dir.path(), &mut cx);
        cx.update(|cx| look("P1", cx));
        until(&mut cx, |cx| notes(&uuid(ALDER), cx).len() == 5 && quiet(cx));
        let (review, note) = (uuid(ALDER), uuid(ALDER + 11));
        let state = |cx: &App| notes(&uuid(ALDER), cx).into_iter().find(|one| one.id == uuid(ALDER + 11)).unwrap().state;
        let says = |state, cx: &mut App| see_to(&review, &note, state, None, cx, |why, _| panic!("{why}"));
        cx.update(|cx| {
            // At once, and again before the cloud has the first of it, with a
            // look under way that is old by then.
            look("P1", cx);
            says(NoteState::Done, cx);
            assert_eq!(state(cx), NoteState::Done);
            says(NoteState::Open, cx);
            says(NoteState::Dismissed, cx);
        });
        until(&mut cx, quiet);
        assert_eq!(cx.update(|cx| state(cx)), NoteState::Dismissed);
        let there = line.fake.answer("GET", &format!("/v2/reviews/{review}/notes"), &serde_json::Value::Null).unwrap();
        assert_eq!(there["items"][1]["state"], "dismissed");

        *line.cut.lock().unwrap() = true;
        let why = std::rc::Rc::new(std::cell::RefCell::new(String::new()));
        let heard = why.clone();
        cx.update(|cx| see_to(&review, &note, NoteState::Open, None, cx, move |why, _| *heard.borrow_mut() = why));
        assert_eq!(cx.update(|cx| state(cx)), NoteState::Open);
        until(&mut cx, quiet);
        assert_eq!(cx.update(|cx| state(cx)), NoteState::Dismissed);
        assert!(!why.borrow().is_empty());
    }
    #[test]
    fn a_picture_is_fetched_once_and_goes_with_its_note() {
        let (mut cx, dir) = (TestAppContext::single(), tempfile::tempdir().unwrap());
        let line = cloud("footage");
        let picture = |jpeg: &str| line.fake.answer("PUT", &format!("/v2/reviews/{}/notes/{}/still", id(ALDER), id(ALDER + 11)), &serde_json::json!(jpeg)).unwrap();
        picture("/9j/2Q==");
        sign_in(Some(ME), &line, dir.path(), &mut cx);
        cx.update(|cx| look("P1", cx));
        until(&mut cx, |cx| notes(&uuid(ALDER), cx).len() == 5 && quiet(cx));
        let one = |cx: &App, n: u32| notes(&uuid(ALDER), cx).into_iter().find(|one| one.id == uuid(ALDER + n)).unwrap();
        let pictures = || line.asked.lock().unwrap().iter().filter(|asked| asked.starts_with("GET") && asked.ends_with("/still")).count();
        let mut there = None;
        let start = Instant::now();
        while there.is_none() {
            assert!(start.elapsed() < Duration::from_secs(10));
            there = cx.update(|cx| {
                let (with, without) = (one(cx, 11), one(cx, 12));
                assert_eq!(still(&uuid(ALDER), &without, cx), None);
                still(&uuid(ALDER), &with, cx)
            });
            cx.run_until_parked();
        }
        let file = there.unwrap();
        assert_eq!((fs::read(&file).unwrap(), pictures()), (vec![0xff, 0xd8, 0xff, 0xd9], 1));

        // Made on this Mac, it is here at once and then for everyone.
        cx.update(|cx| {
            let note = one(cx, 12);
            keep_still(&uuid(ALDER), &note, vec![0xff, 0xd8, 1, 0xff, 0xd9], cx);
            assert!(still(&uuid(ALDER), &note, cx).is_some());
        });
        let start = Instant::now();
        while !line.asked.lock().unwrap().iter().any(|asked| asked.starts_with("PUT")) {
            assert!(start.elapsed() < Duration::from_secs(10));
            std::thread::sleep(Duration::from_millis(2));
        }
        line.fake.answer("DELETE", &format!("/v2/reviews/{}/notes/{}", id(ALDER), id(ALDER + 11)), &serde_json::Value::Null).unwrap();
        cx.update(|cx| look("P1", cx));
        until(&mut cx, |cx| notes(&uuid(ALDER), cx).len() == 4 && quiet(cx));
        assert!(!file.exists());
    }
}
