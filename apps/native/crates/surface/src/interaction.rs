//! Native event planning never calls JS; declared defaults are decided before enqueue.
use crate::{Id, Surface};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Delivery {
    pub id: Id,
    pub capture: bool,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EventPlan {
    pub revision: u64,
    pub target: Id,
    pub prevent_default: bool,
    pub deliveries: Vec<Delivery>,
    /// The `id` prop the host saw on the target. An activation whose target
    /// still carries it reaches it even if a render lands first (a row that
    /// restyles on hover is the same row).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub semantic: Option<String>,
}
#[derive(Clone, Debug, Default)]
pub struct Interaction {
    pub focused: Option<Id>,
}
impl Interaction {
    /// Call after an accepted commit; rejected commits do not alter focus.
    pub fn reconcile(&mut self, surface: &Surface) {
        if self.focused.is_some_and(|id| surface.node(id).is_none()) {
            self.focused = None;
        }
    }
    pub fn plan(
        &self,
        surface: &Surface,
        hit: Id,
        _pointer: Option<u64>,
        event: &str,
        key: Option<&str>,
    ) -> Result<EventPlan, String> {
        let target = hit;
        let path = path(surface, target)?;
        let mut deliveries = vec![];
        let mut prevent_default = false;
        for id in path.iter().rev() {
            if let Some(flags) = surface.node(*id).unwrap().listeners.get(event) {
                let key_matches =
                    flags.keys.is_empty() || key.is_some_and(|k| flags.keys.iter().any(|v| v == k));
                prevent_default |= flags.prevent_default && key_matches;
                if flags.capture {
                    deliveries.push(Delivery {
                        id: *id,
                        capture: true,
                    });
                }
            }
        }
        for id in &path {
            if surface
                .node(*id)
                .unwrap()
                .listeners
                .get(event)
                .is_some_and(|f| f.bubble)
            {
                deliveries.push(Delivery {
                    id: *id,
                    capture: false,
                });
            }
        }
        Ok(EventPlan {
            revision: surface.revision(),
            target,
            prevent_default,
            deliveries,
            semantic: None,
        })
    }
    pub fn focus(&mut self, surface: &Surface, id: Id) -> Result<(), String> {
        let node = surface.node(id).ok_or("missing focus target")?;
        if node.props.get("disabled").and_then(|v| v.as_bool()) == Some(true) {
            return Err("disabled focus target".into());
        }
        self.focused = Some(id);
        Ok(())
    }
}
fn path(surface: &Surface, id: Id) -> Result<Vec<Id>, String> {
    let mut path = vec![];
    let mut cursor = Some(id);
    while let Some(id) = cursor {
        let node = surface.node(id).ok_or("missing event target")?;
        path.push(id);
        cursor = node.parent;
    }
    Ok(path)
}

/// Visual traversal shared by keyboard navigation and headless inspection.
pub fn focus_order(surface: &Surface, root: Id) -> Result<Vec<Id>, String> {
    let mut order = vec![];
    let mut pending = vec![root];
    while let Some(id) = pending.pop() {
        let node = surface.node(id).ok_or("missing focus scope")?;
        let disabled = node.props.get("disabled").and_then(|v| v.as_bool()) == Some(true);
        let tab = node.props.get("tabIndex").and_then(|v| v.as_i64());
        if !disabled
            && (tab.is_some_and(|n| n >= 0)
                || (tab.is_none()
                    && matches!(node.r#type.as_str(), "input" | "textarea" | "button")))
        {
            order.push(id);
        }
        pending.extend(node.children.iter().rev());
    }
    Ok(order)
}
