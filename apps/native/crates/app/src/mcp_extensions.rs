//! Main-thread services for windowless MCP extension realms. The production
//! applier lays out hidden measurement elements; no editor or window is shown.
use crate::run_loop_wake::{RunLoopWake, WakeOnDrop};
use objc2::MainThreadMarker;
use pm_compat_host::{
    DomPanelHost, HostEvent, MacDomHost, PanelSlot, PanelSpec, Rect, StoreDataStores, SyncHandler,
    Trust,
};
use pm_compat_runner::host::ExtensionHost;
use pm_render::text::host::RenderFonts;
use serde_json::Value;
use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
    rc::Rc,
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

static HOSTS: Mutex<Vec<Weak<ExtensionHost>>> = Mutex::new(vec![]);
/// The main loop of [`run`], which sleeps while there is no extension host to
/// look after.
static LOOP: Pump = Pump::new();

/// Tells a sleeping loop of new work, from any thread.
struct Pump {
    /// Set while the loop runs.
    wake: Mutex<Option<Arc<RunLoopWake>>>,
    /// An extension host published something, or one of its pages did.
    changed: AtomicBool,
}
impl Pump {
    const fn new() -> Self {
        Self {
            wake: Mutex::new(None),
            changed: AtomicBool::new(false),
        }
    }
    fn set(&self, wake: Option<Arc<RunLoopWake>>) {
        *self.wake.lock().unwrap_or_else(|e| e.into_inner()) = wake;
    }
    fn running(&self) -> bool {
        self.wake.lock().unwrap_or_else(|e| e.into_inner()).is_some()
    }
    fn notify(&self) {
        if let Some(wake) = self.wake.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
            // Before the wake: the turn it starts sees it.
            self.changed.store(true, Ordering::Release);
            wake.wake();
        }
    }
    fn take(&self) -> bool {
        self.changed.swap(false, Ordering::AcqRel)
    }
}

/// How often extension hosts are looked at while they have work, and for
/// [`SETTLE`] after their last: nothing wakes the loop when a page has room
/// again for the batches it refused.
const TURN: Duration = Duration::from_millis(10);
const SETTLE: Duration = Duration::from_secs(2);
/// How often hosts with nothing to do are looked at: [`host_changed`] wakes
/// the loop for their work, so this only lets go of a host that ended.
const QUIET_TURN: Duration = Duration::from_millis(250);
const PANEL: u64 = 1;
const EXPORT: &str = "export:";

pub(crate) fn watch(host: &Arc<ExtensionHost>) {
    if LOOP.running() {
        host.pages_shown_without_a_window();
        HOSTS.lock().unwrap().push(Arc::downgrade(host));
        // After the push: the turn this starts finds the host.
        host_changed();
    }
}

/// Starts a turn for an extension host's new work, from any thread. Does
/// nothing in the app, whose windows look after their own hosts.
pub(crate) fn host_changed() {
    LOOP.notify();
}

/// The longest wait before the next turn: `None` until woken.
fn next_turn(hosts: bool, since_work: Duration) -> Option<Duration> {
    hosts.then_some(if since_work < SETTLE { TURN } else { QUIET_TURN })
}

struct Feedback {
    events: RefCell<Vec<HostEvent>>,
    messages: mpsc::SyncSender<Value>,
}
impl SyncHandler for Feedback {
    fn event(&self, event: HostEvent) {
        let work = matches!(
            event,
            HostEvent::Ready { .. } | HostEvent::ProcessTerminated | HostEvent::FontsLoaded(_)
        );
        self.events.borrow_mut().push(event);
        if work {
            host_changed();
        }
    }
    fn remote_dom(&self, payload: Value) -> pm_compat_host::Result<()> {
        self.messages
            .try_send(payload)
            .map_err(|error| match error {
                mpsc::TrySendError::Full(_) => pm_compat_host::Error::Backpressure,
                mpsc::TrySendError::Disconnected(_) => pm_compat_host::Error::StaleGeneration,
            })
    }
}
struct Page {
    web: MacDomHost,
    feedback: Rc<Feedback>,
    view: u64,
    ready: bool,
}
impl Page {
    fn new(
        host: &ExtensionHost,
        key: &str,
        view: u64,
        stores: &mut StoreDataStores,
    ) -> anyhow::Result<Self> {
        let (tx, rx) = mpsc::sync_channel(128);
        let feedback = Rc::new(Feedback {
            events: RefCell::default(),
            messages: tx,
        });
        let sink: Box<dyn Fn(Value) + Send> = match key.strip_prefix(EXPORT) {
            Some(job) => Box::new(host.export_page_sink(job)),
            None => Box::new(host.page_sink(view)),
        };
        std::thread::spawn(move || {
            while let Ok(message) = rx.recv() {
                sink(message);
            }
        });
        let mut web = MacDomHost::new_remote_dom(
            MainThreadMarker::new().expect("MCP pages stay on main"),
            Trust::Trusted,
            feedback.clone(),
            stores,
            &pm_compat_runner::page_bundle(false, false, false),
        )?;
        web.create(PanelSpec {
            id: PANEL,
            label: "Extension measurements".into(),
        })?;
        // Unattached remote-DOM panels have display:none. A windowless page
        // needs a real layout slot too, even though its NSView is never shown.
        let viewport = Rect::new(0., 0., 1280., 720.);
        web.attach(
            PANEL,
            PanelSlot {
                bounds: viewport,
                clip: viewport,
            },
        )?;
        web.present(viewport)?;
        // Disables WebKit's hidden-page throttling, without parking, attaching,
        // ordering or activating a window.
        web.begin_background_job(false)?;
        Ok(Self {
            web,
            feedback,
            view,
            ready: false,
        })
    }
}
impl Drop for Page {
    fn drop(&mut self) {
        self.web.end_background_job();
    }
}

struct Faces {
    keys: Vec<String>,
    faces: Vec<pm_compat_host::PageFace>,
}
struct Owner {
    host: Weak<ExtensionHost>,
    pages: BTreeMap<String, Page>,
    stores: StoreDataStores,
    wanted: BTreeSet<(String, u16, bool)>,
    faces: Vec<pm_compat_host::PageFace>,
    unavailable: BTreeSet<String>,
    fonts: mpsc::Sender<Faces>,
    resolved: mpsc::Receiver<Faces>,
    /// A page refused batches at the last look.
    waiting: bool,
}
impl Owner {
    fn new(host: Weak<ExtensionHost>) -> Self {
        let (fonts, resolved) = mpsc::channel();
        Self {
            host,
            pages: BTreeMap::new(),
            stores: StoreDataStores::default(),
            wanted: BTreeSet::new(),
            faces: vec![],
            unavailable: BTreeSet::new(),
            fonts,
            resolved,
            waiting: false,
        }
    }
    /// Whether a page is loading, has batches it refused, or serves an export.
    fn busy(&self) -> bool {
        self.waiting || self.pages.iter().any(|(key, page)| !page.ready || key.starts_with(EXPORT))
    }
    /// One look at the host: false once it has ended.
    fn tick(&mut self) -> bool {
        self.waiting = false;
        let Some(host) = self.host.upgrade() else {
            return false;
        };
        let mut running: BTreeMap<String, u64> = host
            .export_pages()
            .into_iter()
            .map(|(job, view)| (format!("{EXPORT}{job}"), view))
            .collect();
        if host.view() != 0 {
            running.insert(String::new(), host.view());
        }
        self.pages
            .retain(|key, page| running.get(key) == Some(&page.view));
        for (key, view) in running {
            if !self.pages.contains_key(&key) {
                match Page::new(&host, &key, view, &mut self.stores) {
                    Ok(mut page) => {
                        let _ = page.web.add_fonts(&self.faces);
                        host.fonts_loaded(
                            &key,
                            self.unavailable
                                .iter()
                                .cloned()
                                .map(Value::String)
                                .collect(),
                        );
                        self.pages.insert(key, page);
                    }
                    Err(error) => eprintln!("MCP extension layout page: {error}"),
                }
            }
        }
        // Font resolution can ask CoreText on main. Resolve on a worker while
        // the main loop continues serving that same broker and WebKit.
        for request in host.take_requests() {
            if request["kind"] != "fonts" {
                continue;
            }
            let wanted: Vec<_> = request["faces"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|face| {
                    let family = face["family"].as_str()?.trim();
                    (!family.is_empty() && family.len() <= 256).then(|| {
                        (
                            family.to_owned(),
                            face["weight"].as_f64().unwrap_or(400.).clamp(1., 1000.) as u16,
                            face["italic"] == true,
                        )
                    })
                })
                .filter(|key| self.wanted.insert(key.clone()))
                .take(256)
                .collect();
            if !wanted.is_empty() {
                let tx = self.fonts.clone();
                std::thread::spawn(move || {
                    let keys = wanted
                        .iter()
                        .map(|(f, w, i)| format!("{f}|{w}|{}", u8::from(*i)))
                        .collect();
                    let _ = tx.send(Faces {
                        keys,
                        faces: crate::text_host::page_faces(&wanted),
                    });
                    host_changed();
                });
            }
        }
        for resolved in self.resolved.try_iter() {
            let unavailable: Vec<Value> = resolved
                .keys
                .iter()
                .filter(|key| !resolved.faces.iter().any(|f| f.key() == **key))
                .map(|key| key.clone().into())
                .collect();
            self.unavailable.extend(
                unavailable
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned),
            );
            for (key, page) in &mut self.pages {
                let _ = page.web.add_fonts(&resolved.faces);
                host.fonts_loaded(key, unavailable.clone().into());
            }
            self.faces.extend(resolved.faces);
        }
        for (key, page) in &mut self.pages {
            for event in page.feedback.events.borrow_mut().drain(..) {
                match event {
                    HostEvent::DockContent { .. }
                    | HostEvent::DockScroll { .. }
                    | HostEvent::DockReveal { .. } => (),
                    HostEvent::GeometryChanged => (),
                    HostEvent::Ready { .. } => page.ready = true,
                    HostEvent::ProcessTerminated => page.ready = false,
                    HostEvent::FontsLoaded(keys) => host.fonts_loaded(key, keys.into()),
                    HostEvent::Failure(code) => eprintln!("MCP extension page: {code}"),
                }
            }
            if !page.ready {
                continue;
            }
            let job = key.strip_prefix(EXPORT);
            let mut batches = match job {
                Some(job) => host.take_export_batches(job),
                None => host.take_batches(page.view),
            };
            while let Some(batch) = batches.front() {
                if batch.present(&mut page.web).is_err() {
                    break;
                }
                batches.pop_front();
            }
            self.waiting |= !batches.is_empty();
            match job {
                Some(job) => host.return_export_batches(job, batches),
                None => {
                    host.return_batches(page.view, batches);
                    // Measurement-only DOM still acknowledges any canvas nodes.
                    for canvas in host.take_canvases() {
                        let _ = page.web.present_canvas(PANEL, &canvas);
                    }
                }
            }
        }
        true
    }
}

/// AppKit and the font registry, started by the first font ask or extension
/// host: a helper that only passes calls on to the app needs neither, and
/// there is one per agent session, for hours.
fn start_services(
    mtm: MainThreadMarker,
    broker: &pm_text::host::FontBroker,
) -> Result<pm_text::host::FontService, String> {
    let app = objc2_app_kit::NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(objc2_app_kit::NSApplicationActivationPolicy::Prohibited);
    app.finishLaunching();
    let service = pm_text::host::FontService::new()?;
    broker.set_generation(service.generation());
    Ok(service)
}

pub(crate) fn run(
    work: impl FnOnce(RenderFonts) -> anyhow::Result<()> + Send + 'static,
) -> anyhow::Result<()> {
    let mtm =
        MainThreadMarker::new().ok_or_else(|| anyhow::anyhow!("MCP services require main"))?;
    let mut service = None;
    let broker = pm_text::host::FontBroker::new();
    let wake = Arc::new(RunLoopWake::for_this_thread()?);
    // Each ask is queued before its wake, so the turn it starts serves it.
    broker.set_wake({
        let wake = wake.clone();
        Arc::new(move || wake.wake())
    });
    let fonts = RenderFonts::new(broker.clone());
    LOOP.set(Some(wake.clone()));
    let finished = Arc::new(AtomicBool::new(false));
    let worker = std::thread::spawn({
        // Dropped last, by a panic too: this thread then stops waiting.
        // `JoinHandle::is_finished` turns true only after that wake.
        let done = WakeOnDrop::new(finished.clone(), wake.clone());
        move || {
            let _done = done;
            work(fonts)
        }
    });
    let mut owners = vec![];
    let mut worked = Instant::now();
    while !finished.load(Ordering::Acquire) {
        objc2::rc::autoreleasepool(|_| {
            let asks = broker.take_asks();
            owners.extend(HOSTS.lock().unwrap().drain(..).map(Owner::new));
            if service.is_none() && !(asks.is_empty() && owners.is_empty()) {
                match start_services(mtm, &broker) {
                    Ok(started) => service = Some(started),
                    Err(error) => eprintln!("MCP font service: {error}"),
                }
            }
            // Without a service the asks are dropped, which answers them.
            if let Some(service) = &mut service {
                pm_text::host::serve(service, asks);
            }
            // Taken before the look: work published during it starts another.
            let changed = LOOP.take();
            owners.retain_mut(Owner::tick);
            if changed || owners.iter().any(Owner::busy) {
                worked = Instant::now();
            }
        });
        // A pool of its own: what the turn released (a closed host's web
        // views) goes now, not after a sleep that can last hours.
        objc2::rc::autoreleasepool(|_| {
            // An idle helper (one per agent session, for hours) sleeps until
            // a font ask, a new host or the worker's end wakes it.
            wake.wait(next_turn(!owners.is_empty(), worked.elapsed()));
        });
    }
    LOOP.set(None);
    worker
        .join()
        .map_err(|_| anyhow::anyhow!("MCP worker panicked"))?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hosts_are_looked_at_often_only_while_they_have_work() {
        assert_eq!(next_turn(false, Duration::ZERO), None);
        assert_eq!(next_turn(false, SETTLE), None);
        assert_eq!(next_turn(true, Duration::ZERO), Some(TURN));
        assert_eq!(next_turn(true, SETTLE), Some(QUIET_TURN));
    }

    /// The quiet wait is a fallback, never what a host's work waits for.
    #[test]
    fn a_hosts_work_ends_the_quiet_wait_at_once() {
        let (done, waited) = mpsc::channel();
        std::thread::spawn(move || {
            // Its own, not the process's: other tests start extension hosts.
            let pump = Arc::new(Pump::new());
            pump.notify();
            assert!(!pump.take(), "nothing runs yet");
            let wake = Arc::new(RunLoopWake::for_this_thread().unwrap());
            pump.set(Some(wake.clone()));
            let work = std::thread::spawn({
                let pump = pump.clone();
                move || {
                    std::thread::sleep(Duration::from_millis(50));
                    pump.notify();
                }
            });
            let started = Instant::now();
            while !pump.take() && started.elapsed().as_secs() < 5 {
                wake.wait(Some(Duration::from_secs(5)));
            }
            work.join().unwrap();
            let _ = done.send(started.elapsed());
        });
        let waited = waited.recv_timeout(Duration::from_secs(20)).unwrap();
        assert!(waited < Duration::from_secs(2), "{waited:?}");
    }

    /// What an extension host publishes wakes the loop: more than the one
    /// wake for the host itself.
    #[test]
    fn a_running_hosts_work_wakes_the_loop() {
        // On its own: the loop is the process's, and other tests start hosts.
        if let Err(ended) = crate::headless_input::tests::alone(
            "mcp_extensions::tests::a_running_hosts_work_wakes_the_loop",
        ) {
            return assert!(ended.success(), "{ended}");
        }
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let extension = root.join("extensions/synthetic");
        std::fs::create_dir_all(&extension).unwrap();
        std::fs::write(
            extension.join("manifest.json"),
            r#"{"id":"synthetic","name":"Synthetic","version":"1.0.0","apiVersion":3}"#,
        )
        .unwrap();
        std::fs::write(extension.join("index.ts"), "export default function(){}").unwrap();
        let actor = pm_kernel::KernelActor::spawn(pm_kernel::KernelConfig::default());
        let kernel = actor.handle();
        let project = r##"{"id":"p","name":"Film","compId":"c","w":64,"h":36,"fps":25,"dur":1,"bg":"#000000","comps":{},"layers":[],"assets":{}}"##;
        kernel
            .open("p", pm_kernel::OpenSource::Untitled(pm_model::json::parse(project).unwrap()))
            .wait()
            .unwrap()
            .unwrap();
        let jobs = crate::mcp_services::EngineJobs::new(
            kernel.clone(),
            Default::default(),
            Default::default(),
            root,
            Default::default(),
        );
        LOOP.set(Some(Arc::new(RunLoopWake::for_this_thread().unwrap())));
        let published = kernel.published("p").unwrap();
        let load = std::thread::spawn(move || {
            let loaded = jobs.resources(&published, true, &|| false).map(|_| ());
            (jobs, loaded)
        });
        let (started, mut wakes) = (Instant::now(), 0);
        while wakes < 2 && started.elapsed() < Duration::from_secs(20) {
            wakes += usize::from(LOOP.take());
            std::thread::sleep(Duration::from_millis(1));
        }
        let (_jobs, loaded) = load.join().unwrap();
        loaded.unwrap();
        assert!(wakes >= 2, "nothing woke the loop for the host's work");
    }
}
