//! At every step of a push, a pull and a receive, one run each with an edit,
//! a Save As, a quit, a lost network and a full disk. After any of them,
//! nothing of anyone's is gone and nothing differs unsaid.
use super::*;
use pm_cloud_client::{shared::Mac as _, wire::Sha1};
use pm_kernel::{Call, Caller, KernelHandle, Request, WriteBody, project_io};
use pm_model::{ops::Op, patch::{Patch, PathPart}};
#[cfg(target_os = "macos")]
use std::os::fd::AsRawFd as _;
use std::sync::atomic::AtomicBool;

/// The most steps any of the three has.
pub const STEPS: usize = 400;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum What {
    /// Something nobody else touched.
    Edit,
    /// What the others changed too.
    Clash,
    SaveAs,
    Quit,
    /// An edit, saved, and then a quit.
    EditQuit,
    Offline,
    Full,
}

/// A disk small enough to fill.
pub struct Disk {
    at: tempfile::TempDir,
    /// Locked for as long as this process lives.
    #[cfg(target_os = "macos")]
    _used: fs::File,
}
#[cfg(target_os = "macos")]
impl Disk {
    const IMAGE: &str = "disk.sparseimage";
    const USED: &str = "used";

    fn new() -> Self {
        Self::clear();
        let at = tempfile::tempdir().unwrap();
        let used = fs::File::create(at.path().join(Self::USED)).unwrap();
        used.lock().unwrap();
        let disk = Self { at, _used: used };
        let image = disk.at.path().join(Self::IMAGE);
        // A download leaves a gigabyte free.
        hdiutil(&["create", "-size", "3g", "-type", "SPARSE", "-fs", "APFS", "-volname", "Powermove test", "-ov"], &image);
        fs::create_dir(disk.path()).unwrap();
        let path = disk.path();
        hdiutil(&["attach", "-nobrowse", "-owners", "on", "-mountpoint", path.to_str().unwrap()], &image);
        disk
    }
    /// Takes away the disks of runs that were stopped.
    fn clear() {
        for folder in fs::read_dir(std::env::temp_dir()).unwrap().flatten().map(|entry| entry.path()) {
            let used = fs::File::open(folder.join(Self::USED));
            if folder.join(Self::IMAGE).is_file() && used.is_ok_and(|used| used.try_lock().is_ok()) {
                detach(&folder.join("disk"));
                let _ = fs::remove_dir_all(folder);
            }
        }
    }
}
#[cfg(target_os = "linux")]
impl Disk {
    /// In memory, and only this process sees it ([`on_a_full_disk`]).
    fn new() -> Self {
        let disk = Self { at: tempfile::tempdir().unwrap() };
        fs::create_dir(disk.path()).unwrap();
        mount(&disk.path(), 0, SIZE).unwrap();
        disk
    }
}
impl Disk {
    fn path(&self) -> PathBuf {
        self.at.path().join("disk")
    }
    fn folder(&self) -> tempfile::TempDir {
        tempfile::tempdir_in(self.path()).unwrap()
    }
    fn ballast(&self) -> PathBuf {
        self.path().join("ballast")
    }
}
/// A folder, on a disk that can be filled if it is to be.
pub fn disk_for(what: What) -> (Option<Disk>, tempfile::TempDir) {
    let disk = (what == What::Full).then(Disk::new);
    let folder = disk.as_ref().map_or_else(|| tempfile::tempdir().unwrap(), Disk::folder);
    (disk, folder)
}
impl Drop for Disk {
    fn drop(&mut self) {
        detach(&self.path());
    }
}
#[cfg(target_os = "macos")]
fn detach(disk: &Path) {
    let _ = Command::new("hdiutil").args(["detach", "-force", "-quiet"]).arg(disk).status();
}
#[cfg(target_os = "macos")]
fn hdiutil(args: &[&str], image: &Path) {
    let done = Command::new("hdiutil").args(args).arg(image).stdout(Stdio::null()).status().unwrap();
    assert!(done.success(), "hdiutil {args:?}");
}
/// Takes all there is without writing it: a length would be written as zeros,
/// gigabytes on the disk the image is on.
#[cfg(target_os = "macos")]
fn fill(ballast: &Path) {
    let file = fs::File::create(ballast).unwrap();
    for size in [256 << 20, 16 << 20, 1 << 20, 4 << 10] {
        loop {
            let mut want = libc::fstore_t {
                fst_flags: libc::F_ALLOCATEALL,
                fst_posmode: libc::F_PEOFPOSMODE,
                fst_offset: 0,
                fst_length: size,
                fst_bytesalloc: 0,
            };
            // SAFETY: the file is open and the struct lives through the call.
            if unsafe { libc::fcntl(file.as_raw_fd(), libc::F_PREALLOCATE, &mut want) } == -1 {
                break;
            }
        }
    }
}
#[cfg(target_os = "macos")]
fn give_back(ballast: &Path) {
    let _ = fs::remove_file(ballast);
}

/// A download leaves a gigabyte free.
#[cfg(target_os = "linux")]
const SIZE: u64 = 3 << 30;
#[cfg(target_os = "linux")]
fn mount(disk: &Path, flags: libc::c_ulong, size: u64) -> std::io::Result<()> {
    let path = std::ffi::CString::new(disk.to_str().unwrap()).unwrap();
    let size = std::ffi::CString::new(format!("size={size}")).unwrap();
    let kind = c"tmpfs".as_ptr();
    // SAFETY: all strings live through the call.
    match unsafe { libc::mount(kind, path.as_ptr(), kind, flags, size.as_ptr().cast()) } {
        0 => Ok(()),
        _ => Err(std::io::Error::last_os_error()),
    }
}
#[cfg(target_os = "linux")]
fn detach(disk: &Path) {
    let path = std::ffi::CString::new(disk.to_str().unwrap()).unwrap();
    // SAFETY: the string lives through the call.
    unsafe { libc::umount2(path.as_ptr(), libc::MNT_DETACH) };
}
/// Nothing is written: the disk becomes as small as what is on it, which
/// may grow until then.
#[cfg(target_os = "linux")]
fn fill(ballast: &Path) {
    let disk = ballast.parent().unwrap();
    while mount(disk, libc::MS_REMOUNT, (SIZE - free(disk)).max(4096)).is_err() {}
    assert_eq!(free(disk), 0);
}
#[cfg(target_os = "linux")]
fn give_back(ballast: &Path) {
    mount(ballast.parent().unwrap(), libc::MS_REMOUNT, SIZE).unwrap();
}

fn free(disk: &Path) -> u64 {
    let path = std::ffi::CString::new(disk.to_str().unwrap()).unwrap();
    // SAFETY: a plain struct of numbers, filled in by the call.
    let mut stat: libc::statfs = unsafe { std::mem::zeroed() };
    assert_eq!(unsafe { libc::statfs(path.as_ptr(), &mut stat) }, 0);
    stat.f_bavail as u64 * stat.f_bsize as u64
}

/// `test` on a disk that is full at each step. Linux lets a process have a
/// [`Disk`] in a namespace of its own: there the test called `name` starts
/// itself in one.
pub fn on_a_full_disk(name: &str, test: impl FnOnce(What)) {
    const INSIDE: &str = "PM_TEST_HAS_ITS_OWN_MOUNTS";
    if cfg!(target_os = "macos") || std::env::var_os(INSIDE).is_some() {
        return test(What::Full);
    }
    let done = Command::new("unshare")
        .args(["--user", "--map-current-user", "--keep-caps", "--mount"])
        .arg(std::env::current_exe().unwrap())
        .args(["--exact", name])
        .env(INSIDE, "1")
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&done.stdout);
    assert!(
        done.status.success() && said.contains("1 passed"),
        "{said}{}",
        String::from_utf8_lossy(&done.stderr)
    );
}

/// What someone does in the project's window, from any thread.
#[derive(Clone)]
pub struct Hand {
    kernel: KernelHandle,
    session: SessionHandle,
}
impl Hand {
    fn of(desk: &Desk) -> Self {
        let mac = &desk.here.mac;
        Self { kernel: mac.kernel.clone(), session: mac.session.clone() }
    }
    pub fn project(&self) -> Value {
        let published = self.kernel.published(&self.session.project).unwrap();
        let value = published.snapshot.root().unwrap().to_value();
        serde_json::from_str(&pm_model::json::to_canonical_string(&value)).unwrap()
    }
    /// One undo step, "Rename"; false when the project takes none now.
    fn sets(&self, path: &[&str], to: &str) -> bool {
        let part = |part: &&str| match part.parse() {
            Ok(n) => PathPart::Index(n),
            Err(_) => PathPart::Key((*part).into()),
        };
        let path: Vec<_> = path.iter().map(part).collect();
        self.does(WriteBody::Ops(vec![Op::Leaf(Patch::set(path, pm_model::Value::from(to)))]))
    }
    pub fn renames(&self, layer: &str, to: &str) -> bool {
        let project = self.project();
        let layers = project["comps"]["main"]["layers"].as_array().unwrap();
        let at = layers.iter().position(|l| l["id"] == layer).unwrap().to_string();
        self.sets(&["comps", "main", "layers", &at, "name"], to)
    }
    /// Names several layers in one undo step.
    pub fn renames_all(&self, names: &[(&str, &str)]) -> bool {
        let project = self.project();
        let layers = project["comps"]["main"]["layers"].as_array().unwrap();
        let ops = names.iter().map(|(layer, to)| {
            let at = layers.iter().position(|l| l["id"] == *layer).unwrap();
            let key = |key: &str| PathPart::Key(key.into());
            let path = vec![key("comps"), key("main"), key("layers"), PathPart::Index(at as f64), key("name")];
            Op::Leaf(Patch::set(path, pm_model::Value::from(*to)))
        });
        self.does(WriteBody::Ops(ops.collect()))
    }
    fn does(&self, body: WriteBody) -> bool {
        let reply = self.calls(Call::Transact { label: Some("Rename".into()), body, expected_revision: None });
        matches!(reply, pm_kernel::Reply::Applied { changed: true, .. })
    }
    pub fn undoes(&self) {
        self.calls(Call::History(HistoryCall::Undo));
    }
    fn calls(&self, call: Call) -> pm_kernel::Reply {
        let done = self.kernel.call_blocking(&self.session.project, Request::new(Caller::native(), call));
        done.unwrap().reply
    }
    fn saves(&self) {
        let save = self.kernel.prepare_save(self.session.clone(), None).wait().unwrap().unwrap();
        self.kernel.finish_save(save.run()).wait().unwrap().unwrap();
    }
    /// Saves as `to`; what is in that file then. `None`: there is nothing to
    /// save yet.
    fn saves_as(&self, to: PathBuf) -> Option<Value> {
        let save = self.kernel.prepare_save(self.session.clone(), Some(to));
        let save = match save.wait().unwrap() {
            Ok(save) => save,
            Err(why) if why.to_string().contains("still arriving") => return None,
            Err(why) => panic!("{why}"),
        };
        self.kernel.finish_save(save.run()).wait().unwrap().unwrap();
        Some(self.project())
    }
}
fn in_file(path: &Path) -> Value {
    let read = project_io::open_project(path, Default::default()).unwrap();
    let project = read.document.root().unwrap().to_value();
    serde_json::from_str(&pm_model::json::to_canonical_string(&project)).unwrap()
}

/// A run with something happening in it.
pub struct Run<T> {
    /// `None`: the app quit in it.
    pub done: Option<pm_cloud_client::Result<T>>,
    pub happened: bool,
    /// The person's edit was taken.
    pub edited: bool,
    pub steps: Vec<String>,
    /// The file saved as another, and what it held.
    pub copy: Option<(PathBuf, Value)>,
}
impl<T> Run<T> {
    pub fn at(&self) -> &str {
        self.steps.last().map_or("the end", |step| step)
    }
}
fn quits() {
    std::panic::resume_unwind(Box::new("the app quits here"))
}
/// Does `work` on `desk` while, at its step `at`, `what` happens: an edit
/// sets `edit`'s path to its text.
pub fn run<T: Send>(
    desk: &mut Desk,
    what: What,
    at: usize,
    disk: Option<&Disk>,
    edit: impl FnOnce(&Hand) -> bool + Send + 'static,
    work: impl FnOnce(&Shared<'_>) -> pm_cloud_client::Result<T> + Send,
) -> Run<T> {
    let (hand, ballast) = (Hand::of(desk), disk.map(Disk::ballast));
    let edited = Arc::<AtomicBool>::default();
    let copy = Arc::<Mutex<Option<(PathBuf, Value)>>>::default();
    match what {
        What::Edit | What::Clash => {
            let edited = edited.clone();
            desk.steps.at(at, move || edited.store(edit(&hand), Ordering::Relaxed));
        }
        What::SaveAs => {
            let (copy, to) = (copy.clone(), desk.profile.with_file_name(format!("Copy {at}.pmv")));
            desk.steps.at(at, move || {
                let held = hand.saves_as(to.clone());
                *copy.lock().unwrap() = held.map(|held| (to, held));
            });
        }
        What::Quit => desk.steps.at(at, quits),
        What::EditQuit => {
            let edited = edited.clone();
            desk.steps.at(at, move || {
                edited.store(edit(&hand), Ordering::Relaxed);
                hand.saves();
                quits()
            });
        }
        What::Offline => {
            let (steps, transfer) = (desk.steps.clone(), desk.here.transfer.clone());
            desk.steps.at(at, move || {
                steps.offline.store(true, Ordering::Relaxed);
                // Tried for half a minute by itself before it is given up.
                transfer.cancel();
            });
        }
        What::Full => {
            let ballast = ballast.clone().unwrap();
            desk.steps.at(at, move || fill(&ballast));
        }
    }
    let done = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| desk.shared(work)));
    let (steps, happened) = desk.steps.end();
    desk.steps.offline.store(false, Ordering::Relaxed);
    desk.here.transfer = Transfer::default();
    if let Some(ballast) = ballast {
        give_back(&ballast);
        // The disk gives the room back a moment later.
        let disk = ballast.parent().unwrap();
        for wait in 0.. {
            if free(disk) > 1_100_000_000 {
                break;
            }
            assert!(wait < 1000, "{} bytes are all the disk gives back", free(disk));
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }
    assert!(done.is_ok() || matches!(what, What::Quit | What::EditQuit), "it fell over at {steps:?}");
    Run {
        done: done.ok(),
        happened,
        edited: edited.load(Ordering::Relaxed),
        steps,
        copy: copy.lock().unwrap().take(),
    }
}
/// The copy is what it was when it was saved: another project, which nobody
/// shares and nothing was brought into. `desk` still has it open.
pub fn copy_is_its_own(desk: &Desk, (path, held): &(PathBuf, Value), at: &str) {
    assert_eq!(Hand::of(desk).project(), *held, "the open copy, at {at}");
    assert_eq!(in_file(path), *held, "the copy's file, at {at}");
    let id = held["id"].as_str().unwrap();
    assert_ne!(id, desk.here.mac.project);
    let copy = ProjectHistory::open(&desk.profile, id).unwrap();
    assert_eq!(copy.sidecar().unwrap().cloud_project, None, "at {at}");
    assert_ne!(desk.file(), *path, "the shared project's file, at {at}");
}
/// The app opens `file`, finishes what was left and pulls until there is
/// nothing more.
fn go_on(mac: &MacAt, desk: Desk, file: &Path, again: bool) -> Desk {
    let desk = if again {
        drop(desk);
        mac.open(file)
    } else {
        desk
    };
    while let Pulled::Done(_) = desk.try_pull(&Answers::default()) {}
    desk
}

/// Sam changes a layer, an extension and brings a file; what Ada did, before
/// it and in the middle of it, must live beside it.
fn pulls(what: What) {
    let (disk, folder) = disk_for(what);
    let layers = [layer("a", Some("glow.look")), layer("b", None), layer("c", None)];
    let mut p = pair_on(folder, "film", &layers, |mac| mac.extension("glow", &[("index.js", "// 0")]));
    let mut late = "c".to_owned();
    for at in 1..STEPS {
        let text = format!("// {at}");
        p.sam.extension("glow", &[("index.js", &text)]);
        let clip = p.sam.0.path().join(format!("clip {at}.bin"));
        fs::write(&clip, &text).unwrap();
        p.one.brings(&[&clip], &[]);
        p.one.edit(|project| {
            layers_of(project, "a", &format!("Sam {at}"));
            project["assets"] = json!({ "clip": {
                "id": "clip", "name": format!("clip {at}.bin"), "kind": "video", "path": clip, "size": text.len(),
                "videoColor": "electron",
            } });
        });
        p.one.push_as(None, yes_to_guests);
        assert!(Hand::of(&p.two).renames("b", &format!("Ada {at}")));
        if what == What::Quit {
            // What isn't saved yet is the app's journal's to bring back.
            p.two.here.mac.write().unwrap();
        }

        let (file, answers) = (p.two.file(), Answers::default());
        let (place, name) = (if what == What::Clash { "a" } else { "c" }, format!("Late {at}"));
        let set = name.clone();
        let ran = run(
            &mut p.two,
            what,
            at,
            disk.as_ref(),
            move |hand| hand.renames(place, &set),
            |shared| shared.pull(Pull { answers: &answers }),
        );
        let step = format!("{what:?} at {at}, {}", ran.at());
        let mut settled = format!("Sam {at}");
        match (&ran.done, ran.edited) {
            (Some(Ok(Pulled::Ask(asked))), true) if what == What::Clash => {
                let Question::Conflicts(conflicts) = &asked.question else {
                    panic!("{step}: {asked:?}")
                };
                let [conflict] = &conflicts.project[..] else {
                    panic!("{step}: {conflicts:?}")
                };
                // Both are there to choose from.
                let shown = [&conflict.ours, &conflict.theirs].map(|v| v.as_ref().unwrap().as_str().unwrap());
                assert_eq!(shown, [&*name, &*settled], "{step}");
                assert_eq!(names(&p.two.project())["a"], name, "{step}: before the answer");
                let choice = if at % 2 == 0 { "ours" } else { "theirs" };
                let answers = json!({ "project": { &conflict.id: choice } });
                let done = p.two.here.shared(By::Agent, |shared| {
                    Ok(pm_compat_runner::shared_tools::call(shared, "pull_project", &answers).unwrap())
                });
                let done = done.unwrap();
                assert!(done["status"] != "conflicts", "{step}: {done}");
                if at % 2 == 0 {
                    settled = name.clone();
                }
            }
            // The edit came after all of it: its own step, on top.
            (Some(Ok(Pulled::Done(_))), true) if what == What::Clash => {
                assert_eq!(p.two.undo_label().as_deref(), Some("Rename"), "{step}");
                settled = name.clone();
            }
            (Some(Ok(Pulled::Ask(asked))), _) => panic!("{step}: {asked:?}"),
            (Some(Ok(_)), _) => {}
            (Some(Err(why)), _) => assert!(
                matches!(what, What::SaveAs | What::Offline | What::Full), "{step}: {why}"
            ),
            (None, _) => {}
        }
        if what == What::Edit && ran.edited {
            late = name;
        }
        if let Some(copy) = &ran.copy {
            copy_is_its_own(&p.two, copy, &step);
            assert_eq!(names(&copy.1)["b"], format!("Ada {at}"), "{step}");
        }
        p.two = go_on(&p.ada, p.two, &file, matches!(what, What::SaveAs | What::Quit));
        assert_eq!(p.two.extension("glow", "index.js"), text, "{step}");
        let clip = p.two.project()["assets"]["clip"].clone();
        let clip = clip["sourcePath"].as_str().map(fs::read_to_string);
        assert_eq!(clip.and_then(Result::ok).as_deref(), Some(&*text), "{step}");
        let now = names(&p.two.project());
        assert_eq!((&now["a"], &now["c"]), (&settled, &late), "{step}");
        // Unsaved, it went with the copy.
        if ran.copy.is_none() {
            assert_eq!(now["b"], format!("Ada {at}"), "{step}");
        }
        p.two.try_push(&Answers::default(), None);
        p.one.try_pull(&Answers::default());
        same(&p.one, &p.two);
        if !ran.happened {
            assert!(at > 10, "{:?}", ran.steps);
            return;
        }
    }
    panic!("more steps than that");
}
pub fn layers_of(project: &mut Value, id: &str, name: &str) {
    let all = layers(project).as_array_mut().unwrap();
    all.iter_mut().find(|l| l["id"] == id).unwrap()["name"] = json!(name);
}
#[test]
fn an_edit_at_any_step_of_a_pull_is_kept() {
    pulls(What::Edit);
}
#[test]
fn an_edit_that_clashes_at_any_step_of_a_pull_is_asked_about() {
    pulls(What::Clash);
}
#[test]
fn a_save_as_at_any_step_of_a_pull_is_another_project() {
    pulls(What::SaveAs);
}
#[test]
fn a_quit_at_any_step_of_a_pull_loses_nothing() {
    pulls(What::Quit);
}
#[test]
fn a_network_lost_at_any_step_of_a_pull_loses_nothing() {
    pulls(What::Offline);
}
#[test]
fn a_disk_full_at_any_step_of_a_pull_loses_nothing() {
    on_a_full_disk("interrupted::a_disk_full_at_any_step_of_a_pull_loses_nothing", pulls);
}

/// Ada pushes a layer, a change of a guest's extension and a file.
fn pushes(what: What) {
    let (disk, folder) = disk_for(what);
    let layers = [layer("a", Some("glow.look")), layer("b", None), layer("c", None)];
    let mut p = pair_on(folder, "film", &layers, |mac| mac.extension("glow", &[("index.js", "// 0")]));
    let mut late = "c".to_owned();
    for at in 1..STEPS {
        let text = format!("// {at}");
        p.two.change_extension("glow", "index.js", &text);
        let clip = p.ada.0.path().join(format!("clip {at}.bin"));
        fs::write(&clip, &text).unwrap();
        p.two.brings(&[&clip], &[]);
        let mine = format!("Ada {at}");
        p.two.edit(|project| {
            layers_of(project, "b", &mine);
            project["assets"] = json!({ "clip": {
                "id": "clip", "name": format!("clip {at}.bin"), "kind": "video", "path": clip, "size": text.len(),
                "videoColor": "electron",
            } });
        });
        // A Save As takes with it what wasn't saved before.
        p.two.here.mac.write().unwrap();

        let (file, answers) = (p.two.file(), Answers::default());
        let name = format!("Late {at}");
        let set = name.clone();
        let ran = run(
            &mut p.two,
            what,
            at,
            disk.as_ref(),
            move |hand| hand.renames("c", &set),
            |shared| shared.push(Push { answers: &answers, workspace: None }),
        );
        let step = format!("{what:?} at {at}, {}", ran.at());
        match &ran.done {
            Some(Ok(Pushed::Done(_) | Pushed::Nothing)) | None => {}
            Some(Err(_)) if matches!(what, What::SaveAs | What::Offline | What::Full) => {}
            other => panic!("{step}: {other:?}"),
        }
        if what == What::Edit && ran.edited {
            late = name;
        }
        if let Some(copy) = &ran.copy {
            copy_is_its_own(&p.two, copy, &step);
        }
        p.two = go_on(&p.ada, p.two, &file, matches!(what, What::SaveAs | What::Quit));
        let sent = p.two.try_push(&Answers::default(), None);
        assert!(matches!(sent, Pushed::Done(_) | Pushed::Nothing), "{step}: {sent:?}");
        p.one.try_pull(&Answers::default());
        same(&p.one, &p.two);
        for desk in [&p.one, &p.two] {
            let now = names(&desk.project());
            assert_eq!((&now["b"], &now["c"]), (&mine, &late), "{step}");
            assert_eq!(desk.extension("glow", "index.js"), text, "{step}");
        }
        let there = p.one.project()["assets"]["clip"]["sourcePath"].as_str().map(fs::read_to_string);
        assert_eq!(there.and_then(Result::ok).as_deref(), Some(&*text), "{step}");
        if !ran.happened {
            assert!(at > 10, "{:?}", ran.steps);
            return;
        }
    }
    panic!("more steps than that");
}
#[test]
fn an_edit_at_any_step_of_a_push_is_kept() {
    pushes(What::Edit);
}
#[test]
fn a_save_as_at_any_step_of_a_push_is_another_project() {
    pushes(What::SaveAs);
}
#[test]
fn a_quit_at_any_step_of_a_push_loses_nothing() {
    pushes(What::Quit);
}
#[test]
fn a_network_lost_at_any_step_of_a_push_loses_nothing() {
    pushes(What::Offline);
}
#[test]
fn a_disk_full_at_any_step_of_a_push_loses_nothing() {
    on_a_full_disk("interrupted::a_disk_full_at_any_step_of_a_push_loses_nothing", pushes);
}

/// Ada's Mac hasn't the project: each time it is a new one.
fn receives(what: What) {
    let disk = (what == What::Full).then(Disk::new);
    let p = pair("film", &[layer("a", Some("glow.look")), layer("b", None)], |mac| {
        mac.extension("glow", &[("index.js", "// 0")]);
    });
    let clip = p.sam.0.path().join("clip.bin");
    fs::write(&clip, "a clip").unwrap();
    p.one.brings(&[&clip], &[]);
    p.one.edit(|project| {
        project["assets"]["clip"] =
            json!({ "id": "clip", "name": "clip.bin", "kind": "video", "path": clip, "size": 6, "videoColor": "electron" });
    });
    p.one.push();
    let project = p.ada.cloud().shared_projects().unwrap().remove(0).project;
    for at in 1..STEPS {
        let folder = disk.as_ref().map_or_else(|| tempfile::tempdir().unwrap(), Disk::folder);
        let mac = p.ada.again(folder);
        let projects = mac.0.path().join("Projects");
        let open = || {
            let file = receive(&mac.cloud(), &mac.profile(), &project, &projects).unwrap().0;
            (mac.open(&file), file)
        };
        let ((mut desk, file), answers) = (open(), Answers::default());
        let ran = run(
            &mut desk,
            what,
            at,
            disk.as_ref(),
            |hand| hand.sets(&["name"], "Ada's name for it"),
            |shared| shared.receive(&project, Pull { answers: &answers }),
        );
        let step = format!("{what:?} at {at}, {}", ran.at());
        match &ran.done {
            Some(Ok(Pulled::Done(_))) | None => {}
            Some(Err(_)) if matches!(what, What::SaveAs | What::Offline | What::Full) => {}
            other => panic!("{step}: {other:?}"),
        }
        if let Some(copy) = &ran.copy {
            copy_is_its_own(&desk, copy, &step);
            assert_eq!(names(&copy.1).len(), 2, "all of it, {step}");
        }
        if matches!(what, What::SaveAs | What::Quit) {
            drop(desk);
            let now = open();
            assert_eq!(now.1, file, "{step}");
            desk = now.0;
        }
        loop {
            let pull = Pull { answers: &answers };
            match desk.shared(|shared| shared.receive(&project, pull)).unwrap() {
                Pulled::Done(_) => {}
                Pulled::Nothing => break,
                other => panic!("{step}: {other:?}"),
            }
        }
        assert!(!desk.state().arriving, "{step}");
        assert_eq!(desk.extension("glow", "index.js"), "// 0", "{step}");
        let there = desk.project();
        let clip = there["assets"]["clip"]["sourcePath"].as_str().map(fs::read_to_string);
        assert_eq!(clip.and_then(Result::ok).as_deref(), Some("a clip"), "{step}");
        let name = if ran.edited { "Ada's name for it" } else { "film" };
        assert_eq!((&there["name"], names(&there).len()), (&json!(name), 2), "{step}");
        if !ran.edited {
            same(&p.one, &desk);
        }
        if !ran.happened {
            assert!(at > 10, "{:?}", ran.steps);
            return;
        }
    }
    panic!("more steps than that");
}
#[test]
fn an_edit_at_any_step_of_a_receive_is_kept_or_refused() {
    receives(What::Edit);
}
#[test]
fn a_save_as_at_any_step_of_a_receive_is_another_project() {
    receives(What::SaveAs);
}
#[test]
fn a_quit_at_any_step_of_a_receive_loses_nothing() {
    receives(What::Quit);
}
#[test]
fn a_network_lost_at_any_step_of_a_receive_loses_nothing() {
    receives(What::Offline);
}
#[test]
fn a_disk_full_at_any_step_of_a_receive_loses_nothing() {
    on_a_full_disk("interrupted::a_disk_full_at_any_step_of_a_receive_loses_nothing", receives);
}

/// Changed before the first look at the empty place, too.
#[test]
fn a_project_on_its_way_takes_no_edit() {
    let p = pair("film", &[layer("a", None)], |_| {});
    let project = p.ada.cloud().shared_projects().unwrap().remove(0).project;
    let mac = MacAt::new(&p.world, &p.ada.1);
    let file = receive(&mac.cloud(), &mac.profile(), &project, &mac.0.path().join("Projects")).unwrap().0;
    let desk = mac.open(&file);
    assert!(!Hand::of(&desk).sets(&["name"], "Too soon"));
    let pull = Pull { answers: &Answers::default() };
    desk.shared(|shared| shared.receive(&project, pull)).unwrap();
    same(&p.one, &desk);
    assert!(Hand::of(&desk).sets(&["name"], "Ada's"));
}

/// Cut at every step, each try going on from what the one before it left:
/// many answers come at once, and any of them may be the last. The version
/// itself isn't here before all it holds is, or a part would pass for whole.
#[test]
fn a_download_cut_between_two_answers_is_made_whole() {
    let many: Vec<_> = (0..1200).map(|n| layer(&format!("l{n}"), None)).collect();
    let p = pair("many", &many, |_| {});
    let project = p.ada.cloud().shared_projects().unwrap().remove(0).project;
    let version = p.one.history().head().unwrap().unwrap();
    let listed = p.ada.cloud().list_objects((&project.id).into(), &[Sha1(version)], &[]).unwrap();
    let all: Vec<_> = listed.iter().map(|object| object.sha.0).collect();
    let mac = MacAt::new(&p.world, &p.ada.1);
    let file = receive(&mac.cloud(), &mac.profile(), &project, &mac.0.path().join("Projects")).unwrap().0;
    let mut desk = mac.open(&file);
    let answers = Answers::default();
    let mut left = vec![desk.history().lacks(&all).unwrap().len()];
    for at in 1..STEPS {
        let work = |shared: &Shared<'_>| shared.receive(&project, Pull { answers: &answers });
        let ran = run(&mut desk, What::Offline, at, None, |_| false, work);
        let lacks = desk.history().lacks(&all).unwrap();
        assert!(lacks.is_empty() || lacks.contains(&version), "a part passes for whole at {at}");
        left.push(lacks.len());
        if lacks.is_empty() {
            break;
        }
        assert!(ran.happened, "not all came, and nothing cut it: {:?}", ran.steps);
    }
    assert!(left.is_sorted_by(|a, b| a >= b), "what was here is gone: {left:?}");
    left.dedup();
    assert!(left.len() > 2, "all of it came at once: {left:?}");
    desk.shared(|shared| shared.receive(&project, Pull { answers: &answers })).unwrap();
    same(&p.one, &desk);
}

/// Nothing else changed: the file still has to say which fonts.
#[test]
fn a_pull_of_nothing_but_fonts_is_saved_in_the_file() {
    let p = pair("type", &[layer("a", None)], |_| {});
    let member = |path: &Path| {
        let read = project_io::open_project(path, Default::default()).unwrap();
        read.file.envelope.extra.get("fonts").map(pm_model::json::to_canonical_string)
    };
    let has = |fonts: Option<String>| fonts.is_some_and(|fonts| fonts.contains("fingerprint"));
    assert!(!has(member(&p.two.file())));
    let lock = json!({ "Avenir": { "Regular": { "system": { "version": "13.0", "fingerprint": "one" } } } });
    let lock = serde_json::from_value(json!({ "fonts": lock })).unwrap();
    *p.sam.app().fonts.0.lock().unwrap() = Some(lock);
    p.one.push();
    p.two.pull();
    assert!(p.two._app.fonts.0.lock().unwrap().is_some());
    assert!(has(member(&p.two.file())));
}
#[test]
fn a_pull_of_nothing_but_an_extension_is_there_after_a_restart() {
    let p = pair("looks", &[layer("a", Some("glow.look"))], |mac| {
        mac.extension("glow", &[("index.js", "// one")]);
    });
    p.sam.extension("glow", &[("index.js", "// two")]);
    p.one.push_as(None, yes_to_guests);
    p.two.pull();
    let file = p.two.file();
    drop(p.two);
    let two = p.ada.open(&file);
    assert_eq!(two.extension("glow", "index.js"), "// two");
    same(&p.one, &two);
    assert!(matches!(two.try_pull(&Answers::default()), Pulled::Nothing));
    assert!(matches!(two.try_push(&Answers::default(), None), Pushed::Nothing));
}

/// Linked from another Mac of the same person's: this one follows with its
/// next pull, all of it or nothing.
#[test]
fn a_link_made_elsewhere_changes_the_library_with_the_pull_or_not_at_all() {
    let world = World::start();
    let sam = MacAt::new(&world, &world.person("Sam", Some("aero")));
    let bo = MacAt::new(&world, &world.person("Bo", None));
    let studio = team(&world, &sam, &[&bo]);
    sam.extension("glow", &[("index.js", "// one\n\n\n\n// two\n")]);
    let made = project("show", &[layer("a", Some("glow.look"))]);
    let mut one = sam.open(&sam.file("show.pmv", &made));
    join_team(&one, &studio, &[]);
    let two = bo.receive(&studio, "show");
    let own = {
        let registry = Registry::read(&sam.profile()).unwrap();
        registry.find(&sam.profile().join("extensions/glow")).unwrap().cloud_id
    };
    let own = ExtensionCloudId::new(own).unwrap();
    let team = one.here.cloud.refs(&one.link()).unwrap().extensions.remove(0).id;
    sam.extension("glow", &[("index.js", "// one\n\n\n\n// two, Sam's\n")]);
    two.change_extension("glow", "index.js", "// one, Bo's\n\n\n\n// two\n");
    assert!(Hand::of(&two).renames("a", "Bo's"));
    two.push();
    assert!(Hand::of(&one).renames("a", "Sam's"));

    let cloud = sam.cloud();
    let home = Registry::read(&sam.profile()).unwrap().home(own.as_str()).and_then(Uuid::new).unwrap();
    let pair = pm_cloud_client::person::Pair { workspace_id: home, id: own.clone(), other_workspace_id: studio.clone(), other_id: team.clone() };
    let readers = cloud.link_readers(&pair).unwrap().shown();
    let action = Action::KeepTogether { pair: pair.clone(), readers: readers.clone() };
    let yes = sam.person(&cloud).yes(&action, "keep them together").unwrap();
    cloud.keep_together(&pair, &readers, yes).unwrap();

    let before = sam.library("glow", "index.js");
    let Pulled::Ask(asked) = one.try_pull(&Answers::default()) else { panic!("no question") };
    let Question::Conflicts(conflicts) = asked.question else { panic!("{asked:?}") };
    assert_eq!((conflicts.project.len(), conflicts.extensions.len()), (1, 0));
    assert_eq!(sam.library("glow", "index.js"), before, "nothing was pulled");
    assert_eq!(one.extension("glow", "index.js"), "// one\n\n\n\n// two\n");

    // Quits at every step of the rest of it.
    let mut answers = Answers::default();
    answers.project.insert(conflicts.project[0].id.clone(), pm_kernel::project_merge::Choice::Theirs);
    let file = one.file();
    for at in 1..STEPS {
        let done = run(&mut one, What::Quit, at, None, |_| false, |shared| {
            shared.pull(Pull { answers: &answers })
        });
        let ready = one.history().pull_waiting();
        let now = sam.library("glow", "index.js");
        let whole = "// one, Bo's\n\n\n\n// two, Sam's\n";
        assert!(now == before || (now == whole && (ready || done.done.is_some())), "{}: {now}", done.at());
        drop(one);
        one = sam.open(&file);
        if done.done.is_some() || ready {
            break;
        }
    }
    one.try_pull(&answers);
    assert_eq!(names(&one.project())["a"], "Bo's");
    assert_eq!(sam.library("glow", "index.js"), "// one, Bo's\n\n\n\n// two, Sam's\n");
    one.push();
    two.pull();
    assert_eq!(two.extension("glow", "index.js"), "// one, Bo's\n\n\n\n// two, Sam's\n");
}
