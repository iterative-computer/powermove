//! One file both sides changed, member by member.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use super::list::{Keyed, moved, same_time, weave};
use super::{
    Choice, Conflict, ConflictKind, DISCRIMINANTS, File, IN_TIME, OWN_DATA, SAID_OF_ASSET, Shape,
    Side, conflict_id, key_of, matches, name_of, ordered_files, same, text_of,
};
use crate::json::{JsString, Map, Value};
use crate::patch::PathPart;
use crate::shared_tree::Files;

/// Members a resolved comment has.
const CLOSED: [&str; 3] = ["resolvedAt", "resolvedBy", "resolvedByAccount"];

/// The base's, ours and theirs.
type Sides<'v> = [Option<&'v Value>; 3];

pub(super) struct Values<'a> {
    choices: &'a BTreeMap<String, Choice>,
    name: &'a str,
    file: Option<File>,
    /// The files kept so far, for one that orders them, and the names of
    /// those that are there or not by a person's answer.
    kept: Option<(&'a Files, &'a BTreeSet<String>)>,
    /// Whether the layer's `d.data` is the app's own.
    own_data: bool,
    /// Whether what differs is a fact of this Mac's that no one chose.
    settled: bool,
    path: Vec<PathPart>,
    pub conflicts: Vec<Conflict>,
}

impl<'a> Values<'a> {
    pub fn new(
        choices: &'a BTreeMap<String, Choice>,
        name: &'a str,
        kept: Option<(&'a Files, &'a BTreeSet<String>)>,
    ) -> Self {
        Values {
            choices,
            name,
            file: File::of(name),
            kept,
            own_data: false,
            settled: false,
            path: Vec::new(),
            conflicts: Vec::new(),
        }
    }

    fn at<T>(&mut self, part: PathPart, run: impl FnOnce(&mut Self) -> T) -> T {
        self.path.push(part);
        let out = run(self);
        self.path.pop();
        out
    }

    /// Both sides' values can't both stay: the answer there is, or ours and
    /// a conflict.
    pub fn clash(&mut self, kind: ConflictKind, sides: Sides<'_>) -> Option<Value> {
        let [base, ours, theirs] = sides;
        if self.settled {
            return std::cmp::min_by_key(ours, theirs, |v| (v.is_none(), text_of(*v))).cloned();
        }
        let texts = sides.map(text_of);
        let id = conflict_id(
            kind,
            self.name,
            &self.path,
            &texts[0],
            [&texts[1], &texts[2]],
        );
        match self.choices.get(&id) {
            Some(Choice::Ours) => ours.cloned(),
            Some(Choice::Theirs) => theirs.cloned(),
            Some(Choice::Value(value)) => Some(value.clone()),
            None => {
                self.conflicts.push(Conflict {
                    id,
                    kind,
                    file: self.name.to_owned(),
                    path: self.path.clone(),
                    base: base.cloned(),
                    ours: ours.cloned(),
                    theirs: theirs.cloned(),
                    composition: None,
                    object: None,
                    property: None,
                    said: [None, None],
                    chosen: None,
                });
                ours.cloned()
            }
        }
    }

    pub fn value(&mut self, shape: Shape, sides: Sides<'_>) -> Option<Value> {
        let [b, o, t] = sides;
        if same(o, t) || same(t, b) {
            return o.cloned();
        }
        if same(o, b) {
            return t.cloned();
        }
        if self.file == Some(File::Layer) && matches("value/locked_intent", &self.path) {
            return Some(set_by_hand(sides));
        }
        let shape = match shape {
            // A file both made holds nothing the base could tell apart.
            _ if self.path.is_empty() && self.file == Some(File::Layer) => {
                self.own_data = [b, o, t].into_iter().flatten().all(is_own_data);
                shape
            }
            Shape::One if self.own_data && matches("value/d/data", &self.path) => Shape::Data,
            _ => shape,
        };
        let merged = match shape {
            Shape::One => None,
            Shape::Order => {
                let kept = self.kept;
                kept.map(|(files, asked)| {
                    self.order(sides, &ordered_files(files, self.name), asked)
                })
            }
            Shape::Keyed(keys, _) => self.list(shape, keys, sides),
            Shape::Property(_) if changes_mode(sides) => None,
            Shape::Data if [b, o, t].iter().any(|v| mode(*v).is_some()) => {
                let property = Shape::Property(&crate::shared_tree::fields::CHANNEL);
                return self.value(property, sides);
            }
            _ => self.members(shape, sides),
        };
        merged.or_else(|| {
            // The app writes nothing chosen as `null` or not at all.
            let set = sides.map(|v| v.filter(|v| !v.is_null()));
            if same(set[1], set[2]) {
                return o.or(t).cloned();
            }
            if same(set[1], set[0]) {
                return t.cloned();
            }
            if same(set[2], set[0]) {
                return o.cloned();
            }
            let gone = b.is_some() && (o.is_none() || t.is_none());
            self.clash(
                if gone {
                    ConflictKind::Deleted
                } else {
                    ConflictKind::Changed
                },
                sides,
            )
        })
    }

    /// `None` when the object is one value: it isn't one on every side, it
    /// was made on both, or one side made it another thing.
    fn members(&mut self, shape: Shape, sides: Sides<'_>) -> Option<Value> {
        let empty = Map::new();
        let [b, Some(Value::Object(o)), Some(Value::Object(t))] = sides else {
            return None;
        };
        let b = match b {
            Some(Value::Object(b)) => b,
            None | Some(Value::Null)
                if matches!(shape, Shape::Members(_)) || self.path.len() <= 1 =>
            {
                &empty
            }
            _ => return None,
        };
        let changed = |k: &str| {
            let was = b.get(k);
            was.is_some() && (!same(was, o.get(k)) || !same(was, t.get(k)))
        };
        if DISCRIMINANTS.iter().any(|k| changed(k)) {
            return None;
        }
        let mut out = Map::new();
        let mut done: BTreeSet<JsString> = BTreeSet::new();
        if self.path.len() == 1 && self.file == Some(File::Comment) {
            self.thread(b, o, t, &mut out, &mut done);
        }
        if matches("value/d", &self.path) {
            self.styled_text(b, o, t, &mut out, &mut done);
        }
        let keyed = |m: &Map| {
            m.get("kf")
                .and_then(Value::as_array)
                .is_some_and(|k| !k.is_empty())
        };
        let auto = |m: &Map| m.get("autoBezier").and_then(Value::as_bool) == Some(true);
        let keys: BTreeSet<&JsString> = b.keys().chain(o.keys()).chain(t.keys()).collect();
        for key in keys {
            if done.contains(key) {
                continue;
            }
            // A keyed value is its keys, and what it was before them is only
            // kept; an automatic key's ease follows from its neighbours.
            let follows = (key == "v" && keyed(o) && keyed(t))
                || ((key == "inEase" || key == "outEase") && auto(o) && auto(t));
            let was = self.settled;
            self.settled |= follows;
            let merged = self.member(shape, key, [b, o, t]);
            self.settled = was;
            if let Some(value) = merged {
                out.insert(key.clone(), value);
            }
        }
        Some(Value::Object(out))
    }

    fn member(&mut self, shape: Shape, key: &JsString, sides: [&Map; 3]) -> Option<Value> {
        self.at(PathPart::Key(key.clone()), |this| {
            let shape = this
                .file
                .map_or(Shape::One, |file| shape.inside(file, &this.path));
            this.value(shape, sides.map(|side| side.get_key(key)))
        })
    }

    /// An asset: what a person said of it merges, and the facts about its
    /// file stay with the file.
    pub fn asset(&mut self, sides: Sides<'_>) -> Option<Value> {
        let shape = Shape::of_file(File::Asset);
        let record = |side: Option<&Value>| side.and_then(|s| s.get("value")?.as_object().cloned());
        let same_file = |x: Option<&Value>, y: Option<&Value>| {
            let media = |v: Option<&Value>| v.and_then(|v| v.get("media")).cloned();
            match (media(x), media(y)) {
                (Some(x), Some(y)) => x.identical(&y),
                _ => {
                    let print = |v| record(v).and_then(|r| r.get("fingerprint").cloned());
                    same(print(x).as_ref(), print(y).as_ref())
                }
            }
        };
        let [b, o, t] = sides;
        let (Some(ours), Some(theirs)) = (record(o), record(t)) else {
            // Deleted here: only what a person said, or another file, is a
            // change worth asking about.
            let was = record(b)?;
            let kept = if o.is_some() { o } else { t };
            let now = record(kept)?;
            let said = SAID_OF_ASSET.iter().any(|k| !same(was.get(k), now.get(k)));
            return if said || !same_file(b, kept) {
                self.clash(ConflictKind::Deleted, sides)
            } else {
                None
            };
        };
        let base = record(b).unwrap_or_default();
        let relinked = if same_file(o, t) {
            None
        } else if same_file(t, b) {
            Some(Side::Ours)
        } else if same_file(o, b) {
            Some(Side::Theirs)
        } else {
            let of = |side: Option<&Value>| {
                side.and_then(|s| {
                    s.get("media")
                        .cloned()
                        .or_else(|| Some(record(Some(s))?.get("fingerprint")?.clone()))
                })
            };
            let media = sides.map(of);
            let held = self.at(PathPart::from("media"), |this| {
                this.clash(ConflictKind::Changed, media.each_ref().map(Option::as_ref))
            });
            Some(if same(held.as_ref(), media[2].as_ref()) {
                Side::Theirs
            } else {
                Side::Ours
            })
        };
        let whole = |side| if side == Side::Ours { o } else { t };
        self.settled = true;
        let mut out = match relinked.map(whole) {
            Some(side) => side.cloned(),
            None => self.value(shape, sides),
        }?;
        self.settled = false;
        // A Mac that hasn't read the file, or made its small copy, says
        // nothing about them.
        if relinked.is_none() {
            for key in ["media", "proxy"] {
                let known = [o, t].into_iter().flatten().find_map(|side| side.get(key));
                if let Some(known) = known
                    && let Some(file) = out.as_object_mut()
                    && !file.contains_key(key)
                {
                    file.insert(key, known.clone());
                }
            }
        }
        let value = out
            .as_object_mut()
            .and_then(|m| m.get_mut("value")?.as_object_mut())?;
        self.path.push(PathPart::from("value"));
        for key in SAID_OF_ASSET.map(JsString::from) {
            let shape = Shape::Record(&crate::shared_tree::fields::ASSET);
            match self.member(shape, &key, [&base, &ours, &theirs]) {
                Some(said) => value.insert(key, said),
                None => value.remove_key(&key),
            };
        }
        self.path.pop();
        Some(out)
    }

    /// A style covers a range of the text's characters: the text changed on
    /// one side and its styles on the other are one conflict.
    fn styled_text(
        &mut self,
        b: &Map,
        o: &Map,
        t: &Map,
        out: &mut Map,
        done: &mut BTreeSet<JsString>,
    ) {
        let (text, styles) = (JsString::from("text"), JsString::from("styles"));
        let changed = |side: &Map, key: &JsString| !same(b.get_key(key), side.get_key(key));
        let apart = (changed(o, &text) && changed(t, &styles))
            || (changed(t, &text) && changed(o, &styles));
        let agree = [&text, &styles]
            .iter()
            .all(|k| same(o.get_key(k), t.get_key(k)));
        if !apart || agree {
            return;
        }
        let both = |side: &Map| {
            let members = [&text, &styles].into_iter();
            let members = members.filter_map(|k| Some((k.clone(), side.get_key(k)?.clone())));
            Value::Object(members.collect())
        };
        let (vb, vo, vt) = (both(b), both(o), both(t));
        let held = self.at(PathPart::Key(text.clone()), |this| {
            this.clash(ConflictKind::Changed, [Some(&vb), Some(&vo), Some(&vt)])
        });
        match held {
            Some(Value::Object(m)) if m.contains_key("text") => {
                for (key, value) in m {
                    out.insert(key, value);
                }
            }
            // Another text, which nothing says how to style.
            Some(text_only) => {
                out.insert(text.clone(), text_only);
            }
            None => {}
        }
        done.extend([text, styles]);
    }

    /// A thread's state: resolved on one side and answered on the other is
    /// open again, since whoever resolved it hadn't read the answer.
    fn thread(&mut self, b: &Map, o: &Map, t: &Map, out: &mut Map, done: &mut BTreeSet<JsString>) {
        let resolved = |m: &Map| m.get("status").and_then(Value::as_str) == Some("resolved");
        let ids = |m: &Map| -> BTreeSet<String> {
            let messages = m.get("messages").and_then(Value::as_array);
            let ids = messages.into_iter().flatten();
            ids.filter_map(|m| m.get("id")?.as_str().map(str::to_owned))
                .collect()
        };
        let old = ids(b);
        let answered = |m: &Map| ids(m).difference(&old).next().is_some();
        let time = |m: &Map, k: &str| {
            m.get(k)
                .and_then(Value::as_f64)
                .unwrap_or(f64::NEG_INFINITY)
        };
        let later = std::cmp::max_by(o, t, |x, y| {
            time(x, "updatedAt")
                .total_cmp(&time(y, "updatedAt"))
                .then_with(|| text_of(x.get("resolvedBy")).cmp(&text_of(y.get("resolvedBy"))))
        });
        if let Some(at) = later.get("updatedAt") {
            out.insert("updatedAt", at.clone());
        }
        let closes = |m: &Map| resolved(m) && !resolved(b);
        let open = (closes(o) && !resolved(t) && answered(t))
            || (closes(t) && !resolved(o) && answered(o));
        let from = if open || resolved(o) == resolved(t) {
            later
        } else if resolved(o) == resolved(b) {
            t
        } else {
            o
        };
        out.insert(
            "status",
            from.get("status").cloned().unwrap_or(Value::from("open")),
        );
        for key in CLOSED {
            if let Some(value) = from.get(key) {
                out.insert(key, value.clone());
            }
        }
        if open {
            out.insert("status", Value::from("open"));
            CLOSED.iter().for_each(|k| {
                out.remove(k);
            });
        }
        done.extend(
            ["status", "updatedAt"]
                .into_iter()
                .chain(CLOSED)
                .map(JsString::from),
        );
    }

    /// `None` when a side isn't a list whose items all have keys of their own.
    fn list(&mut self, shape: Shape, keys: &[&str], sides: Sides<'_>) -> Option<Value> {
        let [b, o, t] = [
            Keyed::of(keys, sides[0])?,
            Keyed::of(keys, sides[1])?,
            Keyed::of(keys, sides[2])?,
        ];
        let name = match self.path.last() {
            Some(PathPart::Key(key)) => key.as_str().unwrap_or_default().to_owned(),
            _ => String::new(),
        };
        let in_time = IN_TIME
            .iter()
            .find(|(list, _)| *list == name)
            .map(|(_, time)| *time);
        let ids: BTreeSet<&String> = b.order.iter().chain(&o.order).chain(&t.order).collect();
        let clusters = match in_time {
            Some(time) if name == "kf" => same_time(time, &ids, &b, &o, &t),
            _ => Vec::new(),
        };
        let mut items: BTreeMap<String, Value> = BTreeMap::new();
        for id in &ids {
            if clusters.iter().any(|c| c.contains(*id)) {
                continue;
            }
            let merged = self.at(PathPart::from(id.as_str()), |this| {
                let shape = this
                    .file
                    .map_or(Shape::One, |file| shape.inside(file, &this.path));
                this.value(shape, [b.get(id), o.get(id), t.get(id)])
            });
            if let Some(value) = merged {
                items.insert((*id).clone(), value);
            }
        }
        for cluster in &clusters {
            for item in self.keys_at_one_time(keys, cluster, [&b, &o, &t]) {
                if let Some(id) = key_of(keys, &item) {
                    items.insert(id, item);
                }
            }
        }
        let order: Vec<String> = match in_time {
            Some(time) => {
                let mut order: Vec<String> = items.keys().cloned().collect();
                let at = |id: &String| {
                    items[id]
                        .get(time)
                        .and_then(Value::as_f64)
                        .unwrap_or(f64::NAN)
                };
                order.sort_by(|x, y| at(x).total_cmp(&at(y)).then_with(|| x.cmp(y)));
                order
            }
            None => {
                let asked = |id: &str| {
                    let sides = [b.get(id), o.get(id), t.get(id)];
                    matches!(sides, [Some(_), None, Some(_)] | [Some(_), Some(_), None])
                        && !same(sides[1].or(sides[2]), sides[0])
                };
                let kept = |id: &str| items.contains_key(id);
                self.sequence(&b.order, &o.order, &t.order, kept, asked)
            }
        };
        if order.is_empty()
            && let Some(none) = sides[1..]
                .iter()
                .find(|s| !matches!(s, Some(Value::Array(_))))
        {
            return none.cloned().or(Some(Value::Null));
        }
        let items = order.iter().filter_map(|id| items.remove(id)).collect();
        Some(Value::Array(items))
    }

    /// Keyframes that would share a time: one side's or the other's.
    fn keys_at_one_time(
        &mut self,
        keys: &[&str],
        cluster: &BTreeSet<String>,
        sides: [&Keyed<'_>; 3],
    ) -> Vec<Value> {
        let of = |side: &Keyed<'_>| -> Vec<Value> {
            cluster
                .iter()
                .filter_map(|id| side.get(id).cloned())
                .collect()
        };
        let [b, o, t] = sides.map(of);
        // The same keyframe, made twice.
        if let ([], [x], [y]) = (b.as_slice(), o.as_slice(), t.as_slice()) {
            let bare = |key: &Value| {
                let mut key = key.clone();
                if let Some(m) = key.as_object_mut() {
                    keys.iter().for_each(|k| {
                        m.remove(k);
                    });
                }
                key
            };
            if bare(x).identical(&bare(y)) {
                return vec![std::cmp::min_by_key(x, y, |k| key_of(keys, k)).clone()];
            }
        }
        let one = |keys: Vec<Value>| match keys.len() {
            0 => None,
            1 => keys.into_iter().next(),
            _ => Some(Value::Array(keys)),
        };
        let (b, o, t) = (one(b), one(o), one(t));
        self.path
            .push(PathPart::from(cluster.first().expect("two keys").as_str()));
        let held = self.clash(ConflictKind::SameTime, [b.as_ref(), o.as_ref(), t.as_ref()]);
        self.path.pop();
        match held {
            Some(Value::Array(keys)) => keys,
            Some(key) => vec![key],
            None => Vec::new(),
        }
    }

    /// An ordering list, of the files the merge kept.
    fn order(
        &mut self,
        sides: Sides<'_>,
        kept: &BTreeSet<String>,
        asked: &BTreeSet<String>,
    ) -> Value {
        let [b, o, t] = sides.map(|side| {
            let mut seen = HashSet::new();
            let ids = side
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str);
            ids.filter(|id| seen.insert(*id))
                .map(str::to_owned)
                .collect::<Vec<_>>()
        });
        let [kept, asked] = [kept, asked].map(|names| |id: &str| names.contains(&name_of(id)));
        let order = self.sequence(&b, &o, &t, kept, asked);
        Value::Array(order.into_iter().map(Value::from).collect())
    }

    /// Both sides' order. What neither side moved keeps its place; each
    /// other item follows the nearest such item before it on the side that
    /// put it there. `asked` are those it takes an answer to keep or not:
    /// what else is asked is the same either way.
    fn sequence(
        &mut self,
        base: &[String],
        ours: &[String],
        theirs: &[String],
        kept: impl Fn(&str) -> bool,
        asked: impl Fn(&str) -> bool,
    ) -> Vec<String> {
        let (moved_o, moved_t) = (moved(base, ours), moved(base, theirs));
        let old: HashSet<&str> = base.iter().map(String::as_str).collect();
        let still = |id: &str| old.contains(id) && !moved_o.contains(id) && !moved_t.contains(id);
        // By every such item, there or not: other answers don't change it.
        let follows = |side: &[String]| -> HashMap<String, Option<String>> {
            let mut last = None;
            let mut out = HashMap::new();
            for id in side {
                if still(id) {
                    last = Some(id.clone());
                } else {
                    out.insert(id.clone(), last.clone());
                }
            }
            out
        };
        let sides = [base, ours, theirs].map(follows);
        // By the nearest of them that is there.
        let after = |there: &dyn Fn(&str) -> bool| {
            let mut nearest: HashMap<&String, Option<&String>> = HashMap::new();
            let mut last = None;
            for id in base.iter().filter(|id| still(id)) {
                last = if there(id) { Some(id) } else { last };
                nearest.insert(id, last);
            }
            [&sides[1], &sides[2]].map(|side| {
                let anchor = |to: &Option<String>| nearest.get(to.as_ref()?).copied()?.cloned();
                side.iter()
                    .map(|(id, to)| (id.clone(), anchor(to)))
                    .collect::<HashMap<_, _>>()
            })
        };
        let [after_o, after_t] = after(&kept);
        let [could_o, could_t] = after(&|id| kept(id) || asked(id));
        // Which side places each item: `None` when both put it in one place.
        let mut placed: HashMap<&str, Option<Side>> = HashMap::new();
        for id in ours.iter().chain(theirs) {
            if still(id) || !kept(id) || placed.contains_key(id.as_str()) {
                continue;
            }
            let (o, t) = (could_o.get(id), could_t.get(id));
            let by = match (o, t) {
                (Some(_), None) => Some(Side::Ours),
                (None, Some(_)) => Some(Side::Theirs),
                _ if old.contains(id.as_str()) && !moved_t.contains(id.as_str()) => {
                    Some(Side::Ours)
                }
                _ if old.contains(id.as_str()) && !moved_o.contains(id.as_str()) => {
                    Some(Side::Theirs)
                }
                _ if o == t => None,
                _ if !old.contains(id.as_str()) => {
                    Some(if o < t { Side::Ours } else { Side::Theirs })
                }
                _ => {
                    // Never the same on both sides, or they would stand in
                    // one place.
                    let [b, o, t] = sides.each_ref().map(|side| {
                        let to = side.get(id)?.as_deref();
                        Some(to.map_or(Value::Null, Value::from))
                    });
                    self.path.push(PathPart::from(id.as_str()));
                    let held =
                        self.clash(ConflictKind::Moved, [b.as_ref(), o.as_ref(), t.as_ref()]);
                    self.path.pop();
                    Some(if same(held.as_ref(), t.as_ref()) {
                        Side::Theirs
                    } else {
                        Side::Ours
                    })
                }
            };
            placed.insert(id, by);
        }
        let runs = |side: Side, list: &[String], after: &HashMap<String, Option<String>>| {
            let mut runs: HashMap<Option<String>, Vec<String>> = HashMap::new();
            for id in list {
                if let Some(by) = placed.get(id.as_str())
                    && by.is_none_or(|by| by == side)
                    && let Some(anchor) = after.get(id)
                {
                    runs.entry(anchor.clone()).or_default().push(id.clone());
                }
            }
            runs
        };
        let mut from_o = runs(Side::Ours, ours, &after_o);
        let mut from_t = runs(Side::Theirs, theirs, &after_t);
        let mut out = Vec::with_capacity(ours.len().max(theirs.len()));
        let mut gap = |anchor: Option<String>, out: &mut Vec<String>| {
            let o = from_o.remove(&anchor).unwrap_or_default();
            let t = from_t.remove(&anchor).unwrap_or_default();
            weave(o, t, out);
        };
        gap(None, &mut out);
        for id in base.iter().filter(|id| still(id) && kept(id)) {
            out.push(id.clone());
            gap(Some(id.clone()), &mut out);
        }
        out
    }
}

/// Whether a layer's `d.data` is the app's own.
fn is_own_data(file: &Value) -> bool {
    let definition = file
        .get("value")
        .and_then(|v| v.get("d")?.get("definition")?.as_str());
    definition.is_some_and(|d| d.starts_with(OWN_DATA))
}

/// Keyed, and driven by an expression; `None` for a constant.
fn mode(value: Option<&Value>) -> Option<(bool, bool)> {
    let value = value?;
    let keys = value.get("kf")?.as_array()?;
    Some((
        !keys.is_empty(),
        value.get("expr").is_some_and(Value::is_truthy),
    ))
}

/// Constant, keyed or driven by an expression: a side that changed which one
/// it is changed all of the property.
fn changes_mode(sides: Sides<'_>) -> bool {
    let [b, o, t] = sides.map(mode);
    b != o || b != t
}

/// Which channels a person set by hand, and when: a note of the app's, whose
/// last word stands. Which of two values stays is asked of the values.
fn set_by_hand([b, o, t]: Sides<'_>) -> Value {
    let notes = |side: Option<&Value>| side.and_then(Value::as_object).cloned().unwrap_or_default();
    let (b, mut out, t) = (notes(b), notes(o), notes(t));
    let at = |note: &Value| note.get("at").and_then(Value::as_f64).unwrap_or(0.0);
    for (channel, theirs) in &t {
        let (was, ours) = (b.get_key(channel), out.get_key(channel));
        let newer = ours.is_none_or(|ours| {
            at(theirs)
                .total_cmp(&at(ours))
                .then_with(|| text_of(Some(theirs)).cmp(&text_of(Some(ours))))
                .is_gt()
        });
        if newer && !same(was, Some(theirs)) {
            out.insert(channel.clone(), theirs.clone());
        }
    }
    for (channel, was) in &b {
        if t.get_key(channel).is_none() && same(Some(was), out.get_key(channel)) {
            out.remove_key(channel);
        }
    }
    Value::Object(out)
}
