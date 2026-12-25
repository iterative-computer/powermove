//! Layer bounds and picking for 2D layers (`legacy/gl/compositor.ts`
//! `GL.bounds`, `nativeBounds`, `GL.pick`; `legacy/core/layer-groups.ts`
//! `groupBounds`; `legacy/core/vector-paths.ts` `pathValues` and
//! `groupMatrix`).
//!
//! Bounds are in layer space before the layer transform, relative to the
//! layer's anchor origin, with the anchor point (`ax`, `ay`) inside the
//! raster box. Shapes, text, captions, solids, media, shaders, extensions,
//! nulls, precomps, and groups are answered here; what only today's 3D
//! runtime can answer in Phase 1 (3D object bounds and picks, model groups,
//! extension scenes without a background) is asked of a [`LayerHost`].

use pm_model::{JsString, Node};
use pm_vector::{PathLayer, PathNode, PathValues, Vertex};

use crate::evaluator::Content;
use crate::js_sem::{JsResult, JsThrow, JsValue};
use crate::node::{self, Got};
use crate::parenting::{ParentSpace, Role3d, transform_aim};
use crate::scope::{Scope, flag, has_paths, is_type, js_max, js_min};
use crate::space3d::{Rect, Units3d, inverse_plane, project_point};
use crate::text_geom::TextMeasure;
use crate::transform::{apply, invert, mul};

/// `GL.bounds`' answer.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Bounds {
    pub x0: f64,
    pub y0: f64,
    pub x1: f64,
    pub y1: f64,
    pub w: f64,
    pub h: f64,
    /// The anchor origin inside the raster box.
    pub ax: f64,
    pub ay: f64,
    /// A model group's depth extent (`modelGroupBounds`' `z0` and `z1`).
    pub z: Option<(f64, f64)>,
}

impl Bounds {
    pub fn rect(&self) -> Rect {
        Rect {
            x0: self.x0,
            y0: self.y0,
            x1: self.x1,
            y1: self.y1,
        }
    }

    fn sized(x0: f64, y0: f64, x1: f64, y1: f64, ax: f64, ay: f64) -> Bounds {
        Bounds {
            x0,
            y0,
            x1,
            y1,
            w: x1 - x0,
            h: y1 - y0,
            ax,
            ay,
            z: None,
        }
    }
}

/// The thrown kind for questions only the host's 3D runtime answers in
/// Phase 1.
pub const HOST_ONLY: &str = "HostOnly";

/// What the host supplies for layer questions: registry facts, and the 3D
/// geometry (model assets, the editor camera) that 3D picks and bounds
/// need ([`crate::query3d`]). Without geometry, every 3D question throws a
/// [`HOST_ONLY`] error, so an unanswered question is never silently wrong.
pub trait LayerHost {
    /// Local object bounds for group placement when the host has measurements
    /// without a loaded scene. Otherwise use the scene's posed geometry.
    /// `object` is the stored object: its source, and the controls of its code.
    fn group_object_bounds(
        &self,
        _object: &Node,
        _assets: Option<&Node>,
        _local_time: f64,
    ) -> Option<([f64; 3], [f64; 3])> {
        None
    }

    /// The 3D geometry service, or `None` when this host has none.
    fn geometry(&mut self) -> Option<&mut dyn crate::query3d::Geometry3d> {
        None
    }
    /// `PM.layerDefinition(definition)?.renderer`: the asset field of a mesh
    /// renderer definition, `None` for other definitions. The default knows
    /// the built-in OBJ model layer.
    fn mesh_asset_field(&self, definition: &JsString) -> Option<String> {
        (definition.as_str() == Some("powermove.3d.obj-model")).then(|| "assetId".to_owned())
    }
}

/// A host that answers nothing beyond the defaults.
pub struct NoHost;

impl LayerHost for NoHost {}

/// `PM.TYPE_META[type].pickable === false`.
fn unpickable(layer: &Node) -> bool {
    ["audio", "adjustment", "group"]
        .iter()
        .any(|t| is_type(layer, t))
}

fn content_get<'c>(d: &'c Content, key: &str) -> &'c JsValue {
    static UNDEFINED: JsValue = JsValue::Undefined;
    d.get(&JsString::from(key)).unwrap_or(&UNDEFINED)
}

/// `a || b` on JavaScript values, then `Number`.
fn or_number(a: &JsValue, b: &JsValue) -> f64 {
    if a.truthy() {
        a.to_number()
    } else {
        b.to_number()
    }
}

/// `pathGeometry`'s result: each path's values, its group matrix, and the
/// layer's path geometry.
pub type PathGeometry = (Vec<EvaluatedPath>, Vec<[f64; 6]>, PathLayer);

/// Evaluated values of one editable path (`pathValues`).
#[derive(Clone, Debug, PartialEq)]
pub struct EvaluatedPath {
    pub id: JsValue,
    /// `path.p` evaluated (raw JavaScript values).
    pub values: Content,
    /// Each vertex's `p` evaluated (`Number(...) || 0`).
    pub vertices: Vec<Vec<(JsString, f64)>>,
    pub geometry: Option<pm_model::schema::PathGeometry>,
    pub style: crate::vector::EvaluatedStyle,
}

impl EvaluatedPath {
    /// The geometry values `pm-vector` draws.
    pub fn path_values(&self) -> PathValues {
        let n = |k: &str| {
            let v = content_get(&self.values, k);
            if self.geometry.is_some() && matches!(v, JsValue::Undefined) {
                match k {
                    "scaleX" | "scaleY" | "fillOpacity" | "strokeOpacity" | "trimEnd" => 100.0,
                    "copies" => 1.0,
                    _ => 0.0,
                }
            } else {
                v.to_number()
            }
        };
        let vertex = |v: &Vec<(JsString, f64)>| {
            let get = |k: &str| {
                v.iter()
                    .find(|(key, _)| key.as_str() == Some(k))
                    .map_or(0.0, |(_, x)| *x)
            };
            Vertex {
                x: get("x"),
                y: get("y"),
                in_x: get("inX"),
                in_y: get("inY"),
                out_x: get("outX"),
                out_y: get("outY"),
            }
        };
        let fill_group = match content_get(&self.values, "fillGroup") {
            JsValue::Undefined | JsValue::Null => None,
            v => Some(v.to_js_string().to_string_lossy()),
        };
        let fill_rule = match content_get(&self.values, "fillRule") {
            JsValue::String(s) => match s.to_string_lossy().as_str() {
                "evenodd" => Some(pm_vector::path::FillRule::EvenOdd),
                "nonzero" => Some(pm_vector::path::FillRule::NonZero),
                _ => None,
            },
            _ => None,
        };
        PathValues {
            x: n("x"),
            y: n("y"),
            rotation: n("rotation"),
            scale_x: n("scaleX"),
            scale_y: n("scaleY"),
            closed: content_get(&self.values, "closed").truthy(),
            fill_enabled: content_get(&self.values, "fillEnabled").truthy()
                || (self.geometry.is_some()
                    && !self.values.contains_key(&JsString::from("fillEnabled"))),
            fill_opacity: n("fillOpacity"),
            stroke_width: n("strokeWidth"),
            stroke_opacity: n("strokeOpacity"),
            trim_start: n("trimStart"),
            trim_end: n("trimEnd"),
            trim_offset: n("trimOffset"),
            copies: n("copies"),
            repeat_x: n("repeatX"),
            repeat_y: n("repeatY"),
            repeat_rotation: n("repeatRotation"),
            fill_group,
            fill_rule,
            vertices: self.vertices.iter().map(vertex).collect(),
            geometry: self.geometry.clone(),
            stroke_style: self.style.stroke.clone(),
            stroke_align: self.style.align.clone(),
            fill_paint: self.style.fill.clone(),
            stroke_paint: self.style.stroke_paint.clone(),
            legacy_colors: Some(pm_vector::path::PathColors {
                fill: content_get(&self.values, "fill")
                    .to_js_string()
                    .to_string_lossy(),
                stroke: content_get(&self.values, "stroke")
                    .to_js_string()
                    .to_string_lossy(),
            }),
        }
    }
}

impl<'d> Scope<'_, 'd> {
    /// `pathValues(PM, layer, path, time, prefix)`.
    pub fn path_values(
        &mut self,
        layer: &'d Node,
        path: &'d Node,
        time: f64,
        prefix: &str,
    ) -> JsResult<EvaluatedPath> {
        self.path_values_noting(layer, path, time, Some(prefix), &mut true, false)
    }

    /// Evaluates one property value inside a path (or vertex), using the
    /// channel memo's prepared track / static entry when `from_doc` is true
    /// so animated paths avoid re-preparing tracks and formatting key strings.
    #[allow(clippy::too_many_arguments)]
    fn eval_path_value(
        &mut self,
        layer: &'d Node,
        value: Option<&'d Node>,
        time: f64,
        from_doc: bool,
        may_have_error: bool,
        fixed: &mut bool,
        make_key: impl FnOnce() -> String,
    ) -> JsResult<JsValue> {
        if !node::is_property(value) {
            return Ok(node::js_value_opt(value));
        }
        let mut make_key = Some(make_key);
        let mut cached_key: Option<String> = None;
        let has_err = if may_have_error {
            let k = cached_key.get_or_insert_with(|| (make_key.take().unwrap())());
            self.ev.has_channel_error(self.comp, layer, k)
        } else {
            false
        };
        if !has_err {
            if from_doc
                && let Some(prop) = value
                && let Some((v, is_static)) =
                    self.ev.memo_prop_no_error(self.comp, layer, prop, time)
            {
                if !is_static {
                    *fixed = false;
                }
                return Ok(v);
            }
            if let Some(v) = self.ev.static_channel_no_error(value) {
                return Ok(v);
            }
        }
        *fixed = false;
        let key = match cached_key {
            Some(k) => k,
            None => (make_key.take().unwrap())(),
        };
        self.channel_p(layer, value, time, &key)
    }

    /// [`Self::path_values`], clearing `fixed` when a channel it reads
    /// depends on the time.
    fn path_values_noting(
        &mut self,
        layer: &'d Node,
        path: &'d Node,
        time: f64,
        prefix: Option<&str>,
        fixed: &mut bool,
        from_doc: bool,
    ) -> JsResult<EvaluatedPath> {
        let mut owned_prefix: Option<String> = None;
        let may_have_path_err = if from_doc {
            self.ev.has_path_errors(self.comp, layer)
        } else {
            self.ev.has_layer_errors(self.comp, Some(layer))
        };
        let mut values = Content::new();
        let p = node::get_checked(Some(path), b"p")?;
        let preset = if node::truthy(node::member(node::member(p.node(), "path"), "legacyShape")) {
            *fixed = false;
            self.parametric_path_values(layer, time, true)?
        } else {
            None
        };
        if let Got::Node(p) = &p {
            if node::is_nullish(Some(p)) {
                return Err(JsThrow::type_error(
                    "Cannot convert undefined or null to object",
                ));
            }
            for (k, prop) in node::entries(p) {
                if k.as_str() == Some("path")
                    && (preset.is_some()
                        || node::truthy(node::member(prop.node(), "legacyVertices")))
                {
                    continue;
                }
                let v = self.eval_path_value(
                    layer,
                    prop.node(),
                    time,
                    from_doc,
                    may_have_path_err,
                    fixed,
                    || {
                        let pref = match prefix {
                            Some(p) => p,
                            None => owned_prefix.get_or_insert_with(|| {
                                let id = node::to_js_string(node::member(Some(path), "id"))
                                    .to_string_lossy();
                                format!("g.{id}")
                            }),
                        };
                        format!("{pref}.{}", k.to_string_lossy())
                    },
                )?;
                values.insert(k, v);
            }
        } else {
            return Err(JsThrow::type_error(
                "Cannot convert undefined or null to object",
            ));
        }
        let geometry = preset
            .as_ref()
            .and_then(|p| p.geometry.clone())
            .or_else(|| {
                values
                    .get(&JsString::from("path"))
                    .and_then(crate::vector::decode_geometry)
            });
        if let Some(contour) = geometry
            .as_ref()
            .and_then(|g| g.contours.as_ref())
            .and_then(|c| c.first())
        {
            values.insert(
                JsString::from("closed"),
                JsValue::Bool(contour.closed == Some(true)),
            );
        }
        let vertices = if let Some(geometry) = &geometry {
            geometry
                .contours
                .iter()
                .flatten()
                .flat_map(|c| c.points.iter().flatten())
                .map(|p| {
                    let v = crate::vector::vertex(p);
                    [
                        ("x", v.x),
                        ("y", v.y),
                        ("inX", v.in_x),
                        ("inY", v.in_y),
                        ("outX", v.out_x),
                        ("outY", v.out_y),
                        ("cornerRadius", p.corner_radius.unwrap_or_default()),
                    ]
                    .into_iter()
                    .map(|(key, v)| (JsString::from(key), v))
                    .collect()
                })
                .collect()
        } else if from_doc && let Some(kept) = self.ev.kept_path_vertices(self.comp, layer, path) {
            (*kept).clone()
        } else {
            let may_have_vert_err = if from_doc {
                may_have_path_err && self.ev.has_vertex_errors(self.comp, layer)
            } else {
                may_have_path_err
            };
            let mut vertices = Vec::new();
            let mut verts_fixed = true;
            let list = node::get_checked(Some(path), b"vertices")?;
            for v in node::array(list.node()).unwrap_or(&[]) {
                let mut out = Vec::new();
                if let Some(vp) = node::member(Some(v), "p") {
                    for (k, prop) in node::entries(vp) {
                        let value = self.eval_path_value(
                            layer,
                            prop.node(),
                            time,
                            from_doc,
                            may_have_vert_err,
                            &mut verts_fixed,
                            || {
                                let pref = match prefix {
                                    Some(p) => p,
                                    None => owned_prefix.get_or_insert_with(|| {
                                        let id = node::to_js_string(node::member(Some(path), "id"))
                                            .to_string_lossy();
                                        format!("g.{id}")
                                    }),
                                };
                                let vid = node::to_js_string(node::member(Some(v), "id"))
                                    .to_string_lossy();
                                format!("{pref}.v.{vid}.{}", k.to_string_lossy())
                            },
                        )?;
                        out.push((k, crate::scope::or0(value.to_number())));
                    }
                }
                vertices.push(out);
            }
            if !verts_fixed {
                *fixed = false;
            } else if from_doc {
                self.ev.keep_path_vertices(
                    self.comp,
                    layer,
                    path,
                    std::sync::Arc::new(vertices.clone()),
                );
            }
            vertices
        };
        let width = values
            .get(&JsString::from("strokeWidth"))
            .map_or(f64::NAN, JsValue::to_number);
        let mut style = self.vector_style(layer, Some(path), time, width)?;
        if let Some(preset) = preset {
            if node::member(Some(path), "strokeStyle").is_none() {
                style.stroke = preset.style.stroke.map(|mut stroke| {
                    stroke.width = width.max(0.0);
                    stroke
                });
                style.align = preset.style.align;
            }
            if node::member(Some(path), "fillPaint").is_none() {
                style.fill = preset.style.fill;
            }
            if node::member(Some(path), "strokePaint").is_none() {
                style.stroke_paint = preset.style.stroke_paint;
            }
        }
        let has_new_style = ["strokeStyle", "fillPaint", "strokePaint"]
            .iter()
            .any(|key| {
                node::member(Some(path), key).is_some()
                    || node::member(node::member(Some(layer), "d"), key).is_some()
            });
        let mut result = EvaluatedPath {
            id: node::js_value_opt(node::member(Some(path), "id")),
            values,
            vertices,
            geometry,
            style,
        };
        if has_new_style {
            *fixed = false;
        }
        if result.geometry.is_none()
            && node::array(node::member(Some(path), "vertices"))
                .unwrap_or_default()
                .iter()
                .any(|v| node::member(Some(v), "cornerRadius").is_some())
        {
            *fixed = false;
            let prefix = prefix
                .map(str::to_owned)
                .unwrap_or_else(|| format!("g.{}", result.id.to_js_string().to_string_lossy()));
            result.geometry = Some(self.legacy_path_geometry(layer, path, &result, time, &prefix)?);
        }
        Ok(result)
    }

    /// The values `groupMatrix` reads (main 2b1fa379a): only `path.p`'s
    /// transform keys, each `isProperty(value) ? PM.evP(...) : value`, and
    /// no vertices, so a nullish `path.p` throws reading `'x'`.
    fn transform_values(
        &mut self,
        layer: &'d Node,
        path: &'d Node,
        time: f64,
        prefix: &str,
    ) -> JsResult<EvaluatedPath> {
        let p = node::get_checked(Some(path), b"p")?;
        let p = match &p {
            Got::Node(p) => Some(*p),
            Got::Value(_) | Got::Undefined => None,
        };
        let mut values = Content::new();
        for key in ["x", "y", "rotation", "scaleX", "scaleY"] {
            let got = match p {
                Some(p) => node::get_checked(Some(p), key.as_bytes())?,
                // `path.p` undefined (a primitive's `p` included).
                None => node::get_checked(None, key.as_bytes())?,
            };
            let v = self.evaluated(layer, got.node(), time, &format!("{prefix}.{key}"))?;
            values.insert(JsString::from(key), v);
        }
        Ok(EvaluatedPath {
            id: node::js_value_opt(node::member(Some(path), "id")),
            values,
            vertices: Vec::new(),
            geometry: None,
            style: crate::vector::EvaluatedStyle::default(),
        })
    }

    /// Every editable path of a shape layer with its values (`d.paths`).
    pub fn layer_paths(&mut self, layer: &'d Node, time: f64) -> JsResult<Vec<EvaluatedPath>> {
        self.layer_paths_noting(layer, time, &mut true)
    }

    pub(crate) fn layer_paths_noting(
        &mut self,
        layer: &'d Node,
        time: f64,
        fixed: &mut bool,
    ) -> JsResult<Vec<EvaluatedPath>> {
        let d = node::get_checked(Some(layer), b"d")?;
        let paths = d.node().and_then(|d| node::member(Some(d), "paths"));
        let mut out = Vec::new();
        for path in node::array(paths).unwrap_or(&[]) {
            out.push(self.path_values_noting(layer, path, time, None, fixed, true)?);
        }
        if out.is_empty() && node::is_str(node::member(Some(layer), "type"), "shape") {
            if let Some(path) = self.parametric_path_values(layer, time, false)? {
                out.push(path);
                *fixed = false;
            }
        }
        Ok(out)
    }

    /// `groupMatrix` for each path, and the `rasterPaths` bounds.
    /// Kept across the frames of an unchanged document when no path channel
    /// depends on the time (`crate::channel_memo`), and within one frame's
    /// memoized scope for animated paths.
    pub fn path_geometry(&mut self, layer: &'d Node, time: f64) -> JsResult<PathGeometry> {
        Ok((*self.shared_path_geometry(layer, time)?).clone())
    }

    /// The evaluated path geometry shared by bounds and render planning.
    pub fn shared_path_geometry(
        &mut self,
        layer: &'d Node,
        time: f64,
    ) -> JsResult<std::sync::Arc<PathGeometry>> {
        if let Some(kept) = self.ev.kept_path_geometry(self.comp, layer) {
            return Ok(kept);
        }
        if let Some(kept) = self.local_memo.as_ref().and_then(|m| {
            m.path_geom
                .get(&(crate::scope::address(layer), time.to_bits()))
        }) {
            return Ok(kept.clone());
        }
        let mut fixed = true;
        let evaluated = self.layer_paths_noting(layer, time, &mut fixed)?;
        let d = node::member(Some(layer), "d");
        let stored = node::array(node::member(d, "paths")).unwrap_or(&[]);
        let nodes: Vec<PathNode> = evaluated
            .iter()
            .enumerate()
            .map(|(i, e)| PathNode {
                id: e.id.to_js_string().to_string_lossy(),
                parent: {
                    let p = node::member(stored.get(i), "parent");
                    node::string(p).map(|s| s.to_string_lossy())
                },
                values: e.path_values(),
            })
            .collect();
        let matrices = (0..nodes.len())
            .map(|i| pm_vector::path::group_matrix(&nodes, i).as_coeffs())
            .collect();
        let compound = node::truthy(node::member(d, "compound"));
        let fill_rule = if node::string(node::member(d, "fillRule"))
            .is_some_and(|s| s.to_string_lossy() == "evenodd")
        {
            pm_vector::path::FillRule::EvenOdd
        } else {
            pm_vector::path::FillRule::NonZero
        };
        let mut paths = PathLayer::new_with_options(&nodes, compound, fill_rule);
        if let Some(animated) = self.evaluate_vector_stack(layer, time, &paths, &nodes)? {
            fixed = false;
            paths = animated;
        } else if nodes.iter().any(|node| node.values.stroke_style.is_some()) {
            paths.refresh_bounds();
        }
        let geometry = std::sync::Arc::new((evaluated, matrices, paths));
        if fixed {
            self.ev
                .keep_path_geometry(self.comp, layer, geometry.clone());
        }
        if let Some(memo) = self.local_memo.as_mut() {
            memo.path_geom.insert(
                (crate::scope::address(layer), time.to_bits()),
                geometry.clone(),
            );
        }
        Ok(geometry)
    }

    /// `groupMatrix(PM, layer, path, time)` for a path outside `d.paths` (a
    /// detached copy): its own values, its parents looked up among the
    /// layer's paths by id, as the legacy recursion does. The detached path
    /// goes last in the list, so a stored path with the same id is still the
    /// one a parent lookup finds, and a lookup that reaches the detached path
    /// closes a cycle at its id (the identity), exactly as `seen` does today.
    pub fn detached_group_matrix(
        &mut self,
        layer: &'d Node,
        path: &'d Node,
        time: f64,
    ) -> JsResult<[f64; 6]> {
        let evaluated = self.layer_paths(layer, time)?;
        let d = node::member(Some(layer), "d");
        let stored = node::array(node::member(d, "paths")).unwrap_or(&[]);
        let parent_of =
            |s: &Node| node::string(node::member(Some(s), "parent")).map(|s| s.to_string_lossy());
        let mut nodes: Vec<PathNode> = evaluated
            .iter()
            .zip(stored)
            .map(|(e, s)| PathNode {
                id: e.id.to_js_string().to_string_lossy(),
                parent: parent_of(s),
                values: e.path_values(),
            })
            .collect();
        let id = node::to_js_string(node::member(Some(path), "id")).to_string_lossy();
        let own = self.transform_values(layer, path, time, &format!("g.{id}"))?;
        nodes.push(PathNode {
            id: own.id.to_js_string().to_string_lossy(),
            parent: parent_of(path),
            values: own.path_values(),
        });
        Ok(pm_vector::path::group_matrix(&nodes, nodes.len() - 1).as_coeffs())
    }

    /// Whether `sceneRuntime(PM, L, T)` exists for an extension layer and its
    /// scene has no background (`!runtime.scene.background`): a legacy scene
    /// layer whose environment has no background color, or a mesh
    /// definition layer with an asset and a falsy `background` parameter.
    pub fn backgroundless_scene(
        &mut self,
        layer: &'d Node,
        time: f64,
        host: &dyn LayerHost,
    ) -> JsResult<bool> {
        let d = node::member(Some(layer), "d");
        let definition = node::member(d, "definition");
        if node::is_str(definition, "powermove.3d.scene") {
            let scene = node::member(node::member(d, "data"), "scene");
            if !node::truthy(scene) {
                return Ok(false);
            }
            let background = node::member(node::member(scene, "environment"), "background");
            return Ok(!node::truthy(background));
        }
        let Some(field) = node::string(definition).and_then(|id| host.mesh_asset_field(id)) else {
            return Ok(false);
        };
        let params = node::member(d, "params");
        let background = match node::member(params, "background") {
            Some(prop) if node::truthy(Some(prop)) => {
                self.channel_p(layer, Some(prop), time, "x.background")?
            }
            _ => JsValue::from("#0C0D12"),
        };
        let asset = node::member(node::member(d, "data"), &field);
        Ok(node::truthy(asset) && !background.truthy())
    }

    /// `GL.bounds(L, T)` for any layer: `None` where the legacy answer is
    /// `null`.
    pub fn bounds(
        &mut self,
        layer: &'d Node,
        time: f64,
        measure: &mut dyn TextMeasure,
        host: &mut dyn LayerHost,
    ) -> JsResult<Option<Bounds>> {
        self.bounds_with_measure(layer, time, &mut Some(measure), host)
    }

    /// `GL.bounds` when the caller may not have a font service. Geometry
    /// without text needs no measure; text fails explicitly without one.
    pub fn bounds_with_measure(
        &mut self,
        layer: &'d Node,
        time: f64,
        measure: &mut Option<&mut dyn TextMeasure>,
        host: &mut dyn LayerHost,
    ) -> JsResult<Option<Bounds>> {
        let bounds = self.native_bounds(layer, time, measure, host)?;
        if Role3d::of(layer).is_some() {
            return Ok(bounds);
        }
        let Some(b) = bounds else {
            return Ok(None);
        };
        let offset = self.size_anchor_offset(layer, time)?;
        if offset.x == 0.0 && offset.y == 0.0 {
            return Ok(Some(b));
        }
        Ok(Some(Bounds {
            x0: b.x0 + offset.x,
            x1: b.x1 + offset.x,
            y0: b.y0 + offset.y,
            y1: b.y1 + offset.y,
            ax: b.ax - offset.x,
            ay: b.ay - offset.y,
            ..b
        }))
    }

    /// `nativeBounds(L, T)`.
    fn native_bounds(
        &mut self,
        layer: &'d Node,
        time: f64,
        measure: &mut Option<&mut dyn TextMeasure>,
        host: &mut dyn LayerHost,
    ) -> JsResult<Option<Bounds>> {
        match Role3d::of(layer) {
            Some(Role3d::Object) => return self.object_bounds3d(layer, time, host),
            Some(_) => return Ok(None),
            None => {}
        }
        if is_type(layer, "group") {
            return self.group_bounds_with_measure(layer, time, measure, host);
        }
        if is_type(layer, "extension") && self.backgroundless_scene(layer, time, host)? {
            return self.scene_bounds3d(layer, time, host);
        }
        let ty = node::to_js_string(node::member(Some(layer), "type"));
        let ty = ty.as_str().unwrap_or("");
        if ty == "captions" {
            let b = self.caption_bounds(layer, time, require_measure(measure)?)?;
            return Ok(Some(Bounds::sized(b.x0, b.y0, b.x1, b.y1, 0.0, 0.0)));
        }
        if ty == "text" {
            let r = self.text_raster(layer, time, require_measure(measure)?)?;
            let s = r.selection;
            return Ok(Some(Bounds {
                x0: s.x0,
                y0: s.y0,
                x1: s.x1,
                y1: s.y1,
                w: s.w,
                h: s.h,
                ax: r.anchor_x,
                ay: r.anchor_y,
                z: None,
            }));
        }
        if !matches!(
            ty,
            "solid" | "shader" | "extension" | "null" | "precomp" | "shape" | "image" | "video"
        ) {
            return Ok(None);
        }
        if ty == "shape" && (has_paths(layer)? || crate::vector::has_vector_additions(layer)) {
            let geometry = self.shared_path_geometry(layer, time)?;
            let (_, _, paths) = &*geometry;
            let b = paths.bounds;
            return Ok(Some(Bounds {
                x0: b.x0,
                y0: b.y0,
                x1: b.x1,
                y1: b.y1,
                w: b.w,
                h: b.h,
                ax: -b.x0,
                ay: -b.y0,
                z: None,
            }));
        }
        let d = self.ev.resolve_content(self.comp, layer, time)?;
        let (pw, ph) = (
            node::js_value_opt(self.project.member("w")),
            node::js_value_opt(self.project.member("h")),
        );
        let w_raw = content_get(&d, "w");
        let h_raw = content_get(&d, "h");
        let (w, h, ax, ay) = match ty {
            "shape" => {
                let shape = pm_vector::ShapeContent {
                    w: w_raw.to_number(),
                    h: h_raw.to_number(),
                    stroke: content_get(&d, "stroke").to_number(),
                    ..Default::default()
                };
                let g = pm_vector::ShapeRaster::new(&shape, 1.0);
                let s = g.selection;
                return Ok(Some(Bounds {
                    x0: s.x0,
                    y0: s.y0,
                    x1: s.x1,
                    y1: s.y1,
                    w: s.w,
                    h: s.h,
                    ax: g.w / 2.0,
                    ay: g.h / 2.0,
                    z: None,
                }));
            }
            "null" => {
                let w = if w_raw.truthy() {
                    w_raw.to_number()
                } else {
                    100.0
                };
                let h = if h_raw.truthy() {
                    h_raw.to_number()
                } else {
                    100.0
                };
                (w, h, 0.0, 0.0)
            }
            "image" | "video" => {
                let w = or_number(w_raw, &pw);
                let h = or_number(h_raw, &ph);
                (w, h, w / 2.0, h / 2.0)
            }
            _ => (or_number(w_raw, &pw), or_number(h_raw, &ph), 0.0, 0.0),
        };
        Ok(Some(Bounds {
            x0: -ax,
            y0: -ay,
            x1: w - ax,
            y1: h - ay,
            w,
            h,
            ax,
            ay,
            z: None,
        }))
    }

    /// `PM.groupBounds(group, time)`: the union of the active members' bounds
    /// (or origins) in the group's space.
    pub fn group_bounds(
        &mut self,
        group: &'d Node,
        time: f64,
        measure: &mut dyn TextMeasure,
        host: &mut dyn LayerHost,
    ) -> JsResult<Option<Bounds>> {
        self.group_bounds_with_measure(group, time, &mut Some(measure), host)
    }

    fn group_bounds_with_measure(
        &mut self,
        group: &'d Node,
        time: f64,
        measure: &mut Option<&mut dyn TextMeasure>,
        host: &mut dyn LayerHost,
    ) -> JsResult<Option<Bounds>> {
        if self.is_model_group(group)?
            && ParentSpace::placing(self.layers(), group) == ParentSpace::Scene
        {
            return self.model_group_bounds3d(group, time, host);
        }
        let gid = node::get(group, b"id").to_js();
        let mut children: Vec<(&'d Node, Option<Units3d>)> = Vec::new();
        let mut any_3d = self.is_3d_layer(group)?;
        for child in self.layers() {
            if is_type(child, "group") {
                continue;
            }
            let mut units = None;
            let mut below = child;
            let mut inside = false;
            for g in self.group_ancestors(child)? {
                units = Units3d::across(units, ParentSpace::of_group(below), self.comp_size());
                if crate::js_sem::strict_eq(&node::get(g, b"id").to_js(), &gid) {
                    inside = true;
                    break;
                }
                below = g;
            }
            if !inside || !self.active(child, time)? {
                continue;
            }
            any_3d |= flag(child, "threeD") || units.is_some();
            children.push((child, units));
        }
        if children.is_empty() {
            return Ok(None);
        }
        if any_3d {
            let m = self.world3d(group, time, false)?;
            let Some(inv) = crate::space3d::inverse3d(&m) else {
                return Ok(None);
            };
            let mut points: Vec<[f64; 3]> = Vec::new();
            for (child, units) in children {
                let mut inv = inv;
                if let Some(units) = &units {
                    inv = crate::space3d::multiply(&inv, &units.from);
                }
                // Studio boxes are already in group space. Projecting them
                // through the camera first would lose depth in mixed groups.
                if Role3d::of(child) == Some(Role3d::Object)
                    && let Some(b) = self.group_object_box(child, time, &inv, host)?
                {
                    points.extend([b.min, b.max]);
                    continue;
                }
                if units.is_some() && crate::parenting::in_scene_units(child) {
                    points.extend(
                        self.scene_extent3d(child, time, host)?
                            .iter()
                            .map(|p| transform_aim(&inv, p)),
                    );
                    continue;
                }
                let bounds = self.bounds_with_measure(child, time, measure, host)?;
                let world = self.world3d(child, time, false)?;
                let local = crate::space3d::multiply(&inv, &world);
                let apply3 = |x: f64, y: f64, z: f64| -> [f64; 3] {
                    [
                        local[0] * x + local[4] * y + local[8] * z + local[12],
                        local[1] * x + local[5] * y + local[9] * z + local[13],
                        local[2] * x + local[6] * y + local[10] * z + local[14],
                    ]
                };
                if let Some(b) = bounds {
                    let (z0, z1) = b.z.unwrap_or((0.0, 0.0));
                    let zs: &[f64] = if (z1 - z0).abs() > 1e-9 {
                        &[z0, z1]
                    } else {
                        &[z0]
                    };
                    for &z in zs {
                        for x in [b.x0, b.x1] {
                            for y in [b.y0, b.y1] {
                                points.push(apply3(x, y, z));
                            }
                        }
                    }
                } else if !is_type(child, "audio") {
                    points.push([local[12], local[13], local[14]]);
                }
            }
            if points.is_empty() {
                return Ok(None);
            }
            let fold = |f: fn(f64, f64) -> f64, start: f64, idx: usize| {
                points.iter().map(|p| p[idx]).fold(start, f)
            };
            let x0 = fold(js_min, f64::INFINITY, 0);
            let x1 = fold(js_max, f64::NEG_INFINITY, 0);
            let y0 = fold(js_min, f64::INFINITY, 1);
            let y1 = fold(js_max, f64::NEG_INFINITY, 1);
            let z0 = fold(js_min, f64::INFINITY, 2);
            let z1 = fold(js_max, f64::NEG_INFINITY, 2);
            let mut b = Bounds::sized(x0, y0, x1, y1, 0.0, 0.0);
            if z0.abs() > 1e-9 || z1.abs() > 1e-9 {
                b.z = Some((z0, z1));
            }
            return Ok(Some(b));
        }
        let m = self.world_matrix(group, time)?;
        let Some(inv) = invert(&m) else {
            return Ok(None);
        };
        let mut points: Vec<(f64, f64)> = Vec::new();
        for (child, _) in children {
            let bounds = self.bounds_with_measure(child, time, measure, host)?;
            let world = self.world_matrix(child, time)?;
            let local = mul(&inv, &world);
            if let Some(b) = bounds {
                for x in [b.x0, b.x1] {
                    for y in [b.y0, b.y1] {
                        points.push(apply(&local, x, y));
                    }
                }
            } else if !is_type(child, "audio") {
                points.push((local[4], local[5]));
            }
        }
        if points.is_empty() {
            return Ok(None);
        }
        let fold = |f: fn(f64, f64) -> f64, start: f64, sel: fn(&(f64, f64)) -> f64| {
            points.iter().map(sel).fold(start, f)
        };
        let x0 = fold(js_min, f64::INFINITY, |p| p.0);
        let x1 = fold(js_max, f64::NEG_INFINITY, |p| p.0);
        let y0 = fold(js_min, f64::INFINITY, |p| p.1);
        let y1 = fold(js_max, f64::NEG_INFINITY, |p| p.1);
        Ok(Some(Bounds::sized(x0, y0, x1, y1, 0.0, 0.0)))
    }

    /// What a group's bounds enclose of a member in scene units: the corners
    /// of an object's world box, or where a light, camera or null is.
    fn scene_extent3d(
        &mut self,
        layer: &'d Node,
        time: f64,
        host: &mut dyn LayerHost,
    ) -> JsResult<Vec<[f64; 3]>> {
        if Role3d::of(layer) == Some(Role3d::Object) {
            let id = node::to_js_string(node::member(Some(layer), "id")).to_string_lossy();
            if let Some(b) = self.object_boxes3d(&[id], time, host)?[0] {
                let corner = |n: usize| {
                    std::array::from_fn(|i| {
                        if n & (1 << i) == 0 {
                            b.min[i]
                        } else {
                            b.max[i]
                        }
                    })
                };
                return Ok((0..8).map(corner).collect());
            }
        }
        let w = self.world3d(layer, time, false)?;
        Ok(vec![[w[12], w[13], w[14]]])
    }

    /// `compositionOrderedLayers(PM, layers, T)` without the 3D camera depth
    /// sort of model blocks: blocks of 3D layers (objects, lights, cameras)
    /// keep their stack order, and other blocks are depth ordered. A pick
    /// does not depend on the order inside a model block (three.js answers
    /// the nearest object of the depth set).
    pub fn pick_order(&mut self, layers: &[&'d Node], time: f64) -> JsResult<Vec<&'d Node>> {
        if !layers.iter().any(|l| Role3d::of(l).is_some()) {
            return self.depth_ordered_layers(layers, time);
        }
        let mut out = Vec::with_capacity(layers.len());
        let mut start = 0;
        while start < layers.len() {
            let model = Role3d::of(layers[start]).is_some();
            let mut end = start + 1;
            while end < layers.len() && Role3d::of(layers[end]).is_some() == model {
                end += 1;
            }
            if model {
                out.extend_from_slice(&layers[start..end]);
            } else {
                out.extend(self.depth_ordered_layers(&layers[start..end], time)?);
            }
            start = end;
        }
        Ok(out)
    }

    /// `GL.pick(x, y, T, options)`: the top-most layer under a composition
    /// point.
    pub fn pick(
        &mut self,
        x: f64,
        y: f64,
        time: f64,
        options: &PickOptions<'_>,
        measure: &mut dyn TextMeasure,
        host: &mut dyn LayerHost,
    ) -> JsResult<Option<&'d Node>> {
        let layers: Vec<&'d Node> = self
            .layers()
            .iter()
            .filter(|l| match options.local_view {
                Some(ids) => {
                    Role3d::of(l) != Some(Role3d::Object)
                        || ids
                            .iter()
                            .any(|id| crate::js_sem::strict_eq(id, &node::get(l, b"id").to_js()))
                }
                None => true,
            })
            .collect();
        let (w, h) = self.project_size();
        for layer in self.pick_order(&layers, time)? {
            if !self.active(layer, time)? || unpickable(layer) {
                continue;
            }
            if let Some(focus) = options.focus_group {
                let focus_js = JsValue::String(focus.into());
                let in_focus = self
                    .group_ancestors(layer)?
                    .iter()
                    .any(|g| crate::js_sem::strict_eq(&node::get(g, b"id").to_js(), &focus_js));
                if !in_focus {
                    continue;
                }
            }
            if !options.include_locked
                && (flag(layer, "lock")
                    || self.group_ancestors(layer)?.iter().any(|g| flag(g, "lock")))
            {
                continue;
            }
            match Role3d::of(layer) {
                Some(Role3d::Object) => {
                    if self.pick_object3d(
                        layer,
                        x / w * 2.0 - 1.0,
                        1.0 - y / h * 2.0,
                        time,
                        host,
                    )? {
                        return Ok(Some(layer));
                    }
                    continue;
                }
                Some(_) => continue,
                None => {}
            }
            let Some(b) = self.bounds(layer, time, measure, host)? else {
                continue;
            };
            if self.plane_contains(layer, time, x, y, &b.rect())? {
                let scene =
                    is_type(layer, "extension") && self.backgroundless_scene(layer, time, host)?;
                if scene {
                    let Some(inverse) = inverse_plane(&self.plane_matrix(layer, time, false)?)
                    else {
                        continue;
                    };
                    let (px, py) = project_point(&inverse, x, y);
                    if !self.pick_scene3d(layer, px, py, time, host)? {
                        continue;
                    }
                }
                return Ok(Some(layer));
            }
        }
        Ok(None)
    }
}

/// `GL.pick` options.
#[derive(Clone, Copy, Debug, Default)]
pub struct PickOptions<'a> {
    /// `includeLocked`: locked layers (and layers in locked groups) can be picked.
    pub include_locked: bool,
    /// The editor's Local View set: object layers outside it are skipped.
    /// `None` outside Local View.
    pub local_view: Option<&'a [JsValue]>,
    /// Interactive group focus: only layers descending from this group are pickable.
    pub focus_group: Option<&'a str>,
}

fn require_measure<'a>(
    measure: &'a mut Option<&mut dyn TextMeasure>,
) -> JsResult<&'a mut dyn TextMeasure> {
    match measure {
        Some(measure) => Ok(&mut **measure),
        None => Err(JsThrow {
            kind: HOST_ONLY,
            message: "effect owner text measurement is unavailable".into(),
        }),
    }
}
