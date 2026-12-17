//! HTML files on the canvas: a picture of the page at its viewport for
//! drawing, and a live web view the canvas places over the element while
//! the person uses the page (double-click). A page loads from its file with
//! read access to its folder, so its relative stylesheets, scripts, images
//! and fonts load too, with JavaScript on, in a private data store that
//! keeps nothing between loads. A snapshot blocks remote resource loads;
//! only a live view can load web fonts and scripts from the internet. WebKit runs
//! on the main thread; a snapshot never waits there, it moves on as the run
//! loop turns.
use crate::cg;
use crate::ticket::{self, Promise};
use crate::{Error, Media, Picture, Result, Ticket, Waker};
use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSApplication, NSBackingStoreType, NSWindow, NSWindowCollectionBehavior, NSWindowStyleMask,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{
    NSError, NSNumber, NSPoint, NSRect, NSRunLoop, NSRunLoopCommonModes, NSSize, NSString, NSTimer,
    NSURL,
};
use objc2_web_kit::{
    WKContentRuleList, WKContentRuleListStore, WKContentWorld, WKInactiveSchedulingPolicy,
    WKSnapshotConfiguration, WKWebView, WKWebViewConfiguration, WKWebsiteDataStore,
};
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::ptr::NonNull;
use std::rc::Rc;
use std::time::{Duration, Instant};

/// How long a page may take to load, render and be pictured.
const TIMEOUT: Duration = Duration::from_secs(20);
/// How long a rendered page is left to settle (transitions, late layout)
/// before it is pictured.
const SETTLE: Duration = Duration::from_millis(150);
/// How often a snapshot looks at the page's progress.
const TICK: f64 = 1. / 60.;
/// Waits for the page's web fonts (at most two seconds); answers its title.
/// Not for animation frames: an offscreen page is hidden, and WebKit runs no
/// animation frames for a hidden page.
const RENDERED: &str = "await Promise.race([document.fonts.ready, new Promise(done => setTimeout(done, 2000))]);\n\
    return document.title;";
const OFFLINE_RULES: &str = r#"[
    {"trigger":{"url-filter":"^https?://"},"action":{"type":"block"}},
    {"trigger":{"url-filter":"^wss?://"},"action":{"type":"block"}}
]"#;

type Rules = Option<Retained<WKContentRuleList>>;

#[derive(Default)]
struct PreviewRules {
    compiled: Option<Rules>,
    waiting: Vec<Box<dyn FnOnce(Rules)>>,
}

thread_local! {
    static PREVIEW_RULES: RefCell<PreviewRules> = RefCell::new(PreviewRules::default());
}

fn prepare_rules(mtm: MainThreadMarker, ready: impl FnOnce(Rules) + 'static) {
    if let Some(compiled) = PREVIEW_RULES.with(|state| state.borrow().compiled.clone()) {
        ready(compiled);
        return;
    }
    let compile = PREVIEW_RULES.with(|state| {
        let mut state = state.borrow_mut();
        state.waiting.push(Box::new(ready));
        state.waiting.len() == 1
    });
    if !compile {
        return;
    }

    let complete = |rules: Rules| {
        let waiting = PREVIEW_RULES.with(|state| {
            let mut state = state.borrow_mut();
            state.compiled = Some(rules.clone());
            std::mem::take(&mut state.waiting)
        });
        for ready in waiting {
            ready(rules.clone());
        }
    };
    // SAFETY: WebKit's rule store and its completion run on the main thread.
    unsafe {
        let Some(store) = WKContentRuleListStore::defaultStore(mtm) else {
            complete(None);
            return;
        };
        let block = RcBlock::new(move |rules: *mut WKContentRuleList, _: *mut NSError| {
            complete(Retained::retain(rules));
        });
        store.compileContentRuleListForIdentifier_encodedContentRuleList_completionHandler(
            Some(&NSString::from_str("powermove-storyboard-preview-offline")),
            Some(&NSString::from_str(OFFLINE_RULES)),
            Some(&block),
        );
    }
}

/// The size a page is laid out at and pictured.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Viewport {
    /// CSS pixels.
    pub width: u32,
    pub height: u32,
    /// Device pixels per CSS pixel in the picture: 2 keeps text sharp on a
    /// Retina display at zoom 1.
    pub scale: f64,
}

impl Viewport {
    /// The picture's size in pixels.
    pub fn pixels(&self) -> (usize, usize) {
        let scale = if self.scale.is_finite() && self.scale > 0. {
            self.scale
        } else {
            1.
        };
        (
            ((f64::from(self.width) * scale).round() as usize).max(1),
            ((f64::from(self.height) * scale).round() as usize).max(1),
        )
    }
}

/// A picture of a page.
#[derive(Clone, Debug)]
pub struct Snapshot {
    pub picture: Picture,
    /// The page's `<title>`, if it has one.
    pub title: Option<String>,
}

/// Lays `path` out at `viewport` offscreen and pictures it once it has
/// loaded, its fonts are ready and it has drawn. Called on the main thread,
/// where the ticket is answered as the run loop turns. Dropping the ticket
/// stops the page.
pub fn snapshot(
    mtm: MainThreadMarker,
    media: &Media,
    path: &Path,
    viewport: Viewport,
    waker: Option<Waker>,
) -> Ticket<Result<Snapshot>> {
    let (ticket, promise) = ticket::ticket(waker);
    if let Err(error) = Error::check_file(path) {
        promise.fulfil(Err(error));
        return ticket;
    }
    let path = path.to_path_buf();
    let media = media.clone();
    prepare_rules(mtm, move |rules| {
        if promise.is_cancelled() {
            return;
        }
        let Some(rules) = rules else {
            promise.fulfil(Err(Error::Other("The page’s offline preview couldn’t start.".into())));
            return;
        };
        start_snapshot(mtm, media, path, viewport, &rules, promise);
    });
    ticket
}

fn start_snapshot(
    mtm: MainThreadMarker,
    media: Media,
    path: PathBuf,
    viewport: Viewport,
    rules: &WKContentRuleList,
    promise: Promise<Result<Snapshot>>,
) {
    let web = web_view(mtm, &path, viewport, Some(rules));
    let window = offscreen(mtm, viewport);
    window.setContentView(Some(&web));
    if !NSApplication::sharedApplication(mtm).isHidden() {
        // Ordered in (far off screen) so WebKit draws the page; never while
        // the person hid the app, which ordering a window in would undo.
        window.orderFront(None);
    }
    let job = Rc::new(Job {
        media,
        path,
        viewport,
        web,
        window,
        promise: RefCell::new(Some(promise)),
        stage: Cell::new(Stage::Loading),
        title: RefCell::new(None),
        started: Instant::now(),
        timer: RefCell::new(None),
    });
    let ticking = job.clone();
    let block = RcBlock::new(move |_: NonNull<NSTimer>| tick(&ticking));
    // SAFETY: a repeating timer on this (main) thread's run loop, in the
    // common modes so a snapshot goes on while the person scrolls or drags.
    unsafe {
        let timer = NSTimer::timerWithTimeInterval_repeats_block(TICK, true, &block);
        NSRunLoop::currentRunLoop().addTimer_forMode(&timer, NSRunLoopCommonModes);
        *job.timer.borrow_mut() = Some(timer);
    }
}

/// A web view showing `path`, `viewport` points in size, for the canvas to
/// place over the element (in a `NativeControlSlot`) while the person uses
/// the page.
pub fn live_view(
    mtm: MainThreadMarker,
    path: &Path,
    viewport: Viewport,
) -> Result<Retained<WKWebView>> {
    Error::check_file(path)?;
    Ok(web_view(mtm, path, viewport, None))
}

fn web_view(
    mtm: MainThreadMarker,
    path: &Path,
    viewport: Viewport,
    rules: Option<&WKContentRuleList>,
) -> Retained<WKWebView> {
    // SAFETY: WebKit on the main thread; plain configuration.
    unsafe {
        let configuration = WKWebViewConfiguration::new(mtm);
        configuration.setWebsiteDataStore(&WKWebsiteDataStore::nonPersistentDataStore(mtm));
        if let Some(rules) = rules {
            configuration.userContentController().addContentRuleList(rules);
        }
        configuration
            .defaultWebpagePreferences()
            .setAllowsContentJavaScript(true);
        // A page offscreen or behind others keeps running and drawing.
        configuration
            .preferences()
            .setInactiveSchedulingPolicy(WKInactiveSchedulingPolicy::None);
        let frame = CGRect::new(
            CGPoint::new(0., 0.),
            CGSize::new(
                f64::from(viewport.width.max(1)),
                f64::from(viewport.height.max(1)),
            ),
        );
        let web =
            WKWebView::initWithFrame_configuration(WKWebView::alloc(mtm), frame, &configuration);
        let file = NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()));
        let folder = path.parent().unwrap_or(path);
        let folder = NSURL::fileURLWithPath_isDirectory(
            &NSString::from_str(&folder.to_string_lossy()),
            true,
        );
        web.loadFileURL_allowingReadAccessToURL(&file, &folder);
        web
    }
}

fn offscreen(mtm: MainThreadMarker, viewport: Viewport) -> Retained<NSWindow> {
    let rect = NSRect::new(
        NSPoint::new(-20_000., -20_000.),
        NSSize::new(
            f64::from(viewport.width.max(1)),
            f64::from(viewport.height.max(1)),
        ),
    );
    // SAFETY: a borderless window made and used on the main thread.
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            rect,
            NSWindowStyleMask::Borderless,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    // SAFETY: the window is kept by the job and closed by it.
    unsafe { window.setReleasedWhenClosed(false) };
    window.setIgnoresMouseEvents(true);
    window.setExcludedFromWindowsMenu(true);
    window.setCollectionBehavior(
        NSWindowCollectionBehavior::Transient | NSWindowCollectionBehavior::IgnoresCycle,
    );
    window
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Stage {
    Loading,
    /// Waiting for fonts and frames.
    Rendering,
    Settling(Instant),
    Picturing,
    Done,
}

struct Job {
    media: Media,
    path: PathBuf,
    viewport: Viewport,
    web: Retained<WKWebView>,
    window: Retained<NSWindow>,
    promise: RefCell<Option<Promise<Result<Snapshot>>>>,
    stage: Cell<Stage>,
    title: RefCell<Option<String>>,
    started: Instant,
    timer: RefCell<Option<Retained<NSTimer>>>,
}

fn tick(job: &Rc<Job>) {
    if job.stage.get() == Stage::Done {
        return;
    }
    let wanted = job
        .promise
        .borrow()
        .as_ref()
        .is_some_and(|p| !p.is_cancelled());
    if !wanted {
        finish(job, None);
        return;
    }
    if job.started.elapsed() > TIMEOUT {
        let error = Error::Unreadable {
            path: job.path.clone(),
            detail: "the page took too long to load.".into(),
        };
        finish(job, Some(Err(error)));
        return;
    }
    match job.stage.get() {
        // SAFETY: the job's web view, on the main thread.
        Stage::Loading if unsafe { !job.web.isLoading() && job.web.estimatedProgress() >= 1. } => {
            job.stage.set(Stage::Rendering);
            let rendered = job.clone();
            let block = RcBlock::new(move |title: *mut AnyObject, _: *mut NSError| {
                // SAFETY: WebKit passes the script's answer or null.
                let title = unsafe { title.as_ref() }
                    .and_then(|t| t.downcast_ref::<NSString>())
                    .map(|t| t.to_string())
                    .filter(|t| !t.trim().is_empty());
                *rendered.title.borrow_mut() = title;
                if rendered.stage.get() == Stage::Rendering {
                    rendered.stage.set(Stage::Settling(Instant::now()));
                }
            });
            // SAFETY: a script for the page's own world; WebKit calls the
            // block once, on the main thread.
            unsafe {
                job.web
                    .callAsyncJavaScript_arguments_inFrame_inContentWorld_completionHandler(
                        &NSString::from_str(RENDERED),
                        None,
                        None,
                        &WKContentWorld::pageWorld(MainThreadMarker::from(&*job.web)),
                        Some(&block),
                    );
            }
        }
        Stage::Settling(since) if since.elapsed() >= SETTLE => {
            job.stage.set(Stage::Picturing);
            picture(job);
        }
        _ => {}
    }
}

fn picture(job: &Rc<Job>) {
    let mtm = MainThreadMarker::from(&*job.web);
    let (width, height) = (
        f64::from(job.viewport.width.max(1)),
        f64::from(job.viewport.height.max(1)),
    );
    let (pixels_wide, pixels_high) = job.viewport.pixels();
    // SAFETY: a configuration made and used on the main thread.
    let configuration = unsafe {
        let configuration = WKSnapshotConfiguration::new(mtm);
        configuration.setRect(CGRect::new(
            CGPoint::new(0., 0.),
            CGSize::new(width, height),
        ));
        // A hidden page makes no screen updates to wait for: WebKit paints
        // the snapshot itself.
        configuration.setAfterScreenUpdates(false);
        // The snapshot's width is in points: WebKit draws it at the
        // window's backing scale.
        let backing = job.window.backingScaleFactor().max(1.);
        configuration.setSnapshotWidth(Some(&NSNumber::new_f64(pixels_wide as f64 / backing)));
        configuration
    };
    let pictured = job.clone();
    let block = RcBlock::new(move |image: *mut objc2_app_kit::NSImage, _: *mut NSError| {
        let mut rect = NSRect::new(
            NSPoint::new(0., 0.),
            NSSize::new(pixels_wide as f64, pixels_high as f64),
        );
        // SAFETY: WebKit passes an image or null; the rect picks its best
        // representation.
        let bitmap = unsafe { image.as_ref() }
            .and_then(|image| unsafe {
                image.CGImageForProposedRect_context_hints(&mut rect, None, None)
            })
            .and_then(|image| cg::bitmap(&image, Some((pixels_wide, pixels_high))));
        let result = match bitmap {
            Some(bitmap) => Ok(Snapshot {
                picture: pictured.media.upload(&bitmap),
                title: pictured.title.borrow().clone(),
            }),
            None => Err(Error::Unreadable {
                path: pictured.path.clone(),
                detail: "WebKit couldn’t picture the page.".into(),
            }),
        };
        finish(&pictured, Some(result));
    });
    // SAFETY: the job's web view, on the main thread; WebKit calls the block
    // once.
    unsafe {
        job.web
            .takeSnapshotWithConfiguration_completionHandler(Some(&configuration), &block)
    };
}

/// Stops the page and answers the ticket (unless it was given up).
fn finish(job: &Rc<Job>, result: Option<Result<Snapshot>>) {
    if job.stage.get() == Stage::Done {
        return;
    }
    job.stage.set(Stage::Done);
    let timer = job.timer.borrow_mut().take();
    if let Some(timer) = timer {
        timer.invalidate();
    }
    // SAFETY: the job's web view, on the main thread.
    unsafe { job.web.stopLoading() };
    job.window.setContentView(None);
    job.window.close();
    let promise = job.promise.borrow_mut().take();
    if let (Some(promise), Some(result)) = (promise, result) {
        promise.fulfil(result);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_viewport_names_its_pixels() {
        let viewport = Viewport {
            width: 1440,
            height: 900,
            scale: 2.,
        };
        assert_eq!(viewport.pixels(), (2880, 1800));
        assert_eq!(
            Viewport {
                scale: f64::NAN,
                ..viewport
            }
            .pixels(),
            (1440, 900)
        );
        assert_eq!(
            Viewport {
                width: 0,
                height: 0,
                scale: 1.
            }
            .pixels(),
            (1, 1)
        );
    }
}
