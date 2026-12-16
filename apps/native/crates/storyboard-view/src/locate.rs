//! Media whose file couldn't be shown, found again. Locate… asks for the
//! file in an Open sheet on the window, opening where the file was (or in
//! the nearest folder of its that is still there) and offering only files
//! of its kind, and binds the element to the file chosen as one undo step:
//! the same element, where it is and as big, so its arrows and comments
//! stay. Try Again reads the file afresh. A tile wide enough shows both; a
//! secondary click on the element offers them in a menu at any size.
use crate::{canvas::Canvas, import, input::Target, paint::Fix};
use block2::RcBlock;
use gpui::*;
use objc2::{
    DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send,
    rc::Retained,
    runtime::{AnyObject, ProtocolObject},
};
use objc2_app_kit::{NSModalResponse, NSModalResponseOK, NSOpenPanel, NSOpenSavePanelDelegate};
use objc2_foundation::{NSObject, NSObjectProtocol, NSString, NSURL};
use pm_storyboard::{Element, Id, Kind, Media, Op};
use serde_json::{Map, Value};
use std::path::{Path, PathBuf};

/// The file element `e` shows, if it shows one.
pub(crate) fn file_of(e: &Element) -> Option<&Media> {
    match &e.kind {
        Kind::Footage(k) => Some(&k.media),
        Kind::Image(k) => Some(&k.media),
        Kind::Html(k) => Some(&k.media),
        Kind::File(k) => Some(&k.media),
        Kind::Youtube(k) => k.media.as_ref(),
        _ => None,
    }
}

/// The facts of the file element `e` was read into.
fn into_media(e: Element) -> Option<Media> {
    match e.kind {
        Kind::Footage(k) => Some(k.media),
        Kind::Image(k) => Some(k.media),
        Kind::Html(k) => Some(k.media),
        Kind::File(k) => Some(k.media),
        Kind::Youtube(k) => k.media,
        _ => None,
    }
}

define_class!(
    /// Lets the Locate sheet choose only files of the element's kind;
    /// folders stay open to look in.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "PMStoryboardLocateFilter"]
    #[ivars = &'static [&'static str]]
    struct Filter;

    unsafe impl NSObjectProtocol for Filter {}

    unsafe impl NSOpenSavePanelDelegate for Filter {
        #[unsafe(method(panel:shouldEnableURL:))]
        fn should_enable(&self, _panel: &AnyObject, url: &NSURL) -> bool {
            url.path()
                .map(|p| PathBuf::from(p.to_string()))
                .is_some_and(|path| path.is_dir() || self.ivars().contains(&import::extension(&path).as_str()))
        }
    }
);

impl Filter {
    fn new(mtm: MainThreadMarker, extensions: &'static [&'static str]) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(extensions);
        // SAFETY: a plain NSObject subclass's init.
        unsafe { msg_send![super(this), init] }
    }
}

/// The Locate sheet, held while it is open.
pub(crate) struct Locating {
    _panel: Retained<NSOpenPanel>,
    _filter: Option<Retained<Filter>>,
}

impl Canvas {
    /// A secondary click at `at` (window points): on an element whose file
    /// couldn't be shown, selects it and opens a menu at the pointer with
    /// what fixes it.
    pub(crate) fn open_element_menu(&mut self, at: Point<Pixels>, cx: &mut Context<Self>) {
        let Some((id, fixes)) = self.element_menu_offers(at, cx) else { return };
        if !self.selected.contains(&id) {
            self.selected = vec![id];
        }
        self.menu_for = Some(id);
        if let Some(chrome) = self.chrome.as_ref() {
            chrome.element_menu(fixes, at);
        }
        cx.notify();
    }

    /// What a secondary click at `at` (window points) offers: the element
    /// there whose file couldn't be shown, and what fixes it.
    pub fn element_menu_offers(&self, at: Point<Pixels>, cx: &App) -> Option<(Id, &'static [Fix])> {
        let doc = self.board.read(cx).doc();
        let id = match self.target_at(at, self.canvas_point(at), doc) {
            Target::Body(id) | Target::Title(id) | Target::Play(id) | Target::Sound(id) | Target::Fix(id, _) => id,
            _ => return None,
        };
        let fixable = doc.element(id).and_then(file_of).is_some() && self.media.failure(id).is_some();
        fixable.then_some((id, &Fix::ALL))
    }

    /// A fix chosen from the element menu, for the element it opened on.
    pub(crate) fn element_menu_chosen(&mut self, fix: Fix, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.menu_for.take() else { return };
        match fix {
            Fix::Locate => self.locate(id, window, cx),
            Fix::TryAgain => self.try_again(id, cx),
        }
    }

    /// Reads element `id`'s file afresh: its picture and player start over
    /// at the next paint.
    pub fn try_again(&mut self, id: Id, cx: &mut Context<Self>) {
        self.media.forget(id);
        cx.notify();
    }

    /// Asks for element `id`'s file in an Open sheet on the window; the
    /// file chosen takes its place ([`Canvas::rebind`]).
    pub(crate) fn locate(&mut self, id: Id, window: &mut Window, cx: &mut Context<Self>) {
        if self.locating.is_some() {
            return;
        }
        let Some(mtm) = MainThreadMarker::new() else { return };
        let Some(ns_window) = crate::chrome::gpui_view(window).and_then(|v| v.window()) else { return };
        let doc = self.board.read(cx).doc();
        let Some(e) = doc.element(id) else { return };
        let Some(old) = file_of(e) else { return };
        let was = PathBuf::from(&old.path);
        let panel = NSOpenPanel::openPanel(mtm);
        panel.setCanChooseFiles(true);
        panel.setCanChooseDirectories(false);
        panel.setAllowsMultipleSelection(false);
        panel.setPrompt(Some(&NSString::from_str("Locate")));
        let message = format!("Choose the file to show in place of “{}”.", old.file_name());
        panel.setMessage(Some(&NSString::from_str(&message)));
        if let Some(folder) = was.ancestors().skip(1).find(|p| p.is_dir()) {
            panel.setDirectoryURL(Some(&NSURL::fileURLWithPath(&NSString::from_str(&folder.to_string_lossy()))));
        }
        let filter = import::extensions_for(&e.kind).map(|extensions| Filter::new(mtm, extensions));
        if let Some(filter) = &filter {
            // SAFETY: the sheet's holder keeps `filter` as long as the panel.
            unsafe { panel.setDelegate(Some(ProtocolObject::from_ref(&**filter))) };
        }
        let (tx, rx) = async_channel::bounded::<Option<PathBuf>>(1);
        let read = panel.clone();
        let handler = RcBlock::new(move |response: NSModalResponse| {
            let chosen = (response == NSModalResponseOK)
                .then(|| read.URL())
                .flatten()
                .and_then(|url| url.path())
                .map(|path| PathBuf::from(path.to_string()));
            let _ = tx.try_send(chosen);
        });
        panel.beginSheetModalForWindow_completionHandler(&ns_window, &handler);
        self.locating = Some(Locating { _panel: panel, _filter: filter });
        cx.spawn(async move |this, cx| {
            let chosen = rx.recv().await.ok().flatten();
            let _ = this.update(cx, |c, cx| {
                c.locating = None;
                if let Some(path) = chosen {
                    c.rebind(id, &path, cx);
                }
            });
        })
        .detach();
    }

    /// Binds element `id` to the file at `path`, read off the main thread,
    /// as one undo step: the same element, where it is and as big, showing
    /// the new file from the next paint.
    pub fn rebind(&mut self, id: Id, path: &Path, cx: &mut Context<Self>) {
        let path = path.to_path_buf();
        let read = cx.background_executor().spawn(async move {
            let found = objc2::rc::autoreleasepool(|_| import::element_for(&path, Id::random()));
            (path, found)
        });
        cx.spawn(async move |this, cx| {
            let (path, found) = read.await;
            let _ = this.update(cx, |c, cx| c.bind_file(id, &path, found, cx));
        })
        .detach();
    }

    /// Puts what `found` (the file at `path`, read) knows of its file in
    /// element `id`'s place, keeping what the element alone knows of it.
    fn bind_file(&mut self, id: Id, path: &Path, found: Element, cx: &mut Context<Self>) {
        let doc = self.board.read(cx).doc();
        let Some(e) = doc.element(id) else { return };
        let Some(old) = file_of(e) else { return };
        let Some(mut media) = into_media(found) else { return };
        media.extra = old.extra.clone();
        if matches!(e.kind, Kind::File(_)) && media.kind.is_none() {
            media.kind = import::file_kind(path);
        }
        let Ok(value) = serde_json::to_value(&media) else { return };
        let set: Map<String, Value> = [("media".to_string(), value)].into_iter().collect();
        self.seal(cx);
        if self.apply(vec![Op::Update { id, set }], None, cx).is_some() {
            self.media.forget(id);
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    // `gpui::*` brings GPUI's own `test` attribute; these are plain tests.
    use core::prelude::v1::test;

    #[test]
    fn a_file_found_again_keeps_the_element_and_its_kind() {
        let clip = import::element_for(Path::new("/gone/take 3.mov"), Id::random());
        assert_eq!(file_of(&clip).map(|m| m.path.as_str()), Some("/gone/take 3.mov"));
        assert_eq!(import::extensions_for(&clip.kind).map(|e| e.contains(&"mov")), Some(true));
        let page = import::element_for(Path::new("/gone/site.html"), Id::random());
        assert_eq!(import::extensions_for(&page.kind), Some(&["html", "htm"][..]));
        let card = import::element_for(Path::new("/gone/brief.pdf"), Id::random());
        assert_eq!(import::extensions_for(&card.kind), None, "a file card takes any file");
        assert_eq!(import::file_kind(Path::new("/x/cut.MOV")).as_deref(), Some("MOV file"));
        let note = Element::new(Id::random(), 0., 0., 240., 240., Kind::Note(Default::default()));
        assert!(file_of(&note).is_none() && into_media(note).is_none());
        assert_eq!(into_media(card).and_then(|m| m.kind).as_deref(), Some("PDF file"));
    }
}
