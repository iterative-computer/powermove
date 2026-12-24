//! Lists merged by key: their items, their order, and keyframes that would
//! share a time.

use std::collections::{BTreeSet, HashMap, HashSet};

use super::{key_of, same};
use crate::json::Value;

/// One side of a keyed list.
pub(super) struct Keyed<'v> {
    pub order: Vec<String>,
    items: HashMap<String, &'v Value>,
}

impl<'v> Keyed<'v> {
    /// `None` when it isn't a list whose items all have keys of their own.
    pub fn of(keys: &[&str], value: Option<&'v Value>) -> Option<Keyed<'v>> {
        let items = match value {
            None | Some(Value::Null) => &[][..],
            Some(Value::Array(items)) => items.as_slice(),
            Some(_) => return None,
        };
        let mut out = Keyed {
            order: Vec::with_capacity(items.len()),
            items: HashMap::new(),
        };
        for item in items {
            let key = key_of(keys, item)?;
            if out.items.insert(key.clone(), item).is_some() {
                return None;
            }
            out.order.push(key);
        }
        Some(out)
    }

    pub fn get(&self, id: &str) -> Option<&'v Value> {
        self.items.get(id).copied()
    }
}

/// Keys this close are one key (`normalizeKeyframes`).
const ONE_TIME: f64 = 1e-6;

/// Groups of keyframes that can't all stay: two would share a time, which
/// neither side has by itself. Which side is chosen must not make another
/// such pair, so a group takes in every time its keys have on either side.
pub(super) fn same_time(
    time: &str,
    ids: &BTreeSet<&String>,
    b: &Keyed<'_>,
    o: &Keyed<'_>,
    t: &Keyed<'_>,
) -> Vec<BTreeSet<String>> {
    let at = |side: &Keyed<'_>, id: &str| side.get(id)?.get(time)?.as_f64();
    let near = |x: &f64, y: &f64| (x - y).abs() <= ONE_TIME;
    // Every time a key can end at, whatever is chosen for the key itself.
    let times: Vec<(&String, Vec<f64>)> = ids
        .iter()
        .map(|id| {
            let (vb, vo, vt) = (b.get(id), o.get(id), t.get(id));
            let (tb, to, tt) = (at(b, id), at(o, id), at(t, id));
            let ends = match (vo, vt) {
                (None, None) => vec![],
                (None, Some(_)) if same(vt, vb) => vec![],
                (Some(_), None) if same(vo, vb) => vec![],
                (None, _) => vec![tt],
                (_, None) => vec![to],
                _ if to == tt || tt == tb => vec![to],
                _ if to == tb => vec![tt],
                _ => vec![to, tt],
            };
            (*id, ends.into_iter().flatten().collect())
        })
        .collect();
    let mut sorted: Vec<(f64, usize)> = Vec::with_capacity(times.len());
    for (i, (_, ends)) in times.iter().enumerate() {
        sorted.extend(ends.iter().map(|t| (*t, i)));
    }
    sorted.sort_by(|x, y| x.0.total_cmp(&y.0).then(x.1.cmp(&y.1)));
    let on_one_side = |x: &str, y: &str| {
        [o, t]
            .iter()
            .any(|side| matches!((at(side, x), at(side, y)), (Some(x), Some(y)) if near(&x, &y)))
    };
    let mut groups: Vec<BTreeSet<usize>> = Vec::new();
    for (i, (time, x)) in sorted.iter().enumerate() {
        for (_, y) in sorted[i + 1..]
            .iter()
            .take_while(|(other, _)| near(time, other))
        {
            if x != y && !on_one_side(times[*x].0, times[*y].0) {
                groups.push(BTreeSet::from([*x, *y]));
            }
        }
    }
    if groups.is_empty() {
        return Vec::new();
    }
    for group in &mut groups {
        loop {
            let held: Vec<f64> = group
                .iter()
                .flat_map(|i| [at(o, times[*i].0), at(t, times[*i].0)])
                .flatten()
                .collect();
            let more: Vec<usize> = (0..times.len())
                .filter(|i| !group.contains(i))
                .filter(|i| times[*i].1.iter().any(|t| held.iter().any(|h| near(h, t))))
                .collect();
            if more.is_empty() {
                break;
            }
            group.extend(more);
        }
    }
    let mut out: Vec<BTreeSet<usize>> = Vec::new();
    for mut group in groups {
        while let Some(i) = out.iter().position(|g| !g.is_disjoint(&group)) {
            group.extend(out.swap_remove(i));
        }
        out.push(group);
    }
    let mut out: Vec<BTreeSet<String>> = out
        .into_iter()
        .map(|g| g.into_iter().map(|i| times[i].0.clone()).collect())
        .collect();
    out.sort();
    out
}

/// The fewest items of `side` that moved, those that were in `base`.
pub(super) fn moved<'s>(base: &[String], side: &'s [String]) -> HashSet<&'s str> {
    let rank: HashMap<&str, usize> = base
        .iter()
        .enumerate()
        .map(|(i, id)| (id.as_str(), i))
        .collect();
    let common: Vec<(&str, usize)> = side
        .iter()
        .filter_map(|id| Some((id.as_str(), *rank.get(id.as_str())?)))
        .collect();
    // The longest run still in order stays.
    let mut tails: Vec<usize> = Vec::new();
    let mut before: Vec<Option<usize>> = vec![None; common.len()];
    for (i, (_, r)) in common.iter().enumerate() {
        let at = tails.partition_point(|&j| common[j].1 < *r);
        before[i] = at.checked_sub(1).map(|p| tails[p]);
        if at == tails.len() {
            tails.push(i);
        } else {
            tails[at] = i;
        }
    }
    let mut stays = HashSet::new();
    let mut at = tails.last().copied();
    while let Some(i) = at {
        stays.insert(i);
        at = before[i];
    }
    common
        .iter()
        .enumerate()
        .filter(|(i, _)| !stays.contains(i))
        .map(|(_, (id, _))| *id)
        .collect()
}

/// Two runs that go in one gap, in an order that doesn't depend on whose is
/// whose. Each keeps its own order; an item in both is there once.
pub(super) fn weave(o: Vec<String>, t: Vec<String>, out: &mut Vec<String>) {
    let (first, second) = if o <= t { (o, t) } else { (t, o) };
    let in_first: HashSet<&String> = first.iter().collect();
    let shared: Vec<&String> = second.iter().filter(|id| in_first.contains(id)).collect();
    let in_order = {
        let shared: HashSet<&String> = shared.iter().copied().collect();
        first
            .iter()
            .filter(|id| shared.contains(id))
            .eq(second.iter().filter(|id| shared.contains(id)))
    };
    if !in_order {
        let rest = second.iter().filter(|id| !in_first.contains(id)).cloned();
        out.extend(first.iter().cloned());
        out.extend(rest);
        return;
    }
    let (mut a, mut b) = (first.iter(), second.iter());
    for stop in shared.into_iter().map(Some).chain([None]) {
        out.extend(a.by_ref().take_while(|id| Some(*id) != stop).cloned());
        out.extend(b.by_ref().take_while(|id| Some(*id) != stop).cloned());
        out.extend(stop.cloned());
    }
}
