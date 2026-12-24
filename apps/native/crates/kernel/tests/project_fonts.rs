//! The fonts a project carries, as its file and the library hold them. What
//! a project uses is the application's to say; here a stand-in says it.
mod common;
use common::TempDir;
use pm_kernel::project_fonts::*;
use pm_kernel::{persistence::DiskFormat, session::*, *};
use pm_model::{Document, Value, json::parse};
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, Mutex};

/// Says the project uses `now` (font files, by hash), or cannot say.
#[derive(Default)]
struct Fonts {
    now: Mutex<Option<BTreeMap<String, Vec<u8>>>>,
    opened: Mutex<Vec<(Option<String>, Vec<Option<Vec<u8>>>)>>,
}
impl Fonts {
    fn uses(&self, files: &[&[u8]]) -> Vec<String> {
        let files: BTreeMap<_, _> = (files.iter())
            .map(|f| (pm_text::project_fonts::sha256_hex(f), f.to_vec()))
            .collect();
        let hashes = files.keys().cloned().collect();
        *self.now.lock().unwrap() = Some(files);
        hashes
    }
}
impl ProjectFonts for Fonts {
    fn opened(&self, _: u64, member: Option<&Value>, file: &dyn Fn(&str) -> Option<Vec<u8>>) {
        let member = member.map(pm_model::json::to_canonical_string);
        let read = (member.iter())
            .flat_map(|m| m.split('"'))
            .filter(|s| pm_text::project_fonts::is_sha256(s))
            .map(file)
            .collect();
        self.opened.lock().unwrap().push((member, read));
    }
    fn carried(&self, _: u64, _: &Arc<Document>, _: bool) -> Option<CarriedFonts> {
        let now = self.now.lock().unwrap().clone()?;
        let hashes: Vec<String> = now.keys().map(|h| format!("\"{h}\"")).collect();
        Some(CarriedFonts {
            member: (!now.is_empty())
                .then(|| parse(&format!("{{\"fonts\":[{}]}}", hashes.join(","))).unwrap()),
            files: now.into_iter().map(|(h, b)| (h, b.into())).collect(),
            lock: None,
        })
    }
    fn now(&self, _: u64) -> Option<Value> {
        None
    }
    fn file(&self, _: &str) -> Option<Vec<u8>> {
        None
    }
    fn closed(&self, _: u64) {}
    fn look(&self, _: u64, _: &Document) -> Result<FontReport, String> {
        Ok(FontReport::default())
    }
    fn report(&self, _: u64) -> FontReport {
        FontReport::default()
    }
    fn families(&self, _: u64) -> Vec<String> {
        vec![]
    }
    fn accept(&self, _: u64, _: &str) {}
    fn axes(&self, _: u64, _: &str) -> Option<Vec<Axis>> {
        None
    }
}

fn kernel(root: &Path, fonts: Option<&Arc<Fonts>>) -> Kernel {
    let mut k = Kernel::new(KernelConfig {
        journal_root: Some(root.join("journals")),
        fonts: fonts.map(|f| SharedProjectFonts(f.clone())),
        ..Default::default()
    });
    k.shell(ShellCall::AttachLibrary {
        profile: root.into(),
        format: DiskFormat::V1_2,
        electron_profile: None,
    })
    .unwrap();
    k
}
fn open(k: &mut Kernel, source: SessionSource) -> SessionHandle {
    match k.shell(ShellCall::Open {
        id: "p".into(),
        source,
        electron_profile: None,
    }) {
        Ok(ShellReply::Opened { session, .. }) => session,
        other => panic!("{other:?}"),
    }
}
fn new() -> SessionSource {
    SessionSource::New(parse(r##"{"id":"p","name":"Base","compId":"c","w":320,"h":180,"fps":30,"dur":1,"bg":"#000000","layers":[],"assets":{},"comps":{}}"##).unwrap())
}
fn save(k: &mut Kernel, s: &SessionHandle) {
    let reply = k.shell(ShellCall::Save(s.clone())).unwrap();
    assert!(matches!(reply, ShellReply::Saved { .. }), "{reply:?}");
}
fn save_as(k: &mut Kernel, s: &SessionHandle, path: &Path) {
    let reply = k.shell(ShellCall::SaveAs {
        session: s.clone(),
        path: path.into(),
        replace: false,
    });
    assert!(matches!(reply, Ok(ShellReply::Saved { .. })), "{reply:?}");
}
/// The member and the font files in the project file, by record.
fn held(path: &Path) -> (Option<String>, Vec<String>) {
    let opened = open_project(path, Default::default()).unwrap();
    let member = opened.file.envelope.extra.get("fonts");
    let mut records: Vec<String> = (opened.file.media.iter())
        .filter_map(|m| m.id.as_str())
        .filter_map(|id| id.strip_prefix("font/"))
        .map(str::to_owned)
        .collect();
    records.sort();
    (member.map(pm_model::json::to_canonical_string), records)
}

#[test]
fn a_file_carries_the_fonts_its_project_uses() {
    let root = TempDir::new("project-fonts");
    let path = root.path("project.pmv");
    let fonts = Arc::new(Fonts::default());
    let mut k = kernel(&root.0, Some(&fonts));
    let s = open(&mut k, new());
    // Nobody could say: the file has none, and the save is a save.
    save_as(&mut k, &s, &path);
    assert_eq!(held(&path), (None, vec![]));

    // A font alone is a reason to write; the same ones again are not.
    let both = fonts.uses(&[b"first font", b"second font"]);
    save(&mut k, &s);
    let (member, records) = held(&path);
    assert_eq!(records, both);
    assert!(both.iter().all(|h| member.as_ref().unwrap().contains(h)));
    let written = std::fs::read(&path).unwrap();
    save(&mut k, &s);
    assert_eq!(std::fs::read(&path).unwrap(), written);

    // One is used no more.
    let one = fonts.uses(&[b"second font"]);
    save(&mut k, &s);
    assert_eq!(held(&path).1, one);

    // Unasked, a save keeps what the file has: also one by a host that
    // knows nothing of fonts, as an older version of the app does.
    *fonts.now.lock().unwrap() = None;
    let kept = held(&path);
    let copy = root.path("copy.pmv");
    save_as(&mut k, &s, &copy);
    assert_eq!(held(&copy), kept);
    drop(k);
    let mut k = kernel(&root.path("older"), None);
    let s = open(&mut k, SessionSource::File(copy));
    let again = root.path("again.pmv");
    save_as(&mut k, &s, &again);
    assert_eq!(held(&again), kept);
    drop(k);

    // Opened, the application is given the member and can read the files.
    let mut k = kernel(&root.path("another"), Some(&fonts));
    open(&mut k, SessionSource::File(again));
    let opened = fonts.opened.lock().unwrap();
    let (member, read) = opened.last().unwrap();
    assert_eq!(*member, kept.0);
    assert_eq!(*read, [Some(b"second font".to_vec())]);
}

#[test]
fn a_file_without_fonts_is_the_same_with_and_without_a_host() {
    let root = TempDir::new("project-fonts-none");
    let path = root.path("project.pmv");
    let mut k = kernel(&root.path("before"), None);
    let s = open(&mut k, new());
    save_as(&mut k, &s, &path);
    drop(k);
    let written = std::fs::read(&path).unwrap();
    let fonts = Arc::new(Fonts::default());
    fonts.uses(&[]);
    let mut k = kernel(&root.path("now"), Some(&fonts));
    let s = open(&mut k, SessionSource::File(path.clone()));
    save(&mut k, &s);
    assert_eq!(std::fs::read(&path).unwrap(), written);
}

#[test]
fn a_library_project_names_its_fonts_in_its_entry() {
    let root = TempDir::new("project-fonts-library");
    let fonts = Arc::new(Fonts::default());
    let used = fonts.uses(&[b"first font"]);
    let mut k = kernel(&root.0, Some(&fonts));
    let s = open(&mut k, new());
    save(&mut k, &s);
    drop(k);
    let mut k = kernel(&root.0, Some(&fonts));
    open(&mut k, SessionSource::Library {
        profile: root.0.clone(),
        project: "p".into(),
    });
    let opened = fonts.opened.lock().unwrap();
    assert!(opened.last().unwrap().0.as_ref().unwrap().contains(&used[0]));
}
