//! Text an extension draws is in its project's fonts: a queued export's in
//! the ones the project had when it was queued, the open project's in new
//! ones as soon as a pull or "Use This Mac's Version" changes them.
//!
//! This binary keeps the main thread to serve the font registry, as the app
//! does. The font is a fixture registered for this process only.
#[path = "../src/extension_fonts.rs"]
mod extension_fonts;
#[allow(dead_code)]
#[path = "../src/raster_overrides.rs"]
mod raster_overrides;
#[allow(dead_code)]
#[path = "../src/text_host.rs"]
mod text_host;
mod diag {
    pub fn enabled() -> bool {
        false
    }
    pub fn line(_: serde_json::Value) {}
}

use extension_fonts::{PageFonts, canvas_text};
use pm_compat_runner::host::{ExtensionHost, HostConfig};
use pm_engine_service::jobs::{ExportHandle, ExportRequest, JobSession};
use pm_engine_service::project_fonts::ProjectFontHost;
use pm_engine_service::{EngineService, Output, Viewer, ViewerConfig};
use pm_kernel::{KernelActor, KernelConfig, KernelHandle, OpenSource, Published};
use pm_protocol::common::TICKS_PER_SECOND;
use pm_render::text::host::RenderFonts;
use pm_text::host::{FontBroker, FontService, FontsFor, serve};
use pm_text::project_fonts::FontsLock;
use pm_text::system_fonts::{register_for_process, unregister_for_process};
use raster_overrides::{ExportWaiting, OverrideWindows, Overrides};
use serde_json::json;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// The fixture's family: no Mac has it installed.
const FAMILY: &str = "Recorder Test";

/// Draws every text layer itself: its words on a canvas, and beside them the
/// layer as the engine paints it.
const EXTENSION: &str = "export default function(api: any){
  const base=api.services.get('raster');
  api.services.register('raster',(L: any,...rest: any[])=>{
    const under=base(L,...rest);
    if(L.type!=='text')return under;
    const c=document.createElement('canvas');c.width=640;c.height=320;
    const x=c.getContext('2d');
    x.fillStyle='#ff0000';x.font='120px \"Recorder Test\"';x.fillText('ABBA',0,140);
    x.drawImage(under.cv,0,160);
    return {cv:c,w:640,h:320,anchorX:320,anchorY:160}})}";

fn main() {
    // Extensions of this kind run only on the Mac so far.
    if !cfg!(target_os = "macos") {
        return;
    }
    let broker = FontBroker::new();
    broker.set_wake(Arc::new(|| {}));
    let mut fonts = FontService::new().expect("the main thread's font service");
    let scenario = std::thread::spawn({
        let broker = broker.clone();
        move || an_extensions_text_is_in_its_projects_fonts(broker)
    });
    while !scenario.is_finished() {
        #[cfg(target_os = "macos")]
        {
            let until = objc2_foundation::NSDate::dateWithTimeIntervalSinceNow(0.005);
            objc2_foundation::NSRunLoop::mainRunLoop().runUntilDate(&until);
        }
        serve(&mut fonts, broker.take_asks());
        std::thread::sleep(Duration::from_millis(1));
    }
    if scenario.join().is_err() {
        std::process::exit(101);
    }
    println!("test an_extensions_text_is_in_its_projects_fonts ... ok");
}

fn eventually(what: &str, mut done: impl FnMut() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(start.elapsed() < Duration::from_secs(60), "never: {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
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

/// A project with its window: a viewer, and its extensions.
struct Window {
    kernel: KernelHandle,
    host: ExtensionHost,
    overrides: Overrides,
    pages: PageFonts,
    viewer: Viewer,
    published: Arc<Published>,
}

impl Window {
    /// Its extensions start before the project has opened, as the app's do.
    fn open(kernel: &KernelHandle, engine: &EngineService, broker: &FontBroker, dir: &Path) -> Self {
        let mut overrides = Overrides::new(
            engine,
            kernel.clone(),
            "p".into(),
            OverrideWindows::default(),
        );
        let host = ExtensionHost::start(HostConfig {
            kernel: kernel.clone(),
            project: "p".into(),
            roots: vec![dir.join("extensions")],
            cache: dir.join("cache"),
            owner: None,
            text: Some(canvas_text(broker.clone(), kernel.clone(), "p".into())),
            frames: None,
            rasters: Some(overrides.hooks()),
            clipboard: None,
            vars: None,
            wake: Arc::new(|| ()),
        });
        overrides.connect(host.raster_inbox());
        let project = json!({
            "id":"p","name":"P","compId":"c","w":640,"h":360,"fps":30,"dur":1,"bg":"#000000",
            "assets":{},"comps":{},
            "layers":[{"id":"title","type":"text","name":"Title","from":0,"dur":1,"on":true,
                "d":{"text":"ABBA","font":FAMILY,"size":120,"color":"#FFFFFF"},
                "p":{"position.x":{"v":320,"kf":[]},"position.y":{"v":180,"kf":[]},
                     "scale.x":{"v":100,"kf":[]},"scale.y":{"v":100,"kf":[]},
                     "opacity":{"v":100,"kf":[]}},"fx":[],"masks":[]}]
        });
        let project = pm_model::json::parse(&project.to_string()).unwrap();
        kernel
            .open("p", OpenSource::Untitled(project))
            .wait()
            .unwrap()
            .unwrap();
        let published = kernel.published("p").unwrap();
        overrides.opened(engine, &published);
        let viewer = engine
            .viewer(ViewerConfig {
                composition: published.snapshot.open_comp().unwrap(),
                snapshot: published.snapshot.clone(),
                media: Default::default(),
                output: Output {
                    width: 640,
                    height: 360,
                    display: 0,
                    headroom: 1.,
                    crop: None,
                },
                #[cfg(target_os = "macos")]
                layer: None,
                rate: pm_time::Rate::FPS_30,
                end: Some(TICKS_PER_SECOND),
                audio: false,
            })
            .unwrap();
        eventually("the extension runs", || host.is_ready());
        Window {
            kernel: kernel.clone(),
            pages: PageFonts::new(FontsFor::Project(published.snapshot.doc_id)),
            host,
            overrides,
            viewer,
            published,
        }
    }

    /// What the app does when it is woken: the pages take the fonts again,
    /// and the realm draws again with them.
    fn drain(&mut self) {
        if let Some(ask) = self.pages.changed()
            && let Some(settled) = self.pages.take(ask.resolve())
        {
            self.host.fonts_loaded("", settled);
        }
    }

    /// The viewer's picture once it is `wanted`, or the one it settles on.
    fn picture(&mut self, wanted: impl Fn(&[[f64; 3]]) -> bool, what: &str) -> Vec<[f64; 3]> {
        let mut pixels = vec![];
        self.viewer.capture_next().unwrap();
        eventually(what, || {
            self.drain();
            let status = self.viewer.status();
            assert!(status.error.is_none(), "{:?}", status.error);
            if let Some(got) = status.frame.and_then(|f| f.pixels) {
                pixels = got;
                self.viewer.capture_next().unwrap();
            }
            wanted(&pixels)
        });
        pixels
    }

    fn export(&self, dir: &Path, name: &str, fonts: &ProjectFontHost) -> ExportRequest {
        use pm_protocol::{color::*, common::*, priority::*};
        let snapshot = &self.published.snapshot;
        let settings = ExportSettings {
            format: ExportFormat::PngSequence { sixteen_bit: false },
            alpha: AlphaOutput::None,
            quality: QualityTier::High,
            size: Size::new(640, 360),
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
        let mut request = ExportRequest::new(
            name.into(),
            snapshot,
            JobSpec::Export {
                session: SessionId::new(1).unwrap(),
                composition: snapshot.open_comp().unwrap().as_str().into(),
                settings,
            },
            Default::default(),
            dir.join(name),
        )
        .unwrap();
        request.use_fonts(fonts.freeze(snapshot.doc_id, &snapshot.document).unwrap());
        request
    }

    /// Runs an export now, however long ago it was asked for: its frame.
    fn run(&self, request: ExportRequest, to: &Path) -> Vec<u8> {
        let mut session = JobSession::new(request);
        let waiting: ExportWaiting =
            (self.overrides.jobs()).pin(&mut session, &self.published, false);
        let status = ExportHandle::start(&engine_program(), session)
            .unwrap()
            .wait()
            .unwrap();
        drop(waiting);
        assert_eq!(
            status.state,
            pm_protocol::priority::JobState::Done,
            "{:?}",
            status.error
        );
        let frame = std::fs::read_dir(to).unwrap().next().unwrap().unwrap();
        std::fs::read(frame.path()).unwrap()
    }
}

/// The app's own helper, built beside this test.
fn engine_program() -> PathBuf {
    let this = std::env::current_exe().unwrap();
    let program = this.ancestors().nth(2).unwrap().join("pm-engine-service");
    assert!(program.is_file(), "build pm-engine-service first");
    program
}

/// How many pixels are red (the canvas) and white (the layer under it).
fn inks(pixels: &[[f64; 3]]) -> (usize, usize) {
    let red = pixels.iter().filter(|p| p[0] > 0.5 && p[1] < 0.2).count();
    let white = pixels.iter().filter(|p| p[0] > 0.5 && p[1] > 0.5).count();
    (red, white)
}

fn an_extensions_text_is_in_its_projects_fonts(broker: FontBroker) {
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path();
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../recorder/tests/fixtures/recorder-test.ttf");
    let one = std::fs::read(fixture).unwrap();
    let two = halved(&one);
    let installed = dir.join("one.ttf");
    std::fs::write(&installed, &one).unwrap();
    let extension = dir.join("extensions/wrap");
    std::fs::create_dir_all(&extension).unwrap();
    std::fs::write(
        extension.join("manifest.json"),
        r#"{"id":"wrap","name":"Wrap","version":"1.0.0","apiVersion":3}"#,
    )
    .unwrap();
    std::fs::write(extension.join("index.ts"), EXTENSION).unwrap();

    let render = RenderFonts::new(broker.clone());
    let text = text_host::text_host(&render);
    let host = text_host::project_font_host(&render, dir);
    let fonts = text_host::project_fonts().unwrap().clone();
    let engine = EngineService::start_with_fonts(
        pm_gpu::Gpu::new("extension-fonts-test").unwrap(),
        render,
        None,
    )
    .unwrap();
    let actor = KernelActor::spawn(KernelConfig {
        text: Some(text),
        fonts: Some(host),
        ..Default::default()
    });

    register_for_process(&installed).unwrap();
    let mut window = Window::open(&actor.handle(), &engine, &broker, dir);
    let doc_id = window.published.snapshot.doc_id;
    let before = window.picture(
        |p| {
            let (red, white) = inks(p);
            red > 1000 && white > 1000
        },
        "the extension drew the layer",
    );
    // The project carries the font, and this Mac has it no more.
    let locked = fonts.lock(doc_id, &window.published.snapshot.document).unwrap();
    let hash = pm_text::project_fonts::sha256_hex(&one);
    fonts.register(doc_id, locked.lock.clone(), &|_| Some(one.clone()));
    let generation = broker.generation();
    unregister_for_process(&installed).unwrap();
    eventually("the font is gone from this Mac", || {
        broker.generation() != generation
    });
    window.picture(|p| p == before, "the project kept its font");

    // Queued twice: one runs now, one after the project's font has changed.
    let now = window.export(dir, "now", &fonts);
    let later = window.export(dir, "later", &fonts);
    let was = window.run(now, &dir.join("now"));

    // A pull brings another file of the font.
    let other = pm_text::project_fonts::sha256_hex(&two);
    let lock = locked.lock.to_value().to_string().replace(&hash, &other);
    let (lock, unread) = FontsLock::from_value(&serde_json::from_str(&lock).unwrap());
    assert!(unread.is_empty());
    let refused = fonts.register(doc_id, lock, &|_| Some(two.clone()));
    assert!(refused.is_empty(), "{refused:?}");
    let (red, white) = inks(&before);
    let half = |a: usize, b: usize| a * 3 < b * 2;
    let pulled = window.picture(
        |p| {
            let now = inks(p);
            now.0 > 100 && half(now.0, red) && now.1 > 100 && half(now.1, white)
        },
        "the canvas and the layer under it are in the pulled font",
    );
    assert!(window.run(later, &dir.join("later")) == was, "as it was queued");
    let current = window.export(dir, "current", &fonts);
    assert!(window.run(current, &dir.join("current")) != was);

    // "Use This Mac's Version": the family installed here takes its place.
    register_for_process(&installed).unwrap();
    window.picture(|p| p == pulled, "the project's own font still wins");
    fonts.accept(doc_id, FAMILY);
    window.picture(|p| p == before, "this Mac's font");

    drop(window);
    unregister_for_process(&installed).unwrap();
    actor.shutdown();
}
