//! The fonts a project carries: its text is the same in the viewer and in an
//! export where the font is not installed, two open projects each draw their
//! own file of one family, and what neither the project nor the Mac has is
//! named.
//!
//! Its own program for the reason `fonts.rs` gives. The fonts are fixtures
//! registered for this process only, and unregistered again.

use pm_engine_service::project_fonts::ProjectFontHost;
use pm_engine_service::*;
use pm_kernel::project_files::SharedProjectFiles;
use pm_kernel::project_fonts::Problem;
use pm_kernel::{persistence::DiskFormat, session::*, *};
use pm_project_history::{Keeper, ProjectHistory};
use pm_protocol::common::TICKS_PER_SECOND;
use pm_text::host::FontBroker;
use pm_text::system_fonts::{register_for_process, unregister_for_process};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// The fixture's family: no Mac has it installed.
const FAMILY: &str = "Recorder Test";

fn main() {
    let broker = FontBroker::new();
    broker.set_wake(Arc::new(|| {}));
    let mut fonts = pm_text::host::FontService::new().expect("the main thread's font service");
    let scenario = std::thread::spawn({
        let broker = broker.clone();
        move || {
            a_projects_fonts_travel_with_it(broker.clone());
            println!("test a_projects_fonts_travel_with_it ... ok");
            new_text_looks_as_it_did_and_misses_nothing(broker.clone());
            println!("test new_text_looks_as_it_did_and_misses_nothing ... ok");
            a_restored_version_is_drawn_in_its_fonts(broker);
            println!("test a_restored_version_is_drawn_in_its_fonts ... ok");
        }
    });
    while !scenario.is_finished() {
        #[cfg(target_os = "macos")]
        {
            let until = objc2_foundation::NSDate::dateWithTimeIntervalSinceNow(0.005);
            objc2_foundation::NSRunLoop::mainRunLoop().runUntilDate(&until);
        }
        pm_text::host::serve(&mut fonts, broker.take_asks());
        std::thread::sleep(Duration::from_millis(1));
    }
    if scenario.join().is_err() {
        println!("\ntest result: FAILED");
        std::process::exit(101);
    }
    println!("\ntest result: ok. 3 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out");
}

fn document(id: &str, font: &str) -> pm_model::Value {
    let mut project: serde_json::Value =
        serde_json::from_str(include_str!("fixtures/shapes.json")).unwrap();
    project["id"] = id.into();
    project["layers"] = serde_json::json!([{
        "id":"title","type":"text","name":"Title","from":0,"dur":3,"on":true,
        "d":{"text":"ABBA","font":font,"size":120,"color":"#FFFFFF"},
        "p":{"position.x":{"v":320,"kf":[],"expr":null},"position.y":{"v":180,"kf":[],"expr":null},
             "scale.x":{"v":100,"kf":[],"expr":null},"scale.y":{"v":100,"kf":[],"expr":null},
             "opacity":{"v":100,"kf":[],"expr":null}},"fx":[],"masks":[]
    }]);
    pm_model::json::parse(&project.to_string()).unwrap()
}

fn eventually(what: &str, mut done: impl FnMut() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(start.elapsed() < Duration::from_secs(60), "never: {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

struct App {
    kernel: Kernel,
    engine: EngineService,
    fonts: Arc<ProjectFontHost>,
    dir: PathBuf,
}

impl App {
    fn start(dir: &Path, broker: &FontBroker, project_files: Option<SharedProjectFiles>) -> App {
        let profile = dir.join("profile");
        let fonts = ProjectFontHost::new(broker.clone(), &profile);
        let mut kernel = Kernel::new(KernelConfig {
            journal_root: Some(profile.join("journals")),
            fonts: Some(fonts.for_kernel()),
            project_files,
            ..Default::default()
        });
        kernel
            .shell(ShellCall::AttachLibrary {
                profile,
                format: DiskFormat::V1_2,
                electron_profile: None,
            })
            .unwrap();
        let engine = EngineService::start_with_fonts(
            pm_gpu::Gpu::new("project-fonts-test").unwrap(),
            pm_render::text::host::RenderFonts::new(broker.clone()),
            None,
        )
        .unwrap();
        App {
            kernel,
            engine,
            fonts,
            dir: dir.into(),
        }
    }

    fn open(&mut self, id: &str, source: SessionSource) -> (SessionHandle, Snapshot) {
        let reply = self.kernel.shell(ShellCall::Open {
            id: id.into(),
            source,
            electron_profile: None,
        });
        let ShellReply::Opened { session, .. } = reply.unwrap() else {
            panic!("not opened")
        };
        (session, self.snapshot(id))
    }

    fn snapshot(&self, id: &str) -> Snapshot {
        self.kernel.project(id).unwrap().store().snapshot()
    }

    fn save(&mut self, session: &SessionHandle, path: &Path) {
        let reply = self.kernel.shell(ShellCall::SaveAs {
            session: session.clone(),
            path: path.into(),
            replace: false,
        });
        assert!(matches!(reply.unwrap(), ShellReply::Saved { .. }));
    }

    fn viewer(&self, snapshot: &Snapshot) -> Viewer {
        self.engine
            .viewer(ViewerConfig {
                composition: snapshot.open_comp().unwrap(),
                snapshot: snapshot.clone(),
                media: Default::default(),
                output: Output {
                    width: 320,
                    height: 180,
                    display: 0,
                    headroom: 1.,
                    crop: None,
                },
                #[cfg(target_os = "macos")]
                layer: None,
                rate: pm_time::Rate::FPS_30,
                end: Some(3 * TICKS_PER_SECOND),
                audio: false,
            })
            .unwrap()
    }

    /// The first frame exported (a PNG's bytes), by the export's own process.
    fn exported(&self, snapshot: &Snapshot, name: &str) -> Vec<u8> {
        let to = self.dir.join(name);
        let exe = Path::new(env!("CARGO_BIN_EXE_pm-engine-service"));
        let status = jobs::ExportHandle::start(exe, export_request(snapshot, &to))
            .unwrap()
            .wait()
            .unwrap();
        assert_eq!(
            status.state,
            pm_protocol::priority::JobState::Done,
            "{:?}",
            status.error
        );
        let frame = std::fs::read_dir(&to).unwrap().next().unwrap().unwrap();
        std::fs::read(frame.path()).unwrap()
    }
}

/// The paused picture, captured once the viewer has settled on it.
fn picture(viewer: &Viewer) -> Vec<[f64; 3]> {
    viewer.capture_next().unwrap();
    let mut pixels = None;
    eventually("the captured frame", || {
        let status = viewer.status();
        assert!(status.error.is_none(), "{:?}", status.error);
        let stamp = viewer.stamp().unwrap();
        match status.frame.filter(|f| f.stamp == stamp) {
            Some(frame) if frame.pixels.is_some() => pixels = frame.pixels,
            Some(_) => viewer.capture_next().unwrap(),
            None => {}
        }
        pixels.is_some()
    });
    pixels.unwrap()
}

fn export_request(s: &Snapshot, to: &Path) -> jobs::ExportRequest {
    use pm_protocol::{
        color::{OutputColor, Precision},
        common::{FrameRate, SessionId, Size, TickRange, Ticks},
        priority::{AlphaOutput, ExportFormat, ExportSettings, JobSpec, QualityTier},
    };
    let settings = ExportSettings {
        format: ExportFormat::PngSequence { sixteen_bit: false },
        alpha: AlphaOutput::None,
        quality: QualityTier::High,
        size: Size::new(320, 180),
        frame_rate: FrameRate::new(30, 1),
        range: TickRange {
            start: Ticks::ZERO,
            end: Ticks::new(TICKS_PER_SECOND / 30).unwrap(),
        },
        audio: false,
        audio_index_playhead: None,
        motion_blur: false,
        color: OutputColor::SrgbImage,
        precision: Precision::Float16,
        dither: false,
        draft_from_proxies: false,
        delivery: Default::default(),
    };
    jobs::ExportRequest::new(
        to.file_name().unwrap().to_str().unwrap().into(),
        s,
        JobSpec::Export {
            session: SessionId::new(1).unwrap(),
            composition: s.open_comp().unwrap().as_str().into(),
            settings,
        },
        MediaCatalog::default(),
        to.to_owned(),
    )
    .unwrap()
}

/// Another file of the same family and style: every glyph half the size.
fn halved(font: &[u8]) -> Vec<u8> {
    let mut font = font.to_vec();
    let tables = u16::from_be_bytes([font[4], font[5]]) as usize;
    let head = (0..tables)
        .map(|i| 12 + 16 * i)
        .find(|&r| &font[r..r + 4] == b"head")
        .map(|r| u32::from_be_bytes(font[r + 8..r + 12].try_into().unwrap()) as usize)
        .expect("a head table");
    let em = u16::from_be_bytes([font[head + 18], font[head + 19]]);
    font[head + 18..head + 20].copy_from_slice(&(em * 2).to_be_bytes());
    font
}

/// What the file at `path` holds of fonts: the member, and the records.
fn carried(path: &Path) -> (Option<String>, Vec<String>) {
    let opened = pm_kernel::project_io::open_project(path, Default::default()).unwrap();
    let member = opened.file.envelope.extra.get("fonts");
    let records = (opened.file.media.iter())
        .filter_map(|m| m.id.as_str())
        .filter(|id| id.starts_with("font/"))
        .map(str::to_owned)
        .collect();
    (member.map(pm_model::json::to_canonical_string), records)
}

/// Two files of one family, the second half as large.
fn two_fonts(dir: &Path) -> (PathBuf, PathBuf) {
    let (font, other) = (dir.join("one.ttf"), dir.join("two.ttf"));
    let bytes = std::fs::read(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../recorder/tests/fixtures/recorder-test.ttf"),
    )
    .unwrap();
    std::fs::write(&font, &bytes).unwrap();
    std::fs::write(&other, halved(&bytes)).unwrap();
    (font, other)
}

/// New text and captions as the app, an agent and the caption presets make
/// them, one above the other.
fn new_text(id: &str) -> pm_model::Value {
    let mut store = DocumentStore::new_untitled(document(id, "Georgia"));
    let mut add = |layer: usize, kind: &str, content: serde_json::Value| {
        let content = pm_model::json::parse(&content.to_string()).unwrap();
        let command = pm_kernel::commands::layers::AddLayer {
            id: format!("new-{layer}"),
            layer_type: kind.into(),
            comp: None,
            name: None,
            from: None,
            duration: None,
            content: content.as_object().unwrap().clone(),
            properties: (kind == "text")
                .then(|| ("position.y".into(), pm_model::Value::from(12. + 14. * layer as f64)))
                .into_iter()
                .collect(),
            color: None,
            index: None,
            parent: None,
            blend: None,
            motion_blur: None,
            visible: None,
            shy: None,
            collapsed: None,
            track: None,
            time: 0.,
        };
        let command = pm_kernel::LayerCommand::Add(Box::new(command));
        store.execute(command.into(), Origin::Interface).unwrap();
    };
    for (layer, content) in [
        serde_json::json!({"text": "Powermove AVATAR"}),
        serde_json::json!({"text": "Thin “quotes” 0123", "weight": 200}),
        serde_json::json!({"text": "Slanted, heavy & wide", "weight": 900, "italic": true, "tracking": 3}),
        serde_json::json!({"text": "한글 日本 ελληνικά Привет 🎬", "weight": 400}),
        serde_json::json!({"text": "No name given", "font": ""}),
    ]
    .into_iter()
    .enumerate()
    {
        let mut content = content;
        content["size"] = 14.into();
        add(layer, "text", content);
    }
    for (layer, preset) in ["classic", "spotlight"].into_iter().enumerate() {
        add(
            5 + layer,
            "captions",
            serde_json::json!({
                "cues": [{"id": "a", "start": 0, "end": 3, "text": "Said out loud"}],
                "style": {"preset": preset},
            }),
        );
    }
    let mut project: serde_json::Value =
        serde_json::from_str(&pm_model::json::to_canonical_string(&store.root().unwrap().to_value())).unwrap();
    let open = project["compId"].as_str().unwrap().to_owned();
    let layers = project["comps"][&open]["layers"].as_array_mut().unwrap();
    layers.retain(|layer| layer["id"] != "title");
    assert_eq!(layers.len(), 7);
    pm_model::json::parse(&project.to_string()).unwrap()
}

/// Every new text names a font this Mac has, and its picture is the one that
/// text set in SF Pro Display always had here.
fn new_text_looks_as_it_did_and_misses_nothing(broker: FontBroker) {
    use pm_text::new_text::{PREFERRED, family};
    let dir = tempfile::tempdir().unwrap();
    let mut app = App::start(dir.path(), &broker, None);
    let new = new_text("new");
    let named = format!("\"font\":{:?}", family());
    let text = pm_model::json::to_canonical_string(&new);
    assert_eq!(text.matches(&named).count(), 7, "{named}: {text}");
    let before = text.replace(&named, &format!("\"font\":{PREFERRED:?}"));
    let before = pm_model::json::parse(&before.replace("\"id\":\"new\"", "\"id\":\"before\"")).unwrap();

    let (_, new) = app.open("new", SessionSource::New(new));
    let (_, before) = app.open("before", SessionSource::New(before));
    assert!(picture(&app.viewer(&new)) == picture(&app.viewer(&before)), "in the viewer");
    let frame = app.exported(&new, "new-text");
    assert!(frame == app.exported(&before, "text-before"), "in an export");
    if let Some(keep) = std::env::var_os("PM_KEEP_FRAMES") {
        std::fs::write(Path::new(&keep).join("new-text.png"), &frame).unwrap();
    }
    assert_eq!(app.fonts.look(new.doc_id, &new.document).unwrap(), Default::default());
    // In an older project SF Pro Display is named, and missing only where
    // this Mac has no San Francisco either.
    let report = app.fonts.look(before.doc_id, &before.document).unwrap();
    let missing: Vec<_> = report.fonts.iter().map(|f| (&*f.family, &*f.drawn)).collect();
    #[cfg(target_os = "linux")]
    {
        assert_eq!(missing, [(PREFERRED, "Inter"), ("Apple Color Emoji", "Noto Color Emoji")]);
    }
    #[cfg(not(target_os = "linux"))]
    {
        let expected = [(PREFERRED, &*family())];
        assert_eq!(missing, expected[..usize::from(family() != PREFERRED)]);
        another_apple_version_is_said_once(&mut app);
    }

    // The text tool's default, remembered by name or not, is the same one.
    let remembered = pm_kernel::state::default_tool_state();
    let font = pm_kernel::state::tool_defaults_from_value(&remembered).text.font;
    assert_eq!(font, family());
}

#[cfg(not(target_os = "linux"))]
fn another_apple_version_is_said_once(app: &mut App) {
    // Made with a version of Apple's font that draws differently: said once.
    // One that only calls itself another version is not.
    let (_, apples) = app.open("apples", SessionSource::New(document("apples", "Helvetica Neue")));
    let lock = app.fonts.lock(apples.doc_id, &apples.document).unwrap().lock;
    let made_with = |key: &str| {
        let mut lock = serde_json::to_value(&lock).unwrap();
        let styles = lock["fonts"]["Helvetica Neue"].as_object_mut().unwrap();
        for face in styles.values_mut() {
            face["system"][key] = "0".repeat(32).into();
        }
        serde_json::from_value(lock).unwrap()
    };
    for (key, said) in [("version", 0), ("fingerprint", 1), ("fingerprint", 0)] {
        app.fonts.register(apples.doc_id, made_with(key), &|_| None);
        app.fonts.look(apples.doc_id, &apples.document).unwrap();
        let news = app.fonts.news(apples.doc_id, "apples");
        assert_eq!(news.len(), said, "{key}: {news:?}");
        assert!(news.iter().all(|f| f.problem == Problem::Different));
    }
}

#[cfg(target_os = "linux")]
fn mac_record_survives_a_linux_save(app: &mut App) {
    use pm_text::new_text::PREFERRED;
    use pm_text::project_fonts::{FontsLock, LockedFace, SystemFont};
    let mut lock = FontsLock::default();
    lock.insert(PREFERRED, "500", LockedFace::System {
        system: SystemFont { version: "14.0".into(), fingerprint: "0".repeat(32) },
        fallback: Vec::new(),
        postscript_name: String::new(),
    });
    let (session, snapshot) = app.open("mac", SessionSource::New(document("mac", PREFERRED)));
    app.fonts.register(snapshot.doc_id, lock.clone(), &|_| None);
    let first = app.dir.join("from-mac.pmv");
    app.save(&session, &first);
    assert!(app.kernel.close("mac"));
    let (session, snapshot) = app.open("mac", SessionSource::File(first.clone()));
    let report = app.fonts.look(snapshot.doc_id, &snapshot.document).unwrap();
    assert_eq!(report.fonts.len(), 1);
    assert_eq!(report.fonts[0].family, PREFERRED);
    assert_eq!(report.fonts[0].drawn, "Inter");
    let second = app.dir.join("saved-again.pmv");
    app.save(&session, &second);
    let saved = carried(&second);
    assert_eq!(saved, carried(&first));
    let (member, records) = saved;
    assert!(records.is_empty());
    assert_eq!(serde_json::from_str::<FontsLock>(&member.unwrap()).unwrap(), lock);
    assert!(app.kernel.close("mac"));
    println!("Mac font record survived open and save with no font files");
}

fn a_restored_version_is_drawn_in_its_fonts(broker: FontBroker) {
    let dir = tempfile::tempdir().unwrap();
    let (font, other) = two_fonts(dir.path());
    let profile = dir.path().join("profile");
    let keeper = Keeper::start(&profile);
    let files = SharedProjectFiles(keeper.clone());
    let mut app = App::start(dir.path(), &broker, Some(files));
    let history = ProjectHistory::open(&profile, "p").unwrap();
    let versions = || {
        assert!(keeper.settle(Duration::from_secs(20)));
        history.log(9).unwrap()
    };

    register_for_process(&font).unwrap();
    let (session, snapshot) = app.open("p", SessionSource::New(document("p", FAMILY)));
    let viewer = app.viewer(&snapshot);
    let path = dir.path().join("p.pmv");
    app.save(&session, &path);
    let first = versions()[0].id;
    let before = picture(&viewer);

    // The person takes the family as this Mac has it now.
    unregister_for_process(&font).unwrap();
    register_for_process(&other).unwrap();
    app.fonts.accept(snapshot.doc_id, FAMILY);
    eventually("this Mac's font", || picture(&viewer) != before);
    let after = picture(&viewer);
    let reply = app.kernel.shell(ShellCall::Save(session.clone())).unwrap();
    assert!(matches!(reply, ShellReply::Saved { .. }));
    assert_eq!(versions().len(), 2, "the font alone makes a version");

    // The profile's cache is gone; the history has the file.
    std::fs::remove_dir_all(profile.join("font-cache")).unwrap();
    let now = app.snapshot("p");
    let project = now.document.root().unwrap().to_value();
    let restore = history.restore(first, &project, &path, &Default::default());
    let restore = restore.unwrap();
    assert_eq!(restore.inexact, []);
    let restore = restore.call(now.document.revision(), now.doc_id);
    let steps = [
        (restore, &before),
        (Call::History(HistoryCall::Undo), &after),
        (Call::History(HistoryCall::Redo), &before),
    ];
    for (step, drawn) in steps {
        let request = Request::new(Caller::native(), step);
        let reply = app.kernel.handle(&session.project, request).unwrap();
        assert!(!matches!(reply.reply.unwrap().reply, Reply::Throw(_)));
        eventually("the fonts of the version", || picture(&viewer) == *drawn);
    }
    unregister_for_process(&other).unwrap();
}

fn a_projects_fonts_travel_with_it(broker: FontBroker) {
    let dir = tempfile::tempdir().unwrap();
    let (font, other) = two_fonts(dir.path());
    let profile = dir.path().join("profile");
    let mut app = App::start(dir.path(), &broker, None);

    #[cfg(target_os = "linux")]
    mac_record_survives_a_linux_save(&mut app);

    // Apple's fonts are nothing to carry.
    let plain = dir.path().join("plain.pmv");
    let (session, _) = app.open("plain", SessionSource::New(document("plain", "Helvetica Neue")));
    app.save(&session, &plain);
    assert_eq!(carried(&plain), (None, vec![]));

    // Each project made on a Mac with its own file of the family.
    let mut made = Vec::new();
    for (id, file) in [("one", &font), ("two", &other)] {
        register_for_process(file).unwrap();
        let generation = broker.generation();
        let (session, snapshot) = app.open(id, SessionSource::New(document(id, FAMILY)));
        let viewer = app.viewer(&snapshot);
        let installed = picture(&viewer);
        let export = app.exported(&snapshot, &format!("{id}-installed"));
        let path = dir.path().join(format!("{id}.pmv"));
        app.save(&session, &path);
        let (member, records) = carried(&path);
        assert!(member.unwrap().contains(FAMILY));
        let hash = pm_text::project_fonts::sha256_hex(&std::fs::read(file).unwrap());
        assert_eq!(records, [format!("font/{hash}")]);
        assert_eq!(
            std::fs::read(profile.join("font-cache").join(&hash)).unwrap(),
            std::fs::read(file).unwrap()
        );
        unregister_for_process(file).unwrap();
        eventually("the font is gone from this Mac", || {
            broker.generation() != generation
        });
        // Saved, so its own from here on.
        assert!(picture(&viewer) == installed, "{id} kept its font");
        drop(viewer);
        assert!(app.kernel.close(id));
        made.push((id, path, installed, export));
    }
    assert!(made[0].2 != made[1].2, "the two files draw differently");

    // A Mac without the font: both open at once, each with its own file.
    let open: Vec<_> = made
        .iter()
        .map(|(id, path, ..)| {
            let (session, snapshot) = app.open(id, SessionSource::File(path.clone()));
            let viewer = app.viewer(&snapshot);
            (session, snapshot, viewer)
        })
        .collect();
    let (_, bare) = app.open("bare", SessionSource::New(document("bare", FAMILY)));
    let without = app.viewer(&bare);
    for _ in 0..2 {
        for ((id, _, installed, _), (_, _, viewer)) in made.iter().zip(&open) {
            assert!(picture(viewer) == *installed, "{id} in the viewer");
        }
        let fallback = picture(&without);
        assert!(made.iter().all(|(_, _, installed, _)| *installed != fallback));
    }
    for ((id, _, _, export), (_, snapshot, _)) in made.iter().zip(&open) {
        let again = app.exported(snapshot, &format!("{id}-carried"));
        assert!(again == *export, "{id} in its export");
        assert_eq!(
            app.fonts.look(snapshot.doc_id, &snapshot.document).unwrap(),
            Default::default(),
            "nothing is missing"
        );
    }

    // The project's font wins over the one installed here, only there.
    register_for_process(&other).unwrap();
    eventually("the project without fonts takes the installed one", || {
        picture(&without) == made[1].2
    });
    assert!(picture(&open[0].2) == made[0].2, "one kept its own");
    unregister_for_process(&other).unwrap();
    eventually("the font is gone again", || picture(&without) != made[1].2);

    // What nobody has is named, and said once.
    let report = app.fonts.look(bare.doc_id, &bare.document).unwrap();
    let [notice] = &report.fonts[..] else {
        panic!("{report:?}")
    };
    assert_eq!(
        (notice.family.as_str(), notice.problem, &notice.layers[..]),
        (FAMILY, Problem::Missing, &["Title".to_owned()][..])
    );
    // And what is drawn meanwhile is the font it says.
    let (_, named) = app.open("named", SessionSource::New(document("named", &notice.drawn)));
    let named = app.viewer(&named);
    assert!(picture(&named) == picture(&without), "not drawn in {}", notice.drawn);
    assert_eq!(app.fonts.news(bare.doc_id, "bare").len(), 1);
    assert!(app.fonts.news(bare.doc_id, "bare").is_empty());

    // Saving again without a change writes nothing.
    let before = std::fs::metadata(&made[0].1).unwrap().modified().unwrap();
    let reply = app.kernel.shell(ShellCall::Save(open[0].0.clone())).unwrap();
    assert!(matches!(reply, ShellReply::Saved { .. }));
    assert_eq!(
        std::fs::metadata(&made[0].1).unwrap().modified().unwrap(),
        before
    );

    // Closed, it draws nothing with them any more.
    let document = open[0].1.doc_id;
    drop((open, without));
    assert!(broker.for_project(document).project_fonts().is_some());
    assert!(app.kernel.close("one"));
    assert!(broker.for_project(document).project_fonts().is_none());
}
