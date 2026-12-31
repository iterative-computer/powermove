//! Links made up for looking at the export sheet (`collab/fake.rs`):
//! `powermove://review/collab/links/<state>` says which there are.
use crate::collab::fake::{Answer, avatar, id};
use pm_cloud_client::wire::reviews::{Review, ReviewNote};
use serde_json::{Value, json};
use std::sync::Mutex;

static SHOWN: Mutex<Option<String>> = Mutex::new(None);

pub(crate) fn show(state: &str) {
    *SHOWN.lock().unwrap() = Some(state.into());
}
const AT: &str = "2026-12-29T09:30:00.000Z";
fn video(n: u32, number: u32) -> Value {
    json!({
        "id": id(n), "number": number, "state": "ready", "width": 1920, "height": 1080,
        "frameRate": { "num": 25, "den": 1 }, "frames": 750, "audio": true, "commit": null, "comp": "C",
        "range": { "start": 0, "end": 1 }, "by": null, "at": AT, "readyAt": AT, "video": null, "strip": null,
        "played": true, "answers": [], "done": [],
    })
}
fn link(n: u32, client: &str, videos: u32, comp: &str) -> Review {
    serde_json::from_value(told(n, client, videos, comp)).expect("a link")
}
fn told(n: u32, client: &str, videos: u32, comp: &str) -> Value {
    let videos: Vec<_> = (1..=videos).map(|number| video(n + number, number)).collect();
    json!({
        "id": id(n), "workspaceId": id(2), "documentId": "D", "projectId": null, "comp": comp, "client": client,
        "title": "Spring Campaign", "state": "on", "url": format!("https://example.test/r/{n}"), "password": false,
        "endsAt": null, "download": false, "comments": true, "by": null, "createdAt": AT, "may": "send",
        "videos": videos, "notes": { "open": 0, "all": 0 },
    })
}
fn note(n: u32, by: &str, text: &str) -> ReviewNote {
    let mut who = json!({ "id": id(n + 1000), "name": by });
    let face = avatar("ana");
    (who["face"], who["colour"]) = (face["face"].clone(), face["colour"].clone());
    serde_json::from_value(json!({
        "id": id(n), "videoId": id(701), "by": who, "frame": n, "text": text, "ink": [], "at": AT,
        "editedAt": null, "replies": [], "state": "done", "seenTo": null, "still": true,
    }))
    .expect("a note")
}
const SAID: [&str; 4] = [
    "The logo comes in a touch late. Can it land on the beat?",
    "Music quieter here",
    "Could the last title stay up longer? We read it out loud and ran out of time, and the legal line under it needs at least three seconds.",
    "",
];
/// The links of `comp`, `None` where nothing is made up.
pub(super) fn links(comp: &str) -> Option<Vec<(Review, Vec<ReviewNote>)>> {
    SHOWN.lock().unwrap().as_deref().map(|state| made(state, comp))
}
pub(super) fn made(state: &str, comp: &str) -> Vec<(Review, Vec<ReviewNote>)> {
    let notes = |count: usize| (0..count).map(|n| note(800 + n as u32, ["Dana", "Priya"][n % 2], SAID[n % 4])).collect::<Vec<_>>();
    let harbour = link(700, "Harbour Films", 2, comp);
    match state {
        "none" => vec![],
        "one" => vec![(harbour, vec![])],
        "done" => vec![(harbour, notes(4))],
        "many-done" => vec![(harbour, notes(40))],
        "long" => vec![
            (link(700, "Westfield, Harrow & Partners International, Copenhagen", 11, comp), notes(4)),
            (link(720, "The Royal Institute of Contemporary Moving Image", 2, comp), vec![]),
        ],
        _ => vec![
            (harbour, notes(2)),
            (link(720, "Dana at Meridian", 1, comp), vec![]),
            (link(740, "Test Screening", 3, comp), vec![]),
        ],
    }
}

/// What the made-up cloud says of links, which it keeps by their id: enough
/// for one to be made and videos to go up.
pub(crate) fn answer(state: &mut Value, method: &str, parts: &[&str], body: &Value) -> Answer {
    if let ["workspaces", workspace, "reviews"] = parts {
        let known = &mut state["reviews"][body["id"].as_str().unwrap_or_default()];
        if known.is_null() {
            let mut new = body.clone();
            for (key, value) in json!({
                "workspaceId": workspace, "state": "on", "url": "https://example.test/r/spring-7f3a", "comments": true,
                "password": !body["password"].is_null(), "by": null, "createdAt": AT, "may": "send", "videos": [],
                "notes": { "open": 0, "all": 0 },
            })
            .as_object()
            .unwrap()
            {
                new[key] = value.clone();
            }
            *known = new;
        }
        return Ok(known.clone());
    }
    let ["reviews", review, what @ ..] = parts else { return Err((404, "not_found")) };
    let shown = links("C").into_iter().flatten().find(|(shown, _)| shown.id.as_str() == *review);
    let review = &mut state["reviews"][*review];
    if let Some((shown, _)) = shown.filter(|_| review.is_null()) {
        *review = told(0, &shown.client, shown.videos.len() as u32, "C");
        review["id"] = json!(shown.id);
    }
    let nothing = Err((404, "not_found"));
    let Some(videos) = review["videos"].as_array_mut() else { return nothing };
    match (method, what) {
        ("POST", ["videos"]) if !videos.iter().any(|video| video["id"] == body["id"]) => {
            let mut new = video(0, videos.len() as u32 + 1);
            for (key, value) in body.as_object().unwrap() {
                new[key] = value.clone();
            }
            (new["state"], new["readyAt"]) = ("making".into(), Value::Null);
            videos.push(new);
        }
        ("POST", ["videos", id, how @ ("ready" | "withdraw")]) => {
            let Some(video) = videos.iter_mut().find(|video| video["id"] == **id) else { return nothing };
            video["state"] = if *how == "ready" { "ready" } else { "withdrawn" }.into();
        }
        ("POST", ["uploads"]) => {
            let (size, part) = (body["size"].as_u64().unwrap_or(0), 1u64 << 20);
            return Ok(json!({ "state": "open", "id": id(90), "partBytes": part, "partCount": size.div_ceil(part), "parts": [], "expiresAt": AT }));
        }
        ("POST", ["uploads", _, "finish"]) => return Ok(json!({ "state": "stored" })),
        ("PUT", _) => return Ok(Value::Null),
        _ => {}
    }
    Ok(review.clone())
}
