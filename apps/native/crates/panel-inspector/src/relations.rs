//! Layer relations and cross-panel service requests, addressed only by id.
use crate::view::text;
use crate::{Inspector, InspectorError, PropertyId, ServiceIntent};

impl Inspector {
    /// A layer's name without copying the layer (a pop-up's current row).
    pub fn layer_name(&self, id: &str) -> Option<String> {
        let name = self.layer_node(id).ok()?.get("name")?;
        match name.kind() {
            pm_model::NodeKind::String(s) => Some(s.to_string_lossy()),
            _ => None,
        }
    }
    pub fn graph_intents(
        &self,
        id: PropertyId,
        paired_scale: bool,
        open: bool,
    ) -> Result<Vec<ServiceIntent>, InspectorError> {
        self.layer_node(&id.layer)?;
        let mut paths = vec![id.clone()];
        if paired_scale && id.path == "scale.x" {
            paths.push(PropertyId::new(&id.layer, "scale.y"));
        }
        let mut intents = vec![if open {
            ServiceIntent::OpenGraph(id.clone())
        } else {
            ServiceIntent::FocusGraph(id)
        }];
        if open {
            intents.push(ServiceIntent::Reveal(paths));
        }
        Ok(intents)
    }
    pub fn effect_parameters(
        &self,
        layer: &str,
        effect: &str,
    ) -> Result<Vec<(PropertyId, crate::ParamDefinition)>, InspectorError> {
        let fx = self.effect(layer, effect)?;
        let Some(definition) = self.saved_effect_definition(&fx) else {
            return Err(InspectorError::MissingDefinition(text(&fx, "type").into()));
        };
        Ok(definition
            .params
            .iter()
            .filter(|p| {
                fx.get("p")
                    .and_then(|m| m.get(&p.key))
                    .is_some_and(|v| !v.is_null())
            })
            .cloned()
            .map(|p| (PropertyId::new(layer, format!("{effect}.{}", p.key)), p))
            .collect())
    }
}
