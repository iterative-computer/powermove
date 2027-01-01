//! The videos sent to watchers, as files on this Mac: each under its hash in
//! the profile (`caches/review-videos`), limited in size, and never what is
//! open. One this Mac made is there from the start; any other is fetched.
use pm_cloud_client::{Cloud, Error, wire::{Sha256, Uuid, reviews::VideoFile}};
use sha2::{Digest as _, Sha256 as Hash};
use std::{
    collections::HashMap,
    fs,
    io::{Read as _, Write as _},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard},
    time::SystemTime,
};

/// What they may take together.
const LIMIT: u64 = 8 << 30;
/// Asked for at once.
const STRETCH: u64 = 8 << 20;

pub(super) fn folder(profile: &Path) -> PathBuf {
    profile.join("caches").join("review-videos")
}
/// Where the video of this hash is kept, whether or not it is there. Whoever
/// makes one moves it here whole and then calls [`make_room`].
pub fn path(profile: &Path, sha256: &Sha256) -> PathBuf {
    folder(profile).join(format!("{sha256}.mp4"))
}
pub fn has(profile: &Path, sha256: &Sha256) -> bool {
    path(profile, sha256).is_file()
}

/// Those that play or are kept ready, each as often as it is held.
static OPEN: Mutex<Option<HashMap<PathBuf, usize>>> = Mutex::new(None);
fn open() -> MutexGuard<'static, Option<HashMap<PathBuf, usize>>> {
    OPEN.lock().unwrap_or_else(|e| e.into_inner())
}
/// A file that stays while this is held.
#[derive(Debug)]
pub struct Held(PathBuf);
impl Held {
    pub fn path(&self) -> &Path {
        &self.0
    }
}
impl Drop for Held {
    fn drop(&mut self) {
        let mut open = open();
        let all = open.get_or_insert_default();
        match all.get_mut(&self.0) {
            Some(n) if *n > 1 => *n -= 1,
            _ => drop(all.remove(&self.0)),
        }
    }
}
/// The video, if this Mac has it; it counts as looked at now.
pub fn hold(profile: &Path, sha256: &Sha256) -> Option<Held> {
    let path = path(profile, sha256);
    // Held before it is looked for, so that nothing removes it in between.
    *open().get_or_insert_default().entry(path.clone()).or_default() += 1;
    let held = Held(path);
    let file = fs::File::open(&held.0).ok().filter(|file| file.metadata().is_ok_and(|about| about.is_file()))?;
    let _ = file.set_modified(SystemTime::now());
    Some(held)
}

/// A video of this Mac's own for the debug screens, as if it had been sent.
#[cfg(debug_assertions)]
pub(super) fn own(profile: &Path, film: &Path) -> Option<(String, u64)> {
    let sha = hash(film).ok()?;
    let to = folder(profile).join(format!("{sha}.mp4"));
    fs::create_dir_all(folder(profile)).ok()?;
    if !to.is_file() {
        fs::copy(film, &to).ok()?;
    }
    Some((sha, fs::metadata(&to).ok()?.len()))
}
#[cfg(test)]
pub(super) fn held(file: PathBuf) -> Held {
    Held(file)
}

/// Fetches the video from the cloud, going on from where it was cut short.
/// `watch` hears how many bytes are there and says whether to go on.
pub fn fetch(cloud: &Cloud, profile: &Path, (review, video): (&Uuid, &Uuid), file: &VideoFile, watch: &mut dyn FnMut(u64) -> bool) -> Result<(), Error> {
    if has(profile, &file.sha256) {
        return Ok(());
    }
    // One at a time for each of them: two windows may ask for the same.
    static FETCHES: Mutex<Option<HashMap<Sha256, Arc<Mutex<()>>>>> = Mutex::new(None);
    let one = FETCHES.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_default().entry(file.sha256.clone()).or_default().clone();
    let _one = one.lock().unwrap_or_else(|e| e.into_inner());
    if has(profile, &file.sha256) {
        return Ok(());
    }
    let here = |e: std::io::Error| Error::Here(e.to_string());
    let whole = path(profile, &file.sha256);
    let part = whole.with_extension("part");
    fs::create_dir_all(folder(profile)).map_err(here)?;
    let mut to = fs::File::options().create(true).append(true).read(true).open(&part).map_err(here)?;
    let mut at = to.metadata().map_err(here)?.len();
    if at > file.size {
        to.set_len(0).map_err(here)?;
        at = 0;
    }
    let mut link = cloud.video_file(review, video)?;
    let mut again = 0;
    while at < file.size {
        let length = STRETCH.min(file.size - at);
        match cloud.download(&link.url, at, length, &mut |moved| watch(at + moved.received)) {
            Ok(bytes) => {
                to.write_all(&bytes).map_err(here)?;
                at += length;
                again = 0;
            }
            // Its address is good for a while only.
            Err(Error::Refused(r)) if matches!(r.status, 403 | 404 | 410) && again == 0 => {
                again = 1;
                link = cloud.video_file(review, video)?;
            }
            Err(e) if e.passes() && again < 3 => {
                std::thread::sleep(std::time::Duration::from_millis(400 << again));
                again += 1;
            }
            Err(e) => return Err(e),
        }
    }
    to.sync_all().map_err(here)?;
    if hash(&part).map_err(here)? != file.sha256.as_str() {
        fs::remove_file(&part).map_err(here)?;
        return Err(Error::Unexpected);
    }
    fs::rename(&part, &whole).map_err(here)?;
    make_room(profile);
    Ok(())
}
fn hash(file: &Path) -> std::io::Result<String> {
    let (mut file, mut hash, mut buffer) = (fs::File::open(file)?, Hash::new(), vec![0; 1 << 20]);
    loop {
        match file.read(&mut buffer)? {
            0 => return Ok(hash.finalize().iter().map(|byte| format!("{byte:02x}")).collect()),
            n => hash.update(&buffer[..n]),
        }
    }
}
/// Removes those nobody looked at for longest, once they take too much. What
/// is held stays, and so does the newest.
pub fn make_room(profile: &Path) {
    room(&folder(profile), LIMIT);
}
fn room(folder: &Path, limit: u64) {
    let Ok(files) = fs::read_dir(folder) else { return };
    let mut files: Vec<_> = files
        .filter_map(|file| {
            let (file, about) = (file.as_ref().ok()?.path(), file.as_ref().ok()?.metadata().ok()?);
            Some((about.modified().ok()?, about.len(), file))
        })
        .collect();
    files.sort();
    files.pop();
    let mut all: u64 = fs::read_dir(folder).into_iter().flatten().flatten().filter_map(|file| Some(file.metadata().ok()?.len())).sum();
    let mut open = open();
    let open = open.get_or_insert_default();
    for (_, size, file) in files {
        if all <= limit {
            break;
        }
        if !open.contains_key(&file) && fs::remove_file(&file).is_ok() {
            all -= size;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pm_cloud_client::{Failed, Moved, Reply, Request, Transport};
    use std::sync::{Arc, atomic::{AtomicUsize, Ordering}};

    /// A cloud with one video, whose line drops at the `cut`th stretch.
    struct One {
        bytes: Vec<u8>,
        asked: AtomicUsize,
        cut: usize,
    }
    impl Transport for One {
        fn send(&self, request: Request, _: &mut dyn FnMut(Moved) -> bool) -> Result<Reply, Failed> {
            if request.path.ends_with("/file") {
                let body = br#"{"url":"/file/one","expiresAt":"2026-12-31T00:00:00.000Z"}"#.to_vec();
                return Ok(Reply { status: 200, body, ..Reply::default() });
            }
            if self.asked.fetch_add(1, Ordering::Relaxed) == self.cut {
                return Ok(Reply { status: 403, body: b"{}".to_vec(), ..Reply::default() });
            }
            let range = request.headers.iter().find(|(name, _)| *name == "Range").unwrap().1.clone();
            let (from, to) = range.trim_start_matches("bytes=").split_once('-').unwrap();
            let (from, to): (usize, usize) = (from.parse().unwrap(), to.parse().unwrap());
            Ok(Reply { status: 206, body: self.bytes[from..=to].to_vec(), ..Reply::default() })
        }
    }
    fn uuid(n: u8) -> Uuid {
        Uuid::new(format!("00000000-0000-4000-8000-0000000000{n:02}")).unwrap()
    }
    fn sha(bytes: &[u8]) -> Sha256 {
        Sha256::new(Hash::digest(bytes).iter().map(|b| format!("{b:02x}")).collect::<String>()).unwrap()
    }
    #[test]
    fn a_video_goes_on_from_where_it_was_and_is_what_it_says() {
        let profile = tempfile::tempdir().unwrap();
        let bytes: Vec<u8> = (0..STRETCH as usize * 2 + 77).map(|n| (n * 7 % 251) as u8).collect();
        let file = VideoFile { sha256: sha(&bytes), size: bytes.len() as u64 };
        let one = Arc::new(One { bytes: bytes.clone(), asked: 0.into(), cut: 1 });
        let cloud = Cloud::new(one.clone());
        let ids = (&uuid(1), &uuid(2));
        // Begun before a quit.
        fs::create_dir_all(folder(profile.path())).unwrap();
        fs::write(path(profile.path(), &file.sha256).with_extension("part"), &bytes[..1000]).unwrap();
        fetch(&cloud, profile.path(), ids, &file, &mut |_| true).unwrap();
        assert_eq!(fs::read(path(profile.path(), &file.sha256)).unwrap(), bytes);
        let asked = one.asked.load(Ordering::Relaxed);
        fetch(&cloud, profile.path(), ids, &file, &mut |_| true).unwrap();
        assert_eq!(one.asked.load(Ordering::Relaxed), asked, "it is here");
        // Not what the link says it is: nothing is kept.
        let other = VideoFile { sha256: sha(b"other"), size: file.size };
        assert_eq!(fetch(&cloud, profile.path(), ids, &other, &mut |_| true).unwrap_err(), Error::Unexpected);
        assert!(!has(profile.path(), &other.sha256));
        assert_eq!(fs::read_dir(folder(profile.path())).unwrap().count(), 1);
    }
    #[test]
    fn what_is_open_is_never_removed() {
        let profile = tempfile::tempdir().unwrap();
        fs::create_dir_all(folder(profile.path())).unwrap();
        let shas: Vec<_> = (0..4u8).map(|n| sha(&[n])).collect();
        for (n, sha) in shas.iter().enumerate() {
            let file = path(profile.path(), sha);
            fs::write(&file, [0; 100]).unwrap();
            let at = SystemTime::now() - std::time::Duration::from_secs(1000 - n as u64);
            fs::File::open(file).unwrap().set_modified(at).unwrap();
        }
        let held = hold(profile.path(), &shas[0]).unwrap();
        let twice = hold(profile.path(), &shas[0]).unwrap();
        drop(twice);
        // It was just looked at, so it is the newest: another one is, too.
        fs::File::open(path(profile.path(), &shas[3])).unwrap().set_modified(SystemTime::now()).unwrap();
        room(&folder(profile.path()), 150);
        let left: Vec<_> = shas.iter().map(|sha| has(profile.path(), sha)).collect();
        assert_eq!(left, [true, false, false, true]);
        drop(held);
        room(&folder(profile.path()), 150);
        assert!(!has(profile.path(), &shas[0]));
        assert!(hold(profile.path(), &shas[1]).is_none());
    }
}
