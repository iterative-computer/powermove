//! The review links of the made-up cloud: the notes on the project
//! that is open, as `powermove://review/notes/<story>` has them.
use super::fake::{Answer, ME, OWN, avatar, id, name, notice};
use pm_protocol::common::TICKS_PER_SECOND;
use serde_json::{Value, json};

pub const STORIES: [&str; 9] = ["footage", "motion", "two", "late", "forty", "long", "approved", "changes", "empty"];

/// What was sent: a composition of the project that is open.
#[derive(Clone, Debug)]
pub struct Scene {
    pub document: String,
    pub comp: String,
    pub size: [u32; 2],
    pub rate: [u32; 2],
    pub frames: u32,
    pub commit: Option<String>,
    /// The story's links are somebody else's, and only read.
    pub reads: bool,
    /// The video itself: its hash and size.
    pub film: Option<(String, u64)>,
    /// Pictures of the frames that were written on, one after the other.
    pub stills: Vec<Vec<u8>>,
}
impl Default for Scene {
    fn default() -> Self {
        Self { document: "P1".into(), comp: "main".into(), size: [1920, 1080], rate: [25, 1], frames: 375, commit: None, reads: false, film: None, stills: vec![] }
    }
}
/// The links' numbers, and the first of their videos' and notes'.
pub const ALDER: u32 = 200;
pub const LUMEN: u32 = 300;

fn at(day: u32, minute: u32) -> String {
    format!("2026-12-{day:02}T{:02}:{:02}:00.000Z", 9 + minute / 60, minute % 60)
}
fn visitor(name: &str) -> Value {
    let (n, face, colour) = match name {
        "Maya" => (1, "nova", "pink"),
        "Tom" => (2, "flint", "green"),
        "Dana" => (3, "clover", "blue"),
        "Inés" => (4, "dawn", "orange"),
        _ => (5, "pip", "yellow"),
    };
    json!({"id": id(700 + n), "name": name, "face": face, "colour": colour})
}
/// A ring drawn by hand round a place, in parts of the picture: it starts at
/// the top, goes round and a little past it.
fn ring(x: f64, y: f64, w: f64, h: f64) -> Value {
    let point = |i: u32| {
        let turn = f64::from(i) / 40. * std::f64::consts::TAU - 1.9;
        let loose = 1. + 0.05 * (turn * 1.7).sin() + f64::from(i) * 0.0016;
        [x + w / 2. * loose * turn.cos(), y + h / 2. * loose * turn.sin()].map(|at| (at.clamp(0., 1.) * 1e4).round() / 1e4)
    };
    json!([(0..=44).map(point).collect::<Vec<_>>()])
}
fn arrow(from: [f64; 2], to: [f64; 2]) -> Value {
    let along = |n: u32| {
        let part = f64::from(n) / 24.;
        let bow = (part * std::f64::consts::PI).sin() * 0.02;
        [from[0] + (to[0] - from[0]) * part, from[1] + (to[1] - from[1]) * part - bow]
    };
    let turn = (to[1] - from[1]).atan2(to[0] - from[0]);
    let head = |by: f64| [to[0] - 0.035 * (turn + by).cos(), to[1] - 0.06 * (turn + by).sin()];
    json!([(0..=24).map(along).collect::<Vec<_>>(), [head(0.6), to, head(-0.6)]])
}
/// What somebody wrote, `at` a part of the way through the video.
struct Wrote {
    who: &'static str,
    at: Option<f64>,
    text: String,
    ink: Value,
    state: &'static str,
    replies: Vec<(&'static str, &'static str)>,
}
fn wrote(who: &'static str, at: impl Into<Option<f64>>, text: &str, ink: Value) -> Wrote {
    Wrote { who, at: at.into(), text: text.into(), ink, state: "open", replies: vec![] }
}

struct Story<'a> {
    scene: &'a Scene,
    links: Vec<Value>,
    notes: serde_json::Map<String, Value>,
    news: Vec<Value>,
}
impl Story<'_> {
    /// A link called `title`, with a video for each of `videos`, oldest
    /// first, and what was written on it.
    fn link(&mut self, n: u32, title: &str, videos: Vec<(u32, Vec<Wrote>)>) {
        let scene = self.scene;
        let (mut all, mut notes) = (vec![], vec![]);
        for (i, (day, wrote)) in (0..).zip(videos) {
            let video = id(n + 1 + i);
            let film = scene.film.clone().unwrap_or_else(|| (format!("{:064x}", n + 1 + i), 48_200_000));
            all.push(json!({"id": video, "number": i + 1, "state": "ready", "width": scene.size[0], "height": scene.size[1],
                "frameRate": {"num": scene.rate[0], "den": scene.rate[1]}, "frames": scene.frames, "audio": true,
                "commit": scene.commit, "comp": scene.comp, "range": {"start": 0, "end": ticks(scene)},
                "by": {"id": ME, "name": name(ME), "avatar": avatar(ME)}, "at": at(day, 0), "readyAt": at(day, 4),
                "video": {"sha256": film.0, "size": film.1}, "strip": null,
                "played": true, "answers": [], "done": []}));
            for wrote in wrote {
                let of = notes.len() as u32;
                let replies = wrote.replies.iter().zip(0..).map(|((who, text), i)| {
                    json!({"id": id(n + 800 + of * 5 + i), "by": visitor(who), "text": text, "at": at(day, 40 + of)})
                });
                let picture = wrote.at.and(scene.stills.get(of as usize % scene.stills.len().max(1)));
                let seen = (wrote.state != "open").then(|| json!({"by": {"id": ME, "name": name(ME), "avatar": avatar(ME)}, "at": at(day, 90), "commit": null}));
                notes.push(json!({"id": id(n + 10 + of), "videoId": video, "by": visitor(wrote.who),
                    "frame": wrote.at.map(|at| (at * f64::from(scene.frames)) as u32), "text": wrote.text, "ink": wrote.ink,
                    "at": at(day, 30 + of), "editedAt": null, "replies": replies.collect::<Vec<_>>(),
                    "state": wrote.state, "seenTo": seen, "still": picture.is_some(), "picture": picture.map(|jpeg| base64::Engine::encode(&base64::engine::general_purpose::STANDARD, jpeg))}));
            }
        }
        self.links.push(json!({"id": id(n), "workspaceId": id(OWN), "documentId": scene.document, "projectId": null, "comp": scene.comp,
            "title": title, "state": "on", "url": (!scene.reads).then(|| format!("https://review.example/{n:022}")),
            "password": false, "endsAt": null, "download": false, "comments": true,
            "by": {"id": ME, "name": name(ME), "avatar": avatar(ME)}, "createdAt": at(20, 0),
            "may": if scene.reads { "read" } else { "send" }, "videos": all}));
        self.notes.insert(id(n), json!(notes));
    }
    /// Somebody wrote on the `number`th video of the link last made and has
    /// stopped for now.
    fn round(&mut self, number: u32, notes: usize, answer: Option<&str>) {
        let link = self.links.last_mut().expect("a link");
        let video = number as usize - 1;
        if let Some(answer) = answer {
            link["videos"][video]["answers"] = json!([{"by": visitor("Maya"), "answer": answer, "at": at(30, 50)}]);
        }
        let round = json!({"id": link["id"], "documentId": link["documentId"], "title": link["title"],
            "videoId": link["videos"][video]["id"], "number": number, "notes": notes, "answer": answer});
        // A round of its own each time the story is told.
        static TOLD: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(900);
        let told = TOLD.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.news.push(notice(told, "review_round", json!({"review": round}), 30, false));
    }
}
fn ticks(scene: &Scene) -> i64 {
    (i128::from(scene.frames) * i128::from(scene.rate[1]) * i128::from(TICKS_PER_SECOND) / i128::from(scene.rate[0])) as i64
}
/// The first video, all seen to.
fn before() -> (u32, Vec<Wrote>) {
    let done = wrote("Dana", 0.18, "“In the Garden” sounds like a perfume ad. Something else?", ring(0.5, 0.78, 0.58, 0.2));
    (28, vec![Wrote { state: "done", ..done }])
}
fn four() -> Vec<Wrote> {
    let bigger = wrote("Maya", 0.16, "Can this line be bigger? I can’t read it on my phone.", ring(0.5, 0.92, 0.34, 0.1));
    vec![
        Wrote { replies: vec![("Tom", "Same here. The white on the grass is hard too.")], ..bigger },
        wrote("Tom", 0.37, "Love this shot. Can we stay on it longer?", json!([])),
        wrote("Maya", 0.79, "It ends a bit flat here. Could the title come last instead?", arrow([0.72, 0.3], [0.56, 0.62])),
        wrote("Tom", None, "The music is a bit loud over everything.", json!([])),
    ]
}
/// Has the cloud know the links of `story`, and none beside them.
pub fn tell(state: &mut Value, story: &str, scene: &Scene) {
    let mut told = Story { scene, links: vec![], notes: Default::default(), news: vec![] };
    match story {
        "motion" => {
            told.link(LUMEN, "Harbour Titles", vec![(30, vec![
                wrote("Inés", 0.31, "This comes in late. I’d already looked away.", ring(0.5, 0.82, 0.34, 0.12)),
                wrote("Inés", 0.52, "Can this be our orange? #FF5A1F", ring(0.5, 0.46, 0.25, 0.32)),
            ])]);
            told.round(1, 2, None);
        }
        "two" => {
            told.link(ALDER, "In the Garden", vec![before(), (29, four())]);
            told.link(LUMEN, "Lumen Teaser", vec![(30, vec![
                wrote("Inés", 0.57, "The music gets in the way here. A little softer?", json!([[[0.62, 0.34]]])),
            ])]);
            told.round(1, 1, None);
        }
        "late" => {
            let (day, mut notes) = before();
            notes[0].state = "open";
            told.link(ALDER, "In the Garden", vec![(day, notes), (30, vec![])]);
            told.round(1, 1, None);
        }
        "forty" => {
            const SAID: [&str; 8] = [
                "A bit darker here?", "Love this.", "Can we hold this one longer? It’s gone before I’ve read the sign behind them.",
                "The cut feels early.", "Our logo is the old one.", "Whose voice is this?", "Too loud.", "Could the text come in from the left, like in the other film?",
            ];
            let who = ["Maya", "Tom", "Dana", "Inés"];
            // Most of them in two heaps, as people write.
            let place = |n: usize| match n {
                0..=13 => 0.08 + n as f64 * 0.004,
                14..=27 => 0.55 + (n - 14) as f64 * 0.007,
                n => 0.02 + (n - 28) as f64 * 0.079,
            };
            let mut notes: Vec<_> = (0..40).map(|n| {
                let ink = if n % 3 == 0 { ring(0.3 + (n % 5) as f64 * 0.1, 0.4, 0.2, 0.2) } else { json!([]) };
                let one = wrote(who[n * 7 % 11 % 4], place(n).min(0.995), SAID[n % 8], ink);
                Wrote { state: if n % 9 == 4 { "done" } else if n % 13 == 6 { "dismissed" } else { "open" }, ..one }
            }).collect();
            notes.sort_by(|a, b| a.at.partial_cmp(&b.at).expect("no NaN"));
            told.link(ALDER, "In the Garden", vec![(30, notes)]);
            told.round(1, 40, Some("changes"));
        }
        "long" => {
            let long = "I showed this to everybody on our side and we think the opening is lovely, but the part from here on takes its time in a way that made two of us reach for our phones. Could it get to the point sooner?\n\nAlso: the line at the bottom says “Donaudampfschifffahrtsgesellschaftskapitän”, which is right, but it runs into the edge on a narrow screen.\n\n".repeat(3);
            told.link(ALDER, "In the Garden: A Film About Four Generations of People Who Plant Trees They Will Never See Grown", vec![(30, vec![
                Wrote { replies: vec![("Tom", "Agreed, all of it."), ("Dana", "I like the pace, actually. But I’ve seen it eleven times by now, so I may not be the one to ask about what somebody sees who comes to it cold.")],
                    ..wrote("Maximiliana von Hohenfels-Oberndorff", 0.3, &long, ring(0.5, 0.92, 0.34, 0.1)) },
                wrote("Tom", 0.5, "Supercalifragilisticexpialidociousantidisestablishmentarianism", json!([])),
                wrote("Dana", 0.62, "?", json!([])),
            ])]);
            told.round(1, 3, None);
        }
        "approved" => {
            let mut notes = four();
            notes.iter_mut().for_each(|note| note.state = "done");
            told.link(ALDER, "In the Garden", vec![(28, notes), (30, vec![])]);
            told.round(2, 0, Some("approved"));
        }
        "none" => {}
        "three" => {
            told.link(ALDER, "In the Garden", vec![before(), (30, vec![])]);
            told.link(LUMEN, "Lumen Teaser", vec![(30, vec![])]);
            told.link(400, "Test Screening", vec![(28, vec![]), (29, vec![]), (30, vec![])]);
        }
        "empty" => told.link(ALDER, "In the Garden", vec![(30, vec![])]),
        _ => {
            told.link(ALDER, "In the Garden", vec![before(), (30, four())]);
            told.round(2, 4, (story == "changes").then_some("changes"));
        }
    }
    told.links.reverse();
    (state["links"], state["linkNotes"]) = (json!(told.links), Value::Object(told.notes));
    if let Some(notices) = state["notices"].as_array_mut() {
        notices.retain(|one| one["kind"] != "review_round");
        notices.splice(0..0, told.news);
    }
}

fn find<'a>(list: &'a mut Value, id: &str) -> Result<&'a mut Value, (u16, &'static str)> {
    list.as_array_mut().into_iter().flatten().find(|one| one["id"] == id).ok_or((404, "not_found"))
}
/// The link as it is read, its notes counted.
fn counted(state: &Value, link: &Value) -> Value {
    let notes = state["linkNotes"][link["id"].as_str().unwrap_or_default()].as_array();
    let notes: Vec<_> = notes.into_iter().flatten().collect();
    let mut link = link.clone();
    link["notes"] = json!({"open": notes.iter().filter(|note| note["state"] == "open").count(), "all": notes.len()});
    link
}
/// `/v2/reviews` and `/v2/workspaces/:id/reviews`. A picture goes as Base64.
pub fn answer(state: &mut Value, method: &str, parts: &[&str], query: &str, body: &Value) -> Answer {
    let upload = id(90);
    match (method, parts) {
        ("GET", ["reviews"]) => {
            let mut asked = url::form_urlencoded::parse(query.as_bytes());
            let document = asked.find(|(key, _)| key == "documentId").map(|(_, id)| id.into_owned());
            let links = state["links"].as_array().into_iter().flatten().filter(|link| Some(link["documentId"].as_str().unwrap_or_default()) == document.as_deref());
            Ok(json!({"items": links.map(|link| counted(state, link)).collect::<Vec<_>>()}))
        }
        ("GET", ["workspaces", workspace, "reviews"]) => {
            let links = state["links"].as_array().into_iter().flatten().filter(|link| link["workspaceId"] == *workspace).map(|link| {
                let videos = link["videos"].as_array().map_or(0, Vec::len);
                let mut row = json!({"id": link["id"], "title": link["title"], "projectName": "Launch Film", "by": link["by"],
                    "createdAt": link["createdAt"], "sentAt": link["videos"][videos.max(1) - 1]["readyAt"], "state": link["state"],
                    "videos": videos, "bytes": videos * 48_200_000, "mine": true});
                row.as_object_mut().unwrap().extend(link["row"].as_object().cloned().unwrap_or_default());
                row
            });
            Ok(json!({"items": links.collect::<Vec<_>>()}))
        }
        ("POST", ["workspaces", workspace, "reviews"]) => {
            if !state["links"].is_array() {
                state["links"] = json!([]);
            }
            if find(&mut state["links"], body["id"].as_str().unwrap_or_default()).is_err() {
                let mut link = body.clone();
                let more = json!({"workspaceId": workspace, "state": "on", "url": "https://review.example/0000000000000000000000",
                    "password": !body["password"].is_null(), "comments": true, "by": {"id": ME, "name": name(ME), "avatar": avatar(ME)},
                    "createdAt": at(31, 0), "may": "send", "videos": []});
                link.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
                state["links"].as_array_mut().unwrap().insert(0, link);
            }
            let link = find(&mut state["links"], body["id"].as_str().unwrap_or_default())?.clone();
            Ok(counted(state, &link))
        }
        ("DELETE", ["reviews", id]) => {
            find(&mut state["links"], id)?;
            state["links"].as_array_mut().unwrap().retain(|link| link["id"] != *id);
            Ok(Value::Null)
        }
        ("GET", ["reviews", id, "notes"]) => {
            find(&mut state["links"], id)?;
            Ok(json!({"items": state["linkNotes"][*id].as_array().cloned().unwrap_or_default()}))
        }
        (_, ["reviews", id, "notes", note, rest @ ..]) => {
            let reads = find(&mut state["links"], id)?["may"] == "read";
            let all = &mut state["linkNotes"][*id];
            match (method, rest) {
                ("GET", ["still"]) => Some(find(all, note)?["picture"].clone()).filter(|jpeg| jpeg.is_string()).ok_or((404, "not_found")),
                _ if reads => Err((403, "not_yours")),
                ("POST", ["state"]) => {
                    let one = find(all, note)?;
                    one["state"] = body["state"].clone();
                    one["seenTo"] = match body["state"] == "open" {
                        true => Value::Null,
                        false => json!({"by": {"id": ME, "name": name(ME), "avatar": avatar(ME)}, "at": at(31, 0), "commit": body["commit"]}),
                    };
                    Ok(one.clone())
                }
                ("PUT", ["still"]) => {
                    let one = find(all, note)?;
                    (one["still"], one["picture"]) = (json!(true), body.clone());
                    Ok(Value::Null)
                }
                ("DELETE", []) => {
                    find(all, note)?;
                    all.as_array_mut().unwrap().retain(|one| one["id"] != *note);
                    Ok(Value::Null)
                }
                _ => Err((404, "not_found")),
            }
        }
        (_, ["reviews", id, rest @ ..]) => {
            let link = find(&mut state["links"], id)?;
            if method != "GET" && link["may"] == "read" {
                return Err((403, "not_yours"));
            }
            match (method, rest) {
                ("GET", []) => {}
                ("PATCH", []) => {
                    for (key, to) in body.as_object().into_iter().flatten() {
                        match key.as_str() {
                            "on" => link["state"] = json!(if *to == true { "on" } else { "off" }),
                            "password" => link["password"] = json!(!to.is_null()),
                            key => link[key] = to.clone(),
                        }
                    }
                }
                ("POST", ["videos"]) => {
                    let videos = link["videos"].as_array_mut().unwrap();
                    if videos.iter().all(|video| video["id"] != body["id"]) {
                        let mut video = body.clone();
                        let more = json!({"number": videos.len() + 1, "state": "making", "by": {"id": ME, "name": name(ME), "avatar": avatar(ME)},
                            "at": at(31, 0), "readyAt": null, "video": null, "strip": null, "played": false, "answers": []});
                        video.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
                        videos.push(video);
                    }
                }
                ("POST", ["uploads"]) => {
                    let (size, part) = (body["size"].as_u64().unwrap_or(0), 1u64 << 20);
                    return Ok(json!({"state": "open", "id": upload, "partBytes": part, "partCount": size.div_ceil(part), "parts": [], "expiresAt": at(31, 0)}));
                }
                ("PUT", ["uploads", ..]) => return Ok(Value::Null),
                ("POST", ["uploads", _, "finish"]) => return Ok(json!({"state": "stored"})),
                (_, ["videos", video, what]) => {
                    let video = find(&mut link["videos"], video)?;
                    match (method, *what) {
                        ("PUT", "poster" | "strip") => return Ok(Value::Null),
                        ("GET", "file") => return Ok(json!({"url": "https://review.example/film.mp4", "expiresAt": "2027-01-01T00:00:00.000Z"})),
                        ("POST", "ready") => {
                            (video["state"], video["readyAt"], video["strip"]) = (json!("ready"), json!(at(31, 5)), body["strip"].clone());
                            video["video"] = json!({"sha256": body["sha256"], "size": 48_200_000});
                        }
                        ("POST", "withdraw") => video["state"] = json!("withdrawn"),
                        ("POST", "remove") => (video["state"], video["video"]) = (json!("removed"), Value::Null),
                        _ => return Err((404, "not_found")),
                    }
                }
                _ => return Err((404, "not_found")),
            }
            let link = link.clone();
            Ok(counted(state, &link))
        }
        _ => Err((404, "not_found")),
    }
}
