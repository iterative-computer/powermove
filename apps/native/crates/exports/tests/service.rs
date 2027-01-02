//! Exports an extension asks for, with a kernel and a renderer that waits.
use pm_exports::{
    Ask, Error, ExportChild, ExportJobs, Progress, Projects, Result, Service, VideoDelivered,
    VideoExportRequest,
};
use pm_kernel::{KernelActor, KernelConfig, KernelHandle, OpenSource, Published};
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Condvar, Mutex},
    time::Duration,
};

const PROJECT: &str = "P";

#[derive(Default)]
struct Child {
    open: Mutex<bool>,
    opened: Condvar,
    calls: Mutex<Vec<VideoExportRequest>>,
}
impl Child {
    fn release(&self) {
        *self.open.lock().unwrap() = true;
        self.opened.notify_all();
    }
}
impl ExportChild for Child {
    fn video(&self, request: &VideoExportRequest) -> Result<VideoDelivered> {
        self.calls.lock().unwrap().push(request.clone());
        drop(self.opened.wait_while(self.open.lock().unwrap(), |open| !*open).unwrap());
        let name = request.options.name.clone().unwrap_or_else(|| "export".into());
        let path = request.directory.join(format!("{name}.bin"));
        fs::write(&path, "drawn")?;
        Ok(path.into())
    }
    fn video_progress(&self, _: u64) -> Option<Progress> {
        None
    }
}
struct Open(KernelHandle);
impl Projects for Open {
    fn published(&self, project: &str) -> Option<Arc<Published>> {
        self.0.published(project)
    }
    fn write_file(&self, _: &str, _: u64, path: &Path) -> Result<Value> {
        fs::write(path, "the project")?;
        Ok(json!({}))
    }
    fn check(&self, options: &Value) -> Result<()> {
        match options["format"].as_str() {
            Some("tiff") => Err(Error::invalid("format is mp4, png-sequence or another format listed")),
            _ => Ok(()),
        }
    }
}
struct Fixture {
    root: tempfile::TempDir,
    kernel: KernelHandle,
    child: Arc<Child>,
    jobs: Arc<ExportJobs>,
    exports: Service,
    _actor: KernelActor,
}
impl Fixture {
    fn new() -> Self {
        Self::with_layers(json!([]))
    }
    fn with_layers(layers: Value) -> Self {
        let root = tempfile::tempdir().unwrap();
        let actor = KernelActor::spawn(KernelConfig::default());
        let kernel = actor.handle();
        let project = json!({"id": PROJECT, "name": "Film", "w": 1920, "h": 1080, "fps": 30, "dur": 10, "layers": layers});
        kernel
            .open(PROJECT, OpenSource::Untitled(pm_exports::project::model(&project)))
            .wait()
            .unwrap()
            .unwrap();
        let child = Arc::new(Child::default());
        let jobs = Arc::new(ExportJobs::with_limits(Duration::ZERO, Duration::from_secs(60)));
        let exports = Service::new(
            jobs.clone(),
            child.clone(),
            Arc::new(Open(kernel.clone())),
            root.path().join("exports"),
        );
        Self { root, kernel, child, jobs, exports, _actor: actor }
    }
    fn desktop(&self) -> PathBuf {
        let folder = self.root.path().join("Desktop");
        fs::create_dir_all(&folder).unwrap();
        folder
    }
    fn start(&self, options: Value, path: Option<PathBuf>) -> Result<Value> {
        let document = self.kernel.published(PROJECT).unwrap().snapshot.doc_id;
        self.exports.start(Ask { project: PROJECT.into(), document, options, path, by: "Loops".into() })
    }
    fn status(&self, job: &Value) -> Value {
        self.exports.find(job["jobId"].as_str().unwrap()).unwrap().status().unwrap()["status"].clone()
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        self.child.release();
        let _ = self.jobs.drain(Duration::from_secs(5));
    }
}

/// Several started together line up in order, each with the project as it was,
/// at the place and in the format its path says.
#[test]
fn exports_line_up_and_go_where_their_path_says() {
    let f = Fixture::new();
    let folder = f.desktop();
    let first = f.start(json!({"alpha": true, "layers": ["a"]}), Some(folder.join("Title.mov"))).unwrap();
    assert_eq!(
        (first["name"].as_str(), first["format"].as_str(), first["by"].as_str()),
        (Some("Title"), Some("prores"), Some("Loops"))
    );
    let second = f.start(json!({"start": 1, "end": 2, "fps": 12}), Some(folder.join("Loop.gif"))).unwrap();
    let third = f.start(json!({"format": "wav"}), Some(folder.clone())).unwrap();
    assert_eq!(second["status"], "queued");
    // Out of the line before its turn: it is never drawn.
    let cancelled = f.exports.find(third["jobId"].as_str().unwrap()).unwrap().cancel().unwrap();
    assert_eq!(cancelled["status"], "cancelling");
    f.child.release();
    f.jobs.drain(Duration::from_secs(5)).unwrap();
    assert_eq!((f.status(&first), f.status(&second), f.status(&third)), (json!("done"), json!("done"), json!("cancelled")));
    let calls = f.child.calls.lock().unwrap();
    assert_eq!(calls.len(), 2, "the cancelled one was never drawn");
    assert_eq!(calls[0].options.layers, ["a"]);
    assert!(calls[0].options.alpha && calls[0].directory == folder && calls[0].by == "Loops");
    assert_eq!((calls[1].options.format.as_str(), calls[1].options.span), ("gif", Some((1., 2.))));
    let names: Vec<_> = f.exports.list(PROJECT).unwrap().iter().map(|job| job["name"].clone()).collect();
    assert_eq!(names[..2], [json!("Title"), json!("Loop")]);
}

/// What can't be made is refused in words before anything starts.
#[test]
fn what_cannot_be_made_is_refused_before_it_starts() {
    let f = Fixture::new();
    let refused = |options: Value, path: Option<PathBuf>| f.start(options, path).unwrap_err().message;
    assert!(refused(json!({"format": "mp4"}), Some(f.desktop().join("Film.mov"))).contains("is not a mp4 file"));
    assert!(refused(json!({"alpha": true}), None).contains("ProRes"));
    assert!(refused(json!({"start": 3, "end": 1}), None).contains("end after start"));
    assert!(refused(json!({"start": 3}), None).contains("both start and end"));
    assert!(refused(json!({"format": "png", "start": 0, "end": 1}), None).contains("at, not start"));
    assert!(refused(json!({"format": "srt"}), None).contains("no captions"));
    assert!(refused(json!({"format": "tiff"}), None).contains("png-sequence"));
    assert!(refused(json!({}), Some("Film.mov".into())).contains("absolute"));
    assert!(refused(json!({"composition": "gone"}), None).contains("omposition"));
    assert!(f.child.calls.lock().unwrap().is_empty());
}

/// The project itself is written at once, and never over another file.
#[test]
fn a_project_file_is_written_beside_the_one_there() {
    let f = Fixture::new();
    let path = f.desktop().join("Film.pmv");
    fs::write(&path, "someone's project").unwrap();
    let done = f.start(json!({"replace": true}), Some(path.clone())).unwrap();
    assert_eq!(done["status"], "done", "{done}");
    assert_eq!(done["path"], json!(path.with_file_name("Film 2.pmv")));
    assert_eq!(done["bytes"], json!("the project".len()));
    assert_eq!(fs::read_to_string(&path).unwrap(), "someone's project");
}

/// A captions layer with one cue, and what `folder`'s export archive holds.
fn captions(text: &str) -> Value {
    json!([{"id": "cc", "type": "captions", "name": "Captions", "on": true, "from": 0, "dur": 10,
        "d": {"cues": [{"id": "1", "start": 0, "end": 2, "text": text}]}}])
}
fn archived(folder: &Path) -> Vec<String> {
    fs::read_dir(folder.join(".powermove-export-archive")).map_or_else(
        |_| vec![],
        |files| files.map(|file| fs::read_to_string(file.unwrap().path()).unwrap()).collect(),
    )
}

/// Caption files an extension or an agent writes: a file already there stays
/// unless told to replace it, and then the old one goes to the archive.
#[test]
fn a_replaced_caption_file_is_archived() {
    let f = Fixture::with_layers(captions("New words"));
    let by_extension = f.desktop();
    let extension = |replace: bool| {
        let path = by_extension.join("Film.srt");
        f.start(json!({"replace": replace}), Some(path)).unwrap()["path"].clone()
    };
    let by_agent = f.root.path().join("agent");
    let document = json!({"layers": captions("New words")});
    let agent = |replace: bool| {
        let args = json!({"layerId": "cc", "path": "Film.srt", "replace": replace});
        pm_exports::captions::export(&document, &args, f.child.as_ref(), &by_agent).unwrap()["path"].clone()
    };
    for (folder, export) in
        [(&by_extension, &extension as &dyn Fn(bool) -> Value), (&by_agent, &agent)]
    {
        fs::create_dir_all(folder).unwrap();
        let film = folder.join("Film.srt");
        fs::write(&film, "corrected by hand").unwrap();
        assert_eq!(export(false), json!(folder.join("Film 2.srt")));
        assert_eq!(fs::read_to_string(&film).unwrap(), "corrected by hand");
        assert!(archived(folder).is_empty());
        assert_eq!(export(true), json!(film));
        assert!(fs::read_to_string(&film).unwrap().contains("New words"));
        assert_eq!(archived(folder), ["corrected by hand"], "{}", folder.display());
    }
}

/// Captions with nothing to show are still a file, if an empty one.
#[test]
fn captions_without_words_are_written_empty() {
    let f = Fixture::with_layers(captions(""));
    let path = f.desktop().join("Film.srt");
    fs::write(&path, "earlier").unwrap();
    f.start(json!({"replace": true}), Some(path.clone())).unwrap();
    assert_eq!(fs::read_to_string(&path).unwrap(), "");
    assert_eq!(archived(&f.desktop()), ["earlier"]);
}

/// Every stem of an export is a file of its own, whatever its track is called.
#[test]
fn stems_never_share_a_file() {
    let root = tempfile::tempdir().unwrap();
    let long = "a".repeat(130);
    for replace in [false, true] {
        let taken = tempfile::tempdir().unwrap();
        let out = tempfile::tempdir_in(root.path()).unwrap();
        fs::write(out.path().join("Film - Voice.wav"), "earlier").unwrap();
        let stem = |name: &str| {
            let file = pm_exports::stem_file_name(out.path(), name, "wav", replace, taken.path()).unwrap();
            assert!(replace || !out.path().join(&file).exists(), "{file}");
            file
        };
        let names = [
            "Film - Voice", "Film - voice", "Film - Voice", "Film - Caf\u{e9}", "Film - Cafe\u{301}",
            &long, &long, &long,
        ];
        let files: std::collections::HashSet<_> = names.iter().map(|name| stem(name)).collect();
        assert_eq!(files.len(), names.len(), "{files:?}");
        // Written only now, as an export's files are: the disk keeps them apart too.
        for file in &files {
            fs::write(out.path().join(file), "stem").unwrap();
        }
        let there = fs::read_dir(out.path()).unwrap().count();
        assert_eq!(there, names.len() + usize::from(!replace));
    }
}

/// A project that closed, or another opened in its place, exports nothing.
#[test]
fn a_closed_projects_export_never_starts() {
    let f = Fixture::new();
    let document = f.kernel.published(PROJECT).unwrap().snapshot.doc_id;
    for (project, document) in [("gone", document), (PROJECT, document + 1)] {
        let ask = Ask { project: project.into(), document, options: json!({}), path: None, by: "Loops".into() };
        assert_eq!(f.exports.start(ask).unwrap_err().code, "revision_conflict");
    }
}
