//! An update from its feed to its place, against a server on this computer
//! and with a key made here.
#![cfg(target_os = "linux")]
use base64::{Engine as _, engine::general_purpose::STANDARD};
use ed25519_dalek::{Signer as _, SigningKey, VerifyingKey};
use pm_updater::{Error, feed, fetch, folder::{Fixed, Folder}, number, package};
use std::{
    fs,
    io::{BufRead as _, BufReader, Write as _},
    net::TcpListener,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, atomic::AtomicBool},
};

const GO: AtomicBool = AtomicBool::new(false);
fn signing() -> SigningKey {
    SigningKey::from_bytes(&[7; 32])
}
fn key() -> VerifyingKey {
    signing().verifying_key()
}
fn sign(bytes: &[u8]) -> String {
    STANDARD.encode(signing().sign(bytes).to_bytes())
}
fn item(version: &str, url: &str, archive: &[u8]) -> String {
    format!(
        "<item><title>Powermove {version}</title><sparkle:version>{version}</sparkle:version>\
         <sparkle:minimumSystemVersion>2.39</sparkle:minimumSystemVersion>\
         <description sparkle:format=\"markdown\"><![CDATA[- **Faster** & <better>]]></description>\
         <enclosure url=\"{url}\" length=\"{}\" type=\"application/octet-stream\" sparkle:edSignature=\"{}\"/></item>",
        archive.len(),
        sign(archive),
    )
}
/// As `sign_update` leaves it.
fn signed(items: &str) -> Vec<u8> {
    let feed = format!(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<rss version=\"2.0\" \
         xmlns:sparkle=\"http://www.andymatuschak.org/xml-namespaces/sparkle\"><channel><title>Powermove</title>\
         {items}</channel></rss>\n"
    );
    let comment =
        format!("<!-- sparkle-signatures:\nedSignature: {}\nlength: {}\n-->\n", sign(feed.as_bytes()), feed.len());
    (feed + &comment).into_bytes()
}

/// A package with `files` besides what it says of itself.
fn archive(version: &str, files: &[(&str, tar::EntryType)]) -> Vec<u8> {
    let mut tar = tar::Builder::new(liblzma::write::XzEncoder::new(vec![], 1));
    let info = format!("{{\"CFBundleShortVersionString\":\"{version}\"}}");
    let mut add = |path: &str, kind, mode, bytes: &[u8]| {
        let mut header = tar::Header::new_gnu();
        // By hand: the crate itself refuses a path that leads out.
        header.as_gnu_mut().unwrap().name[..path.len()].copy_from_slice(path.as_bytes());
        header.set_entry_type(kind);
        if kind == tar::EntryType::Symlink {
            header.set_link_name("/etc").unwrap();
        }
        header.set_mode(mode);
        header.set_size(bytes.len() as u64);
        header.set_cksum();
        tar.append(&header, bytes).unwrap();
    };
    for folder in ["Powermove/", "Powermove/bin/", "Powermove/share/", "Powermove/share/powermove/"] {
        add(folder, tar::EntryType::Directory, 0o755, b"");
    }
    add("Powermove/share/powermove/info.json", tar::EntryType::Regular, 0o644, info.as_bytes());
    add("Powermove/bin/powermove-native", tar::EntryType::Regular, 0o4755, version.as_bytes());
    for (path, kind) in files {
        add(path, *kind, 0o644, b"");
    }
    tar.into_inner().unwrap().finish().unwrap()
}
fn offer(version: &str, archive: &[u8]) -> feed::Offer {
    let feed = signed(&item(version, "https://example.com/a.tar.xz", archive));
    feed::read(&feed, &key(), "2.39").unwrap().unwrap()
}

#[test]
fn a_feed_is_believed_only_as_it_was_signed() {
    let items = [("2.1.0", "a"), ("2.10.0", "b"), ("2.9.0", "c")].map(|(v, url)| item(v, url, b"x")).concat();
    let feed = signed(&items);
    let offer = feed::read(&feed, &key(), "2.39").unwrap().unwrap();
    assert_eq!((offer.version.as_str(), offer.url.as_str(), offer.size), ("2.10.0", "b", 1));
    assert_eq!(offer.notes.as_deref(), Some("- **Faster** & <better>"));
    assert_eq!(offer.title.as_deref(), Some("Powermove 2.10.0"));
    // An older system is offered nothing it can't run.
    assert!(feed::read(&feed, &key(), "2.38").unwrap().is_none());
    assert!(feed::read(&feed, &key(), "2.41").unwrap().is_some());

    let text = String::from_utf8(feed.clone()).unwrap();
    let another = SigningKey::from_bytes(&[8; 32]).verifying_key();
    let refused = |feed: &str, key: &VerifyingKey| matches!(feed::read(feed.as_bytes(), key, "2.39"), Err(Error::Unverified(_)));
    assert!(refused(&text, &another), "another key");
    assert!(refused(&text.replace("2.10.0", "2.11.0"), &key()), "a changed version");
    assert!(refused(&format!("{text}<item/>"), &key()), "something after the signature");
    assert!(refused(text.split("<!-- sparkle").next().unwrap(), &key()), "no signature");
    assert!(refused("", &key()) && refused(&signed("<item>").escape_ascii().to_string(), &key()));
}

#[test]
fn versions_go_by_their_numbers() {
    assert!(number("2.10.0") > number("2.9.9"));
    for wrong in ["2.1", "2.1.0.1", "2.1.x", "", "2..1", "-1.0.0", "2.1.0-beta"] {
        assert!(number(wrong).is_none(), "{wrong}");
    }
}

#[test]
fn only_a_whole_signed_archive_is_unpacked_and_only_into_its_folder() {
    let temp = tempfile::tempdir().unwrap();
    let (file, into) = (temp.path().join("a.tar.xz"), temp.path().join("new"));
    let unpack = |bytes: &[u8], offer: &feed::Offer| {
        fs::write(&file, bytes).unwrap();
        package::unpack(&file, offer, &key(), &into, &GO)
    };
    let good = archive("2.1.0", &[]);
    unpack(&good, &offer("2.1.0", &good)).unwrap();
    assert_eq!(package::version(&into).as_deref(), Some("2.1.0"));
    use std::os::unix::fs::PermissionsExt as _;
    let mode = fs::metadata(into.join("bin/powermove-native")).unwrap().permissions().mode();
    assert_eq!(mode & 0o7777, 0o755, "nothing runs as somebody else");
    fs::remove_dir_all(&into).unwrap();

    let refused = |bytes: &[u8], offer: &feed::Offer, why: &str| {
        assert!(matches!(unpack(bytes, offer), Err(Error::Unverified(_))), "{why}");
        assert!(!into.exists(), "{why}");
    };
    let mut broken = good.clone();
    broken[good.len() / 2] ^= 1;
    refused(&broken, &offer("2.1.0", &good), "a changed byte");
    refused(&good[..good.len() - 1], &offer("2.1.0", &good), "cut short");
    refused(&good, &feed::Offer { signature: offer("2.1.0", b"other").signature, ..offer("2.1.0", &good) }, "another's signature");
    // An older archive, which was signed in its day, under a newer number.
    refused(&good, &offer("2.2.0", &good), "another version");
    use tar::EntryType::{Regular, Symlink};
    for (path, kind) in [
        ("Powermove/../out", Regular),
        ("../out", Regular),
        ("/out", Regular),
        ("out", Regular),
        ("Powermove/./../../out", Regular),
        ("Powermove/link", Symlink),
        ("Powermove/fifo", tar::EntryType::Fifo),
    ] {
        let bytes = archive("2.1.0", &[(path, kind)]);
        refused(&bytes, &offer("2.1.0", &bytes), path);
    }
    assert!(!temp.path().join("out").exists() && !Path::new("/out").exists());
}

/// Answers with `body`, from where it is asked to go on, and cuts the first
/// answer short by `cut` bytes. Returns its address and what it was asked.
fn serve(body: Vec<u8>, mut cut: usize, ranges: bool) -> (String, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}/a.tar.xz", listener.local_addr().unwrap());
    let asked = Arc::new(Mutex::new(vec![]));
    let heard = asked.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let lines = BufReader::new(stream.try_clone().unwrap()).lines().map_while(Result::ok);
            let range = lines.take_while(|line| !line.is_empty()).find_map(|line| {
                line.to_lowercase().strip_prefix("range: bytes=").map(|range| range.trim_end_matches('-').to_owned())
            });
            heard.lock().unwrap().push(range.clone().unwrap_or_default());
            let from = range.filter(|_| ranges).map_or(0, |range| range.parse().unwrap());
            let status = match from {
                0 => "200 OK".to_owned(),
                from => format!("206 Partial Content\r\nContent-Range: bytes {from}-{}/{}", body.len() - 1, body.len()),
            };
            let rest = &body[from..];
            let _ = write!(stream, "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", rest.len());
            let _ = stream.write_all(&rest[..rest.len() - std::mem::take(&mut cut).min(rest.len())]);
        }
    });
    (address, asked)
}

#[test]
fn a_lost_download_goes_on_where_it_stopped() {
    let temp = tempfile::tempdir().unwrap();
    let body: Vec<u8> = (0..300_000u32).map(|n| n as u8).collect();
    for ranges in [true, false] {
        let file = temp.path().join(format!("a-{ranges}"));
        let (url, asked) = serve(body.clone(), 100_000, ranges);
        let get = || fetch::archive(&url, body.len() as u64, &file, &GO, |_| {});
        assert!(matches!(get(), Err(Error::Network(_))));
        assert_eq!(fs::metadata(&file).unwrap().len(), 200_000);
        get().unwrap();
        assert!(fs::read(&file).unwrap() == body);
        assert_eq!(asked.lock().unwrap()[..2], ["".to_owned(), "200000".into()]);
        let times = asked.lock().unwrap().len();
        get().unwrap();
        assert_eq!(asked.lock().unwrap().len(), times, "it is there already");
    }
}
#[test]
fn what_is_longer_or_shorter_than_announced_is_not_kept() {
    let temp = tempfile::tempdir().unwrap();
    let file = temp.path().join("a");
    let (url, _) = serve(vec![1; 5000], 0, true);
    assert!(fetch::archive(&url, 4000, &file, &GO, |_| {}).is_err());
    assert!(fs::metadata(&file).map_or(0, |meta| meta.len()) <= 4000);
    let _ = fs::remove_file(&file);
    assert!(matches!(fetch::archive(&url, 6000, &file, &GO, |_| {}), Err(Error::Unverified(_))));
    assert!(!file.exists());
    assert!(fetch::small(&url, 4000, temp.path(), &GO).is_err());
    assert_eq!(fetch::small(&url, 5000, temp.path(), &GO).unwrap().len(), 5000);
}
#[test]
fn only_https_is_asked_except_on_this_computer() {
    let temp = tempfile::tempdir().unwrap();
    for url in ["http://example.com/a", "http://localhost.example.com/a", "file:///etc/passwd", "ftp://127.0.0.1/a", "a"] {
        assert!(matches!(fetch::small(url, 9, temp.path(), &GO), Err(Error::Unverified(_))), "{url}");
    }
}
#[test]
fn without_room_nothing_is_asked_or_kept() {
    let temp = tempfile::tempdir().unwrap();
    let file = temp.path().join("a");
    fs::write(&file, b"begun").unwrap();
    let (url, asked) = serve(vec![1; 10], 0, true);
    assert!(matches!(fetch::archive(&url, u64::MAX / 2, &file, &GO, |_| {}), Err(Error::Full)));
    assert!(!file.exists() && asked.lock().unwrap().is_empty());
}
#[test]
fn a_cancelled_download_ends() {
    let temp = tempfile::tempdir().unwrap();
    let (url, _) = serve(vec![1; 10], 0, true);
    let stop = AtomicBool::new(true);
    let result = fetch::archive(&url, 10, &temp.path().join("a"), &stop, |_| {});
    assert!(matches!(result, Ok(()) | Err(Error::Cancelled)));
}

/// Something that looks like `version`, unpacked.
fn version(root: &Path, version: &str) -> std::io::Result<()> {
    for folder in ["bin", "lib", "share/powermove"] {
        fs::create_dir_all(root.join(folder))?;
    }
    fs::write(root.join("control"), version)?;
    fs::write(root.join(package::INFO), format!("{{\"CFBundleShortVersionString\":\"{version}\"}}"))
}
fn installed(temp: &Path) -> (PathBuf, Folder) {
    let root = temp.join("Power move");
    version(&root, "2.0.0").unwrap();
    let folder = Folder::at(&root).unwrap();
    (root, folder)
}
fn said(root: &Path) -> String {
    package::version(root).unwrap()
}

#[test]
fn the_new_version_takes_the_place_and_the_old_one_waits_until_it_has_started() {
    let temp = tempfile::tempdir().unwrap();
    let (root, folder) = installed(temp.path());
    let claim = folder.claim().unwrap();
    assert_eq!(claim.waiting("2.0.0"), None);
    assert!(matches!(folder.claim(), Err(Fixed::Busy)), "one at a time");
    claim.prepare(|into| Ok(version(into, "2.1.0")?)).unwrap();
    drop(claim);
    // It waits for the next quit, in another run of the app too.
    let claim = folder.claim().unwrap();
    assert_eq!(claim.waiting("2.0.0").as_deref(), Some("2.1.0"));
    assert_eq!(claim.waiting("2.1.0"), None, "never the same or an older one");
    assert!(!folder.on_trial());
    claim.install().unwrap();
    assert_eq!((said(&root), said(&folder.next())), ("2.1.0".into(), "2.0.0".into()));
    drop(claim);

    let claim = folder.claim().unwrap();
    assert!(folder.on_trial() && folder.next().exists(), "the old one stays until then");
    assert_eq!(claim.waiting("2.1.0"), None);
    folder.started();
    claim.tidy();
    assert!(!folder.on_trial() && !folder.next().exists());
    assert_eq!(said(&root), "2.1.0");
}
#[test]
fn what_an_unpacking_left_half_done_goes() {
    let temp = tempfile::tempdir().unwrap();
    let (root, folder) = installed(temp.path());
    let claim = folder.claim().unwrap();
    let stopped = claim.prepare(|into| {
        version(into, "2.1.0")?;
        Err(Error::Cancelled)
    });
    assert!(stopped.is_err() && claim.waiting("2.0.0").is_none());
    drop(claim);
    drop(folder.claim().unwrap());
    let left: Vec<_> = fs::read_dir(temp.path().join(".Power move-update")).unwrap().flatten().collect();
    assert_eq!(left.len(), 1, "the lock: {left:?}");
    assert_eq!(said(&root), "2.0.0");
}
#[test]
fn a_folder_that_holds_something_else_or_is_not_theirs_stays_as_it_is() {
    use std::os::unix::fs::PermissionsExt as _;
    let temp = tempfile::tempdir().unwrap();
    let (root, folder) = installed(temp.path());
    let claim = folder.claim().unwrap();
    claim.prepare(|into| Ok(version(into, "2.1.0")?)).unwrap();
    fs::write(root.join("My film.pmv"), "").unwrap();
    assert!(claim.install().is_err(), "not even one that came meanwhile is lost");
    drop(claim);
    assert_eq!(folder.claim().unwrap_err(), Fixed::Shared);
    fs::remove_file(root.join("My film.pmv")).unwrap();
    // SAFETY: takes nothing. Root may write everywhere.
    if unsafe { libc::geteuid() } != 0 {
        for path in [temp.path(), &root] {
            fs::set_permissions(path, fs::Permissions::from_mode(0o555)).unwrap();
            assert_eq!(folder.claim().unwrap_err(), Fixed::NotTheirs);
            fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
        }
    }
    assert!(Folder::at(temp.path()).is_none(), "no package");
}
#[test]
fn the_last_app_from_the_folder_installs() {
    use std::process::{Command, Stdio};
    let temp = tempfile::tempdir().unwrap();
    let (root, folder) = installed(temp.path());
    let claim = folder.claim().unwrap();
    for new in ["2.1.0", "2.2.0"] {
        claim.prepare(|into| Ok(version(into, new)?)).unwrap();
    }
    assert_eq!(claim.waiting("2.0.0").as_deref(), Some("2.2.0"), "the newer one took the other's place");
    let app = root.join("bin/powermove-native.bin");
    fs::copy("/bin/sh", &app).unwrap();
    let run = |args: &[&str]| {
        let mut child = Command::new(&app).args(args).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
        // It runs, with its own arguments, once it has said so.
        BufReader::new(child.stdout.take().unwrap()).read_line(&mut String::new()).unwrap();
        child
    };
    let mut other = run(&["-c", "echo; read line"]);
    assert!(claim.install().is_err());
    other.kill().unwrap();
    other.wait().unwrap();
    // Neither an agent's tools nor a job, which ends with its app, hold it up.
    let mut job = run(&["-c", "echo; read line", "--engine-job"]);
    let mut tools = run(&["-c", "echo; read line", "--powermove-mcp"]);
    claim.install().unwrap();
    job.kill().unwrap();
    job.wait().unwrap();
    // The version before isn't thrown away under a program that runs from it.
    folder.started();
    claim.tidy();
    assert!(folder.next().exists());
    tools.kill().unwrap();
    tools.wait().unwrap();
    claim.tidy();
    assert!(!folder.next().exists());
}
