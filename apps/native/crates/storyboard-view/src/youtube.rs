//! YouTube videos on the board. A pasted or dropped link becomes the video's
//! element at once, and the video comes down in the background with yt-dlp:
//! its title, channel and thumbnail first, then the file itself, H.264 with
//! its sound, into the folder beside the storyboard. The tile shows how far
//! it has come and, if it fails, why in a sentence; once it lands the
//! element plays like any footage. What lands is settled into the board
//! without an undo step, so undo takes back the paste, never the download.
use crate::{board::Author as By, canvas::Canvas, media};
use block2::RcBlock;
use gpui::*;
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, rc::Retained, runtime::ProtocolObject};
use objc2_app_kit::{
    NSAccessibility, NSAlert, NSAlertFirstButtonReturn, NSButton, NSControlTextEditingDelegate, NSModalResponse, NSTextField,
    NSTextFieldDelegate, NSWindow,
};
use objc2_foundation::{NSNotification, NSObject, NSObjectProtocol, NSSize, NSString};
use pm_storyboard::{Download, Element, Id, Kind, Op};
use pm_storyboard_media::youtube::{Cancel, Progress, Stage};
use serde_json::{Map, Value};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{Mutex, PoisonError},
};

/// Videos being fetched in this process, by video and the folder they land
/// in: a board showing in two windows fetches each video once, and another
/// board fetches its own copy beside itself at the same time. Each holds
/// what tells the canvases it turned away when it ends.
static RUNNING: Mutex<BTreeMap<(String, PathBuf), async_channel::Receiver<()>>> = Mutex::new(BTreeMap::new());

/// A download under way, held by the thread fetching it and let go of as
/// it ends, however it ends: the canvases it turned away hear it then.
struct Claim {
    key: (String, PathBuf),
    /// Closes, as it goes, the channel the turned-away canvases wait on.
    _ended: async_channel::Sender<()>,
}

impl Drop for Claim {
    fn drop(&mut self) {
        RUNNING.lock().unwrap_or_else(PoisonError::into_inner).remove(&self.key);
    }
}

/// Claims the download of `video` into `folder`, or, while another canvas
/// is fetching it there, what tells when that one ends.
fn claim(video: &str, folder: &Path) -> Result<Claim, async_channel::Receiver<()>> {
    let mut running = RUNNING.lock().unwrap_or_else(PoisonError::into_inner);
    let key = (video.to_owned(), folder.to_owned());
    if let Some(ended) = running.get(&key) {
        return Err(ended.clone());
    }
    let (ended, waiting) = async_channel::bounded(1);
    running.insert(key.clone(), waiting);
    Ok(Claim { key, _ended: ended })
}

/// A download under way, or one that failed in this session.
pub struct Fetch {
    progress: Option<Progress>,
    failed: Option<String>,
    cancel: Cancel,
}

impl Fetch {
    /// What it is doing, for the tile, in the person's words: everything
    /// before the video itself comes down is preparing.
    pub fn label(&self) -> String {
        match &self.progress {
            Some(Progress { stage: Stage::Downloading, fraction }) => match fraction {
                Some(f) => format!("Downloading… {:.0}%", (f * 100.).clamp(0., 100.)),
                None => "Downloading…".into(),
            },
            Some(Progress { stage: Stage::Combining, .. }) => "Finishing…".into(),
            _ => "Preparing download…".into(),
        }
    }

    /// How far the download itself has come (0–1), while it is known.
    pub fn fraction(&self) -> Option<f64> {
        self.progress.filter(|p| p.stage == Stage::Downloading).and_then(|p| p.fraction)
    }

    /// Why it failed, as a sentence.
    pub fn failure(&self) -> Option<&str> {
        self.failed.as_deref()
    }
}

/// The board's YouTube downloads, by video id.
#[derive(Default)]
pub struct Downloads {
    fetches: HashMap<String, Fetch>,
    /// Videos another canvas is fetching into this board's folder (the
    /// board in another window), until that download ends.
    elsewhere: HashSet<String>,
    /// The board version last looked through for videos to download.
    seen: Option<u64>,
}

impl Downloads {
    /// The download of `video`, for the paint.
    pub fn get(&self, video: &str) -> Option<&Fetch> {
        self.fetches.get(video)
    }
}

impl Drop for Downloads {
    fn drop(&mut self) {
        for fetch in self.fetches.values() {
            fetch.cancel.cancel();
        }
    }
}

/// What a fetch reports, on the main thread.
enum Report {
    Progress(String, Progress),
    /// The video's facts and thumbnail (title, channel, seconds, thumbnail path).
    Facts(String, Option<String>, Option<String>, Option<f64>, Option<String>),
    Landed(String, pm_storyboard::Media),
    Failed(String, String),
}

/// The video an element shows: its id, from the link when it has none.
pub fn video_of(k: &pm_storyboard::Youtube) -> Option<String> {
    if k.video.is_empty() {
        pm_storyboard::video_id(&k.url).map(str::to_string)
    } else {
        Some(k.video.clone())
    }
}

/// Whether `text` is a link to one YouTube video, and nothing else.
pub fn is_link(text: &str) -> bool {
    let text = text.trim();
    !text.contains(char::is_whitespace) && pm_storyboard::video_id(text).is_some()
}

/// The element a YouTube link becomes, its middle at `at`, waiting to
/// download.
pub fn element_for(link: &str, id: Id, at: (f64, f64)) -> Option<Element> {
    let link = link.trim();
    if !is_link(link) {
        return None;
    }
    let video = pm_storyboard::video_id(link)?.to_owned();
    let (w, h) = (480., 270.);
    let kind = Kind::Youtube(pm_storyboard::Youtube {
        url: link.to_owned(),
        video,
        download: Download::Downloading,
        ..Default::default()
    });
    Some(Element::new(id, at.0 - w / 2., at.1 - h / 2., w, h, kind))
}

/// How wide the link sheet's field is, points: a whole watch link shows.
const LINK_FIELD: f64 = 300.;

define_class!(
    /// Turns the link sheet's Insert button on while its field holds a
    /// YouTube link.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "PMStoryboardLinkCheck"]
    #[ivars = Retained<NSButton>]
    pub struct LinkCheck;

    unsafe impl NSObjectProtocol for LinkCheck {}

    unsafe impl NSControlTextEditingDelegate for LinkCheck {
        #[unsafe(method(controlTextDidChange:))]
        fn text_changed(&self, note: &NSNotification) {
            let text = note.object().and_then(|o| o.downcast::<NSTextField>().ok()).map(|f| f.stringValue().to_string());
            self.ivars().setEnabled(text.is_some_and(|t| is_link(&t)));
        }
    }

    unsafe impl NSTextFieldDelegate for LinkCheck {}
);

impl LinkCheck {
    fn new(mtm: MainThreadMarker, insert: Retained<NSButton>) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(insert);
        // SAFETY: a plain NSObject subclass's init.
        unsafe { msg_send![super(this), init] }
    }
}

/// The sheet that asks for a YouTube link, held while it is open.
pub struct LinkSheet {
    _alert: Retained<NSAlert>,
    _check: Retained<LinkCheck>,
}

impl LinkSheet {
    /// Opens on `window` with `copied` filled in. `done` gets the link
    /// when the person inserts it, or nothing when they cancel; Insert
    /// stays off until the field holds a YouTube link.
    fn open(mtm: MainThreadMarker, window: &NSWindow, copied: Option<&str>, done: impl Fn(Option<String>) + 'static) -> Self {
        let alert = NSAlert::new(mtm);
        alert.setMessageText(&NSString::from_str("Insert a YouTube Video"));
        alert.setInformativeText(&NSString::from_str(
            "Paste a YouTube link. Powermove saves the video beside this storyboard.",
        ));
        let insert = alert.addButtonWithTitle(&NSString::from_str("Insert"));
        alert.addButtonWithTitle(&NSString::from_str("Cancel"));
        let field = NSTextField::textFieldWithString(&NSString::from_str(copied.unwrap_or_default()), mtm);
        field.setPlaceholderString(Some(&NSString::from_str("https://www.youtube.com/watch?v=…")));
        field.setAccessibilityLabel(Some(&NSString::from_str("YouTube link")));
        field.setFrameSize(NSSize::new(LINK_FIELD, field.fittingSize().height));
        insert.setEnabled(copied.is_some_and(is_link));
        let check = LinkCheck::new(mtm, insert);
        // SAFETY: the sheet holds `check` as long as it holds the field.
        unsafe { field.setDelegate(Some(ProtocolObject::from_ref(&*check))) };
        alert.setAccessoryView(Some(&field));
        alert.layout();
        alert.window().setInitialFirstResponder(Some(&field));
        let read = field.clone();
        let handler = RcBlock::new(move |response: NSModalResponse| {
            let link = read.stringValue().to_string();
            done((response == NSAlertFirstButtonReturn && is_link(&link)).then(|| link.trim().to_owned()));
        });
        alert.beginSheetModalForWindow_completionHandler(window, Some(&handler));
        Self { _alert: alert, _check: check }
    }
}

impl Canvas {
    /// Asks for a YouTube link in a sheet on the window, with the one on
    /// the pasteboard filled in; the video lands in the middle of the view
    /// and starts downloading.
    pub(crate) fn ask_for_video(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.link_sheet.is_some() {
            return;
        }
        let Some(mtm) = MainThreadMarker::new() else { return };
        let Some(ns_window) = crate::chrome::gpui_view(window).and_then(|v| v.window()) else { return };
        let copied = cx
            .read_from_clipboard()
            .and_then(|c| c.text())
            .map(|t| t.trim().to_owned())
            .filter(|t| is_link(t));
        let (tx, rx) = async_channel::bounded::<Option<String>>(1);
        let sheet = LinkSheet::open(mtm, &ns_window, copied.as_deref(), move |link| {
            let _ = tx.try_send(link);
        });
        self.link_sheet = Some(sheet);
        cx.spawn(async move |this, cx| {
            let link = rx.recv().await.ok().flatten();
            let _ = this.update(cx, |c, cx| {
                c.link_sheet = None;
                if let Some(link) = link {
                    c.add_video(&link, cx);
                }
            });
        })
        .detach();
    }

    /// The video at `link` in the free place nearest the middle of the
    /// view, beside the work there, selected and in view, as one undo step;
    /// its download starts with the next paint.
    fn add_video(&mut self, link: &str, cx: &mut Context<Self>) {
        let at = self.view_middle();
        let id = self.board.read(cx).shared().fresh_id();
        let Some(mut element) = element_for(link, id, at) else { return };
        let spot = self.free_place(crate::geometry::element_rect(&element), cx);
        (element.x, element.y) = (spot.x, spot.y);
        self.add_and_select(vec![Op::Add { element, index: None }], cx);
        self.set_tool(crate::tool::Tool::Select, cx);
        self.reveal(spot, cx);
    }

    /// Starts the downloads the board is waiting on: each YouTube video
    /// neither landed nor failed, once per video.
    pub(crate) fn sync_downloads(&mut self, cx: &mut Context<Self>) {
        let board = self.board.read(cx);
        let version = board.version();
        if self.downloads.seen == Some(version) {
            return;
        }
        self.downloads.seen = Some(version);
        let folder = crate::import::media_folder(board.path(), board.name());
        let doc = board.shared();
        let mut waiting: Vec<(String, String, bool)> = Vec::new();
        for e in doc.elements() {
            let Kind::Youtube(k) = &e.kind else { continue };
            if !matches!(k.download, Download::None | Download::Downloading) {
                continue;
            }
            let Some(video) = video_of(k) else { continue };
            if self.downloads.fetches.contains_key(&video)
                || self.downloads.elsewhere.contains(&video)
                || waiting.iter().any(|w| w.0 == video)
            {
                continue;
            }
            waiting.push((video, k.url.clone(), k.title.is_some()));
        }
        let pending: Vec<Op> = doc
            .elements()
            .iter()
            .filter(|e| matches!(&e.kind, Kind::Youtube(k) if k.download == Download::None))
            .filter(|e| matches!(&e.kind, Kind::Youtube(k) if video_of(k).is_some_and(|v| waiting.iter().any(|w| w.0 == v))))
            .map(|e| update(e.id, [("download", Value::from("downloading"))]))
            .collect();
        drop(doc);
        for (video, url, _) in waiting {
            self.start_download(video, url, folder.clone(), cx);
        }
        if !pending.is_empty() {
            self.settle(pending, cx);
        }
    }

    /// Fetches `video` from `url` into `folder` on a thread of its own.
    /// While another canvas is fetching it there (this board in another
    /// window), what that one lands, or its failure, reaches this canvas
    /// through the board; once it ends this canvas looks again, and fetches
    /// the video itself if it ended with neither (its window closed).
    fn start_download(&mut self, video: String, url: String, folder: PathBuf, cx: &mut Context<Self>) {
        let Some(services) = media::services() else { return };
        let claim = match claim(&video, &folder) {
            Ok(claim) => claim,
            Err(ended) => {
                self.downloads.elsewhere.insert(video.clone());
                cx.spawn(async move |this, cx| {
                    let _ = ended.recv().await;
                    let _ = this.update(cx, |c, cx| {
                        c.downloads.elsewhere.remove(&video);
                        c.downloads.seen = None;
                        cx.notify();
                    });
                })
                .detach();
                return;
            }
        };
        let cancel = Cancel::new();
        self.downloads.fetches.insert(video.clone(), Fetch { progress: None, failed: None, cancel: cancel.clone() });
        let (tx, rx) = async_channel::unbounded::<Report>();
        cx.spawn(async move |this, cx| {
            while let Ok(report) = rx.recv().await {
                if this.update(cx, |c, cx| c.on_report(report, cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
        let thread_video = video.clone();
        let spawned = std::thread::Builder::new().name("storyboard-youtube".into()).spawn(move || {
            let video = thread_video;
            let report = |r: Report| {
                let _ = tx.try_send(r);
            };
            let result = fetch(services, &video, &url, &folder, &cancel, &report);
            let report = match result {
                Ok(media) => Report::Landed(video.clone(), media),
                Err(e) => Report::Failed(video.clone(), e.to_string()),
            };
            if !cancel.is_cancelled() {
                let _ = tx.try_send(report);
            }
            drop(claim);
        });
        if spawned.is_err()
            && let Some(fetch) = self.downloads.fetches.get_mut(&video)
        {
            fetch.failed = Some("The download couldn’t start.".into());
        }
    }

    fn on_report(&mut self, report: Report, cx: &mut Context<Self>) {
        match report {
            Report::Progress(video, progress) => {
                if let Some(fetch) = self.downloads.fetches.get_mut(&video) {
                    fetch.progress = Some(progress);
                }
            }
            Report::Facts(video, title, channel, duration, thumbnail) => {
                let mut fields = Vec::new();
                fields.extend(title.map(|t| ("title", Value::from(t))));
                fields.extend(channel.map(|c| ("channel", Value::from(c))));
                fields.extend(duration.filter(|d| d.is_finite() && *d >= 0.).map(|d| ("duration", Value::from(d))));
                fields.extend(thumbnail.map(|t| ("thumbnail", Value::from(t))));
                let ops = self.updates_for(&video, &fields, cx);
                self.settle(ops, cx);
            }
            Report::Landed(video, landed) => {
                self.downloads.fetches.remove(&video);
                let media = serde_json::to_value(&landed).unwrap_or(Value::Null);
                let ops = self.updates_for(&video, &[("media", media), ("download", Value::from("ready"))], cx);
                self.settle(ops, cx);
            }
            Report::Failed(video, sentence) => {
                if let Some(fetch) = self.downloads.fetches.get_mut(&video) {
                    fetch.failed = Some(sentence);
                    fetch.progress = None;
                }
                let ops = self.updates_for(&video, &[("download", Value::from("failed"))], cx);
                self.settle(ops, cx);
            }
        }
        cx.notify();
    }

    /// Sets `fields` on every element showing `video` that hasn't landed.
    fn updates_for(&self, video: &str, fields: &[(&str, Value)], cx: &App) -> Vec<Op> {
        self.board
            .read(cx)
            .doc()
            .elements()
            .iter()
            .filter(|e| match &e.kind {
                Kind::Youtube(k) => k.download != Download::Ready && video_of(k).as_deref() == Some(video),
                _ => false,
            })
            .map(|e| update(e.id, fields.iter().cloned()))
            .collect()
    }

    /// Writes what a download brought to the board: saved and shown like any
    /// edit, but no undo step.
    fn settle(&mut self, ops: Vec<Op>, cx: &mut Context<Self>) {
        if ops.is_empty() {
            return;
        }
        if let Err(e) = self.board.update(cx, |b, cx| b.settle(&ops, By::Person, cx)) {
            cx.emit(crate::canvas::CanvasEvent::Notice(e.to_string()));
        }
    }

    /// Double-click on a video whose download failed: tries again.
    pub(crate) fn retry_download(&mut self, id: Id, cx: &mut Context<Self>) -> bool {
        let Some(Kind::Youtube(k)) = self.board.read(cx).doc().element(id).map(|e| &e.kind) else { return false };
        let Some(video) = video_of(k) else { return false };
        let failed = k.download == Download::Failed || self.downloads.fetches.get(&video).is_some_and(|f| f.failed.is_some());
        if !failed {
            return false;
        }
        self.downloads.fetches.remove(&video);
        self.downloads.seen = None;
        let ops = self.updates_for(&video, &[("download", Value::from("downloading"))], cx);
        self.settle(ops, cx);
        self.sync_downloads(cx);
        cx.notify();
        true
    }
}

fn update<'a>(id: Id, fields: impl IntoIterator<Item = (&'a str, Value)>) -> Op {
    let set: Map<String, Value> = fields.into_iter().map(|(k, v)| (k.to_string(), v)).collect();
    Op::Update { id, set }
}

/// Fetches the video at `url` into `folder` (blocking): its facts and
/// thumbnail first (`facts`), then the file; a file already downloaded
/// there is used as it is.
fn fetch(
    services: &media::Services,
    video: &str,
    url: &str,
    folder: &std::path::Path,
    cancel: &Cancel,
    report: &dyn Fn(Report),
) -> pm_storyboard_media::Result<pm_storyboard::Media> {
    let youtube = &services.youtube;
    let progress = |p: Progress| report(Report::Progress(video.to_string(), p));
    let metadata = youtube.metadata(url, &progress, cancel)?;
    let thumbnail = youtube
        .thumbnail(&metadata, folder, cancel)
        .ok()
        .map(|p| p.to_string_lossy().into_owned());
    report(Report::Facts(
        video.to_string(),
        Some(metadata.title.clone()),
        metadata.channel.clone(),
        metadata.duration,
        thumbnail,
    ));
    let target = folder.join(format!("{}.mp4", metadata.id));
    let landed = match pm_storyboard_media::player::info(&target) {
        Ok(info) => (target, info.duration, info.width, info.height, info.fps, info.audio),
        Err(_) => {
            let d = youtube.download(&metadata, folder, &progress, cancel)?;
            let info = pm_storyboard_media::player::info(&d.path).ok();
            let duration = info.as_ref().map(|i| i.duration).or(d.duration).unwrap_or(0.);
            let (w, h) = info.as_ref().map_or((d.width, d.height), |i| (i.width, i.height));
            let fps = info.as_ref().map(|i| i.fps).or(d.fps).unwrap_or(0.);
            (d.path, duration, w, h, fps, info.map_or(d.audio, |i| i.audio))
        }
    };
    let (path, duration, width, height, fps, audio) = landed;
    let mut media = pm_storyboard::Media::new(path.to_string_lossy());
    media.size = std::fs::metadata(&path).ok().map(|m| m.len());
    media.duration = (duration > 0.).then_some(duration);
    media.width = (width > 0).then_some(width);
    media.height = (height > 0).then_some(height);
    media.fps = (fps > 0.).then_some(fps);
    media.audio = Some(audio);
    Ok(media)
}

#[cfg(test)]
mod tests {
    use super::*;
    // `gpui::*` brings GPUI's own `test` attribute; these are plain tests.
    use core::prelude::v1::test;

    #[test]
    fn a_download_says_what_it_is_doing_not_how() {
        let label = |progress| Fetch { progress, failed: None, cancel: Cancel::new() }.label();
        let at = |stage, fraction| label(Some(Progress { stage, fraction }));
        assert_eq!(label(None), "Preparing download…");
        assert_eq!(at(Stage::Runtime, Some(0.4)), "Preparing download…");
        assert_eq!(at(Stage::Reading, None), "Preparing download…");
        assert_eq!(at(Stage::Downloading, None), "Downloading…");
        assert_eq!(at(Stage::Downloading, Some(0.424)), "Downloading… 42%");
        assert_eq!(at(Stage::Combining, Some(0.5)), "Finishing…");
    }

    #[test]
    fn only_a_link_to_one_video_becomes_a_video() {
        assert!(is_link("https://www.youtube.com/watch?v=jNQXAC9IVRw"));
        assert!(is_link("  https://youtu.be/jNQXAC9IVRw\n"));
        assert!(!is_link("watch this https://youtu.be/jNQXAC9IVRw"));
        assert!(!is_link("https://example.com/watch?v=jNQXAC9IVRw"));
        let e = element_for("https://youtu.be/jNQXAC9IVRw", Id::random(), (100., 50.)).unwrap();
        assert_eq!((e.x + e.w / 2., e.y + e.h / 2.), (100., 50.));
        let Kind::Youtube(k) = &e.kind else { panic!() };
        assert_eq!((k.video.as_str(), k.download), ("jNQXAC9IVRw", Download::Downloading));
    }

    #[test]
    fn a_video_on_two_boards_comes_down_beside_each_and_once_for_one() {
        let video = "aqz-KE-bpKQ";
        let (opening, ending) = (Path::new("/Boards/Opening Media"), Path::new("/Boards/Ending Media"));
        let first = claim(video, opening).ok().expect("the first board fetches the video");
        // Another board fetches its own copy at once, beside itself.
        let other = claim(video, ending).ok().expect("another board fetches it too");
        // The first board in another window waits for the download under way,
        let ended = claim(video, opening).err().expect("one board fetches a video once");
        assert!(!ended.is_closed());
        // hears when it ends, however it ends, and can fetch it itself then.
        drop(first);
        assert!(ended.is_closed());
        assert!(claim(video, opening).is_ok());
        drop(other);
    }
}
