//! Who made what one version has and another hasn't, everybody of them.
//!
//! A file is looked at value by value: what two people changed of one layer is
//! both of theirs, and a merge that only holds what its sides made is nobody's.
//! What was changed and changed back, by whoever, never happened.
use crate::{ObjectId, ProjectHistory, Result, past::new_in, touched::person};
use pm_ext_history::repo::Repo;
use pm_model::{Value, json::parse_bytes};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    rc::Rc,
};

/// Where a value stands in its file: names of members, and of a list's items
/// their ids. The file's own being there is the first.
type At = Vec<String>;
/// Under a list whose items have ids: the order they are in.
const ORDER: &str = "\0order";
type Files = Rc<BTreeMap<String, ObjectId>>;

/// What one value was and became, but for what was changed back.
#[derive(Clone)]
struct Line {
    was: Option<Value>,
    /// Each with the place of the version that made it.
    made: Vec<(Option<Value>, usize)>,
}
impl Line {
    fn goes_on(&mut self, value: Option<Value>, by: usize) {
        if value == self.was {
            self.made.clear();
        } else if let Some(at) = self.made.iter().position(|(made, _)| *made == value) {
            self.made.truncate(at + 1);
        } else {
            self.made.push((value, by));
        }
    }
}
type Lines = BTreeMap<At, Line>;
/// A version's files, and of those somebody changed how they came to be.
#[derive(Clone, Default)]
struct Stand {
    files: Files,
    lines: BTreeMap<String, Rc<Lines>>,
}

/// The values of the file `id` one by one.
fn values(repo: &Repo, id: Option<ObjectId>) -> Result<BTreeMap<At, Value>> {
    fn walk(value: Value, at: &mut At, out: &mut BTreeMap<At, Value>) {
        let mut inside = |name: String, value: Value, out: &mut BTreeMap<At, Value>| {
            at.push(name);
            walk(value, at, out);
            at.pop();
        };
        match value {
            Value::Object(map) if !map.is_empty() => {
                map.into_iter().for_each(|(name, value)| inside(name.to_string(), value, out));
            }
            Value::Array(list) => {
                let id = |item: &Value| Some(item.as_object()?.get("id")?.as_str()?.to_owned());
                let ids: Option<Vec<String>> = list.iter().map(id).collect();
                let ids = ids.filter(|ids| !ids.is_empty() && ids.iter().collect::<BTreeSet<_>>().len() == ids.len());
                let Some(ids) = ids else {
                    out.insert(at.clone(), Value::Array(list));
                    return;
                };
                inside(ORDER.into(), Value::Array(ids.iter().map(|id| Value::String(id.as_str().into())).collect()), out);
                ids.into_iter().zip(list).for_each(|(id, item)| inside(id, item, out));
            }
            value => {
                out.insert(at.clone(), value);
            }
        }
    }
    let mut out = BTreeMap::new();
    let Some(id) = id else { return Ok(out) };
    out.insert(At::new(), Value::Null);
    match parse_bytes(&repo.blob(id)?) {
        Ok(Value::Object(map)) => walk(Value::Object(map), &mut At::new(), &mut out),
        // One value: it is this one or another.
        _ => drop(out.insert(vec![String::new()], Value::String(id.to_string().into()))),
    }
    Ok(out)
}

/// How the file at `path` came to be `is` in the version at `by`, which was
/// made from `before`; `None` where nobody changed it.
fn lines(repo: &Repo, path: &str, is: Option<ObjectId>, before: &[Stand], by: usize) -> Result<Option<Rc<Lines>>> {
    // What one side of a merge had already is that side's.
    let same: Vec<_> = before.iter().filter(|was| was.files.get(path).copied() == is).map(|was| was.lines.get(path)).collect();
    if !same.is_empty() {
        return Ok(same.into_iter().collect::<Option<Vec<_>>>().and_then(|same| same.first().map(|lines| (*lines).clone())));
    }
    let now = values(repo, is)?;
    let was = before.iter().map(|was| Ok((values(repo, was.files.get(path).copied())?, was.lines.get(path)))).collect::<Result<Vec<_>>>()?;
    let mut out = Lines::new();
    // One that is gone may come back, to what it was.
    let had = was.iter().flat_map(|(was, lines)| was.keys().chain(lines.iter().flat_map(|lines| lines.keys())));
    for at in now.keys().chain(had).collect::<BTreeSet<_>>() {
        let value = now.get(at);
        let sides: Vec<_> = was.iter().map(|(was, lines)| (was.get(at), lines.and_then(|lines| lines.get(at)))).collect();
        let same: Vec<_> = sides.iter().filter(|(was, _)| *was == value).map(|(_, line)| *line).collect();
        let line = if same.is_empty() {
            let mut sides = sides.into_iter().map(|(was, line)| line.cloned().unwrap_or_else(|| Line { was: was.cloned(), made: vec![] }));
            let mut line = sides.next().unwrap_or(Line { was: None, made: vec![] });
            sides.for_each(|other| line.made.extend(other.made));
            line.goes_on(value.cloned(), by);
            Some(line)
        } else {
            same.into_iter().collect::<Option<Vec<_>>>().and_then(|same| same.first().map(|line| (*line).clone()))
        };
        out.extend(line.filter(|line| !line.made.is_empty()).map(|line| (at.clone(), line)));
    }
    Ok((!out.is_empty()).then(|| Rc::new(out)))
}

impl ProjectHistory {
    /// Everybody who changed each file in the versions `to` has and `known`
    /// hasn't, by its path, whoever did last first: who made the change, not
    /// who pulled or merged it, and for what their agent did the person it did
    /// it for. Of `extensions.lock` and `fonts.lock` each entry stands by
    /// itself too, as in "extensions.lock/ext_1".
    pub fn authors(&self, known: Option<ObjectId>, to: ObjectId) -> Result<BTreeMap<String, Vec<String>>> {
        let repo = self.existing()?;
        let new = new_in(&repo, known, to)?;
        // How many still go on from each.
        let mut waited = HashMap::<ObjectId, usize>::new();
        for id in &new {
            repo.parents(*id)?.into_iter().for_each(|parent| *waited.entry(parent).or_default() += 1);
        }
        let files = |id| Ok::<Files, crate::Error>(Rc::new(repo.entries(id)?.into_iter().collect()));
        let mut stands = HashMap::<ObjectId, Stand>::new();
        let mut makers = vec![];
        for (by, id) in new.iter().enumerate() {
            let version = repo.version(*id)?;
            makers.push((version.time, person(&version.author).to_owned()));
            let mut before = vec![];
            for parent in repo.parents(*id)? {
                let left = waited.entry(parent).or_default();
                *left = left.saturating_sub(1);
                let stand = if *left == 0 { stands.remove(&parent) } else { stands.get(&parent).cloned() };
                before.push(match stand {
                    Some(stand) => stand,
                    None => Stand { files: files(parent)?, ..Stand::default() },
                });
            }
            if before.is_empty() {
                before.push(Stand::default());
            }
            let is = files(*id)?;
            let paths: BTreeSet<_> = is.keys().chain(before.iter().flat_map(|was| was.files.keys())).cloned().collect();
            let mut went = vec![];
            for path in paths {
                let at = is.get(&path).copied();
                let as_before = before.iter().all(|was| was.files.get(&path).copied() == at);
                if !as_before || before.len() > 1 && before.iter().any(|was| was.lines.contains_key(&path)) {
                    let lines = lines(&repo, &path, at, &before, by)?;
                    went.push((path, lines));
                }
            }
            let mut lines = std::mem::take(&mut before[0].lines);
            for (path, now) in went {
                match now {
                    Some(now) => lines.insert(path, now),
                    None => lines.remove(&path),
                };
            }
            stands.insert(*id, Stand { files: is, lines });
        }
        let Some(stand) = stands.remove(&to) else { return Ok(BTreeMap::new()) };
        let named = |lines: Vec<&Line>| {
            let mut last = BTreeMap::<&str, (i64, usize)>::new();
            for by in lines.iter().flat_map(|line| &line.made).map(|(_, by)| *by) {
                let (time, name) = &makers[by];
                let at = last.entry(name).or_insert((*time, by));
                *at = (*time, by).max(*at);
            }
            let mut last: Vec<_> = last.into_iter().collect();
            last.sort_by_key(|(_, at)| std::cmp::Reverse(*at));
            last.into_iter().map(|(name, _)| name.to_owned()).collect::<Vec<_>>()
        };
        let mut out = BTreeMap::new();
        for (path, lines) in &stand.lines {
            // What was done to one before it was removed is gone with it.
            let there = stand.files.contains_key(path);
            let of = |at: &At| if there { at.last().is_none_or(|last| last != ORDER) } else { at.is_empty() };
            let mut own: Vec<_> = lines.iter().filter(|(at, _)| of(at)).map(|(_, line)| line).collect();
            if own.is_empty() {
                own = lines.values().collect();
            }
            out.insert(path.clone(), named(own));
            if path.ends_with(".lock") {
                let mut entries = BTreeMap::<&str, Vec<&Line>>::new();
                for (at, line) in lines.iter().filter(|(at, _)| at.len() > 1) {
                    entries.entry(&at[1]).or_default().push(line);
                }
                out.extend(entries.into_iter().map(|(entry, lines)| (format!("{path}/{entry}"), named(lines))));
            }
        }
        Ok(out)
    }
    /// Everybody of [`Self::authors`] once, whoever did last first.
    pub fn everybody(&self, known: Option<ObjectId>, to: ObjectId) -> Result<Vec<String>> {
        let last = self.last_by(known, to)?;
        let all: BTreeSet<String> = self.authors(known, to)?.into_values().flatten().collect();
        let mut all: Vec<String> = all.into_iter().collect();
        all.sort_by_key(|name| std::cmp::Reverse(last.get(name).copied()));
        Ok(all)
    }
}
