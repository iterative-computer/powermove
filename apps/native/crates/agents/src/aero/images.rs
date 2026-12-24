//! Images on demand. A tool's images go to the session's image store and the
//! model reads a short handle for each (what it shows, its size); it puts the
//! pixels in front of itself with `look view` when it chooses to, or with
//! `view: true` on the call that makes them. The person's own images go to
//! the model with their message. Whatever was attached leaves the session
//! with libfx's image window and stays viewable by its handle.

use super::ToolResult;
use pm_aero_core::{ImageWindow, journal::SessionFolder};
use serde_json::Value;
use std::path::Path;

/// Compatibility window for older Workers that trim the image prefix.
pub const WINDOW: ImageWindow = ImageWindow {
    images: 6,
    bytes: 8 << 20,
};

/// Per-turn allowance alongside the six images already open.
pub const TURN_IMAGES: usize = 14;

/// The most images one result opens: the core's limits for one tool
/// result (8 images, 8 MiB of base64 in all and 5 MiB for one). Past any of
/// them the core answers with an error in place of the whole result.
const VIEW_IMAGES: usize = 8;
const VIEW_BYTES: usize = (8 << 20) / 4 * 3;
const IMAGE_BYTES: usize = (5 << 20) / 4 * 3;

/// Whether one result can open `images` (within [`VIEW_IMAGES`],
/// [`VIEW_BYTES`] and [`IMAGE_BYTES`]).
fn opens(images: &[(String, Vec<u8>)]) -> bool {
    images.len() <= VIEW_IMAGES
        && images.iter().all(|(_, bytes)| bytes.len() <= IMAGE_BYTES)
        && images.iter().map(|(_, bytes)| bytes.len()).sum::<usize>() <= VIEW_BYTES
}

/// The prefix and length of a handle: `img-` and the first 12 hex digits of
/// the image's name in the store, its SHA-256.
const PREFIX: &str = "img-";
const HANDLE_HEX: usize = 12;

pub fn handle(name: &str) -> String {
    format!("{PREFIX}{}", &name[..HANDLE_HEX.min(name.len())])
}

/// Stored images a turn has attached so far, against [`TURN_IMAGES`].
#[derive(Default)]
pub struct Budget(Option<usize>);

impl Budget {
    pub fn new(attached: usize) -> Self {
        Self(Some(attached))
    }
    pub fn provider() -> Self {
        Self(None)
    }
    pub fn reset(&mut self) {
        if let Some(used) = &mut self.0 {
            *used = 0;
        }
    }
    fn take(&mut self, count: usize) -> bool {
        let Some(used) = &mut self.0 else { return true };
        if *used + count > TURN_IMAGES {
            return false;
        }
        *used += count;
        true
    }
}

/// What the model asked of a call's images: `args.view` (taken out of the
/// input, so the tool never sees it), and the input to run.
pub fn wants_view(input: &str) -> (bool, String) {
    let Ok(mut value) = serde_json::from_str::<Value>(input) else {
        return (false, input.to_owned());
    };
    let Some(view) = value
        .get_mut("args")
        .and_then(Value::as_object_mut)
        .and_then(|args| args.remove("view"))
    else {
        return (false, input.to_owned());
    };
    (view == Value::Bool(true), value.to_string())
}

/// Whether the call is `look view`.
pub fn is_view(tool: &str, input: &str) -> bool {
    tool == "look" && serde_json::from_str::<Value>(input).is_ok_and(|value| value["op"] == "view")
}

/// `look` ops that capture the real window or a whole surface. Their whole
/// point is for the model to see the pixels, so they open by default
/// (an explicit `args.view: false` still keeps them in the store): a
/// handle-only window capture let models "verify" UI work without looking.
const SURFACE_LOOKS: &[&str] = &[
    "window", "editor", "toolbar", "home", "recents", "trash", "store", "panel",
];

/// [`wants_view`] with the per-tool default: surface captures, and the frames
/// a script was asked to finish with, open unless the model passed
/// `args.view: false`.
pub fn view_choice(tool: &str, input: &str) -> (bool, String) {
    let explicit = serde_json::from_str::<Value>(input)
        .ok()
        .and_then(|value| value["args"].get("view").cloned());
    let (view, input) = wants_view(input);
    if explicit.is_some() {
        return (view, input);
    }
    let surface = tool == "look"
        && serde_json::from_str::<Value>(&input).is_ok_and(|value| {
            value["op"]
                .as_str()
                .is_some_and(|op| SURFACE_LOOKS.contains(&op))
        });
    let frames = tool == "script"
        && serde_json::from_str::<Value>(&input)
            .is_ok_and(|value| value["args"]["frames"].as_array().is_some_and(|f| !f.is_empty()));
    (surface || frames, input)
}

/// Stores a call's images and names each in its text. Unless the model asked
/// to see them (and the turn has room), the pixels stay in the store.
pub fn file(
    folder: &SessionFolder,
    tool: &str,
    input: &str,
    mut result: ToolResult,
    view: bool,
    budget: &mut Budget,
) -> Result<ToolResult, String> {
    if result.images.is_empty() {
        return Ok(result);
    }
    let op = serde_json::from_str::<Value>(input)
        .ok()
        .and_then(|value| value["op"].as_str().map(str::to_owned))
        .unwrap_or_default();
    let times = frame_times(&result.text, result.images.len());
    let count = result.images.len();
    let mut lines = Vec::with_capacity(count);
    for (index, (mime, bytes)) in result.images.iter().enumerate() {
        let name = folder
            .put_image(bytes)
            .map_err(|e| format!("Aero couldn't save a captured image: {e}"))?;
        let what = match times.as_ref().map(|times| times[index]) {
            Some(time) => format!("frame at {} from {tool} {op}", clock(time)),
            None if count == 1 => format!("{tool} {op}"),
            None => format!("image {} of {count} from {tool} {op}", index + 1),
        };
        lines.push(format!(
            "{}: {what} ({})",
            handle(&name),
            facts(mime, bytes)
        ));
    }
    let fits = opens(&result.images);
    let shown = view && fits && budget.take(count);
    let note = if shown {
        "Opened here; when they leave the conversation, look view opens them again by handle."
    } else if view && count > VIEW_IMAGES {
        "Not attached: one result opens at most 8 images. Call look view with the handles you need, up to 8 at a time."
    } else if view && !fits {
        "Not attached: more than one result opens (6 MB in all, 3.75 MB for one image). Call look view with the handles you need, a few at a time."
    } else if view {
        "Not attached: this turn already holds the most images one turn can (older captures from this turn are still in front of you). Keep working: compare against the latest capture you have, and say in your reply which surfaces you could not re-check."
    } else {
        "Not attached. Call look view with the handles you need to see."
    };
    if !shown {
        result.images.clear();
    }
    result.text = format!("{}\n{}\n{note}", result.text, lines.join("\n"));
    Ok(result)
}

/// `look view`: opens stored images by handle, `args.images` (or
/// `args.image`), for the model to see.
pub fn view(scope: &Path, input: &str, budget: &mut Budget) -> Result<ToolResult, String> {
    let value: Value = serde_json::from_str(input).map_err(|e| e.to_string())?;
    let args = &value["args"];
    let wanted: Vec<&str> = match (&args["images"], &args["image"]) {
        (Value::Array(list), _) => list.iter().filter_map(Value::as_str).collect(),
        (_, Value::String(one)) => vec![one.as_str()],
        _ => vec![],
    };
    if wanted.is_empty() {
        return Err("look view needs args.images: the handles (img-…) to open.".into());
    }
    if wanted.len() > VIEW_IMAGES {
        return Err(format!(
            "look view opens at most {VIEW_IMAGES} images at once."
        ));
    }
    let names = stored_names(scope);
    let mut result = ToolResult::text(String::new());
    let mut lines = Vec::new();
    for wanted in wanted {
        let hex = wanted.strip_prefix(PREFIX).unwrap_or(wanted);
        let found: Vec<&String> = names
            .iter()
            .filter(|name| !hex.is_empty() && name.starts_with(hex))
            .collect();
        let [name] = found[..] else {
            return Err(format!(
                "{wanted} is not an image in this conversation. Use a handle a tool returned."
            ));
        };
        let bytes = SessionFolder::image(scope, name)
            .map_err(|e| format!("Aero couldn't read {wanted}: {e}"))?;
        let mime = mime(&bytes).ok_or_else(|| format!("{wanted} is not an image."))?;
        lines.push(format!("{}: {}", handle(name), facts(mime, &bytes)));
        result.images.push((mime.to_owned(), bytes));
    }
    if !opens(&result.images) {
        return Err(format!(
            "These are more than look view opens at once ({:.1} MB; it opens at most 6 MB, and 3.75 MB for one image). Open fewer at a time.",
            result.images.iter().map(|(_, bytes)| bytes.len()).sum::<usize>() as f64 / f64::from(1 << 20)
        ));
    }
    if !budget.take(result.images.len()) {
        return Err(format!(
            "This turn already has the most images one turn holds ({TURN_IMAGES}). Keep working from the captures already open, and say in your reply which surfaces you could not re-check."
        ));
    }
    result.text = format!(
        "{}\nOpened here; when they leave the conversation, look view opens them again by handle.",
        lines.join("\n")
    );
    Ok(result)
}

/// The person's images for their message: each stored and named in a line
/// for its text, and returned to go with it.
pub fn attach(folder: &SessionFolder, paths: &[String]) -> (String, Vec<(String, Vec<u8>)>) {
    let mut lines = Vec::new();
    let mut images = Vec::new();
    for path in paths {
        let Ok(bytes) = std::fs::read(path) else {
            continue;
        };
        let Some(mime) = mime(&bytes) else {
            continue;
        };
        let Ok(name) = folder.put_image(&bytes) else {
            continue;
        };
        lines.push(format!(
            "{}: attached by the person ({})",
            handle(&name),
            facts(mime, &bytes)
        ));
        images.push((mime.to_owned(), bytes));
    }
    if lines.is_empty() {
        return (String::new(), images);
    }
    (
        format!(
            "\n\n[Images attached to this message; look view opens them again by handle.]\n{}",
            lines.join("\n")
        ),
        images,
    )
}

fn stored_names(scope: &Path) -> Vec<String> {
    std::fs::read_dir(scope.join("images"))
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.len() == 64 && name.bytes().all(|b| b.is_ascii_hexdigit()))
        .collect()
}

/// A render's frame times, when its text names one per image
/// (`{"times":[…]}`, as `look frames` answers).
fn frame_times(text: &str, count: usize) -> Option<Vec<f64>> {
    let parts: Value = serde_json::from_str(text).ok()?;
    let inner = parts
        .as_array()?
        .iter()
        .find_map(|part| part["text"].as_str())?;
    let value: Value = serde_json::from_str(inner).ok()?;
    let times: Vec<f64> = value["times"]
        .as_array()?
        .iter()
        .filter_map(Value::as_f64)
        .collect();
    (times.len() == count).then_some(times)
}

fn clock(seconds: f64) -> String {
    let millis = (seconds.max(0.) * 1000.).round() as u64;
    format!(
        "{:02}:{:02}.{:03}",
        millis / 60_000,
        millis / 1000 % 60,
        millis % 1000
    )
}

/// Type, pixel size when the header says, and file size.
fn facts(mime: &str, bytes: &[u8]) -> String {
    let kind = mime.strip_prefix("image/").unwrap_or(mime).to_uppercase();
    let size = if bytes.len() >= 1 << 20 {
        format!("{:.1} MB", bytes.len() as f64 / f64::from(1 << 20))
    } else {
        format!("{} KB", bytes.len().div_ceil(1024))
    };
    match dimensions(bytes) {
        Some((w, h)) => format!("{kind} {w}×{h}, {size}"),
        None => format!("{kind}, {size}"),
    }
}

pub fn mime(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
        Some("image/jpeg")
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some("image/gif")
    } else if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some("image/webp")
    } else {
        None
    }
}

/// Width and height from a PNG's IHDR or a JPEG's first SOF marker.
fn dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    let be32 = |at: usize| Some(u32::from_be_bytes(bytes.get(at..at + 4)?.try_into().ok()?));
    let be16 = |at: usize| {
        Some(u32::from(u16::from_be_bytes(
            bytes.get(at..at + 2)?.try_into().ok()?,
        )))
    };
    if bytes.starts_with(b"\x89PNG") {
        return Some((be32(16)?, be32(20)?));
    }
    if !bytes.starts_with(&[0xff, 0xd8]) {
        return None;
    }
    let mut at = 2;
    while at + 9 < bytes.len() {
        if bytes[at] != 0xff {
            return None;
        }
        let marker = bytes[at + 1];
        let length = be16(at + 2)? as usize;
        if matches!(marker, 0xc0..=0xcf) && !matches!(marker, 0xc4 | 0xc8 | 0xcc) {
            return Some((be16(at + 7)?, be16(at + 5)?));
        }
        at += 2 + length;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn handles_name_what_an_image_shows_and_its_size() {
        assert_eq!(clock(12.0), "00:12.000");
        assert_eq!(clock(75.25), "01:15.250");
        let text = r#"[{"type":"text","text":"{\"rendered\":2,\"times\":[0,1.5],\"width\":720}"}]"#;
        assert_eq!(frame_times(text, 2), Some(vec![0., 1.5]));
        assert_eq!(frame_times(text, 3), None);
        let mut png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
        png.extend(720u32.to_be_bytes());
        png.extend(405u32.to_be_bytes());
        png.resize(3000, 0);
        assert_eq!(facts("image/png", &png), "PNG 720×405, 3 KB");
        let (view, input) = wants_view(r#"{"op":"frames","args":{"times":[1],"view":true}}"#);
        assert!(view);
        assert_eq!(
            serde_json::from_str::<Value>(&input).unwrap(),
            serde_json::json!({"op":"frames","args":{"times":[1]}})
        );
        assert!(!wants_view(r#"{"op":"frames","args":{}}"#).0);
        assert!(is_view(
            "look",
            r#"{"op":"view","args":{"images":["img-1"]}}"#
        ));
        assert!(!is_view("look", r#"{"op":"frames"}"#));
    }

    /// Nine images with view: true (a script's watch and pm.show) stay in
    /// the store, named, rather than reaching the core, which refuses more
    /// than eight with one result and would replace it with an error.
    #[test]
    fn a_result_opens_at_most_eight_images() {
        let dir = std::env::temp_dir().join(format!("aero-images-{}", std::process::id()));
        let folder = SessionFolder::open(&dir).unwrap();
        let mut png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
        png.extend(64u32.to_be_bytes());
        png.extend(36u32.to_be_bytes());
        let result = |count: usize| ToolResult {
            text: "{}".into(),
            images: (0..count)
                .map(|k| {
                    let mut bytes = png.clone();
                    bytes.push(k as u8);
                    ("image/png".to_owned(), bytes)
                })
                .collect(),
        };
        let input = r#"{"op":"run","args":{}}"#;
        let mut budget = Budget::default();
        let nine = file(&folder, "script", input, result(9), true, &mut budget).unwrap();
        assert!(nine.images.is_empty(), "nine stay in the store");
        assert!(nine.text.contains("one result opens at most 8 images"), "{}", nine.text);
        assert_eq!(nine.text.matches(PREFIX).count(), 9, "each named by its handle");
        let eight = file(&folder, "script", input, result(8), true, &mut budget).unwrap();
        assert_eq!(eight.images.len(), 8);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Eight 800 KB sheets (6.25 MB) are more than the core takes with one
    /// result (6 MB), which it would replace with an error: with view: true
    /// they stay in the store, named, and look view won't open them all at
    /// once. Seven open, from the call and from look view.
    #[test]
    fn a_result_opens_at_most_six_megabytes_of_images() {
        let dir = std::env::temp_dir().join(format!("aero-image-bytes-{}", std::process::id()));
        let folder = SessionFolder::open(&dir).unwrap();
        let sheet = |k: usize| {
            let mut bytes = vec![0xff, 0xd8, 0xff, 0xe0];
            bytes.resize(800 << 10, k as u8);
            ("image/jpeg".to_owned(), bytes)
        };
        let result = |count: usize| ToolResult { text: "{}".into(), images: (0..count).map(sheet).collect() };
        let input = r#"{"op":"run","args":{}}"#;
        let mut budget = Budget::default();
        let eight = file(&folder, "script", input, result(8), true, &mut budget).unwrap();
        assert!(eight.images.is_empty(), "eight sheets stay in the store");
        assert!(eight.text.contains("more than one result opens (6 MB in all, 3.75 MB for one image)"), "{}", eight.text);
        let handles: Vec<String> = eight.text.lines().filter_map(|line| line.split(':').next()).filter(|h| h.starts_with(PREFIX)).map(str::to_owned).collect();
        assert_eq!(handles.len(), 8, "each named by its handle");
        let seven = file(&folder, "script", input, result(7), true, &mut budget).unwrap();
        assert_eq!(seven.images.len(), 7);
        let look = |handles: &[String]| serde_json::json!({"op": "view", "args": {"images": handles}}).to_string();
        let mut budget = Budget::default();
        let Err(refused) = view(&dir, &look(&handles), &mut budget) else { panic!("look view opened eight sheets at once") };
        assert!(refused.contains("Open fewer at a time"), "{refused}");
        let opened = view(&dir, &look(&handles[..7]), &mut budget).unwrap();
        assert_eq!(opened.images.len(), 7);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_turn_attaches_at_most_its_budget() {
        let mut budget = Budget::new(8);
        assert!(budget.take(6));
        assert!(!budget.take(1));
        budget.reset();
        assert!(budget.take(TURN_IMAGES));
        assert!(WINDOW.images as usize + TURN_IMAGES <= 20);
    }
}
