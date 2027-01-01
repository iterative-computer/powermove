//! GPUI translates the desktop's URI list, text and image formats.
use super::{AttachmentPaste, PastedMedia, desktop};
use gpui::{ClipboardEntry, ClipboardItem, ImageFormat};
use std::{
    cell::RefCell,
    io::Cursor,
    time::{Duration, Instant},
};

thread_local! {
    static COPY: RefCell<Option<String>> = const { RefCell::new(None) };
    static KNOWN: RefCell<Option<(Instant, bool)>> = const { RefCell::new(None) };
    #[cfg(debug_assertions)]
    static REVIEW: RefCell<Option<String>> = const { RefCell::new(None) };
}

#[cfg(debug_assertions)]
pub fn review_pasteboard(name: Option<String>) {
    REVIEW.set(name.map(|_| String::new()));
    KNOWN.set(None);
}

fn read() -> Option<ClipboardItem> {
    #[cfg(debug_assertions)]
    if let Some(text) = REVIEW.with_borrow(Clone::clone) {
        return Some(ClipboardItem::new_string(text));
    }
    pm_shell::launch::platform()?.read_from_clipboard()
}

/// Media references stay with the editor. The desktop text identifies the
/// current copy so that replacing it elsewhere also retires the layers.
pub fn layer_text(text: String) -> String {
    let marker = pm_kernel::new_id("Powermove");
    let value = format!("{text}\n[{marker}]");
    COPY.set(Some(value.clone()));
    KNOWN.set(None);
    value
}

fn current_copy(text: &str) -> bool {
    COPY.with_borrow(|copy| copy.as_deref() == Some(text))
}

pub fn has_layer_copy() -> bool {
    read()
        .and_then(|item| item.text())
        .is_some_and(|text| current_copy(&text))
}

pub fn text_clipboard() -> pm_compat_runner::TextClipboard {
    std::sync::Arc::new(|write| {
        let write = write.map(str::to_owned);
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        if !desktop(move |platform| {
            let value = match write {
                Some(text) => {
                    #[cfg(debug_assertions)]
                    if REVIEW.with_borrow(Option::is_some) {
                        REVIEW.set(Some(text));
                        let _ = tx.send(String::new());
                        return;
                    }
                    platform.write_to_clipboard(ClipboardItem::new_string(text));
                    String::new()
                }
                None => read().and_then(|item| item.text()).unwrap_or_default(),
            };
            let _ = tx.send(value);
        }) {
            return Err("No desktop clipboard".into());
        }
        rx.recv_timeout(Duration::from_secs(2))
            .map_err(|_| "The clipboard did not answer".into())
    })
}
fn to_png(bytes: &[u8]) -> Option<Vec<u8>> {
    let image = image::load_from_memory(bytes).ok()?;
    let mut out = Cursor::new(Vec::new());
    image.write_to(&mut out, image::ImageFormat::Png).ok()?;
    Some(out.into_inner())
}
pub fn tiff_to_png(tiff: &[u8]) -> Option<Vec<u8>> {
    to_png(tiff)
}

fn picture(item: &ClipboardItem) -> Option<Vec<u8>> {
    item.entries().iter().find_map(|entry| {
        let ClipboardEntry::Image(image) = entry else {
            return None;
        };
        if image.format() == ImageFormat::Png {
            Some(image.bytes().to_vec())
        } else {
            to_png(image.bytes())
        }
    })
}
pub fn pasteboard_media() -> Option<PastedMedia> {
    let item = read()?;
    for entry in item.entries() {
        if let ClipboardEntry::ExternalPaths(paths) = entry
            && !paths.paths().is_empty()
        {
            return Some(PastedMedia::Files(paths.paths().to_vec()));
        }
    }
    Some(PastedMedia::Image {
        data: picture(&item)?,
        png: true,
    })
}
pub(crate) fn pasteboard_svg() -> Option<String> {
    let item = read()?;
    let text = item
        .entries()
        .iter()
        .find_map(|entry| match entry {
            ClipboardEntry::Image(image) if image.format() == ImageFormat::Svg => {
                String::from_utf8(image.bytes().to_vec()).ok()
            }
            _ => None,
        })
        .or_else(|| item.text())?;
    pm_builtins::svg_import::is_markup(&text).then_some(text)
}
pub fn pasteboard_figma() -> Option<(String, Option<Vec<u8>>)> {
    let item = read()?;
    let text = item.text()?;
    text.contains("(figma)").then(|| (text, picture(&item)))
}
pub(crate) fn comment_pasteboard() -> Option<AttachmentPaste> {
    Some(match pasteboard_media()? {
        PastedMedia::Files(paths) => AttachmentPaste::Files(paths),
        PastedMedia::Image { data, .. } => AttachmentPaste::Image(data),
    })
}
pub(crate) fn agent_pasteboard() -> Option<AttachmentPaste> {
    comment_pasteboard().or_else(|| {
        crate::media::agent_pasted_path(&read()?.text()?).map(|p| AttachmentPaste::Files(vec![p]))
    })
}
pub fn has_pasteboard_content() -> bool {
    read().is_some_and(|item| {
        item.entries().iter().any(|e| match e {
            ClipboardEntry::ExternalPaths(paths) => !paths.paths().is_empty(),
            ClipboardEntry::Image(_) => true,
            ClipboardEntry::String(s) => {
                current_copy(s.text())
                    || s.text().contains("(figma)")
                    || pm_builtins::svg_import::is_markup(s.text())
            }
        })
    })
}
pub fn has_pasteboard_content_per_frame() -> bool {
    if let Some((at, value)) = KNOWN.with_borrow(|v| *v)
        && at.elapsed() < Duration::from_millis(500)
    {
        return value;
    }
    let value = has_pasteboard_content();
    KNOWN.set(Some((Instant::now(), value)));
    value
}
