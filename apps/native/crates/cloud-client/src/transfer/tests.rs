use super::*;
use crate::{Failed, Reply, Request, Transport};
use serde_json::{Value, json};

const PROJECT: &str = "11111111-1111-4111-8111-111111111111";
const UPLOAD: &str = "22222222-2222-4222-8222-222222222222";
const PART: u64 = 9 << 20;

/// Just enough of the cloud for files to go through.
#[derive(Default)]
struct Fake(Mutex<Held>);
#[derive(Default)]
struct Held {
    files: HashMap<String, Vec<u8>>,
    parts: HashMap<u32, Vec<u8>>,
    asked: Vec<String>,
    /// Requests refused with a 429 before one is let through.
    busy: u32,
    /// Answers with bytes that aren't the file's, this many times.
    wrong: u32,
    /// The connection is gone after this many more requests.
    cut_after: Option<u32>,
    expired: bool,
}
fn sha(bytes: &[u8]) -> Sha256 {
    let mut hasher = sha2::Sha256::new();
    hasher.update(bytes);
    Sha256::new(hex(hasher)).unwrap()
}
impl Fake {
    fn held(&self) -> MutexGuard<'_, Held> {
        self.0.lock().unwrap()
    }
    fn asked(&self, what: &str) -> usize {
        self.held().asked.iter().filter(|a| a.contains(what)).count()
    }
}
impl Transport for Fake {
    fn send(&self, r: Request, watch: &mut dyn FnMut(Moved) -> bool) -> std::result::Result<Reply, Failed> {
        let mut held = self.held();
        if let Some(left) = &mut held.cut_after {
            if *left == 0 {
                drop(held);
                return Err(if watch(Moved::default()) { Failed::Offline } else { Failed::Stopped });
            }
            *left -= 1;
        }
        held.asked.push(format!("{} {}", r.method, r.path));
        let reply = |status, body: Vec<u8>| Ok(Reply { status, retry_after: Some(0), body });
        let said = |value: Value| reply(200, value.to_string().into_bytes());
        if held.busy > 0 {
            held.busy -= 1;
            return reply(429, br#"{"error":{"code":"rate_limited"}}"#.to_vec());
        }
        let body: Value = serde_json::from_slice(&r.body.bytes).unwrap_or_default();
        if let Some(sha) = r.path.strip_prefix("/v2/file/") {
            if std::mem::take(&mut held.expired) {
                return reply(404, vec![]);
            }
            let range = &r.headers[0].1["bytes=".len()..];
            let (from, to) = range.split_once('-').unwrap();
            let (from, to): (usize, usize) = (from.parse().unwrap(), to.parse().unwrap());
            let mut bytes = held.files[sha][from..=to].to_vec();
            if held.wrong > 0 {
                held.wrong -= 1;
                bytes[0] ^= 1;
            }
            return reply(206, bytes);
        }
        let path = r.path.strip_prefix(&format!("/v2/projects/{PROJECT}/")).unwrap();
        if path == "uploads" {
            let size = body["size"].as_u64().unwrap();
            let mut parts: Vec<_> = held.parts.keys().copied().collect();
            parts.sort();
            return said(json!({"state":"open","id":UPLOAD,"partBytes":PART,"partCount":size.div_ceil(PART),
                "parts":parts,"expiresAt":"2030-01-01T00:00:00.000Z"}));
        }
        if let Some(part) = path.strip_prefix(&format!("uploads/{UPLOAD}/parts/")) {
            watch(Moved { sent: r.body.bytes.len() as u64, received: 0 });
            held.parts.insert(part.parse().unwrap(), r.body.bytes);
            return reply(204, vec![]);
        }
        if path == format!("uploads/{UPLOAD}/finish") {
            let mut parts: Vec<_> = held.parts.drain().collect();
            parts.sort();
            let whole = parts.into_iter().flat_map(|p| p.1).collect::<Vec<_>>();
            held.files.insert(sha(&whole).to_string(), whole);
            return said(json!({"state":"stored"}));
        }
        if r.method == "DELETE" {
            held.parts.clear();
            return reply(204, vec![]);
        }
        if path == "media" {
            // Each part's bytes are between its blank line and the boundary.
            let text = String::from_utf8_lossy(&r.body.bytes).into_owned();
            let boundary = text.lines().next().unwrap().to_owned();
            let mut stored = vec![];
            for part in text.split(&boundary).filter_map(|p| p.split_once("\r\n\r\n")) {
                let bytes = part.1.trim_end_matches("\r\n").as_bytes().to_vec();
                stored.push(sha(&bytes).to_string());
                held.files.insert(sha(&bytes).to_string(), bytes);
            }
            return said(json!({"stored":stored,"rejected":[]}));
        }
        assert_eq!(path, "downloads");
        let media: Vec<_> = body["media"].as_array().unwrap().iter().map(|sha| {
            match held.files.get(sha.as_str().unwrap()) {
                Some(bytes) => json!({"state":"stored","sha256":sha,"kind":"original","size":bytes.len(),
                    "url":format!("/v2/file/{}", sha.as_str().unwrap()),"expiresAt":"2030-01-01T00:00:00.000Z"}),
                None => json!({"state":"unknown","sha256":sha}),
            }
        }).collect();
        said(json!({ "media": media }))
    }
}
struct Setup {
    fake: Arc<Fake>,
    cloud: Cloud,
    project: Uuid,
    folder: tempfile::TempDir,
}
fn setup() -> Setup {
    let fake = Arc::new(Fake::default());
    Setup {
        cloud: Cloud::new(fake.clone()),
        fake,
        project: Uuid::new(PROJECT).unwrap(),
        folder: tempfile::tempdir().unwrap(),
    }
}
fn big() -> Vec<u8> {
    (0..(PART * 2 + 1234) as u32).map(|n| (n.wrapping_mul(2_654_435_761) >> 24) as u8).collect()
}
impl Setup {
    fn file(&self, name: &str, bytes: &[u8]) -> Outgoing {
        let path = self.folder.path().join(name);
        fs::write(&path, bytes).unwrap();
        Outgoing {
            sha256: sha(bytes),
            size: bytes.len() as u64,
            name: name.into(),
            source: Source::File(path),
        }
    }
    fn send(&self, files: &[Outgoing], transfer: &Transfer) -> Result<()> {
        send_files(&self.cloud, &self.project, files, transfer)
    }
    fn want(&self, sha256: &Sha256) -> Wanted {
        Wanted {
            sha256: sha256.clone(),
            name: "clip.mov".into(),
            size: None,
        }
    }
    fn fetch(&self, wanted: &[Wanted], transfer: &Transfer) -> Result<Vec<Fetched>> {
        let into = self.folder.path().join("in");
        fetch_files(&self.cloud, &self.project, wanted, &into, &|_| None, &|_| None, transfer)
    }
}

#[test]
fn files_of_every_size_arrive_as_they_are() {
    let s = setup();
    s.fake.held().busy = 2;
    let mut files: Vec<_> = (0..700).map(|n| s.file(&format!("{n}.txt"), format!("file {n}").as_bytes())).collect();
    files.push(s.file("big.mov", &big()));
    let transfer = Transfer::default();
    s.send(&files, &transfer).unwrap();
    assert_eq!(s.fake.held().busy, 0);
    assert!((2..=4).contains(&s.fake.asked("/media")), "two batches, and what was refused");
    let progress = transfer.progress();
    assert_eq!((progress.done(), progress.files.len()), (progress.total(), 701));
    // And back, on another Mac.
    let wanted: Vec<_> = files.iter().map(|f| s.want(&f.sha256)).collect();
    let transfer = Transfer::default();
    for (file, got) in files.iter().zip(s.fetch(&wanted, &transfer).unwrap()) {
        let Fetched::Here(path) = got else { panic!("{got:?}") };
        assert_eq!(sha(&fs::read(path).unwrap()), file.sha256);
    }
    let progress = transfer.progress();
    assert_eq!(progress.done(), progress.total());
    // One this project never had isn't found by its hash.
    assert_eq!(s.fetch(&[s.want(&sha(b"other"))], &Transfer::default()).unwrap(), [Fetched::NotShared]);
}
#[test]
fn small_files_count_as_they_go_up() {
    let transfer = Transfer::default();
    let file = |size| FileProgress { sha256: sha(b"x"), name: "x".into(), size, done: 0 };
    transfer.show(vec![file(10), file(7), file(20)]);
    let done = || transfer.progress().files.iter().map(|f| f.done).collect::<Vec<_>>();
    let cut: Result<()> = transfer.move_bytes(&[(0, 10), (2, 20)], |m| m.sent, |watch| {
        for (sent, shown) in [(4, [4, 0, 0]), (15, [10, 0, 5]), (99, [10, 0, 20])] {
            watch(Moved { sent, received: 0 });
            assert_eq!(done(), shown);
        }
        Err(Error::Unexpected)
    });
    assert_eq!((cut, done()), (Err(Error::Unexpected), vec![0, 0, 0]));
    transfer.move_bytes(&[(0, 10), (2, 20)], |m| m.sent, |_| Ok(())).unwrap();
    assert_eq!(done(), [10, 0, 20]);
}
#[test]
fn a_panic_in_one_worker_ends_the_others_too() {
    let done = catch_unwind(|| {
        work(&Transfer::default(), (0..20).collect(), |n| {
            if n == 5 {
                resume_unwind(Box::new("fell over"));
            }
            Ok(vec![])
        })
    });
    assert_eq!(done.unwrap_err().downcast_ref(), Some(&"fell over"));
}
#[test]
fn an_upload_cut_short_goes_on_where_it_was_and_a_changed_file_is_noticed() {
    let s = setup();
    let file = s.file("big.mov", &big());
    s.fake.held().cut_after = Some(2);
    let transfer = Transfer::default();
    let stop = transfer.clone();
    let stopped = std::thread::scope(|scope| {
        let sending = scope.spawn(|| s.send(std::slice::from_ref(&file), &transfer));
        // Until the first part is there and the connection is gone.
        while s.fake.held().cut_after != Some(0) {
            std::thread::sleep(Duration::from_millis(5));
        }
        stop.cancel();
        sending.join().unwrap()
    });
    assert_eq!(stopped, Err(Error::Stopped));
    assert_eq!(s.fake.held().parts.len(), 1);
    s.fake.held().cut_after = None;
    s.send(std::slice::from_ref(&file), &Transfer::default()).unwrap();
    assert_eq!(s.fake.asked("/parts/"), 3, "each part once");
    // Other bytes of the same length since the project was saved.
    let mut other = big();
    other[0] ^= 1;
    fs::write(s.folder.path().join("big.mov"), other).unwrap();
    let changed = s.send(std::slice::from_ref(&file), &Transfer::default());
    let is = |e: Result<()>, problem| assert!(matches!(e, Err(Error::File(f)) if f.problem == problem));
    is(changed, Problem::Changed);
    assert!(s.fake.held().parts.is_empty(), "nothing is left of it");
    fs::remove_file(s.folder.path().join("big.mov")).unwrap();
    is(s.send(&[file], &Transfer::default()), Problem::Missing);
}
#[test]
fn a_download_cut_short_goes_on_and_damaged_bytes_never_arrive() {
    let s = setup();
    let bytes = big();
    let wanted = [s.want(&sha(&bytes))];
    s.fake.held().files.insert(sha(&bytes).to_string(), bytes.clone());
    // The address and one stretch, then nothing.
    s.fake.held().cut_after = Some(2);
    let transfer = Transfer::default();
    let stop = transfer.clone();
    std::thread::scope(|scope| {
        let fetching = scope.spawn(|| s.fetch(&wanted, &transfer));
        std::thread::sleep(Duration::from_millis(100));
        stop.cancel();
        assert_eq!(fetching.join().unwrap(), Err(Error::Stopped));
    });
    s.fake.held().cut_after = None;
    s.fake.held().expired = true;
    let whole = s.folder.path().join("in").join(sha(&bytes).as_str());
    assert!(!whole.exists());
    assert_eq!(s.fetch(&wanted, &Transfer::default()).unwrap(), [Fetched::Here(whole.clone())]);
    assert_eq!(fs::read(&whole).unwrap(), bytes);
    // Three stretches, one of them asked for twice (its address had expired).
    assert_eq!(s.fake.asked("/v2/file/"), 4);
    // Wrong once: fetched again. Wrong always: refused, and nothing is kept.
    fs::remove_file(&whole).unwrap();
    s.fake.held().wrong = 1;
    s.fetch(&wanted, &Transfer::default()).unwrap();
    assert_eq!(fs::read(&whole).unwrap(), bytes);
    fs::remove_file(&whole).unwrap();
    s.fake.held().wrong = 99;
    assert_eq!(s.fetch(&wanted, &Transfer::default()), Err(Error::Unexpected));
    assert_eq!(fs::read_dir(s.folder.path().join("in")).unwrap().count(), 0);
}
#[test]
fn a_pause_holds_everything_until_it_ends() {
    let s = setup();
    let file = s.file("a.txt", b"a");
    let transfer = Transfer::default();
    transfer.pause();
    std::thread::scope(|scope| {
        let sending = scope.spawn(|| s.send(std::slice::from_ref(&file), &transfer));
        std::thread::sleep(Duration::from_millis(60));
        assert_eq!(s.fake.held().asked.len(), 0);
        transfer.resume();
        sending.join().unwrap().unwrap();
    });
    assert_eq!(s.fake.asked("/media"), 1);
}
#[test]
fn one_that_cannot_reach_the_cloud_says_so_while_it_tries_again() {
    let s = setup();
    let file = s.file("a.txt", b"a");
    s.fake.held().cut_after = Some(0);
    let transfer = Transfer::default();
    std::thread::scope(|scope| {
        let sending = scope.spawn(|| s.send(std::slice::from_ref(&file), &transfer));
        while !transfer.progress().unreached {
            std::thread::sleep(Duration::from_millis(5));
        }
        s.fake.held().cut_after = None;
        sending.join().unwrap().unwrap();
    });
    assert!(!transfer.progress().unreached);
}
