//! Whole-path key identity and the timeline's shape-to-key edit.
use crate::{ModelError, Plan, RowId, TimelineModel};
use pm_kernel::commands::vector::{PathEdit, VectorCommand};

#[derive(Clone, Debug, PartialEq)]
pub struct PathKeyTarget {
    pub layer: String,
    pub path: String,
    pub channel: String,
    pub key: String,
    pub time: f64,
}

impl TimelineModel {
    pub fn key_focused_path(&self, time: f64) -> Option<Plan> {
        let layer = self.index.layer(self.selection.primary()?)?;
        let address = self.selection.channel()?;
        let channel = layer.channel(address)?;
        if !channel.vector_path() || layer.effectively_locked {
            return None;
        }
        let mut plan = Plan::edit(
            vec![
                VectorCommand::EditPath {
                    layer_id: layer.id.clone(),
                    path_id: path_id(layer, address)?.into(),
                    time,
                    edit: PathEdit::Key,
                }
                .into(),
            ],
            self.index.revision,
        );
        plan.expected_document = Some(self.index.doc_id);
        Some(plan)
    }

    /// Resolve a row and key together. Identical stored key IDs on other rows
    /// or layers must never retarget the gesture.
    pub fn path_key_target(&self, row: &RowId, key: &str) -> Option<PathKeyTarget> {
        let RowId::Property { layer_id, channel } = row else {
            return None;
        };
        let layer = self.index.layer(layer_id)?;
        if layer.effectively_locked {
            return None;
        }
        let property = layer
            .channel(channel)
            .filter(|channel| channel.vector_path())?;
        let key = property.keys.iter().find(|k| k.id == key)?;
        let path = path_id(layer, channel)?;
        Some(PathKeyTarget {
            layer: layer_id.clone(),
            path: path.to_owned(),
            channel: channel.clone(),
            key: key.id.clone(),
            time: layer.from + key.time,
        })
    }

    pub fn selected_path_key(&self) -> Option<PathKeyTarget> {
        let mut keys = self
            .index
            .selected_keys(&self.selection)
            .into_iter()
            .filter(|(_, channel, _)| channel.vector_path());
        let (layer, channel, key) = keys.next()?;
        if keys.next().is_some() {
            return None;
        }
        self.path_key_target(
            &RowId::Property {
                layer_id: layer.id.clone(),
                channel: channel.path.clone(),
            },
            &key.id,
        )
    }

    pub fn can_drop_morph(&self, source: &str, target: &PathKeyTarget) -> bool {
        source != target.layer
            && self
                .index
                .layer(source)
                .is_some_and(|layer| layer.kind == "shape")
    }

    pub fn morph_drop(&self, source: &str, target: &PathKeyTarget) -> Result<Plan, ModelError> {
        let row = RowId::Property {
            layer_id: target.layer.clone(),
            channel: target.channel.clone(),
        };
        if !self.can_drop_morph(source, target)
            || self.path_key_target(&row, &target.key).as_ref() != Some(target)
        {
            return Err(ModelError::UnknownId(target.key.clone()));
        }
        let mut plan = Plan::edit(
            vec![
                VectorCommand::EditPath {
                    layer_id: target.layer.clone(),
                    path_id: target.path.clone(),
                    time: target.time,
                    edit: PathEdit::SetMorphTarget {
                        source_layer_id: source.into(),
                        source_path_id: None,
                    },
                }
                .into(),
            ],
            self.index.revision,
        );
        plan.expected_document = Some(self.index.doc_id);
        Ok(plan)
    }
}

fn path_id<'a>(layer: &'a crate::Layer, channel: &'a str) -> Option<&'a str> {
    // Shape path's ID is also its address segment. For masks the address
    // segment names the mask, so the caller must read the nested path ID.
    let address = channel.strip_suffix(".path")?;
    if let Some(mask) = address.strip_prefix("mp.") {
        layer.mask_path_ids().get(mask).map(String::as_str)
    } else {
        address.strip_prefix("g.").filter(|id| !id.is_empty())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{TimelineIndex, render::*};
    use pm_design::{Accessibility, Scheme, Tokens};
    use pm_kernel::{Command, Selection, Snapshot, WriteBody};
    use pm_model::Node;
    use std::sync::Arc;

    fn model() -> TimelineModel {
        let root = pm_model::json::parse(r#"{
          "id":"p","w":100,"h":100,"fps":30,"dur":8,"comps":{},"assets":{},
          "layers":[
            {"id":"a","type":"shape","from":1,"dur":6,"collapsed":false,
             "d":{"paths":[{"id":"outline","vertices":[{"id":"v1","p":{"x":{"v":0,"kf":[{"i":"old","t":1,"v":10}]}}}],
               "p":{"path":{"v":{"contours":[{"closed":false,"points":[]}]},"kf":[
                 {"i":"motion","t":0.5,"v":{"contours":[{"closed":false,"points":[{"id":"p","x":2}]}]}},
                 {"i":"from","t":1,"v":{"contours":[{"closed":false,"points":[{"id":"p","x":4}]}]}},
                 {"i":"to","t":3,"v":{"contours":[{"closed":true,"points":[]}]}}
               ]}}}],
               "shapeAnimators":[{"id":"w","kind":"wiggle","size":{"v":10,"kf":[{"i":"size","t":2,"v":30}]}}]}},
            {"id":"source","type":"shape","from":0,"dur":8},
            {"id":"static","type":"shape","from":0,"dur":8,"collapsed":false,
             "d":{"paths":[{"id":"open","p":{"path":{"v":{"contours":[{"closed":false,"points":[]}]}}}}],
               "shapeAnimators":[{"id":"w","kind":"wiggle","size":10}]}},
            {"id":"text","type":"text","from":0,"dur":8}
          ]
        }"#).unwrap();
        let snapshot = Snapshot {
            doc_id: 9,
            revision: 17,
            document: Arc::new(pm_model::Document::from_root(
                Some(Node::from_value(root, 1)),
                1,
            )),
        };
        let mut model = TimelineModel::default();
        model.index = Arc::new(TimelineIndex::from_snapshot(&snapshot));
        assert!(model.index.has_composition());
        model.selection = Selection::from_parts(
            vec!["a".into()],
            vec!["to".into()],
            Some("g.outline.path".into()),
        );
        model.rebuild_rows();
        model
    }

    #[test]
    fn static_path_and_unkeyed_animator_do_not_enable_timeline_disclosure() {
        let model = model();
        let layer = model.index.layer("static").unwrap();
        let path = layer.channel("g.open.path").unwrap();
        assert!(!model.property_visible("static", path));
        assert!(!model.layer_disclosable("static"));
        assert!(model.layer_disclosable("a"));
        assert!(!model.rows().iter().any(|row| matches!(&row.id,
            RowId::Property { layer_id, channel } if layer_id == "static" && channel == "g.open.path")));
    }

    #[test]
    fn one_path_row_replaces_vertices_and_layer_drop_is_one_fenced_edit() {
        let model = model();
        let path = model.selected_path_key().unwrap();
        assert_eq!(path.time, 4.);
        assert_eq!(path.path, "outline");
        assert!(model.index.key("old").is_none());
        assert_eq!(model.rows().iter().filter(|row| matches!(&row.id,
            RowId::Property { layer_id, channel } if layer_id == "a" && channel == "g.outline.path")).count(), 1);
        assert!(model.morph_drop("text", &path).is_err());
        assert!(model.morph_drop("a", &path).is_err());
        let plan = model.morph_drop("source", &path).unwrap();
        assert_eq!(plan.expected_document, Some(9));
        assert!(
            matches!(&plan.calls[..], [pm_kernel::Call::Transact { expected_revision: Some(17),
            body: WriteBody::Commands(commands), .. }] if matches!(&commands[..],
            [Command::Vector(VectorCommand::EditPath { layer_id, path_id, time,
                edit: PathEdit::SetMorphTarget { source_layer_id, source_path_id: None } })]
            if layer_id == "a" && path_id == "outline" && *time == 4. && source_layer_id == "source"))
        );
        let plan = model.key_focused_path(2.5).unwrap();
        assert!(
            matches!(&plan.calls[..], [pm_kernel::Call::Transact { body: WriteBody::Commands(commands), .. }]
            if matches!(&commands[..], [Command::Vector(VectorCommand::EditPath { edit: PathEdit::Key, time, .. })] if *time == 2.5))
        );
    }

    struct Presenter;
    impl ModelPresenter for Presenter {
        fn accessibility_label(&self, row: &RowId) -> String {
            crate::v4::row_id(row)
        }
        fn layer_label(&self, _: &crate::Layer) -> Label {
            Label::Orange
        }
        fn media(&self, _: &crate::Layer) -> Media {
            Media::Ready
        }
        fn interpolation(&self, _: &crate::Key) -> Interpolation {
            Interpolation::Linear
        }
    }

    #[test]
    fn morph_band_and_wiggle_wave_use_timeline_tokens_below_the_keys() {
        let model = model();
        let tokens = Tokens::new(Scheme::Dark, Accessibility::default());
        let scene = Scene::from_model(&model, &Presenter, &tokens, 2.).unwrap();
        let viewport = Viewport {
            width: 900.,
            height: 500.,
            scroll_y: 0.,
            scroll_time: 0.,
            pps: 100.,
            layer_column: 230.,
        };
        let frame = scene.prepare(viewport, &tokens).unwrap();
        let band = frame
            .ops
            .iter()
            .position(|op| op.id.starts_with("morph:"))
            .unwrap();
        assert_eq!(
            frame.ops.iter().filter(|op| op.id.starts_with("morph:")).count(),
            1,
            "moving a corresponding point should not draw a morph band"
        );
        let key = frame
            .ops
            .iter()
            .position(|op| op.id.starts_with("key:") && !op.decorative)
            .unwrap();
        assert!(band < key);
        assert_eq!(frame.ops[band].bounds.x, 430.);
        assert_eq!(frame.ops[band].bounds.width, 200.);
        assert_eq!(frame.ops[band].color, tokens.colors.accent_wash);
        assert!(
            frame
                .ops
                .iter()
                .any(|op| op.text.as_deref() == Some("morph"))
        );
        let wave = frame
            .ops
            .iter()
            .find(|op| op.shape == "vector-live")
            .unwrap();
        assert_eq!(wave.color, tokens.colors.success);
        assert!(wave.decorative);
        assert!(
            !frame
                .ops
                .iter()
                .any(|op| op.id.starts_with("toggle:") && op.id.contains("$live"))
        );
        assert!(
            frame
                .ops
                .iter()
                .any(|op| !op.decorative && op.id.contains("sa.w.size"))
        );
    }

    #[test]
    fn wiggle_heading_has_selection_and_lock_state_in_both_outlines() {
        let mut model = model();
        for mode in [crate::TimelineMode::Layers, crate::TimelineMode::Tracks] {
            model.mode = mode;
            let window = crate::v4::project_window(&model, 0, 64).unwrap();
            let heading = window["window"]["rows"]
                .as_array()
                .unwrap()
                .iter()
                .find(|row| row["label"] == "Wiggle Path · live, no keys needed")
                .expect("Wiggle heading");
            assert_eq!(heading["kind"], "heading");
            assert_eq!(heading["locked"], false);
            assert_eq!(heading["selected"], false);
        }
    }
}
