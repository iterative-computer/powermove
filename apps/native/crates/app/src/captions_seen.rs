//! The captions an export burned in, read back from the written file (w243:
//! the project, the viewer and every check showed captions while the file had
//! none). A few frames where a cue should show are decoded from the file and
//! their text recognized on this Mac (Vision); a cue whose words are not
//! there, or that runs off the frame, is a blocking finding.
#[cfg(target_os = "macos")]
use objc2::{
    rc::{Allocated, Retained},
    runtime::{AnyClass, AnyObject, Bool},
};
#[cfg(target_os = "macos")]
use objc2_core_graphics::{
    CGBitmapContextCreate, CGBitmapContextCreateImage, CGColorSpace, CGImageAlphaInfo,
    CGImageByteOrderInfo,
};
#[cfg(target_os = "macos")]
use objc2_foundation::{NSArray, NSDictionary, NSRect, NSString};
use serde_json::{Value, json};

#[cfg(target_os = "macos")]
#[link(name = "Vision", kind = "framework")]
unsafe extern "C" {}

/// At most this many cues are read back, spread across the export.
const SAMPLES: usize = 6;

/// One cue to look for in the file.
#[derive(Clone, Debug, PartialEq)]
pub struct Expected {
    /// Seconds into the file.
    pub at: f64,
    /// The words showing then, as recognized text compares them.
    pub words: Vec<String>,
    /// The cue as written.
    pub text: String,
}

/// Uppercase letters and digits of each word: how the cue's words and the
/// recognized text are compared (captions are often set in capitals, with
/// punctuation a reader drops).
pub(crate) fn tokens(text: &str) -> Vec<String> {
    text.split_whitespace()
        .map(|w| {
            w.chars()
                .filter(|c| c.is_alphanumeric())
                .flat_map(char::to_uppercase)
                .collect::<String>()
        })
        .filter(|w| !w.is_empty())
        .collect()
}

fn number(v: &Value) -> Option<f64> {
    v.as_f64().filter(|n| n.is_finite())
}

/// The cues of `comp`'s captions layers that show in an export of
/// `start..end` (composition seconds) at `fps`: up to [`SAMPLES`], spread
/// evenly, each at a frame where most of its words have appeared (pop and
/// fade words come in one by one).
pub fn expected(comp: &Value, start: f64, end: f64, fps: f64) -> Vec<Expected> {
    let fps = if fps > 0. { fps } else { 30. };
    let mut found = vec![];
    for layer in comp["layers"].as_array().into_iter().flatten() {
        if layer["type"] != "captions" || layer["on"] == false {
            continue;
        }
        let opacity = &layer["p"]["opacity"];
        if opacity["kf"].as_array().is_none_or(Vec::is_empty)
            && number(&opacity["v"]).is_some_and(|o| o <= 0.)
        {
            continue;
        }
        let from = number(&layer["from"]).unwrap_or(0.);
        let until = from + number(&layer["dur"]).unwrap_or(f64::INFINITY);
        for cue in layer["d"]["cues"].as_array().into_iter().flatten() {
            let (Some(s), Some(e)) = (number(&cue["start"]), number(&cue["end"])) else {
                continue;
            };
            let text = cue["text"].as_str().unwrap_or_default();
            // Where it shows in the export, in composition seconds.
            let (a, b) = (
                (from + s).max(from).max(start),
                (from + e).min(until).min(end),
            );
            if b - a < 0.2 || tokens(text).is_empty() {
                continue;
            }
            let words: Vec<(f64, &str)> = cue["words"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|w| Some((from + number(&w["start"])?, w["text"].as_str()?)))
                .collect();
            let at = match words.last() {
                Some((last, _)) => (last + 0.2).clamp(a + 0.15, b - 0.05),
                None => (a + b) / 2.,
            };
            let shown: Vec<String> = if words.is_empty() {
                tokens(text)
            } else {
                words
                    .iter()
                    .filter(|(t, _)| *t <= at - 0.1)
                    .flat_map(|(_, w)| tokens(w))
                    .collect()
            };
            if shown.is_empty() {
                continue;
            }
            // The middle of the file's frame at `at`.
            let frame = ((at - start) * fps).floor();
            found.push(Expected {
                at: (frame + 0.5) / fps,
                words: shown,
                text: text.to_owned(),
            });
        }
    }
    found.sort_by(|a, b| a.at.total_cmp(&b.at));
    if found.len() > SAMPLES {
        let n = found.len();
        found = (0..SAMPLES)
            .map(|i| found[i * (n - 1) / (SAMPLES - 1)].clone())
            .collect();
    }
    found
}

/// Two spellings of a word a reader may confuse (one letter off in a word
/// of four or more).
pub(crate) fn same_word(a: &str, b: &str) -> bool {
    if a == b {
        return true;
    }
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    if a.len().min(b.len()) < 4 || a.len().abs_diff(b.len()) > 1 {
        return false;
    }
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.iter().enumerate() {
        let mut prev = row[0];
        row[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let next = (row[j + 1] + 1)
                .min(row[j] + 1)
                .min(prev + usize::from(ca != cb));
            prev = row[j + 1];
            row[j + 1] = next;
        }
    }
    row[b.len()] <= 1
}

/// The lines of text in one RGBA8 frame: each line's text and its box
/// (fractions of the frame from the top left). Empty when the recognizer
/// isn't there or fails.
#[cfg(target_os = "macos")]
fn read(pixels: &[u8], w: u32, h: u32) -> Vec<(String, [f64; 4])> {
    let (w, h) = (w as usize, h as usize);
    if w < 16 || h < 16 || pixels.len() < w * h * 4 {
        return vec![];
    }
    let mut copy = pixels[..w * h * 4].to_vec();
    let Some(space) =
        CGColorSpace::with_name(Some(unsafe { objc2_core_graphics::kCGColorSpaceSRGB }))
    else {
        return vec![];
    };
    // The buffer outlives the context; the image copies it.
    let Some(context) = (unsafe {
        CGBitmapContextCreate(
            copy.as_mut_ptr().cast(),
            w,
            h,
            8,
            w * 4,
            Some(&space),
            CGImageAlphaInfo::NoneSkipLast.0 | CGImageByteOrderInfo::Order32Big.0,
        )
    }) else {
        return vec![];
    };
    let Some(image) = CGBitmapContextCreateImage(Some(&context)) else {
        return vec![];
    };
    let (Some(handler_class), Some(request_class)) = (
        AnyClass::get(c"VNImageRequestHandler"),
        AnyClass::get(c"VNRecognizeTextRequest"),
    ) else {
        return vec![];
    };
    unsafe {
        let options = NSDictionary::<AnyObject, AnyObject>::new();
        let alloc: Allocated<AnyObject> = objc2::msg_send![handler_class, alloc];
        let handler: Option<Retained<AnyObject>> =
            objc2::msg_send![alloc, initWithCGImage: &*image, options: &*options];
        let Some(handler) = handler else {
            return vec![];
        };
        let request: Option<Retained<AnyObject>> = objc2::msg_send![request_class, new];
        let Some(request) = request else {
            return vec![];
        };
        // Accurate, with no language correction: a caption's words as drawn.
        let _: () = objc2::msg_send![&*request, setRecognitionLevel: 0isize];
        let _: () = objc2::msg_send![&*request, setUsesLanguageCorrection: Bool::NO];
        let requests = NSArray::from_retained_slice(&[request.clone()]);
        let mut error: *mut AnyObject = std::ptr::null_mut();
        let ok: Bool = objc2::msg_send![&*handler, performRequests: &*requests, error: &mut error];
        if !ok.as_bool() {
            return vec![];
        }
        let results: Option<Retained<NSArray<AnyObject>>> = objc2::msg_send![&*request, results];
        let Some(results) = results else {
            return vec![];
        };
        results
            .iter()
            .filter_map(|line| {
                let best: Option<Retained<NSArray<AnyObject>>> =
                    objc2::msg_send![&*line, topCandidates: 1usize];
                let best = best?.iter().next()?;
                let text: Option<Retained<NSString>> = objc2::msg_send![&*best, string];
                // Normalized, origin at the bottom left.
                let b: NSRect = objc2::msg_send![&*line, boundingBox];
                let (x0, x1) = (b.origin.x, b.origin.x + b.size.width);
                let (y0, y1) = (1. - (b.origin.y + b.size.height), 1. - b.origin.y);
                Some((text?.to_string(), [x0, y0, x1, y1]))
            })
            .collect()
    }
}

#[cfg(not(target_os = "macos"))]
fn read(_: &[u8], _: u32, _: u32) -> Vec<(String, [f64; 4])> {
    vec![]
}

/// What one frame of the file showed against the cue expected there: the
/// finding when it falls short.
fn judge(cue: &Expected, lines: &[(String, [f64; 4])]) -> Option<Value> {
    let read: Vec<String> = lines.iter().flat_map(|(t, _)| tokens(t)).collect();
    let shown = cue
        .words
        .iter()
        .filter(|w| read.iter().any(|r| same_word(w, r)))
        .count();
    let said = lines
        .iter()
        .map(|(t, _)| t.as_str())
        .collect::<Vec<_>>()
        .join(" / ");
    let time = (cue.at * 1000.).round() / 1000.;
    if shown * 2 < cue.words.len() || shown == 0 {
        let message = if said.is_empty() {
            format!(
                "No caption in the file at {time:.2} s: the project shows “{}” there.",
                cue.text
            )
        } else {
            format!(
                "The file at {time:.2} s reads “{said}”, not the caption “{}” the project shows there.",
                cue.text
            )
        };
        return Some(
            json!({"kind": "caption-missing", "rank": "blocking", "message": message,
            "time": time, "expected": cue.text, "read": said}),
        );
    }
    // A line of the caption cut by the frame's edge.
    let cut = lines.iter().any(|(t, b)| {
        tokens(t)
            .iter()
            .any(|r| cue.words.iter().any(|w| same_word(w, r)))
            && (b[0] < 0.005 || b[1] < 0.005 || b[2] > 0.995 || b[3] > 0.995)
    });
    cut.then(|| {
        json!({"kind": "caption-cut-off", "rank": "blocking",
            "message": format!("The caption “{}” runs off the frame in the file at {time:.2} s.", cue.text),
            "time": time, "expected": cue.text, "read": said})
    })
}

/// The lines of text in the written file at `path` (`size` its frame) at
/// each of `times` (seconds into the file); empty where a frame can't be
/// read. Once `cancel` is set the rest are left out.
pub(crate) fn read_frames(path: &std::path::Path, times: &[f64], size: (u32, u32), cancel: &std::sync::atomic::AtomicBool) -> Vec<Vec<(String, [f64; 4])>> {
    if times.is_empty() || size.0 == 0 || size.1 == 0 {
        return vec![];
    }
    let k = (1280. / f64::from(size.0.max(size.1))).min(1.);
    let even = |v: u32| (((f64::from(v) * k) / 2.).round().max(8.) as u32) * 2;
    let (w, h) = (even(size.0), even(size.1));
    let Ok(mut renderer) = pm_render::Renderer::headless() else {
        return vec![];
    };
    times
        .iter()
        .take_while(|_| !cancel.load(std::sync::atomic::Ordering::Acquire))
        .map(|&at| {
            let time = pm_protocol::common::Ticks::saturating_from_i128(
                (at * pm_protocol::common::TICKS_PER_SECOND as f64).round() as i128,
            );
            renderer
                .source_rgba8_export(path, time, pm_protocol::common::Size::new(w, h), pm_protocol::snapshot::SourceFit::Stretch, None, false)
                .ok()
                .map(|pixels| std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| read(&pixels, w, h))).unwrap_or_default())
                .unwrap_or_default()
        })
        .collect()
}

/// Reads the cues back from the written file at `path` (`size` its frame).
/// `None` when there is nothing to check; otherwise the check's result:
/// `ok`, how many cues were read back and seen, and the findings.
pub fn check(path: &std::path::Path, cues: &[Expected], size: (u32, u32)) -> Option<Value> {
    // Without the recognizer nothing was checked, which is no finding.
    if !cfg!(target_os = "macos") || cues.is_empty() || size.0 == 0 || size.1 == 0 {
        return None;
    }
    // Recognition needs no more than about 1280 px on the long side.
    let k = (1280. / f64::from(size.0.max(size.1))).min(1.);
    let even = |v: u32| (((f64::from(v) * k) / 2.).round().max(8.) as u32) * 2;
    let (w, h) = (even(size.0), even(size.1));
    let mut renderer = pm_render::Renderer::headless().ok()?;
    let mut findings = vec![];
    let mut seen = 0;
    for cue in cues {
        let time = pm_protocol::common::Ticks::saturating_from_i128(
            (cue.at * pm_protocol::common::TICKS_PER_SECOND as f64).round() as i128,
        );
        let pixels = renderer
            .source_rgba8_export(
                path,
                time,
                pm_protocol::common::Size::new(w, h),
                pm_protocol::snapshot::SourceFit::Stretch,
                None,
                false,
            )
            .ok()?;
        let lines = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| read(&pixels, w, h)))
            .unwrap_or_default();
        match judge(cue, &lines) {
            Some(finding) => findings.push(finding),
            None => seen += 1,
        }
    }
    Some(
        json!({"ok": findings.is_empty(), "checked": cues.len(), "seen": seen, "findings": findings}),
    )
}

/// The note the person (and the agent) is told with the file when captions
/// that should show are missing from it.
pub fn note(result: &Value) -> Option<String> {
    let findings = result["findings"].as_array()?;
    let first = findings.first()?;
    Some(format!(
        "Captions read back from the file: {} of {} cues are missing or cut off. {}",
        findings.len(),
        result["checked"],
        first["message"].as_str().unwrap_or_default()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cues_are_read_where_their_words_have_appeared_and_spread_across_the_export() {
        let comp = json!({"layers": [
            {"type": "captions", "on": true, "from": 1.0, "dur": 30.0, "p": {"opacity": {"v": 100, "kf": []}},
             "d": {"cues": [
                {"start": 0.0, "end": 1.0, "text": "I got rich,", "words": [
                    {"text": "I", "start": 0.0, "end": 0.2}, {"text": "got", "start": 0.3, "end": 0.5},
                    {"text": "rich,", "start": 0.6, "end": 0.9}]},
                {"start": 1.0, "end": 1.1, "text": "too short"},
                {"start": 2.0, "end": 3.0, "text": "no words here"}]}},
            {"type": "captions", "on": false, "from": 0.0, "dur": 30.0,
             "d": {"cues": [{"start": 0.0, "end": 5.0, "text": "hidden"}]}}
        ]});
        let found = expected(&comp, 0.5, 30., 30.);
        assert_eq!(found.len(), 2);
        // The last word starts at 1.6 s: read at 1.8 s, 1.3 s into the file.
        assert_eq!(found[0].words, ["I", "GOT", "RICH"]);
        assert!((found[0].at - 1.3).abs() < 1. / 30., "{}", found[0].at);
        assert_eq!(found[1].words, ["NO", "WORDS", "HERE"]);
        assert!((found[1].at - 3.0).abs() < 1. / 30., "{}", found[1].at);
        let many = json!({"layers": [{"type": "captions", "from": 0, "dur": 100, "d": {"cues":
            (0..20).map(|i| json!({"start": i * 2, "end": i * 2 + 1, "text": format!("cue {i}")})).collect::<Vec<_>>()}}]});
        let spread = expected(&many, 0., 100., 30.);
        assert_eq!(spread.len(), SAMPLES);
        assert_eq!(spread[0].text, "cue 0");
        assert_eq!(spread[SAMPLES - 1].text, "cue 19");
    }

    #[test]
    fn a_frame_without_the_cues_words_blocks_and_a_near_reading_passes() {
        let cue = Expected {
            at: 2.0,
            words: tokens("I was on 150"),
            text: "I was on 150".into(),
        };
        let band = [0.2, 0.55, 0.8, 0.6];
        assert_eq!(judge(&cue, &[("I WAS ON 150".into(), band)]), None);
        // One letter misread in a long word still counts.
        let long = Expected {
            at: 1.0,
            words: tokens("decisions matter"),
            text: "decisions matter".into(),
        };
        assert_eq!(judge(&long, &[("DECISI0NS MATTER".into(), band)]), None);
        let missing = judge(&cue, &[]).unwrap();
        assert_eq!(
            (missing["kind"].as_str(), missing["rank"].as_str()),
            (Some("caption-missing"), Some("blocking"))
        );
        assert!(
            missing["message"]
                .as_str()
                .unwrap()
                .starts_with("No caption in the file at 2.00 s")
        );
        let other = judge(&cue, &[("STOP WORKING".into(), band)]).unwrap();
        assert_eq!(other["read"], "STOP WORKING");
        let cut = judge(&cue, &[("I WAS ON 150".into(), [0.2, 0.97, 0.8, 1.0])]).unwrap();
        assert_eq!(cut["kind"], "caption-cut-off");
    }

    #[test]
    fn a_blank_frame_reads_no_text() {
        assert!(read(&vec![0; 64 * 64 * 4], 64, 64).is_empty());
    }
}
