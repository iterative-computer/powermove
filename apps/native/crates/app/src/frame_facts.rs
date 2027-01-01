//! What the shell's menu state reads from the project on every frame: the
//! command palette's layers and effects and the status line's offline count.
//! Each is kept until what it is read from changes (the publication, the
//! effect registry, the media observations), so a frame never walks the
//! project: a walk of Paper's 867 layers in every frame made each one take
//! 40 ms (PM-430).
use pm_kernel::model;
use pm_model::Node;
use pm_shell::integration::Names;
use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

type Registries = Arc<BTreeMap<String, Vec<pm_kernel::state::Registration>>>;
type Publication = Arc<pm_kernel::Published>;
type Assets = Arc<BTreeSet<String>>;

#[derive(Default)]
pub(crate) struct FrameFacts {
    layers: RefCell<Option<(Publication, Names)>>,
    effects: RefCell<Option<(Registries, Names)>>,
    offline: RefCell<Option<((Publication, u64), usize)>>,
    /// When the open composition shows footage of the set: from, to.
    small: RefCell<Option<((Publication, Assets), Vec<(f64, f64)>)>>,
    /// The preview rate measured while playing: since when, the pictures
    /// shown then, and the last second's rate.
    preview: RefCell<Option<(std::time::Instant, u64, Option<u32>)>>,
    /// What a window that draws the viewer's pictures itself (not on a Mac)
    /// has shown: the engine's count has those it passed over too.
    pub drawn: std::cell::Cell<pm_engine_service::ShownMoments>,
    /// Where the status line has room for the rate while playing.
    pub rate_room: pm_shell::integration::LiveSlot,
}

impl FrameFacts {
    /// The palette's layers of the open composition, walked once per
    /// publication (held, so another one is never taken for it).
    pub fn palette_layers(&self, published: Option<&Publication>) -> Names {
        let Some(published) = published else {
            return Names::default();
        };
        let mut kept = self.layers.borrow_mut();
        if let Some((at, names)) = kept.as_ref()
            && Arc::ptr_eq(at, published)
        {
            return names.clone();
        }
        let names: Names = crate::layer_commands::palette_layers(published).into();
        *kept = Some((published.clone(), names.clone()));
        names
    }
    /// The palette's effects, read once per change of the effect registry.
    pub fn palette_effects(&self, state: &pm_kernel::state::StateSnapshot) -> Names {
        let mut kept = self.effects.borrow_mut();
        if let Some((registries, names)) = kept.as_ref()
            && Arc::ptr_eq(registries, &state.registries)
        {
            return names.clone();
        }
        let names: Names = crate::layer_commands::palette_effects(state).into();
        *kept = Some((state.registries.clone(), names.clone()));
        names
    }
    /// The window has drawn the viewer's picture of `time`.
    #[cfg(not(target_os = "macos"))]
    pub fn drew(&self, time: pm_protocol::common::Ticks) {
        let mut drawn = self.drawn.get();
        drawn.show(time);
        self.drawn.set(drawn);
    }
    /// How many pictures of a new moment the viewer has shown.
    pub fn shown(&self, status: &pm_engine_service::ViewerStatus) -> u64 {
        if cfg!(target_os = "macos") { status.moments.count } else { self.drawn.get().count }
    }
    /// v1's playback state in the status line: "Playback paused", or while
    /// playing the pictures shown in the last second ("Preview 24 fps"),
    /// "Measuring FPS…" until a second has passed. `shown` is
    /// [`Self::shown`].
    pub fn playback_state(&self, playing: bool, shown: u64, now: std::time::Instant) -> String {
        let mut kept = self.preview.borrow_mut();
        if !playing {
            *kept = None;
            return "Playback paused".into();
        }
        let (since, at, rate) = kept.get_or_insert((now, shown, None));
        let elapsed = now.saturating_duration_since(*since);
        if elapsed >= std::time::Duration::from_secs(1) {
            let frames = shown.saturating_sub(*at) as f64;
            *rate = Some((frames / elapsed.as_secs_f64()).round() as u32);
            (*since, *at) = (now, shown);
        }
        match rate {
            Some(fps) if *fps > 0 => format!("Preview {fps} fps"),
            _ => "Measuring FPS…".into(),
        }
    }
    /// The project's offline files, counted once per publication and media
    /// observation (`observed`, bumped whenever they are replaced).
    pub fn offline(
        &self,
        published: Option<&Publication>,
        observed: u64,
        count: impl FnOnce() -> usize,
    ) -> usize {
        let Some(published) = published else {
            return 0;
        };
        let mut kept = self.offline.borrow_mut();
        if let Some(((at, seen), n)) = kept.as_ref()
            && Arc::ptr_eq(at, published)
            && *seen == observed
        {
            return *n;
        }
        let n = count();
        *kept = Some(((published.clone(), observed), n));
        n
    }
    /// Whether the open composition shows any of `small` at `time`, itself or
    /// in a composition nested in it.
    pub fn shows_small(&self, published: Option<&Publication>, small: &Assets, time: f64) -> bool {
        let Some(published) = published.filter(|_| !small.is_empty()) else {
            return false;
        };
        let mut kept = self.small.borrow_mut();
        let current = kept.as_ref().is_some_and(|((at, set), _)| {
            Arc::ptr_eq(at, published) && Arc::ptr_eq(set, small)
        });
        if !current {
            *kept = Some(((published.clone(), small.clone()), small_spans(&published.snapshot, small)));
        }
        let shown = |(from, to): &(f64, f64)| time >= *from && time < *to;
        kept.as_ref().is_some_and(|(_, spans)| spans.iter().any(shown))
    }
}
fn small_spans(snapshot: &pm_kernel::Snapshot, small: &BTreeSet<String>) -> Vec<(f64, f64)> {
    let Some(root) = snapshot.root() else {
        return vec![];
    };
    let open = model::open_comp_id(root);
    let Some(comp) = model::comp_node(root, open.as_deref()) else {
        return vec![];
    };
    let nodes: Vec<_> = model::layers_of(comp).collect();
    let layers = snapshot.layers(None);
    let shown = layers.iter().filter(|layer| {
        let mut seen: BTreeSet<String> = open.iter().cloned().collect();
        layer.visible
            && nodes.get(layer.index).is_some_and(|node| draws(root, node, small, &mut seen))
    });
    shown.map(|layer| (layer.in_time, layer.out_time)).collect()
}
/// Whether the picture of `layer` is made from any of `small`.
fn draws(root: &Node, layer: &Node, small: &BTreeSet<String>, seen: &mut BTreeSet<String>) -> bool {
    let text = |key: &str| layer.get("d")?.get(key).and_then(crate::node_string);
    if text("asset").is_some_and(|asset| small.contains(asset)) {
        return layer.get("type").and_then(crate::node_string) != Some("audio");
    }
    let Some(comp) = text("comp").filter(|comp| seen.insert((*comp).to_owned())) else {
        return false;
    };
    model::comp_node(root, Some(comp)).is_some_and(|comp| {
        model::layers_of(comp).any(|layer| draws(root, layer, small, seen))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use pm_kernel::model::layer_walks;

    /// A project of `count` layers in the open composition.
    fn large(count: usize) -> serde_json::Value {
        let layers: Vec<_> = (0..count)
            .map(|i| {
                serde_json::json!({"id":format!("l{i}"),"type":"solid","name":format!("Layer {i}"),
                    "from":0,"dur":10,"on":true,"group":if i % 3 == 0 {serde_json::Value::Null} else {serde_json::json!("g")}})
            })
            .chain(std::iter::once(serde_json::json!({"id":"g","type":"group","name":"Group","from":0,"dur":10,"on":true})))
            .collect();
        serde_json::json!({"id":"P","name":"Large","w":640,"h":360,"fps":30,"dur":10,"bg":"#000000",
            "assets":{},"comps":{},"layers":layers})
    }

    /// The shell asks for the palette's lists on every frame: on a large
    /// document, a hundred frames walk its layers once, and once more only
    /// after an edit; the same list comes back as the same `Arc`, so the
    /// shell's comparison is a pointer's.
    /// The status line counts keys as v1 does: every key of the open
    /// composition's layers, an id or not (a path's vertex keys carry none),
    /// and none from a composition nested in it.
    #[test]
    fn the_key_count_takes_keys_without_ids_too() {
        let project = serde_json::json!({"id":"P","name":"Keys","w":640,"h":360,"fps":30,"dur":10,"bg":"#000000",
            "assets":{},
            "comps":{"inner":{"name":"Inner","w":10,"h":10,"fps":30,"dur":1,"layers":[
                {"id":"x","type":"solid","name":"X","from":0,"dur":1,"on":true,
                 "p":{"opacity":{"v":1,"kf":[{"i":"z","t":0,"v":1}]}}}]}},
            "layers":[{"id":"l","type":"shape","name":"Path","from":0,"dur":10,"on":true,
                "p":{"opacity":{"v":100,"kf":[{"i":"a","t":0,"v":0},{"i":"b","t":1,"v":100}]}},
                "d":{"vertices":[{"p":{"x":{"v":1,"kf":[{"t":0,"v":1},{"t":1,"v":2}]}}}]}}]});
        let desk = crate::parity_tests::Desk::new(project);
        assert_eq!(crate::rows::keyframe_count(&desk.published().snapshot), 4);
    }
    /// v1's playback state: paused says so; playing measures the pictures
    /// shown over a second.
    #[test]
    fn the_status_line_says_whether_playback_runs_and_how_fast() {
        let facts = FrameFacts::default();
        let start = std::time::Instant::now();
        assert_eq!(facts.playback_state(false, 0, start), "Playback paused");
        assert_eq!(facts.playback_state(true, 100, start), "Measuring FPS…");
        let later = start + std::time::Duration::from_millis(500);
        assert_eq!(facts.playback_state(true, 112, later), "Measuring FPS…");
        let second = start + std::time::Duration::from_secs(1);
        assert_eq!(facts.playback_state(true, 124, second), "Preview 24 fps");
        assert_eq!(facts.playback_state(false, 124, second), "Playback paused");
    }
    #[test]
    fn the_viewer_says_when_what_it_shows_is_a_small_copy() {
        let project = serde_json::json!({"id":"P","name":"Copies","w":640,"h":360,"fps":30,"dur":10,"bg":"#000000",
            "assets":{"boat":{"name":"Boat.mov","kind":"video"},"pier":{"name":"Pier.mov","kind":"video"},
                "song":{"name":"Song.wav","kind":"audio"}},
            "comps":{"inner":{"name":"Inner","w":10,"h":10,"fps":30,"dur":1,"layers":[
                {"id":"x","type":"video","name":"X","from":0,"dur":1,"on":true,"d":{"asset":"boat"}}]}},
            "layers":[
                {"id":"n","type":"precomp","name":"Nested","from":1,"dur":2,"on":true,"d":{"comp":"inner"}},
                {"id":"b","type":"video","name":"Boat","from":5,"dur":1,"on":true,"d":{"asset":"boat"}},
                {"id":"s","type":"audio","name":"Song","from":0,"dur":10,"on":true,"d":{"asset":"song"}},
                {"id":"o","type":"video","name":"Off","from":8,"dur":1,"on":false,"d":{"asset":"boat"}},
                {"id":"p","type":"video","name":"Pier","from":0,"dur":10,"on":true,"d":{"asset":"pier"}}]});
        let desk = crate::parity_tests::Desk::new(project);
        let facts = FrameFacts::default();
        let published = desk.published();
        let small = Assets::new(BTreeSet::from(["boat", "song"].map(str::to_owned)));
        let at = |time| facts.shows_small(Some(&published), &small, time);
        assert_eq!([0., 1., 2.9, 3., 5.5, 6., 8.5].map(at), [false, true, true, false, true, false, false]);
        assert!(!facts.shows_small(Some(&published), &Assets::default(), 1.));
        let before = layer_walks();
        (0..100).for_each(|n| _ = at(f64::from(n) / 10.));
        assert!(layer_walks() - before <= 1);
    }
    #[test]
    fn frames_on_a_large_document_never_walk_its_layers_again() {
        let desk = crate::parity_tests::Desk::new(large(3000));
        let facts = FrameFacts::default();
        let published = desk.published();
        let before = layer_walks();
        let first = facts.palette_layers(Some(&published));
        assert_eq!(first.len(), 3001);
        for _ in 0..100 {
            let again = facts.palette_layers(Some(&published));
            assert!(Arc::ptr_eq(&first, &again));
        }
        assert_eq!(layer_walks() - before, 1, "one walk for a hundred frames");
        let state = desk.kernel().state();
        let effects = facts.palette_effects(&state);
        for _ in 0..100 {
            assert!(Arc::ptr_eq(&effects, &facts.palette_effects(&state)));
        }
        let mut counted = 0;
        for _ in 0..100 {
            facts.offline(Some(&published), 1, || {
                counted += 1;
                0
            });
        }
        assert_eq!(counted, 1);
        // An edit is a new revision: walked again, once.
        desk.call(pm_kernel::Call::Transact {
            label: Some("Rename".into()),
            body: pm_kernel::WriteBody::Commands(vec![pm_kernel::Command::Layer(
                pm_kernel::LayerCommand::Set {
                    layer_id: "l1".into(),
                    patch: pm_kernel::commands::layers::LayerPatch {
                        name: Some("Renamed".into()),
                        ..Default::default()
                    },
                },
            )]),
            expected_revision: None,
        });
        let edited = desk.published();
        assert_ne!(edited.revision(), published.revision());
        let names = facts.palette_layers(Some(&edited));
        assert_eq!(names[1].1, "Renamed");
        facts.palette_layers(Some(&edited));
        assert_eq!(layer_walks() - before, 2);
    }
}
