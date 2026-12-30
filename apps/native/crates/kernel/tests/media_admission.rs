use crate::common;
use common::TempDir;
use pm_kernel::{
    Ack, Call, Caller, HistoryCall, Kernel, KernelConfig, MediaAdmission, MediaBinding, OpenSource,
    Reply, Request,
    media_archive::{Archive, Original},
    project_io::{MediaEntry, MediaSource},
};
use pm_model::{Value, json::parse};
use std::sync::{Arc, atomic::AtomicBool};
const SOURCE: &str = r#"{"id":"P","name":"Synthetic","w":320,"h":180,"fps":30,"dur":2,"layers":[],"comps":{},"assets":{"asset":{"id":"asset","name":"Old","kind":"image","mimeType":"application/octet-stream","folder":"kept","future":"\ud800"}}}"#;
struct Fixture {
    kernel: Kernel,
    archive: Archive,
    dir: TempDir,
    next: usize,
}
fn kernel(dir: &TempDir) -> Kernel {
    let mut kernel = Kernel::new(KernelConfig {
        journal_root: Some(dir.path("journals")),
        ..Default::default()
    });
    kernel
        .shell(pm_kernel::session::ShellCall::AttachLibrary {
            profile: dir.path("profile"),
            format: pm_kernel::persistence::DiskFormat::V1_2,
            electron_profile: None,
        })
        .unwrap();
    kernel
}
impl Fixture {
    fn new() -> Self {
        let dir = TempDir::new("media-admission");
        let mut kernel = kernel(&dir);
        kernel
            .open("P", OpenSource::Untitled(parse(SOURCE).unwrap()))
            .unwrap();
        kernel
            .project_mut("P")
            .unwrap()
            .store_mut()
            .media_mut()
            .insert(MediaEntry {
                id: "asset".into(),
                media_type: "application/octet-stream".into(),
                revision: "legacy".into(),
                source: MediaSource::Memory(Arc::from(b"old original".as_slice())),
            });
        let archive = Archive::open(&dir.path("profile")).unwrap();
        Self {
            kernel,
            archive,
            dir,
            next: 0,
        }
    }
    fn document(&self) -> Value {
        self.kernel
            .project("P")
            .unwrap()
            .store()
            .root()
            .unwrap()
            .to_value()
    }
    fn call(&mut self, call: impl Into<Call>) -> Ack {
        let doc = self.kernel.project("P").unwrap().store().doc_id();
        self.kernel
            .handle("P", Request::new(Caller::native(), call).with_document(doc))
            .unwrap()
            .reply
            .unwrap()
    }
    fn original(&mut self, bytes: &[u8]) -> Original {
        self.next += 1;
        let path = self.dir.path(&format!("source-{}", self.next));
        std::fs::write(&path, bytes).unwrap();
        let receipt = self
            .archive
            .retain_path(&path, "application/octet-stream", &AtomicBool::new(false))
            .unwrap();
        assert_eq!(std::fs::read(path).unwrap(), bytes);
        receipt
    }
    fn request(&mut self, original: Original) -> Request {
        let store = self.kernel.project("P").unwrap().store();
        let previous = store
            .media()
            .get("asset")
            .map(|entry| self.archive.retain_entry(entry).unwrap());
        let expected = self.document().get("assets").unwrap().get("asset").cloned();
        let mut project = self.document();
        let meta = project
            .as_object_mut()
            .unwrap()
            .get_mut("assets")
            .unwrap()
            .as_object_mut()
            .unwrap()
            .get_mut("asset")
            .unwrap()
            .as_object_mut()
            .unwrap();
        meta.insert("originalVersion", Value::from(original.version()));
        meta.insert("name", Value::from("Replacement"));
        Request::new(
            Caller::native(),
            Call::AdmitMedia(MediaAdmission {
                expected_revision: store.revision(),
                project,
                label: "Replace Media".into(),
                place: vec![],
                bindings: vec![MediaBinding {
                    asset: "asset".into(),
                    expected,
                    original,
                    previous,
                }],
            }),
        )
        .with_document(store.doc_id())
    }
    fn replace(&mut self, bytes: &[u8]) -> Ack {
        let original = self.original(bytes);
        let request = self.request(original);
        self.kernel.handle("P", request).unwrap().reply.unwrap()
    }
    fn bytes(&mut self) -> Vec<u8> {
        self.next += 1;
        let path = self.dir.path(&format!("read-{}", self.next));
        self.kernel
            .project("P")
            .unwrap()
            .store()
            .media()
            .get("asset")
            .expect("selected original capability")
            .copy_to(&path)
            .unwrap();
        std::fs::read(path).unwrap()
    }
}
#[test]
fn actual_byte_versions_follow_one_undo_redo_and_keep_opaque_metadata() {
    let mut f = Fixture::new();
    let ack = f.replace(b"new original");
    assert!(
        matches!(ack.reply, Reply::Applied { changed: true, .. }),
        "{ack:?}"
    );
    assert!(ack.notice.is_none(), "{ack:?}");
    assert_eq!(f.bytes(), b"new original");
    let after = f.document();
    assert_eq!(
        after
            .get("assets")
            .unwrap()
            .get("asset")
            .unwrap()
            .get("future"),
        parse(r#""\ud800""#).ok().as_ref()
    );
    assert_eq!(f.kernel.project("P").unwrap().store().history().len(), 1);
    f.call(HistoryCall::Undo);
    assert_eq!(f.bytes(), b"old original");
    assert!(!f.kernel.project("P").unwrap().store().is_dirty());
    assert!(
        f.kernel
            .project("P")
            .unwrap()
            .store()
            .has_pending_metadata()
    );
    assert!(f.document().get("nativeMediaVersions").is_some());
    f.call(HistoryCall::Redo);
    assert_eq!(f.bytes(), b"new original");
    assert_eq!(f.document(), after);
}
#[test]
fn stale_and_open_gesture_completions_refuse_without_losing_retained_bytes() {
    let mut f = Fixture::new();
    let original = f.original(b"late original");
    let path = original.path();
    let request = f.request(original);
    f.replace(b"winner");
    let before = f.document();
    let ack = f.kernel.handle("P", request).unwrap().reply.unwrap();
    assert!(matches!(ack.reply, Reply::Throw(_)), "{ack:?}");
    assert_eq!(f.document(), before);
    assert_eq!(std::fs::read(path).unwrap(), b"late original");
    let original = f.original(b"gesture original");
    let path = original.path();
    let request = f.request(original);
    let Reply::Gesture(id) = f
        .call(pm_kernel::GestureCall::Begin {
            label: "Drag".into(),
        })
        .reply
    else {
        panic!()
    };
    let ack = f.kernel.handle("P", request).unwrap().reply.unwrap();
    assert!(matches!(ack.reply, Reply::Throw(_)), "{ack:?}");
    assert_eq!(f.document(), before);
    assert_eq!(std::fs::read(path).unwrap(), b"gesture original");
    f.call(pm_kernel::GestureCall::Cancel { gesture: id });
    assert_eq!(f.bytes(), b"winner");
}
/// A panel's drag whose release never arrived held imports back for good.
#[test]
fn a_gesture_a_panel_left_open_ends_and_the_app_s_own_stays() {
    use pm_kernel::GestureCall;
    use std::time::Duration;
    let mut f = Fixture::new();
    let begin = |f: &mut Fixture, caller: Caller| {
        let begin = GestureCall::Begin { label: "Drag".into() };
        match f.kernel.handle("P", Request::new(caller, begin)).unwrap().reply.unwrap().reply {
            Reply::Gesture(id) => id,
            other => panic!("{other:?}"),
        }
    };
    let settle = |f: &mut Fixture, idle: Duration| {
        matches!(f.call(GestureCall::Settle { idle }).reply, Reply::Bool(true))
    };
    let admitted = |f: &mut Fixture, bytes: &[u8]| {
        let original = f.original(bytes);
        let request = f.request(original);
        let ack = f.kernel.handle("P", request).unwrap().reply.unwrap();
        matches!(ack.reply, Reply::Applied { .. })
    };
    let panel = Caller::realm(7, 1, pm_kernel::Origin::Interface);
    let id = begin(&mut f, panel);
    assert!(!admitted(&mut f, b"held back"));
    // Still being dragged: it stays.
    assert!(!settle(&mut f, Duration::from_secs(60)));
    assert!(settle(&mut f, Duration::ZERO));
    assert!(admitted(&mut f, b"let in"));
    // Its late release finds nothing to end.
    let late = Request::new(panel, GestureCall::Commit { gesture: id });
    assert!(matches!(f.kernel.handle("P", late).unwrap().reply.unwrap().reply, Reply::Throw(_)));
    // The app's own drag ends by its release only.
    let own = begin(&mut f, Caller::native());
    assert!(!settle(&mut f, Duration::ZERO));
    f.call(GestureCall::Cancel { gesture: own });
}
#[test]
fn crash_recovery_before_save_restores_both_original_versions() {
    let mut f = Fixture::new();
    let base = f.kernel.base_hash("P").unwrap().to_owned();
    f.replace(b"recovered original");
    f.kernel.durability_barrier().unwrap();
    let recovered = match f
        .kernel
        .recover("P", Some(&base), Some(&parse(SOURCE).unwrap()))
    {
        pm_kernel::journal::Recovery::Recovered(r) => r,
        other => panic!("{other:?}"),
    };
    drop(f.kernel);
    let mut reopened = kernel(&f.dir);
    reopened
        .open(
            "P",
            OpenSource::Recovered {
                recovered,
                supersedes: vec![],
            },
        )
        .unwrap();
    f.kernel = reopened;
    assert_eq!(f.bytes(), b"recovered original");
    f.call(HistoryCall::Undo);
    assert_eq!(f.bytes(), b"old original");
    f.call(HistoryCall::Redo);
    assert_eq!(f.bytes(), b"recovered original");
}
#[test]
fn portable_export_reopens_without_profile_archive_and_keeps_exact_history_bytes() {
    let mut f = Fixture::new();
    f.replace(b"portable original");
    let path = f.dir.path("portable.pmv");
    f.kernel
        .project("P")
        .unwrap()
        .store()
        .prepare_portable_export(path.clone())
        .unwrap()
        .run()
        .unwrap();
    let opened = pm_kernel::open_project(&path, Default::default()).unwrap();
    assert_eq!(
        opened.file.media.len(),
        2,
        "active and old originals each written once"
    );
    let mut standalone = pm_kernel::DocumentStore::open(opened);
    std::fs::rename(
        f.dir.path("profile/media/retained"),
        f.dir.path("originals-away"),
    )
    .unwrap();
    let copy = |store: &pm_kernel::DocumentStore, name: &str| {
        let destination = f.dir.path(name);
        store
            .media()
            .get("asset")
            .unwrap()
            .copy_to(&destination)
            .unwrap();
        std::fs::read(destination).unwrap()
    };
    assert_eq!(copy(&standalone, "new-read"), b"portable original");
    standalone.undo().unwrap();
    assert_eq!(copy(&standalone, "old-read"), b"old original");
    standalone.redo().unwrap();
    assert_eq!(copy(&standalone, "redo-read"), b"portable original");
}
#[test]
fn foreign_profile_receipts_refuse_and_keep_both_archive_copies() {
    let mut f = Fixture::new();
    let foreign = f.dir.path("foreign");
    std::fs::create_dir(&foreign).unwrap();
    let source = f.dir.path("foreign-source");
    std::fs::write(&source, b"foreign bytes").unwrap();
    let original = Archive::open(&foreign)
        .unwrap()
        .retain_path(&source, "application/octet-stream", &AtomicBool::new(false))
        .unwrap();
    let path = original.path();
    let before = f.document();
    let request = f.request(original);
    assert!(f.kernel.handle("P", request).is_err());
    assert_eq!(f.document(), before);
    assert_eq!(std::fs::read(path).unwrap(), b"foreign bytes");
    assert_eq!(f.bytes(), b"old original");
}

#[test]
fn note_metadata_written_during_retention_survives_admission_and_composition_restore() {
    let mut f = Fixture::new();
    let original = f.original(b"next original");
    let request = f.request(original);
    let ack = f.call(pm_kernel::MemoryCall::Mutate {
        expected: None,
        operation: pm_model::memory::Operation::Add {
            kind: "decision".into(),
            text: "Keep this note".into(),
            why: None,
            resolved: false,
        },
        now: 1000.,
        id: "kept-note".into(),
    });
    assert!(matches!(ack.reply, Reply::Memory { .. }));
    let memory = f.document().get("memory").cloned();
    let ack = f.kernel.handle("P", request).unwrap().reply.unwrap();
    assert!(
        matches!(ack.reply, Reply::Applied { changed: true, .. }),
        "{ack:?}"
    );
    assert_eq!(f.document().get("memory"), memory.as_ref());
    assert_eq!(f.bytes(), b"next original");
    let store = f.kernel.project("P").unwrap().store();
    let doc = store.doc_id();
    let revision = store.revision();
    f.call(Call::Restore {
        project: parse(SOURCE).unwrap(),
        label: "Restore".into(),
        fonts: None,
        expected_revision: revision,
        expected_document: doc,
    });
    assert_eq!(f.bytes(), b"old original");
    assert_eq!(f.document().get("memory"), memory.as_ref());
    assert!(f.document().get("nativeMediaVersions").is_some());
    f.call(HistoryCall::Undo);
    assert_eq!(f.bytes(), b"next original");
    assert_eq!(f.document().get("memory"), memory.as_ref());
}

#[test]
fn invalid_asset_selection_and_proxy_fallbacks_never_admit_original_receipts() {
    let mut f = Fixture::new();
    let before = f.document();
    let history = f.kernel.project("P").unwrap().store().history().len();
    for proxy in [false, true] {
        let original = f.original(b"unadmitted original");
        let path = original.path();
        let mut request = f.request(original);
        let Call::AdmitMedia(admission) = &mut request.call else {
            panic!()
        };
        let asset = admission
            .project
            .as_object_mut()
            .unwrap()
            .get_mut("assets")
            .unwrap()
            .as_object_mut()
            .unwrap()
            .get_mut("asset")
            .unwrap()
            .as_object_mut()
            .unwrap();
        if proxy {
            asset.insert("playbackProxy", Value::Bool(true));
        } else {
            asset.insert("originalVersion", Value::from("unsubstantiated"));
        }
        let ack = f.kernel.handle("P", request).unwrap().reply.unwrap();
        assert!(matches!(ack.reply, Reply::Throw(_)), "{ack:?}");
        assert_eq!(f.document(), before);
        assert_eq!(
            f.kernel.project("P").unwrap().store().history().len(),
            history
        );
        assert_eq!(std::fs::read(path).unwrap(), b"unadmitted original");
        assert_eq!(f.bytes(), b"old original");
    }
}

#[test]
fn ordinary_save_during_retention_does_not_stale_identical_bytes_and_legacy_undo_exports_once() {
    let mut f = Fixture::new();
    let original = f.original(b"replacement after save");
    let request = f.request(original);
    let working = f.dir.path("working.pmv");
    let plan = f
        .kernel
        .project_mut("P")
        .unwrap()
        .store_mut()
        .prepare_save(
            pm_kernel::SaveTarget::SaveAs {
                path: working,
                replace: false,
            },
            Default::default(),
        )
        .unwrap();
    let receipt = plan.run().unwrap();
    f.kernel
        .project_mut("P")
        .unwrap()
        .store_mut()
        .finish_save(receipt)
        .unwrap();
    let ack = f.kernel.handle("P", request).unwrap().reply.unwrap();
    assert!(
        matches!(ack.reply, Reply::Applied { changed: true, .. }),
        "{ack:?}"
    );
    assert_eq!(f.bytes(), b"replacement after save");
    f.call(HistoryCall::Undo);
    assert_eq!(f.bytes(), b"old original");
    let path = f.dir.path("legacy-state-portable.pmv");
    f.kernel
        .project("P")
        .unwrap()
        .store()
        .prepare_portable_export(path.clone())
        .unwrap()
        .run()
        .unwrap();
    let opened = pm_kernel::open_project(&path, Default::default()).unwrap();
    assert_eq!(
        opened.file.media.len(),
        2,
        "each actual original is included once, even when the current legacy descriptor predates originalVersion"
    );
    let container = pm_model::container::read_container(
        &std::fs::File::open(&path).unwrap(),
        Default::default(),
    )
    .unwrap();
    assert_eq!(
        container
            .document
            .get("requiresEngine")
            .and_then(Value::as_str),
        Some("native")
    );
    let mut reopened = pm_kernel::DocumentStore::open(opened);
    std::fs::rename(
        f.dir.path("profile/media/retained"),
        f.dir.path("archive-away-after-save"),
    )
    .unwrap();
    let read = |store: &pm_kernel::DocumentStore, name: &str| {
        let path = f.dir.path(name);
        store.media().get("asset").unwrap().copy_to(&path).unwrap();
        std::fs::read(path).unwrap()
    };
    assert_eq!(read(&reopened, "old-portable"), b"old original");
    reopened.redo().unwrap();
    assert_eq!(read(&reopened, "new-portable"), b"replacement after save");
}

#[test]
fn replacing_embedded_media_keeps_undo_when_the_project_path_was_replaced() {
    let mut f = Fixture::new();
    let path = f.dir.path("working.pmv");
    common::save_as(f.kernel.project_mut("P").unwrap().store_mut(), &path).unwrap();
    let other = f.dir.path("incoming.pmv");
    std::fs::write(&other, b"another writer").unwrap();
    std::fs::rename(other, &path).unwrap();

    let original = f.original(b"new original");
    let mut request = f.request(original);
    request.caller = Caller::realm(7, 1, pm_kernel::Origin::Mcp);
    let ack = f.kernel.handle("P", request).unwrap().reply.unwrap();
    assert!(
        matches!(ack.reply, Reply::Applied { changed: true, .. }),
        "{ack:?}"
    );
    assert_eq!(f.bytes(), b"new original");
    let store = f.kernel.project_mut("P").unwrap().store_mut();
    assert!(matches!(
        common::run_save(store, pm_kernel::SaveTarget::InPlace, Default::default()),
        Err(pm_kernel::ProjectIoError::ChangedOnDisk)
    ));
    assert!(store.is_dirty());
    f.call(HistoryCall::Undo);
    assert_eq!(f.bytes(), b"old original");
    f.call(HistoryCall::Redo);
    assert_eq!(f.bytes(), b"new original");
    assert_eq!(common::read(&path), b"another writer");
}

#[test]
fn repeated_saves_rebind_retained_versions_to_the_latest_embedded_ranges() {
    let mut f = Fixture::new();
    f.replace(b"new original");
    let store = f.kernel.project_mut("P").unwrap().store_mut();
    common::save_as(store, &f.dir.path("first.pmv")).unwrap();
    let second = f.dir.path("second.pmv");
    common::save_as(store, &second).unwrap();
    store.set_workspace(Some(parse(r#"{"layout":"new"}"#).unwrap()));
    common::save(store, pm_kernel::SaveTarget::InPlace, Default::default()).unwrap();
    for entry in store.media().iter() {
        let MediaSource::Embedded { file, .. } = &entry.source else {
            panic!()
        };
        assert_eq!(file.path, second, "{}", entry.id.to_string_lossy());
        assert_eq!(Some(file), store.file().version.as_ref());
    }
    f.call(HistoryCall::Undo);
    assert_eq!(f.bytes(), b"old original");
    f.call(HistoryCall::Redo);
    assert_eq!(f.bytes(), b"new original");
}

#[test]
fn save_as_recovers_relocated_archived_ranges_without_adopting_the_external_document() {
    let mut f = Fixture::new();
    f.replace(b"new original");
    let path = f.dir.path("working.pmv");
    let store = f.kernel.project_mut("P").unwrap().store_mut();
    common::save_as(store, &path).unwrap();
    let mut other = common::open_store(&path);
    other.set_workspace(Some(
        parse(r#"{"outside":"different document length"}"#).unwrap(),
    ));
    other.media_mut().insert(MediaEntry {
        id: "extra".into(),
        media_type: "application/octet-stream".into(),
        revision: "another".into(),
        source: MediaSource::Memory(Arc::from(b"external".as_slice())),
    });
    let rewritten = f.dir.path("rewritten.pmv");
    common::save_as(&mut other, &rewritten).unwrap();
    let archived_offset = |path: &std::path::Path| {
        let file = std::fs::File::open(path).unwrap();
        let container = pm_model::container::read_container(&file, Default::default()).unwrap();
        container
            .archived_media
            .iter()
            .find(|entry| entry.id.to_string_lossy().starts_with("retained-original"))
            .unwrap()
            .offset
    };
    assert_ne!(archived_offset(&path), archived_offset(&rewritten));
    let external = common::read(&rewritten);
    std::fs::write(&path, &external).unwrap();
    assert!(matches!(
        common::run_save(store, pm_kernel::SaveTarget::InPlace, Default::default()),
        Err(pm_kernel::ProjectIoError::ChangedOnDisk)
    ));
    let copy = f.dir.path("copy.pmv");
    common::save_as(store, &copy).unwrap();
    let mut reopened = common::open_store(&copy);
    assert!(reopened.media().get("extra").is_none());
    reopened.undo().unwrap();
    let old = f.dir.path("undo");
    reopened
        .media()
        .get("asset")
        .unwrap()
        .copy_to(&old)
        .unwrap();
    assert_eq!(common::read(&old), b"old original");
    assert_eq!(common::read(&path), external);
}

#[test]
fn a_truncated_project_can_still_relink_an_original_verified_in_the_archive() {
    let mut f = Fixture::new();
    f.replace(b"imported");
    let path = f.dir.path("working.pmv");
    common::save_as(f.kernel.project_mut("P").unwrap().store_mut(), &path).unwrap();
    std::fs::write(&path, b"truncated").unwrap();
    let ack = f.replace(b"another original");
    assert!(
        matches!(ack.reply, Reply::Applied { changed: true, .. }),
        "{ack:?}"
    );
    assert_eq!(f.bytes(), b"another original");
    f.call(HistoryCall::Undo);
    assert_eq!(f.bytes(), b"imported");
    assert_eq!(common::read(&path), b"truncated");
}

#[test]
fn an_index_claiming_the_same_original_cannot_certify_changed_bytes() {
    let mut f = Fixture::new();
    let path = f.dir.path("working.pmv");
    let store = f.kernel.project_mut("P").unwrap().store_mut();
    common::save_as(store, &path).unwrap();
    let entry = store.media().get("asset").unwrap();
    let MediaSource::Embedded { offset, .. } = &entry.source else {
        panic!()
    };
    let mut corrupt = common::read(&path);
    corrupt[*offset as usize] ^= 1;
    std::fs::write(&path, &corrupt).unwrap();
    assert!(f.archive.retain_entry(entry).is_err());
    let copy = f.dir.path("copy.pmv");
    assert!(common::save_as(store, &copy).is_err());
    assert!(!copy.exists());
    assert_eq!(common::read(&path), corrupt);
    assert_eq!(store.history().len(), 0);
}
