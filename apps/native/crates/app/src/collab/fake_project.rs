//! A shared project for tests and review launches: it stands as it is told
//! to, takes a moment to push or pull, and asks the question it is told to
//! ask. `powermove://review/collab/project/<state>` sets it.
use super::{changes_panel::Way, compared::{Frame, Item, Pair, Stands, stretch}, extensions::Used};
use crate::{sharing::{Ask, AskedRender, Done}, versions::Clip};
use pm_cloud_client::{
    Error, Result,
    shared::{
        Answers, Arrived, Asked, Behind, Conflicts, Extension, FromHere, GuestChange, NotHere, OldFile, Joining, Presence, Question, Secret, Sent, State,
    },
    transfer::{Fetched, Transfer},
    wire::{
        avatar::Who,
        ExtensionCloudId, ExtensionId, Sha1, Uuid,
        library::Reaches,
        people::Role,
        renders::{AskRender, asked as asked_settings},
        sync::{Exposure, Guests, Stamp},
    },
};
use pm_kernel::{
    project_changes::{About, Change, Kind, Place, Shows},
    project_merge::{Conflict, ConflictKind},
};
use pm_panel_timeline::render::Label;
use pm_shell::versions::{Picture, Strip};
use pm_project_history::undone::TakenOut;
use serde_json::{Value, json};
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

static SHOWN: Mutex<Option<Arc<Made>>> = Mutex::new(None);

/// `state` until the next one; unknown ones are a project that isn't shared.
pub fn show(state: &str) {
    *SHOWN.lock().unwrap() = Some(Arc::new(Made { state: state.into(), done: Mutex::new(false) }));
}
pub fn project() -> Option<Arc<Made>> {
    SHOWN.lock().unwrap().clone()
}

/// The states with a question, and what each asks.
const ASKS: [&str; 17] = [
    "from-here", "from-here-many", "secrets", "old-secrets", "old-files", "no-small-copy", "stays-here", "lacks", "takes-out", "merge-takes-out", "undone", "joins", "keep-together", "exists", "guests-read",
    "guest-change", "conflicts",
];

pub struct Made {
    state: String,
    done: Mutex<bool>,
}
fn stamp(name: &str) -> Stamp {
    let first = name.split(' ').next().unwrap_or_default().to_lowercase();
    let first = if first == "robin" { super::fake::ME.to_owned() } else { first };
    let user = json!({"id": first, "name": name, "avatar": super::fake::avatar(&first)});
    serde_json::from_value(json!({"user": user, "as": "member", "at": "2026-12-23T09:30:00.000Z"})).expect("a stamp")
}
fn who(name: &str) -> Who {
    stamp(name).user.expect("somebody")
}
pub(super) fn extension(n: u32, id: &str) -> Extension {
    Extension {
        cloud_id: ExtensionCloudId::new(&format!("ext_{}", super::fake::id(n))).expect("an id"),
        id: ExtensionId::new(id).expect("an id"),
        tree: Sha1(pm_ext_history::ObjectId::from_hex(format!("{n:040x}").as_bytes()).expect("a hash")),
    }
}
/// `mine` and `theirs` as numbers with `unit`, or as they stand.
fn conflict(object: &str, property: &str, path: &str, unit: &str, mine: Value, theirs: Value) -> Conflict {
    let said = |value: &Value| (!unit.is_empty()).then(|| format!("{value}{unit}"));
    let value = |value: &Value| pm_model::json::parse(&value.to_string()).ok();
    Conflict {
        id: format!("{object} {property}"),
        kind: ConflictKind::Changed,
        file: format!("comps/main/layers/{object}.json"),
        path: path.split('/').map(Into::into).collect(),
        base: None,
        said: [said(&mine), said(&theirs)],
        ours: value(&mine),
        theirs: value(&theirs),
        composition: Some("Main".into()),
        object: Some(object.into()),
        property: Some(property.into()),
        chosen: None,
    }
}
/// The other closed a gap, and the person added something after it.
fn gap() -> Conflict {
    let gap = pm_model::json::parse(r#"{"at": 4, "by": -2, "gaps": 1}"#).ok();
    Conflict {
        id: "Gap".into(),
        kind: ConflictKind::Gap,
        file: "comps/main/comp.json".into(),
        path: vec![],
        base: None,
        said: ["Leave", "Move"].map(|side| Some(side.into())),
        ours: None,
        theirs: gap,
        composition: Some("Main".into()),
        object: None,
        property: None,
        chosen: Some(pm_kernel::project_merge::Choice::Theirs),
    }
}
/// In the made-up cloud.
pub fn id() -> Uuid {
    Uuid::new(&super::fake::id(super::fake_renders::PROJECT)).expect("an id")
}
fn ask_ana(asked: &AskedRender) -> Result<Done> {
    let cloud = super::fake::cloud().ok_or(Error::SignedOut)?;
    let ask = AskRender {
        id: asked.id.clone(),
        commit: Sha1(pm_ext_history::ObjectId::from_hex("a".repeat(40).as_bytes()).expect("a hash")),
        comp: asked.comp.clone(),
        to: asked.to.clone(),
        extensions: vec![],
        settings: asked_settings(&asked.settings).ok_or(Error::Unexpected)?,
    };
    Ok(Done::Asked(Box::new(cloud.ask_render(&id(), &ask)?)))
}
fn question(state: &str) -> Option<Question> {
    let secret = |latest| Secret {
        extension: ExtensionId::new("stock-search"),
        file: "src/api.ts".into(),
        line: 14,
        kind: "openai_key",
        latest,
    };
    let file = |n: u8, name: &str, size| OldFile {
        sha256: pm_cloud_client::wire::Sha256::new(&format!("{n:064x}")).expect("a hash"),
        name: name.into(),
        size,
    };
    Some(match state {
        "from-here" | "from-here-many" => {
            let home = std::env::var("HOME").unwrap_or_default();
            let file = |name: &str, path: Option<&str>, size| FromHere {
                name: name.into(),
                path: path.map(|path| format!("{home}/{path}").into()),
                size,
                font: path.is_none(),
                names: name.into(),
            };
            let mut files = vec![
                file("Harbour B-Roll.mov", Some("Movies/Client Footage/Harbour B-Roll.mov"), 1_800_000_000),
                file("Title Render", Some("Desktop/Renders/title_0001.png"), 96_000_000),
                file("Harbour Grotesk", None, 140_000),
            ];
            if state == "from-here-many" {
                files.extend((1..=60).map(|n| {
                    let name = format!("Harbour Take {n:02}.mov");
                    file(&name, Some(&format!("Movies/Client Footage/{name}")), 1_200_000_000)
                }));
            }
            Question::FromHere(files)
        }
        "secrets" => Question::Secrets(vec![secret(true)]),
        "old-secrets" => Question::Secrets(vec![secret(false)]),
        "old-files" => Question::OldFiles(vec![
            file(1, "Interview Take 2.mov", 3_200_000_000),
            file(2, "Room Tone.wav", 48_000_000),
        ]),
        "no-small-copy" => Question::NoSmallCopy(vec![file(3, "Scan 0142.dpx", 212_000_000)]),
        "stays-here" => Question::StaysHere(vec!["Rig on “Camera 2”".into()]),
        "lacks" => Question::Lacks(vec!["deep-glow".into(), "progressive-blur".into()]),
        "takes-out" => Question::TakesOut(TakenOut {
            restore: "1".into(),
            names: vec!["Lower Third".into(), "Title".into()],
            others: 1,
            by: vec!["Ana Reyes".into(), "Kit Lindqvist".into()],
        }),
        "merge-takes-out" => Question::MergeTakesOut {
            branch: "Short Version".into(),
            into: "Main".into(),
            out: TakenOut {
                restore: "1".into(),
                names: vec!["Lower Third".into()],
                others: 0,
                by: vec!["Ana Reyes".into()],
            },
        },
        "undone" => Question::Undone {
            branch: "Short Version".into(),
            into: "Main".into(),
            changes: 2,
            by: vec!["Ana Reyes".into()],
        },
        "joins" => Question::Joins {
            workspace: "Studio".into(),
            extensions: vec![
                Joining { extension: extension(71, "kinetic-type"), can_keep_together: true, itself: false },
                Joining { extension: extension(72, "soft-glow"), can_keep_together: false, itself: false },
            ],
        },
        "keep-together" => {
            let reaches: Reaches = serde_json::from_value(json!({
                "people": [{"workspaceId": super::fake::id(2), "name": "Studio",
                    "people": [{"id": "ana", "name": "Ana Reyes", "invited": false}]}],
                "readers": [{"projectId": super::fake::id(21), "name": "Spring Campaign",
                    "guests": [{"id": "kit", "name": "Kit Lindqvist", "invited": false}],
                    "workspaceId": super::fake::id(1), "extensions": [], "told": false}],
            }))
            .expect("whom it reaches");
            Question::KeepTogether { extension: "kinetic-type".into(), reaches }
        }
        "exists" => Question::Exists {
            extension: extension(72, "soft-glow"),
            existing: extension(74, "soft-glow").cloud_id,
        },
        "guests-read" => {
            let exposure: Exposure = serde_json::from_value(json!({
                "projectId": super::fake::id(21), "name": "Spring Campaign",
                "guests": [{"id": "kit", "name": "Kit Lindqvist", "invited": false}],
                "extensions": [{"id": extension(72, "soft-glow").cloud_id.to_string(), "extensionId": "soft-glow",
                    "tree": format!("{:040x}", 72)}],
                "open": [],
            }))
            .expect("an exposure");
            Question::GuestsRead(vec![exposure])
        }
        "guest-change" | "extensions" => Question::GuestChange {
            extension: extension(72, "soft-glow"),
            by: vec![stamp("Kit Lindqvist")].into(),
            guests: vec![],
            brought: false,
        },
        "conflicts" => Question::Conflicts(Conflicts {
            project: vec![
                conflict("Headline", "Text", "value/d/text", "", json!("Out This Spring"), json!("Out Now")),
                conflict("Headline", "Fill", "value/d/color", "", json!("#FF8800"), json!("#2F6BFF")),
                conflict("Headline", "Position X", "value/p/position.x", "", json!(960), json!(1040)),
                conflict("Headline", "Position Y", "value/p/position.y", "", json!(540), json!(600)),
                conflict("Logo", "Opacity", "value/p/opacity", "%", json!(80), json!(45)),
                conflict("Logo", "Rotation", "value/p/rotation", "°", json!(0), json!(12)),
                gap(),
            ],
            ..Default::default()
        }),
        _ => return None,
    })
}
impl Made {
    /// A transfer's time, stopped when it is.
    fn wait(&self, transfer: &Transfer) -> Result<()> {
        let time = Duration::from_secs(if cfg!(test) { 0 } else { 3 });
        transfer.rehearse("Drone Over Harbour.mov", 1_800_000_000, time)
    }
    /// The state's question, until something is said to it.
    fn asks(&self, answers: &Answers) -> Option<Asked> {
        let said = !(answers.replies.is_empty() && answers.project.is_empty());
        (!said).then(|| question(&self.state).map(Question::ask)).flatten()
    }
}
/// What the project uses from elsewhere, in the states about extensions. The
/// rows need folders of these names in the profile's Library.
pub fn used() -> Option<Vec<Used>> {
    project().filter(|made| matches!(made.state.as_str(), "extensions" | "guest-change"))?;
    let used = |n, id: &str, team: bool, shadows| Used {
        cloud_id: extension(n, id).cloud_id.to_string(),
        id: id.into(),
        own_copy: !team,
        shadows,
        team,
        own: false,
        tree: Some(extension(n, id).tree.to_string()),
    };
    Some(vec![
        used(71, "kinetic-type", true, false),
        used(72, "soft-glow", false, false),
        used(73, "film-grain", false, false),
        used(74, "light-leaks", true, true),
    ])
}
/// What a guest changed in "soft-glow".
fn changed() -> GuestChange {
    let files = |radius: u32| -> pm_ext_history::Files {
        let text = format!(
            "export default effect({{\n  name: \"Soft Glow\",\n  params: {{\n    radius: {radius},\n    amount: 0.6,\n  }},\n}});\n"
        );
        let file = pm_ext_history::File { data: text.into_bytes(), executable: false };
        [("src/index.ts".to_owned(), file)].into_iter().collect()
    };
    GuestChange {
        extension: extension(72, "soft-glow"),
        by: vec![stamp("Kit Lindqvist")].into(),
        before: files(12),
        after: files(24),
    }
}
fn change() -> (ExtensionCloudId, ExtensionId, Sha1, Guests) {
    let Extension { cloud_id, id, tree } = extension(72, "soft-glow");
    (cloud_id, id, tree, vec![stamp("Kit Lindqvist")].into())
}
/// Somebody, who else is in the project, and what `by` and this person changed.
pub fn changes(way: Way, by: &[Who]) -> (Who, usize, Vec<Item>) {
    let state = project().map(|made| made.state.clone()).unwrap_or_default();
    let change = |layer: &str, name: &str, did: &str, spans: [Option<[f64; 2]>; 2]| Change {
        kind: match did {
            "added" => Kind::Added,
            "removed" => Kind::Removed,
            _ => Kind::Changed,
        },
        about: About::Layer,
        layer_type: Some(layer.into()),
        id: name.into(),
        name: name.into(),
        line: format!("{name}: {did}"),
        said: vec![],
        parts: vec![],
        place: spans[1].or(spans[0]).map(|[from, to]| Place { composition: "film".into(), composition_name: "Main".into(), from, to, at: (from + to) / 2. }),
        spans,
        shows: match (layer, spans) {
            ("audio", _) => Shows::Clip,
            (_, [Some(was), Some(is)]) if was != is => Shows::Clip,
            _ => Shows::Picture,
        },
    };
    let stays = [Some([2., 8.]); 2];
    let theirs = match state.as_str() {
        "many" => (0..40usize)
            .map(|n| match (n % 5, n as f64) {
                (0 | 1, at) => change("video", &format!("Harbour {}.mov", n + 1), "moved 3 s later", [Some([at, at + 4.]), Some([at + 3., at + 7.])]),
                (2, at) => change("video", &format!("Pier {}.mov", n + 1), &format!("{}.5 s shorter", n % 3 + 1), [Some([at, at + 6.]), Some([at, at + 4.5 - at % 3.])]),
                (3, at) => change("text", &format!("Caption {}", n + 1), "new text", [Some([at, at + 3.]); 2]),
                (_, at) => change("audio", &format!("Gulls {}", n + 1), "added", [None, Some([at, at + 5.])]),
            })
            .collect(),
        "long" => vec![
            change("video", "Harbour at dawn, second unit, camera B, take 14, colour checked (final final).mov", "1.2 s shorter", [Some([0., 6.]), Some([0., 4.8])]),
            change("text", "Opening title with the name of the ferry and the year it was built", "thicker outline and letters further apart", stays),
        ],
        _ => vec![
            change("text", "Title", "new text", stays),
            change("video", "Crossing Wide.mov", "1.2 s shorter", [Some([0., 6.]), Some([0., 4.8])]),
            change("audio", "Harbour Bells", "added", [None, Some([1., 7.])]),
            change("image", "Logo", "opacity down to 45%", stays),
        ],
    };
    let mine = [
        change("video", "Crane at Dusk.mov", "moved 3 s later", [Some([4., 9.]), Some([7., 12.])]),
        change("text", "Lower Third", "removed", [Some([2., 6.]), None]),
    ];
    // Each person's together, as they are read.
    let several = by.len().max(1);
    let name = |who: &Who| who.name.clone();
    let mut theirs: Vec<Item> =
        theirs.into_iter().enumerate().map(|(n, change)| Item::new(change, by.iter().skip(n % several).take(1).map(name).collect(), false)).collect();
    // The last of them, whoever works on it.
    if let Some(all) = theirs.last_mut().filter(|_| several > 1) {
        all.by = by.iter().map(name).collect();
    }
    theirs.sort_by_key(|item| (item.by.len(), by.iter().position(|who| Some(&who.name) == item.by.first())));
    let mine: Vec<Item> = mine.into_iter().map(|change| Item::new(change, vec![], true)).collect();
    let others = if state == "alone" { 0 } else { by.len().max(2) };
    let (come, go) = (matches!(way, Way::Pull | Way::Both), matches!(way, Way::Push | Way::Both));
    let mut items = if come { theirs } else { vec![] };
    items.extend(mine.into_iter().filter(|_| go));
    (who("Robin Vale"), others, items)
}
/// What a pull of it brings, as many as the panel said: of the `layers` of
/// `composition` the first is by one person, the next by two, and so on. The
/// rest is on no timeline.
pub fn came(layers: &[Value], composition: &str, by: &[Who]) -> Vec<Item> {
    let text = |layer: &Value, member: &str| layer[member].as_str().unwrap_or_default().to_owned();
    let one = |(n, layer): (usize, &Value)| {
        let from = layer["from"].as_f64().unwrap_or(0.);
        let to = from + layer["dur"].as_f64().unwrap_or(0.);
        let (name, said) = (text(layer, "name"), ["moved up", "warmer", "slower fade in"][n % 3]);
        let place = Place { composition: composition.into(), composition_name: "Main".into(), from, to, at: from };
        let change = Change {
            kind: Kind::Changed,
            about: About::Layer,
            layer_type: Some(text(layer, "type")),
            id: text(layer, "id"),
            line: format!("{name}: {said}"),
            name,
            said: vec![said.into()],
            parts: vec![],
            place: Some(place),
            spans: [Some([from, to]); 2],
            shows: Shows::Picture,
        };
        Item::new(change, by.iter().take(n % by.len().max(1) + 1).map(|who| who.name.clone()).collect(), false)
    };
    let (.., all) = changes(Way::Pull, by);
    let nowhere = |mut item: Item| {
        item.change.place = None;
        item
    };
    all.into_iter().enumerate().map(|(n, item)| layers.get(n).map_or_else(|| nowhere(item), |layer| one((n, layer)))).collect()
}
/// Both sides of `shown`: `before.png` and `after.png` in the folder
/// `PM_REVIEW_FRAMES` names, `tall-…` for "long", or a clip `w` points wide.
pub fn pair(shown: Option<&Item>, (w, _): (f64, f64)) -> Pair {
    let state = project().map(|made| made.state.clone()).unwrap_or_default();
    let clip = shown.filter(|item| item.change.shows == Shows::Clip);
    let stands = Some(Stands { composition: "film".into(), at: shown.and_then(|item| item.change.place.as_ref()).map_or(0., |place| place.at), length: if state == "many" { 60. } else { 14. }, ratio: 16. / 9. });
    if let Some((item, [from, to])) = clip.and_then(|item| Some((item, stretch(&item.change)?))) {
        let kind = item.change.layer_type.clone().unwrap_or_default();
        let of = |span: Option<[f64; 2]>| {
            let runs = span?.map(|at| (at - from) / (to - from));
            let ring = |n: usize| {
                let at = n as f64 / w / 2. * (to - from);
                ((1. - (at % 1.5) / 1.6) * (0.55 + 0.15 * (n as f64 * 2.4).sin())) as f32
            };
            let wave = || vec![(0..((runs[1] - runs[0]) * w * 2.) as usize).map(ring).collect()];
            Some(Clip {
                label: Label::for_layer(&kind, None),
                strip: Strip { name: item.change.name.clone(), runs, wave: (kind == "audio").then(wave), ..Strip::default() },
                gain: 1.,
                here: true,
            })
        };
        let [before, after] = item.change.spans.map(|span| Frame::Clip(of(span)));
        return Pair { before, after, lacks: None, stands };
    }
    let of = |side: &str| {
        let tall = if state == "long" { "tall-" } else { "" };
        let folder = std::env::var_os("PM_REVIEW_FRAMES")?;
        let file = std::path::Path::new(&folder).join(format!("{tall}{side}.png"));
        Some(Frame::Drawn(Picture(Arc::new(std::fs::read(file).ok()?))))
    };
    let before = of("before").unwrap_or_default();
    let after = match state.as_str() {
        "loading" => Frame::Drawing,
        "missing" => Frame::Missing("No picture of this version".into()),
        _ => of("after").unwrap_or_default(),
    };
    Pair { before, after, lacks: None, stands }
}
impl Made {
    pub fn check(&self) -> Result<Option<State>> {
        let made = |ahead, changes, by: &[&str]| {
            let behind = Behind { changes, extensions: vec![], by: by.iter().map(|name| who(name)).collect(), mine: false };
            State {
                role: Role::Owner,
                branch: Default::default(),
                presence: Presence::Shared,
                newest: None,
                arriving: false,
                ahead,
                behind: behind.clone(),
                newer: behind,
                pulls: vec![],
                waiting: false,
                going: vec![],
                guests_changes: match used().is_some() {
                    true => vec![change()],
                    false => vec![],
                },
                blocked: vec![],
            }
        };
        if *self.done.lock().unwrap() {
            return Ok(Some(made(0, 0, &[])));
        }
        Ok(Some(match self.state.as_str() {
            "offline" => return Err(Error::Offline),
            "pull" | "conflicts" | "missing" | "loading" => made(0, 3, &["Ana Reyes"]),
            "long" => made(0, 1, &["Ana Reyes"]),
            "many" => made(0, 9, &["Ana Reyes", "Kit Lindqvist", "Sam Okafor"]),
            "both" => made(2, 1, &["Ana Reyes", "Sam Okafor"]),
            "push" | "alone" => made(2, 0, &[]),
            state if ASKS.contains(&state) => made(2, 0, &[]),
            "up-to-date" | "extensions" | "small" => made(0, 0, &[]),
            _ => return Ok(None),
        }))
    }
    /// Whose original can't be had: "small" has a clip that is on Ana's drive.
    pub fn not_here(&self) -> Vec<NotHere> {
        let sha256 = pm_cloud_client::wire::Sha256::new(&"b".repeat(64)).expect("a hash");
        let file = |name: &str| NotHere { sha256, name: name.into(), why: Fetched::Drive(stamp("Ana Reyes")) };
        (self.state == "small").then(|| file("Drone Over Harbour.mov")).into_iter().collect()
    }
    /// What comes of `ask`, a moment later.
    pub fn run(&self, ask: &Ask, transfer: &Transfer) -> Result<Done> {
        if let Ask::Render(asked) = ask {
            return ask_ana(asked);
        }
        let answers = match ask {
            Ask::Find(_) => return Ok(Done::Found(vec![])),
            Ask::ReadGuestChanges => return Ok(Done::GuestChanges(vec![changed()])),
            Ask::Push { answers, .. } | Ask::Pull(answers) | Ask::AddGuestChange(_, answers) => answers,
            _ => return Ok(Done::Settled),
        };
        self.wait(transfer)?;
        if let Some(asked) = self.asks(answers) {
            return Ok(Done::Question(asked));
        }
        *self.done.lock().unwrap() = true;
        if matches!(ask, Ask::Push { .. }) {
            return Ok(Done::Pushed(Sent { versions: 2, changes: 2, ..Default::default() }));
        }
        let mut arrived = Arrived { label: "Pulled changes from Ana Reyes".into(), ..Default::default() };
        if self.state == "missing" {
            let sha256 = pm_cloud_client::wire::Sha256::new(&"b".repeat(64)).expect("a hash");
            arrived.files.push(NotHere {
                sha256,
                name: "Drone Over Harbour.mov".into(),
                why: Fetched::Drive(stamp("Ana Reyes")),
            });
            arrived.missing.push(ExtensionId::new("paper-tear").expect("an id"));
        }
        Ok(Done::Pulled(arrived))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;
    /// Every question has a sheet that names what it is about and a way on or
    /// out of it.
    #[test]
    fn every_question_can_be_read_and_answered() {
        let mut titles = BTreeSet::new();
        for state in ASKS {
            let question = question(state).expect(state);
            let Some(words) = super::super::asking::words(&question) else {
                assert_eq!(state, "conflicts");
                continue;
            };
            assert!(titles.insert(words.title.clone()) || ["old-secrets", "from-here-many"].contains(&state), "{state}");
            assert!(words.yes.is_some() || words.agent, "{state}");
            assert!(!words.text.is_empty() && !words.parts.iter().any(|p| p.rows.is_empty()), "{state}");
        }
    }
    #[test]
    fn the_agent_is_told_where_a_password_is() {
        let Some(Question::Secrets(found)) = question("secrets") else { unreachable!() };
        let text = super::super::asking::take_out("It stopped because", &found);
        assert!(text.ends_with("\nstock-search: src/api.ts, line 14 (OpenAI key)"), "{text}");
    }
    #[test]
    fn what_is_chosen_answers_its_own_clash() {
        use super::super::{asking, conflict_sheet::{Key, Side}};
        let Some(Question::Conflicts(conflicts)) = question("conflicts") else { unreachable!() };
        let clashes = asking::clashes(&conflicts);
        let read: Vec<_> = clashes.iter().map(|c| (&*c.what, &*c.mine, &*c.theirs)).collect();
        assert_eq!(
            read,
            [
                ("Text", "Out This Spring", "Out Now"),
                ("Fill", "#FF8800", "#2F6BFF"),
                ("Position", "960, 540", "1040, 600"),
                ("Opacity", "80%", "45%"),
                ("Rotation", "0°", "12°"),
                ("Later Clips", "Leave", "Move"),
            ]
        );
        // One choice answers both axes.
        let key = |name: &str| Key::Project(name.into());
        assert_eq!(clashes[2].keys, [key("Headline Position X"), key("Headline Position Y")]);
        let mut answers = Answers::default();
        let sides = [Side::Mine, Side::Theirs, Side::Theirs, Side::Mine, Side::Theirs, Side::Theirs];
        let chosen = clashes.iter().zip(sides).flat_map(|(c, side)| c.keys.iter().map(move |key| (key.clone(), side)));
        asking::answer(&mut answers, chosen.collect());
        use pm_kernel::project_merge::Choice::{Ours, Theirs};
        // By id: the gap, Fill, Position X, Position Y, Text, then the logo's.
        let chosen: Vec<_> = answers.project.values().cloned().collect();
        assert_eq!(chosen, [Theirs, Theirs, Theirs, Theirs, Ours, Ours, Theirs]);
    }
}
