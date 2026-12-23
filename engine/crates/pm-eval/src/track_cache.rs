//! Prepared keyframe tracks kept across evaluations, by the identity of
//! their `kf` array.
//!
//! `PreparedTrack::prepare` adopts every key of a track (today's
//! `adoptTemporalEase`, auto-bezier tangents) before one value is read.
//! Today's `temporalEvaluate` caches that work per array object and version;
//! the engine prepared it again on every read. A project baked to a key per
//! frame (hundreds of keys on every channel of every layer) spent most of a
//! frame there, several times per frame.
//!
//! pm-model arrays are immutable behind an `Arc` while shared (an edit
//! copies the array it changes), so an array's address names its content
//! for as long as the cache holds a clone of the node: the address cannot
//! be reused for another array meanwhile. A changed track is a new array,
//! a new address, and is prepared again, as today's version bump does.
//!
//! The cache is bounded by the memory its entries hold. Past the budget the
//! idle tracks go in one batch, least recently used first, down to three
//! quarters of it: one pass over the entries then serves many new tracks,
//! where evicting one track per new one sorted every entry each time. The
//! tracks a plan in progress has read are never idle, whatever they hold.

use std::collections::HashMap;
use std::sync::Arc;

use pm_model::{Node, NodeKind};

use crate::easing::SpringTables;
use crate::js_sem::{JsResult, JsValue};
use crate::keyframes::PreparedTrack;

/// Tracks shorter than this (0 or 1 key) have no segments to interpolate, so
/// preparing them costs less than a cache lookup.
pub const MIN_KEYS: usize = 2;
/// Most memory the kept tracks may hold ([`held_bytes`]) before the idle
/// ones go, least recently used first. A key with its curve holds 136
/// bytes, so this keeps some 240,000 keys ready.
pub const MAX_BYTES: usize = 32 * 1024 * 1024;

struct Entry {
    /// Keeps the array alive, so its address names it.
    _kf: Node,
    track: PreparedTrack,
    bytes: usize,
    used: u64,
}

/// What an entry keeps alive: the array of keys (the document's too while
/// it holds this array, the cache's alone once an edit replaced it) and, on
/// the temporal path, a curve per segment.
fn held_bytes(keys: &[Node], track: &PreparedTrack) -> usize {
    size_of::<Entry>() + size_of_val(keys) + track.held_bytes()
}

/// See the module documentation.
pub struct TrackCache {
    entries: HashMap<usize, Entry, crate::scope::BuildAddressHasher>,
    bytes: usize,
    /// What the entries may hold ([`MAX_BYTES`]).
    budget: usize,
    /// The size past which idle entries are evicted: the budget, or more
    /// when the last eviction could not get under it, so that one pass over
    /// the entries is paid by a quarter of the budget in new tracks.
    evict_above: usize,
    tick: u64,
    /// The counter when the plan in progress began: the tracks it has read
    /// since are not idle.
    plan: Option<u64>,
    /// Reads answered from a kept track, and tracks prepared.
    pub hits: u64,
    pub prepared: u64,
}

impl Default for TrackCache {
    fn default() -> TrackCache {
        TrackCache::holding(MAX_BYTES)
    }
}

impl TrackCache {
    fn holding(budget: usize) -> TrackCache {
        TrackCache {
            entries: HashMap::default(),
            bytes: 0,
            budget,
            evict_above: budget,
            tick: 0,
            plan: None,
            hits: 0,
            prepared: 0,
        }
    }

    /// The prepared track of `kf`, from the cache when it holds this array.
    /// `None` when `kf` is not an array long enough to keep.
    pub fn get(&mut self, kf: Option<&Node>) -> Option<&PreparedTrack> {
        let node = kf?;
        let NodeKind::Array(keys) = node.kind() else {
            return None;
        };
        if keys.len() < MIN_KEYS {
            return None;
        }
        if self.bytes > self.evict_above {
            self.evict();
        }
        if self.tick == u64::MAX {
            // The counter is spent: the entries are numbered again from 1,
            // in the order they were used.
            let mut order: Vec<_> = self.entries.iter().map(|(k, v)| (v.used, *k)).collect();
            order.sort_unstable();
            self.plan = self
                .plan
                .map(|began| order.partition_point(|(used, _)| *used <= began) as u64);
            for (age, (_, key)) in order.into_iter().enumerate() {
                self.entries.get_mut(&key).expect("present").used = age as u64 + 1;
            }
            self.tick = self.entries.len() as u64;
        }
        self.tick += 1;
        let used = self.tick;
        use std::collections::hash_map::Entry as MapEntry;
        let entry = match self.entries.entry(Arc::as_ptr(keys) as usize) {
            MapEntry::Occupied(kept) => {
                self.hits += 1;
                let entry = kept.into_mut();
                entry.used = used;
                entry
            }
            MapEntry::Vacant(room) => {
                let track = PreparedTrack::prepare(kf);
                let bytes = held_bytes(keys, &track);
                self.prepared += 1;
                self.bytes += bytes;
                room.insert(Entry {
                    _kf: node.clone(),
                    track,
                    bytes,
                    used,
                })
            }
        };
        Some(&entry.track)
    }

    /// `kf` prepared: the kept track when the cache holds this array.
    pub fn prepared(&mut self, kf: Option<&Node>) -> PreparedTrack {
        match self.get(kf) {
            Some(track) => track.clone(),
            None => PreparedTrack::prepare(kf),
        }
    }

    /// `evalKfs(kf, t, interpolateColor)`. A long track is prepared once
    /// per array, as today's `temporalEvaluate` caches it per array and
    /// version.
    pub fn value(
        &mut self,
        kf: Option<&Node>,
        t: f64,
        interpolate_color: bool,
        springs: &mut SpringTables,
    ) -> JsResult<JsValue> {
        match self.get(kf) {
            Some(track) => track.value(kf, t, interpolate_color, springs),
            None => crate::keyframes::evaluate(kf, t, interpolate_color, springs),
        }
    }

    /// A plan begins ([`Evaluator::open_channel_memo`](crate::Evaluator::open_channel_memo)):
    /// until it ends, no track it reads is evicted. A plan reads its tracks
    /// in the same order frame after frame, so evicting the least recently
    /// used of them would drop the very tracks it reads next, every frame.
    pub fn begin_plan(&mut self) {
        self.plan = Some(self.tick);
    }

    /// The plan ended. What it read is weighed while it still counts as
    /// read, so the next plan never begins by evicting this one's tracks.
    pub fn end_plan(&mut self) {
        if self.bytes > self.evict_above {
            self.evict();
        }
        self.plan = None;
    }

    /// Evicts idle tracks, least recently used first, down to three
    /// quarters of the budget. Idle: not read by the plan in progress, and
    /// not the last one read (a track larger than the whole budget is still
    /// kept while it is the one being read).
    fn evict(&mut self) {
        let low = self.budget / 4 * 3;
        let since = self
            .plan
            .unwrap_or(self.tick)
            .min(self.tick.saturating_sub(1));
        let mut idle: Vec<(u64, usize)> = self
            .entries
            .iter()
            .filter(|(_, e)| e.used <= since)
            .map(|(k, e)| (e.used, *k))
            .collect();
        idle.sort_unstable();
        for (_, address) in idle {
            if self.bytes <= low {
                break;
            }
            let entry = self.entries.remove(&address).expect("listed");
            self.bytes -= entry.bytes;
        }
        self.evict_above = self.budget.max(self.bytes + (self.budget - low));
    }

    /// Release document nodes and their prepared tracks when the evaluator resets.
    pub fn clear(&mut self) {
        self.entries.clear();
        self.bytes = 0;
        self.evict_above = self.budget;
        self.tick = 0;
        self.plan = self.plan.map(|_| 0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keyframes::evaluate;

    fn track(values: &[f64]) -> Node {
        let keys: Vec<serde_json::Value> = values
            .iter()
            .enumerate()
            .map(|(i, v)| serde_json::json!({ "t": i as f64 / 30.0, "v": v, "ease": "linear" }))
            .collect();
        let text = serde_json::Value::Array(keys).to_string();
        Node::from_value(pm_model::json::parse(&text).unwrap(), 0)
    }

    #[test]
    fn a_kept_track_answers_exactly_what_preparing_it_again_does() {
        let mut springs = SpringTables::new();
        let mut cache = TrackCache::default();
        let values: Vec<f64> = (0..200).map(|i| ((i * 37) % 101) as f64 - 50.0).collect();
        let kf = track(&values);
        for k in 0..400 {
            let t = k as f64 / 61.0 - 0.5;
            let kept = cache
                .get(Some(&kf))
                .expect("a long track is kept")
                .clone()
                .value(Some(&kf), t, false, &mut springs)
                .unwrap();
            let fresh = evaluate(Some(&kf), t, false, &mut springs).unwrap();
            assert_eq!(format!("{kept:?}"), format!("{fresh:?}"), "at {t}");
        }
        assert_eq!(cache.prepared, 1);
        assert_eq!(cache.hits, 399);
    }

    #[test]
    fn an_edited_track_is_a_new_array_and_is_prepared_again() {
        let mut springs = SpringTables::new();
        let mut cache = TrackCache::default();
        let a = track(&(0..20).map(f64::from).collect::<Vec<_>>());
        let b = track(&(0..20).map(|i| f64::from(i) * 2.0).collect::<Vec<_>>());
        let at = |cache: &mut TrackCache, kf: &Node, springs: &mut SpringTables| {
            let track = cache.get(Some(kf)).unwrap().clone();
            track.value(Some(kf), 0.25, false, springs).unwrap()
        };
        let first = at(&mut cache, &a, &mut springs);
        let second = at(&mut cache, &b, &mut springs);
        assert_ne!(format!("{first:?}"), format!("{second:?}"));
        assert_eq!(cache.prepared, 2);
        // A clone shares the array: the same track.
        let shared = a.clone();
        assert_eq!(
            format!("{:?}", at(&mut cache, &shared, &mut springs)),
            format!("{first:?}")
        );
        assert_eq!(cache.prepared, 2);
        // Single-key tracks have no interpolation segments and are not kept.
        let short = track(&[1.0]);
        assert!(cache.get(Some(&short)).is_none());
    }

    /// `count` tracks of twenty keys, and what one of them holds.
    fn tracks(count: usize) -> (Vec<Node>, usize) {
        let all: Vec<Node> = (0..count)
            .map(|n| track(&(0..20).map(|i| f64::from(i) + n as f64).collect::<Vec<_>>()))
            .collect();
        let mut one = TrackCache::default();
        one.get(Some(&all[0])).unwrap();
        (all, one.bytes)
    }

    #[test]
    fn idle_tracks_go_in_one_batch_least_recently_used_first() {
        let (all, each) = tracks(12);
        let mut cache = TrackCache::holding(8 * each);
        for kf in &all[..9] {
            cache.get(Some(kf)).unwrap();
        }
        // Nine tracks are over the budget of eight: the next read leaves six
        // of them (three quarters), the last ones read.
        cache.get(Some(&all[8])).unwrap();
        assert_eq!((cache.entries.len(), cache.bytes), (6, 6 * each));
        for kf in &all[3..9] {
            cache.get(Some(kf)).unwrap();
        }
        assert_eq!(cache.prepared, 9);
        // Two more fit without another pass over the entries.
        cache.get(Some(&all[9])).unwrap();
        cache.get(Some(&all[10])).unwrap();
        cache.get(Some(&all[3])).unwrap();
        assert_eq!((cache.entries.len(), cache.prepared), (8, 11));
        // An evicted track is prepared again, and answers the same.
        let mut springs = SpringTables::new();
        let again = cache.get(Some(&all[0])).unwrap().clone();
        assert_eq!(cache.prepared, 12);
        assert_eq!(
            format!(
                "{:?}",
                again.value(Some(&all[0]), 0.25, false, &mut springs)
            ),
            format!("{:?}", evaluate(Some(&all[0]), 0.25, false, &mut springs))
        );
    }

    #[test]
    fn a_plan_keeps_every_track_it_reads_however_many() {
        let (all, each) = tracks(40);
        let mut cache = TrackCache::holding(8 * each);
        let (stale, read) = all.split_at(4);
        for kf in stale {
            cache.get(Some(kf)).unwrap();
        }
        for frame in 0..3 {
            cache.begin_plan();
            for kf in read {
                cache.get(Some(kf)).unwrap();
            }
            cache.end_plan();
            // The first frame prepares its 36 tracks, over four budgets of
            // them; no later frame prepares one. What the plan did not read
            // went first.
            assert_eq!(cache.prepared, 40, "frame {frame}");
            assert_eq!(cache.entries.len(), 36, "frame {frame}");
        }
        // With no plan in progress they are idle again, and go once a
        // quarter of the budget in other tracks has come.
        for kf in stale {
            cache.get(Some(kf)).unwrap();
        }
        assert_eq!((cache.entries.len(), cache.prepared), (8, 44));
    }

    #[test]
    fn a_track_larger_than_the_budget_is_kept_while_it_is_read() {
        let (all, each) = tracks(2);
        let mut cache = TrackCache::holding(each / 2);
        for _ in 0..5 {
            cache.get(Some(&all[0])).unwrap();
        }
        assert_eq!((cache.prepared, cache.hits), (1, 4));
        cache.get(Some(&all[1])).unwrap();
        cache.get(Some(&all[1])).unwrap();
        assert_eq!((cache.prepared, cache.entries.len()), (2, 1));
    }

    #[test]
    fn a_track_is_charged_what_it_holds() {
        let numbers = track(&(0..100).map(f64::from).collect::<Vec<_>>());
        // No numeric values: the discrete path, which keeps no curves.
        let words = Node::from_value(
            pm_model::json::parse(
                &serde_json::Value::Array(
                    (0..100)
                        .map(|i| serde_json::json!({ "t": i, "v": "a" }))
                        .collect(),
                )
                .to_string(),
            )
            .unwrap(),
            0,
        );
        let held = |kf: &Node| {
            let mut cache = TrackCache::default();
            cache.get(Some(kf)).unwrap();
            cache.bytes
        };
        let keys = 100 * size_of::<Node>();
        assert!(held(&words) >= keys && held(&words) < keys + 200);
        assert!(held(&numbers) >= held(&words) + 99 * size_of::<f64>() * 9);
    }

    #[test]
    fn reset_releases_tracks_and_counter_wrap_preserves_the_cache() {
        let mut cache = TrackCache::default();
        let keys = track(&(0..20).map(f64::from).collect::<Vec<_>>());
        cache.get(Some(&keys)).unwrap();
        cache.begin_plan();
        cache.tick = u64::MAX;
        assert!(cache.get(Some(&keys)).is_some());
        assert_eq!(cache.prepared, 1);
        assert_eq!(cache.hits, 1);
        // The entry was read before the plan began and again in it.
        assert_eq!((cache.plan, cache.tick), (Some(1), 2));
        cache.end_plan();
        cache.clear();
        assert_eq!(cache.bytes, 0);
        assert!(cache.entries.is_empty());
        cache.get(Some(&keys)).unwrap();
        assert_eq!(cache.prepared, 2);
    }
}
