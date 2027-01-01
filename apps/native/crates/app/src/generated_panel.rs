//! Generated panels (S102): a workspace's `custom` sections, drawn natively.
//! A control binds as v1's `sourceBinding` (`core/generated-bindings.ts`):
//! the composition (its fields and background fill), a layer's content,
//! properties, transform or layer fields (`$selection` is the first selected
//! layer), or a local `stateKey` kept in the workspace record. Numbers, text
//! and colours are typed in a small sheet, a select opens its options as a
//! menu, toggles and buttons act on click, a slider's well is pulled. Rows are the inspector's: the
//! label in its column and a value well (a toggle as Off and On segments, a
//! slider's lit to where its value stands), a gradient's colours as one ramp above
//! them. Each document edit is one Undo step named for its control; a
//! `stateKey` edit is tool state, no Undo step (v1's `local` edit mode). A
//! sheet or menu edits the layer its control targeted when it opened. A
//! binding V2 can't write yet shows disabled with why.
#[path = "panel_build.rs"]
pub(crate) mod panel_build;

use crate::session::Controller;
use gpui::{prelude::*, *};
#[cfg(target_os = "macos")]
use objc2_app_kit::NSAccessibility;
use pm_kernel::{Call, Caller, HistoryCall, Request, WriteBody};
use pm_shell::{
    kit::Recipes as _,
    native_control::{ControlSpec, Kind, NativeControl},
    text::FieldPrefix,
};
use pm_shell::workspace::{self, Write};
use serde_json::{Value, json};

/// The section `id` of the window's workspace, and that record.
fn section(v: &Controller, id: &str) -> Option<(Value, usize, Value)> {
    let store = v.workspace_store();
    let records = store
        .project
        .iter()
        .filter(|p| workspace::usable(p))
        .chain(store.offered());
    for record in records {
        if let Some((i, s)) = record["custom"]
            .as_array()
            .into_iter()
            .flatten()
            .enumerate()
            .find(|(_, s)| s["id"] == id)
        {
            return Some((record.clone(), i, s.clone()));
        }
    }
    None
}

pub fn panel(
    v: &mut Controller,
    id: &str,
    rect: pm_shell::layout::Rect,
    window: &Window,
    cx: &mut Context<Controller>,
) -> Option<AnyElement> {
    let (_, _, def) = section(v, id)?;
    if let Some(state) = v.panel_builds.get_mut(id) {
        state.tick();
    }
    Some(render(v, id, &def, rect, window, cx))
}

/// The last publication's workspace as the JSON [`publication`] compares.
/// `Controller::refresh` runs on every publication (each edit, drag step and
/// selection change) and converted both workspaces (canonical text, then
/// parsed) every time; the workspace rarely changes, so each is converted
/// at most once and an unchanged one not at all.
#[derive(Default)]
pub(crate) struct WorkspaceJson(Option<(pm_model::Value, Value)>);
impl WorkspaceJson {
    fn convert(workspace: &pm_model::Value) -> Value {
        serde_json::from_str::<Value>(&pm_model::json::to_canonical_string(workspace))
            .unwrap_or_default()
    }
    /// Exactly `publication(builds, json(before), json(after))`.
    pub(crate) fn follow(
        &mut self,
        builds: &mut std::collections::HashMap<String, panel_build::State>,
        before: &pm_model::Value,
        after: &pm_model::Value,
    ) {
        let old = match self.0.take() {
            Some((source, json)) if source == *before => json,
            _ => Self::convert(before),
        };
        let new = (after != before).then(|| Self::convert(after));
        publication(builds, &old, new.as_ref().unwrap_or(&old));
        self.0 = Some((after.clone(), new.unwrap_or(old)));
    }
}

#[cfg(test)]
mod build_repaint_tests {
    use super::{BuildRepaint, build_repaint, panel_build, reduced_build_deadline};
    use std::time::Duration;

    #[test]
    fn aurora_and_reveal_follow_the_display_until_finished() {
        use panel_build::Stage;
        let mut state = panel_build::State::default();
        let now = state.changed;
        for stage in [Stage::Wake, Stage::Sketch, Stage::Rest] {
            state.stage = stage;
            assert_eq!(build_repaint(&state, now, false), Some(BuildRepaint::Aurora));
        }
        for stage in [Stage::Ink, Stage::Ready, Stage::Erase] {
            state.stage = stage;
            assert_eq!(build_repaint(&state, now, false), Some(BuildRepaint::Reveal));
            assert_eq!(build_repaint(&state, now, true), None);
        }
        for stage in [Stage::Ready, Stage::Erase] {
            state.stage = stage;
            assert_eq!(
                build_repaint(&state, now + Duration::from_secs(1), false),
                None
            );
        }
        state.stage = Stage::Ink;
        assert_eq!(
            build_repaint(&state, now + Duration::from_secs(1), false),
            Some(BuildRepaint::Aurora)
        );
    }

    #[test]
    fn reduced_motion_wakes_at_ink_deadlines() {
        let mut state = panel_build::State::default();
        state.stage = panel_build::Stage::Ink;
        state.complete = true;
        let opacity_done = state.changed + Duration::from_secs_f32(0.28);
        let ink_done = state.changed + Duration::from_secs_f32(0.82);

        assert_eq!(
            reduced_build_deadline(&state, state.changed),
            Some(opacity_done)
        );
        assert_eq!(reduced_build_deadline(&state, opacity_done), Some(ink_done));
        assert_eq!(reduced_build_deadline(&state, ink_done), None);
    }
}

#[cfg(test)]
mod workspace_json_tests {
    use super::{WorkspaceJson, panel_build, publication};
    use std::collections::HashMap;
    fn json(v: &pm_model::Value) -> serde_json::Value {
        serde_json::from_str(&pm_model::json::to_canonical_string(v)).unwrap_or_default()
    }
    fn workspace(controls: &str) -> pm_model::Value {
        pm_model::json::parse(&format!(
            r#"{{"custom":[{{"id":"a","controls":[{controls}]}},{{"id":"b","building":true,"controls":[]}}]}}"#
        ))
        .unwrap()
    }
    type Seen = Vec<(String, bool, Vec<usize>, bool, usize)>;
    fn seen(builds: &HashMap<String, panel_build::State>) -> Seen {
        let mut v: Seen = builds
            .iter()
            .map(|(id, s)| {
                (
                    id.clone(),
                    s.explicit,
                    s.pending.iter().copied().collect(),
                    s.complete,
                    s.row,
                )
            })
            .collect();
        v.sort_by(|a, b| a.0.cmp(&b.0));
        v
    }
    /// Following publications with the kept JSON leaves the builds exactly
    /// as converting both workspaces on every publication did, including a
    /// publication whose "before" is not the one last followed.
    #[test]
    fn follow_matches_converting_both_workspaces() {
        let steps = [
            ("", r#"{"k":1}"#),
            (r#"{"k":1}"#, r#"{"k":1}"#),
            (r#"{"k":1}"#, r#"{"k":2}"#),
            (r#"{"k":2}"#, r#"{"k":2},{"k":3}"#),
            (r#"{"k":2},{"k":3}"#, r#"{"k":2},{"k":3}"#),
            (r#"{"k":9}"#, r#"{"k":9}"#),
            (r#"{"k":9}"#, ""),
        ];
        let (mut converted, mut followed) = (HashMap::new(), HashMap::new());
        let mut cache = WorkspaceJson::default();
        for (before, after) in steps {
            let (before, after) = (workspace(before), workspace(after));
            publication(&mut converted, &json(&before), &json(&after));
            cache.follow(&mut followed, &before, &after);
            assert_eq!(seen(&converted), seen(&followed));
            let kept = cache.0.as_ref().unwrap();
            assert_eq!(kept.0, after);
            assert_eq!(kept.1, json(&after));
        }
    }
}

/// Generated definitions arrive through the kernel workspace publication,
/// including agent-authored workspace edits. Compare authored controls rather
/// than local state values so editing a finished slider never restarts a build.
pub(crate) fn publication(
    builds: &mut std::collections::HashMap<String, panel_build::State>,
    before: &Value,
    after: &Value,
) {
    let sections = after["custom"].as_array().cloned().unwrap_or_default();
    builds.retain(|id, state| {
        state.explicit || sections.iter().any(|s| s["id"].as_str() == Some(id))
    });
    for section in &sections {
        let Some(id) = section["id"].as_str() else {
            continue;
        };
        if builds.get(id).is_some_and(|state| state.explicit) {
            continue;
        }
        let previous = before["custom"]
            .as_array()
            .and_then(|sections| sections.iter().find(|s| s["id"] == id));
        let controls = section["controls"].as_array().cloned().unwrap_or_default();
        let changed: Vec<_> = controls
            .iter()
            .enumerate()
            .filter_map(|(index, control)| {
                let old = previous.and_then(|s| s["controls"].get(index));
                (old != Some(control)).then_some(index)
            })
            .collect();
        if !changed.is_empty() || (previous.is_none() && controls.is_empty()) {
            builds
                .entry(id.to_owned())
                .or_default()
                .published(changed, section["building"] != true);
        } else if section["building"] != true {
            if let Some(state) = builds.get_mut(id) {
                state.complete = true;
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BuildRepaint {
    Aurora,
    Reveal,
}

/// Every visible animation follows the display. Only the reveal stage needs
/// the enclosing panel to recompute its filters and opacity.
fn build_repaint(
    state: &panel_build::State,
    now: std::time::Instant,
    reduced: bool,
) -> Option<BuildRepaint> {
    use panel_build::Stage;
    if reduced || !state.animating(now, reduced) {
        return None;
    }
    Some(match state.stage {
        Stage::Ink
            if now.saturating_duration_since(state.changed).as_secs_f32()
                < pm_design::dots::REFINE_SECONDS =>
        {
            BuildRepaint::Reveal
        }
        Stage::Ready | Stage::Erase => BuildRepaint::Reveal,
        _ => BuildRepaint::Aurora,
    })
}

/// Reduced motion still needs a wake-up to advance timed build stages and
/// hand off ready content. There is no display-rate animation in this mode.
fn reduced_build_deadline(
    state: &panel_build::State,
    now: std::time::Instant,
) -> Option<std::time::Instant> {
    use panel_build::Stage;
    use std::time::Duration;

    let elapsed = now.saturating_duration_since(state.changed).as_secs_f32();
    let seconds = match state.stage {
        Stage::Wake if elapsed < 0.24 => 0.24,
        Stage::Sketch if !state.explicit => 0.65,
        Stage::Ink if elapsed < 0.28 => 0.28, // Reduced-motion control opacity finishes.
        Stage::Ink if elapsed < 0.82 => 0.82,
        Stage::Ready => pm_design::dots::RESOLVE_SECONDS,
        Stage::Wake | Stage::Sketch | Stage::Ink
            if (state.explicit || state.stage == Stage::Ink)
                && !state.complete
                && state.pending.is_empty() =>
        {
            2.
        }
        _ => return None,
    };
    (elapsed < seconds).then(|| state.changed + Duration::from_secs_f32(seconds))
}

/// The GPU aurora owns its display-frame requests while the slot is waiting.
pub(crate) struct BuildAuroraView {
    state: panel_build::State,
    rect: pm_shell::layout::Rect,
    tokens: pm_design::Tokens,
    playing: bool,
    parent: gpui::WeakEntity<Controller>,
    reduced_wakeup: Option<(std::time::Instant, Task<()>)>,
}

impl BuildAuroraView {
    fn schedule_reduced_wakeup(&mut self, now: std::time::Instant, cx: &mut Context<Self>) {
        let deadline = if self.tokens.accessibility.reduce_motion {
            reduced_build_deadline(&self.state, now)
        } else {
            None
        };
        if self.reduced_wakeup.as_ref().map(|(at, _)| *at) != deadline {
            self.reduced_wakeup = deadline.map(|deadline| {
                let parent = self.parent.clone();
                let task = cx.spawn(async move |_, cx| {
                    cx.background_executor()
                        .timer(deadline.saturating_duration_since(std::time::Instant::now()))
                        .await;
                    let _ = parent.update(cx, |_, cx| cx.notify());
                });
                (deadline, task)
            });
        }
    }
}

impl Render for BuildAuroraView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let now = std::time::Instant::now();
        self.schedule_reduced_wakeup(now, cx);
        if build_repaint(&self.state, now, self.tokens.accessibility.reduce_motion)
            == Some(BuildRepaint::Aurora)
        {
            let mut next = self.state.clone();
            next.tick();
            if (next.stage, next.row) != (self.state.stage, self.state.row) {
                let parent = self.parent.clone();
                window.on_next_frame(move |_, cx| {
                    let _ = parent.update(cx, |_, cx| cx.notify());
                });
            } else {
                window.request_animation_frame();
            }
        }
        build_frame(
            &self.state,
            self.rect,
            &self.tokens,
            self.playing,
            now.saturating_duration_since(self.state.started).as_secs_f32(),
            now.saturating_duration_since(self.state.changed)
                .as_secs_f32(),
        )
    }
}

/// The canvas owns no hit targets or focus handles. Every primitive is clipped
/// to the reserved body, so the viewer and neighbouring panels stay untouched.
fn build_surface(
    v: &mut Controller,
    id: &str,
    state: panel_build::State,
    rect: pm_shell::layout::Rect,
    t: &pm_design::Tokens,
    playing: bool,
    window: &Window,
    cx: &mut Context<Controller>,
) -> AnyElement {
    if build_repaint(&state, std::time::Instant::now(), t.accessibility.reduce_motion)
        == Some(BuildRepaint::Reveal)
    {
        window.request_animation_frame();
    }
    let parent = cx.entity().downgrade();
    let view = if let Some(existing) = v.panel_build_views.get(id).cloned() {
        existing.update(cx, |view, _| {
            view.state = state;
            view.rect = rect;
            view.tokens = t.clone();
            view.playing = playing;
        });
        existing
    } else {
        let created = cx.new(|_| BuildAuroraView {
            state,
            rect,
            tokens: t.clone(),
            playing,
            parent,
            reduced_wakeup: None,
        });
        v.panel_build_views.insert(id.to_owned(), created.clone());
        created
    };
    div()
        .absolute()
        .inset_0()
        .child(view)
        .into_any_element()
}

/// Fixed event-relative times let headless captures exercise the live painter.
fn build_frame(
    state: &panel_build::State,
    rect: pm_shell::layout::Rect,
    t: &pm_design::Tokens,
    playing: bool,
    age: f32,
    elapsed: f32,
) -> AnyElement {
    let reduced = t.accessibility.reduce_motion;
    let height = (rect.h - t.metrics.header).max(0.);
    let fade = match state.stage {
        panel_build::Stage::Ready => 1. - pm_design::dots::resolve(elapsed),
        panel_build::Stage::Erase => 1. - panel_build::fade(elapsed, 0.24),
        _ => panel_build::fade(age, 0.24),
    };
    let dim = panel_build::playback(playing).0;
    let alpha = (fade * dim).clamp(0., 1.);
    if reduced || alpha <= 0. {
        return div()
            .absolute()
            .inset_0()
            .h(px(height))
            .into_any_element();
    }
    let opening = panel_build::fade(age, 0.48);
    div()
        .absolute()
        .inset_0()
        .h(px(height))
        .overflow_hidden()
        .rounded(px(t.radius.lg))
        .filter(vec![Filter::DotAurora {
            age,
            opening,
            fade: alpha,
            palette: pm_design::dots::aurora_palette(t.colors.accent, t.colors.text, t.colors.muted),
        }])
        .into_any_element()
}

const BUILD_ROW: f32 = 32.;
const BUILD_HEADER: f32 = 42.;

fn ground(t: &pm_design::Tokens, _build: Option<&panel_build::State>) -> Div {
    div()
        .absolute()
        .inset_0()
        .rounded(px(t.radius.lg))
        .bg(rgb(t.colors.panel))
}

fn panel_title(def: &Value, t: &pm_design::Tokens) -> Div {
    div()
        .h(px(BUILD_HEADER))
        .flex_none()
        .px(px(t.metrics.inset))
        .flex()
        .items_center()
        .text_size(px(14.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(rgb(t.colors.text))
        .child(def["title"].as_str().unwrap_or("Controls").to_owned())
}

/// A press on a slider's well: a click types a value, a pull sets it, once,
/// when it lets go.
pub(crate) struct Slide {
    panel: String,
    index: usize,
    /// The layer the slider edited when it was pressed.
    bound: Option<String>,
    from: Pixels,
    /// The value the pull is at, once it is a pull.
    value: Option<f64>,
    released: bool,
}

/// The value `fraction` of the way along a slider, on its step (without one,
/// about a hundred steps from end to end).
fn slid(control: &Value, fraction: f64) -> Option<f64> {
    let (lo, hi) = (control["min"].as_f64()?, control["max"].as_f64()?);
    if hi <= lo {
        return None;
    }
    let step = control["step"]
        .as_f64()
        .filter(|s| *s > 0.)
        .unwrap_or_else(|| 10f64.powf(((hi - lo) / 100.).log10().floor()));
    let at = lo + (fraction.clamp(0., 1.) * (hi - lo) / step).round() * step;
    Some(((at * 1e6).round() / 1e6).clamp(lo, hi))
}

fn control_fraction(control: &Value, current: &Value) -> f32 {
    match (
        control["min"].as_f64(),
        control["max"].as_f64(),
        current.as_f64(),
    ) {
        (Some(lo), Some(hi), Some(value)) if hi > lo => {
            ((value - lo) / (hi - lo)).clamp(0., 1.) as f32
        }
        _ => 0.5,
    }
}

pub(crate) fn control_opacity(
    build: Option<&panel_build::State>,
    index: usize,
    reduced: bool,
) -> f32 {
    let Some(build) = build else {
        return 1.;
    };
    if build.stage == panel_build::Stage::Ready {
        return 1.;
    }
    build.committed.get(&index).map_or(0., |at| {
        if reduced {
            panel_build::reveal(
                build.now().saturating_duration_since(*at).as_secs_f32(),
                true,
            )
        } else {
            1.
        }
    })
}
pub(crate) fn dot_filter(
    build: Option<&panel_build::State>,
    index: Option<usize>,
    t: &pm_design::Tokens,
) -> Vec<Filter> {
    let Some(build) = build else {
        return vec![];
    };
    if t.accessibility.reduce_motion {
        return vec![];
    }
    let now = build.now();
    let detail = index
        .or(Some(0))
        .and_then(|i| build.committed.get(&i))
        .map_or(0.6, |at| {
            pm_design::dots::detail(now.saturating_duration_since(*at).as_secs_f32())
        });
    vec![Filter::DotMatrix {
        detail,
        resolve: build.resolve(now),
        accent: t.colors.accent,
    }]
}

/// What a control reads and writes.
enum Bind {
    Composition(String),
    Fill(String),
    Layer { target: String, path: String },
    Local(String),
    None(&'static str),
}
fn bind(control: &Value) -> Bind {
    let target = control["target"]
        .as_str()
        .or_else(|| control["binding"]["target"].as_str())
        .filter(|s| !s.is_empty());
    let path = control["path"]
        .as_str()
        .or_else(|| control["binding"]["path"].as_str())
        .filter(|s| !s.is_empty());
    match (target, path) {
        (Some("$composition" | "composition"), Some(path)) => {
            match path.strip_prefix("composition.background.") {
                Some(key) => Bind::Fill(key.into()),
                None => Bind::Composition(path.trim_start_matches("composition.").into()),
            }
        }
        (Some(target), Some(path)) => Bind::Layer {
            target: target.into(),
            path: path.into(),
        },
        _ => match control["stateKey"].as_str().filter(|s| !s.is_empty()) {
            Some(key) => Bind::Local(key.into()),
            None => Bind::None("Scene parameters can’t be edited here yet."),
        },
    }
}

fn json_of(node: Option<&pm_model::doc::Node>) -> Value {
    node.map(|n| {
        serde_json::from_str(&pm_model::json::to_canonical_string(&n.to_value()))
            .unwrap_or_default()
    })
    .unwrap_or_default()
}
/// The open composition's node (`comps/<compId>`, else the root).
fn root(v: &Controller) -> Option<&pm_model::doc::Node> {
    root_of(v.published.as_ref()?)
}
fn root_of(p: &pm_kernel::Published) -> Option<&pm_model::doc::Node> {
    let root = p.snapshot.root()?;
    let comp = root.get("compId").map(|n| json_of(Some(n)));
    comp.as_ref()
        .and_then(Value::as_str)
        .and_then(|id| root.get("comps")?.get(id))
        .or(Some(root))
}
/// The composition's background fill as v1's `normalizeFill` reads it.
fn fill(v: &Controller) -> Value {
    let root = root(v);
    let bg = json_of(root.and_then(|r| r.get("bg")));
    let bg = bg.as_str().unwrap_or("#000000");
    let raw = json_of(root.and_then(|r| r.get("backgroundFill")));
    let mut f = if raw.is_object() {
        raw
    } else {
        json!({"type": "solid", "stops": [{"color": bg, "position": 0}]})
    };
    if f["stops"].as_array().is_none_or(|s| s.is_empty()) {
        f["stops"] = json!([{"color": bg, "position": 0}]);
    }
    if f["type"].as_str().is_none() {
        f["type"] = "solid".into();
    }
    f
}
/// The layer a control targets: `$selection` is the first selected one, any
/// other target an id, else a name.
fn layer(v: &Controller, target: &str) -> Option<(String, Value)> {
    find_layer(v.published.as_ref()?, target, None)
}
/// The layer a control targets in `p`. `bound` is the layer a sheet or menu
/// bound when it opened: that layer, whatever is selected now. Otherwise
/// `$selection` is the first selected layer, any other target an id, else
/// a name.
fn find_layer(
    p: &pm_kernel::Published,
    target: &str,
    bound: Option<&str>,
) -> Option<(String, Value)> {
    let id = match (bound, target) {
        (Some(id), _) => Some(id.to_owned()),
        (None, "$selection" | "selection") => Some(p.selection.primary()?.to_owned()),
        _ => None,
    };
    let layers = root_of(p)?.get("layers")?;
    let mut i = 0;
    while let Some(node) = layers.at(i) {
        i += 1;
        let l = json_of(Some(node));
        let matches = match &id {
            Some(id) => l["id"] == id.as_str(),
            None => l["id"] == target || l["name"] == target,
        };
        if matches {
            return Some((l["id"].as_str()?.to_owned(), l));
        }
    }
    None
}
/// The control's current value, else its `def`; `Err` says why it can't be edited.
fn value(v: &Controller, def: &Value, control: &Value) -> Result<Value, &'static str> {
    let fallback = control["def"].clone();
    let or = |x: &Value| {
        if x.is_null() {
            fallback.clone()
        } else {
            x.clone()
        }
    };
    match bind(control) {
        Bind::Fill(key) => {
            let f = fill(v);
            let stops = &f["stops"];
            Ok(match key.as_str() {
                "type" => f["type"].clone(),
                "startColor" => or(&stops[0]["color"]),
                "endColor" => or(if stops[1]["color"].is_null() {
                    &stops[0]["color"]
                } else {
                    &stops[1]["color"]
                }),
                "angle" => or(&f["angle"]),
                "midpoint" => {
                    if stops[1]["position"].is_null() {
                        json!(100)
                    } else {
                        stops[1]["position"].clone()
                    }
                }
                _ => fallback,
            })
        }
        Bind::Composition(key) => {
            let key = match key.as_str() {
                "width" => "w",
                "height" => "h",
                "duration" => "dur",
                "background" => "bg",
                other => other,
            };
            Ok(or(&json_of(root(v).and_then(|r| r.get(key)))))
        }
        Bind::Layer { target, path } => {
            let Some((_, l)) = layer(v, &target) else {
                return Err("This control’s layer isn’t in the composition.");
            };
            if let Some(key) = path.strip_prefix("content.") {
                return Ok(or(&l["d"][key]));
            }
            if let Some(key) = path.strip_prefix("layer.") {
                return Ok(or(&l[pm_kernel::model::layer_storage_key(key)]));
            }
            match path
                .strip_prefix("properties.")
                .or_else(|| path.strip_prefix("transform."))
            {
                Some(channel) => Ok(or(&l["p"][channel]["v"])),
                None => Err("This control’s property isn’t available."),
            }
        }
        Bind::Local(key) => Ok(or(&def["state"][key])),
        Bind::None(why) => Err(why),
    }
}

/// v1's background-field write: `type` switches the fill; any stop field
/// makes a real two-stop gradient first.
fn set_fill(mut f: Value, key: &str, next: Value) -> Value {
    if key == "type" {
        let t = next.as_str().unwrap_or("solid");
        f["type"] = if ["solid", "linear", "radial", "none"].contains(&t) {
            t
        } else {
            "solid"
        }
        .into();
        return f;
    }
    if !matches!(f["type"].as_str(), Some("linear" | "radial")) {
        f["type"] = "linear".into();
    }
    if let Some(stops) = f["stops"].as_array_mut()
        && stops.len() < 2
    {
        let first = stops.first().map_or(Value::Null, |s| s["color"].clone());
        stops.push(json!({"color": first, "position": 100}));
    }
    match key {
        "startColor" => f["stops"][0]["color"] = next,
        "endColor" => f["stops"][1]["color"] = next,
        "angle" => f["angle"] = next,
        "midpoint" => f["stops"][1]["position"] = next,
        _ => {}
    }
    f
}

/// The edit of layer `id`'s `path` (`content.*`, `layer.*`, `properties.*`,
/// `transform.*`) to `next`.
fn layer_command(
    id: String,
    path: &str,
    next: &Value,
    time: f64,
) -> Result<Option<pm_kernel::Command>, &'static str> {
    use pm_kernel::commands::{layers::LayerPatch, properties::SetProperty};
    let model = |v: &Value| pm_model::json::parse(&v.to_string()).ok();
    if let Some(key) = path.strip_prefix("content.") {
        let mut patch = pm_model::Map::new();
        if let Some(v) = model(next) {
            patch.insert(key, v);
        }
        return Ok(Some(
            pm_kernel::ContentCommand::Set {
                layer_id: id,
                patch,
                time,
            }
            .into(),
        ));
    }
    if let Some(key) = path.strip_prefix("layer.") {
        let mut patch = LayerPatch::default();
        match key {
            "visible" => patch.visible = next.as_bool(),
            "locked" => patch.locked = next.as_bool(),
            "name" => patch.name = next.as_str().map(str::to_owned),
            "motionBlur" => patch.motion_blur = next.as_bool(),
            "duration" => patch.duration = next.as_f64(),
            "from" => patch.from = next.as_f64(),
            _ => return Err("This control’s property isn’t available."),
        }
        return Ok(Some(
            pm_kernel::LayerCommand::Set {
                layer_id: id,
                patch,
            }
            .into(),
        ));
    }
    Ok(path
        .strip_prefix("properties.")
        .or_else(|| path.strip_prefix("transform."))
        .and_then(|channel| {
            let value = model(next)?;
            let mut set = SetProperty::new(id, channel, value, time);
            set.preserve_hand_edits = false;
            Some(pm_kernel::PropertyCommand::Set(set).into())
        }))
}
/// A `stateKey` edit: local tool state in the workspace record (v1's
/// `section.state`). As v1's `local` edit mode, it never touches the
/// document, so it is no Undo step.
fn local_write(
    store: &workspace::Store,
    record: &Value,
    si: usize,
    key: &str,
    next: Value,
) -> Write {
    let mut after = record.clone();
    after["custom"][si]["state"][key] = next;
    let own = store.project.as_ref().and_then(|p| workspace::record_id(p))
        == workspace::record_id(record);
    if own {
        Write::Active {
            before: store.project.clone().unwrap_or_default(),
            after,
        }
    } else {
        Write::Upsert(after)
    }
}
/// The layer a sheet or menu for `control` edits, bound as it opens.
fn bound_layer(v: &Controller, control: &Value) -> Option<String> {
    match bind(control) {
        Bind::Layer { target, .. } => layer(v, &target).map(|(id, _)| id),
        _ => None,
    }
}

impl Controller {
    /// The value a pull on slider `index` of `panel` is at.
    fn generated_slid(&self, panel: &str, index: usize) -> Option<f64> {
        self.generated_slide
            .as_ref()
            .filter(|s| !s.released && s.panel == panel && s.index == index)
            .and_then(|s| s.value)
    }
    /// The pointer moved to `x` over a slider drawn at `well`.
    fn generated_slide_to(
        &mut self,
        control: &Value,
        well: Bounds<Pixels>,
        x: Pixels,
        cx: &mut Context<Self>,
    ) {
        let Some(slide) = self.generated_slide.as_mut().filter(|s| !s.released) else {
            return;
        };
        if slide.value.is_none() && f32::from(x - slide.from).abs() < 3. {
            return;
        }
        let along = f32::from(x - well.left()) / f32::from(well.size.width).max(1.);
        slide.value = slid(control, f64::from(along));
        cx.notify();
    }
    /// The pointer let go: a pull writes its value, one Undo step. The slide
    /// stays until the click that follows it has seen it was a pull.
    fn generated_slide_end(&mut self, cx: &mut Context<Self>) {
        let Some(slide) = self.generated_slide.as_mut().filter(|s| !s.released) else {
            return;
        };
        slide.released = true;
        let (panel, index, bound) = (slide.panel.clone(), slide.index, slide.bound.clone());
        if let Some(value) = slide.value {
            self.generated_set_on(&panel, index, json!(value), bound, cx);
        }
        cx.notify();
    }
    /// Writes `next` through control `index` of generated panel `panel`.
    pub fn generated_set(
        &mut self,
        panel: &str,
        index: usize,
        next: Value,
        cx: &mut Context<Self>,
    ) {
        self.generated_set_on(panel, index, next, None, cx);
    }
    /// `generated_set` for a sheet or menu: a layer control writes `bound`,
    /// the layer it targeted when it opened.
    fn generated_set_on(
        &mut self,
        panel: &str,
        index: usize,
        next: Value,
        bound: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let Some((record, si, def)) = section(self, panel) else {
            return;
        };
        let Some(control) = def["controls"].get(index).cloned() else {
            return;
        };
        let label = control["label"].as_str().unwrap_or("Control").to_owned();
        let next = match pm_services::surface_backing::generated::edit_value(&control, next) {
            Ok(n) => n,
            Err(e) => return self.note(e.diagnostic().to_string(), cx),
        };
        let model = |v: &Value| pm_model::json::parse(&v.to_string()).ok();
        let time = self.time();
        use pm_kernel::commands::comps::CompPatch;
        let command: Option<pm_kernel::Command> = match bind(&control) {
            Bind::Fill(key) => {
                let f = set_fill(fill(self), &key, next);
                model(&f).map(|fill| {
                    pm_kernel::CompCommand::Set {
                        patch: Box::new(CompPatch {
                            background_fill: Some(fill),
                            ..Default::default()
                        }),
                    }
                    .into()
                })
            }
            Bind::Composition(key) => {
                let mut patch = CompPatch::default();
                match key.as_str() {
                    "name" => patch.name = next.as_str().map(str::to_owned),
                    "width" => patch.width = next.as_f64(),
                    "height" => patch.height = next.as_f64(),
                    "fps" => patch.fps = next.as_f64(),
                    "duration" => patch.duration = next.as_f64(),
                    "shutter" => patch.shutter = next.as_f64(),
                    "background" => patch.background = next.as_str().map(str::to_owned),
                    "backgroundFill" => patch.background_fill = model(&next),
                    _ => return self.note("This control’s property isn’t available.".into(), cx),
                }
                Some(
                    pm_kernel::CompCommand::Set {
                        patch: Box::new(patch),
                    }
                    .into(),
                )
            }
            Bind::Layer { target, path } => {
                let found = self
                    .published
                    .as_ref()
                    .and_then(|p| find_layer(p, &target, bound.as_deref()));
                let Some((id, _)) = found else {
                    return self.note("This control’s layer isn’t in the composition.".into(), cx);
                };
                match layer_command(id, &path, &next, time) {
                    Ok(command) => command,
                    Err(why) => return self.note(why.into(), cx),
                }
            }
            Bind::Local(key) => {
                let write = local_write(&self.workspace_store(), &record, si, &key, next);
                self.write_workspace(write);
                return;
            }
            Bind::None(why) => return self.note(why.into(), cx),
        };
        let (Some(command), Some(session)) = (command, &self.session) else {
            return;
        };
        let call = Call::Transact {
            label: Some(label),
            expected_revision: None,
            body: WriteBody::Commands(vec![command]),
        };
        let pending = self
            .kernel
            .call(&session.project, Request::new(Caller::native(), call));
        cx.spawn(async move |this, cx| {
            if let Some(Ok(ack)) = pending.await
                && let pm_kernel::Reply::Throw(e) = ack.reply
            {
                let _ = this.update(cx, |v, cx| v.note(e.to_string(), cx));
            }
        })
        .detach();
    }
    /// A generated button: undo, reset its local state, run a command, or
    /// say what the agent can do.
    pub fn generated_press(&mut self, panel: &str, index: usize, cx: &mut Context<Self>) {
        let Some((record, si, def)) = section(self, panel) else {
            return;
        };
        let control = &def["controls"][index];
        use pm_services::surface_backing::generated::{ButtonEffect, button_effect};
        match button_effect(control, &def["state"]) {
            Ok(ButtonEffect::Undo) => self.call(Call::History(HistoryCall::Undo), cx),
            Ok(ButtonEffect::Reset) => {
                let mut after = record.clone();
                for c in def["controls"].as_array().into_iter().flatten() {
                    if let Some(key) = c["stateKey"].as_str() {
                        after["custom"][si]["state"][key] = c["def"].clone();
                    }
                }
                self.write_workspace(Write::Upsert(after));
            }
            Ok(ButtonEffect::Command(cmd)) => self.host.borrow().send_command(&cmd, vec![]),
            Ok(ButtonEffect::AgentPrompt(_)) => {
                self.note("Ask the Powermove agent to change this section".into(), cx)
            }
            Ok(ButtonEffect::None) => {}
            Ok(ButtonEffect::Tool { .. } | ButtonEffect::Commands(_)) | Err(_) => {
                self.note(
                    format!(
                        "{} isn’t available in this version yet.",
                        control["label"].as_str().unwrap_or("This tool")
                    ),
                    cx,
                );
            }
        }
    }
    /// Types a number, text or colour for control `index` in a sheet.
    fn generated_edit(
        &mut self,
        panel: String,
        index: usize,
        current: String,
        cx: &mut Context<Self>,
    ) {
        let Some((_, _, def)) = section(self, &panel) else {
            return;
        };
        let control = def["controls"][index].clone();
        // The layer it edits is the one targeted now, not when it's submitted.
        let bound = bound_layer(self, &control);
        let label = control["label"].as_str().unwrap_or("Value").to_owned();
        let numeric = matches!(control["type"].as_str(), Some("slider" | "number"));
        let range = match (control["min"].as_f64(), control["max"].as_f64()) {
            (Some(a), Some(b)) => format!("From {a} to {b}."),
            _ if control["type"] == "color" => "A colour as #RRGGBB.".into(),
            _ => String::new(),
        };
        use crate::alert::{Alert, Button};
        let alert = Alert::new(
            label.clone(),
            range,
            vec![
                Button::new("Set", true).default(),
                Button::new("Cancel", false).cancel(),
            ],
        );
        #[cfg(not(target_os = "macos"))]
        let ask = crate::collab::form::ask_line(&label, &alert.informative, &current, &self.host.borrow().window, &self.host.borrow().tokens, cx);
        #[cfg(not(target_os = "macos"))]
        cx.spawn(async move |this, cx| {
            let Ok(text) = ask.recv().await else { return };
            let next = match numeric {
                true => text.trim().parse::<f64>().ok().filter(|n| n.is_finite()).map(|n| json!(n)),
                false => Some(json!(text)),
            };
            let _ = this.update(cx, |v, cx| match next {
                Some(next) => v.generated_set_on(&panel, index, next, bound, cx),
                None => v.note(format!("{label} needs a number."), cx),
            });
        })
        .detach();
        #[cfg(target_os = "macos")]
        {
        let mtm = objc2::MainThreadMarker::new().expect("main thread");
        let field = objc2_app_kit::NSTextField::textFieldWithString(
            &objc2_foundation::NSString::from_str(&current),
            mtm,
        );
        field.setFrame(objc2_foundation::NSRect::new(
            objc2_foundation::NSPoint::new(0., 0.),
            objc2_foundation::NSSize::new(220., 24.),
        ));
        field.setAccessibilityLabel(Some(&objc2_foundation::NSString::from_str(&label)));
        let read = field.clone();
        let answer = alert.sheet_with(&self.host.borrow().window.clone(), |a| {
            a.setAccessoryView(Some(&field));
            a.window().setInitialFirstResponder(Some(&field));
        });
        cx.spawn(async move |this, cx| {
            if answer.recv().await != Ok(Some(true)) {
                return;
            }
            // The field editor may still hold the typing: commit it first.
            read.validateEditing();
            let text = read.stringValue().to_string();
            let next = if numeric {
                match text.trim().parse::<f64>() {
                    Ok(n) if n.is_finite() => json!(n),
                    _ => {
                        let _ =
                            this.update(cx, |v, cx| v.note(format!("{label} needs a number."), cx));
                        return;
                    }
                }
            } else {
                json!(text)
            };
            let _ = this.update(cx, |v, cx| {
                v.generated_set_on(&panel, index, next, bound, cx)
            });
        })
        .detach();
        }
    }
}

fn shown(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::Number(n) => {
            let f = n.as_f64().unwrap_or(0.);
            if f.fract() == 0. {
                format!("{}", f as i64)
            } else {
                format!("{:.2}", f).trim_end_matches('0').to_owned()
            }
        }
        Value::Bool(b) => if *b { "On" } else { "Off" }.into(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}
fn option_label(o: &Value) -> (Value, String) {
    match o.get("v") {
        Some(v) => (
            v.clone(),
            o["label"].as_str().map_or_else(|| shown(v), str::to_owned),
        ),
        None => (o.clone(), shown(o)),
    }
}
fn readout(v: &Controller, source: &str) -> String {
    let Some(p) = &v.published else {
        return "No project".into();
    };
    let (layers, keys) = (p.selection.layers().len(), p.selection.keys().len());
    match source {
        "selection.count" => layers.to_string(),
        "keyframes.count" => keys.to_string(),
        "keyframes.summary" if keys == 0 => "No keyframes selected".into(),
        "keyframes.summary" => format!("{keys} keyframes selected"),
        _ => format!("{layers} selected"),
    }
}

/// The kit's marks (`MARKS` in `js/v4/src/components/index.ts`): a value's
/// name there, and the letter or glyph that says it.
const MARKS: &[(&str, FieldPrefix)] = {
    const fn text(s: &'static str) -> FieldPrefix {
        FieldPrefix::Text(SharedString::new_static(s))
    }
    const fn symbol(s: &'static str) -> FieldPrefix {
        FieldPrefix::Symbol(SharedString::new_static(s))
    }
    &[
        ("x", text("X")),
        ("y", text("Y")),
        ("z", text("Z")),
        ("width", text("W")),
        ("height", text("H")),
        ("scaleX", symbol("scale.horizontal")),
        ("scaleY", symbol("scale.vertical")),
        ("scaleZ", symbol("scale.depth")),
        ("angle", symbol("angle")),
        ("anchor", symbol("scope")),
        ("skew", symbol("skew")),
        ("perspective", symbol("camera")),
        ("opacity", symbol("circle.lefthalf.filled")),
        ("textSize", symbol("textformat.size")),
        ("leading", symbol("text.leading")),
        ("tracking", symbol("text.tracking")),
        ("radius", symbol("corner.top.left")),
        ("stroke", symbol("stroke.width")),
        ("feather", symbol("feather")),
        ("volume", symbol("speaker.wave.2")),
        ("fadeIn", symbol("fade.in")),
        ("fadeOut", symbol("fade.out")),
        ("speed", symbol("speed")),
        ("duration", symbol("clock.fill")),
        ("trim", symbol("timeline.trim")),
    ]
};
/// What a control's value is, where people read it without its name: the
/// `mark` it asks for, or the one its whole label is the name of. Any other
/// keeps its name over its well.
fn mark(control: &Value) -> Option<FieldPrefix> {
    if !matches!(control["type"].as_str(), Some("number" | "text" | "select")) {
        return None;
    }
    let squeezed = |s: &str| s.replace([' ', '-', '_'], "").to_lowercase();
    let name = match control["mark"].as_str() {
        Some(name) => squeezed(name),
        None if control["type"] == "number" => {
            match squeezed(control["label"].as_str().unwrap_or("")).as_str() {
                "rotation" => "angle".into(),
                "cornerradius" => "radius".into(),
                // A letter's own name; "Radius" or "Stroke" alone may be a
                // blur's or a brush's.
                name @ ("x" | "y" | "z" | "width" | "height" | "angle" | "opacity" | "volume"
                | "fadein" | "fadeout" | "speed" | "duration") => name.to_owned(),
                _ => return None,
            }
        }
        None => return None,
    };
    MARKS
        .iter()
        .find(|(n, _)| n.eq_ignore_ascii_case(&name))
        .map(|(_, mark)| mark.clone())
}
/// How a control stands on the panel's grid.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Standing {
    /// A mark in its well, two or three to a line.
    Marked,
    /// Its name over its well, two to a line.
    Named,
    /// The whole line.
    Wide,
}
fn standing(control: &Value) -> Standing {
    match control["type"].as_str().unwrap_or("") {
        "note" | "readout" | "button" | "text" => Standing::Wide,
        _ if mark(control).is_some() => Standing::Marked,
        _ => Standing::Named,
    }
}
/// The grid's lines, as the kit's `flow` lays `Values` out: a line never
/// mixes how its values stand, and four marks are two and two.
fn flow(stands: &[Standing]) -> Vec<std::ops::Range<usize>> {
    let (mut lines, mut from) = (vec![], 0);
    while from < stands.len() {
        let left = stands[from..].iter().take_while(|s| **s == stands[from]).count();
        let take = match stands[from] {
            Standing::Wide => 1,
            Standing::Marked if left != 2 && left != 4 => 3,
            _ => 2,
        };
        let to = from + take.min(left);
        lines.push(from..to);
        from = to;
    }
    lines
}

/// The control a gradient ramp's end edits: v1's `startColor` / `endColor`
/// (a colour control named so by its state key, parameter or label).
fn ramp_end(controls: &[Value], end: &str) -> Option<usize> {
    controls.iter().position(|c| {
        let name: String = [&c["stateKey"], &c["param"], &c["label"]]
            .into_iter()
            .find_map(Value::as_str)
            .unwrap_or("")
            .chars()
            .filter(char::is_ascii_alphanumeric)
            .collect();
        c["type"] == "color" && name.eq_ignore_ascii_case(end)
    })
}

fn render(
    v: &mut Controller,
    id: &str,
    def: &Value,
    rect: pm_shell::layout::Rect,
    window: &Window,
    cx: &mut Context<Controller>,
) -> AnyElement {
    use pm_shell::kit::ink;
    let t = v.host.borrow().tokens.clone();
    let (c, m, ty, tr) = (&t.colors, &t.metrics, &t.typography, &t.translucency);
    let build = v.panel_builds.get(id).cloned();
    let aurora = build
        .as_ref()
        .filter(|b| b.stage != panel_build::Stage::Ready || b.changed.elapsed().as_secs_f32() < 0.7)
        .map(|b| {
            let running = v.running();
            build_surface(v, id, b.clone(), rect, &t, running, window, cx)
        });
    let Some(controls) = def["controls"].as_array() else {
        let title = def["title"].as_str().unwrap_or("Controls");
        return pm_shell::view::empty_state(
            &t,
            &format!("{title} Can’t Be Shown"),
            "Its definition isn’t valid.",
        )
        .size_full()
        .into_any_element();
    };
    let primaries = controls
        .iter()
        .filter(|c| c["type"] == "button" && c["primary"] == true)
        .count();
    let mut body = div()
        .id(SharedString::from(format!("generated-{id}")))
        .flex()
        .flex_col()
        .relative()
        .rounded(px(t.radius.lg))
        .w_full()
        .h(px((rect.h - m.header).max(0.)))
        .overflow_y_scroll()
        .text_size(px(ty.body))
        .child(ground(&t, build.as_ref()))
        .children(aurora)
        .child(panel_title(def, &t).filter(dot_filter(build.as_ref(), None, &t)));
    if let Some(note) = def["note"].as_str().filter(|n| !n.is_empty()) {
        body = body.child(
            div()
                .px(px(m.inset))
                .pb(px(m.gap))
                .text_size(px(ty.label))
                .text_color(rgb(c.muted))
                .filter(dot_filter(build.as_ref(), None, &t))
                .child(note.to_owned()),
        );
    }
    // A fact's line: its name in the grid's first column, what it is in the
    // second.
    let row = |label: &str| {
        div()
            .flex()
            .items_center()
            .gap(px(t.space.md))
            .h(px(m.inspector_row))
            .px(px(m.inset))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .truncate()
                    .text_size(px(ty.label))
                    .text_color(rgb(c.secondary))
                    .child(label.to_owned()),
            )
    };
    // A value's place on the grid: its well, under its name unless a mark in
    // the well says it.
    let place = |label: &str, marked: bool, value: AnyElement| {
        div()
            .flex()
            .flex_col()
            .gap(px(t.space.hair))
            .py(px(t.space.xs))
            .when(!marked, |d| {
                d.child(
                    div()
                        .truncate()
                        .text_size(px(ty.label))
                        .text_color(rgb(c.secondary))
                        .child(label.to_owned()),
                )
            })
            .child(value)
    };
    let well = |eid: String, label: String, mark: Option<&FieldPrefix>, enabled: bool| {
        let over = ink(c.text, tr.selected);
        div()
            .id(SharedString::from(eid))
            .role(Role::Button)
            .aria_label(label.clone())
            .relative()
            .w_full()
            .h(px(m.field))
            .px(px(m.gap))
            .when_some(mark, |d, mark| {
                d.pl(px(m.field))
                    .child(mark.element(&t, false, window))
                    .tooltip(pm_shell::view::tooltip(&t, label))
            })
            .flex()
            .items_center()
            .gap(px(m.gap))
            .overflow_hidden()
            .well(&t, m.inner_radius)
            .when(enabled, |d| d.hover_style(move |s| s.bg(over)))
            .text_color(rgb(if enabled { c.text } else { c.muted }))
    };
    // A gradient's two colours as one ramp above their rows (v1's RampField);
    // each half opens its colour.
    if let (Some(start), Some(end)) = (
        ramp_end(controls, "startcolor"),
        ramp_end(controls, "endcolor"),
    ) && let (Ok(a), Ok(b)) = (
        value(v, def, &controls[start]),
        value(v, def, &controls[end]),
    ) {
        let colour =
            |x: &Value| crate::v4_compile::parse_hex(x.as_str().unwrap_or("")).unwrap_or(c.text);
        let (from, to) = (colour(&a), colour(&b));
        let half = |eid: &str, index: usize, text: Value| {
            let panel = id.to_owned();
            let text = shown(&text);
            div()
                .id(SharedString::from(format!("generated-{id}-{eid}")))
                .role(Role::Button)
                .aria_label(controls[index]["label"].as_str().unwrap_or("").to_owned())
                .flex_1()
                .h_full()
                .on_click(cx.listener(move |v, _, _, cx| {
                    v.generated_edit(panel.clone(), index, text.clone(), cx)
                }))
        };
        body = body.child(
            div()
                .px(px(m.inset))
                .pb(px(m.gap))
                .filter(dot_filter(build.as_ref(), Some(start), &t))
                .opacity(control_opacity(
                    build.as_ref(),
                    start,
                    t.accessibility.reduce_motion,
                ))
                .child(
                    div()
                        .flex()
                        .h(px(m.control))
                        .rounded(px(m.control_radius))
                        .border_1()
                        .border_color(ink(c.text, tr.edge))
                        .bg(linear_gradient(
                            90.,
                            linear_color_stop(rgb(from), 0.),
                            linear_color_stop(rgb(to), 1.),
                        ))
                        .child(half("ramp-start", start, a))
                        .child(half("ramp-end", end, b)),
                ),
        );
    }
    let chevron = |window: &Window| {
        pm_shell::symbol::symbol(
            "chevron.up.chevron.down",
            m.symbol_inline,
            pm_shell::symbol::Weight::Semibold,
            c.secondary,
            window,
        )
    };
    let mut places = vec![];
    let mut switches = vec![];
    for (index, control) in controls.iter().enumerate() {
        let kind = control["type"].as_str().unwrap_or("");
        let label = control["label"].as_str().unwrap_or("").to_owned();
        let panel = id.to_owned();
        let eid = format!("generated-{id}-{index}");
        let mark = mark(control);
        let mark = mark.as_ref();
        let element = match kind {
            "note" => div()
                .px(px(m.inset))
                .py(px(m.gap / 2.))
                .text_size(px(ty.label))
                .text_color(rgb(c.muted))
                .child(control["text"].as_str().unwrap_or(&label).to_owned()),
            "readout" => row(&label).child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .truncate()
                    .text_color(rgb(c.text))
                    .child(readout(v, control["source"].as_str().unwrap_or(""))),
            ),
            "button" => {
                let accent = control["primary"] == true && primaries == 1;
                div().px(px(m.inset)).py(px(m.gap / 2.)).child(
                    div()
                        .id(SharedString::from(eid))
                        .role(Role::Button)
                        .aria_label(label.clone())
                        .h(px(m.control))
                        .px(px(m.inset))
                        .flex()
                        .items_center()
                        .justify_center()
                        .map(|d| {
                            if accent {
                                return d.rounded(px(m.control_radius)).bg(rgb(c.accent));
                            }
                            let over = ink(c.text, tr.selected);
                            d.well(&t, m.control_radius).hover_style(move |s| s.bg(over))
                        })
                        .text_color(rgb(if accent { c.accent_text } else { c.text }))
                        .child(label)
                        .on_click(
                            cx.listener(move |v, _, _, cx| v.generated_press(&panel, index, cx)),
                        ),
                )
            }
            _ => match value(v, def, control) {
                // Its reason is the tooltip, so its name stays over it.
                Err(why) => place(
                    &label,
                    false,
                    well(eid, label.clone(), None, false)
                        .child("—")
                        .tooltip(pm_shell::view::tooltip(&t, why.to_owned()))
                        .into_any_element(),
                ),
                Ok(current) => place(&label, mark.is_some(), match kind {
                    // Off and On as two segments (v1's ToggleField): the
                    // state reads as a word. The kit's one segmented control
                    // (PM-409), the system's glass one; until the window can
                    // host it, its place stays empty.
                    "toggle" => {
                        let key = format!("{panel}#{index}");
                        let selected = json!(usize::from(current == true));
                        let options = vec![json!({"label": "Off"}), json!({"label": "On"})];
                        let switch = if let Some(s) = v.generated_switches.get(&key) {
                            Some(s.clone())
                        } else if pm_shell::text::available(window) {
                            let tokens = t.clone();
                            let (eid, label) = (eid.to_string(), label.to_string());
                            let switch = cx.new(|cx| {
                                let mut s = NativeControl::new(
                                    ControlSpec {
                                        kind: Kind::Segmented,
                                        label: &label,
                                        identifier: &eid,
                                        value: &selected,
                                        options: options.clone(),
                                        disabled: false,
                                        default: false,
                                        destructive: false,
                                        inline: false,
                                        quiet: false,
                                        pull: false,
                                        tint: None,
                                        symbol: None,
                                        glass: false,
                                        well: true,
                                    },
                                    &tokens,
                                    window,
                                    cx,
                                );
                                s.stretch();
                                s
                            });
                            let panel = panel.clone();
                            cx.subscribe(
                                &switch,
                                move |v: &mut Controller, _, value: &Value, cx| {
                                    v.generated_set(
                                        &panel,
                                        index,
                                        json!(value.as_u64() == Some(1)),
                                        cx,
                                    )
                                },
                            )
                            .detach();
                            v.generated_switches.insert(key.clone(), switch.clone());
                            Some(switch)
                        } else {
                            None
                        };
                        switches.push(key);
                        let place = div()
                            .id(SharedString::from(eid.clone()))
                            .w_full()
                            .h(px(m.field))
                            .flex()
                            .items_center();
                        match switch {
                            Some(switch) => {
                                switch.update(cx, |s, cx| s.update(&selected, &options, false, cx));
                                place.child(switch)
                            }
                            None => place,
                        }
                        .into_any_element()
                    }
                    "select" => {
                        let options: Vec<(Value, String)> = control["options"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .map(option_label)
                            .collect();
                        let text = options
                            .iter()
                            .find(|(v, _)| *v == current)
                            .map_or_else(|| shown(&current), |(_, l)| l.clone());
                        well(eid, label.clone(), mark, true)
                            .child(div().flex_1().min_w(px(0.)).truncate().child(text))
                            .child(chevron(window))
                            .on_click(cx.listener(move |v, e: &ClickEvent, _, _| {
                                v.generated_menu_layer =
                                    bound_layer(v, &control_at(v, &panel, index));
                                let entries: Vec<_> = options
                                    .iter()
                                    .enumerate()
                                    .map(|(o, (value, l))| {
                                        pm_shell::MenuEntry::item(
                                            l.clone(),
                                            format!("generatedPick:{o}:{index}:{panel}"),
                                        )
                                        .checked(*value == current)
                                    })
                                    .collect();
                                let at = e.position();
                                v.host.borrow().context_menu(
                                    &entries,
                                    f32::from(at.x),
                                    f32::from(at.y),
                                );
                            }))
                            .into_any_element()
                    }
                    "slider" => {
                        let current = v
                            .generated_slid(&panel, index)
                            .map_or(current, |at| json!(at));
                        let text = shown(&current);
                        let unit = control["unit"].as_str().unwrap_or("");
                        let (this, pulled) = (cx.entity(), control.clone());
                        let mine = {
                            let panel = panel.clone();
                            move |v: &Controller| {
                                v.generated_slide.as_ref().is_some_and(|s| {
                                    !s.released && s.panel == panel && s.index == index
                                })
                            }
                        };
                        let pressed = panel.clone();
                        pm_shell::kit::level(
                            &t,
                            well(eid, label.clone(), mark, true),
                            control_fraction(control, &current),
                            format!("{text}{unit}"),
                        )
                            .role(Role::Slider)
                            // The pull is followed anywhere in the window.
                            .child(
                                canvas(
                                    |_, _, _| (),
                                    move |bounds, _, window, _| {
                                        let (view, held) = (this.clone(), mine.clone());
                                        window.on_mouse_event(
                                            move |e: &MouseMoveEvent, phase, _, cx| {
                                                if phase != DispatchPhase::Capture {
                                                    return;
                                                }
                                                view.update(cx, |v, cx| {
                                                    if !held(v) {
                                                    } else if e.pressed_button
                                                        == Some(MouseButton::Left)
                                                    {
                                                        v.generated_slide_to(
                                                            &pulled,
                                                            bounds,
                                                            e.position.x,
                                                            cx,
                                                        );
                                                    } else {
                                                        v.generated_slide = None;
                                                        cx.notify();
                                                    }
                                                });
                                            },
                                        );
                                        window.on_mouse_event(
                                            move |e: &MouseUpEvent, phase, _, cx| {
                                                if phase == DispatchPhase::Capture
                                                    && e.button == MouseButton::Left
                                                {
                                                    this.update(cx, |v, cx| {
                                                        if mine(v) {
                                                            v.generated_slide_end(cx);
                                                        }
                                                    });
                                                }
                                            },
                                        );
                                    },
                                )
                                .absolute()
                                .top_0()
                                .left_0()
                                .size_full(),
                            )
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |v, e: &MouseDownEvent, _, _| {
                                    let bound = bound_layer(v, &control_at(v, &pressed, index));
                                    v.generated_slide = Some(Slide {
                                        panel: pressed.clone(),
                                        index,
                                        bound,
                                        from: e.position.x,
                                        value: None,
                                        released: false,
                                    });
                                }),
                            )
                            .on_click(cx.listener(move |v, _, _, cx| {
                                if v.generated_slide.take().is_some_and(|s| s.value.is_some()) {
                                    return;
                                }
                                v.generated_edit(panel.clone(), index, text.clone(), cx)
                            }))
                            .into_any_element()
                    }
                    "number" | "text" | "color" => {
                        let text = shown(&current);
                        let mut f = well(eid, label.clone(), mark, true);
                        if kind == "color"
                            && let Some(hex) = crate::v4_compile::parse_hex(&text)
                        {
                            f = f.child(
                                div()
                                    .flex_none()
                                    .size(px(m.field - 8.))
                                    .rounded(px(m.inner_radius / 2.))
                                    .border_1()
                                    .border_color(ink(c.text, tr.edge))
                                    .bg(rgb(hex)),
                            );
                        }
                        // Beside its mark, pixels go undrawn.
                        let unit = control["unit"]
                            .as_str()
                            .filter(|u| mark.is_none() || u.trim() != "px")
                            .unwrap_or("");
                        f.child(
                            div()
                                .relative()
                                .flex_1()
                                .min_w(px(0.))
                                .truncate()
                                .font_features(pm_shell::kit::tabular())
                                .child(format!("{text}{unit}")),
                        )
                        .on_click(cx.listener(move |v, _, _, cx| {
                            v.generated_edit(panel.clone(), index, text.clone(), cx)
                        }))
                        .into_any_element()
                    }
                    _ => well(eid, label.clone(), None, false)
                        .child(shown(&current))
                        .tooltip(pm_shell::view::tooltip(
                            &t,
                            "This control can’t be edited here yet.",
                        ))
                        .into_any_element(),
                }),
            },
        };
        places.push(
            div()
                .flex_1()
                .min_w(px(0.))
                .child(element)
                .filter(dot_filter(build.as_ref(), Some(index), &t))
                .opacity(control_opacity(
                    build.as_ref(),
                    index,
                    t.accessibility.reduce_motion,
                )),
        );
    }
    let own = format!("{id}#");
    v.generated_switches
        .retain(|key, _| !key.starts_with(&own) || switches.contains(key));
    let stands: Vec<Standing> = controls.iter().map(standing).collect();
    let mut places = places.into_iter();
    for line in flow(&stands) {
        // What takes the line brings its own insets; text is a value there.
        let own = stands[line.start] == Standing::Wide && controls[line.start]["type"] != "text";
        let alone = line.len() == 1
            && stands[line.start] != Standing::Wide
            && controls[line.start]["type"] != "slider";
        body = body.child(
            div()
                .flex_none()
                .flex()
                .items_start()
                .w_full()
                .gap(px(t.space.md))
                .when(!own, |d| d.px(px(m.inset)))
                .children(places.by_ref().take(line.len()))
                // Alone, it keeps the column the others have; a slider's
                // range takes the line.
                .when(alone, |d| d.child(div().flex_1())),
        );
    }
    body.into_any_element()
}

/// Control `index` of generated panel `panel`.
fn control_at(v: &Controller, panel: &str, index: usize) -> Value {
    section(v, panel).map_or(Value::Null, |(_, _, def)| def["controls"][index].clone())
}
/// `generatedPick:<option>:<control>:<panel>` from a select's menu.
pub fn pick(v: &mut Controller, command: &str, cx: &mut Context<Controller>) -> bool {
    let Some(rest) = command.strip_prefix("generatedPick:") else {
        return false;
    };
    let mut parts = rest.splitn(3, ':');
    let (Some(o), Some(i), Some(panel)) = (parts.next(), parts.next(), parts.next()) else {
        return true;
    };
    let (Ok(o), Ok(i)) = (o.parse::<usize>(), i.parse::<usize>()) else {
        return true;
    };
    if let Some((_, _, def)) = section(v, panel)
        && let Some(option) = def["controls"][i]["options"].get(o)
    {
        let value = option_label(option).0;
        let bound = v.generated_menu_layer.take();
        v.generated_set_on(panel, i, value, bound, cx);
    }
    true
}

#[cfg(test)]
mod tests {
    // Not a glob: gpui's own `test` attribute would shadow the standard one.
    use super::{Bind, bind, find_layer, layer_command, local_write, set_fill, workspace};
    use pm_kernel::{
        Call, Caller, HistoryCall, KernelActor, KernelConfig, KernelHandle, OpenSource, Request,
        SelectionCall, WorkspaceCall, WriteBody,
    };
    use serde_json::{Value, json};

    #[test]
    fn the_marks_are_the_kits() {
        use pm_shell::text::FieldPrefix;
        let kit = include_str!("../../../js/v4/src/components/index.ts");
        let marks = kit.split_once("export const MARKS = {").unwrap().1;
        let marks = marks.split_once("} as const").unwrap().0;
        let theirs: Vec<String> =
            marks.lines().map(|l| l.trim().to_owned()).filter(|l| !l.is_empty()).collect();
        let ours: Vec<String> = super::MARKS
            .iter()
            .map(|(name, mark)| match mark {
                FieldPrefix::Text(s) => format!(r#"{name}: {{ text: "{s}" }},"#),
                FieldPrefix::Symbol(s) => format!(r#"{name}: {{ symbol: "{s}" }},"#),
            })
            .collect();
        assert_eq!(ours, theirs);
    }

    #[test]
    fn a_pull_lands_on_the_sliders_step() {
        let slider = |min: f64, max: f64, step: Option<f64>| json!({"min": min, "max": max, "step": step});
        use super::slid;
        assert_eq!(slid(&slider(0., 100., None), 0.604), Some(60.));
        assert_eq!(slid(&slider(0., 1., None), 0.573), Some(0.57));
        assert_eq!(slid(&slider(-10., 10., Some(2.5)), 0.6), Some(2.5));
        // Past either end it stops there.
        assert_eq!(slid(&slider(5., 20., None), -3.), Some(5.));
        assert_eq!(slid(&slider(5., 20., None), 3.), Some(20.));
        // Without a range there is nothing to pull along.
        assert_eq!(slid(&json!({"min": 0.}), 0.5), None);
    }
    #[test]
    fn controls_stand_on_the_kits_grid() {
        use super::Standing::{Marked, Named, Wide};
        let c = |kind: &str, label: &str| json!({"type": kind, "label": label});
        for (control, stands) in [
            (c("number", "Rotation"), Marked),
            (c("number", "Fade In"), Marked),
            (c("number", "Amount"), Named),
            (json!({"type":"number","label":"Amount X","mark":"x"}), Marked),
            (json!({"type":"number","label":"Amount","mark":"no such"}), Named),
            // A glyph says a number's meaning, not a menu's.
            (c("select", "Speed"), Named),
            (c("toggle", "Opacity"), Named),
            (c("text", "Title"), Wide),
            (c("slider", "Strength"), Named),
        ] {
            assert_eq!(super::standing(&control), stands, "{control}");
        }
        let lines = |stands: &[super::Standing]| -> Vec<usize> {
            super::flow(stands).into_iter().map(|l| l.len()).collect()
        };
        assert_eq!(lines(&[Marked; 4]), [2, 2]);
        assert_eq!(lines(&[Marked; 5]), [3, 2]);
        assert_eq!(lines(&[Marked; 7]), [3, 2, 2]);
        assert_eq!(lines(&[Marked, Named, Named, Named, Wide, Wide]), [1, 2, 1, 1, 1]);
    }

    #[test]
    fn panel_build_publications_ignore_state_edits() {
        let mut builds = std::collections::HashMap::new();
        let before = json!({"custom":[]});
        let after =
            json!({"custom":[{"id":"new", "controls":[{"type":"slider"},{"type":"number"}]}]});
        super::publication(&mut builds, &before, &after);
        assert_eq!(builds["new"].pending.len(), 2);
        assert!(builds["new"].complete);
        let mut edited = after.clone();
        edited["custom"][0]["state"] = json!({"amount":5});
        super::publication(&mut builds, &after, &edited);
        assert_eq!(builds["new"].pending.len(), 2);
        super::publication(&mut builds, &after, &before);
        assert!(builds.is_empty());
    }

    const PROJECT: &str = "generated";
    fn open() -> (KernelActor, KernelHandle) {
        let actor = KernelActor::spawn(KernelConfig::default());
        let kernel = actor.handle();
        let project = pm_model::json::parse(&crate::v4_view_tests::project_json(2)).unwrap();
        kernel
            .open(PROJECT, OpenSource::Untitled(project))
            .wait()
            .unwrap()
            .unwrap();
        (actor, kernel)
    }
    fn call(kernel: &KernelHandle, call: impl Into<Call>) -> pm_kernel::Reply {
        kernel
            .call(PROJECT, Request::new(Caller::native(), call.into()))
            .wait()
            .unwrap()
            .unwrap()
            .reply
    }
    fn select(kernel: &KernelHandle, id: &str) {
        call(
            kernel,
            SelectionCall::Layers {
                ids: vec![id.into()],
                add: false,
            },
        );
    }
    fn opacity(kernel: &KernelHandle, id: &str) -> f64 {
        let p = kernel.published(PROJECT).unwrap();
        find_layer(&p, id, None).unwrap().1["p"]["opacity"]["v"]
            .as_f64()
            .unwrap()
    }
    fn set(kernel: &KernelHandle, id: String, value: f64) {
        let command = layer_command(id, "properties.opacity", &json!(value), 0.)
            .unwrap()
            .unwrap();
        call(
            kernel,
            Call::Transact {
                label: Some("Opacity".into()),
                expected_revision: None,
                body: WriteBody::Commands(vec![command]),
            },
        );
    }

    #[test]
    fn a_sheet_writes_the_layer_selected_when_it_opened() {
        let (_actor, kernel) = open();
        select(&kernel, "l0");
        // The sheet opens on l0 (`bound_layer`)...
        let p = kernel.published(PROJECT).unwrap();
        let bound = find_layer(&p, "$selection", None).map(|(id, _)| id);
        assert_eq!(bound.as_deref(), Some("l0"));
        // ...the person selects l1 while it's open, then presses Set.
        select(&kernel, "l1");
        let p = kernel.published(PROJECT).unwrap();
        let (id, _) = find_layer(&p, "$selection", bound.as_deref()).unwrap();
        set(&kernel, id, 40.);
        assert_eq!(
            (opacity(&kernel, "l0"), opacity(&kernel, "l1")),
            (40., 100.)
        );
        // A layer deleted meanwhile is not silently swapped for another.
        assert!(find_layer(&p, "$selection", Some("gone")).is_none());
    }

    #[test]
    fn local_state_is_tool_state_no_undo_step_as_v1() {
        let (_actor, kernel) = open();
        let mut record = workspace::preset("gradient").unwrap();
        record["custom"][0]["state"] = json!({});
        let model = |v: &Value| pm_model::json::parse(&v.to_string()).unwrap();
        let expected = kernel.published(PROJECT).unwrap().workspace.clone();
        call(
            &kernel,
            WorkspaceCall::Replace {
                expected,
                next: model(&record),
            },
        );
        set(&kernel, "l0".into(), 40.);
        let store = workspace::Store {
            records: vec![],
            current: None,
            default: None,
            project: Some(record.clone()),
            project_id: Some(PROJECT.into()),
            trashed: vec![],
        };
        // As the panel sends it for a window with a project.
        let workspace::Write::Active { before, after } =
            local_write(&store, &record, 0, "amount", json!(7))
        else {
            panic!("the project's own workspace is written in place");
        };
        call(
            &kernel,
            WorkspaceCall::Replace {
                expected: model(&before),
                next: model(&after),
            },
        );
        let state = |k: &KernelHandle| {
            let ws = &k.published(PROJECT).unwrap().workspace;
            serde_json::from_str::<Value>(&pm_model::json::to_canonical_string(ws)).unwrap()
                ["custom"][0]["state"]["amount"]
                .clone()
        };
        assert_eq!(state(&kernel), json!(7));
        // Undo undoes the document edit; the tool setting stays.
        call(&kernel, Call::History(HistoryCall::Undo));
        assert_eq!(opacity(&kernel, "l0"), 100.);
        assert_eq!(state(&kernel), json!(7));
    }

    #[test]
    fn controls_bind_as_v1_source_bindings() {
        let b = |c: Value| match bind(&c) {
            Bind::Fill(k) => format!("fill {k}"),
            Bind::Composition(k) => format!("comp {k}"),
            Bind::Layer { target, path } => format!("layer {target} {path}"),
            Bind::Local(k) => format!("local {k}"),
            Bind::None(_) => "none".into(),
        };
        let gradient = workspace::preset("gradient").unwrap()["custom"][0].clone();
        let kinds: Vec<_> = gradient["controls"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| b(c.clone()))
            .collect();
        assert_eq!(
            kinds,
            [
                "fill type",
                "fill startColor",
                "fill endColor",
                "fill angle",
                "fill midpoint"
            ]
        );
        assert_eq!(
            b(json!({"target": "composition", "path": "composition.fps"})),
            "comp fps"
        );
        assert_eq!(
            b(json!({"binding": {"target": "$selection", "path": "properties.opacity"}})),
            "layer $selection properties.opacity"
        );
        assert_eq!(b(json!({"stateKey": "amount"})), "local amount");
        assert_eq!(b(json!({"param": "Speed"})), "none");
    }

    #[test]
    fn a_stop_field_makes_a_two_stop_gradient_and_type_switches_it() {
        let solid = json!({"type": "solid", "stops": [{"color": "#112233", "position": 0}]});
        let f = set_fill(solid.clone(), "endColor", json!("#FFFFFF"));
        assert_eq!(f["type"], "linear");
        assert_eq!(f["stops"][0]["color"], "#112233");
        assert_eq!(f["stops"][1], json!({"color": "#FFFFFF", "position": 100}));
        let f = set_fill(f, "midpoint", json!(40));
        assert_eq!(f["stops"][1]["position"], 40);
        assert_eq!(
            set_fill(f.clone(), "type", json!("radial"))["type"],
            "radial"
        );
        assert_eq!(set_fill(f, "type", json!("bogus"))["type"], "solid");
    }
}

#[cfg(test)]
mod panel_build_capture {
    use super::{build_frame, control_opacity, panel_build, panel_title};
    use gpui::{
        AppContext, HeadlessAppContext, InteractiveElement, IntoElement, ParentElement, Render, Styled, px, size,
    };
    use pm_design::{Accessibility, Scheme, Tokens};
    use pm_shell::kit::Recipes as _;
    use serde_json::json;
    use std::sync::Arc;

    struct Frame {
        state: panel_build::State,
        tokens: Tokens,
        age: f32,
        elapsed: f32,
        definition: serde_json::Value,
    }
    impl Render for Frame {
        fn render(
            &mut self,
            _: &mut gpui::Window,
            _: &mut gpui::Context<Self>,
        ) -> impl IntoElement {
            let mut body = gpui::div()
                .relative()
                .opacity(if self.state.stage == panel_build::Stage::Erase {
                    1. - panel_build::fade(self.elapsed, 0.36)
                } else {
                    1.
                })
                .w(px(300.))
                .h(px(260.))
                .flex()
                .flex_col()
                .overflow_hidden()
                .rounded(px(self.tokens.radius.lg))
                .child(super::ground(&self.tokens, Some(&self.state)))
                .font_family(pm_design::TEXT_FONT);
            let rect = pm_shell::layout::Rect {
                x: 0.,
                y: 0.,
                w: 300.,
                h: 260. + self.tokens.metrics.header,
            };
            body = body.child(build_frame(
                &self.state,
                rect,
                &self.tokens,
                false,
                self.age,
                self.elapsed,
            ));
            body = body.child(
                panel_title(&self.definition, &self.tokens).filter(super::dot_filter(
                    Some(&self.state),
                    None,
                    &self.tokens,
                )),
            );
            for (index, control) in self.definition["controls"]
                .as_array()
                .unwrap()
                .iter()
                .enumerate()
            {
                body = body.child(
                    pm_shell::kit::level(
                        &self.tokens,
                        gpui::div()
                            .id(index)
                            .relative()
                            .flex()
                            .items_center()
                            .h(px(self.tokens.metrics.field))
                            .px(px(self.tokens.metrics.gap))
                            .well(&self.tokens, self.tokens.metrics.inner_radius),
                        super::control_fraction(control, &control["def"]),
                        super::shown(&control["def"]),
                    )
                        .filter(super::dot_filter(
                            Some(&self.state),
                            Some(index),
                            &self.tokens,
                        ))
                        .opacity(control_opacity(
                            Some(&self.state),
                            index,
                            self.tokens.accessibility.reduce_motion,
                        )),
                );
            }
            let body = body.opacity(if self.state.stage == panel_build::Stage::Erase {
                1. - panel_build::fade(self.elapsed, 0.24)
            } else {
                1.
            });
            gpui::div()
                .size_full()
                .p(px(16.))
                .bg(gpui::rgb(if self.tokens.scheme == Scheme::Light {
                    0xececec
                } else {
                    0x151515
                }))
                .child(body)
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "writes PNGs; set PM_PANEL_CAPTURE"]
    fn capture_panel_build_key_frames() {
        let dir = std::env::var("PM_PANEL_CAPTURE").expect("PM_PANEL_CAPTURE");
        std::fs::create_dir_all(&dir).unwrap();
        let mut cases = Vec::new();
        for scheme in [Scheme::Dark, Scheme::Light] {
            for (label, stage, row, elapsed) in [
                ("opening", panel_build::Stage::Wake, 0, 0.12),
                ("field", panel_build::Stage::Sketch, 0, 0.42),
                ("coarse", panel_build::Stage::Ink, 0, 0.35),
                ("fine", panel_build::Stage::Ink, 1, 0.82),
                ("waiting", panel_build::Stage::Rest, 4, 2.),
                ("resolving", panel_build::Stage::Ready, 4, 0.35),
                ("ready", panel_build::Stage::Ready, 4, 0.8),
                ("cancel", panel_build::Stage::Erase, 4, 0.12),
            ] {
                cases.push((
                    format!("{:?}-{label}", scheme),
                    stage,
                    row,
                    elapsed,
                    scheme,
                    false,
                ));
            }
        }
        for frame in 0..=90 {
            let time = frame as f32 / 15.;
            let (stage, row, elapsed) = if time < 0.48 {
                (panel_build::Stage::Wake, 0, time)
            } else if time < 4.98 {
                let p = (time - 0.48) / 0.9;
                (
                    panel_build::Stage::Ink,
                    (p as usize).min(4),
                    (p.fract() * 0.9),
                )
            } else {
                (panel_build::Stage::Ready, 4, time - 4.98)
            };
            cases.push((
                format!("frame-{frame:03}"),
                stage,
                row,
                elapsed,
                Scheme::Dark,
                false,
            ));
        }
        cases.push((
            "reduced-motion".into(),
            panel_build::Stage::Ink,
            1,
            0.2,
            Scheme::Dark,
            true,
        ));
        for (name, stage, row, elapsed, scheme, reduced) in cases {
            if std::env::var_os("PM_PANEL_CAPTURE_READY_ONLY").is_some()
                && stage != panel_build::Stage::Ready
            {
                continue;
            }
            objc2::rc::autoreleasepool(|_| {
                let mut cx = HeadlessAppContext::with_platform(
                    Arc::new(
                        gpui_parley::ParleyTextSystem::new(gpui_parley::SystemFonts::Load)
                            .with_automatic_optical_sizing(),
                    ),
                    Arc::new(()),
                    || {
                        Some(Box::new(
                            gpui_apple::metal_renderer::MetalHeadlessRenderer::new(),
                        ))
                    },
                );
                let mut state = panel_build::State::default();
                state.explicit = true;
                state.planned.extend(0..5);
                state.pending.push_back(0);
                state.changed -= std::time::Duration::from_millis(241);
                state.tick();
                assert_eq!(state.stage, panel_build::Stage::Ink);
                state.stage = stage;
                state.row = row;
                state.changed =
                    std::time::Instant::now() - std::time::Duration::from_secs_f32(elapsed);
                state.pending = ((row + 1)..5).collect();
                let count =
                    if matches!(stage, panel_build::Stage::Ready | panel_build::Stage::Erase) {
                        5
                    } else if stage == panel_build::Stage::Rest {
                        row + 1
                    } else {
                        row
                    };
                for index in 0..count {
                    state.committed.insert(
                        index,
                        std::time::Instant::now() - std::time::Duration::from_secs(2),
                    );
                }
                if stage == panel_build::Stage::Ink {
                    state.committed.insert(
                        row,
                        std::time::Instant::now() - std::time::Duration::from_secs_f32(elapsed),
                    );
                }
                state.sampled_at = Some(std::time::Instant::now());
                let definition = json!({"title":"Colour grade","controls":[
                    {"type":"slider","label":"Exposure","def":0.35,"min":-1,"max":1},
                    {"type":"slider","label":"Contrast","def":12,"min":0,"max":30},
                    {"type":"slider","label":"Saturation","def":108,"min":0,"max":135},
                    {"type":"slider","label":"Warmth","def":5600,"min":2000,"max":8000},
                    {"type":"slider","label":"Tint","def":-4,"min":-10,"max":20}]});
                let tokens = Tokens::new(
                    scheme,
                    Accessibility {
                        reduce_motion: reduced,
                        ..Default::default()
                    },
                );
                let window = cx
                    .open_window(size(px(332.), px(292.)), |_, cx| {
                        cx.new(|_| Frame {
                            state,
                            tokens,
                            age: name
                                .strip_prefix("frame-")
                                .and_then(|n| n.parse::<f32>().ok())
                                .map_or(
                                    if stage == panel_build::Stage::Wake {
                                        elapsed
                                    } else {
                                        1.
                                    },
                                    |n| n / 15.,
                                ),
                            elapsed,
                            definition,
                        })
                    })
                    .unwrap();
                for _ in 0..4 {
                    cx.run_until_parked();
                }
                cx.update_window(window.into(), |_, window, cx| {
                    window.refresh();
                    window.draw(cx).clear(cx);
                })
                .unwrap();
                cx.run_until_parked();
                let image = cx.capture_screenshot(window.into()).unwrap();
                assert_eq!(image.width(), 664, "capture must be 2x");
                assert_eq!(image.height(), 584);
                assert!(
                    image
                        .pixels()
                        .any(|p| p.0[0] != 0 || p.0[1] != 0 || p.0[2] != 0),
                    "empty {name}"
                );
                image.save(format!("{dir}/{name}.png")).unwrap();
                println!("CAPTURE {dir}/{name}.png");
            });
        }
    }
}

/// A pre-authoring slot; the target can be either a generated or compat panel.
#[derive(Clone)]
pub(crate) struct AgentBuild {
    pub title: String,
    pub planned: Vec<Value>,
    pub target: Option<String>,
    pub finishing: bool,
    pub owner: Option<String>,
    pub snapshot: Option<(usize, std::sync::Arc<RenderImage>)>,
    pub snapshot_key: Option<usize>,
    pub agent_run: Option<String>,
}

pub(crate) fn agent_slot(
    v: &mut Controller,
    id: &str,
    rect: pm_shell::layout::Rect,
    window: &mut Window,
    cx: &mut Context<Controller>,
) -> Option<AnyElement> {
    let build = v.agent_panel_builds.get(id)?.clone();
    let mut content = None;
    let mut native_tree = false;
    #[cfg(target_os = "macos")]
    let mut web_capture = None;
    #[cfg(not(target_os = "macos"))]
    let mut web_capture = None::<(pm_shell::layout::Rect, std::sync::Arc<RenderImage>)>;
    if let Some(target) = &build.target {
        content = v.extension_panel(target, rect, cx);
        if content.is_none() {
            content = v.builtin_panel(target, rect, window, cx);
            native_tree = content.is_some();
        }
        let rendered = if v.extensions.owns_panel(target) {
            v.extension_build_rendered(target)
        } else if content.is_some() {
            v.builtins
                .views
                .get(target)
                .is_some_and(|view| view.read(cx).panel_build_rendered(cx))
        } else {
            section(v, target).is_some()
        };
        let rendered = if v.extensions.owns_panel(target) {
            if let Some(page) = v.extensions.page_of(target) {
                let state = v.panel_builds.get(id).cloned().unwrap_or_default();
                let resolve = state.resolve(state.now());
                let ready = (state.stage == panel_build::Stage::Ready).then_some(resolve);
                let captured = build.snapshot.is_some();
                let (_, live) = pm_design::dots::snapshot_visibility(captured, ready);
                let revision = state.committed.values().max().map_or(0, |at| {
                    at.saturating_duration_since(state.started).as_nanos() as u64
                });
                let mut capture_done = true;
                if resolve >= 1. {
                    page.borrow_mut().finish_panel_build(target);
                } else {
                    #[cfg(not(target_os = "macos"))]
                    let done = page.borrow().panel_capture_ready(target, Default::default());
                    #[cfg(not(target_os = "macos"))]
                    let _ = (revision, live, &mut web_capture);
                    #[cfg(target_os = "macos")]
                    let (done, image) = page
                        .borrow_mut()
                        .panel_build_snapshot(target, revision, live);
                    capture_done = done;
                    #[cfg(target_os = "macos")]
                    if done && image.is_none() {
                        v.agent_panel_builds.get_mut(id).unwrap().snapshot = None;
                    }
                    #[cfg(target_os = "macos")]
                    if let Some((source, image)) = image {
                        let key = (&*image as *const objc2_app_kit::NSImage) as usize;
                        let cached = v.agent_panel_builds.get_mut(id).unwrap();
                        if cached.snapshot_key != Some(key) {
                            cached.snapshot_key = Some(key);
                            cached.snapshot = pm_shell::native_control::snapshot_image_on_ground(
                                &image,
                                v.host.borrow().tokens.colors.panel,
                            )
                            .map(|image| (key, image));
                        }
                        web_capture = cached
                            .snapshot
                            .as_ref()
                            .map(|(_, image)| (source, image.clone()));
                    }
                    content = None;
                    if !done && web_capture.is_none() {
                        let tokens = v.host.borrow().tokens.clone();
                        let running = v.running();
                        return Some(
                            div()
                                .relative()
                                .size_full()
                                .child(build_surface(
                                    v,
                                    id,
                                    state,
                                    rect,
                                    &tokens,
                                    running,
                                    window,
                                    cx,
                                ))
                                .into_any_element(),
                        );
                    }
                }
                rendered && capture_done
            } else {
                rendered
            }
        } else {
            rendered
        };
        if build.finishing {
            if let Some(state) = v.panel_builds.get_mut(id) {
                state.complete = rendered;
            }
        }
    }
    let state = v.panel_builds.get_mut(id)?;
    state.tick();
    let state = state.clone();
    if content.is_none()
        && let Some(target) = &build.target
        && let Some((_, _, def)) = section(v, target)
    {
        v.panel_builds.insert(target.clone(), state.clone());
        content = Some(render(v, target, &def, rect, window, cx));
        if state.stage != panel_build::Stage::Erase {
            return content;
        }
    }
    if state.stage == panel_build::Stage::Ready && state.changed.elapsed().as_secs_f32() >= 0.7 {
        return content;
    }
    let tokens = v.host.borrow().tokens.clone();
    let running = v.running();
    let overlay = build_surface(v, id, state.clone(), rect, &tokens, running, window, cx);
    let root_alpha = if state.stage == panel_build::Stage::Erase {
        1. - panel_build::fade(state.changed.elapsed().as_secs_f32(), 0.36)
    } else {
        1.
    };
    let mut body = div()
        .relative()
        .size_full()
        .overflow_hidden()
        .opacity(root_alpha)
        .child(ground(&tokens, Some(&state)))
        .child(overlay);
    if let Some((source, image)) = web_capture {
        body = body.child(
            div()
                .absolute()
                .inset_0()
                .overflow_hidden()
                .filter(dot_filter(Some(&state), None, &tokens))
                .child(img(image).w(px(source.w as f32)).h(px(source.h as f32))),
        );
    } else if let Some(content) = content {
        body = body.child(div().size_full().child(content).filter(if native_tree {
            vec![]
        } else {
            dot_filter(Some(&state), None, &tokens)
        }));
    } else if build.target.is_none() {
        body = body.child(
            div()
                .h(px(BUILD_HEADER))
                .px(px(tokens.metrics.inset))
                .filter(dot_filter(Some(&state), None, &tokens))
                .child(build.title.clone()),
        );
        for (row, control) in build.planned.iter().enumerate() {
            body = body.child(
                div()
                    .h(px(BUILD_ROW))
                    .px(px(tokens.metrics.inset))
                    .opacity(control_opacity(
                        Some(&state),
                        row,
                        tokens.accessibility.reduce_motion,
                    ))
                    .filter(dot_filter(Some(&state), Some(row), &tokens))
                    .child(control["label"].as_str().unwrap_or_default().to_owned()),
            );
        }
    }
    Some(body.into_any_element())
}

/// Extension realms publish a subtree atomically; sample that same subtree.
pub(crate) fn extension_build(
    v: &mut Controller,
    id: &str,
    content: AnyElement,
    rect: pm_shell::layout::Rect,
    window: &Window,
    cx: &mut Context<Controller>,
) -> AnyElement {
    if !v.extensions.surfaces.contains_key(id) {
        return content;
    }
    let t = v.host.borrow().tokens.clone();
    let Some(state) = v.panel_builds.get_mut(id) else {
        return content;
    };
    state.tick();
    let state = state.clone();
    if state.stage == panel_build::Stage::Ready && state.changed.elapsed().as_secs_f32() >= 0.7 {
        return content;
    }
    let running = v.running();
    let field = build_surface(v, id, state.clone(), rect, &t, running, window, cx);
    div()
        .relative()
        .size_full()
        .child(field)
        .child(div().size_full().child(content).opacity(control_opacity(
            Some(&state),
            0,
            t.accessibility.reduce_motion,
        )))
        .into_any_element()
}

// Pure lifecycle decisions, shared by the bridge and the controller sweep.
pub(crate) fn slot_authorized(owner: Option<&str>, caller: Option<&str>, live: bool) -> bool {
    owner.is_some() && owner == caller && live
}
impl AgentBuild {
    pub(crate) fn live(&self) -> bool {
        self.owner.as_deref().is_some_and(pm_mcp::panel_lease::live)
            && self
                .agent_run
                .as_deref()
                .is_none_or(pm_agents::launch::grants::run_live)
    }
}
/// What to say when the slot of `build` closes before its panel was ready:
/// it formed on screen, so it doesn't go without a word. None when the panel
/// itself is there (published, only never handed over to its slot).
fn unfinished(build: &AgentBuild, panels: &[(String, String)]) -> Option<String> {
    let there = build.target.is_some() || panels.iter().any(|(_, title)| *title == build.title);
    (!there).then(|| {
        format!("The agent stopped before finishing “{}”, so its panel was closed.", build.title)
    })
}
impl Controller {
    /// An agent's panel slot closing unfinished: cancelled, failed, or its
    /// run ended.
    pub(crate) fn close_unfinished_build(&mut self, id: &str, cx: &mut Context<Self>) {
        let said = self
            .agent_panel_builds
            .get(id)
            .and_then(|build| unfinished(build, &self.extensions.contributed));
        self.forget_agent_build(id);
        if let Some(message) = said {
            crate::v4_native::announce(&self.host.borrow().window, &message);
            self.action_toast =
                Some(cx.new(|cx| crate::action_toast::ToastView::notice(None, message, cx)));
        }
    }
    pub(crate) fn forget_agent_build(&mut self, id: &str) {
        if let Some(build) = self.agent_panel_builds.remove(id) {
            if let Some(target) = build.target {
                if let Some(page) = self.extensions.page_of(&target) {
                    page.borrow_mut().finish_panel_build(&target);
                }
                self.panel_builds.remove(&target);
                self.panel_build_views.remove(&target);
            }
        }
        self.panel_builds.remove(id);
        self.panel_build_views.remove(id);
    }
}
pub(crate) fn sweep_agent_builds(v: &mut Controller, cx: &mut Context<Controller>) -> bool {
    for id in expired_slots(&v.agent_panel_builds) {
        if let Some(shell) = v.shell.clone().and_then(|s| s.upgrade()) {
            shell.update(cx, |e, cx| {
                e.release_agent_panel(&id);
                cx.notify();
            });
        }
        v.close_unfinished_build(&id, cx);
        cx.notify();
    }
    let running = !v.agent_panel_builds.is_empty();
    v.agent_panel_sweep = running;
    running
}
fn expired_slots(builds: &std::collections::HashMap<String, AgentBuild>) -> Vec<String> {
    builds
        .iter()
        .filter(|(_, b)| !b.live())
        .map(|(id, _)| id.clone())
        .collect()
}
#[cfg(test)]
mod slot_regression_tests {
    use super::*;
    #[::core::prelude::v1::test]
    fn p1_build_requires_same_live_session_at_mutation_and_handoff() {
        assert!(slot_authorized(Some("a"), Some("a"), true));
        assert!(!slot_authorized(Some("a"), Some("b"), true));
        assert!(!slot_authorized(Some("a"), Some("a"), false));
        assert!(!slot_authorized(None, None, true));
    }
    #[::core::prelude::v1::test]
    fn a_panel_closed_before_it_was_ready_is_named_to_the_person() {
        let mut build = AgentBuild {
            title: "Shot List".into(),
            planned: vec![],
            target: None,
            finishing: false,
            owner: None,
            agent_run: None,
            snapshot: None,
            snapshot_key: None,
        };
        let other = [("notes".to_owned(), "Notes".to_owned())];
        let said = unfinished(&build, &other).unwrap();
        assert_eq!(said, "The agent stopped before finishing “Shot List”, so its panel was closed.");
        // Published but never handed over: its panel is there.
        assert_eq!(unfinished(&build, &[("shots".into(), "Shot List".into())]), None);
        build.target = Some("shots".into());
        assert_eq!(unfinished(&build, &other), None);
    }
    #[::core::prelude::v1::test]
    fn p3_hidden_builds_expire_without_rendering_panel_body() {
        let mut builds = std::collections::HashMap::new();
        builds.insert(
            "hidden".into(),
            AgentBuild {
                title: "Hidden".into(),
                planned: vec![],
                target: None,
                finishing: false,
                owner: Some("retired-session".into()),
                agent_run: None,
                snapshot: None,
                snapshot_key: None,
            },
        );
        assert_eq!(expired_slots(&builds), vec!["hidden"]);
        let lease = pm_mcp::panel_lease::Lease::new();
        builds.get_mut("hidden").unwrap().owner = Some(lease.id().into());
        assert!(expired_slots(&builds).is_empty());
        builds.get_mut("hidden").unwrap().agent_run = Some("retired-agent-run".into());
        assert_eq!(expired_slots(&builds), vec!["hidden"]);
        builds.get_mut("hidden").unwrap().agent_run = None;
        drop(lease);
        assert_eq!(expired_slots(&builds), vec!["hidden"]);
    }
}
