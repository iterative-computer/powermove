//! Development builds: `powermove://review/flip/…` turns the front editor to
//! a watcher's side without a cloud, and writes what stands to
//! `flip.jsonl` in the profile.
//! `read/<file>` takes a list of links as the cloud answers them,
//! `enter/<video>/<frame>`, `go/<frame>`, `leave`, `turns/<how many>` and
//! `state/<word>` do as they say.
use super::{enter, go, leave, state};
use crate::{review::links, session::Controller};
use gpui::{App, Context, Entity, WeakEntity};
use pm_cloud_client::wire::reviews::Review;
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use std::{cell::RefCell, fs, io::Write as _, time::{Duration, Instant}};

thread_local! {
    static LINKS: RefCell<Vec<Review>> = const { RefCell::new(vec![]) };
}
fn write(v: &Controller, value: &Value) {
    if let Ok(mut file) = fs::File::options().create(true).append(true).open(v.profile.join("flip.jsonl")) {
        let _ = writeln!(file, "{value}");
    }
}
/// The editor's own side, which nothing done here may change.
fn own(v: &Controller, cx: &App) -> Value {
    let Some(p) = &v.published else { return Value::Null };
    let bytes = p.snapshot.root().map(|root| pm_model::json::to_canonical_string(&root.to_value())).unwrap_or_default();
    let view = super::own_view(v);
    let timeline = v.builtins.timeline.as_ref().map(|t| {
        let t = t.read(cx);
        (t.time_mapping().0, t.time_mapping().1)
    });
    let ui = [&p.ui_state.timeline, &p.ui_state.viewer, &p.ui_state.transport].map(|ui| pm_model::json::to_canonical_string(ui));
    json!({
        "document": Sha256::digest(bytes).iter().map(|byte| format!("{byte:02x}")).collect::<String>(),
        "history": [p.history.entries, p.history.applied],
        "dirty": p.dirty,
        "comp": p.snapshot.render_comp(),
        "selection": format!("{:?}", p.selection),
        "time": v.time(),
        "ui": ui,
        "view": json!([view.zoom, view.pan]),
        "timeline": timeline,
        "tool": v.tool,
        "panels": v.builtins.ready,
    })
}
fn tell(v: &mut Controller, word: &str, cx: &App) {
    let newest = v.published.as_ref().and_then(|p| Some(crate::collab::history::of(&v.profile, p)?.head().ok()??.to_string()));
    let flip = state(v).map(|flip| json!({ "picture": format!("{:?}", flip.picture), "edit": flip.edit, "frame": flip.frame, "plays": flip.plays }));
    let value = json!({
        "word": word, "own": own(v, cx), "flip": flip, "newest": newest, "said": v.action_toast.is_some(),
        "footprint": pm_engine_service::memory::phys_footprint(),
    });
    write(v, &value);
}
/// From the file, or from the cloud where none was read.
fn video(v: &Controller, number: &str, cx: &App) -> Option<(Review, usize)> {
    let number: u32 = number.parse().ok()?;
    let clouds = || links::of(&crate::takes_panel::document_id(v.published.as_deref()?)?, cx).into();
    let links = LINKS.with_borrow(|links| (!links.is_empty()).then(|| links.clone())).or_else(clouds)?;
    links.iter().find_map(|link| Some((link.clone(), link.videos.iter().position(|video| video.number == number)?)))
}
pub(crate) fn link(editor: &Entity<Controller>, rest: &str, cx: &mut App) {
    let parts: Vec<&str> = rest.split('/').collect();
    editor.update(cx, |v, cx| match parts[..] {
        ["read", ..] => {
            let file = rest.trim_start_matches("read");
            let links = fs::read(file).map_err(|e| e.to_string()).and_then(|links| serde_json::from_slice(&links).map_err(|e| e.to_string()));
            match links {
                Ok(links) => LINKS.set(links),
                Err(why) => write(v, &json!({ "error": why })),
            }
        }
        ["enter", number, frame] => {
            if let Some((review, at)) = video(v, number, cx) {
                enter(v, &review, &review.videos[at], frame.parse().ok(), cx);
            }
        }
        ["go", frame] => go(v, frame.parse().unwrap_or(0), cx),
        ["leave"] => leave(v, cx),
        ["state", word] => tell(v, word, cx),
        ["turns", times] => turns(times.parse().unwrap_or(0), cx),
        _ => {}
    });
}
/// Turns there and back as often as asked, from whichever video was read
/// first, and says how long each took to its picture.
fn turns(times: usize, cx: &mut Context<Controller>) {
    cx.spawn(async move |this: WeakEntity<Controller>, cx| {
        let mut took = vec![];
        for n in 0..times {
            let begun = Instant::now();
            let Ok(Some(turn)) = this.update(cx, |v, cx| {
                let (review, at) = LINKS.with_borrow(|links| Some((links.first()?.clone(), 0)))?;
                let video = &review.videos[at];
                enter(v, &review, video, Some(n as u32 * 7 % video.film.frames), cx);
                Some(v.flip.turn)
            }) else { return };
            let handed = begun.elapsed();
            while begun.elapsed() < Duration::from_secs(5)
                && this.update(cx, |v, _| v.flip.turn == turn && state(v).is_some_and(|flip| flip.picture != super::Picture::There)).unwrap_or(false)
            {
                cx.background_executor().timer(Duration::from_millis(1)).await;
            }
            let seen = begun.elapsed();
            cx.background_executor().timer(Duration::from_millis(120)).await;
            let back = Instant::now();
            let _ = this.update(cx, |v, cx| leave(v, cx));
            took.push(json!([handed, seen, back.elapsed()].map(|time| time.as_micros() as f64 / 1000.)));
            cx.background_executor().timer(Duration::from_millis(120)).await;
        }
        let _ = this.update(cx, |v, _| write(v, &json!({ "turns": took })));
    })
    .detach();
}
