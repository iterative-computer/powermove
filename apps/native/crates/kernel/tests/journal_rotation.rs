//! What a journal keeps when the app or the machine stops anywhere around a
//! new segment: a process killed at every step on the disk, and a machine
//! that loses its power after every step, with and without a full disk and
//! failing syncs. `PM_JOURNAL_ROUNDS` repeats it all (default 1).

mod common;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::{self, BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command as Process, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::ThreadId;
use std::time::Duration;

use common::TempDir;
use pm_kernel::journal::{self, DiskHook, DiskStep, JournalConfig, Recovery};
use pm_kernel::{Call, Caller, Command, Kernel, KernelConfig, OpenSource, Request, WriteBody};
use pm_model::json::{Value, parse, to_canonical_string};

const PROJECT: &str = r##"{
  "id": "P", "name": "Fixture", "compId": "C1", "compName": "Main",
  "w": 200, "h": 100, "fps": 30, "dur": 2, "bg": "#000000", "assets": {},
  "layers": [
    {"id": "layer0", "type": "shape", "name": "w0", "from": 0, "dur": 2, "on": true,
     "p": {"opacity": {"v": 100, "kf": [], "expr": null}}}
  ],
  "comps": {}
}"##;

/// A new segment every this many edits.
const SEGMENT: u64 = 5;

fn rounds() -> u64 {
    std::env::var("PM_JOURNAL_ROUNDS")
        .ok()
        .and_then(|n| n.parse().ok())
        .unwrap_or(1)
}

fn kernel(root: &Path, disk: DiskHook) -> Kernel {
    let mut k = Kernel::new(KernelConfig {
        backup_root: None,
        journal_root: Some(root.to_path_buf()),
        journal: JournalConfig {
            flush_interval: Duration::from_millis(2),
            checkpoint_revisions: SEGMENT,
            disk: Some(disk),
            ..Default::default()
        },
        ..Default::default()
    });
    k.open("P", OpenSource::Untitled(parse(PROJECT).unwrap()))
        .unwrap();
    k.durability_barrier().unwrap();
    k
}

/// Names the layer `w<n>`. Whether the answer came without a warning that
/// the edit is not durable.
fn edit(k: &mut Kernel, n: u64) -> bool {
    let call = Call::Transact {
        label: Some(format!("Rename w{n}")),
        body: WriteBody::Commands(vec![Command::SetLayerName {
            layer_id: "layer0".into(),
            name: format!("w{n}"),
        }]),
        expected_revision: None,
    };
    let handled = k.handle("P", Request::new(Caller::native(), call)).unwrap();
    handled.reply.unwrap().notice.is_none()
}

/// How many edits come back whole, each once and in order, or why none do.
fn recovered(root: &Path) -> Result<u64, String> {
    let r = match journal::recover(&root.join("P"), None, None) {
        Recovery::Recovered(r) => r,
        other => return Err(format!("{other:?}").chars().take(300).collect()),
    };
    let document = to_canonical_string(&r.document.to_value().unwrap());
    let n: u64 = document
        .split_once(r#""name":"w"#)
        .and_then(|(_, rest)| rest.split('"').next()?.parse().ok())
        .ok_or("no layer name")?;
    let steps: Vec<u64> = to_canonical_string(&r.history.snapshot().to_saved())
        .split("Rename w")
        .skip(1)
        .filter_map(|rest| rest.split('"').next()?.parse().ok())
        .collect();
    // An edit is two lines, the change and its undo step: cut between them,
    // the last one comes back without the step.
    let whole = steps.len() as u64;
    if !steps.iter().copied().eq(1..=whole) || !(whole..=whole + 1).contains(&n) {
        return Err(format!("w{n} came back with the steps {steps:?}"));
    }
    Ok(whole)
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Fault {
    None,
    /// Syncs fail for a while.
    Sync,
    /// The disk is full for a while.
    Full,
    /// The disk is full from some point on.
    StaysFull,
}

impl Fault {
    /// Whether `step`, the `at`th, fails.
    fn hits(self, step: DiskStep, at: usize) -> bool {
        let spell = (30..75).contains(&at);
        match self {
            Fault::None => false,
            Fault::Sync => spell && matches!(step, DiskStep::SyncFile | DiskStep::SyncDir),
            // Now and then not even a failed line can be cut off.
            Fault::Full if step == DiskStep::Cut => spell && at % 8 < 4,
            Fault::Full => spell && matches!(step, DiskStep::Create | DiskStep::Write),
            Fault::StaysFull => at >= 30 && matches!(step, DiskStep::Create | DiskStep::Write),
        }
    }
    fn error(self) -> io::Error {
        io::Error::from_raw_os_error(if self == Fault::Sync { 5 } else { 28 })
    }
}

/// Steps on the disk a child is killed at: a few new segments' worth.
const STEPS: usize = 240;
const CHILD: &str = "PM_JOURNAL_ROTATION_CHILD";

/// Edits at full speed and kills itself at one step on the disk.
fn child(plan: &str) {
    let plan: Vec<&str> = plan.splitn(3, ' ').collect();
    let stop: usize = plan[0].parse().unwrap();
    let fault = [Fault::None, Fault::Sync, Fault::Full, Fault::StaysFull]
        [plan[1].parse::<usize>().unwrap()];
    let armed = Arc::new(AtomicBool::new(false));
    let seen = AtomicUsize::new(0);
    let hook = {
        let armed = armed.clone();
        DiskHook(Arc::new(move |step, _, after| {
            if !armed.load(Ordering::Acquire) {
                return Ok(());
            }
            let at = seen.fetch_add(1, Ordering::AcqRel);
            if at == stop {
                // SAFETY: kills this process.
                unsafe { libc::kill(libc::getpid(), libc::SIGKILL) };
            }
            if !after && fault.hits(step, at) {
                return Err(fault.error());
            }
            Ok(())
        }))
    };
    let mut k = kernel(Path::new(plan[2]), hook);
    armed.store(true, Ordering::Release);
    for n in 1..2000 {
        let sure = edit(&mut k, n);
        let mut out = io::stdout().lock();
        writeln!(out, "ACK {n} {sure}").unwrap();
        out.flush().unwrap();
    }
    panic!("step {stop} never came");
}

/// Killed at each of the first steps on the disk, in every thread, while
/// edits go on: every edit answered without a warning comes back, and nothing
/// but a prefix of them, each once.
#[test]
fn a_kill_at_any_step_loses_no_answered_edit() {
    if let Ok(plan) = std::env::var(CHILD) {
        return child(&plan);
    }
    let faults = [Fault::None, Fault::Sync, Fault::Full, Fault::StaysFull];
    let runs: Vec<(Fault, usize)> = (0..rounds())
        .flat_map(|_| faults)
        .flat_map(|fault| (0..STEPS).map(move |stop| (fault, stop)))
        .collect();
    let next = AtomicUsize::new(0);
    let lost: Mutex<Vec<String>> = Mutex::default();
    std::thread::scope(|threads| {
        for _ in 0..4 {
            threads.spawn(|| {
                while let Some(&(fault, stop)) = runs.get(next.fetch_add(1, Ordering::AcqRel)) {
                    let (sure, got) = killed_at(fault, stop);
                    if !got.as_ref().is_ok_and(|n| *n >= sure) {
                        let line = format!("{fault:?}, step {stop}: w{sure} answered, {got:?}");
                        lost.lock().unwrap().push(line);
                    }
                }
            });
        }
    });
    let lost = lost.into_inner().unwrap();
    assert!(
        lost.is_empty(),
        "{} of {}:\n{}",
        lost.len(),
        runs.len(),
        lost.join("\n")
    );
}

/// The last edit a process killed at step `stop` answered without a warning,
/// and what comes back.
fn killed_at(fault: Fault, stop: usize) -> (u64, Result<u64, String>) {
    use std::os::unix::process::ExitStatusExt;
    let dir = TempDir::new("rotation-kill");
    let mut process = Process::new(std::env::current_exe().unwrap())
        .args(["--exact", "a_kill_at_any_step_loses_no_answered_edit"])
        .args(["--nocapture", "--test-threads=1"])
        .env(
            CHILD,
            format!("{stop} {} {}", fault as usize, dir.0.display()),
        )
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let sure = BufReader::new(process.stdout.take().unwrap())
        .lines()
        .map_while(Result::ok)
        .filter_map(|l| l.strip_prefix("ACK ")?.strip_suffix(" true")?.parse().ok())
        .last()
        .unwrap_or(0);
    assert_eq!(process.wait().unwrap().signal(), Some(libc::SIGKILL));
    (sure, recovered(&dir.0))
}

type Files = BTreeMap<String, Vec<u8>>;

/// The session's folder as the machine's memory has it, and as the disk does.
#[derive(Default)]
struct Machine {
    /// The session's folder.
    dir: PathBuf,
    now: Files,
    /// The files removed.
    gone: Files,
    /// What a completed sync of each file covered.
    synced: Files,
    /// The names a completed sync of the folder covered, and when it began.
    names: (usize, BTreeSet<String>),
    clock: usize,
    begun: HashMap<ThreadId, (usize, Files)>,
    /// The edits a sync or a barrier confirmed.
    confirmed: u64,
    /// Segments synced before the one before them was.
    early: Vec<String>,
    seed: u64,
    /// The ends of a file already tried, beside how many others.
    ended: BTreeSet<(String, usize, usize)>,
    /// What a power cut may leave, and the edits that were on the disk.
    left: Vec<(String, Files, u64)>,
}

impl Machine {
    fn random(&mut self, below: usize) -> usize {
        self.seed = (self.seed.wrapping_mul(6364136223846793005)).wrapping_add(1442695040888963407);
        (self.seed >> 33) as usize % below.max(1)
    }

    fn step(&mut self, step: DiskStep, path: &Path, after: bool) {
        self.clock += 1;
        let name = path.file_name().unwrap().to_str().unwrap().to_owned();
        let path = &self.dir.join(&name);
        let me = std::thread::current().id();
        if !after {
            match step {
                // What the file holds now is what its sync covers.
                DiskStep::SyncFile => {
                    let held = std::fs::read(path).ok();
                    // One just removed still has its lines.
                    let held = held.or_else(|| self.gone.get(&name).cloned());
                    let held =
                        held.unwrap_or_else(|| self.now.get(&name).cloned().unwrap_or_default());
                    // A write that failed halfway shows here first.
                    if let Some(now) = self.now.get_mut(&name) {
                        now.clone_from(&held);
                    }
                    self.begun.insert(me, (self.clock, [(name, held)].into()));
                }
                DiskStep::SyncDir => {
                    let held = self.now.keys().map(|n| (n.clone(), Vec::new())).collect();
                    self.begun.insert(me, (self.clock, held));
                }
                DiskStep::Create
                | DiskStep::Write
                | DiskStep::Cut
                | DiskStep::Rename
                | DiskStep::Remove => {}
            }
            return;
        }
        match step {
            DiskStep::Create => {
                self.synced.insert(name.clone(), Vec::new());
                self.now.insert(name, Vec::new());
            }
            DiskStep::Write | DiskStep::Cut => {
                self.now
                    .insert(name, std::fs::read(path).unwrap_or_default());
            }
            DiskStep::SyncFile => {
                let (_, held) = self.begun.remove(&me).unwrap();
                self.synced.extend(held);
                self.in_order(&name);
            }
            DiskStep::SyncDir => {
                let (began, held) = self.begun.remove(&me).unwrap();
                if began > self.names.0 {
                    self.names = (began, held.into_keys().collect());
                }
            }
            DiskStep::Rename => {
                let from = format!("{name}.tmp");
                for files in [&mut self.now, &mut self.synced] {
                    let held = files.remove(&from).unwrap();
                    files.insert(name.clone(), held);
                }
            }
            DiskStep::Remove => {
                if let Some(held) = self.now.remove(&name) {
                    self.gone.insert(name, held);
                }
            }
        }
        self.cut(&format!(
            "after {step:?} {}",
            path.file_name().unwrap().display()
        ));
    }

    /// A segment just synced: the whole one before it is on the disk, or the
    /// checkpoint that stands for it.
    fn in_order(&mut self, segment: &str) {
        let Some(number) = segment.strip_prefix("journal-") else {
            return;
        };
        let checkpoint = format!("checkpoint-{}", number.replace(".log", ".json"));
        let before = (self.now.range(..segment.to_owned()).next_back())
            .filter(|(name, _)| name.starts_with("journal-"));
        if let Some((name, held)) = before
            && self.synced.get(name) != Some(held)
            && self
                .names
                .1
                .range(checkpoint..)
                .all(|n| !n.ends_with(".json"))
        {
            self.early
                .push(format!("{segment} was synced before {name}"));
        }
    }

    /// The power goes now. What was synced is there; of the rest anything may
    /// be: a name made or removed or not, a file's end missing, or there with
    /// a hole before it.
    fn cut(&mut self, when: &str) {
        let empty = Vec::new();
        let held = |files: &Files, name: &String| files.get(name).unwrap_or(&empty).clone();
        let only_synced: Files = (self.names.1.iter())
            .map(|n| (n.clone(), held(&self.synced, n)))
            .collect();
        let on_disk = on_disk(&only_synced).max(self.confirmed);
        self.left.push((
            format!("{when}, only what was synced"),
            only_synced,
            on_disk,
        ));
        // Each journal file ends after any of its lines, all others whole.
        let files = self.now.len();
        for (name, all) in &self.now {
            let sure = held(&self.synced, name).len();
            if !name.starts_with("journal-") || all.len() <= sure {
                continue;
            }
            for end in (sure..all.len()).filter(|&end| end > 0 && all[end - 1] == b'\n') {
                if !self.ended.insert((name.clone(), end, files)) {
                    continue;
                }
                let mut files = self.now.clone();
                files.insert(name.clone(), all[..end].to_vec());
                let when = format!("{when}, {name} ends at {end}");
                self.left.push((when, files, on_disk));
            }
        }
        for _ in 0..4 {
            let names: BTreeSet<String> = (self.names.1.iter().chain(self.now.keys()))
                .cloned()
                .collect();
            let mut files = Files::new();
            for name in names {
                let settled = self.names.1.contains(&name) && self.now.contains_key(&name);
                if !settled && self.random(2) == 0 {
                    continue;
                }
                let sure = held(&self.synced, &name);
                let mut all = held(&self.now, &name);
                if all.len() > sure.len() {
                    let open = all.len() - sure.len();
                    if self.random(2) == 0 {
                        all.truncate(sure.len() + self.random(open + 1));
                    } else {
                        let hole = self.random(open + 1);
                        all[sure.len()..sure.len() + hole].fill(0);
                    }
                } else {
                    all = sure;
                }
                files.insert(name, all);
            }
            self.left
                .push((format!("{when}, some of the rest too"), files, on_disk));
        }
    }
}

/// The last edit that is on the disk with every one before it, read without
/// the kernel: from the newest checkpoint through the lines that follow.
fn on_disk(files: &Files) -> u64 {
    let number = |text: &str, key: &str| -> Option<u64> {
        let rest = text.split_once(key)?.1;
        rest[..rest.find(|c: char| !c.is_ascii_digit())?]
            .parse()
            .ok()
    };
    let checkpoint = files
        .iter()
        .rev()
        .find(|(name, _)| name.starts_with("checkpoint-") && name.ends_with(".json"));
    let meta = |(_, held): (_, &Vec<u8>)| {
        let text = String::from_utf8_lossy(held);
        number(text.lines().next()?, r#""revision":"#)
    };
    let mut at = checkpoint.and_then(meta).unwrap_or(1);
    let mut whole = at;
    for (_, held) in files
        .iter()
        .filter(|(name, _)| name.starts_with("journal-"))
    {
        for line in String::from_utf8_lossy(held).split_inclusive('\n') {
            if !line.ends_with('\n') {
                break;
            }
            if line.contains(r#""t":"rev""#) && number(line, r#""b":"#) == Some(at) {
                at = number(line, r#""r":"#).unwrap();
            } else if line.contains(r#""t":"push""#) {
                whole = at;
            }
        }
    }
    // The project opens at revision 1.
    whole - 1
}

/// The power cut after each step on the disk, in every thread, while edits
/// go on: every edit that was on the disk comes back, and nothing but a
/// prefix of all edits, each once.
#[test]
fn a_power_cut_after_any_step_loses_nothing_that_was_on_the_disk() {
    let mut lost = Vec::new();
    let mut cuts = 0;
    for seed in 1..=4 * rounds() {
        for fault in [Fault::None, Fault::Sync, Fault::Full, Fault::StaysFull] {
            let dir = TempDir::new("rotation-power");
            let machine: Arc<Mutex<Option<Machine>>> = Arc::default();
            let steps = AtomicUsize::new(0);
            let hook = {
                let machine = machine.clone();
                DiskHook(Arc::new(move |step, path, after| {
                    // Some checkpoints take their time.
                    let at = steps.load(Ordering::Acquire) as u64;
                    if !after
                        && step == DiskStep::Create
                        && path.to_string_lossy().ends_with(".doc.tmp")
                    {
                        std::thread::sleep(Duration::from_millis(at * seed % 5 * 8));
                    }
                    let mut guard = machine.lock().unwrap();
                    let Some(machine) = guard.as_mut() else {
                        return Ok(());
                    };
                    if !after && fault.hits(step, steps.fetch_add(2, Ordering::AcqRel)) {
                        return Err(fault.error());
                    }
                    machine.step(step, path, after);
                    drop(guard);
                    // And some syncs.
                    if !after && step == DiskStep::SyncFile && at % 3 == 0 {
                        std::thread::sleep(Duration::from_millis(at * seed % 5 * 8));
                    }
                    Ok(())
                }))
            };
            let mut k = kernel(&dir.0, hook);
            let session: PathBuf = journal::sessions(&dir.0.join("P")).pop().unwrap();
            let start: Files = std::fs::read_dir(&session)
                .unwrap()
                .map(|e| e.unwrap())
                .map(|e| {
                    (
                        e.file_name().into_string().unwrap(),
                        std::fs::read(e.path()).unwrap(),
                    )
                })
                .collect();
            *machine.lock().unwrap() = Some(Machine {
                dir: session.clone(),
                now: start.clone(),
                names: (0, start.keys().cloned().collect()),
                synced: start,
                seed: seed * 977 + fault as u64,
                ..Default::default()
            });
            for n in 1..=7 * SEGMENT + 2 {
                let sure = edit(&mut k, n);
                let pause = machine.lock().unwrap().as_mut().unwrap().random(12);
                let on_disk = match pause {
                    0 => k.durability_barrier().is_ok(),
                    // As Quit Now does, without waiting for checkpoints.
                    1..=3 => k.journal_sync().unwrap().sync().is_ok(),
                    _ => {
                        std::thread::sleep(Duration::from_millis(pause.saturating_sub(7) as u64));
                        false
                    }
                };
                // An edit the full disk had no room for was told so.
                if on_disk && sure {
                    machine.lock().unwrap().as_mut().unwrap().confirmed = n;
                }
            }
            let machine = machine.lock().unwrap().take().unwrap();
            drop(k);
            lost.extend(
                machine
                    .early
                    .iter()
                    .map(|e| format!("{fault:?} {seed}: {e}")),
            );
            for (when, files, on_disk) in machine.left {
                let dir = TempDir::new("rotation-left");
                let left = dir.0.join("P").join(session.file_name().unwrap());
                std::fs::create_dir_all(&left).unwrap();
                for (name, held) in files {
                    std::fs::write(left.join(name), held).unwrap();
                }
                cuts += 1;
                match recovered(&dir.0) {
                    Ok(n) if n >= on_disk => {}
                    got => lost.push(format!(
                        "{fault:?} {seed}, {when}: w{on_disk} on the disk, {got:?}"
                    )),
                }
            }
        }
    }
    assert!(
        lost.is_empty(),
        "{} of {cuts}:\n{}",
        lost.len(),
        lost.join("\n")
    );
    eprintln!("{cuts} power cuts");
}

/// A disk that stands still: edits go on into one new segment without it,
/// and wait at the next, rather than run ahead of it further and further.
#[test]
fn edits_run_ahead_of_the_disk_by_one_segment_at_most() {
    let dir = TempDir::new("rotation-behind");
    let still = Arc::new(Mutex::new(()));
    let (answered, answers) = mpsc::channel();
    let (go, gone) = mpsc::channel::<()>();
    let edits = {
        let (still, root) = (still.clone(), dir.0.clone());
        std::thread::spawn(move || {
            let hook = DiskHook(Arc::new(move |step, _, after| {
                if !after && matches!(step, DiskStep::SyncFile | DiskStep::SyncDir) {
                    drop(still.lock().unwrap());
                }
                Ok(())
            }));
            let mut k = kernel(&root, hook);
            answered.send(0).unwrap();
            gone.recv().unwrap();
            for n in 1..=2 * SEGMENT {
                assert!(edit(&mut k, n));
                answered.send(n).unwrap();
            }
        })
    };
    let wait = Duration::from_secs(10);
    assert_eq!(answers.recv_timeout(wait), Ok(0));
    let held = still.lock().unwrap();
    go.send(()).unwrap();
    for n in 1..2 * SEGMENT {
        assert_eq!(answers.recv_timeout(wait), Ok(n), "waited for the disk");
    }
    let early = answers.recv_timeout(Duration::from_millis(300));
    assert!(early.is_err(), "ran ahead of the disk: {early:?}");
    drop(held);
    assert_eq!(answers.recv_timeout(wait), Ok(2 * SEGMENT));
    edits.join().unwrap();
    assert_eq!(recovered(&dir.0), Ok(2 * SEGMENT));
}
