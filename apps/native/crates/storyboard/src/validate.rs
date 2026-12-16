//! The format's rules beyond its shape: finite numbers, sizes of at least 1,
//! references that resolve, frames that do not nest and stay behind their
//! elements, and ids used once. Each problem is one sentence naming what is
//! wrong and where, so an agent can fix it in one pass.
use std::collections::HashSet;

use crate::model::{Anchor, Document, Element, End, Kind, Media};

/// Every problem with the document, in document order; empty when it is valid.
pub fn problems(document: &Document) -> Vec<String> {
    let mut out = document_problems(document);
    let mut seen = HashSet::new();
    let ids = document.elements.iter().map(|e| e.id).chain(
        document
            .comments
            .iter()
            .flat_map(|c| std::iter::once(c.id).chain(c.messages.iter().map(|m| m.id))),
    );
    for id in ids {
        if !seen.insert(id) {
            out.push(format!("Id {id} is used more than once."));
        }
    }
    for (position, element) in document.elements.iter().enumerate() {
        element_problems(document, position, element, &mut out);
    }
    for comment in &document.comments {
        let mut problem = |text: String| out.push(format!("Comment {}: {text}.", comment.id));
        match &comment.on {
            Anchor::Element { element, x, y, .. } => {
                if document.element(*element).is_none() {
                    problem(format!("element {element} does not exist"));
                }
                if !(0. ..=1.).contains(x) || !(0. ..=1.).contains(y) {
                    problem(format!(
                        "on.x and on.y are fractions of the element's box, from 0 to 1 (they are {x} and {y})"
                    ));
                }
            }
            Anchor::Canvas { x, y, .. } => {
                if !(x.is_finite() && y.is_finite()) {
                    problem("on.x and on.y must be finite numbers".into());
                }
            }
        }
        if comment.messages.is_empty() {
            problem("it has no messages".into());
        }
        for message in &comment.messages {
            if message.text.trim().is_empty() {
                problem(format!("message {} has no text", message.id));
            }
            if message.author.name.trim().is_empty() {
                problem(format!("message {} has no author name", message.id));
            }
        }
    }
    out
}

/// The problems with the storyboard's own fields: its name, AI and view.
pub(crate) fn document_problems(document: &Document) -> Vec<String> {
    let mut out = Vec::new();
    if document.name.trim().is_empty() {
        out.push("Storyboard: name is empty.".to_string());
    }
    // An empty model is no agent model chosen: only images were.
    if let Some(model) = &document.model
        && model.model.trim().is_empty()
        && model.image.is_none()
    {
        out.push("Storyboard: model.model is empty and model.image names no image model.".to_string());
    }
    let view = &document.view;
    if !(view.x.is_finite() && view.y.is_finite()) {
        out.push("Storyboard: view.x and view.y must be finite numbers.".to_string());
    }
    if !(view.zoom.is_finite() && view.zoom > 0.) {
        out.push(format!(
            "Storyboard: view.zoom must be above 0 (it is {}).",
            view.zoom
        ));
    }
    out
}

/// The problems with one element at `position` in the stacking order.
pub(crate) fn element_problems(
    document: &Document,
    position: usize,
    element: &Element,
    out: &mut Vec<String>,
) {
    let subject = format!("Element {} ({})", element.id, element.type_name());
    let mut problem = |text: String| out.push(format!("{subject}: {text}."));
    for (key, value) in [
        ("x", element.x),
        ("y", element.y),
        ("w", element.w),
        ("h", element.h),
    ] {
        if !value.is_finite() {
            problem(format!("{key} must be a finite number"));
        }
    }
    if !element.is_arrow() {
        for (key, value) in [("w", element.w), ("h", element.h)] {
            if value < 1. {
                problem(format!("{key} must be at least 1 (it is {value})"));
            }
        }
    }
    if let Some(frame) = element.frame {
        if element.is_frame() {
            problem("frames cannot sit in frames".into());
        } else if frame == element.id {
            problem("it cannot be its own frame".into());
        } else {
            match document.element(frame) {
                None => problem(format!("frame {frame} does not exist")),
                Some(f) if !f.is_frame() => {
                    problem(format!("frame {frame} is a {}, not a frame", f.type_name()))
                }
                Some(_) => {
                    if document.position(frame).is_some_and(|p| p > position) {
                        problem(format!(
                            "it sits behind its frame {frame}; an element is drawn in front of its frame"
                        ));
                    }
                }
            }
        }
    }
    let seconds = |problem: &mut dyn FnMut(String), key: &str, value: Option<f64>| {
        if let Some(value) = value
            && !(value.is_finite() && value >= 0.)
        {
            problem(format!(
                "{key} must be a number of seconds, 0 or more (it is {value})"
            ));
        }
    };
    match &element.kind {
        Kind::Footage(k) => {
            media_problems(&k.media, "media", &mut problem);
            seconds(&mut problem, "in", k.in_point);
            seconds(&mut problem, "out", k.out_point);
            seconds(&mut problem, "poster", k.poster);
            if let (Some(a), Some(b)) = (k.in_point, k.out_point)
                && a >= b
            {
                problem(format!("in ({a}) must come before out ({b})"));
            }
            if let Some(duration) = k.media.duration {
                for (key, value) in [
                    ("in", k.in_point),
                    ("out", k.out_point),
                    ("poster", k.poster),
                ] {
                    if let Some(value) = value
                        && value > duration + 1e-3
                    {
                        problem(format!(
                            "{key} ({value}) is past the clip's end ({duration})"
                        ));
                    }
                }
            }
        }
        Kind::Image(k) => {
            media_problems(&k.media, "media", &mut problem);
            if let Some(generated) = &k.generated
                && generated.prompt.trim().is_empty()
            {
                problem("generated.prompt is empty".into());
            }
        }
        Kind::Youtube(k) => {
            if crate::model::video_id(&format!("https://youtu.be/{}", k.video)).is_none() {
                problem(format!(
                    "video “{}” is not a YouTube video id (11 letters, digits, - or _)",
                    k.video
                ));
            }
            if k.url.trim().is_empty() {
                problem("url is empty".into());
            }
            seconds(&mut problem, "duration", k.duration);
            if let Some(thumbnail) = &k.thumbnail
                && !thumbnail.starts_with('/')
            {
                problem(format!(
                    "thumbnail must be an absolute path (it is “{thumbnail}”)"
                ));
            }
            if let Some(media) = &k.media {
                media_problems(media, "media", &mut problem);
            }
        }
        Kind::Html(k) => {
            media_problems(&k.media, "media", &mut problem);
            if !(k.viewport.w.is_finite()
                && k.viewport.w >= 1.
                && k.viewport.h.is_finite()
                && k.viewport.h >= 1.)
            {
                problem(format!(
                    "viewport.w and viewport.h must be at least 1 (they are {} and {})",
                    k.viewport.w, k.viewport.h
                ));
            }
            if let Some(snapshot) = &k.snapshot
                && !snapshot.starts_with('/')
            {
                problem(format!(
                    "snapshot must be an absolute path (it is “{snapshot}”)"
                ));
            }
        }
        Kind::File(k) => media_problems(&k.media, "media", &mut problem),
        Kind::Text(k) => {
            if !(k.size.is_finite() && k.size > 0.) {
                problem(format!("size must be above 0 (it is {})", k.size));
            }
        }
        Kind::Note(_) | Kind::Frame(_) => {}
        Kind::Shape(k) => {
            if let Some(width) = k.stroke_width
                && !(width.is_finite() && width >= 0.)
            {
                problem(format!("strokeWidth must be 0 or more (it is {width})"));
            }
        }
        Kind::Sketch(k) => {
            for (i, stroke) in k.strokes.iter().enumerate() {
                if !(stroke.width.is_finite() && stroke.width > 0.) {
                    problem(format!(
                        "strokes[{i}].width must be above 0 (it is {})",
                        stroke.width
                    ));
                }
                if stroke.points.is_empty() {
                    problem(format!("strokes[{i}] has no points"));
                }
                if stroke
                    .points
                    .iter()
                    .any(|p| p.iter().any(|v| !v.is_finite()))
                {
                    problem(format!("strokes[{i}].points must be finite numbers"));
                }
            }
        }
        Kind::Arrow(k) => {
            for (key, end) in [("from", &k.from), ("to", &k.to)] {
                match end {
                    End::Element {
                        element: target, ..
                    } => match document.element(*target) {
                        None => problem(format!(
                            "{key} attaches to element {target}, which does not exist"
                        )),
                        Some(_) if *target == element.id => {
                            problem(format!("{key} cannot attach to the arrow itself"))
                        }
                        Some(t) if t.is_arrow() => problem(format!(
                            "{key} attaches to arrow {target}; arrows attach to elements, not arrows"
                        )),
                        Some(_) => {}
                    },
                    End::Point { x, y, .. } => {
                        if !(x.is_finite() && y.is_finite()) {
                            problem(format!("{key}.x and {key}.y must be finite numbers"));
                        }
                    }
                }
            }
        }
    }
}

fn media_problems(media: &Media, key: &str, problem: &mut dyn FnMut(String)) {
    if !media.path.starts_with('/') {
        problem(format!(
            "{key}.path must be an absolute path (it is “{}”)",
            media.path
        ));
    }
    if let Some(duration) = media.duration
        && !(duration.is_finite() && duration >= 0.)
    {
        problem(format!(
            "{key}.duration must be 0 or more seconds (it is {duration})"
        ));
    }
    for (name, value) in [("width", media.width), ("height", media.height)] {
        if value == Some(0) {
            problem(format!("{key}.{name} must be at least 1"));
        }
    }
    if let Some(fps) = media.fps
        && !(fps.is_finite() && fps > 0.)
    {
        problem(format!("{key}.fps must be above 0 (it is {fps})"));
    }
}
