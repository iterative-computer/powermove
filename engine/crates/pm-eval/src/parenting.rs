//! The reads behind parenting and grouping edits (`legacy/core/parenting.ts`):
//! world aims of cameras and lights, and the decomposition of a world pose
//! into a layer's editable channels in a new parent space.
//!
//! The edits themselves (`preserveParentPose`, `preserveWorldPose`,
//! `preserveWorldAim`, `applyPoseValues`) write channels and belong to
//! `pm-edit`; they call these functions for the values to write.
//!
//! Aims are stored in the layer's parent space (`targetX`, `targetY`,
//! `targetZ` of a camera's or light's content), so reparenting keeps the
//! world aim by rewriting them with [`Scope::aim_values3d`].

use pm_model::Node;

use crate::js_sem::{self, JsResult, JsThrow, JsValue};
use crate::math;
use crate::node;
use crate::scope::{Scope, flag, js_hypot};
use crate::space3d::{Mat4, inverse3d};
use crate::transform::{Mat2d, mul};

/// The 3D layer roles (`layer3DRole`), by `d.definition`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role3d {
    Object,
    Light,
    Camera,
}

impl Role3d {
    pub const OBJECT: &'static str = "powermove.3d.object";
    pub const LIGHT: &'static str = "powermove.3d.light";
    pub const CAMERA: &'static str = "powermove.3d.camera";

    /// `layer3DRole(layer)`.
    pub fn of(layer: &Node) -> Option<Role3d> {
        let def = node::member(node::member(Some(layer), "d"), "definition");
        if node::is_str(def, Self::OBJECT) {
            Some(Role3d::Object)
        } else if node::is_str(def, Self::LIGHT) {
            Some(Role3d::Light)
        } else if node::is_str(def, Self::CAMERA) {
            Some(Role3d::Camera)
        } else {
            None
        }
    }

    /// The role's name (`object`, `light`, `camera`): the content key and the
    /// channel prefix.
    pub fn name(self) -> &'static str {
        match self {
            Role3d::Object => "object",
            Role3d::Light => "light",
            Role3d::Camera => "camera",
        }
    }
}

/// The units a layer's parent (`layer.parentSpace`) or group
/// (`layer.groupSpace`) is placed in when they are not the layer's own. Flat
/// layers, groups and nulls among them, are placed in composition pixels;
/// Studio objects, lights, cameras and 3D nulls in scene units.
/// [`crate::space3d::pixel_to_scene`] relates the two.
///
/// The link records this when it is made. A link without it (made before it
/// existed) reads the parent's or group's numbers in the layer's units, as it
/// always has, so saved projects keep their look.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ParentSpace {
    Pixels,
    Scene,
}

impl ParentSpace {
    pub const KEY: &'static str = "parentSpace";
    pub const GROUP_KEY: &'static str = "groupSpace";

    pub fn name(self) -> &'static str {
        match self {
            Self::Pixels => "pixels",
            Self::Scene => "scene",
        }
    }

    /// The recorded units of `layer`'s parent link.
    pub fn of(layer: &Node) -> Option<Self> {
        Self::read(layer, Self::KEY)
    }

    /// The recorded units of the group `layer` is in.
    pub fn of_group(layer: &Node) -> Option<Self> {
        Self::read(layer, Self::GROUP_KEY)
    }

    fn read(layer: &Node, key: &str) -> Option<Self> {
        let space = layer.get(key);
        [Self::Pixels, Self::Scene]
            .into_iter()
            .find(|s| node::is_str(space, s.name()))
    }

    /// The units `layer`, one of `layers`, is placed in.
    pub fn placing(layers: &[Node], layer: &Node) -> Self {
        if node::is_str(layer.get("type"), "group") {
            group_space(layers, layer, &mut Vec::new()).unwrap_or(Self::Pixels)
        } else if in_scene_units(layer) {
            Self::Scene
        } else {
            Self::Pixels
        }
    }

    /// What a new link from `child` to `parent` records.
    pub fn between(layers: &[Node], child: &Node, parent: &Node) -> Option<Self> {
        let space = Self::placing(layers, parent);
        (Self::placing(layers, child) != space).then_some(space)
    }
}

/// The units a group is placed in: what its members recorded when they joined.
/// Groups are placed in pixels, except those made before that was recorded
/// that hold only layers in scene units. `None` without members to tell.
fn group_space<'a>(
    layers: &'a [Node],
    group: &'a Node,
    seen: &mut Vec<&'a Node>,
) -> Option<ParentSpace> {
    if seen.iter().any(|g| std::ptr::eq(*g, group)) {
        return None;
    }
    seen.push(group);
    let id = node::get(group, b"id").to_js();
    let members = || {
        layers.iter().filter(|l| {
            !node::is_str(l.get("type"), "audio")
                && node::truthy(l.get("group"))
                && js_sem::strict_eq(&node::get(l, b"group").to_js(), &id)
        })
    };
    if let Some(space) = members().find_map(ParentSpace::of_group) {
        return Some(space);
    }
    let mut found = None;
    for member in members() {
        let space = if node::is_str(member.get("type"), "group") {
            group_space(layers, member, seen)
        } else if in_scene_units(member) {
            Some(ParentSpace::Scene)
        } else {
            Some(ParentSpace::Pixels)
        };
        match space {
            Some(ParentSpace::Pixels) => return space,
            Some(ParentSpace::Scene) => found = space,
            None => {}
        }
    }
    found
}

/// Whether the transform of a layer that is not a group is in scene units.
pub fn in_scene_units(layer: &Node) -> bool {
    Role3d::of(layer).is_some()
        || (node::is_str(layer.get("type"), "null")
            && flag(layer, "threeD")
            && layer.get("d").is_some_and(|d| flag(d, "studio3d"))
            && !has_pixel_anchor(layer))
}

/// A null is made in pixels with its anchor at (50, 50). Linking a 3D object
/// to one that had been moved used to mark it `studio3d` and leave its numbers
/// in pixels; the anchor tells those from nulls made in the scene.
fn has_pixel_anchor(layer: &Node) -> bool {
    ["anchor.x", "anchor.y"].iter().all(|key| {
        let value = layer
            .get("p")
            .and_then(|p| p.get(key))
            .and_then(|c| c.get("v"));
        node::number(value) == Some(50.0)
    })
}

/// A camera's or light's role and its three aim channels.
pub type AimProperties<'a> = (Role3d, [Option<&'a Node>; 3]);

/// The aim channel keys, in order.
pub const AIM_KEYS: [&str; 3] = ["targetX", "targetY", "targetZ"];

/// `aimProperties3D(layer)`: the aim channels of a camera or light
/// (`layer.d.data[role].p.target{X,Y,Z}`), empty for other layers. Throws when
/// a camera or light has no `d.data[role]` (reading `p` of `undefined`).
pub fn aim_properties3d(layer: &Node) -> JsResult<Option<AimProperties<'_>>> {
    let role = match Role3d::of(layer) {
        Some(r @ (Role3d::Camera | Role3d::Light)) => r,
        _ => return Ok(None),
    };
    let d = node::get_checked(Some(layer), b"d")?;
    let data = node::get_checked(d.node(), b"data")?;
    let content = node::get_checked(data.node(), role.name().as_bytes())?;
    let p = node::get_checked(content.node(), b"p")?;
    let prop = |key: &str| match &p {
        node::Got::Node(p) => node::member(Some(p), key),
        _ => None,
    };
    let props = [prop(AIM_KEYS[0]), prop(AIM_KEYS[1]), prop(AIM_KEYS[2])];
    // Reading a member of a primitive `p` gives `undefined`; of `undefined`, a throw.
    if p.is_nullish() {
        return Err(JsThrow::type_error(
            "Cannot read properties of undefined (reading 'targetX')",
        ));
    }
    Ok(Some((role, props)))
}

/// `transformAim(matrix, point)`.
pub fn transform_aim(m: &Mat4, p: &[f64; 3]) -> [f64; 3] {
    let at = |i: usize| m[i] * p[0] + m[i + 4] * p[1] + m[i + 8] * p[2] + m[i + 12];
    [at(0), at(1), at(2)]
}

/// `worldPoseValues`' 2D answer: the channels that reproduce a world matrix.
#[derive(Clone, Debug, PartialEq)]
pub struct Pose2d {
    /// `position.x`, `position.y`.
    pub position: [f64; 2],
    /// `scale.x`, `scale.y` (percent).
    pub scale: [f64; 2],
    /// Degrees. A number, except for a layer collapsed to a point (both
    /// columns zero, `allow_zero`): then it is `PM.ev(layer, 'rotation', T)`
    /// as stored, which may be a string or another non-number that the
    /// ungroup bake carries into its keys (`value += …` concatenates).
    pub rotation: JsValue,
    /// Degrees.
    pub skew: f64,
}

impl Pose2d {
    /// The channels in `worldPoseValues`' key order.
    pub fn channels(&self) -> [(&'static str, JsValue); 6] {
        [
            ("position.x", JsValue::Number(self.position[0])),
            ("position.y", JsValue::Number(self.position[1])),
            ("scale.x", JsValue::Number(self.scale[0])),
            ("scale.y", JsValue::Number(self.scale[1])),
            ("rotation", self.rotation.clone()),
            ("skew", JsValue::Number(self.skew)),
        ]
    }
}

impl<'d> Scope<'_, 'd> {
    /// `worldAim3D(PM, layer, time)`: a camera's or light's aim point in
    /// world space (the stored aim is in its parent's space), or `None` for
    /// other layers.
    pub fn world_aim3d(&mut self, layer: &'d Node, time: f64) -> JsResult<Option<[f64; 3]>> {
        let Some((role, props)) = aim_properties3d(layer)? else {
            return Ok(None);
        };
        let mut point = [0.0; 3];
        for (i, key) in AIM_KEYS.iter().enumerate() {
            let path = format!("{}.{key}", role.name());
            point[i] = self.channel_p(layer, props[i], time, &path)?.to_number();
        }
        let parent = self.parent3d(layer, time, None)?;
        Ok(Some(transform_aim(&parent, &point)))
    }

    /// `aimValues3D(PM, layer, world, time, parent)`: the stored aim that
    /// points at `world` from the parent space `parent` (default: the
    /// layer's current one). Throws for a zero-scale parent.
    pub fn aim_values3d(
        &mut self,
        layer: &'d Node,
        world: &[f64; 3],
        time: f64,
        parent: Option<&Mat4>,
    ) -> JsResult<[f64; 3]> {
        let parent = match parent {
            Some(p) => *p,
            None => self.parent3d(layer, time, None)?,
        };
        let inverse = inverse3d(&parent).ok_or_else(|| {
            JsThrow::error(
                "Increase the camera or light parent’s zero scale before changing its hierarchy",
            )
        })?;
        Ok(transform_aim(&inverse, world))
    }

    /// `worldPoseValues(PM, layer, world, time, p, allowZero)` for a 2D world
    /// matrix: the channels that place the layer at `world` inside the
    /// parent space `parent` (default `transformParentMatrix`). Throws the
    /// legacy messages for a zero-scale parent or layer; with `allow_zero`, a
    /// layer collapsed to a line or point keeps what can be recovered.
    pub fn world_pose_values(
        &mut self,
        layer: &'d Node,
        world: &Mat2d,
        time: f64,
        parent: Option<&Mat2d>,
        allow_zero: bool,
    ) -> JsResult<Pose2d> {
        let p = match parent {
            Some(p) => *p,
            None => self.transform_parent_matrix(layer, time, None)?,
        };
        let determinant = p[0] * p[3] - p[1] * p[2];
        if determinant.abs() < 1e-10 {
            return Err(JsThrow::error(
                "This parent has zero scale. Increase its scale before parenting.",
            ));
        }
        let inverse = [
            p[3] / determinant,
            -p[1] / determinant,
            -p[2] / determinant,
            p[0] / determinant,
            (p[2] * p[5] - p[3] * p[4]) / determinant,
            (p[1] * p[4] - p[0] * p[5]) / determinant,
        ];
        let [a, b, c, d, x, y] = mul(&inverse, world);
        let sx = js_hypot(&[a, b]);
        let det = a * d - b * c;
        let deg = |r: f64| r * 180.0 / core::f64::consts::PI;
        if sx < 1e-10 || det.abs() < 1e-10 {
            if !allow_zero {
                return Err(JsThrow::error(
                    "Increase the child’s zero scale before changing its parent.",
                ));
            }
            let column_y = js_hypot(&[c, d]);
            if sx >= 1e-10 && column_y >= 1e-10 {
                return Err(JsThrow::error(
                    "Increase the group’s zero scale before ungrouping",
                ));
            }
            let ax = self.num(layer, "anchor.x", time)?;
            let ay = self.num(layer, "anchor.y", time)?;
            let rotation = if sx >= 1e-10 {
                JsValue::Number(deg(math::atan2(b, a)))
            } else if column_y >= 1e-10 {
                JsValue::Number(deg(math::atan2(-c, d)))
            } else {
                self.channel(layer, "rotation", time)?
            };
            return Ok(Pose2d {
                position: [x + a * ax + c * ay, y + b * ax + d * ay],
                scale: [sx * 100.0, column_y * 100.0],
                rotation,
                skew: 0.0,
            });
        }
        let sy = det / sx;
        let ax = self.num(layer, "anchor.x", time)?;
        let ay = self.num(layer, "anchor.y", time)?;
        Ok(Pose2d {
            position: [x + a * ax + c * ay, y + b * ax + d * ay],
            scale: [sx * 100.0, sy * 100.0],
            rotation: JsValue::Number(deg(math::atan2(b, a))),
            skew: deg(math::atan((a * c + b * d) / (sx * sy))),
        })
    }

    /// `is3DLayer ? world3D : worldMatrix` (`worldPose` in `layer-groups.ts`),
    /// as the 4×4 or the 2×3 matrix.
    pub fn world_pose(&mut self, layer: &'d Node, time: f64) -> JsResult<WorldPose> {
        if self.is_3d_layer(layer)? {
            Ok(WorldPose::Space(self.world3d(layer, time, false)?))
        } else {
            Ok(WorldPose::Flat(self.world_matrix(layer, time)?))
        }
    }
}

/// A layer's world pose: flat (2×3) or in the 2.5D space (4×4).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum WorldPose {
    Flat(Mat2d),
    Space(Mat4),
}
