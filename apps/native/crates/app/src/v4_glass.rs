//! A panel's glass status pill: a node whose `metadata.glassPill` asks for the
//! system's Liquid Glass capsule (`pm_shell::glass_bar`) in its place. The
//! node's own children are its flat drawing, shown where the capsule can't be
//! (no AppKit window, Reduce Transparency); its `metadata.glassItem`
//! descendants are the capsule's buttons, and a press on one is a click on
//! that node. The Agent panel's turn status is the one consumer.
use super::SurfaceView;
use gpui::{prelude::*, *};
use pm_shell::glass_bar::{GlassBar, Item, Lead, MARGIN};
use pm_surface::{Id, Node, Surface, events::EventDetail};
use serde_json::Value;

/// The widest a pill's text stands before it fades out.
const ROOM: f64 = 300.;

/// One capsule button: its title and symbol (either may be empty) and its
/// node's label.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct ItemSpec {
    pub title: String,
    pub symbol: String,
    pub label: String,
}
/// What a `glassPill` node asks for.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Spec {
    pub label: String,
    pub detail: String,
    /// `"warning"`: the label and its lead in the warning ink.
    pub tone: Option<String>,
    pub lead: Lead,
    pub stacked: bool,
    pub items: Vec<(Id, ItemSpec)>,
}
pub(super) struct Pill {
    bar: Entity<GlassBar>,
    _pressed: Subscription,
    shape: Vec<ItemSpec>,
    items: Vec<Id>,
}

fn text(value: &Value, key: &str) -> String {
    value.get(key).and_then(Value::as_str).unwrap_or_default().to_owned()
}
fn metadata<'a>(node: &'a Node, key: &str) -> Option<&'a Value> {
    node.props.get("metadata")?.get(key).filter(|v| v.is_object())
}
/// The pill `node` asks for, with its buttons in tree order.
pub(super) fn spec(surface: &Surface, node: &Node) -> Option<Spec> {
    let pill = metadata(node, "glassPill")?;
    let mut items = vec![];
    let mut stack: Vec<Id> = node.children.iter().rev().copied().collect();
    while let Some(id) = stack.pop() {
        let Some(child) = surface.node(id) else { continue };
        if let Some(item) = metadata(child, "glassItem") {
            items.push((
                id,
                ItemSpec {
                    title: text(item, "title"),
                    symbol: text(item, "symbol"),
                    label: child.props.get("label").and_then(Value::as_str).unwrap_or_default().to_owned(),
                },
            ));
            continue;
        }
        stack.extend(child.children.iter().rev().copied());
    }
    let lead = match pill.get("lead").and_then(Value::as_str) {
        None | Some("") => Lead::None,
        Some("spinner") => Lead::Spinner,
        Some(symbol) => Lead::Symbol(symbol.to_owned()),
    };
    Some(Spec {
        label: text(pill, "label"),
        detail: text(pill, "detail"),
        tone: pill.get("tone").and_then(Value::as_str).map(str::to_owned),
        lead,
        stacked: pill.get("stacked") == Some(&Value::Bool(true)),
        items,
    })
}

impl SurfaceView {
    /// Whether this window draws pills in glass: an AppKit window, with
    /// transparency not reduced (the node's flat drawing stands in).
    pub(super) fn glass_pills_shown(&self, window: &Window) -> bool {
        self.appkit
            && pm_shell::text::available(window)
            && !self.table.tokens.accessibility.reduce_transparency
    }
    /// Raises (or updates) node `id`'s capsule; a change of its buttons
    /// raises a new one.
    pub(super) fn mount_glass_pill(
        &mut self,
        id: Id,
        spec: Spec,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let shape: Vec<ItemSpec> = spec.items.iter().map(|(_, i)| i.clone()).collect();
        if self.glass_pills.get(&id).is_none_or(|p| p.shape != shape) {
            let tokens = self.table.tokens.clone();
            let identifier = format!("v4.{}.glass-pill", self.publication.panel);
            let bar = cx.new(|cx| {
                let items: Vec<Item<'_>> = shape
                    .iter()
                    .map(|i| match (i.title.is_empty(), i.symbol.is_empty()) {
                        (false, false) => Item::Titled(&i.symbol, &i.title),
                        (true, false) => Item::Symbol(&i.symbol, &i.label),
                        _ => Item::Text(&i.title),
                    })
                    .collect();
                let mut bar = GlassBar::new("", &items, &identifier, &tokens, window, cx);
                bar.set_text_room(ROOM);
                bar
            });
            let pressed = cx.subscribe(&bar, move |v: &mut Self, _, index: &usize, cx| {
                let target = v.glass_pills.get(&id).and_then(|p| p.items.get(*index).copied());
                if let Some(target) = target {
                    v.send(target, "click", EventDetail::default(), cx);
                }
            });
            self.glass_pills.insert(
                id,
                Pill { bar, _pressed: pressed, shape, items: vec![] },
            );
        }
        let warning = self.table.tokens.colors.warning;
        let Some(pill) = self.glass_pills.get_mut(&id) else { return };
        pill.items = spec.items.iter().map(|(id, _)| *id).collect();
        let tone = (spec.tone.as_deref() == Some("warning")).then_some(warning);
        pill.bar.update(cx, |b, cx| {
            b.set_status(spec.lead, tone, spec.stacked);
            b.set_lines(&spec.label, &spec.detail, None);
            cx.notify();
        });
    }
    /// Node `id`'s capsule in its place: the slot's margin hangs outside the
    /// node, so the capsule's edge stands where the flat drawing's would.
    pub(super) fn glass_pill_element(&self, id: Id, cx: &App) -> Option<AnyElement> {
        let pill = self.glass_pills.get(&id)?;
        let (w, h) = pill.bar.read(cx).size();
        let margin = MARGIN as f32;
        Some(
            div()
                .id(("v4-glass-pill", id))
                .flex_none()
                .relative()
                .w(px(w - 2. * margin))
                .h(px(h - 2. * margin))
                .occlude()
                .child(
                    div()
                        .absolute()
                        .left(px(-margin))
                        .top(px(-margin))
                        .child(pill.bar.clone()),
                )
                .into_any_element(),
        )
    }
    /// Stages every capsule where it last stood (a cached paint replayed).
    pub(super) fn keep_glass_pills(&self, cx: &App) {
        for pill in self.glass_pills.values() {
            pill.bar.read(cx).keep();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Lead, Surface, spec};

    fn surface(commit: &str) -> Surface {
        let mut s = Surface::default();
        s.apply_json(commit).unwrap();
        s
    }

    #[test]
    fn a_pill_node_names_its_lines_lead_tone_and_buttons_in_tree_order() {
        let s = surface(r#"{"baseRevision": 0, "ops": [
            {"op": "create", "id": 1, "type": "div"},
            {"op": "setProps", "id": 1, "patch": {"metadata": {"glassPill": {
                "label": "No reply from ChatGPT for 32s",
                "detail": "Your edits so far are safe.",
                "tone": "warning", "lead": "clock", "stacked": true}}}},
            {"op": "create", "id": 2, "type": "div"},
            {"op": "create", "id": 3, "type": "button"},
            {"op": "setProps", "id": 3, "patch": {"label": "Keep waiting",
                "metadata": {"glassItem": {"title": "Keep Waiting"}}}},
            {"op": "create", "id": 4, "type": "button"},
            {"op": "setProps", "id": 4, "patch": {"label": "Restart the turn",
                "metadata": {"glassItem": {"title": "Restart Turn", "symbol": "arrow.clockwise"}}}},
            {"op": "insertBefore", "parent": 2, "id": 3, "before": null},
            {"op": "insertBefore", "parent": 1, "id": 2, "before": null},
            {"op": "insertBefore", "parent": 1, "id": 4, "before": null},
            {"op": "insertBefore", "parent": 0, "id": 1, "before": null}
        ]}"#);
        let spec = spec(&s, s.node(1).unwrap()).unwrap();
        assert_eq!(spec.label, "No reply from ChatGPT for 32s");
        assert_eq!(spec.detail, "Your edits so far are safe.");
        assert_eq!(spec.tone.as_deref(), Some("warning"));
        assert_eq!(spec.lead, Lead::Symbol("clock".into()));
        assert!(spec.stacked);
        let items: Vec<(u64, &str, &str)> = spec
            .items
            .iter()
            .map(|(id, i)| (*id, i.title.as_str(), i.symbol.as_str()))
            .collect();
        assert_eq!(items, [(3, "Keep Waiting", ""), (4, "Restart Turn", "arrow.clockwise")]);
    }

    #[test]
    fn a_working_pill_leads_with_the_spinner_and_a_plain_node_is_no_pill() {
        let s = surface(r#"{"baseRevision": 0, "ops": [
            {"op": "create", "id": 1, "type": "div"},
            {"op": "setProps", "id": 1, "patch": {"metadata": {"glassPill": {
                "label": "Working · 34s", "lead": "spinner"}}}},
            {"op": "create", "id": 2, "type": "div"},
            {"op": "setProps", "id": 2, "patch": {"metadata": {"hoverGroup": true}}},
            {"op": "insertBefore", "parent": 0, "id": 1, "before": null},
            {"op": "insertBefore", "parent": 0, "id": 2, "before": null}
        ]}"#);
        let pill = spec(&s, s.node(1).unwrap()).unwrap();
        assert_eq!((pill.label.as_str(), pill.lead, pill.stacked), ("Working · 34s", Lead::Spinner, false));
        assert!(pill.items.is_empty() && pill.detail.is_empty() && pill.tone.is_none());
        assert!(spec(&s, s.node(2).unwrap()).is_none());
    }
}
