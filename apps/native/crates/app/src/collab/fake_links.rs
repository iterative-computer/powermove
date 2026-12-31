//! The review links of the made-up cloud's Studio, as Settings lists them:
//! `powermove://review/links/<story>`.
use super::fake::{ME, STUDIO, avatar, id, name};
use serde_json::{Value, json};

pub const STORIES: [&str; 6] = ["none", "one", "forty", "long", "states", "own"];

struct Link<'a> {
    client: &'a str,
    title: &'a str,
    /// `None`: of a project nobody shared.
    project: Option<&'a str>,
    by: &'a str,
    state: &'a str,
    videos: u32,
}
const ALDER: Link = Link { client: "Alder", title: "In the Garden", project: Some("Spring Campaign"), by: ME, state: "on", videos: 2 };

/// `n`th of them, the first the last sent.
fn link(n: u32, one: &Link) -> Value {
    let day = |back: u32| format!("2026-{:02}-{:02}T09:30:00.000Z", 12 - back / 28, 28 - back % 28);
    let who = |of: &str| json!({"id": of, "name": name(of), "avatar": avatar(of)});
    json!({
        "id": id(5000 + n), "workspaceId": id(STUDIO), "documentId": "P21", "projectId": one.project.map(|_| id(21)), "comp": "main",
        "client": one.client, "title": one.title, "state": one.state, "url": format!("https://review.example/{n:022}"),
        "password": one.state == "off", "endsAt": (one.state == "ended").then(|| day(30)), "download": false, "comments": true,
        "by": who(one.by), "createdAt": day(n + 6), "may": "send", "videos": [],
        "row": {"projectName": one.project, "sentAt": (one.videos > 0).then(|| day(n)), "videos": one.videos,
            "bytes": u64::from(one.videos) * 48_200_000, "mine": one.by == ME},
    })
}
/// Has the cloud know the links of `story`, and none beside them.
pub fn tell(state: &mut Value, story: &str) {
    let states = ["on", "off", "ended", "suspended", "lapsed"];
    let made: Vec<Value> = match story {
        "one" => vec![link(0, &ALDER)],
        "forty" => {
            let clients = ["Alder", "Harbour", "Lumen", "Norte", "Fjord & Co.", "Kestrel", "Marlowe"];
            let people = [ME, "ana", "sam"];
            (0..40).map(|n: u32| {
                let of = n as usize;
                let state = if n % 9 == 4 { "off" } else if n % 11 == 7 { "ended" } else { "on" };
                link(n, &Link { client: clients[of % 7], by: people[of % 3], state, videos: 1 + n % 4, ..ALDER })
            }).collect()
        }
        "long" => vec![
            link(0, &Link {
                client: "The Alder & Sons Landscape Architecture Company of Greater",
                title: "In the Garden: A Film About Four Generations of People Who Plant Trees They Will Never See Grown, Second Version",
                project: Some("Spring Campaign With All the Cutdowns and the Vertical Versions for Every Market"),
                ..ALDER
            }),
            link(1, &Link { client: "Donaudampfschifffahrtsgesellschaftskapitänsmützenabzeichen", by: "ana", state: "suspended", ..ALDER }),
        ],
        "states" => {
            let mut all: Vec<_> = states.iter().zip(0..).map(|(state, n)| link(n, &Link { state, ..ALDER })).collect();
            all.push(link(5, &Link { client: "Harbour", project: None, videos: 0, ..ALDER }));
            all.push(link(6, &Link { client: "Lumen", project: None, by: "ana", ..ALDER }));
            all.push(link(7, &Link { client: "Norte", project: None, by: "ana", state: "off", videos: 1, ..ALDER }));
            all
        }
        // Everything the person made of projects nobody shared.
        "own" => vec![link(0, &Link { project: None, ..ALDER }), link(1, &Link { client: "Harbour", project: None, videos: 1, ..ALDER })],
        _ => vec![],
    };
    state["links"] = json!(made);
}
