//! Someone asks this person to render a version of a project: who, what, and
//! which of the person's own files would appear in it.
use super::{
    extensions::called,
    form::Form,
    invite_sheet::refused,
    notices::verified,
    person::{At, ready},
};
use crate::dialogs::sheet_layout::native::Sheet;
use gpui::App;
use objc2::MainThreadMarker;
use pm_cloud_client::{
    shared::render::Renderer,
    transfer::Transfer,
    wire::{
        Uuid,
        people::{Person, Project},
        renders::{RenderDetail, RenderState, Running},
    },
};
use pm_design::Tokens;
use pm_protocol::{
    common::TICKS_PER_SECOND,
    priority::{ExportFormat, ExportSettings, ProResProfile},
};

/// What the sheet says, apart from how it is laid out.
#[derive(Debug, PartialEq)]
pub struct Words {
    pub title: String,
    pub gives: String,
    /// Why it can't be rendered here at all.
    pub stop: Option<String>,
    pub rows: Vec<(&'static str, String, Option<String>)>,
    pub trust: String,
}
/// `yours`: what each absent file of the person's own is called on this Mac,
/// `None` where it isn't.
pub fn words(
    shown: &RenderDetail,
    project: &str,
    from: Option<&Person>,
    yours: &[Option<String>],
    asked: String,
) -> Words {
    let request = &shown.request;
    let name = request.from.as_ref().map_or("Someone", |who| who.name.as_str());
    let mut rows = vec![
        ("Asked By", name.to_owned(), from.map(verified).filter(|checked| checked != name)),
        ("Version", asked, None),
        ("Video", video(&request.settings), Some(size(&request.settings))),
    ];
    let own = shown.absent.iter().filter(|file| file.yours).zip(yours);
    let (here, gone): (Vec<_>, Vec<_>) = own.partition(|(_, here)| here.is_some());
    if !here.is_empty() {
        let names = here.iter().filter_map(|(_, here)| (*here).clone()).collect::<Vec<_>>();
        rows.push(("Files of Yours", listed(&names), Some("They appear in the video and stay on your drive.".into())));
    }
    let sandboxed = request.extensions.iter().any(|running| {
        matches!(running, Running::Version { guests, .. } if !guests.accepted())
    });
    if !request.extensions.is_empty() {
        let note = "One has a guest’s change nobody added yet. It can’t reach your files.";
        rows.push(("Extensions", request.extensions.len().to_string(), sandboxed.then(|| note.into())));
    }
    let others = shown.absent.iter().filter(|file| !file.yours).map(|file| file.name.clone());
    let lacks: Vec<_> = gone.iter().map(|(file, _)| file.name.clone()).chain(others).collect();
    let blocked = request.extensions.iter().find_map(|running| match running {
        Running::Version { extension_id, blocked: true, .. } => Some(extension_id.as_str()),
        _ => None,
    });
    let stop = match blocked {
        Some(id) => Some(format!("It can’t be rendered: an owner blocked a version of {} since.", called(id))),
        None => (!lacks.is_empty()).then(|| {
            let are = if lacks.len() == 1 { "isn’t" } else { "aren’t" };
            format!("It can’t be rendered on this Mac: {} {are} here or in the cloud.", listed(&lacks))
        }),
    };
    Words {
        title: format!("Render “{project}”"),
        gives: format!("{name} asks you to render this. The video goes to the project when it’s done."),
        stop,
        rows,
        trust: "It’s drawn apart from your own projects, and gives way while you work.".into(),
    }
}
/// `“a.mov”, “b.mov” and 3 more`.
pub(super) fn listed(names: &[String]) -> String {
    let shown: Vec<_> = names.iter().take(3).map(|name| format!("“{name}”")).collect();
    match names.len().saturating_sub(3) {
        0 => shown.join(", "),
        more => format!("{} and {more} more", shown.join(", ")),
    }
}
pub(super) fn video(settings: &ExportSettings) -> String {
    match &settings.format {
        ExportFormat::ProRes { profile } => match profile {
            ProResProfile::Proxy => "ProRes 422 Proxy",
            ProResProfile::Lt => "ProRes 422 LT",
            ProResProfile::Standard => "ProRes 422",
            ProResProfile::Hq => "ProRes 422 HQ",
            ProResProfile::P4444 => "ProRes 4444",
            ProResProfile::P4444Xq => "ProRes 4444 XQ",
        },
        ExportFormat::H264 => "MP4 · H.264",
        ExportFormat::Hevc { .. } => "MP4 · HEVC",
        ExportFormat::Webm { .. } => "WebM",
        ExportFormat::PngSequence { .. } | ExportFormat::PngStill { .. } => "PNG",
    }
    .into()
}
pub(super) fn size(settings: &ExportSettings) -> String {
    let ticks = settings.range.end.get() - settings.range.start.get();
    let seconds = (ticks as f64 / TICKS_PER_SECOND as f64).round() as i64;
    let (minutes, seconds) = (seconds / 60, seconds % 60);
    format!("{} × {}, {minutes}:{seconds:02}", settings.size.width, settings.size.height)
}
fn sheet(words: &Words, tokens: &Tokens) -> Sheet {
    let mtm = MainThreadMarker::new().expect("sheets are made on the main thread");
    let (body, c) = (tokens.typography.body.into(), &tokens.colors);
    let mut sheet = Sheet::new(&words.title, tokens, false, mtm);
    sheet.line(&words.gives, body, c.secondary);
    if let Some(stop) = &words.stop {
        sheet.line(stop, body, c.danger);
    }
    for (label, value, note) in &words.rows {
        sheet.fact(label, value);
        if let Some(note) = note {
            sheet.note(note, note, c.muted);
        }
    }
    sheet.line(&words.trust, body, c.secondary);
    let can = words.stop.is_none();
    sheet.button("decline", "Decline", true, false, false);
    sheet.button("cancel", "Not Now", true, false, true);
    sheet.button("apply", "Render", can, can, false);
    sheet.footer(&["cancel", "apply"], Some("decline"));
    sheet
}

/// Shows what `render` of `project` asks, if it still does.
pub fn open(project: &Uuid, render: &Uuid, at: At, cx: &mut App) {
    let Some(profile) = cx.try_global::<super::Collab>().map(|collab| collab.profile.clone()) else {
        return;
    };
    let (project, render) = (project.clone(), render.clone());
    let read = move |cloud: &pm_cloud_client::Cloud| {
        let shown = cloud.render(&project, &render)?;
        let people = cloud.project_people(&project)?.people;
        let project = cloud.project(&project)?;
        let renderer = Renderer { cloud, profile: &profile, transfer: &Transfer::default(), project: &project };
        let yours = renderer.names_here(&shown)?;
        let from = people.into_iter().map(|found| found.person);
        let from = from.into_iter().find(|p| shown.request.from.as_ref().is_some_and(|who| who.id == p.id));
        Ok((shown, project, from, yours, profile))
    };
    super::run(cx, read, move |answer, cx| match answer {
        Ok((shown, ..)) if shown.request.state != RenderState::Asked => {
            refused("This render isn’t waiting for you any more.", over(shown.request.state), &at.window)
        }
        Ok((shown, project, from, yours, profile)) => {
            let asked = super::day(shown.request.asked_at);
            let words = words(&shown, &project.name, from.as_ref(), &yours, asked);
            show(words, shown, project, profile, at, cx)
        }
        Err(error) => refused("What’s asked can’t be shown.", &super::why(&error), &at.window),
    });
}
fn over(state: RenderState) -> &'static str {
    match state {
        RenderState::Accepted => "You said yes, and it’s being rendered. It’s in Background Tasks.",
        RenderState::Declined => "You declined it.",
        RenderState::Cancelled => "It isn’t needed any more.",
        RenderState::Expired => "Nobody answered it for a week.",
        RenderState::Done => "It’s done.",
        RenderState::Asked | RenderState::Failed => "It couldn’t be finished. They can ask again.",
    }
}
fn show(words: Words, shown: RenderDetail, project: Project, profile: std::path::PathBuf, at: At, cx: &mut App) {
    let parts = (sheet(&words, &at.tokens), Default::default());
    let (window, tokens) = (at.window.clone(), at.tokens.clone());
    Form::present(parts, &window, None, &tokens, cx, move |form, action, cx| match action {
        "decline" => {
            form.wait("decline");
            let (project, id, form) = (project.id.clone(), shown.request.id.clone(), form.clone());
            super::run(cx, move |cloud| cloud.decline_render(&project, &id), move |answer, cx| {
                super::refresh(cx);
                match answer {
                    Ok(_) => form.close(),
                    Err(error) => form.failed("decline", &super::why(&error)),
                }
            });
        }
        "apply" => {
            form.wait("apply");
            let (shown, project, profile) = (shown.clone(), project.clone(), profile.clone());
            let here = At { window: form.open.sheet.window.clone(), tokens: at.tokens.clone() };
            let form = form.clone();
            ready(here, cx, move |answer, cx| match answer {
                Ok(()) => super::renders::accept(profile, project, shown, cx, move |answer, cx| {
                    super::refresh(cx);
                    match answer {
                        Ok(()) => form.close(),
                        Err(error) => form.failed("apply", &super::why(&error)),
                    }
                }),
                Err(why) => form.failed("apply", &why),
            });
        }
        _ => {}
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};
    fn shown(absent: Value, extensions: Value) -> RenderDetail {
        let id = |n: u32| format!("00000000-0000-4000-8000-{n:012}");
        serde_json::from_value(json!({ "absent": absent, "request": {
            "id": id(1), "projectId": id(2), "commit": "a".repeat(40), "comp": "main", "extensions": extensions,
            "settings": {
                "format": { "kind": "proRes", "profile": "hq" }, "alpha": "none", "quality": "high",
                "size": { "width": 3840, "height": 2160 }, "frameRate": { "num": 24, "den": 1 },
                "range": { "start": 0, "end": 705_600_000_i64 * 92 }, "audio": true, "motionBlur": true,
                "color": { "kind": "rec709Broadcast" }, "precision": "float16", "dither": true,
                "draftFromProxies": false, "delivery": { "hideCaptions": false, "withoutDolbyVision": false },
            },
            "from": { "id": "u", "name": "Ana Reyes" }, "to": { "id": "me", "name": "Robin" }, "state": "asked",
            "askedAt": "2026-12-24T10:00:00.000Z", "expiresAt": "2026-12-31T10:00:00.000Z", "answeredAt": null,
            "endedAt": null, "drive": [], "drawn": 0, "failure": null, "video": null,
        } }))
        .unwrap()
    }
    fn file(name: &str, yours: bool) -> Value {
        json!({ "sha256": "b".repeat(64), "size": 9, "state": "drive", "name": name, "yours": yours,
            "by": { "user": null, "as": "member", "at": null } })
    }
    fn ana() -> Person {
        serde_json::from_value(json!({ "id": "u", "name": "Ana Reyes", "handle": "ana", "email": "ana@studio.example" })).unwrap()
    }
    #[test]
    fn it_says_who_what_and_which_files_of_ones_own() {
        // Theirs is another name for it: the person reads the one on this Mac.
        let shown = shown(json!([file("Holiday.mov", true)]), json!([]));
        let said = words(&shown, "Launch Film", Some(&ana()), &[Some("IMG_2041.mov".into())], "Dec 24".into());
        assert_eq!(said.title, "Render “Launch Film”");
        assert_eq!(said.rows[0], ("Asked By", "Ana Reyes".into(), Some("ana@studio.example".into())));
        assert_eq!(said.rows[2], ("Video", "ProRes 422 HQ".into(), Some("3840 × 2160, 1:32".into())));
        assert_eq!(said.rows[3].1, "“IMG_2041.mov”");
        assert_eq!(said.stop, None);
    }
    #[test]
    fn what_cant_be_rendered_here_is_said() {
        let absent = json!([file("Mine.mov", true), file("Sam’s.mov", false)]);
        let said = words(&shown(absent, json!([])), "Launch Film", None, &[None], "Dec 24".into());
        let stop = said.stop.unwrap();
        assert!(stop.contains("“Mine.mov”, “Sam’s.mov” aren’t here"), "{stop}");
        assert!(!said.rows.iter().any(|(label, ..)| *label == "Files of Yours"));

        let glow = |guests: Value, blocked: bool| json!([{
            "id": "ext_6f052594-8f27-4399-96b4-446f4243feca", "extensionId": "glow", "tree": "c".repeat(40),
            "guests": guests, "blocked": blocked,
        }]);
        let guest = json!({ "user": null, "as": "guest", "at": null });
        let said = words(&shown(json!([]), glow(json!([guest]), false)), "Launch Film", None, &[], "Dec 24".into());
        assert!(said.stop.is_none() && said.rows[3].2.as_ref().unwrap().contains("can’t reach your files"));
        let said = words(&shown(json!([]), glow(json!([]), true)), "Launch Film", None, &[], "Dec 24".into());
        assert!(said.stop.unwrap().contains("blocked a version of Glow"));
    }
}
