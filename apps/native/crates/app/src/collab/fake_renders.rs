//! The renders of the made-up cloud's "Spring Campaign":
//! `powermove://review/collab/render/<state>` has the one asked of Ana stand
//! so, and `to-me` or `to-me-missing` has Ana ask the person here.
use super::fake::{Answer, ME, id};
use serde_json::{Value, json};

pub const PROJECT: u32 = 21;
/// Asked of Ana by the person here, and the other way round.
const MINE: u32 = 81;
pub const THEIRS: u32 = 82;

fn who(id: &str) -> Value {
    json!({"id": id, "name": if id == ME { "Robin Vale" } else { "Ana Reyes" }, "avatar": super::fake::avatar(id)})
}
fn request(n: u32, from: &str, to: &str, comp: &Value, settings: &Value) -> Value {
    json!({
        "id": id(n), "projectId": id(PROJECT), "commit": "a".repeat(40), "comp": comp, "extensions": [],
        "settings": settings, "from": who(from), "to": who(to), "state": "asked",
        "askedAt": "2026-12-24T10:00:00.000Z", "expiresAt": "2026-12-31T10:00:00.000Z", "answeredAt": null,
        "endedAt": null, "drive": [], "drawn": 0, "failure": null, "video": null,
    })
}
fn prores() -> Value {
    json!({
        "format": {"kind": "proRes", "profile": "hq"}, "alpha": "none", "quality": "high",
        "size": {"width": 3840, "height": 2160}, "frameRate": {"num": 24, "den": 1},
        "range": {"start": 0, "end": 705_600_000_i64 * 92}, "audio": true, "motionBlur": true,
        "color": {"kind": "rec709Broadcast"}, "precision": "float16", "dither": true,
        "draftFromProxies": false, "delivery": {"hideCaptions": false, "withoutDolbyVision": false},
    })
}
fn file(n: u32, name: &str, by: &str) -> Value {
    json!({"sha256": format!("{n:064x}"), "size": 3_200_000_000_u64, "state": "drive", "name": name,
        "yours": by == ME, "by": {"user": {"id": by, "name": super::fake::name(by)}, "as": "member",
            "at": "2026-12-20T09:30:00.000Z"}})
}
/// Has the renders stand as `shown` says.
pub fn show(state: &mut Value, shown: &str) {
    let theirs = shown.starts_with("to-me");
    if theirs && let Some(notices) = state["notices"].as_array_mut()
        && notices.iter().all(|notice| notice["kind"] != "render_asked")
    {
        let detail = json!({"project": {"id": id(PROJECT), "name": "Spring Campaign"}, "person": who("ana"),
            "render": {"id": id(THEIRS)}});
        notices.insert(0, super::fake::notice(54, "render_asked", detail, 24, false));
    }
    let renders = &mut state["renders"];
    let (n, made) = match theirs {
        true => (THEIRS, request(THEIRS, "ana", ME, &json!("main"), &prores())),
        false => (MINE, request(MINE, ME, "ana", &json!("main"), &prores())),
    };
    if !renders.is_array() {
        *renders = json!([]);
    }
    let all = renders.as_array_mut().expect("made above");
    let known = all.iter().position(|one| one["id"] == id(n));
    let at = known.unwrap_or_else(|| {
        all.push(made);
        all.len() - 1
    });
    let one = &mut all[at];
    one["state"] = json!(if theirs { "asked" } else { shown });
    one["drawn"] = json!(if shown == "accepted" { 420 } else { 0 });
    one["failure"] = match shown {
        "failed" => json!({"reason": "fonts_missing", "media": []}),
        _ => Value::Null,
    };
    one["video"] = match shown {
        "done" => json!({"sha256": "c".repeat(64), "size": 840_000_000, "state": "stored"}),
        _ => Value::Null,
    };
    state["absent"] = match shown {
        "to-me" => json!([file(1, "Interview Take 2.mov", ME)]),
        "to-me-missing" => json!([file(2, "Drone Over Harbour.mov", "sam")]),
        _ => Value::Null,
    };
}
/// `parts`: what follows `/renders` in the path.
pub fn answer(state: &mut Value, method: &str, parts: &[&str], body: &Value) -> Answer {
    let absent = match &state["absent"] {
        Value::Null => json!([]),
        some => some.clone(),
    };
    match (method, parts) {
        ("GET", []) => Ok(json!({"items": state["renders"].as_array().cloned().unwrap_or_default()})),
        ("POST", []) => {
            let mut made = request(MINE, ME, "ana", &body["comp"], &body["settings"]);
            made["id"] = body["id"].clone();
            state["renders"] = json!([made]);
            Ok(made)
        }
        ("GET", ["people"]) => Ok(json!({
            "commit": "a".repeat(40),
            "people": [
                {"user": who("ana"), "as": "owner", "seen": "now"},
                {"user": {"id": "sam", "name": super::fake::name("sam")}, "as": "member", "seen": "day"},
                {"user": {"id": "kit", "name": super::fake::name("kit")}, "as": "guest", "seen": null},
            ],
            "absent": [file(3, "Interview Take 2.mov", "ana")],
        })),
        ("GET", [render]) => {
            let all = state["renders"].as_array().into_iter().flatten();
            let one = all.into_iter().find(|one| one["id"] == **render).ok_or((404, "not_found"))?;
            Ok(json!({"request": one, "absent": absent}))
        }
        ("POST", [render, what @ ("accept" | "decline" | "cancel" | "progress")]) => {
            let all = state["renders"].as_array_mut().into_iter().flatten();
            let one = all.into_iter().find(|one| one["id"] == **render).ok_or((404, "not_found"))?;
            match *what {
                "accept" => one["state"] = json!("accepted"),
                "decline" => one["state"] = json!("declined"),
                "cancel" => one["state"] = json!("cancelled"),
                _ => {
                    one["drawn"] = body["drawn"].clone();
                    return Ok(Value::Null);
                }
            }
            Ok(one.clone())
        }
        _ => Err((404, "not_found")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pm_cloud_client::wire::renders::{RenderDetail, RenderPeople, RenderRequest, RenderState};
    #[test]
    fn it_answers_as_the_cloud_does() {
        let mut state = json!({});
        for shown in ["asked", "accepted", "declined", "expired", "failed", "done", "to-me", "to-me-missing"] {
            show(&mut state, shown);
            let all: Vec<RenderRequest> =
                serde_json::from_value(answer(&mut state, "GET", &[], &json!({})).unwrap()["items"].take()).unwrap();
            let theirs = shown.starts_with("to-me");
            let one = all.iter().find(|one| one.id.as_str() == id(if theirs { THEIRS } else { MINE })).unwrap();
            assert_eq!(one.state == RenderState::Asked, theirs || shown == "asked");
            let detail = answer(&mut state, "GET", &[one.id.as_str()], &json!({})).unwrap();
            let detail: RenderDetail = serde_json::from_value(detail).unwrap();
            assert_eq!(detail.absent.len(), usize::from(theirs));
        }
        let people: RenderPeople =
            serde_json::from_value(answer(&mut state, "GET", &["people"], &json!({})).unwrap()).unwrap();
        assert_eq!(people.people.len(), 3);
    }
}
