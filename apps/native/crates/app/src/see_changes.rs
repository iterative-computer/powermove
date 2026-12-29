//! What an agent changed, on the timeline itself (`pm_panel_timeline::changes`).
//!
//! The review is built off the main thread from the publication: cuts not
//! yet kept become ghosts at their joins and every cut's two pieces a seam
//! (the records `pm_mcp::cut_review` leaves on the pieces), and layers the
//! latest agent turn added or changed are marked. What a turn changed is
//! read from history ([`HistoryCall::TurnBefore`]: the document before the
//! turn's first step, undone on a copy), never from a record of our own.
use crate::session::Controller;
use gpui::{AppContext, Context};
use pm_kernel::{
    project_changes,
    Call, Caller, ChangeCause, HistoryCall, KernelHandle, Origin, Published, Reply, Request, Writer,
};
use pm_panel_timeline::changes::{By, Came, Ghost, Mark, Review, Stop, Treatment};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

/// The latest turn's layers before it (by id, the open composition's) and
/// the layer ids its steps wrote.
#[derive(Default)]
pub struct Before {
    pub(crate) layers: HashMap<String, Value>,
    pub(crate) touched: HashSet<String>,
    /// Layers other runs added while the turn ran ([`others_added`]).
    pub(crate) others: HashSet<String>,
}

/// The Controller's review state.
#[derive(Default)]
pub struct State {
    /// The turn the marks are for and what it changed from.
    turn: Option<(Vec<Writer>, String, Arc<Before>)>,
    /// Turns a person kept with Keep All: their marks are gone.
    kept: HashSet<Writer>,
    /// (document, revision, writers) last reviewed.
    seen: Option<(u64, u64, Vec<Writer>)>,
    /// The document whose edits `agent_at` and `person_at` follow.
    edits_of: u64,
    /// The revision of the agent's newest edit.
    agent_at: u64,
    /// The revision of the person's newest edit: once it is past the
    /// agent's, they have moved on and the turn's marks are taken as kept.
    person_at: u64,
    task: Option<gpui::Task<()>>,
    /// What the last pull brought, until it is seen or something is edited.
    pulled: Option<Pulled>,
}
/// What came with a pull, a merge or an earlier version, and whose it is.
#[derive(Clone)]
pub(crate) struct Pulled {
    pub came: Came,
    pub by: Option<By>,
    /// Everybody's pictures.
    pub faces: Vec<Value>,
    /// Each with whoever made it.
    pub changes: Arc<Vec<(project_changes::Change, Option<By>)>>,
    /// The document and revision it made.
    pub at: (u64, u64),
    /// It was pushed as well.
    pub sent: bool,
}
/// "Title · “A Quiet Garden”, larger text": the change in one line.
fn in_a_line(change: &project_changes::Change) -> String {
    use project_changes::Kind;
    let text = change.parts.iter().find(|part| part.name == "Text").and_then(|part| part.values.as_ref());
    let said = change.said.iter().map(|said| match text {
        Some([_, is]) if said == "new text" => format!("“{is}”"),
        _ => said.clone(),
    });
    let said = said.collect::<Vec<_>>().join(", ");
    let done = match change.kind {
        Kind::Added => "Added",
        Kind::Removed => "Removed",
        Kind::Changed if said.is_empty() => &crate::collab::compared::row(change).detail,
        Kind::Changed => &said,
    };
    format!("{} · {}", change.name, crate::collab::compared::capital(done))
}
/// The review of a pull with `comp` open: its layers marked, and a stop for
/// every change, so that the bar has as many as the panel said there are.
fn pulled_review(pulled: &Pulled, comp: &str) -> Review {
    use project_changes::{About, Kind};
    let placed = || pulled.changes.iter().filter_map(|(change, by)| Some((change, change.place.as_ref()?, by)));
    let layer = |change: &project_changes::Change| {
        (change.about == About::Layer && change.kind != Kind::Removed).then(|| change.id.clone())
    };
    let marks = placed().filter(|(_, place, _)| place.composition == comp).filter_map(|(change, _, by)| {
        let text = change.parts.iter().find(|part| part.name == "Text").and_then(|part| part.values.as_ref());
        let said = |said: &String| match text {
            Some([was, is]) if said == "new text" => format!("“{was}” → “{is}”"),
            _ => said.clone(),
        };
        let mut lines: Vec<String> = change.said.iter().map(said).collect();
        if lines.len() > 4 {
            let more = lines.len() - 3;
            lines.truncate(3);
            lines.push(format!("{more} more"));
        }
        let treatment = if change.kind == Kind::Added { Treatment::Added } else { Treatment::Changed };
        Some(Mark { layer: layer(change)?, treatment, lines, by: by.clone() })
    });
    let mut stops: Vec<Stop> = pulled.changes.iter().map(|(change, by)| {
        let place = change.place.as_ref();
        Stop {
            composition: place.map(|place| place.composition.clone()).unwrap_or_default(),
            layer: layer(change).filter(|_| place.is_some()),
            at: place.map_or(0., |place| place.at),
            said: in_a_line(change),
            by: by.clone(),
        }
    }).collect();
    // From left to right, one composition after another, and then what is on
    // none.
    let compositions: Vec<String> = stops.iter().map(|stop| stop.composition.clone()).collect();
    let nth = |stop: &Stop| compositions.iter().position(|one| *one == stop.composition);
    stops.sort_by(|a, b| b.placed().cmp(&a.placed()).then(nth(a).cmp(&nth(b))).then(a.at.total_cmp(&b.at)));
    Review {
        marks: marks.collect(),
        stops,
        came: Some(pulled.came.clone()),
        by: pulled.by.clone(),
        faces: pulled.faces.clone(),
        since: Some(pulled.at.1),
        sent: pulled.sent,
        ..Review::default()
    }
}

fn value(node: Option<&pm_model::Node>) -> Value {
    node.map(|n| pm_model::json::to_canonical_string(&n.to_value()))
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or(Value::Null)
}

/// The open composition's layers as JSON (`pm-mcp`'s shape), in stack order.
pub(crate) fn layers(p: &Published) -> Vec<Value> {
    let Some(root) = p.snapshot.root() else {
        return vec![];
    };
    let Some(list) = pm_kernel::model::comp_node(root, Some(&p.snapshot.render_comp()))
        .and_then(|c| c.get("layers"))
    else {
        return vec![];
    };
    (0..).map_while(|i| list.at(i)).map(|l| value(Some(l))).collect()
}

/// The layers of composition `comp` in a whole document value.
fn layers_in(doc: &Value, comp: &str) -> Vec<Value> {
    let comps = &doc["comps"];
    comps
        .as_object()
        .and_then(|m| m.get(comp))
        .or_else(|| comps.as_array().and_then(|a| a.iter().find(|c| c["id"] == comp)))
        .and_then(|c| c["layers"].as_array().cloned())
        .or_else(|| doc["layers"].as_array().cloned())
        .unwrap_or_default()
}

/// Reads what the turn `writers` changed from history (a worker's call).
pub fn read_before(kernel: &KernelHandle, project: &str, comp: &str, writers: &[Writer]) -> Option<Before> {
    let call = Call::History(HistoryCall::TurnBefore {
        writers: writers.to_vec(),
    });
    let reply = kernel
        .call(project, Request::new(Caller::native(), call))
        .wait()?
        .ok()?
        .reply;
    let Reply::Workspace(answer) = reply else {
        return None;
    };
    let doc: Value = serde_json::from_str(&pm_model::json::to_canonical_string(&answer)).ok()?;
    if doc.is_null() {
        return None;
    }
    let layers = layers_in(&doc["before"], comp)
        .into_iter()
        .filter_map(|l| Some((l["id"].as_str()?.to_owned(), l)))
        .collect();
    let touched = doc["layers"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|id| id.as_str().map(str::to_owned))
        .collect();
    Some(Before { layers, touched, others: HashSet::new() })
}

/// The layers of composition `comp` (`now`) that other runs added while a
/// turn ran. `writers`: every run's writers from the turn's first on, in
/// the order each first wrote, and whether it is the turn's. A writer is
/// credited with what came in from its first step to the next writer's.
pub fn others_added(
    kernel: &KernelHandle,
    project: &str,
    comp: &str,
    now: &[Value],
    writers: &[(Writer, bool)],
) -> HashSet<String> {
    let ids = |layers: &mut dyn Iterator<Item = String>| layers.collect::<HashSet<String>>();
    let now = ids(&mut now.iter().filter_map(|l| l["id"].as_str().map(str::to_owned)));
    let befores: Vec<(bool, HashSet<String>)> = writers
        .iter()
        .filter_map(|(writer, own)| {
            let before = read_before(kernel, project, comp, &[*writer])?;
            Some((*own, ids(&mut before.layers.into_keys())))
        })
        .collect();
    let mut others = HashSet::new();
    for (i, (own, at)) in befores.iter().enumerate() {
        if !own {
            let next = befores.get(i + 1).map_or(&now, |(_, next)| next);
            others.extend(next.difference(at).cloned());
        }
    }
    others
}

/// The review of `layers` (the open composition), with the turn's
/// [`Before`] when there is one.
pub fn build(layers: &[Value], before: Option<&Before>) -> Review {
    let mut review = Review::default();
    let end = |l: &Value| l["from"].as_f64().unwrap_or(0.) + l["dur"].as_f64().unwrap_or(0.);
    let from = |l: &Value| l["from"].as_f64().unwrap_or(0.);
    let mut ghosts: HashMap<String, (bool, Ghost)> = HashMap::new();
    let mut seams: Vec<(String, String)> = vec![];
    for l in layers {
        let Some(records) = l["cuts"].as_array() else { continue };
        let id = l["id"].as_str().unwrap_or_default();
        let asset = &l["d"]["asset"];
        let video = l["type"] == "video";
        for r in records {
            let edge_in = r["edge"] == "in";
            // The piece on the join's other side: the same media, meeting it.
            let other = layers.iter().find(|n| {
                n["id"] != l["id"]
                    && &n["d"]["asset"] == asset
                    && n["type"] == l["type"]
                    && if edge_in {
                        (end(n) - from(l)).abs() < 1e-3
                    } else {
                        (from(n) - end(l)).abs() < 1e-3
                    }
            });
            if let Some(n) = other.and_then(|n| n["id"].as_str()) {
                let pair = if edge_in {
                    (n.to_owned(), id.to_owned())
                } else {
                    (id.to_owned(), n.to_owned())
                };
                if !seams.contains(&pair) {
                    seams.push(pair);
                }
            }
            if r["state"] == "kept" {
                continue;
            }
            let Some(cut) = r["id"].as_str() else { continue };
            // A linked pair holds the record twice: the video's copy leads.
            if ghosts.get(cut).is_some_and(|(v, _)| *v || !video) {
                continue;
            }
            ghosts.insert(
                cut.to_owned(),
                (
                    video,
                    Ghost {
                        id: cut.to_owned(),
                        layer: id.to_owned(),
                        time: if edge_in { from(l) } else { end(l) },
                        length: r["length"].as_f64().unwrap_or(0.),
                        kind: r["kind"].as_str().unwrap_or("other").to_owned(),
                        check: !r["check"].is_null() && r["check"] != false,
                        words: r["words"].as_str().unwrap_or_default().to_owned(),
                        reason: r["reason"].as_str().unwrap_or_default().to_owned(),
                    },
                ),
            );
        }
    }
    review.ghosts = ghosts.into_values().map(|(_, g)| g).collect();
    review.ghosts.sort_by(|a, b| a.time.total_cmp(&b.time).then(a.id.cmp(&b.id)));
    review.seams = seams;
    if let Some(before) = before {
        // The clip each media came from (a cut's new pieces are made from it).
        let mut origins: HashMap<&Value, &Value> = HashMap::new();
        for l in before.layers.values() {
            if !l["d"]["asset"].is_null() {
                origins.entry(&l["d"]["asset"]).or_insert(l);
            }
        }
        for l in layers {
            let Some(id) = l["id"].as_str() else { continue };
            match before.layers.get(id) {
                // A cut's new piece is the same media, not something added:
                // what the run did to it (a punch-in) is read against the clip
                // it was cut from.
                None if origins.contains_key(&l["d"]["asset"]) => {
                    let mut piece = l.clone();
                    piece["name"] = origins[&l["d"]["asset"]]["name"].clone();
                    let lines = differences(origins[&l["d"]["asset"]], &piece);
                    if !lines.is_empty() {
                        review.marks.push(Mark {
                            layer: id.to_owned(),
                            treatment: Treatment::Changed,
                            lines,
                            by: None,
                        });
                    }
                }
                None => review.marks.push(Mark {
                    layer: id.to_owned(),
                    treatment: Treatment::Added,
                    lines: l["name"].as_str().map(|n| vec![n.to_owned()]).unwrap_or_default(),
                    by: None,
                }),
                Some(old) if before.touched.contains(id) || before.touched.is_empty() => {
                    let lines = differences(old, l);
                    if !lines.is_empty() {
                        review.marks.push(Mark {
                            layer: id.to_owned(),
                            treatment: Treatment::Changed,
                            lines,
                            by: None,
                        });
                    }
                }
                Some(_) => {}
            }
        }
    }
    review
}

/// Timing a cut or a ripple moves, and the view's own state: not a change
/// to the layer.
const QUIET: [&str; 14] = [
    "from", "dur", "cuts", "held", "id", "trim", "asset", "collapsed", "groupCollapsed",
    "selected", "track", "preferredTrack", "lane", "order",
];

/// A property's value as one leaf: `{v, kf, expr}` reads as its value, or
/// "animated" when it has keys.
fn leaf(v: &Value) -> Value {
    if let Some(o) = v.as_object()
        && o.contains_key("v")
        && (o.contains_key("kf") || o.contains_key("expr"))
    {
        if o["kf"].as_array().is_some_and(|k| !k.is_empty()) {
            return json!({"animated": o["kf"].as_array().map_or(0, Vec::len)});
        }
        return o["v"].clone();
    }
    v.clone()
}
fn flatten(prefix: &str, v: &Value, out: &mut Vec<(String, Value)>) {
    let v = leaf(v);
    match &v {
        Value::Object(o) if !o.contains_key("animated") => {
            for (k, x) in o {
                if QUIET.contains(&k.as_str()) || k.starts_with('_') {
                    continue;
                }
                let path = if prefix.is_empty() { k.clone() } else { format!("{prefix}.{k}") };
                flatten(&path, x, out);
            }
        }
        _ => out.push((prefix.to_owned(), v)),
    }
}
/// "fadeIn" → "Fade in".
fn title(key: &str) -> String {
    let mut out = String::new();
    for (i, c) in key.chars().enumerate() {
        if c.is_uppercase() {
            out.push(' ');
            out.extend(c.to_lowercase());
        } else if i == 0 {
            out.extend(c.to_uppercase());
        } else {
            out.push(c);
        }
    }
    out
}
fn shown(key: &str, v: &Value) -> String {
    let n = |x: f64| {
        let s = if x.abs() >= 100. {
            format!("{x:.0}")
        } else {
            format!("{x:.2}").trim_end_matches('0').trim_end_matches('.').to_owned()
        };
        s.replace('-', "−")
    };
    match v {
        Value::Null => "none".into(),
        Value::Bool(b) => if *b { "on" } else { "off" }.into(),
        Value::Number(x) => {
            let x = x.as_f64().unwrap_or(0.);
            match key {
                "gain" | "volume" if x > 0. => format!("{} dB", n(20. * x.log10())),
                "gain" | "volume" => "−∞ dB".into(),
                "opacity" | "scale" => format!("{}%", n(x)),
                "rotation" => format!("{}°", n(x)),
                "fadeIn" | "fadeOut" | "speed" => n(x),
                _ => n(x),
            }
        }
        Value::String(s) => {
            let short: String = s.chars().take(24).collect();
            format!("“{short}{}”", if short.len() < s.len() { "…" } else { "" })
        }
        Value::Array(a) if a.iter().all(Value::is_number) => {
            let first = a.first().map(|x| shown(key, x)).unwrap_or_default();
            if a.windows(2).all(|w| w[0] == w[1]) {
                first
            } else {
                a.iter().map(|x| shown("", x)).collect::<Vec<_>>().join(", ")
                    + if matches!(key, "scale") { "%" } else { "" }
            }
        }
        Value::Object(o) if o.contains_key("animated") => "animated".into(),
        _ => "set".into(),
    }
}

/// What changed between `old` and `new` (one layer), in plain words, at
/// most four lines.
pub fn differences(old: &Value, new: &Value) -> Vec<String> {
    let mut lines = vec![];
    // Effects by id: added and removed, then each one's own changes.
    let fx = |l: &Value| -> Vec<(String, String)> {
        l["fx"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|f| {
                let name = f["name"].as_str().or(f["type"].as_str()).unwrap_or("effect");
                (f["id"].as_str().unwrap_or(name).to_owned(), name.to_owned())
            })
            .collect()
    };
    let (was, now) = (fx(old), fx(new));
    for (id, name) in &now {
        if !was.iter().any(|(w, _)| w == id) {
            lines.push(format!("Added {}", title(name)));
        }
    }
    for (id, name) in &was {
        if !now.iter().any(|(n, _)| n == id) {
            lines.push(format!("Removed {}", title(name)));
        }
    }
    let (mut a, mut b) = (vec![], vec![]);
    let strip = |l: &Value| {
        let mut l = l.clone();
        if let Some(o) = l.as_object_mut() {
            o.remove("fx");
        }
        l
    };
    flatten("", &strip(old), &mut a);
    flatten("", &strip(new), &mut b);
    let before: HashMap<&str, &Value> = a.iter().map(|(k, v)| (k.as_str(), v)).collect();
    // A property's name: its key, or for an axis its property and the axis
    // ("Position Y"); x and y that changed alike read as the property.
    let changed: Vec<(&str, &Value, &Value)> = b
        .iter()
        .filter_map(|(path, v)| {
            let old = before.get(path.as_str()).copied().unwrap_or(&Value::Null);
            (old != v).then_some((path.as_str(), old, v))
        })
        .collect();
    let split = |path: &str| -> (String, Option<String>) {
        let mut parts = path.rsplit('.');
        let key = parts.next().unwrap_or(path).to_owned();
        match key.as_str() {
            "x" | "y" | "z" => (parts.next().unwrap_or(&key).to_owned(), Some(key.to_uppercase())),
            _ => (key, None),
        }
    };
    let mut done: HashSet<&str> = HashSet::new();
    for (path, old, v) in &changed {
        if !done.insert(path) {
            continue;
        }
        let (key, axis) = split(path);
        // Its other axis changed the same way: one line for both.
        let pair = axis.as_ref().and_then(|_| {
            changed.iter().find(|(p, o, n)| {
                p != path && split(p).0 == key && split(p).1.is_some() && o == old && n == v
            })
        });
        let name = match (&axis, pair) {
            (Some(_), Some((p, _, _))) => {
                done.insert(p);
                title(&key)
            }
            (Some(a), None) => format!("{} {a}", title(&key)),
            (None, _) => title(&key),
        };
        let line = match (old, v) {
            (_, Value::Object(o)) if o.contains_key("animated") => format!("{name} animated"),
            (Value::Null, _) => format!("{name} {}", shown(&key, v)),
            _ => format!("{name} {} → {}", shown(&key, old), shown(&key, v)),
        };
        if !lines.contains(&line) {
            lines.push(line);
        }
    }
    if lines.len() > 4 {
        let more = lines.len() - 3;
        lines.truncate(3);
        lines.push(format!("{more} more"));
    }
    lines
}

impl State {
    /// A person's next layer edit clears the marks until another agent edit,
    /// and so does another branch, a pull or an earlier version.
    pub(crate) fn follow_edits(&mut self, p: &Published) -> bool {
        let document = p.snapshot.doc_id;
        if self.edits_of != document {
            (self.edits_of, self.agent_at, self.person_at) = (document, 0, 0);
            self.turn = None;
        }
        for change in p.changes.iter().filter(|c| c.doc_id == document) {
            let (ChangeCause::Edit { origin, .. }
            | ChangeCause::Write { origin, .. }
            | ChangeCause::Restore { origin, .. }) = &change.cause
            else {
                continue;
            };
            let at = match origin {
                Origin::Agent | Origin::Mcp => &mut self.agent_at,
                // The text tool and viewer drags publish Write steps. Closing
                // the gesture records history without another Edit revision.
                Origin::Interface
                    if matches!(change.cause, ChangeCause::Edit { .. } | ChangeCause::Write { .. })
                        && edits_layers(change) =>
                {
                    &mut self.person_at
                }
                Origin::Interface if matches!(change.cause, ChangeCause::Restore { .. }) => {
                    if change.revision > self.person_at {
                        self.turn = None;
                    }
                    &mut self.person_at
                }
                _ => continue,
            };
            *at = (*at).max(change.revision);
        }
        self.person_at > self.agent_at
    }
}

/// Whether `change` writes a composition's layers (`comps/…` or the root's
/// `layers`).
fn edits_layers(change: &pm_kernel::Change) -> bool {
    use pm_model::PathPart;
    change.ops.iter().any(|op| match op.path() {
        [PathPart::Key(key), ..] if *key == "layers" => true,
        [PathPart::Key(key), _, PathPart::Key(field), ..] => *key == "comps" && *field == "layers",
        _ => false,
    })
}

/// Whether anything of the project was edited after `pulled` came in.
fn edited_since(p: &Published, pulled: &Pulled) -> bool {
    p.snapshot.doc_id != pulled.at.0
        || p.changes.iter().any(|change| {
            change.revision > pulled.at.1
                && match change.cause {
                    ChangeCause::Edit { .. } | ChangeCause::Write { .. } => edits_layers(change),
                    ChangeCause::GestureCancel { .. } => false,
                    _ => true,
                }
        })
}

impl Controller {
    /// Builds the review for the newest publication on a worker, when the
    /// document or the latest agent turn moved since the last one.
    pub(crate) fn refresh_review(&mut self, cx: &mut Context<Self>) {
        let (Some(p), Some(session)) = (self.published.clone(), self.session.as_ref()) else {
            return;
        };
        if self.builtins.timeline.is_none() {
            return;
        }
        let project = session.project.clone();
        let document = p.snapshot.doc_id;
        if let Some(pulled) = self.review.pulled.clone() {
            // Another edit, or its undo: they have moved on.
            if !edited_since(&p, &pulled) {
                // One still being built would put its own in place of this.
                self.review.task = None;
                let comp = p.snapshot.render_comp();
                let review = Arc::new(pulled_review(&pulled, &comp));
                if let Some(timeline) = &self.builtins.timeline {
                    timeline.update(cx, |t, cx| t.set_review(review, HashMap::new(), cx));
                }
                return;
            }
            self.review.pulled = None;
            self.review.seen = None;
        }
        let moved_on = self.review.follow_edits(&p);
        let writers: Vec<Writer> = self
            .mcp
            .latest_turn(&project, document)
            .map(|t| t.writers.iter().map(|(w, _)| *w).collect::<Vec<_>>())
            .unwrap_or_default()
            .into_iter()
            .filter(|w| !self.review.kept.contains(w) && !moved_on)
            .collect();
        let key = (document, p.revision(), writers.clone());
        if self.review.seen.as_ref() == Some(&key) {
            return;
        }
        self.review.seen = Some(key);
        let comp = p.snapshot.render_comp();
        let cached = self
            .review
            .turn
            .as_ref()
            .filter(|(w, id, _)| *w == writers && *id == comp)
            .map(|(_, _, b)| b.clone());
        let kernel = self.kernel.clone();
        let work = cx.background_spawn(async move {
            let before = if writers.is_empty() {
                None
            } else {
                cached.or_else(|| {
                    read_before(&kernel, &project, &comp, &writers).map(Arc::new)
                })
            };
            let layers = layers(&p);
            let mut review = build(&layers, before.as_deref());
            review.ghosts.retain(|g| g.length > 0.);
            let starts: HashMap<String, f64> = layers
                .iter()
                .filter_map(|l| Some((l["id"].as_str()?.to_owned(), l["from"].as_f64()?)))
                .collect();
            (writers, comp, before, review, starts)
        });
        self.review.task = Some(cx.spawn(async move |this, cx| {
            let (writers, comp, before, review, starts) = work.await;
            let _ = this.update(cx, |c, cx| {
                c.review.turn = before.map(|b| (writers, comp, b));
                if let Some(timeline) = &c.builtins.timeline {
                    timeline.update(cx, |t, cx| t.set_review(Arc::new(review), starts, cx));
                }
            });
        }));
    }

    /// Marks what came in on the timeline. Whether there is one, and anything
    /// for its bar to say.
    pub(crate) fn show_pulled(&mut self, pulled: Pulled, cx: &mut Context<Self>) -> bool {
        if pulled.changes.is_empty() || self.builtins.timeline.is_none() {
            return false;
        }
        self.review.pulled = Some(pulled);
        self.refresh_review(cx);
        true
    }
    /// What came in and still stands there was pushed as well.
    pub(crate) fn sent_pulled(&mut self, cx: &mut Context<Self>) {
        if let Some(pulled) = &mut self.review.pulled {
            pulled.sent = true;
            self.refresh_review(cx);
        }
    }
    /// A timeline review action: the cut ones as the Review Cuts card sends
    /// them, `keepAll` (every ghost kept, the turn's marks gone) and
    /// `undoAll` (the turn undone, as Undo Agent Turn).
    pub(crate) fn review_action(&mut self, action: &Value, cx: &mut Context<Self>) {
        match action["type"].as_str().unwrap_or_default() {
            "keepAll" if self.review.pulled.take().is_some() => {
                self.review.seen = None;
                self.refresh_review(cx);
            }
            "undoAll" if self.review.pulled.take().is_some() => {
                self.review.seen = None;
                self.host.borrow().send_command("undo", vec![]);
            }
            "keepAll" => {
                if let Some((writers, _, _)) = self.review.turn.take() {
                    self.review.kept.extend(writers);
                }
                self.review.seen = None;
                if action["ids"].as_array().is_some_and(|a| !a.is_empty()) {
                    self.cut_action(&json!({"type": "cutKeep", "ids": action["ids"]}), cx);
                } else {
                    self.refresh_review(cx);
                }
            }
            "openComposition" => self.open_builtin_composition(action["id"].as_str().unwrap_or_default(), cx),
            "undoAll" => self.undo_agent_turn(cx),
            _ => self.cut_action(action, cx),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// With another branch, a pull or an earlier version in the window, what
    /// the turn began from says nothing any more.
    #[test]
    fn a_turns_marks_stay_with_what_it_worked_on() {
        let base = json!({"id": "base", "type": "shape", "from": 0, "dur": 2, "on": true,
            "d": {"shape": "rect", "w": 10, "h": 10}});
        let desk = crate::parity_tests::Desk::new(crate::parity_tests::project(vec![base]));
        let (kernel, project) = (desk.kernel(), desk.session.project.clone());
        let mut state = State::default();
        let writer = Writer { realm: 77, generation: 1 };
        let agent = Caller { writer, origin: Origin::Agent };
        let turn = |state: &mut State, name: &str| {
            let rename = pm_kernel::Command::SetLayerName { layer_id: "base".into(), name: name.into() };
            let edit = Call::Transact {
                label: None,
                body: pm_kernel::WriteBody::Commands(vec![rename]),
                expected_revision: None,
            };
            let ack = kernel.call_blocking(&project, Request::new(agent, edit)).unwrap();
            assert!(matches!(ack.reply, Reply::Applied { changed: true, .. }), "{:?}", ack.reply);
            assert!(!state.follow_edits(&desk.published()), "the agent's own are for review");
        };
        let other = desk.published().snapshot.root().unwrap().to_value();
        turn(&mut state, "Blue");
        state.turn = Some((vec![writer], String::new(), Arc::default()));
        let here = desk.published().snapshot.clone();
        desk.call(Call::TakeShared {
            file_project: None,
            project: other,
            label: pm_kernel::tx::SWITCHED.into(),
            fonts: None,
            expected_revision: here.revision,
            expected_document: here.doc_id,
        });
        assert!(state.follow_edits(&desk.published()), "nothing here is the agent's");
        // It works on here: read anew, from this branch's own steps.
        turn(&mut state, "Red");
        assert!(state.turn.is_none());
    }

    /// One pull has one number: the bar steps through all the panel listed.
    #[test]
    fn a_pull_has_a_step_for_what_is_on_no_timeline_too() {
        use project_changes::{About, Change, Kind, Place, Shows};
        let change = |about, name: &str, line: &str, said: &[&str], at: Option<(&str, f64)>| Change {
            kind: Kind::Changed,
            about,
            layer_type: None,
            id: name.into(),
            name: name.into(),
            line: line.into(),
            said: said.iter().map(|said| said.to_string()).collect(),
            parts: vec![],
            place: at.map(|(composition, at)| Place { composition: composition.into(), composition_name: "Main".into(), from: at, to: at + 1., at }),
            spans: [None; 2],
            shows: Shows::Picture,
        };
        let changes = [
            change(About::Extensions, "Warm Haze", "Warm Haze updated", &[], None),
            change(About::Layer, "Title", "Title: larger text", &["larger text"], Some(("main", 4.))),
            change(About::Layer, "Logo", "Logo: moved up", &["moved up"], Some(("main", 2.))),
        ];
        let pulled = Pulled {
            came: Came::Pulled,
            by: None,
            faces: vec![],
            changes: Arc::new(changes.into_iter().map(|change| (change, None)).collect()),
            at: (1, 1),
            sent: false,
        };
        let review = pulled_review(&pulled, "main");
        assert_eq!((review.count(), review.marks.len()), (3, 2));
        let stops: Vec<_> = review.stops.iter().map(|stop| (stop.said.as_str(), stop.placed())).collect();
        assert_eq!(stops, [("Logo · Moved up", true), ("Title · Larger text", true), ("Warm Haze · Updated", false)]);
    }

    fn piece(id: &str, from: f64, dur: f64, cuts: Value) -> Value {
        json!({"id": id, "type": "video", "from": from, "dur": dur,
            "d": {"asset": "m1", "trim": {"v": 0, "kf": [], "expr": null}}, "cuts": cuts})
    }

    #[test]
    fn cuts_become_ghosts_at_their_joins_and_seams_between_their_pieces() {
        let layers = vec![
            piece("A", 0., 2., json!([])),
            piece("B", 2., 3., json!([{"id": "cut1", "kind": "filler", "edge": "in", "length": 0.4,
                "words": "um,", "reason": "“um,” before the point", "check": null, "state": null}])),
            piece("C", 5., 1., json!([{"id": "cut2", "kind": "pause", "edge": "in", "length": 1.2,
                "words": "", "reason": "dead air", "check": "unsure", "state": "kept"}])),
        ];
        let r = build(&layers, None);
        assert_eq!(r.ghosts.len(), 1, "a kept cut has no ghost");
        let g = &r.ghosts[0];
        assert_eq!((g.layer.as_str(), g.time, g.kind.as_str()), ("B", 2., "filler"));
        assert_eq!(g.title(), "Filler · 0.4 s · “um,”");
        assert_eq!(r.seams, vec![("A".into(), "B".into()), ("B".into(), "C".into())], "kept cuts still join");
        assert!(r.marks.is_empty(), "no turn, no marks");
    }

    #[test]
    fn a_turn_marks_what_it_added_and_says_what_it_changed() {
        let before = Before {
            layers: [
                ("A".to_owned(), json!({"id": "A", "type": "video", "from": 0, "dur": 9,
                    "d": {"asset": "m1", "gain": 1}, "p": {"scale": {"v": [100, 100], "kf": [], "expr": null}}})),
            ]
            .into_iter()
            .collect(),
            touched: ["A".to_owned()].into_iter().collect(),
            others: HashSet::new(),
        };
        let layers = vec![
            json!({"id": "A", "type": "video", "from": 0, "dur": 4, "d": {"asset": "m1", "gain": 0.708},
                "p": {"scale": {"v": [110, 110], "kf": [], "expr": null}}}),
            json!({"id": "A2", "type": "video", "from": 4, "dur": 4, "d": {"asset": "m1", "gain": 1}}),
            json!({"id": "A3", "type": "video", "name": "A 3", "from": 8, "dur": 1, "d": {"asset": "m1", "gain": 1},
                "p": {"scale": {"v": [110, 110], "kf": [], "expr": null}}}),
            json!({"id": "T", "type": "captions", "from": 0, "dur": 8, "d": {}}),
        ];
        let r = build(&layers, Some(&before));
        let mark = |id: &str| r.marks.iter().find(|m| m.layer == id).cloned();
        assert_eq!(mark("T").map(|m| m.treatment), Some(Treatment::Added));
        assert!(mark("A2").is_none(), "a piece of the same media is not new");
        let punched = mark("A3").unwrap();
        assert_eq!(punched.treatment, Treatment::Changed);
        assert_eq!(punched.lines, vec!["Scale 100% → 110%".to_owned()], "read against the clip it was cut from");
        let a = mark("A").unwrap();
        assert_eq!(a.treatment, Treatment::Changed);
        assert!(a.lines.contains(&"Scale 100% → 110%".to_owned()), "{:?}", a.lines);
        assert!(a.lines.contains(&"Gain 0 dB → −3 dB".to_owned()), "{:?}", a.lines);
        assert!(!a.lines.iter().any(|l| l.starts_with("Dur")), "timing is not a change");
        let framed = differences(
            &json!({"p": {"position": {"x": 540, "y": 960}, "scale": {"x": 177.78, "y": 177.78}}}),
            &json!({"p": {"position": {"x": 540, "y": 979.2}, "scale": {"x": 195.56, "y": 195.56}}}),
        );
        assert_eq!(framed, vec!["Position Y 960 → 979".to_owned(), "Scale 178% → 196%".to_owned()]);
    }
}
