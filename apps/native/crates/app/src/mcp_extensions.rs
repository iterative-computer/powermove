//! Main-thread services for windowless MCP extension realms. The production
//! applier lays out hidden measurement elements; no editor or window is shown.
use crate::run_loop_wake::{RunLoopWake, WakeOnDrop};
#[cfg(target_os = "macos")]
use objc2::MainThreadMarker;
use pm_compat_host::{
    DomPanelHost, HostEvent, MacDomHost, PanelSlot, PanelSpec, Rect, StoreDataStores, SyncHandler,
    Trust,
};
use pm_compat_runner::host::ExtensionHost;
use crate::extension_fonts::{Ask, PageFonts, Resolved};
use pm_render::text::host::RenderFonts;
use pm_text::host::FontsFor;
use serde_json::Value;
use std::{
    cell::RefCell,
    collections::BTreeMap,
    rc::Rc,
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::Duration,
};

static ACTIVE: AtomicBool = AtomicBool::new(false);
static HOSTS: Mutex<Vec<(Weak<ExtensionHost>, u64)>> = Mutex::new(vec![]);
/// Wakes the main loop of [`run`], which sleeps while there is no
/// extension host to look after.
static WAKE: Mutex<Option<Arc<RunLoopWake>>> = Mutex::new(None);
/// How often a live extension host is looked at: nothing wakes this loop for
/// its pages, batches and font requests.
const TURN: Duration = Duration::from_millis(10);
const PANEL: u64 = 1;
const EXPORT: &str = "export:";

pub(crate) fn watch(host: &Arc<ExtensionHost>, doc_id: u64) {
    if ACTIVE.load(Ordering::Acquire) {
        host.pages_shown_without_a_window();
        HOSTS.lock().unwrap().push((Arc::downgrade(host), doc_id));
        // After the push: the turn this starts finds the host.
        if let Some(wake) = WAKE.lock().unwrap().as_ref() {
            wake.wake();
        }
    }
}

struct Feedback {
    events: RefCell<Vec<HostEvent>>,
    messages: mpsc::SyncSender<Value>,
}
impl SyncHandler for Feedback {
    fn event(&self, event: HostEvent) {
        self.events.borrow_mut().push(event);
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
    #[cfg(target_os = "macos")]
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

struct Owner {
    host: Weak<ExtensionHost>,
    pages: BTreeMap<String, Page>,
    stores: StoreDataStores,
    /// The faces of each page, by its key.
    fonts: BTreeMap<String, PageFonts>,
    answers: mpsc::Sender<(String, Resolved)>,
    resolved: mpsc::Receiver<(String, Resolved)>,
}
impl Owner {
    fn new((host, doc_id): (Weak<ExtensionHost>, u64)) -> Self {
        let (answers, resolved) = mpsc::channel();
        let fonts = PageFonts::new(FontsFor::Project(doc_id));
        Self {
            host,
            pages: BTreeMap::new(),
            stores: StoreDataStores::default(),
            fonts: BTreeMap::from([(String::new(), fonts)]),
            answers,
            resolved,
        }
    }
    fn resolve(&self, key: String, ask: Ask) {
        let answers = self.answers.clone();
        std::thread::spawn(move || {
            let _ = answers.send((key, ask.resolve()));
        });
    }
    fn tick(&mut self) -> bool {
        let Some(host) = self.host.upgrade() else {
            return false;
        };
        let mut running: BTreeMap<String, u64> = BTreeMap::new();
        for (job, view, fonts) in host.export_pages() {
            let key = format!("{EXPORT}{job}");
            (self.fonts.entry(key.clone())).or_insert_with(|| PageFonts::new(fonts));
            running.insert(key, view);
        }
        if host.view() != 0 {
            running.insert(String::new(), host.view());
        }
        self.pages
            .retain(|key, page| running.get(key) == Some(&page.view));
        self.fonts
            .retain(|key, _| key.is_empty() || running.contains_key(key));
        // Without WebKit there is no page to measure in.
        #[cfg(target_os = "macos")]
        for (key, view) in running {
            if !self.pages.contains_key(&key) {
                match Page::new(&host, &key, view, &mut self.stores) {
                    Ok(mut page) => {
                        let fonts = &self.fonts[&key];
                        let _ = page.web.set_fonts(&fonts.faces);
                        host.fonts_loaded(&key, fonts.unavailable());
                        self.pages.insert(key, page);
                    }
                    Err(error) => eprintln!("MCP extension layout page: {error}"),
                }
            }
        }
        // Font resolution can ask CoreText on main. Resolve on a worker while
        // the main loop continues serving that same broker and WebKit.
        let mut asks: Vec<(String, Ask)> = (self.fonts.iter_mut())
            .filter_map(|(key, fonts)| Some((key.clone(), fonts.changed()?)))
            .collect();
        for request in host.take_requests() {
            if request["kind"] != "fonts" {
                continue;
            }
            let key = request["job"].as_str().map_or(String::new(), |job| format!("{EXPORT}{job}"));
            if let Some(fonts) = self.fonts.get_mut(&key)
                && fonts.want(&request["faces"])
            {
                asks.extend(fonts.missing().map(|ask| (key, ask)));
            }
        }
        for (key, ask) in asks {
            self.resolve(key, ask);
        }
        for (key, resolved) in self.resolved.try_iter() {
            let Some(fonts) = self.fonts.get_mut(&key) else {
                continue;
            };
            let settled = fonts.take(resolved);
            if let Some(page) = self.pages.get_mut(&key) {
                let _ = page.web.set_fonts(&fonts.faces);
            }
            if let Some(settled) = settled {
                host.fonts_loaded(&key, settled);
            }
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

pub(crate) fn run(
    work: impl FnOnce(RenderFonts) -> anyhow::Result<()> + Send + 'static,
) -> anyhow::Result<()> {
    #[cfg(target_os = "macos")]
    {
        let mtm = MainThreadMarker::new()
            .ok_or_else(|| anyhow::anyhow!("MCP services require main"))?;
        let app = objc2_app_kit::NSApplication::sharedApplication(mtm);
        app.setActivationPolicy(objc2_app_kit::NSApplicationActivationPolicy::Prohibited);
        app.finishLaunching();
    }
    let mut service = pm_text::host::FontService::new().map_err(anyhow::Error::msg)?;
    let broker = pm_text::host::FontBroker::new();
    broker.set_generation(service.generation());
    let wake = Arc::new(RunLoopWake::for_this_thread()?);
    // Each ask is queued before its wake, so the turn it starts serves it.
    broker.set_wake({
        let wake = wake.clone();
        Arc::new(move || wake.wake())
    });
    let fonts = RenderFonts::new(broker.clone());
    *WAKE.lock().unwrap() = Some(wake.clone());
    ACTIVE.store(true, Ordering::Release);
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
    while !finished.load(Ordering::Acquire) {
        crate::gpui_system::pool(|| {
            pm_text::host::serve(&mut service, broker.take_asks());
            owners.extend(HOSTS.lock().unwrap().drain(..).map(Owner::new));
            owners.retain_mut(Owner::tick);
        });
        // A pool of its own: what the turn released (a closed host's web
        // views) goes now, not after a sleep that can last hours.
        crate::gpui_system::pool(|| {
            // An idle helper (one per agent session, for hours) sleeps until
            // a font ask, a new host or the worker's end wakes it.
            wake.wait((!owners.is_empty()).then_some(TURN));
        });
    }
    ACTIVE.store(false, Ordering::Release);
    *WAKE.lock().unwrap() = None;
    worker
        .join()
        .map_err(|_| anyhow::anyhow!("MCP worker panicked"))?
}
