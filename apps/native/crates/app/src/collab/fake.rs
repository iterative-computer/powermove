//! A cloud for tests and review launches (`PM_NATIVE_REVIEW_CLOUD=1`): it
//! answers the calls the app's own screens make from made-up workspaces, and
//! remembers what is done to them. No network and no account.
use pm_cloud_client::{
    Cloud, Failed, Moved, Reply, Request, Transport,
    person::{Keys, Pretend, fingerprint},
};
use serde_json::{Value, json};
use std::sync::{Arc, LazyLock, Mutex};

/// The review launch's cloud; `None` in any other.
pub fn cloud() -> Option<Cloud> {
    REVIEW.clone().map(|fake| Cloud::new(fake))
}
static REVIEW: LazyLock<Option<Arc<Fake>>> = LazyLock::new(|| {
    std::env::var_os("PM_NATIVE_REVIEW_CLOUD")?;
    Some(Arc::new(Fake::studio()))
});
/// Has the renders of the review launch's cloud stand as `shown` says.
pub fn show_render(shown: &str) {
    if let Some(fake) = &*REVIEW {
        super::fake_renders::show(&mut fake.0.lock().unwrap(), shown);
    }
}
/// Has the review launch's cloud know the review links of a story.
pub fn tell_reviews(story: &str, scene: &super::fake_reviews::Scene) {
    if let Some(fake) = &*REVIEW {
        super::fake_reviews::tell(&mut fake.0.lock().unwrap(), story, scene);
    }
}
/// Has the review launch's cloud know the links of a story of Settings.
pub fn tell_links(story: &str) {
    if let Some(fake) = &*REVIEW {
        super::fake_links::tell(&mut fake.0.lock().unwrap(), story);
    }
}
/// This Mac's keys in a review launch: they sign without Touch ID, unless
/// `PM_NATIVE_ASK` has Linux's own ask.
pub fn keys() -> Keys {
    #[cfg(target_os = "linux")]
    if crate::sharing::asks_here() {
        static OWN: LazyLock<Keys> = LazyLock::new(|| crate::sharing::in_the_keyring(ME));
        return OWN.clone();
    }
    static KEYS: LazyLock<[Arc<Pretend>; 2]> = LazyLock::new(Default::default);
    let [person, sync] = KEYS.clone();
    Keys { person, sync }
}
/// An id that reads as what it is in a failed test: `n` in its last digits.
pub fn id(n: u32) -> String {
    format!("00000000-0000-4000-8000-{n:012}")
}
pub const OWN: u32 = 1;
pub const STUDIO: u32 = 2;
/// Someone else's, which shares one project with the person here.
pub const NORTH: u32 = 3;
pub const ME: &str = "me";

pub struct Fake(Mutex<Value>);

fn known(id: &str) -> (&'static str, &'static str) {
    match id {
        ME => ("Robin Vale", "robin"),
        "ana" => ("Ana Reyes", "ana"),
        "sam" => ("Sam Okafor", "sam"),
        "kit" => ("Kit Lindqvist", "kit"),
        _ => ("Noor Haddad", "noor"),
    }
}
pub(super) fn name(id: &str) -> &'static str {
    known(id).0
}
/// Everybody's picture.
pub fn avatar(id: &str) -> Value {
    let (face, colour) = match id {
        ME => ("dizzy", "yellow"),
        "ana" => ("notch", "blue"),
        "sam" => ("fiddle", "green"),
        "kit" => ("pip", "orange"),
        _ => ("cuppa", "pink"),
    };
    json!({"face": face, "colour": colour})
}
fn person(id: &str) -> Value {
    let (name, handle) = known(id);
    json!({"id": id, "name": name, "handle": handle, "email": format!("{handle}@studio.example"), "avatar": avatar(id)})
}
fn at(day: u32) -> String {
    format!("2026-12-{day:02}T09:30:00.000Z")
}
fn workspace(n: u32, name: &str, role: &str, members: u32) -> Value {
    json!({"id": id(n), "name": name, "default": n == OWN, "role": role, "plan": if n == OWN && lite() { "aerolite" } else { "aero" }, "hosts": true,
        "takesMembers": n != OWN || !lite(),
        "members": members, "createdAt": at(1), "suspended": false,
        "proxiesOnly": false, "deletedAt": null, "goneAt": null})
}
fn project(n: u32, name: &str, of: &Value, role: &str, guests: u32, day: u32) -> Value {
    json!({"id": id(n), "documentId": format!("P{n}"), "name": name, "as": role,
        "workspace": {"id": of["id"], "name": of["name"]},
        "guests": guests, "createdAt": at(2), "updatedAt": at(day), "suspended": false,
        "deletedAt": null, "goneAt": null})
}
pub(super) fn notice(n: u32, kind: &str, detail: Value, day: u32, read: bool) -> Value {
    json!({"id": id(n), "kind": kind, "detail": detail, "createdAt": at(day),
        "readAt": read.then(|| at(day))})
}
pub(super) type Answer = Result<Value, (u16, &'static str)>;

impl Fake {
    /// The workspace made with the account with one shared project, another
    /// they own with three people, a project they are a guest of, and an open invite.
    pub fn studio() -> Self {
        let own = workspace(OWN, "Robin’s Workspace", "owner", 1);
        let team = workspace(STUDIO, "Studio", "owner", 3);
        let north = workspace(NORTH, "North Pictures", "owner", 4);
        let from = person("noor");
        Self(Mutex::new(json!({
            "projects": [
                project(11, "Launch Film", &own, "owner", 2, 23),
                project(21, "Spring Campaign", &team, "owner", 1, 22),
                project(22, "Title Sequence", &team, "owner", 0, 20),
                project(31, "Harbour Documentary", &north, "guest", 1, 21),
            ],
            "workspaces": [own, team],
            "people": {
                id(STUDIO): [
                    member(ME, "owner"), member("ana", "owner"), member("sam", "member"),
                ],
                id(OWN): [member(ME, "owner")],
            },
            "guests": { id(11): ["kit", "sam"], id(21): ["kit"], id(31): [ME] },
            "invites": [{"id": id(41), "from": from, "workspace": {"id": id(NORTH), "name": "North Pictures"},
                "project": {"id": id(32), "name": "Night Market"}, "role": null,
                "createdAt": at(23), "expiresAt": "2027-01-06T09:30:00.000Z"}],
            "sent": [{"id": id(42), "to": "jo@studio.example", "project": null, "role": "member",
                "by": person(ME), "createdAt": at(22), "expiresAt": "2027-01-05T09:30:00.000Z", "in": id(STUDIO)}],
            "notices": [
                notice(51, "guest_joined", json!({"project": {"id": id(21), "name": "Spring Campaign"},
                    "person": {"id": "kit", "name": "Kit Lindqvist"}}), 23, false),
                notice(52, "member_joined", json!({"workspace": {"id": id(STUDIO), "name": "Studio"},
                    "person": {"id": "sam", "name": "Sam Okafor"}, "role": "member"}), 21, true),
                notice(53, "signed_in", json!({"from": "Safari on a Mac"}), 19, true),
            ],
            "macs": [
                {"id": id(61), "name": "Robin’s MacBook Pro", "fingerprint": "4f09c2a71be3", "state": "approved",
                 "createdAt": at(1), "usableAt": null, "lastUsedAt": at(23), "recovered": false},
                {"id": id(62), "name": "Studio Mac", "fingerprint": "a18e55d0327c", "state": "asking",
                 "createdAt": at(23), "usableAt": null, "lastUsedAt": null, "recovered": false},
            ],
            "extensions": [line(71, "kinetic-type"), line(72, "soft-glow"), line(73, "paper-tear")],
            "blocked": [{"id": format!("ext_{}", id(73)), "tree": tree(73), "derived": false},
                {"id": format!("ext_{}", id(72)), "tree": tree(90), "derived": true}],
            "extra": match std::env::var("PM_NATIVE_REVIEW_STORAGE") {
                Ok(_) => 500_000_000_000u64,
                Err(_) => 0,
            },
            "nextPlan": null,
            "ends": false,
            // The plan: `PM_NATIVE_REVIEW_TEAM_PLAN=none` has it buy one.
            "plan": std::env::var("PM_NATIVE_REVIEW_TEAM_PLAN").unwrap_or_else(|_| "aero".into()),
            "next": 100,
        })))
    }
    /// What the cloud would answer; tests ask it straight.
    pub fn answer(&self, method: &str, path: &str, body: &Value) -> Answer {
        let mut state = self.0.lock().unwrap();
        answer(&mut state, method, path, body)
    }
}
#[cfg(test)]
impl Fake {
    /// Changes `field` of what `list` has under `n`, as something that
    /// happened in the cloud.
    pub fn set(&self, list: &str, n: u32, field: &str, to: Value) {
        find(&mut self.0.lock().unwrap(), list, &id(n)).unwrap()[field] = to;
    }
    /// Something happened that the person is told of.
    pub fn tell(&self, n: u32, kind: &str) {
        let mut state = self.0.lock().unwrap();
        state["notices"].as_array_mut().unwrap().insert(0, notice(n, kind, json!({}), 24, false));
    }
    /// The review links of a story (`fake_reviews`), of the project it names.
    pub fn reviews(&self, story: &str, scene: &super::fake_reviews::Scene) {
        super::fake_reviews::tell(&mut self.0.lock().unwrap(), story, scene);
    }
    /// The review links of a story (`fake_links`).
    pub fn links(&self, story: &str) {
        super::fake_links::tell(&mut self.0.lock().unwrap(), story);
    }
    /// Nothing is paid for.
    pub fn no_plan(&self) {
        self.0.lock().unwrap()["plan"] = json!("none");
    }
}
/// `find` for what only answers about a workspace that is there and works,
/// and, `owners`, only its owners. As the server's `memberOf` and `ownerOf`.
fn of<'a>(state: &'a mut Value, id: &str, owners: bool) -> Result<&'a mut Value, (u16, &'static str)> {
    let one = find(state, "workspaces", id)?;
    if !one["deletedAt"].is_null() {
        return Err((404, "not_found"));
    }
    if one["suspended"] == true {
        return Err((403, "suspended"));
    }
    if owners && one["role"] != "owner" {
        return Err((403, "owners_only"));
    }
    Ok(one)
}
fn tree(n: u32) -> String {
    format!("{:08x}{n:032x}", n.wrapping_mul(0x9e37_79b1))
}
/// An extension of the library, as a project's refs name it.
fn line(n: u32, extension: &str) -> Value {
    json!({"id": format!("ext_{}", id(n)), "extensionId": extension, "commit": tree(n + 100), "tree": tree(n),
        "by": {"user": {"id": "ana", "name": "Ana Reyes"}, "as": "owner", "at": at(20)}, "waiting": false})
}
/// `GET /v2/workspaces/:id/storage`. `PM_NATIVE_REVIEW_STORAGE`: `over` the
/// plan, a payment `unpaid`, or footage `ending`.
fn storage(state: &Value, used: u64) -> Value {
    const PLAN: u64 = 250_000_000_000;
    let shown = std::env::var("PM_NATIVE_REVIEW_STORAGE").unwrap_or_default();
    let used = if shown.is_empty() { used } else { 312_400_000_000 };
    let (limit, stored) = (state["extra"].as_u64().unwrap_or(0), used.saturating_sub(PLAN));
    let cents = |bytes: u64| (bytes as f64 * 2.5 / 1e9).ceil() as u64;
    let unpaid = json!({"trouble": "bank", "cents": 1500, "url": "https://invoice.stripe.com/i/review"});
    json!({"used": used, "limit": PLAN, "held": 0, "uploading": 0,
        "extra": {"limit": limit, "limitCents": cents(limit), "most": 1_000_000_000_000u64, "stored": stored,
            "storedCents": cents(stored), "balanceCents": 260, "centsPerGb": 2.5, "disputed": false,
            "paidUntil": (stored > 0).then_some("2027-01-12T09:30:00.000Z"),
            "payment": (shown == "unpaid").then_some(unpaid)},
        "ending": (shown == "ending").then(|| json!({"at": "2027-01-12T09:30:00.000Z", "why": "extra"}))})
}
/// The first workspace's plan is the smaller one.
fn lite() -> bool {
    std::env::var("PM_NATIVE_REVIEW_BILLING").is_ok_and(|b| b == "aerolite")
}
/// `GET /v2/billing` for either.
fn billing(state: &Value, _: &Value) -> Value {
    let plans = json!([{"id": "aerolite", "name": "Aerolite", "priceCents": 999, "credits": 1000},
        {"id": "aero", "name": "Aero", "priceCents": 1999, "credits": 2000}]);
    let paid = state["plan"] == "aero";
    let plan = &plans[usize::from(!lite())];
    json!({"plan": paid.then(|| json!({"id": plan["id"], "name": plan["name"], "priceCents": plan["priceCents"]})),
        "status": paid.then_some("active"), "cancelAtPeriodEnd": state["ends"], "nextPlan": state["nextPlan"],
        "credits": {"included": 2000, "used": 640, "remaining": 1360},
        "period": paid.then(|| json!({"start": at(1), "end": "2027-01-01T00:00:00.000Z"})),
        "daily": paid.then(|| (1..=9).map(|d| json!({"date": format!("2026-12-{d:02}"), "credits": d * 37 % 130})).collect::<Vec<_>>()).unwrap_or_default(), "plans": plans, "extra": {"remaining": 0, "usable": true, "paused": false},
        "extraUsagePack": {"credits": 1000, "priceCents": 1000, "maxQuantity": 20}})
}
fn member(id: &str, role: &str) -> Value {
    let mut member = person(id);
    member["role"] = json!(role);
    member["joinedAt"] = json!(at(3));
    member
}
fn find<'a>(state: &'a mut Value, list: &str, id: &str) -> Result<&'a mut Value, (u16, &'static str)> {
    let items = state[list].as_array_mut().into_iter().flatten();
    items.into_iter().find(|x| x["id"] == id).ok_or((404, "not_found"))
}
fn fresh(state: &mut Value) -> String {
    let n = state["next"].as_u64().unwrap_or(100) as u32;
    state["next"] = json!(n + 1);
    id(n)
}
fn drop_from(list: &mut Value, gone: impl Fn(&Value) -> bool) {
    if let Some(items) = list.as_array_mut() {
        items.retain(|x| !gone(x));
    }
}
const DONE: Value = Value::Null;

fn answer(state: &mut Value, method: &str, path: &str, body: &Value) -> Answer {
    let (path, query) = path.split_once('?').unwrap_or((path, ""));
    let parts: Vec<&str> = path.trim_start_matches("/v2/").split('/').collect();
    let of_workspace = |state: &Value, id: &str, deleted: bool| -> Vec<Value> {
        let all = state["projects"].as_array().cloned().unwrap_or_default();
        let belongs = |p: &Value| {
            p["workspace"]["id"] == id && p["deletedAt"].is_null() != deleted && p["as"] != "guest"
        };
        all.into_iter().filter(belongs).collect()
    };
    match (method, parts.as_slice()) {
        ("GET", ["workspaces"]) => Ok(json!({"items": state["workspaces"]})),
        ("POST", ["workspaces"]) => {
            let made = fresh(state);
            let mut team = workspace(0, body["name"].as_str().unwrap_or("Studio"), "owner", 1);
            team["id"] = json!(made);
            team["plan"] = Value::Null;
            (team["hosts"], team["takesMembers"]) = (json!(false), json!(false));
            state["people"][&made] = json!([member(ME, "owner")]);
            state["workspaces"].as_array_mut().unwrap().push(team.clone());
            Ok(team)
        }
        ("GET", ["workspaces", id]) => {
            let workspace = of(state, id, false)?.clone();
            let sent = state["sent"].as_array().cloned().unwrap_or_default();
            // Only owners invite, and only they are told of it.
            let owns = workspace["role"] == "owner";
            let sent: Vec<_> = sent.into_iter().filter(|x| owns && x["in"] == **id).collect();
            Ok(json!({"workspace": workspace, "people": state["people"][*id], "invites": sent,
                "extensions": state["extensions"].as_array().into_iter().flatten()
                    .map(|e| json!({"id": e["id"], "extensionId": e["extensionId"]})).collect::<Vec<_>>()}))
        }
        ("PATCH", ["workspaces", id]) => {
            let one = find(state, "workspaces", id)?;
            for part in ["name", "proxiesOnly"] {
                if let Some(asked) = body.get(part) {
                    one[part] = asked.clone();
                }
            }
            Ok(one.clone())
        }
        ("DELETE", ["workspaces", id]) => {
            let one = find(state, "workspaces", id)?;
            one["deletedAt"] = json!(at(24));
            one["goneAt"] = json!("2027-01-23T09:30:00.000Z");
            Ok(DONE)
        }
        ("POST", ["workspaces", id, "restore"]) => {
            let one = find(state, "workspaces", id)?;
            one["deletedAt"] = Value::Null;
            one["goneAt"] = Value::Null;
            Ok(one.clone())
        }
        ("POST", ["workspaces", id, "leave"]) => {
            let owners = state["people"][*id].as_array().into_iter().flatten();
            if owners.filter(|p| p["role"] == "owner").count() < 2 {
                return Err((409, "last_owner"));
            }
            drop_from(&mut state["workspaces"], |x| x["id"] == **id);
            Ok(DONE)
        }
        ("PATCH", ["workspaces", id, "members", who]) => {
            let people = state["people"][*id].as_array_mut().ok_or((404, "not_found"))?;
            let one = people.iter_mut().find(|p| p["id"] == **who).ok_or((404, "not_found"))?;
            one["role"] = body["role"].clone();
            Ok(DONE)
        }
        ("DELETE", ["workspaces", id, "members", who]) => {
            drop_from(&mut state["people"][*id], |p| p["id"] == **who);
            Ok(DONE)
        }
        ("GET", ["workspaces", id, "projects"]) => {
            let deleted = query.contains("deleted=1");
            of(state, id, deleted)?;
            Ok(json!({"items": of_workspace(state, id, deleted)}))
        }
        ("GET", ["workspaces", id, "activity"]) => of(state, id, true).map(|_| json!({"items": [
            {"id": self::id(71), "action": "guest_joined", "actor": person("kit"), "createdAt": at(23),
             "detail": {"project": {"id": self::id(21), "name": "Spring Campaign"}, "person": {"id": "kit", "name": "Kit Lindqvist"}}},
            {"id": self::id(72), "action": "guest_invited", "actor": person(ME), "createdAt": at(22),
             "detail": {"project": {"id": self::id(21), "name": "Spring Campaign"}, "to": "@kit"}},
            {"id": self::id(73), "action": "project_created", "actor": person("ana"), "createdAt": at(20),
             "detail": {"project": {"id": self::id(22), "name": "Title Sequence"}}},
        ], "before": null})),
        ("GET", ["workspaces", id, "storage"]) => {
            of(state, id, false)?;
            let used: u64 = if *id == self::id(STUDIO) { 96_400_000_000 } else { 3_200_000_000 };
            Ok(storage(state, used))
        }
        ("POST", ["billing", "storage"]) => {
            state["extra"] = body["limitBytes"].clone();
            Ok(storage(state, 96_400_000_000)["extra"].take())
        }
        ("POST", ["billing", "plan", "quote"]) => {
            let up = body["plan"] == "aero" && (lite() || state["plan"] != "aero");
            let cents = if body["plan"] == "aero" { 1999 } else if body["plan"].is_null() { 0 } else { 999 };
            Ok(json!({"plan": body["plan"], "monthlyCents": cents, "credits": if cents == 1999 { 2000 } else if cents == 999 { 1000 } else { 0 },
                "storage": {"used": storage(state, 96_400_000_000)["used"], "limit": if cents == 1999 { 250_000_000_000u64 } else { 10_000_000_000 }},
                "when": if up { "now" } else { "period_end" }, "at": "2027-01-01T00:00:00.000Z",
                "dueCents": if up { 1487 } else { 0 }, "creditedCents": if up { 612 } else { 0 },
                "taxCents": if up { 100 } else { 0 }, "quote": up.then_some("quote")}))
        }
        ("POST", ["billing", "plan"]) => {
            let now = state["plan"].clone();
            state["ends"] = json!(body["plan"].is_null());
            if !body["quote"].is_null() {
                state["plan"] = body["plan"].clone();
            }
            state["nextPlan"] = if body["plan"] == now || !body["quote"].is_null() { Value::Null } else { body["plan"].clone() };
            Ok(json!({"state": "done"}))
        }
        ("GET", ["workspaces", id, "storage", "old"]) => of(state, id, true).map(|_| json!({"media": [
            {"sha256": "a".repeat(64), "size": 2_400_000_000u64, "kind": "original",
             "projects": [{"id": self::id(21), "name": "Spring Campaign"}]},
        ]})),
        ("POST", ["workspaces", _, "storage", "remove"]) => {
            Ok(json!({"removed": body["media"], "bytes": 2_400_000_000u64, "freedAt": "2027-01-23T09:30:00.000Z"}))
        }
        ("POST", ["workspaces", _, "storage", "restore"]) => Ok(json!({"restored": body["media"]})),
        ("POST", ["workspaces", id, "invites"]) => {
            let mut sent = json!({"id": fresh(state), "to": body["to"], "project": null, "role": body["role"],
                "by": person(ME), "createdAt": at(24), "expiresAt": "2027-01-07T09:30:00.000Z"});
            sent["in"] = json!(id);
            state["sent"].as_array_mut().unwrap().push(sent.clone());
            Ok(json!({"invite": sent, "emailed": true}))
        }
        ("GET", ["projects", "shared"]) => {
            let all = state["projects"].as_array().cloned().unwrap_or_default();
            let items: Vec<Value> = (all.into_iter().filter(|p| p["as"] == "guest"))
                .map(|mut p| {
                    p["owners"] = json!([person("noor")]);
                    p
                })
                .collect();
            Ok(json!({"items": items}))
        }
        ("GET", ["projects", "find"]) => Ok(json!({"items": []})),
        ("GET", ["projects", id]) => find(state, "projects", id).cloned(),
        ("GET", ["projects", id, "people"]) => {
            let project = find(state, "projects", id)?.clone();
            let guest = project["as"] == "guest";
            let mut people: Vec<Value> = vec![];
            let team = project["workspace"]["id"].as_str().unwrap_or_default();
            let members = state["people"][team].as_array().cloned();
            for one in members.unwrap_or_else(|| vec![member("noor", "owner")]) {
                people.push(someone(one["id"].as_str().unwrap(), one["role"].as_str().unwrap(), guest));
            }
            for one in state["guests"][*id].as_array().into_iter().flatten() {
                people.push(someone(one.as_str().unwrap(), "guest", guest));
            }
            let sent = state["sent"].as_array().cloned().unwrap_or_default();
            let invites: Vec<_> = sent.into_iter().filter(|x| x["project"]["id"] == **id).collect();
            Ok(json!({"people": people, "others": if guest { 3 } else { 0 }, "invites": invites}))
        }
        ("DELETE", ["projects", id]) => {
            let one = find(state, "projects", id)?;
            one["deletedAt"] = json!(at(24));
            one["goneAt"] = json!("2027-01-23T09:30:00.000Z");
            Ok(DONE)
        }
        ("POST", ["projects", id, "restore"]) => {
            let one = find(state, "projects", id)?;
            one["deletedAt"] = Value::Null;
            one["goneAt"] = Value::Null;
            Ok(one.clone())
        }
        ("POST", ["projects", id, "move"]) => {
            let to = find(state, "workspaces", body["workspaceId"].as_str().unwrap_or_default())?.clone();
            let one = find(state, "projects", id)?;
            one["workspace"] = json!({"id": to["id"], "name": to["name"]});
            Ok(one.clone())
        }
        ("POST", ["projects", id, "leave"]) => {
            drop_from(&mut state["projects"], |x| x["id"] == **id);
            Ok(DONE)
        }
        ("DELETE", ["projects", id, "guests", who]) => {
            drop_from(&mut state["guests"][*id], |x| x == *who);
            Ok(DONE)
        }
        ("GET", ["billing"]) => Ok(billing(state, body)),
        ("POST", ["billing", "checkout"]) => {
            Ok(json!({"url": "https://checkout.stripe.com/c/pay/cs_review_team"}))
        }
        ("POST", ["billing", "extra-usage", "checkout"]) => {
            Ok(json!({"url": "https://checkout.stripe.com/c/pay/cs_review_credits"}))
        }
        ("POST", ["billing", "portal"]) => {
            Ok(json!({"url": "https://billing.stripe.com/p/session/review"}))
        }
        ("GET", ["projects", id, "refs"]) => {
            let role = find(state, "projects", id)?["as"].clone();
            Ok(json!({"as": role, "proxiesOnly": false, "project": null, "extensions": state["extensions"], "held": [],
                "blocked": state["blocked"], "cleared": []}))
        }
        // This person's own picture: a face, or a photo that is asked for next.
        ("PUT", ["", "v1", "me", "avatar"]) => {
            if body["photo"].is_string() {
                let photo = fresh(state);
                state["photos"][&photo] = body["photo"].clone();
                return Ok(json!({"avatar": {"photo": photo}}));
            }
            let other = body["shuffle"] == true;
            Ok(json!({"avatar": if other { avatar("ana") } else { body.clone() }}))
        }
        ("GET", ["photos", id]) => Some(state["photos"][*id].clone()).filter(Value::is_string).ok_or((404, "not_found")),
        ("PUT", ["workspaces", _, "blocked", ext, tree]) => {
            state["blocked"].as_array_mut().unwrap().push(json!({"id": ext, "tree": tree, "derived": false}));
            Ok(DONE)
        }
        ("DELETE", ["workspaces", _, "blocked", ext, tree]) => {
            drop_from(&mut state["blocked"], |b| b["id"] == *ext && b["tree"] == *tree);
            Ok(DONE)
        }
        ("GET", ["projects", id, "exposure"]) => {
            let name = find(state, "projects", id)?["name"].clone();
            Ok(json!({"projectId": id, "name": name, "guests": [], "extensions": [],
                "open": [{"id": format!("ext_{}", self::id(81)), "extensionId": "soft-glow"},
                    {"id": format!("ext_{}", self::id(82)), "extensionId": "film-grain"}]}))
        }
        ("POST", ["projects", id, "invites"]) => {
            let project = find(state, "projects", id)?.clone();
            let sent = json!({"id": fresh(state), "to": body["to"], "role": null, "by": person(ME),
                "project": {"id": project["id"], "name": project["name"]},
                "createdAt": at(24), "expiresAt": "2027-01-07T09:30:00.000Z", "in": project["workspace"]["id"]});
            state["sent"].as_array_mut().unwrap().push(sent.clone());
            Ok(json!({"invite": sent, "emailed": true}))
        }
        ("GET", ["invites"]) => Ok(json!({"items": state["invites"]})),
        ("POST", ["invites", id, "accept"]) => {
            let invite = find(state, "invites", id)?.clone();
            drop_from(&mut state["invites"], |x| x["id"] == **id);
            let north = workspace(NORTH, "North Pictures", "owner", 4);
            let name = invite["project"]["name"].as_str().unwrap_or("Night Market");
            let mut joined = project(32, name, &north, "guest", 1, 24);
            joined["id"] = invite["project"]["id"].clone();
            state["projects"].as_array_mut().unwrap().push(joined);
            Ok(json!({"workspaceId": null, "projectId": invite["project"]["id"]}))
        }
        ("POST", ["invites", id, "decline"]) => {
            drop_from(&mut state["invites"], |x| x["id"] == **id);
            Ok(DONE)
        }
        ("DELETE", ["invites", id]) => {
            drop_from(&mut state["sent"], |x| x["id"] == **id);
            Ok(DONE)
        }
        ("GET", ["notices"]) => {
            let unread = state["notices"].as_array().into_iter().flatten();
            let unread = unread.filter(|n| n["readAt"].is_null()).count();
            Ok(json!({"items": state["notices"], "unread": unread}))
        }
        ("POST", ["notices", "read"]) => {
            let read = |one: &&mut Value| body["ids"].as_array().is_some_and(|ids| ids.contains(&one["id"]));
            for one in state["notices"].as_array_mut().into_iter().flatten().filter(read) {
                one["readAt"] = json!(at(24));
            }
            Ok(DONE)
        }
        ("GET", ["person", "keys"]) => {
            Ok(json!({"items": state["macs"], "codeApproves": "after_wait"}))
        }
        // This Mac: approved already, or (`PM_NATIVE_REVIEW_NEW_MAC`) asking.
        ("POST", ["person", "keys"]) => {
            use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
            let point = |key: &str| {
                let point = URL_SAFE_NO_PAD.decode(body[key].as_str()?).ok()?;
                <[u8; 65]>::try_from(point).ok()
            };
            let both = point("publicKey").zip(point("syncKey"));
            let (person, sync) = both.ok_or((400, "bad_request"))?;
            let new = std::env::var_os("PM_NATIVE_REVIEW_NEW_MAC").is_some();
            let mac = json!({"id": fresh(state), "name": body["name"], "fingerprint": fingerprint(&person, &sync),
                "state": if new { "asking" } else { "approved" }, "createdAt": at(24), "usableAt": null,
                "lastUsedAt": null, "recovered": false});
            state["macs"].as_array_mut().unwrap().push(mac.clone());
            Ok(mac)
        }
        ("POST", ["person", "keys", id, "code"]) => find(state, "macs", id).map(|_| DONE),
        ("POST", ["person", "keys", id, "confirm"]) => {
            if body["code"] == "000000" {
                return Err((400, "bad_code"));
            }
            let one = find(state, "macs", id)?;
            one["state"] = json!("waiting");
            one["usableAt"] = json!("2026-12-27T09:30:00.000Z");
            Ok(one.clone())
        }
        ("POST", ["person", "challenges"]) => {
            let id = fresh(state);
            let action = body["action"].as_str().unwrap_or_default();
            // Its keys in order and its lists as sets, as the cloud signs it.
            let mut subject = std::collections::BTreeMap::new();
            for (key, value) in body["subject"].as_object().into_iter().flatten() {
                let mut value = value.clone();
                if let Some(items) = value.as_array_mut() {
                    items.sort_by(|a, b| a.as_str().cmp(&b.as_str()));
                    items.dedup();
                }
                subject.insert(key.clone(), value);
            }
            let subject = serde_json::to_string(&subject).unwrap_or_default();
            let message = format!("powermove-person\n1\n{id}\n{ME}\n{action}\n{subject}");
            Ok(json!({"id": id, "message": message, "expiresAt": "2027-01-01T00:00:00.000Z"}))
        }
        ("POST", ["person", "keys", id, "approve"]) => {
            let one = find(state, "macs", id)?;
            one["state"] = json!("approved");
            Ok(one.clone())
        }
        ("DELETE", ["person", "keys", id]) => {
            drop_from(&mut state["macs"], |x| x["id"] == **id);
            Ok(DONE)
        }
        ("POST", ["reports"]) => Ok(DONE),
        (method, parts @ (["reviews", ..] | ["workspaces", _, "reviews"])) => super::fake_reviews::answer(state, method, parts, query, body),
        (method, ["projects", _, "renders", rest @ ..]) => super::fake_renders::answer(state, method, rest, body),
        _ => Err((404, "not_found")),
    }
}
fn someone(id: &str, role: &str, to_guest: bool) -> Value {
    let mut one = person(id);
    one["as"] = json!(role);
    one["since"] = json!(at(5));
    if to_guest {
        one["email"] = Value::Null;
    }
    one
}
impl Transport for Fake {
    fn send(&self, request: Request, _: &mut dyn FnMut(Moved) -> bool) -> Result<Reply, Failed> {
        // A beat, as a network would take, where a person looks on.
        #[cfg(not(test))]
        std::thread::sleep(std::time::Duration::from_millis(300));
        if std::env::var_os("PM_NATIVE_REVIEW_OFFLINE").is_some() {
            return Err(Failed::Offline);
        }
        use base64::{Engine as _, engine::general_purpose::STANDARD};
        let body = match request.body.kind.as_deref() {
            Some("image/jpeg") => json!(STANDARD.encode(&request.body.bytes)),
            _ => serde_json::from_slice(&request.body.bytes).unwrap_or(Value::Null),
        };
        let (status, body) = match self.answer(request.method, &request.path, &body) {
            Ok(Value::Null) => (204, vec![]),
            Ok(Value::String(picture)) => (200, STANDARD.decode(picture).unwrap_or_default()),
            Ok(body) => (200, body.to_string().into_bytes()),
            Err((status, code)) => {
                (status, json!({"error": {"code": code}}).to_string().into_bytes())
            }
        };
        Ok(Reply {
            status,
            retry_after: None,
            body,
        })
    }
}
