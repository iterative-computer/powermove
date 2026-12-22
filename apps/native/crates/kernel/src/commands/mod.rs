//! Typed editor commands: the whole edit vocabulary of the old app.
//!
//! A [`Command`] is a *request*. [`Command::plan`] validates it against the
//! transaction's scratch tree and turns it into engine operations
//! ([`pm_model::Op`]); a command that cannot be planned changes nothing.
//! Run commands through [`DocumentStore::execute`](crate::DocumentStore::execute)
//! (one command, one undo step), [`DocumentStore::transact`](crate::DocumentStore::transact)
//! (several commands, one undo step: later commands see earlier ones), or a
//! gesture ([`DocumentStore::begin_gesture`](crate::DocumentStore::begin_gesture))
//! for drags.
//!
//! # The catalog
//!
//! Commands are grouped by domain; each domain module owns its enum, its
//! docs and its planning code:
//!
//! | Variant | Module | Covers |
//! |---|---|---|
//! | [`Command::Layer`] | [`layers`] | `set_layer`, `add_layer`, `delete_layers`, `reorder_layer`, duplicate, paste, stacking, `transform_layers` |
//! | [`Command::Property`] | [`properties`] | `set_property` (keys at the playhead when animated), `set_expression`, stopwatch, reset |
//! | [`Command::Keyframe`] | [`keyframes`] | `replace_keyframes`, `set_easing`, `simplify_keyframes`, add/toggle/delete/move/edit/paste keys, interpolation, handles |
//! | [`Command::Timing`] | [`timing`] | strip move, trims, `[`/`]`, slip, split, stagger |
//! | [`Command::Group`] | [`groups`] | `group_layers`, `ungroup_layers`, `move_to_group` |
//! | [`Command::Comp`] | [`comps`] | `set_composition`, work area, `set_scene_parameter`, new/duplicate/delete composition, pre-compose |
//! | [`Command::Effect`] | [`effects`] | `add_effect`, `remove_effect`, `set_effect`, duplicate, reset, `set_transition` |
//! | [`Command::Mask`] | [`masks`] | masks and vector paths (pen tool results) |
//! | [`Command::Text`] | [`text`] | in-place text, paragraph boxes, split text, animators and styles |
//! | [`Command::Content`] | [`content`] | `set_content` |
//! | [`Command::Comment`] | [`comments`] | `reply_comment`, `set_comment_status`, add/remove |
//! | [`Command::Marker`] | [`markers`] | `add_marker`, `remove_marker`, move/rename |
//! | [`Command::Caption`] | [`captions`] | `add_captions`, `edit_captions` |
//! | [`Command::Scene3d`] | [`scene3d`] | Studio 3D scene data |
//! | [`Command::Media`] | [`media`] | replace source, project assets and folders |
//! | [`Command::Library`] | [`library`] | `create_section`, `update_section` |
//! | [`Command::ProEdit`] | [`pro_edit`] | ripple, roll, slide, slip and linked clip timing |
//! | [`Command::ProLink`] | [`pro_links`] | persistent A/V links, selection and sync offsets |
//! | [`Command::ProSource`] | [`pro_source`] | source-monitor insert and overwrite |
//! | [`Command::Transform`] | [`transform`] | nudge, center anchor, align, distribute |
//!
//! Every variant is typed and documented (parameters, validation, undo
//! label, the old function it ports).
//!
//! The four spine commands ([`Command::SetStaticOpacity`],
//! [`Command::SetLayerName`], [`Command::SetLayerVisible`],
//! [`Command::SetLayerLocked`]) stay for existing callers; new code uses the
//! domain variants.
//!
//! # Conventions
//!
//! * Layers, keyframes, effects, masks and markers are addressed by **id**.
//! * Times are composition seconds unless a field says otherwise. Commands
//!   that depend on the playhead take it as `time` (the core has no
//!   playhead; the UI owns it).
//! * Ids of things a command creates are passed in (make them with
//!   [`new_id`]) so the caller can select what it made.
//! * A channel is the old app's property key: `opacity`, `position.x`,
//!   `scale.y`, `c.<content key>`, `<effectId>.<param>`, `<effectId>.$enabled`,
//!   `m.<maskId>.<param>`, `l.blend`, `l.mblur`, `l.matteMode`, `u.<uniform>`,
//!   `x.<extension param>`, `transitionIn.p.<param>` (`PM.findProp`).
//!   A leading `properties.` or `transform.` is ignored, as before.
//!
//! # Adding a command (core owner only)
//!
//! 1. Address layers by **id**; resolve the index inside `plan` from the
//!    tree it is given. Never cache an index across revisions.
//! 2. Apply the old app's lock policy ([`Cx::layer_mut_checked`],
//!    `policyCommand`).
//! 3. Return the smallest operation list: leaf patches for values,
//!    `Op::Order`/`Insert`/`Delete` for structure ([`Cx::replace`] diffs an
//!    edited copy for you). Nothing written means "already so"; the store
//!    then publishes nothing.
//! 4. Write no inverse: the store captures each operation's inverse from the
//!    scratch tree right before applying it.

use pm_model::{Node, Op};

use crate::error::CommandError;

pub mod capabilities;
pub mod precompose;
pub mod pro_edit;
pub mod pro_links;
pub mod pro_source;
mod pro_support;
pub mod pro_transport;

mod channels;
mod cx;
mod spine;
mod track;
// Shared legacy Number coercion for storage recovery sequence metadata.
pub(crate) use track::js_number;
mod values;

pub mod captions;
pub mod comments;
pub mod comps;
pub mod content;
pub mod effects;
pub mod groups;
pub mod keyframes;
pub mod layers;
pub mod library;
pub mod markers;
pub mod masks;
pub mod media;
pub mod properties;
pub mod scene3d;
pub mod shader;
pub mod text;
pub mod timing;
pub mod transform;
pub mod vector;
pub mod transition_edges;

pub use captions::CaptionCommand;
pub use vector::VectorCommand;
pub use comments::{CommentAuthor, CommentCommand, CommentFile, NewComment};
pub use comps::CompCommand;
pub use content::ContentCommand;
pub use cx::{Cx, new_id};
pub use effects::EffectCommand;
pub use groups::GroupCommand;
pub use keyframes::KeyframeCommand;
pub use layers::LayerCommand;
pub use library::LibraryCommand;
pub use markers::MarkerCommand;
pub use masks::MaskCommand;
pub use media::MediaCommand;
pub use pro_edit::ProEditCommand;
pub use pro_links::ProLinkCommand;
pub use pro_source::ProSourceCommand;
pub use properties::PropertyCommand;
pub use scene3d::Scene3dCommand;
pub use spine::check_lock;
pub use text::TextCommand;
pub use timing::TimingCommand;
pub use transform::{FrameFit, TransformCommand};

/// Who is asking (`ORIGIN_TRUST` in `editing.ts`). Human origins may unlock a
/// `effect_added` and `layer_added` for the effects and layers a person's
/// committed edit adds (telemetry; nothing when it is off).
pub(crate) fn report_additions(commands: &[Command]) {
    if !pm_telemetry::enabled() {
        return;
    }
    for command in commands {
        match command {
            Command::Effect(effects::EffectCommand::Add(add)) => {
                // A built-in by its catalogue id; an extension's effect is
                // "local" (no proof here that it came from the Store).
                let kind = &add.definition.effect_type;
                let effect_id = if pm_fx_defs::builtins().effect(kind).is_some() {
                    pm_telemetry::Origin::builtin(kind)
                } else {
                    pm_telemetry::Origin::LOCAL
                };
                pm_telemetry::capture(pm_telemetry::Event::EffectAdded(
                    pm_telemetry::EffectAdded { effect_id },
                ));
            }
            Command::Layer(layers::LayerCommand::Add(add)) => {
                let kind = layers::LAYER_TYPES
                    .iter()
                    .find(|t| **t == add.layer_type)
                    .copied()
                    .unwrap_or("other");
                pm_telemetry::capture(pm_telemetry::Event::LayerAdded(pm_telemetry::LayerAdded {
                    kind,
                }));
            }
            _ => {}
        }
    }
}

/// locked layer with a bare unlock and overwrite hand-edit markers;
/// generated ones may not, so an agent's `[unlock, edit]` batch cannot
/// defeat a lock.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Origin {
    /// Inspector, timeline, canvas, menus, command palette, library, import.
    #[default]
    Interface,
    /// The in-app agent.
    Agent,
    /// The external MCP server.
    Mcp,
    /// Extension scripts and generated panels.
    Extension,
}

impl Origin {
    /// A trusted human gesture.
    pub fn is_human(self) -> bool {
        matches!(self, Origin::Interface)
    }

    /// `isGeneratedOrigin`: agents, MCP and extensions.
    pub fn is_generated(self) -> bool {
        !self.is_human()
    }
}

/// An editor command. `#[non_exhaustive]`: match with a wildcard arm.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum Command {
    /// Spine: the *static* value of a layer's opacity (0–100). Refuses an
    /// animated channel and values outside 0–100. New code uses
    /// [`PropertyCommand::Set`], which keys animated channels.
    SetStaticOpacity {
        layer_id: String,
        value: f64,
    },
    /// Spine: renames a layer (`set_layer {name}`): trimmed; a blank name
    /// keeps the current one.
    SetLayerName {
        layer_id: String,
        name: String,
    },
    /// Spine: the eye switch (`set_layer {visible}`).
    SetLayerVisible {
        layer_id: String,
        visible: bool,
    },
    /// Spine: the lock switch (`set_layer {locked}`); humans may unlock a
    /// locked layer, agents may not.
    SetLayerLocked {
        layer_id: String,
        locked: bool,
    },

    Layer(LayerCommand),
    Property(PropertyCommand),
    Keyframe(KeyframeCommand),
    Timing(TimingCommand),
    Group(GroupCommand),
    Comp(CompCommand),
    Effect(EffectCommand),
    Mask(MaskCommand),
    Vector(VectorCommand),
    Text(TextCommand),
    Content(ContentCommand),
    Marker(MarkerCommand),
    Comment(CommentCommand),
    Caption(CaptionCommand),
    Scene3d(Scene3dCommand),
    Media(MediaCommand),
    Library(LibraryCommand),
    Transform(TransformCommand),
    ProEdit(ProEditCommand),
    ProLink(ProLinkCommand),
    ProSource(ProSourceCommand),
}

macro_rules! from_domain {
    ($($variant:ident($ty:ty)),* $(,)?) => {
        $(impl From<$ty> for Command {
            fn from(c: $ty) -> Command {
                Command::$variant(c)
            }
        })*
    };
}

from_domain!(
    Layer(LayerCommand),
    Property(PropertyCommand),
    Keyframe(KeyframeCommand),
    Timing(TimingCommand),
    Group(GroupCommand),
    Comp(CompCommand),
    Effect(EffectCommand),
    Mask(MaskCommand),
    Vector(VectorCommand),
    Text(TextCommand),
    Content(ContentCommand),
    Marker(MarkerCommand),
    Comment(CommentCommand),
    Caption(CaptionCommand),
    Scene3d(Scene3dCommand),
    Media(MediaCommand),
    Library(LibraryCommand),
    Transform(TransformCommand),
    ProEdit(ProEditCommand),
    ProLink(ProLinkCommand),
    ProSource(ProSourceCommand),
);

impl Command {
    /// The undo-menu label (“Undo Change Opacity”).
    pub fn label(&self) -> String {
        match self {
            Command::SetStaticOpacity { .. }
            | Command::SetLayerName { .. }
            | Command::SetLayerVisible { .. }
            | Command::SetLayerLocked { .. } => spine::label(self),
            Command::Layer(c) => c.label(),
            Command::Property(c) => c.label(),
            Command::Keyframe(c) => c.label(),
            Command::Timing(c) => c.label(),
            Command::Group(c) => c.label(),
            Command::Comp(c) => c.label(),
            Command::Effect(c) => c.label(),
            Command::Mask(c) => c.label(),
            Command::Vector(c) => c.label(),
            Command::Text(c) => c.label(),
            Command::Content(c) => c.label(),
            Command::Marker(c) => c.label(),
            Command::Comment(c) => c.label(),
            Command::Caption(c) => c.label(),
            Command::Scene3d(c) => c.label(),
            Command::Media(c) => c.label(),
            Command::Library(c) => c.label(),
            Command::Transform(c) => c.label(),
            Command::ProEdit(c) => c.label(),
            Command::ProLink(c) => c.label(),
            Command::ProSource(c) => c.label(),
        }
    }

    /// Validates against `root` (the scratch project tree) and returns the
    /// operations; empty when the document already says so.
    pub fn plan(&self, root: &Node, origin: Origin) -> Result<Vec<Op>, CommandError> {
        self.plan_with_state(root, origin, None, None, None, None)
    }

    pub(crate) fn plan_with_state(
        &self,
        root: &Node,
        origin: Origin,
        state: Option<&crate::state::StateSnapshot>,
        project: Option<&str>,
        text: Option<&crate::text_host::SharedTextHost>,
        layer_index: Option<&crate::model::LayerIndex>,
    ) -> Result<Vec<Op>, CommandError> {
        // Bar moves only change a scalar. Avoid materializing the layer and
        // running a scratch document write before the store applies that write.
        if let Command::Layer(LayerCommand::Set { layer_id, patch }) = self {
            if let Some(from) = patch.from {
                if *patch
                    == (layers::LayerPatch {
                        from: Some(from),
                        ..Default::default()
                    })
                {
                    return layers::plan_start(root, layer_id, from);
                }
            }
        }
        let mut cx = Cx::new(root, origin);
        cx.state = state;
        cx.project = project;
        cx.text = text;
        cx.layer_index = layer_index;
        match self {
            Command::SetStaticOpacity { .. }
            | Command::SetLayerName { .. }
            | Command::SetLayerVisible { .. }
            | Command::SetLayerLocked { .. } => return spine::plan(self, &cx),
            Command::Layer(c) => c.plan(&mut cx)?,
            Command::Property(c) => c.plan(&mut cx)?,
            Command::Keyframe(c) => c.plan(&mut cx)?,
            Command::Timing(c) => c.plan(&mut cx)?,
            Command::Group(c) => c.plan(&mut cx)?,
            Command::Comp(c) => c.plan(&mut cx)?,
            Command::Effect(c) => c.plan(&mut cx)?,
            Command::Mask(c) => c.plan(&mut cx)?,
            Command::Vector(c) => c.plan(&mut cx)?,
            Command::Text(c) => c.plan(&mut cx)?,
            Command::Content(c) => c.plan(&mut cx)?,
            Command::Marker(c) => c.plan(&mut cx)?,
            Command::Comment(c) => c.plan(&mut cx)?,
            Command::Caption(c) => c.plan(&mut cx)?,
            Command::Scene3d(c) => c.plan(&mut cx)?,
            Command::Media(c) => c.plan(&mut cx)?,
            Command::Library(c) => c.plan(&mut cx)?,
            Command::Transform(c) => c.plan(&mut cx)?,
            Command::ProEdit(c) => c.plan(&mut cx)?,
            Command::ProLink(c) => c.plan(&mut cx)?,
            Command::ProSource(c) => c.plan(&mut cx)?,
        }
        Ok(cx.finish())
    }
}

#[cfg(test)]
mod undo_roundtrip {
    //! Every implemented domain through `execute` → `undo` → `redo`. Test
    //! builds also check each captured inverse against the real previous tree
    //! (`assert_inverse_restores` in the store).

    use pm_model::json::parse;
    use pm_model::{Map, Value};

    use super::*;
    use crate::DocumentStore;

    const PROJECT: &str = r##"{
      "id": "P", "name": "Undo", "compId": "C1", "compName": "Main",
      "w": 200, "h": 100, "fps": 30, "dur": 10, "bg": "#000000", "assets": {"a1": {"id": "a1", "kind": "video", "dur": 9}},
      "layers": [
        {"id": "a", "type": "shape", "name": "A", "from": 0, "dur": 10, "on": true,
         "d": {"shape": "rect", "w": 20, "h": 20, "color": "#ffffff"}, "fx": [], "masks": [],
         "p": {"opacity": {"v": 100, "kf": [{"t": 1, "v": 0, "i": "k1"}, {"t": 2, "v": 100, "i": "k2"}], "expr": null},
               "position.x": {"v": 10, "kf": [], "expr": null}, "position.y": {"v": 10, "kf": [], "expr": null},
               "anchor.x": {"v": 0, "kf": [], "expr": null}, "anchor.y": {"v": 0, "kf": [], "expr": null},
               "scale.x": {"v": 100, "kf": [], "expr": null}, "scale.y": {"v": 100, "kf": [], "expr": null},
               "rotation": {"v": 0, "kf": [], "expr": null}, "skew": {"v": 0, "kf": [], "expr": null}}},
        {"id": "b", "type": "video", "name": "B", "from": 1, "dur": 5,
         "d": {"asset": "a1", "trim": 0, "speed": 1, "w": 10, "h": 10}, "p": {}}
      ]
    }"##;

    fn commands() -> Vec<Command> {
        let mut content = Map::new();
        content.insert("w", Value::Number(33.0));
        vec![
            PropertyCommand::Set(properties::SetProperty::new("a", "opacity", 50.0, 1.5)).into(),
            KeyframeCommand::Move {
                key_ids: vec!["k1".into()],
                delta: 1.0,
            }
            .into(),
            KeyframeCommand::Delete {
                key_ids: vec!["k2".into()],
            }
            .into(),
            LayerCommand::Duplicate {
                layer_ids: vec!["a".into()],
                new_ids: vec!["a2".into()],
            }
            .into(),
            LayerCommand::Reorder {
                layer_id: "b".into(),
                index: 0,
                time: 0.0,
            }
            .into(),
            LayerCommand::Delete {
                layer_ids: vec!["b".into()],
            }
            .into(),
            TimingCommand::Split {
                layer_ids: vec!["b".into()],
                time: 3.0,
                new_ids: vec!["b2".into()],
            }
            .into(),
            TimingCommand::TrimIn {
                layer_ids: vec!["b".into()],
                time: 2.0,
            }
            .into(),
            GroupCommand::Group {
                layer_ids: vec!["a".into()],
                group_id: "g".into(),
                name: None,
                time: 0.0,
            }
            .into(),
            MarkerCommand::Add {
                comp: None,
                id: "m".into(),
                time: 2.0,
                name: None,
            }
            .into(),
            CompCommand::Create {
                comp_id: "C9".into(),
                settings: comps::NewComp::default(),
            }
            .into(),
            ContentCommand::Set {
                layer_id: "a".into(),
                patch: content,
                time: 0.0,
            }
            .into(),
            MaskCommand::Add {
                layer_id: "a".into(),
                mask_id: "K".into(),
                shape: masks::MaskShape::Rect,
            }
            .into(),
            TransformCommand::Nudge {
                layer_ids: vec!["a".into()],
                dx: 1.0,
                dy: 0.0,
                time: 0.0,
            }
            .into(),
        ]
    }

    #[test]
    fn every_domain_undoes_and_redoes_exactly() {
        for command in commands() {
            let mut store = DocumentStore::new_untitled(parse(PROJECT).unwrap());
            let before = store.root().map(pm_model::Node::to_value);
            store
                .execute(command.clone(), Origin::Interface)
                .unwrap_or_else(|e| panic!("{command:?}: {e}"))
                .unwrap_or_else(|| panic!("{command:?} changed nothing"));
            let after = store.root().map(pm_model::Node::to_value);
            assert_ne!(before, after, "{command:?}");
            store.undo().unwrap();
            assert_eq!(
                store.root().map(pm_model::Node::to_value),
                before,
                "undo {command:?}"
            );
            store.redo().unwrap();
            assert_eq!(
                store.root().map(pm_model::Node::to_value),
                after,
                "redo {command:?}"
            );
        }
    }
}
