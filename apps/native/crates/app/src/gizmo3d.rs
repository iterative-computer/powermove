//! Viewer interaction for Studio 3D layers (3d-studio.md §2, §4–6): Free View
//! navigation, click-to-select by picking, move/rotate/scale handles and the
//! Light tool. Handles are drawn by the host from the worker's viewport model,
//! as engine overlay lines, on the frame they're pressed. Every drag is one
//! kernel gesture; navigation never edits the document or Undo.
use super::{GizmoSurface, Job, ViewFrame, set};
use crate::gizmo_layer::{Mark, Shape};
use gpui::*;
use pm_engine_service::{OverlayLine, studio::FreeView};
use pm_kernel::{Caller, Command, Request, Scene3dCommand, SelectionCall};
use pm_panel_studio3d::viewport::{Eye, Item, Scene};
use pm_scene3d::navigation::{
    Lens, ORBIT_STEP, Pose as View, Side, Vec3, add, cross, dolly, dot, length, mul, normalize,
    orbit, orbit_by, pan, side_view, sub, zoom_step,
};
use pm_scene3d::schema::Role;
use std::{
    cell::{Cell, RefCell},
    sync::Arc,
};

#[path = "gizmo_focus.rs"]
mod focus;

/// The longest a click waits for the engine to say what is under it, off the
/// Mac: while Vulkan's driver makes 3D's programs, the engine answers nobody.
const CLICK_WAITS: Option<std::time::Duration> = if cfg!(target_os = "macos") {
    None
} else {
    Some(std::time::Duration::from_millis(500))
};
/// Points of a smoothed mouse wheel that make one notch, as the 2D viewer's.
const NOTCH_POINTS: f32 = 40.;
/// Lines a plain mouse wheel reports for one notch: a list goes on by as many.
pub(crate) const NOTCH_LINES: f32 = if cfg!(target_os = "macos") { 1. } else { 3. };
/// The scroll being handled comes from a mouse wheel whose driver smooths it
/// (Logi Options+, many high-resolution wheels). It reports points, as a
/// trackpad does, but only fingers on a touch surface give a scroll phases.
/// AppKit keeps its last event: `delta` tells it from a scripted scroll (MCP),
/// which has none behind it and counts as a trackpad's. Linux says itself which
/// of the two scrolls, and its wheel reports lines.
fn smooth_wheel(#[cfg_attr(not(target_os = "macos"), allow(unused))] delta: Point<Pixels>) -> bool {
    #[cfg(test)]
    if let Some(wheel) = SMOOTH_WHEEL.with(Cell::get) {
        return wheel;
    }
    #[cfg(not(target_os = "macos"))]
    return false;
    #[cfg(target_os = "macos")]
    objc2::MainThreadMarker::new()
        .and_then(|mtm| objc2_app_kit::NSApplication::sharedApplication(mtm).currentEvent())
        .is_some_and(|e| from_wheel(&e, delta))
}
/// `event` is the scroll of `delta`, and a wheel's rather than a trackpad's.
#[cfg(target_os = "macos")]
pub(crate) fn from_wheel(event: &objc2_app_kit::NSEvent, delta: Point<Pixels>) -> bool {
    use objc2_app_kit::{NSEventPhase, NSEventType};
    event.r#type() == NSEventType::ScrollWheel
        && event.phase() == NSEventPhase::None
        && event.momentumPhase() == NSEventPhase::None
        && delta.x == px(event.scrollingDeltaX() as f32)
        && delta.y == px(event.scrollingDeltaY() as f32)
}
#[cfg(test)]
thread_local! {
    /// Tests stand in for the mouse (`None`: ask AppKit).
    pub(crate) static SMOOTH_WHEEL: Cell<Option<bool>> = const { Cell::new(None) };
}

/// The viewer's 3D tool (UI state `studioTool`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tool {
    #[default]
    Move,
    Rotate,
    Scale,
    Orbit,
    Pan,
    Zoom,
    Light,
}
impl Tool {
    pub fn parse(s: Option<&str>) -> Self {
        match s {
            Some("rotate") => Self::Rotate,
            Some("scale") => Self::Scale,
            Some("orbit") => Self::Orbit,
            Some("pan") => Self::Pan,
            Some("zoom") => Self::Zoom,
            Some("light") => Self::Light,
            _ => Self::Move,
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Handle {
    Axis(usize),
    /// Inside the object: move in the view plane.
    Plane,
    /// The square between two axes: move in that plane (index of its normal).
    Pair(usize),
    Ring(usize),
    Uniform,
    /// A light's marker (index into the scene's items): pressing selects the
    /// light and dragging moves it in the view plane, as Electron's markers.
    /// `true` while pinned to the visible edge, where it only selects.
    Marker(usize, bool),
    /// A selected light's aim point (◆): dragging moves its target.
    Target(usize),
}
/// A light marker's radius, in points.
const MARKER: f64 = 9.5;
/// Where a light's marker sits in composition pixels, and the outward
/// direction when it is pinned to the edge of the visible area `vis`
/// (`[x0, y0, x1, y1]`) because the light is outside it or behind the eye.
fn marker_place(
    eye: &Eye,
    p: Vec3,
    vis: [f64; 4],
    margin: f64,
) -> Option<([f64; 2], Option<[f64; 2]>)> {
    let inner = [
        vis[0] + margin,
        vis[1] + margin,
        vis[2] - margin,
        vis[3] - margin,
    ];
    if inner[2] <= inner[0] || inner[3] <= inner[1] {
        return None;
    }
    let c = [(inner[0] + inner[2]) / 2., (inner[1] + inner[3]) / 2.];
    let dir = match eye.project(p) {
        Some((q, _))
            if q[0] >= inner[0] && q[0] <= inner[2] && q[1] >= inner[1] && q[1] <= inner[3] =>
        {
            return Some((q, None));
        }
        Some((q, _)) => [q[0] - c[0], q[1] - c[1]],
        None => {
            let (r, u) = eye.right_up();
            let v = sub(p, eye.pose.position);
            [dot(v, r), -dot(v, u)]
        }
    };
    let l = dir[0].hypot(dir[1]);
    let d = if l < 1e-9 {
        [0., 1.]
    } else {
        [dir[0] / l, dir[1] / l]
    };
    let (hw, hh) = ((inner[2] - inner[0]) / 2., (inner[3] - inner[1]) / 2.);
    let t = (hw / d[0].abs().max(1e-9)).min(hh / d[1].abs().max(1e-9));
    Some(([c[0] + d[0] * t, c[1] + d[1] * t], Some(d)))
}
/// A light's emitter frame, as the renderer builds it: `dir` toward the
/// target, `side` level with the floor, `up` across both.
fn emitter_basis(pivot: Vec3, target: Vec3) -> (Vec3, Vec3, Vec3) {
    let dir = normalize(sub(target, pivot));
    let mut side = cross(dir, [0., 1., 0.]);
    if length(side) < 1e-3 {
        side = [1., 0., 0.];
    }
    let side = normalize(side);
    (dir, side, cross(dir, side))
}
/// `v` turned `deg` degrees about the unit axis `k` (Rodrigues).
fn turn(v: Vec3, k: Vec3, deg: f64) -> Vec3 {
    let (s, c) = deg.to_radians().sin_cos();
    add(
        add(mul(v, c), mul(cross(k, v), s)),
        mul(k, dot(k, v) * (1. - c)),
    )
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Nav {
    Orbit,
    Pan,
    Dolly,
}
struct NavDrag {
    mode: Nav,
    was_free: bool,
    prev_free: Option<View>,
    had_cam_nav: bool,
    start: View,
    origin: Point<Pixels>,
}
struct Drag {
    handle: Handle,
    origin: [f64; 2],
    screen: Point<Pixels>,
    eye: Eye,
    pivot: Vec3,
    /// The grabbed surface may be closer to the eye than the pivot.
    grab_units_per_pixel: f64,
    /// World length of one handle (axis length), for scaling deltas.
    length: f64,
    items: Vec<Item>,
    part: Option<pm_scene3d::geometry::PartPlacement>,
    active: bool,
    time: f64,
    /// How far a move has carried the pivot, so the handle follows.
    offset: Vec3,
    /// The handle axes when the press began (scene or object).
    basis: [Vec3; 3],
    /// The press, for a click that lands inside the selected object's box: it
    /// selects what is under it.
    click: Option<super::Press>,
}
struct LightOrbit {
    id: String,
    start: View,
    origin: Point<Pixels>,
    active: bool,
    time: f64,
}
/// A flight: the model, where it began, and the hooks that hold the
/// keyboard and the frame clock while it lasts.
/// Navigation through the shot camera (Blender's Lock Camera to View): the
/// camera is written once, when the gesture settles.
pub(super) struct CamNav {
    start: View,
    prev_free: Option<View>,
    /// Each new input restarts the settle timer; only the newest one stores.
    generation: u64,
    _settle: Option<Task<()>>,
}
/// After the last wheel notch, trackpad scroll or view key, the camera move
/// is stored this long later (one undo step for the whole burst).
const SETTLE: std::time::Duration = std::time::Duration::from_millis(400);
/// One pan step (Ctrl+wheel, Shift+wheel, Ctrl+numpad), a share of the
/// viewer's height.
const PAN_STEP: f64 = 0.1;
pub(super) struct FlyRun {
    pub(super) fly: super::fly::Fly,
    /// It began looking through the shot camera: confirm stores the flight
    /// on that camera; otherwise only the editor view moves.
    camera: bool,
    was_free: bool,
    prev_free: Option<View>,
    last: std::time::Instant,
    pointer_lock: crate::infinite_drag::PointerLock,
    _keys: Option<Subscription>,
    _clock: Option<Task<()>>,
    window_activation: Option<Subscription>,
    capture: Option<std::rc::Rc<std::cell::Cell<bool>>>,
}
impl Drop for FlyRun {
    fn drop(&mut self) {
        if let Some(capture) = &self.capture {
            capture.set(false);
        }
    }
}
#[derive(Default)]
pub struct State {
    pub scene: Option<Arc<Scene>>,
    /// The 3D layers in the selection.
    pub selected: Vec<String>,
    pub(super) part: Option<pm_scene3d::geometry::PartPlacement>,
    /// Model part highlighted live while hovering rows in the part picker or
    /// sweeping the cursor in Viewport Pick Mode.
    pub(super) hovered_part: Option<pm_scene3d::geometry::PartPlacement>,
    pub(super) hovered_part_seq: u64,
    /// The layer a click would select, outlined faintly.
    pub(super) hovered: Option<String>,
    /// One surface question at a time; the newest place is asked next.
    hover_asking: bool,
    hover_next: Option<[f64; 2]>,
    /// Rises when the pointer leaves or presses: an answer to an older
    /// question outlines nothing.
    hover_turn: u64,
    /// When `Some(layer_id)`, single-clicking in the 3D viewport picks a part
    /// of that model and hovers highlight parts under the cursor.
    pub(super) part_pick: Option<String>,
    pub(super) focus_pick: Option<String>,
    focus_sequence: u64,
    guide: Option<focus::Guide>,
    pub tool: Tool,
    /// Looking through Free View rather than the shot (UI state `studioLook`).
    pub free_look: bool,
    /// A look this viewer chose, until its write is over ([`Self::settled`]):
    /// an older publication must not snap the view back meanwhile.
    pub look_pending: Option<bool>,
    pub free: Option<View>,
    /// The composition the scene belongs to: switching compositions brings
    /// back that composition's own 2D/3D choice (`studioLookByComp`).
    pub comp: Option<String>,
    /// Handles follow the object's own axes (UI state `studioAxes`).
    pub object_axes: bool,
    /// The Light panel's kind to add and whether Add is armed (UI state
    /// `studioLightKind`, `studioLightAdd`).
    pub light_kind: String,
    pub light_add: bool,
    /// How a click aims the selected light (UI state `studioLightAim`):
    /// `reflect` puts its highlight there, `direct` faces it there, `orbit`
    /// drags it around what it lights.
    pub light_aim: String,
    light_orbit: Option<LightOrbit>,
    /// Fly navigation in progress (Shift+`).
    fly: Option<FlyRun>,
    ui_write: RefCell<Option<async_channel::Receiver<()>>>,
    ui_writes: Cell<u64>,
    /// Navigating in camera view: the move previews here and is stored on
    /// the shot camera, as one undo step, when the gesture ends.
    cam_nav: Option<CamNav>,
    /// While a confirmed Fly/camera-nav transaction is committing to the
    /// kernel, keep displaying the confirmed pose instead of flashing back to
    /// the pre-flight camera; `(was_free, prev_free)` is restored once landed.
    pub(super) camera_commit_return: Option<(bool, Option<View>)>,
    /// The handle under the pointer, drawn in text colour (§5).
    pub(super) hover: Option<Handle>,
    nav: Option<NavDrag>,
    drag: Option<Drag>,
}
fn rgb(c: u32) -> [f32; 4] {
    let ch = |s: u32| ((c >> s) & 255) as f32 / 255.;
    [ch(16), ch(8), ch(0), 1.]
}
const AXES: [Vec3; 3] = [[1., 0., 0.], [0., 1., 0.], [0., 0., 1.]];
fn dist_segment(p: [f64; 2], a: [f64; 2], b: [f64; 2]) -> f64 {
    let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
    let l2 = dx * dx + dy * dy;
    let t = if l2 < 1e-12 {
        0.
    } else {
        (((p[0] - a[0]) * dx + (p[1] - a[1]) * dy) / l2).clamp(0., 1.)
    };
    (p[0] - a[0] - t * dx).hypot(p[1] - a[1] - t * dy)
}
/// Transform a world-space displacement vector into a parent's local space.
fn parent_vector(parent_world: [f64; 16], w: Vec3) -> Vec3 {
    if let Ok(inv) = pm_scene3d::geometry::inverse(parent_world) {
        let a = pm_scene3d::render::gltf::math::apply(&inv, w);
        let o = pm_scene3d::render::gltf::math::apply(&inv, [0.; 3]);
        sub(a, o)
    } else {
        w
    }
}
/// The parent matrix includes the pixel bridge for both flat and extruded artwork.
fn channel_delta(item: &Item, w: Vec3) -> Vec3 {
    parent_vector(item.parent_world, w)
}
/// The item's oriented world axes (accounting for any rotated parent null).
fn world_basis(item: &Item) -> [Vec3; 3] {
    if item.pixels.is_some() && !item.is_plane {
        return object_basis(item.rotation);
    }
    let m = &item.world;
    let cols = [
        [m[0], m[1], m[2]],
        [m[4], m[5], m[6]],
        [m[8], m[9], m[10]],
    ];
    if cols.iter().all(|c| length(*c) > 1e-6) {
        cols.map(normalize)
    } else {
        object_basis(item.rotation)
    }
}
/// The layer's own axes: the columns of Rz·Ry·Rx, the order the
/// evaluator composes `rotation`, `rotation.y` and `rotation.x`.
pub(super) fn object_basis(rotation: Vec3) -> [Vec3; 3] {
    let (x, y, z) = (
        rotation[0].to_radians(),
        rotation[1].to_radians(),
        rotation[2].to_radians(),
    );
    let (sx, cx) = x.sin_cos();
    let (sy, cy) = y.sin_cos();
    let (sz, cz) = z.sin_cos();
    // R = Rz * Ry * Rx; column i is where axis i points.
    let m = [
        [cz * cy, cz * sy * sx - sz * cx, cz * sy * cx + sz * sx],
        [sz * cy, sz * sy * sx + cz * cx, sz * sy * cx - cz * sx],
        [-sy, cy * sx, cy * cx],
    ];
    std::array::from_fn(|c| [m[0][c], m[1][c], m[2][c]])
}
/// Points around the ring perpendicular to `basis[axis]`, radius `r`.
fn ring(pivot: Vec3, basis: &[Vec3; 3], axis: usize, r: f64, n: usize) -> Vec<Vec3> {
    let (u, v) = (basis[(axis + 1) % 3], basis[(axis + 2) % 3]);
    (0..=n)
        .map(|i| {
            let a = i as f64 / n as f64 * std::f64::consts::TAU;
            add(pivot, add(mul(u, r * a.cos()), mul(v, r * a.sin())))
        })
        .collect()
}
impl State {
    pub fn active(&self) -> bool {
        self.scene.is_some()
    }
    /// The choices written so far, once every write is over: what is
    /// published now is then no older than the last of them.
    pub(super) fn settled(&self) -> Option<u64> {
        let over = self.ui_write.borrow().as_ref().is_none_or(|write| write.is_closed());
        over.then(|| self.ui_writes.get())
    }
    pub fn busy(&self) -> bool {
        self.nav.is_some()
            || self.drag.is_some()
            || self.light_orbit.is_some()
            || self.fly.is_some()
            || self.cam_nav.is_some()
    }
    pub(super) fn pointer_drag_held(&self) -> bool {
        self.nav.is_some() || self.drag.is_some() || self.light_orbit.is_some()
    }
    fn view(&self) -> Option<View> {
        let scene = self.scene.as_ref()?;
        Some(if self.free_look {
            self.free.unwrap_or_else(|| scene.editor_pose())
        } else {
            scene.shot
        })
    }
    fn editing_camera(&self) -> bool {
        self.cam_nav.is_some()
            || self.fly.as_ref().is_some_and(|run| run.camera)
            || self.camera_commit_return.is_some()
    }
    fn nav_lens(&self, scene: &Scene) -> Lens {
        if self.editing_camera() {
            scene.lens
        } else {
            scene.editor_lens
        }
    }
    pub(super) fn eye(&self) -> Option<Eye> {
        let scene = self.scene.as_ref()?;
        let mut eye = scene.eye(self.free_look.then(|| self.view()).flatten());
        if self.editing_camera() {
            eye.lens = scene.lens;
        }
        Some(eye)
    }
    /// Unlocked selected items the current tool can move.
    fn movable(&self) -> Vec<Item> {
        let Some(scene) = &self.scene else {
            return vec![];
        };
        scene
            .items
            .iter()
            .filter(|i| {
                self.selected.contains(&i.id) && !i.locked && (self.free_look || !i.is_plane)
            })
            .filter(|i| match (i.role, i.light.as_deref(), self.tool) {
                // Blender-style lights: Point moves; Sun moves & rotates;
                // Area & Spot move, rotate, and scale (width/height or cone spread).
                (Role::Light, Some("sun"), Tool::Scale) => false,
                (Role::Light, Some("point"), Tool::Rotate | Tool::Scale) => false,
                (Role::Light, Some("area" | "spot"), Tool::Scale) => true,
                (Role::Light, _, Tool::Scale) => false,
                _ => true,
            })
            .cloned()
            .map(|mut item| {
                if let Some(part) = &self.part {
                    item.pivot = part.pivot;
                    if let Some(bounds) = part.bounds {
                        item.bounds = bounds;
                    }
                }
                item
            })
            .collect()
    }
    /// Handle axes: the scene's, or with Object Axes the first selected
    /// layer's own.
    pub(super) fn basis(&self) -> [Vec3; 3] {
        if let Some(part) = &self.part
            && (self.object_axes || self.tool == Tool::Rotate)
        {
            let m = &part.layer_world;
            return [
                normalize([m[0], m[1], m[2]]),
                normalize([m[4], m[5], m[6]]),
                normalize([m[8], m[9], m[10]]),
            ];
        }
        match self.movable().first() {
            Some(item) if self.object_axes => world_basis(item),
            _ => AXES,
        }
    }
    fn pivot(items: &[Item]) -> Option<Vec3> {
        if items.is_empty() {
            return None;
        }
        let sum = items.iter().fold([0.; 3], |a, i| add(a, i.pivot));
        Some(mul(sum, 1. / items.len() as f64))
    }
}

impl GizmoSurface {
    /// The viewer worker sees this viewer's Free View, or the shot.
    pub(super) fn studio_push_view(&mut self, cx: &mut Context<Self>) {
        let view = if self.studio.free_look {
            self.studio.free.map(|v| {
                let shot = self.studio.scene.as_ref().filter(|_| self.studio.editing_camera());
                let shot_ortho = shot.is_some_and(|s| matches!(s.lens, Lens::Orthographic { .. }));
                let zoom = shot.map_or(v.zoom, |s| s.shot_preview_zoom(v));
                FreeView {
                    ortho: v.ortho || shot_ortho,
                    roll: v.roll,
                    eye: v.position,
                    target: v.target,
                    zoom,
                }
            })
        } else {
            None
        };
        self.host.studio_shape(self.studio_free(), cx);
        self.host.studio_view(view, cx);
    }
    /// Writes a viewer UI key (`studioLook`, `studioTool`): not the document.
    pub(super) fn studio_ui(&self, key: &'static str, value: &'static str, cx: &mut Context<Self>) {
        self.studio_ui_fields([(key, value)], cx);
    }
    fn studio_ui_fields<const N: usize>(
        &self,
        fields: [(&'static str, &'static str); N],
        cx: &mut Context<Self>,
    ) {
        let (kernel, project) = (self.kernel.clone(), self.project.clone());
        // A quick confirm or cancel must be published after entering Fly.
        let (finished, pending) = async_channel::bounded(1);
        let previous = self.studio.ui_write.replace(Some(pending));
        self.studio.ui_writes.set(self.studio.ui_writes.get() + 1);
        cx.background_executor()
            .spawn(async move {
                let _finished = finished;
                if let Some(previous) = previous {
                    let _ = previous.recv().await;
                }
                // Another write of the project's view may land in between.
                for _ in 0..8 {
                    let Some(p) = kernel.published(&project) else {
                        return;
                    };
                    let state = kernel.state();
                    let mut ui = state.ui.get(&project).unwrap_or(&p.ui_state).clone();
                    let Some(viewer) = ui.viewer.as_object_mut() else {
                        return;
                    };
                    let mut changed = false;
                    for (key, value) in fields {
                        if viewer.get(key).and_then(pm_model::Value::as_str) != Some(value) {
                            viewer.insert(key, value.into());
                            changed = true;
                        }
                        // Remember 2D/3D separately for each composition.
                        if key == "studioLook" {
                            let comp = p.snapshot.render_comp();
                            let mut by_comp = viewer
                                .get("studioLookByComp")
                                .and_then(pm_model::Value::as_object)
                                .cloned()
                                .unwrap_or_default();
                            if by_comp.get(comp.as_str()).and_then(pm_model::Value::as_str)
                                != Some(value)
                            {
                                by_comp.insert(comp.as_str(), value.into());
                                viewer.insert("studioLookByComp", pm_model::Value::Object(by_comp));
                                changed = true;
                            }
                        }
                    }
                    if !changed {
                        return;
                    }
                    let written = kernel
                        .state_transaction(pm_kernel::state::StateTransaction {
                            expected_revision: Some(state.revision),
                            ops: vec![pm_kernel::state::StateOp::UiDocument {
                                project: project.clone(),
                                document: p.snapshot.doc_id,
                                next: ui,
                            }],
                        })
                        .await;
                    if !matches!(
                        written,
                        Some(Err(pm_kernel::KernelFailure::Storage(m)))
                            if m == pm_kernel::state::STATE_CHANGED
                    ) {
                        return;
                    }
                }
            })
            .detach();
    }
    /// Switch to Free View, starting from the shot.
    fn studio_go_free(&mut self, cx: &mut Context<Self>) {
        if self.host.playing(cx) && self.studio.free.is_none() && !self.studio.free_look {
            // The scene at hand is of where playback began. The shot is read
            // where it is now, and the view opens on that.
            self.studio.look_pending = Some(true);
            self.studio_ui("studioLook", "free", cx);
            self.refresh(cx);
            return;
        }
        if !self.studio.free_look {
            self.studio.free_look = true;
            self.studio.look_pending = Some(true);
            if self.studio.free.is_none() {
                self.studio.free = self.studio.scene.as_ref().map(|s| s.editor_pose());
            }
            self.studio_ui("studioLook", "free", cx);
        }
    }
    /// A viewer 3D setting from View ▸ 3D (`look`, `tool`, `axes`, `views`,
    /// `tier`) or `frame`, as the viewer bar's controls write it.
    pub fn studio_setting(&mut self, group: &str, value: &str, cx: &mut Context<Self>) {
        const LOOKS: &[&str] = &["camera", "free"];
        const TOOLS: &[&str] = &["move", "rotate", "scale", "orbit", "pan", "zoom", "light"];
        const AXES_: &[&str] = &["scene", "object"];
        const VIEWS: &[&str] = &["1", "2", "4"];
        const TIERS: &[&str] = &["fast", "live", "refine"];
        // A camera move still settling is stored before the look changes.
        if group == "look" && !self.studio.active() {
            return;
        }
        if group == "look" {
            self.studio_cam_nav_end(true, cx);
        }
        // View ▸ 2D / 3D (0, numpad 0): the composition through its camera,
        // or the scene's editor view (Blender's camera view toggle).
        let value = match (group, value) {
            ("look", "toggle") if !self.studio.active() => return,
            ("look", "toggle") if self.studio.look_pending.unwrap_or(self.studio.free_look) => "camera",
            ("look", "toggle") => "free",
            _ => value,
        };
        let (key, allowed) = match group {
            "frame" => return self.studio_frame(cx),
            "fly" => return self.studio_fly_start(cx),
            "nav" => return self.studio_nav_key(value, cx),
            "look" => ("studioLook", LOOKS),
            "tool" => ("studioTool", TOOLS),
            "axes" => ("studioAxes", AXES_),
            "views" => ("studioViews", VIEWS),
            "tier" => ("studioTier", TIERS),
            _ => return,
        };
        if let Some(v) = allowed.iter().find(|a| **a == value) {
            if key == "studioLook" {
                // Resolve Toggle before cancelling: Fly restores its starting
                // view, but the choice refers to the view currently on screen.
                self.studio_fly_end(false, cx);
            }
            if key == "studioLook" && *v == "free" {
                self.studio.camera_commit_return = None;
                self.studio_go_free(cx);
                self.studio_push_view(cx);
                self.draw(cx);
                return;
            }
            if key == "studioLook"
                && *v == "camera"
                && self.studio.look_pending.unwrap_or(self.studio.free_look)
            {
                // View camera: back to the shot at once, not when the write lands.
                self.studio.camera_commit_return = None;
                self.studio.free_look = false;
                self.studio.look_pending = Some(false);
                self.studio_push_view(cx);
                self.draw(cx);
            }
            self.studio_ui(key, v, cx);
        }
    }
    /// Looking through Free View in a 3D composition: the viewer fills its
    /// whole body with the editor view.
    pub fn studio_free(&self) -> bool {
        // Flying through the shot camera keeps the shot's framing.
        self.studio.active()
            && self.studio.free_look
            && !self.studio.editing_camera()
    }
    /// Where a light's marker and its ◆ target sit, in composition pixels,
    /// with the whole composition in view (tests drive them as a person would).
    #[cfg(test)]
    pub(crate) fn studio_light_points(&self, id: &str) -> Option<([f64; 2], Option<[f64; 2]>)> {
        let scene = self.studio.scene.as_ref()?;
        let eye = self.studio.eye()?;
        let item = scene.items.iter().find(|i| i.id == id)?;
        let (m, _) = marker_place(
            &eye,
            item.pivot,
            [0., 0., scene.width, scene.height],
            MARKER + 6.,
        )?;
        Some((m, item.target.and_then(|t| eye.project(t)).map(|p| p.0)))
    }
    /// Every choice of view is written (tests).
    #[cfg(test)]
    pub(crate) fn studio_settled(&self) -> bool {
        self.studio.settled().is_some()
    }
    /// Keeps choices of view from being written until this is dropped (tests).
    #[cfg(test)]
    pub(crate) fn studio_hold_writes(&self) -> async_channel::Sender<()> {
        let (hold, held) = async_channel::bounded(1);
        self.studio.ui_write.replace(Some(held));
        hold
    }
    /// The project is being read (tests).
    #[cfg(test)]
    pub(crate) fn rereading(&self) -> bool {
        self.reread.in_flight()
    }
    /// The editor view's pose while looking around (tests).
    #[cfg(test)]
    pub(crate) fn studio_free_pose(&self) -> Option<View> {
        self.studio.free_look.then_some(self.studio.free).flatten()
    }
    /// Tests: adjust speed by `notches` and move forward for `seconds` without
    /// the frame clock.
    #[cfg(test)]
    pub(crate) fn studio_fly_advance(&mut self, notches: f64, seconds: f64, cx: &mut Context<Self>) {
        if let Some(run) = self.studio.fly.as_mut() {
            if notches >= 0. {
                run.fly.adjust_speed(notches);
                run.fly.held.set("w", true);
            } else {
                run.fly.adjust_speed(-notches);
                run.fly.held.set("s", true);
            }
            let steps = (seconds / 0.1).round().max(1.) as usize;
            let dt = seconds / steps as f64;
            for _ in 0..steps {
                run.fly.tick(dt);
            }
            run.fly.held.set("w", false);
            run.fly.held.set("s", false);
            self.studio.free = Some(run.fly.pose());
            self.studio_push_view(cx);
        }
    }
    /// Flying (Shift+`): every other shortcut waits.
    pub fn studio_flying(&self) -> bool {
        self.studio.fly.is_some()
    }
    /// Share the modal state with the shell's native key monitor.
    pub fn set_fly_capture(&mut self, capture: std::rc::Rc<std::cell::Cell<bool>>) {
        capture.set(self.studio_flying());
        self.fly_capture = Some(capture);
    }
    pub fn studio_focus_fly(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(run) = self.studio.fly.as_mut() {
            let focus = self.focus.get_or_insert_with(|| cx.focus_handle()).clone();
            if !focus.is_focused(window) {
                window.focus(&focus, cx);
            }
            run.window_activation.get_or_insert_with(|| {
                cx.observe_window_activation(window, |surface, window, cx| {
                    if !window.is_window_active() {
                        surface.studio_fly_end(false, cx);
                    }
                })
            });
        }
    }
    /// Shift+`: start flying from the view on screen, the shot camera's or
    /// the editor view's (Blender's Fly navigation).
    pub fn studio_fly_start(&mut self, cx: &mut Context<Self>) {
        // A camera move still settling is stored first.
        self.studio_cam_nav_end(true, cx);
        if self.studio.fly.is_some() || self.studio.busy() {
            return;
        }
        let Some(scene) = self.studio.scene.clone() else {
            return;
        };
        let start = self.studio.view().unwrap_or(scene.shot);
        let (was_free, prev_free) = self
            .studio
            .camera_commit_return
            .take()
            .unwrap_or((self.studio.free_look, self.studio.free));
        // Fly in the editor view; through the camera it is stored on confirm.
        let camera = !was_free && scene.has_camera;
        self.studio.free_look = true;
        if !camera {
            self.studio.look_pending = Some(true);
        }
        self.studio.free = Some(start);
        let this = cx.entity().downgrade();
        let keys = cx.intercept_keystrokes(move |event, window, cx| {
            if !window.is_window_active() {
                return;
            }
            if let Some(this) = this.upgrade()
                && this.read(cx).studio_flying()
            {
                // Fly mode is modal: even if GPUI focus moved to another panel
                // or button (such as clicking the Fly toggle), keep delivering
                // WASD / Q / E / Esc / Enter to the flight controller and pull
                // focus back onto `#viewer-gizmos` so KeyUp stops motion cleanly.
                if let Some(focus) = this.read(cx).focus.clone()
                    && !focus.is_focused(window)
                {
                    window.focus(&focus, cx);
                }
                this.update(cx, |s, cx| s.studio_fly_key(&event.keystroke, true, cx));
                cx.stop_propagation();
            }
        });
        let clock = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(16))
                    .await;
                let Ok(going) = this.update(cx, |s, cx| s.studio_fly_tick(cx)) else {
                    break;
                };
                if !going {
                    break;
                }
            }
        });
        self.studio.fly = Some(FlyRun {
            fly: super::fly::Fly::new(start),
            camera,
            was_free,
            prev_free,
            last: std::time::Instant::now(),
            pointer_lock: crate::infinite_drag::PointerLock::engage(),
            _keys: Some(keys),
            _clock: Some(clock),
            window_activation: None,
            capture: self.fly_capture.clone(),
        });
        if let Some(capture) = &self.fly_capture {
            capture.set(true);
        }
        self.cursor = CursorStyle::Crosshair;
        // Switch the viewer controls and show the fly keys together.
        if camera {
            self.studio_ui("studioFly", "on", cx);
        } else {
            self.studio_ui_fields([("studioLook", "free"), ("studioFly", "on")], cx);
        }
        self.studio_push_view(cx);
        self.draw(cx);
        cx.notify();
    }
    fn studio_fly_tick(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(run) = self.studio.fly.as_mut() else {
            return false;
        };
        let now = std::time::Instant::now();
        let dt = now.duration_since(run.last).as_secs_f64();
        run.last = now;
        // Native controls can own hit testing under the stationary cursor.
        // Drain any motion the viewer callback didn't already apply.
        let motion = run.pointer_lock.take_delta();
        if let Some((dx, dy)) = motion {
            run.fly.look(dx, dy);
        }
        if run.fly.tick(dt) || motion.is_some() {
            self.studio.free = Some(run.fly.pose());
            self.studio_push_view(cx);
        }
        true
    }
    /// A key while flying. WASD / arrows move while held, E/R climb, Q/F
    /// descend, +/- adjust speed, Enter confirms, Esc cancels. Releasing keys
    /// stops immediately with zero glide.
    pub(super) fn studio_fly_key(&mut self, key: &Keystroke, down: bool, cx: &mut Context<Self>) {
        let Some(run) = self.studio.fly.as_mut() else {
            return;
        };
        run.fly.fast = key.modifiers.shift;
        run.fly.slow = key.modifiers.alt;
        match (key.key.as_str(), down) {
            ("+" | "=", true) => run.fly.adjust_speed(1.),
            ("-", true) => run.fly.adjust_speed(-1.),
            ("enter", true) => return self.studio_fly_end(true, cx),
            ("escape", true) => return self.studio_fly_end(false, cx),
            (key, pressed) => run.fly.held.set(key, pressed),
        }
    }
    /// Shift and Option while flying (pressed or released alone).
    pub(super) fn studio_fly_modifiers(&mut self, m: Modifiers) {
        if let Some(run) = self.studio.fly.as_mut() {
            run.fly.fast = m.shift;
            run.fly.slow = m.alt;
        }
    }
    /// Direct mouse-look while flying: raw hardware deltas when pointer-locked
    /// (so the actual OS cursor stays still), falling back to pointer position
    /// deltas when unlocked (e.g. headless tests).
    pub(crate) fn studio_fly_pointer(&mut self, at: Point<Pixels>, cx: &mut Context<Self>) {
        let Some(run) = self.studio.fly.as_mut() else {
            return;
        };
        if let Some((dx, dy)) = run.pointer_lock.pointer(
            f32::from(at.x) as f64,
            f32::from(at.y) as f64,
        ) {
            run.fly.look(dx, dy);
            self.studio.free = Some(run.fly.pose());
            self.studio_push_view(cx);
        }
    }
    /// Scroll while flying: adjusts movement speed without imparting glide.
    pub(super) fn studio_fly_scroll(&mut self, notches: f64) {
        if let Some(run) = self.studio.fly.as_mut() {
            run.fly.adjust_speed(notches);
        }
    }
    /// Confirm (click, Enter) keeps the flight; cancel (Esc, right-click)
    /// returns to exactly where it began. Through the shot camera, confirm
    /// stores the flight on the camera as one Undo, "Fly Camera".
    pub fn studio_fly_end(&mut self, keep: bool, cx: &mut Context<Self>) {
        let Some(run) = self.studio.fly.take() else {
            return;
        };
        if let Some(capture) = &self.fly_capture {
            capture.set(false);
        }
        let end = run.fly.pose();
        let mut hold_commit = false;
        if keep && run.camera {
            let time = self.host.time(cx);
            let stored = self
                .kernel
                .published(&self.project)
                .ok_or_else(|| "Project closed".to_string())
                .and_then(|p| {
                    pm_panel_studio3d::properties::fly_camera(&p, time, run.fly.start, end)
                        .map_err(|e| e.to_string())
                });
            match stored {
                Ok((_, commands)) => {
                    if let Some(scene) = self.studio.scene.as_mut() {
                        Arc::make_mut(scene).shot = end;
                    }
                    self.studio.free_look = true;
                    self.studio.free = Some(end);
                    self.studio.camera_commit_return = Some((run.was_free, run.prev_free));
                    hold_commit = true;
                    self.queue.push_back(Job::Transact("Fly Camera", commands, None));
                    self.pump(cx);
                }
                Err(e) => self.host.report(e, cx),
            }
        }
        // Kept in the editor view, the view simply stays where it flew to.
        // Confirmed through the shot camera, hold the confirmed pose until the
        // camera transaction commits so the viewer never snaps back to the old
        // shot in between. Otherwise return to where it began.
        if (!keep || run.camera) && !hold_commit {
            self.studio.free_look = run.was_free;
            self.studio.look_pending = Some(run.was_free);
            self.studio.free = run.prev_free;
        }
        self.cursor = CursorStyle::Arrow;
        let look = if hold_commit {
            if run.was_free { "free" } else { "camera" }
        } else if self.studio.free_look {
            "free"
        } else {
            "camera"
        };
        self.studio_ui_fields([("studioLook", look), ("studioFly", "off")], cx);
        self.studio_push_view(cx);
        self.draw(cx);
        cx.notify();
    }
    #[cfg(test)]
    pub fn studio_scene(&self) -> Option<Scene> {
        self.studio.scene.as_deref().cloned()
    }
    /// A place where a press holds the selection by its body, or, with
    /// `body` off, meets none of its handles.
    #[cfg(test)]
    pub fn studio_place(&self, body: bool, cx: &gpui::App) -> Option<[f64; 2]> {
        let frame = self.host.frame(self.bounds, cx)?;
        let [w, h] = frame.size;
        (0..4096)
            .map(|n| [(n % 64) as f64 / 64. * w, (n / 64) as f64 / 64. * h])
            .find(|at| self.studio_handle(*at, frame) == body.then_some(Handle::Plane))
    }
    #[cfg(test)]
    pub fn studio_hovered(&self) -> Option<String> {
        self.studio.hovered.clone()
    }
    /// Whether the composition shows Studio 3D layers (F frames them).
    pub fn studio_active(&self) -> bool {
        self.studio.active()
    }
    /// Navigating from camera view (a middle or ⌥ drag, the Hand or Zoom
    /// tool, the view keys, Frame) leaves it for the editor view from where
    /// the camera stands, as Blender with Lock Camera to View off: the
    /// authored camera never moves and no undo step is made (PM-367). Only
    /// the camera tools (Orbit, Pan, Zoom) and its properties change it.
    fn studio_leave_camera(&mut self, cx: &mut Context<Self>) {
        if self.studio.free_look || self.studio.cam_nav.is_some() {
            return;
        }
        let Some(shot) = self.studio.scene.as_ref().map(|s| s.editor_pose()) else {
            return;
        };
        self.studio.free = Some(shot);
        self.studio_go_free(cx);
        self.studio_push_view(cx);
    }
    /// Frame (F): Free View fits the selection, or everything.
    pub fn studio_frame(&mut self, cx: &mut Context<Self>) {
        let Some(scene) = self.studio.scene.clone() else {
            return;
        };
        self.studio_leave_camera(cx);
        let from = self.studio.view().unwrap_or(scene.shot);
        let framing = Scene {
            lens: if self.studio.free_look && self.studio.cam_nav.is_none() {
                scene.editor_lens
            } else {
                scene.lens
            },
            ..(*scene).clone()
        };
        if let Some(pose) =
            pm_panel_studio3d::viewport::framed(&framing, from, &self.studio.selected)
            && self.studio_nav_start(cx).is_some()
        {
            self.studio_nav_set(pose, true, cx);
        }
    }
    /// Where navigation starts: the editor view, or in camera view the shot
    /// itself (the move will be stored on the camera, Blender's Lock Camera
    /// to View, as Fly does).
    pub(super) fn studio_nav_start(&mut self, cx: &mut Context<Self>) -> Option<View> {
        let scene = self.studio.scene.clone()?;
        if !self.studio.free_look && self.studio.cam_nav.is_none() {
            self.studio.cam_nav = Some(CamNav {
                start: scene.shot,
                prev_free: self.studio.free,
                generation: 0,
                _settle: None,
            });
            self.studio.free_look = true;
            self.studio.free = Some(scene.shot);
            self.studio_push_view(cx);
        }
        Some(self.studio.view().unwrap_or(scene.shot))
    }
    /// Shows `pose`; in camera view, `settle` stores it after a pause (a
    /// drag stores on release instead).
    pub(super) fn studio_nav_set(&mut self, pose: View, settle: bool, cx: &mut Context<Self>) {
        self.studio.free = Some(pose);
        self.studio_push_view(cx);
        self.draw(cx);
        if settle && let Some(run) = self.studio.cam_nav.as_mut() {
            run.generation += 1;
            let generation = run.generation;
            run._settle = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(SETTLE).await;
                let _ = this.update(cx, |s, cx| {
                    if s.studio.cam_nav.as_ref().map(|r| r.generation) == Some(generation)
                        && s.studio.nav.is_none()
                    {
                        s.studio_cam_nav_end(true, cx);
                    }
                });
            }));
        }
    }
    /// Ends a camera-view move: stores it on the shot camera (`keep`) or
    /// drops it, and looks through the camera again.
    pub(super) fn studio_cam_nav_end(&mut self, keep: bool, cx: &mut Context<Self>) {
        let Some(run) = self.studio.cam_nav.take() else {
            return;
        };
        let end = self.studio.free.unwrap_or(run.start);
        let mut hold_commit = false;
        if keep && end != run.start {
            let time = self.host.time(cx);
            let stored = self
                .kernel
                .published(&self.project)
                .ok_or_else(|| "Project closed".to_string())
                .and_then(|p| {
                    pm_panel_studio3d::properties::fly_camera(&p, time, run.start, end)
                        .map_err(|e| e.to_string())
                });
            match stored {
                Ok((_, commands)) => {
                    if let Some(scene) = self.studio.scene.as_mut() {
                        Arc::make_mut(scene).shot = end;
                    }
                    self.studio.free_look = true;
                    self.studio.free = Some(end);
                    self.studio.camera_commit_return = Some((false, run.prev_free));
                    hold_commit = true;
                    self.queue.push_back(Job::Transact("Move Camera", commands, None));
                    self.pump(cx);
                }
                // No camera to carry it: the move stays, in the editor view.
                Err(_) => {
                    self.studio.look_pending = Some(true);
                    self.studio_ui("studioLook", "free", cx);
                    self.draw(cx);
                    return;
                }
            }
        }
        if !hold_commit {
            self.studio.free_look = false;
            self.studio.look_pending = Some(false);
            self.studio.free = run.prev_free;
        }
        self.studio_push_view(cx);
        self.draw(cx);
    }
    /// Blender's numpad (and, with no numpad, number-row) view keys, from
    /// View ▸ 3D: `front`/`back`/`right`/`left`/`top`/`bottom`, the
    /// `orbit-*` and `pan-*` steps, `opposite`, `zoom-in`/`zoom-out`,
    /// `selected`, and `camera-to-view` (the shot takes the editor view).
    pub fn studio_nav_key(&mut self, value: &str, cx: &mut Context<Self>) {
        let Some(scene) = self.studio.scene.clone() else {
            return;
        };
        if self.studio.fly.is_some() || self.studio.nav.is_some() {
            return;
        }
        if value == "selected" {
            return self.studio_frame(cx);
        }
        if value == "camera-to-view" {
            return self.studio_camera_to_view(cx);
        }
        if matches!(
            value,
            "persp"
                | "front"
                | "back"
                | "left"
                | "right"
                | "top"
                | "bottom"
                | "roll-left"
                | "roll-right"
        ) && (!self.studio.free_look || self.studio.cam_nav.is_some())
        {
            let current = self.studio.view().unwrap_or(scene.shot);
            self.studio_cam_nav_end(true, cx);
            self.studio.free = Some(View { zoom: 1., ..current });
            self.studio.free_look = true;
            self.studio.look_pending = Some(true);
            self.studio_ui("studioLook", "free", cx);
        }
        let lens = self.studio.nav_lens(&scene);
        let side = |s| move |p: View| side_view(p, s);
        let step: Box<dyn Fn(View) -> View> = match value {
            "persp" => Box::new(|p| View {
                ortho: !p.ortho,
                ..p
            }),
            "roll-left" => Box::new(|p| View {
                roll: p.roll - ORBIT_STEP,
                ..p
            }),
            "roll-right" => Box::new(|p| View {
                roll: p.roll + ORBIT_STEP,
                ..p
            }),
            "front" => Box::new(side(Side::Front)),
            "back" => Box::new(side(Side::Back)),
            "right" => Box::new(side(Side::Right)),
            "left" => Box::new(side(Side::Left)),
            "top" => Box::new(side(Side::Top)),
            "bottom" => Box::new(side(Side::Bottom)),
            "orbit-left" => Box::new(|p| orbit_by(p, -ORBIT_STEP, 0.)),
            "orbit-right" => Box::new(|p| orbit_by(p, ORBIT_STEP, 0.)),
            "orbit-up" => Box::new(|p| orbit_by(p, 0., ORBIT_STEP)),
            "orbit-down" => Box::new(|p| orbit_by(p, 0., -ORBIT_STEP)),
            "opposite" => Box::new(|p| View {
                ortho: p.ortho,
                ..orbit_by(p, 180., 0.)
            }),
            "zoom-in" => Box::new(move |p| zoom_step(p, 1., lens)),
            "zoom-out" => Box::new(move |p| zoom_step(p, -1., lens)),
            "pan-left" | "pan-right" | "pan-up" | "pan-down" => {
                let Some(frame) = self.host.frame(self.bounds, cx) else {
                    return;
                };
                let height = frame.size[1] * frame.scale;
                let by = height * PAN_STEP;
                let (dx, dy) = match value {
                    "pan-left" => (by, 0.),
                    "pan-right" => (-by, 0.),
                    "pan-up" => (0., by),
                    _ => (0., -by),
                };
                let scene = scene.clone();
                Box::new(move |p| {
                    let (right, up) = scene.eye(Some(p)).right_up();
                    pan(p, dx, dy, lens, height, right, up)
                })
            }
            _ => return,
        };
        self.studio_leave_camera(cx);
        let Some(start) = self.studio_nav_start(cx) else {
            return;
        };
        self.studio_nav_set(step(start), true, cx);
    }
    /// Ctrl+Alt+Numpad 0: the shot camera takes the editor view (one undo
    /// step), and the viewer looks through it.
    fn studio_camera_to_view(&mut self, cx: &mut Context<Self>) {
        let Some(scene) = self.studio.scene.clone() else {
            return;
        };
        if !self.studio.free_look {
            return;
        }
        let Some(view) = self.studio.free else {
            return;
        };
        let time = self.host.time(cx);
        let stored = self
            .kernel
            .published(&self.project)
            .ok_or_else(|| "Project closed".to_string())
            .and_then(|p| {
                pm_panel_studio3d::properties::fly_camera(&p, time, scene.shot, view)
                    .map_err(|e| e.to_string())
            });
        match stored {
            Ok((_, commands)) => {
                self.queue
                    .push_back(Job::Transact("Align Camera to View", commands, None));
                self.pump(cx);
                self.studio_setting("look", "camera", cx);
            }
            Err(e) => self.host.report(e, cx),
        }
    }
    /// Lines for the 3D selection and its handles, in normalized frame space.
    /// Lines for the 3D layers, in normalized frame space, within the
    /// overlay's fixed budget (`OverlayGeometry::MAX_LINES`, truncated from the
    /// end): handles first, then the selected lights' emitter and aim, the
    /// light markers, and last the shot camera's frustum.
    pub(super) fn studio_lines(&self, frame: ViewFrame) -> (Vec<OverlayLine>, Vec<Mark>) {
        // Flying: only a small crosshair at the centre, where the view heads.
        if self.studio.fly.is_some() {
            let v = self.studio_visible(frame);
            let (c, s) = ([(v[0] + v[2]) / 2., (v[1] + v[3]) / 2.], 9. / frame.scale);
            let [w, h] = frame.size;
            let ink = rgb(self.tokens.colors.text);
            let line = |a: [f64; 2], b: [f64; 2]| OverlayLine {
                ends: [a[0] / w, a[1] / h, b[0] / w, b[1] / h].map(|x| x as f32),
                color: ink,
            };
            return (
                vec![
                    line([c[0] - s, c[1]], [c[0] + s, c[1]]),
                    line([c[0], c[1] - s], [c[0], c[1] + s]),
                ],
                vec![],
            );
        }
        let (mut lines, mut marks) = self.studio_handle_lines(frame);
        self.focus_marks(&mut marks);
        let (selected, markers, camera) = self.studio_light_lines(frame);
        lines.extend(selected);
        lines.extend(markers);
        lines.extend(camera);
        (lines, marks)
    }
    /// The shot camera while looking around, and every light: the selected
    /// lights' emitter, aim line and ◆ target; markers for all of them.
    fn studio_light_lines(
        &self,
        frame: ViewFrame,
    ) -> (Vec<OverlayLine>, Vec<OverlayLine>, Vec<OverlayLine>) {
        let (mut selected, mut markers, mut camera) = (vec![], vec![], vec![]);
        let (Some(scene), Some(eye)) = (&self.studio.scene, self.studio.eye()) else {
            return (selected, markers, camera);
        };
        let [w, h] = frame.size;
        let line = |a: [f64; 2], b: [f64; 2], color: [f32; 4]| OverlayLine {
            ends: [a[0] / w, a[1] / h, b[0] / w, b[1] / h].map(|v| v as f32),
            color,
        };
        let t = &self.tokens;
        let accent = rgb(t.colors.accent);
        let ink = rgb(t.colors.secondary);
        let pt = 1. / frame.scale;
        if self.studio.free_look
            && let Lens::Perspective { fov, aspect, .. } = scene.lens
        {
            let shot = scene.shot;
            let mut c = ink;
            c[3] = 0.8;
            let (_, r, down) = emitter_basis(shot.position, shot.target);
            let d = length(sub(shot.target, shot.position)).max(0.5);
            let hh = d * (fov.to_radians() / 2.).tan() / shot.zoom.max(1e-6);
            let hw = hh * aspect;
            let corner = |x: f64, y: f64| add(shot.target, add(mul(r, x * hw), mul(down, y * hh)));
            let shown: Vec<_> = [
                corner(-1., -1.),
                corner(1., -1.),
                corner(1., 1.),
                corner(-1., 1.),
            ]
            .iter()
            .map(|q| eye.project(*q).map(|p| p.0))
            .collect();
            let at = eye.project(shot.position).map(|p| p.0);
            for k in 0..4 {
                if let (Some(a), Some(b)) = (shown[k], shown[(k + 1) % 4]) {
                    camera.push(line(a, b, c));
                }
                if let (Some(a), Some(b)) = (at, shown[k]) {
                    camera.push(line(a, b, c));
                }
            }
            if let Some(a) = at {
                let s = 6. * pt;
                for (p, q) in [
                    ([-s, -s], [s, -s]),
                    ([s, -s], [s, s]),
                    ([s, s], [-s, s]),
                    ([-s, s], [-s, -s]),
                ] {
                    camera.push(line(
                        [a[0] + p[0], a[1] + p[1]],
                        [a[0] + q[0], a[1] + q[1]],
                        c,
                    ));
                }
            }
        }
        let ring = |c: [f64; 2], r: f64, n: usize, color: [f32; 4], out: &mut Vec<OverlayLine>| {
            let at = |k: usize| {
                let a = k as f64 / n as f64 * std::f64::consts::TAU;
                [c[0] + r * a.cos(), c[1] + r * a.sin()]
            };
            for k in 0..n {
                out.push(line(at(k), at(k + 1), color));
            }
        };
        let vis = self.studio_visible(frame);
        let drag_active = self.studio.drag.as_ref().is_some_and(|d| d.active);
        for (index, item) in scene.items.iter().enumerate() {
            if item.is_null {
                if item.is_plane && !self.studio.free_look {
                    continue;
                }
                let sel = self.studio.selected.contains(&item.id);
                let out = if sel { &mut selected } else { &mut markers };
                let mut color = if sel { accent } else { ink };
                if !sel {
                    color[3] = 0.72;
                }
                // Unselected 3D nulls draw their oriented wireframe locator box
                // (selected nulls get their accented box in `studio_handle_lines`).
                if !sel
                    && !drag_active
                    && let Some(corners) = item.box_corners
                {
                    for (a, c) in [
                        (0, 1),
                        (2, 3),
                        (4, 5),
                        (6, 7),
                        (0, 2),
                        (1, 3),
                        (4, 6),
                        (5, 7),
                        (0, 4),
                        (1, 5),
                        (2, 6),
                        (3, 7),
                    ] {
                        if let (Some((pa, _)), Some((pb, _))) =
                            (eye.project(corners[a]), eye.project(corners[c]))
                        {
                            out.push(line(pa, pb, color));
                        }
                    }
                }
                // Draw a crisp 3D axis crosshair at the null's pivot (Blender Empty style).
                let axes = world_basis(item);
                let arm = (10. * pt * eye.units_per_pixel(item.pivot)).max(0.08);
                for axis in axes {
                    if let (Some((a, _)), Some((b, _))) = (
                        eye.project(add(item.pivot, mul(axis, -arm))),
                        eye.project(add(item.pivot, mul(axis, arm))),
                    ) {
                        out.push(line(a, b, color));
                    }
                }
                continue;
            }
            if item.role != Role::Light {
                continue;
            }
            let sel = self.studio.selected.contains(&item.id);
            let kind = item.light.as_deref().unwrap_or("area");
            if sel && kind == "point" {
                let arm = (12. * pt * eye.units_per_pixel(item.pivot)).max(0.08);
                for axis in AXES {
                    if let (Some((a, _)), Some((b, _))) = (
                        eye.project(add(item.pivot, mul(axis, -arm))),
                        eye.project(add(item.pivot, mul(axis, arm))),
                    ) {
                        selected.push(line(a, b, accent));
                    }
                }
            }
            if sel
                && kind != "point"
                && let Some(target) = item.target
            {
                let (dir, side, up) = emitter_basis(item.pivot, target);
                if kind == "sun" {
                    let spread = (14. * pt * eye.units_per_pixel(item.pivot)).max(0.14);
                    let ray_len = length(sub(target, item.pivot)).min(1.5).max(0.5);
                    for s in [-1., 1.] {
                        let start = add(item.pivot, mul(side, s * spread));
                        let end = add(start, mul(dir, ray_len));
                        if let (Some((a, _)), Some((b, _))) = (eye.project(start), eye.project(end)) {
                            let mut c = accent;
                            c[3] = 0.65;
                            selected.push(line(a, b, c));
                        }
                    }
                }
                if kind == "area" && item.shape[0] > 0. {
                    let (hw, hh) = (item.shape[0] / 2., item.shape[1] / 2.);
                    let q: Vec<_> = [(-1., -1.), (1., -1.), (1., 1.), (-1., 1.)]
                        .iter()
                        .map(|(x, y)| {
                            eye.project(add(item.pivot, add(mul(side, x * hw), mul(up, y * hh))))
                                .map(|p| p.0)
                        })
                        .collect();
                    for k in 0..4 {
                        if let (Some(a), Some(b)) = (q[k], q[(k + 1) % 4]) {
                            selected.push(line(a, b, accent));
                        }
                    }
                }
                if kind == "spot" && item.shape[2] > 0. {
                    let d = length(sub(target, item.pivot));
                    let rad = d * item.shape[2].clamp(1., 89.).to_radians().tan();
                    let rim = |k: usize| {
                        let a = k as f64 / 12. * std::f64::consts::TAU;
                        add(
                            target,
                            add(mul(side, rad * a.cos()), mul(up, rad * a.sin())),
                        )
                    };
                    for k in 0..12 {
                        if let (Some((a, _)), Some((b, _))) =
                            (eye.project(rim(k)), eye.project(rim(k + 1)))
                        {
                            selected.push(line(a, b, accent));
                        }
                    }
                    for k in [0, 6] {
                        if let (Some((a, _)), Some((b, _))) =
                            (eye.project(item.pivot), eye.project(rim(k)))
                        {
                            selected.push(line(a, b, accent));
                        }
                    }
                }
                if let (Some((a, _)), Some((b, _))) = (eye.project(item.pivot), eye.project(target))
                {
                    // Three dashes along the aim, then the ◆.
                    for k in [1., 3., 5.] {
                        let p = |f: f64| [a[0] + (b[0] - a[0]) * f, a[1] + (b[1] - a[1]) * f];
                        selected.push(line(p(k / 7.), p((k + 1.) / 7.), accent));
                    }
                    let color = if self.studio.hover == Some(Handle::Target(index)) {
                        rgb(t.colors.text)
                    } else {
                        accent
                    };
                    let s = 6. * pt;
                    let dm = [
                        [b[0], b[1] - s],
                        [b[0] + s, b[1]],
                        [b[0], b[1] + s],
                        [b[0] - s, b[1]],
                    ];
                    for k in 0..4 {
                        selected.push(line(dm[k], dm[(k + 1) % 4], color));
                    }
                }
            }
            let Some((m, edge)) = marker_place(&eye, item.pivot, vis, (MARKER + 6.) * pt) else {
                continue;
            };
            let r = MARKER * pt;
            let out = if sel { &mut selected } else { &mut markers };
            ring(m, r, 8, ink, out);
            if sel {
                ring(m, r + 3.5 * pt, 10, accent, out);
            }
            let g = |x: f64, y: f64| [m[0] + x * pt, m[1] + y * pt];
            let strokes: &[((f64, f64), (f64, f64))] = match kind {
                "spot" => &[
                    ((-2., -5.), (2., -5.)),
                    ((2., -5.), (5., 4.)),
                    ((5., 4.), (-5., 4.)),
                    ((-5., 4.), (-2., -5.)),
                ],
                "point" => &[
                    ((-3., 0.), (0., -3.)),
                    ((0., -3.), (3., 0.)),
                    ((3., 0.), (0., 3.)),
                    ((0., 3.), (-3., 0.)),
                ],
                "sun" => &[
                    ((-6., 0.), (6., 0.)),
                    ((0., -6.), (0., 6.)),
                    ((-4., -4.), (4., 4.)),
                    ((-4., 4.), (4., -4.)),
                ],
                _ => &[
                    ((-5., -3.5), (5., -3.5)),
                    ((5., -3.5), (5., 3.5)),
                    ((5., 3.5), (-5., 3.5)),
                    ((-5., 3.5), (-5., -3.5)),
                ],
            };
            for (a, b) in strokes {
                out.push(line(g(a.0, a.1), g(b.0, b.1), ink));
            }
            if let Some(d) = edge {
                // Pinned: a chevron points the way to the light.
                let tip = [m[0] + d[0] * (r + 6. * pt), m[1] + d[1] * (r + 6. * pt)];
                let back = [tip[0] - d[0] * 4. * pt, tip[1] - d[1] * 4. * pt];
                let n = [-d[1] * 4. * pt, d[0] * 4. * pt];
                out.push(line(tip, [back[0] + n[0], back[1] + n[1]], ink));
                out.push(line(tip, [back[0] - n[0], back[1] - n[1]], ink));
            }
        }
        (selected, markers, camera)
    }
    fn studio_handle_lines(&self, frame: ViewFrame) -> (Vec<OverlayLine>, Vec<Mark>) {
        let mut lines = vec![];
        let mut marks: Vec<Mark> = vec![];
        let (Some(scene), Some(eye)) = (&self.studio.scene, self.studio.eye()) else {
            return (lines, marks);
        };
        let [w, h] = frame.size;
        let t = &self.tokens;
        let m = &t.metrics;
        let unit = |p: [f64; 2]| [(p[0] / w) as f32, (p[1] / h) as f32];
        // 3d-studio.md §5: the outline's `c.media_badge` keyline under it,
        // axis lines and rings `m.gizmo_keyline × 2`, filled tips keylined
        // dark as viewer-chrome.md's handles.
        let keyline = {
            let mut c = rgb(t.colors.media_badge);
            c[3] = super::BOX_KEYLINE_ALPHA;
            c
        };
        let stroke = |a: [f64; 2], b: [f64; 2], color: [f32; 4], width: f32, under: bool| Mark {
            shape: Shape::To(unit(b)),
            at: unit(a),
            size: 0.,
            fill: None,
            stroke: Some(color),
            width,
            under,
            halo: None,
        };
        let tip = |shape: Shape, p: [f64; 2], color: [f32; 4]| Mark {
            shape,
            at: unit(p),
            size: m.gizmo_handle,
            fill: Some(color),
            stroke: Some(super::MARK_DARK),
            width: m.gizmo_keyline,
            under: false,
            halo: None,
        };
        let axis_width = 2. * m.gizmo_keyline;
        let mut push = |a: [f64; 2], b: [f64; 2], color: [f32; 4]| {
            lines.push(OverlayLine {
                ends: [a[0] / w, a[1] / h, b[0] / w, b[1] / h].map(|v| v as f32),
                color,
            });
        };
        let accent = rgb(t.colors.accent);
        // During a drag only the active handle stays (§5), with its guide.
        let drag = self.studio.drag.as_ref().filter(|d| d.active);
        for item in scene.items.iter().filter(|i| {
            self.studio.selected.contains(&i.id)
                && i.role != Role::Light
                && (self.studio.free_look || !i.is_plane)
        }) {
            if drag.is_some() {
                break;
            }
            let part_bounds = self.studio.part.as_ref().and_then(|part| part.bounds);
            let b = part_bounds.unwrap_or(item.bounds);
            let corner = |n: usize| -> Vec3 {
                if part_bounds.is_none()
                    && let Some(corners) = item.box_corners
                {
                    return corners[n];
                }
                std::array::from_fn(|i| {
                    if n & (1 << i) == 0 {
                        b.min[i]
                    } else {
                        b.max[i]
                    }
                })
            };
            for (a, c) in BOX_EDGES {
                if let (Some((pa, _)), Some((pb, _))) =
                    (eye.project(corner(a)), eye.project(corner(c)))
                {
                    push(pa, pb, accent);
                    marks.push(stroke(pa, pb, keyline, 1. + 2. * m.gizmo_keyline, true));
                }
            }
        }
        // What a click would select, as faint as the 2D hover outline.
        if drag.is_none()
            && let Some(item) = self.studio.hovered.as_ref().and_then(|id| {
                scene.items.iter().find(|i| &i.id == id && i.role == Role::Object)
            })
            && !self.studio.selected.contains(&item.id)
        {
            let corner = |n: usize| -> Vec3 {
                item.box_corners.map_or_else(
                    || std::array::from_fn(|i| {
                        if n & (1 << i) == 0 { item.bounds.min[i] } else { item.bounds.max[i] }
                    }),
                    |corners| corners[n],
                )
            };
            for (a, c) in BOX_EDGES {
                if let (Some((pa, _)), Some((pb, _))) =
                    (eye.project(corner(a)), eye.project(corner(c)))
                {
                    marks.push(super::hairline(unit(pa), unit(pb), m.gizmo_hover_opacity, t));
                    push(pa, pb, [0.; 4]);
                }
            }
        }
        // Live hover preview for a part hovered in the searchable part picker
        // or under the crosshair in Viewport Pick Mode.
        if drag.is_none()
            && let Some(hovered) = &self.studio.hovered_part
            && let Some(b) = hovered.bounds
        {
            let hcorner = |n: usize| -> Vec3 {
                std::array::from_fn(|i| {
                    if n & (1 << i) == 0 {
                        b.min[i]
                    } else {
                        b.max[i]
                    }
                })
            };
            for (a, c) in BOX_EDGES {
                if let (Some((pa, _)), Some((pb, _))) =
                    (eye.project(hcorner(a)), eye.project(hcorner(c)))
                {
                    push(pa, pb, accent);
                    marks.push(stroke(pa, pb, keyline, 1.5 + 2. * m.gizmo_keyline, true));
                }
            }
            for n in 0..8 {
                if let Some((p, _)) = eye.project(hcorner(n)) {
                    marks.push(tip(Shape::Square, p, accent));
                }
            }
        }
        let items = self.studio.movable();
        let Some(pivot) = State::pivot(&items) else {
            return (lines, marks);
        };
        let pivot = drag.map_or(pivot, |d| add(d.pivot, d.offset));
        if matches!(
            self.studio.tool,
            Tool::Orbit | Tool::Pan | Tool::Zoom | Tool::Light
        ) {
            return (lines, marks);
        }
        let Some((c, _)) = eye.project(pivot) else {
            return (lines, marks);
        };
        let axis_px = t.metrics.rotation_stem as f64 * 4. / frame.scale;
        let len = axis_px * eye.units_per_pixel(pivot);
        let colors = [
            t.colors.scope_red,
            t.colors.scope_green,
            t.colors.scope_blue,
        ]
        .map(rgb);
        let active = drag.map(|d| d.handle);
        let basis = drag.map_or_else(|| self.studio.basis(), |d| d.basis);
        let ink = rgb(t.colors.text);
        let hover = self.studio.hover.filter(|_| drag.is_none());
        let tint = |h: Handle, c: [f32; 4]| if hover == Some(h) { ink } else { c };
        // Each axis carries its letter beyond the tip, so colour isn't the
        // only cue (§5), drawn as strokes at the minimum type size.
        let letter = |i: usize, tip: [f64; 2], from: [f64; 2], color, push: &mut dyn FnMut([f64; 2], [f64; 2], [f32; 4])| {
            let (dx, dy) = (tip[0] - from[0], tip[1] - from[1]);
            let l = dx.hypot(dy).max(1e-6);
            let g = t.typography.minimum as f64 / frame.scale;
            let o = [tip[0] + dx / l * g * 1.2, tip[1] + dy / l * g * 1.2];
            let (hw, hh) = (g * 0.3, g * 0.4);
            let p = |x: f64, y: f64| [o[0] + x * hw, o[1] + y * hh];
            match i {
                0 => {
                    push(p(-1., -1.), p(1., 1.), color);
                    push(p(1., -1.), p(-1., 1.), color);
                }
                1 => {
                    push(p(-1., -1.), p(0., 0.), color);
                    push(p(1., -1.), p(0., 0.), color);
                    push(p(0., 0.), p(0., 1.), color);
                }
                _ => {
                    push(p(-1., -1.), p(1., -1.), color);
                    push(p(1., -1.), p(-1., 1.), color);
                    push(p(-1., 1.), p(1., 1.), color);
                }
            }
        };
        match self.studio.tool {
            Tool::Move | Tool::Scale => {
                if self.studio.tool == Tool::Move {
                    // Plane squares between each pair of axes, in the colour
                    // of the axis they hold still, at pasteboard opacity.
                    for k in 0..3 {
                        if active.is_some_and(|h| h != Handle::Pair(k)) {
                            continue;
                        }
                        let (a, b) = (basis[(k + 1) % 3], basis[(k + 2) % 3]);
                        let corner = |u: f64, v: f64| {
                            eye.project(add(pivot, add(mul(a, len * u), mul(b, len * v))))
                                .map(|p| p.0)
                        };
                        let q = [
                            corner(0.22, 0.22),
                            corner(0.42, 0.22),
                            corner(0.42, 0.42),
                            corner(0.22, 0.42),
                        ];
                        let mut color = tint(Handle::Pair(k), colors[k]);
                        if hover != Some(Handle::Pair(k)) {
                            color[3] = t.metrics.pasteboard_opacity;
                        }
                        if q.iter().all(Option::is_some) {
                            for e in 0..4 {
                                push(q[e].unwrap(), q[(e + 1) % 4].unwrap(), color);
                            }
                        }
                    }
                }
                for (i, axis) in basis.iter().enumerate() {
                    if active.is_some_and(|h| h != Handle::Axis(i)) {
                        continue;
                    }
                    let Some((tip_at, _)) = eye.project(add(pivot, mul(*axis, len))) else {
                        continue;
                    };
                    let color = tint(Handle::Axis(i), colors[i]);
                    marks.push(stroke(c, tip_at, color, axis_width, false));
                    letter(i, tip_at, c, color, &mut push);
                    marks.push(if self.studio.tool == Tool::Move {
                        // A solid arrow tip along the axis, as on screen.
                        let direction = [(tip_at[0] - c[0]) as f32, (tip_at[1] - c[1]) as f32];
                        tip(Shape::Arrow(direction), tip_at, color)
                    } else {
                        tip(Shape::Square, tip_at, color)
                    });
                }
                if self.studio.tool == Tool::Scale && active.is_none_or(|h| h == Handle::Uniform) {
                    marks.push(tip(Shape::Square, c, tint(Handle::Uniform, accent)));
                }
            }
            Tool::Rotate => {
                let pivot_depth = eye.project(pivot).map_or(0., |p| p.1);
                for i in 0..3 {
                    if active.is_some_and(|h| h != Handle::Ring(i)) {
                        continue;
                    }
                    let pts = ring(pivot, &basis, i, len, 28);
                    let color = tint(Handle::Ring(i), colors[i]);
                    for k in 0..pts.len() - 1 {
                        let (Some((a, za)), Some((b, zb))) =
                            (eye.project(pts[k]), eye.project(pts[k + 1]))
                        else {
                            continue;
                        };
                        // The back half hides, except the ring being dragged.
                        if active.is_none() && (za + zb) / 2. > pivot_depth + len * 0.05 {
                            continue;
                        }
                        marks.push(stroke(a, b, color, axis_width, false));
                    }
                    // The letter sits beyond the ring's front-most point on
                    // the screen-right side.
                    if active.is_none()
                        && let Some((p, _)) = eye.project(add(pivot, mul(basis[(i + 1) % 3], len)))
                    {
                        letter(i, p, c, color, &mut push);
                    }
                }
            }
            _ => {}
        }
        (lines, marks)
    }
    /// The part of the composition the viewer shows, in composition pixels
    /// (`[x0, y0, x1, y1]`): all of it at Fit, less when the editor view
    /// covers the panel or the image is zoomed past it.
    pub(super) fn studio_visible(&self, frame: ViewFrame) -> [f64; 4] {
        let b = self.bounds;
        if f32::from(b.size.width) <= 0. || f32::from(b.size.height) <= 0. {
            return [0., 0., frame.size[0], frame.size[1]];
        }
        let x0 = f32::from(b.origin.x - frame.origin.x) as f64 / frame.scale;
        let y0 = f32::from(b.origin.y - frame.origin.y) as f64 / frame.scale;
        let x1 = x0 + f32::from(b.size.width) as f64 / frame.scale;
        let y1 = y0 + f32::from(b.size.height) as f64 / frame.scale;
        [
            x0.max(0.),
            y0.max(0.),
            x1.min(frame.size[0]),
            y1.min(frame.size[1]),
        ]
    }
    /// A light's ◆ target or marker under the point. They come before the
    /// transform handles, as Electron's markers do.
    fn studio_light_handle(&self, at: [f64; 2], frame: ViewFrame) -> Option<Handle> {
        if !matches!(self.studio.tool, Tool::Move | Tool::Rotate | Tool::Scale) {
            return None;
        }
        let scene = self.studio.scene.as_ref()?;
        let eye = self.studio.eye()?;
        let pt = 1. / frame.scale;
        let lights = || {
            scene
                .items
                .iter()
                .enumerate()
                .filter(|(_, i)| i.role == Role::Light && !i.locked)
        };
        for (index, item) in lights() {
            if self.studio.selected.contains(&item.id)
                && item.light.as_deref() != Some("point")
                && let Some((p, _)) = item.target.and_then(|t| eye.project(t))
                && (at[0] - p[0]).hypot(at[1] - p[1]) <= 8. * pt
            {
                return Some(Handle::Target(index));
            }
        }
        let vis = self.studio_visible(frame);
        let mut best: Option<(f64, Handle)> = None;
        for (index, item) in lights() {
            let Some((m, edge)) = marker_place(&eye, item.pivot, vis, (MARKER + 6.) * pt) else {
                continue;
            };
            let d = (at[0] - m[0]).hypot(at[1] - m[1]);
            // Selected markers win a tie, then the nearest.
            let rank = d - if self.studio.selected.contains(&item.id) {
                4. * pt
            } else {
                0.
            };
            if d <= (MARKER + 3.) * pt && best.is_none_or(|(b, _)| rank < b) {
                best = Some((rank, Handle::Marker(index, edge.is_some())));
            }
        }
        best.map(|(_, h)| h)
    }
    /// Which handle is under a composition point.
    fn studio_handle(&self, at: [f64; 2], frame: ViewFrame) -> Option<Handle> {
        if let Some(h) = self.studio_light_handle(at, frame) {
            return Some(h);
        }
        let eye = self.studio.eye()?;
        let items = self.studio.movable();
        let pivot = State::pivot(&items)?;
        let (c, _) = eye.project(pivot)?;
        let reach = self.tokens.metrics.hit as f64 / 2. / frame.scale;
        let axis_px = self.tokens.metrics.rotation_stem as f64 * 4. / frame.scale;
        let len = axis_px * eye.units_per_pixel(pivot);
        let mut best: Option<(f64, Handle)> = None;
        let mut take = |d: f64, h| {
            if d <= reach && best.is_none_or(|(b, _)| d < b) {
                best = Some((d, h));
            }
        };
        let basis = self.studio.basis();
        match self.studio.tool {
            Tool::Move | Tool::Scale => {
                if self.studio.tool == Tool::Scale {
                    take((at[0] - c[0]).hypot(at[1] - c[1]) * 0.9, Handle::Uniform);
                }
                if self.studio.tool == Tool::Move {
                    for k in 0..3 {
                        let (a, b) = (basis[(k + 1) % 3], basis[(k + 2) % 3]);
                        if let Some((m, _)) =
                            eye.project(add(pivot, add(mul(a, len * 0.32), mul(b, len * 0.32))))
                        {
                            // Inside its square counts as on it.
                            take((at[0] - m[0]).hypot(at[1] - m[1]) * 0.8, Handle::Pair(k));
                        }
                    }
                }
                for (i, axis) in basis.iter().enumerate() {
                    if let Some((tip, _)) = eye.project(add(pivot, mul(*axis, len))) {
                        take(dist_segment(at, c, tip), Handle::Axis(i));
                    }
                }
            }
            Tool::Rotate => {
                for i in 0..3 {
                    let pts = ring(pivot, &basis, i, len, 28);
                    for k in 0..pts.len() - 1 {
                        if let (Some((a, _)), Some((b, _))) =
                            (eye.project(pts[k]), eye.project(pts[k + 1]))
                        {
                            take(dist_segment(at, a, b), Handle::Ring(i));
                        }
                    }
                }
            }
            _ => {}
        }
        best.map(|(_, h)| h).or_else(|| {
            // Inside a selected object's projected box: move in the view plane.
            (self.studio.tool == Tool::Move
                && items.iter().any(|i| {
                    let ray = eye.ray(at);
                    let only = Scene {
                        items: vec![i.clone()],
                        ..(**self.studio.scene.as_ref().unwrap()).clone()
                    };
                    only.pick(&ray).is_some()
                }))
            .then_some(Handle::Plane)
        })
    }
    /// A press in the viewer while the composition has 3D layers. `true`
    /// when the 3D layer took it.
    /// `view_tool` is the window's Hand (`Some(false)`) or Zoom (`Some(true)`)
    /// tool: in a 3D composition they move the editor view, never the shot.
    pub(super) fn studio_down(
        &mut self,
        event: &MouseDownEvent,
        at: [f64; 2],
        frame: ViewFrame,
        view_tool: Option<bool>,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.studio.active() {
            return false;
        }
        let middle = event.button == MouseButton::Middle;
        let alt = event.modifiers.alt;
        // Blender: middle drag orbits, ⇧ pans, ⌃ zooms; ⌥ with the left
        // button stands in for the middle one (Emulate 3 Button Mouse).
        let nav = if middle || alt || view_tool == Some(false) {
            Some(if event.modifiers.control {
                Nav::Dolly
            } else if event.modifiers.shift {
                Nav::Pan
            } else {
                Nav::Orbit
            })
        } else if view_tool == Some(true) {
            Some(Nav::Dolly)
        } else {
            match self.studio.tool {
                Tool::Orbit => Some(Nav::Orbit),
                Tool::Pan => Some(Nav::Pan),
                Tool::Zoom => Some(Nav::Dolly),
                _ => None,
            }
        };
        if let Some(mode) = nav {
            let was_free = self.studio.free_look;
            let prev_free = self.studio.free;
            let had_cam_nav = self.studio.cam_nav.is_some();
            if middle || alt || view_tool.is_some() {
                self.studio_leave_camera(cx);
            }
            let Some(start) = self.studio_nav_start(cx) else {
                return false;
            };
            self.studio.nav = Some(NavDrag {
                mode,
                was_free,
                prev_free,
                had_cam_nav,
                start,
                origin: event.position,
            });
            self.cursor = if mode == Nav::Dolly {
                CursorStyle::ResizeUpDown
            } else {
                CursorStyle::ClosedHand
            };
            cx.notify();
            return true;
        }
        let Some(eye) = self.studio.eye() else {
            return false;
        };
        if let Some(layer) = self.studio.part_pick.take() {
            self.studio.hovered_part = None;
            self.studio.hovered_part_seq = self.studio.hovered_part_seq.wrapping_add(1);
            self.cursor = CursorStyle::Arrow;
            self.studio_part(layer, eye, at, cx);
            self.draw(cx);
            cx.notify();
            return true;
        }
        if self.studio.tool == Tool::Light && self.studio.light_aim == "orbit" {
            // Orbit: drag the selected light around what it lights.
            let light = self.studio.scene.as_ref().and_then(|s| {
                s.items
                    .iter()
                    .find(|i| {
                        i.role == Role::Light && self.studio.selected.contains(&i.id) && !i.locked
                    })
                    .cloned()
            });
            if let Some(light) = light
                && let Some(target) = light.target
            {
                self.studio.light_orbit = Some(LightOrbit {
                    id: light.id,
                    start: View {
                        ortho: false,
                        roll: 0.,
                        position: light.pivot,
                        target,
                        zoom: 1.,
                    },
                    origin: event.position,
                    active: false,
                    time: self.host.time(cx),
                });
                self.cursor = CursorStyle::ClosedHand;
                cx.notify();
                return true;
            }
            self.host.report("Select a light to orbit it.".into(), cx);
            return true;
        }
        if self.studio.tool == Tool::Light {
            // The engine's surface (models, terrain) with its true normal;
            // the box pick when no frame can answer.
            let uv = [
                (at[0] / frame.size[0]) as f32,
                (at[1] / frame.size[1]) as f32,
            ];
            if let Some(rx) = self.host.pick_surface(uv, pm_engine_service::SurfaceQueryKind::Click, cx) {
                cx.spawn(async move |this, cx| {
                    let reply = rx.recv().await;
                    let _ = this.update(cx, |s, cx| match reply {
                        Ok(Ok(reply)) => match reply.hit {
                            Some(h) => {
                                let f = |v: [f32; 3]| v.map(f64::from);
                                s.studio_light_at(eye, f(h.point), normalize(f(h.normal)), cx)
                            }
                            None => s
                                .host
                                .report("Click a model to put light there.".into(), cx),
                        },
                        _ => s.studio_light(eye, at, cx),
                    });
                })
                .detach();
            } else {
                self.studio_light(eye, at, cx);
            }
            return true;
        }
        if event.click_count < 2
            && let Some(handle) = self.studio_handle(at, frame)
        {
            let part = (!matches!(handle, Handle::Marker(..) | Handle::Target(_)))
                .then(|| self.studio.part.clone())
                .flatten();
            let on_marker = matches!(handle, Handle::Marker(..) | Handle::Target(_));
            let (handle, items) = match handle {
                Handle::Marker(index, _) | Handle::Target(index) => {
                    let Some(item) = self
                        .studio
                        .scene
                        .as_ref()
                        .and_then(|s| s.items.get(index).cloned())
                    else {
                        return true;
                    };
                    let shift = event.modifiers.shift;
                    if shift || !self.studio.selected.contains(&item.id) {
                        self.studio_select(item.id.clone(), shift, cx);
                    }
                    // ⇧ only toggles the light; a marker pinned to the edge
                    // only selects (its light is out of view).
                    if shift || matches!(handle, Handle::Marker(_, true)) {
                        return true;
                    }
                    let handle = if matches!(handle, Handle::Marker(..)) {
                        Handle::Plane
                    } else {
                        handle
                    };
                    (handle, vec![item])
                }
                h => (h, self.studio.movable()),
            };
            let click = (handle == Handle::Plane && !on_marker).then(|| super::Press {
                at,
                shift: event.modifiers.shift,
                deep: event.modifiers.secondary() || event.modifiers.control,
                time: self.host.time(cx),
                inside: true,
            });
            let pivot = State::pivot(&items).unwrap_or([0.; 3]);
            let axis_px = self.tokens.metrics.rotation_stem as f64 * 4. / frame.scale;
            let grab = if handle == Handle::Plane && part.is_none() {
                self.studio.scene.as_ref().and_then(|scene| {
                    scene.pick_where(&eye.ray(at), |item| {
                        item.pixels.is_some() && items.iter().any(|i| i.id == item.id)
                    })
                })
            } else {
                None
            };
            self.studio.drag = Some(Drag {
                grab_units_per_pixel: eye.units_per_pixel(grab.map_or(pivot, |hit| hit.point)),
                handle,
                origin: at,
                screen: event.position,
                eye,
                pivot,
                length: axis_px * eye.units_per_pixel(pivot),
                items,
                part,
                active: false,
                time: self.host.time(cx),
                offset: [0.; 3],
                basis: self.studio.basis(),
                click,
            });
            self.studio.hover = None;
            self.studio_hover_leave(cx);
            return true;
        }
        false
    }
    /// Pick only after the visible controls have declined the press. A
    /// surface query can finish after mouse-up and cannot start a 2D drag.
    pub(super) fn studio_pick(
        &mut self,
        press: super::Press,
        frame: ViewFrame,
        double_click: Option<AnyWindowHandle>,
        cx: &mut Context<Self>,
    ) -> bool {
        let (Some(scene), Some(eye)) = (self.studio.scene.clone(), self.studio.eye()) else {
            return false;
        };
        let super::Press { at, shift, deep, inside, .. } = press;
        let ray = eye.ray(at);
        // A 3D hit already identifies the layer. Re-picking text through
        // the shot would miss it after the editor camera has moved.
        let activate = move |s: &mut Self, id: String, cx: &mut Context<Self>| {
            if let Some(handle) = double_click.filter(|_| !shift)
                && let Some(item) = s.studio.scene.as_ref()
                    .and_then(|sc| sc.items.iter().find(|item| item.id == id))
            {
                if item.is_text {
                    let this = cx.weak_entity();
                    cx.defer(move |cx| {
                        let _ = handle.update(cx, |_, window, cx| {
                            let _ = this.update(cx, |s, cx| s.edit_text_all(id, window, cx));
                        });
                    });
                    return;
                }
                if !item.is_null && item.pixels.is_none() {
                    s.studio_part(id, eye, at, cx);
                    return;
                }
            }
            let own = s.studio.selected.contains(&id);
            let model = s.studio.scene.as_ref().is_some_and(|sc| {
                sc.items.iter().any(|i| {
                    i.id == id && i.role == Role::Object && !i.is_null && !i.is_plane && i.pixels.is_none()
                })
            });
            // ⌘ reaches the part under the pointer, as it reaches a layer
            // inside a group. With a part selected, a click on the same
            // model selects another of its parts.
            if !shift && model && (deep || own && s.studio.part.is_some()) {
                s.studio_part(id, eye, at, cx);
                return;
            }
            // A click on one of several selected objects keeps them all.
            if inside && own && !shift {
                return;
            }
            s.studio_select(id, shift, cx);
        };
        let free = self.studio.free_look;
        let plane_hit = free
            .then(|| scene.pick_where(&ray, |i| i.is_plane && !i.locked))
            .flatten();
        if scene.items.iter().all(|i| i.is_plane) {
            if let Some(hit) = plane_hit {
                activate(self, hit.id, cx);
                return true;
            }
            return false;
        }
        let lights = Scene {
            items: scene
                .items
                .iter()
                .filter(|i| i.role == Role::Light)
                .cloned()
                .collect(),
            ..(*scene).clone()
        };
        if let Some(hit) = lights.pick(&eye.ray(at)).filter(|h| !locked(&scene, &h.id)) {
            self.studio_select(hit.id, shift, cx);
            return true;
        }
        // Lights have no surface. In camera view, flat layers use the
        // regular picker even when a light spans the whole composition, and
        // where the card draws no 3D: what isn't seen takes no click.
        if !free
            && (self.host.refuses_3d(cx) || scene.items.iter().all(|i| i.is_plane || i.role == Role::Light))
        {
            return false;
        }
        let nulls = Scene {
            items: scene
                .items
                .iter()
                .filter(|i| i.is_null && (free || !i.is_plane))
                .cloned()
                .collect(),
            ..(*scene).clone()
        };
        let null_hit = nulls.pick(&eye.ray(at)).filter(|h| !locked(&scene, &h.id));
        let uv = [
            (at[0] / frame.size[0]) as f32,
            (at[1] / frame.size[1]) as f32,
        ];
        let reach = self.tokens.metrics.hit as f64 / 2. / frame.scale;
        if let Some(rx) = self.host.pick_surface(uv, pm_engine_service::SurfaceQueryKind::Click, cx) {
            let fallback = match (null_hit, plane_hit) {
                (Some(a), Some(b)) => Some(if a.distance <= b.distance { a } else { b }),
                (a, b) => a.or(b),
            };
            cx.spawn(async move |this, cx| {
                let answer = async { rx.recv().await.ok()?.ok() };
                let reply = match CLICK_WAITS {
                    Some(most) => answer.with_timeout(most, cx.background_executor()).await.ok().flatten(),
                    None => answer.await,
                };
                let _ = this.update(cx, |s, cx| {
                    let hit = match reply {
                        Some(reply) => Ok(reply.hit.map(|h| {
                            let dist = length(sub(h.point.map(f64::from), eye.pose.position));
                            (h.layer, dist)
                        })),
                        // A stale frame, or none yet: the box pick answers.
                        None => Err(s
                            .studio
                            .scene
                            .as_ref()
                            .and_then(|sc| sc.pick_where(&ray, |i| free || !i.is_plane))),
                    };
                    // A locked layer isn't picked (the click goes through it).
                    let scene = s.studio.scene.clone();
                    let unlocked = |id: String| {
                        (!scene.as_ref().is_some_and(|sc| locked(sc, &id))).then_some(id)
                    };
                    match hit {
                        Ok(Some((layer, dist))) => {
                            if let Some(hit) = fallback.as_ref()
                                && hit.distance < dist
                            {
                                activate(s, hit.id.clone(), cx);
                                return;
                            }
                            match unlocked(layer) {
                                Some(layer) => activate(s, layer, cx),
                                None if !shift => {
                                    s.queue.push_back(Job::Select(None));
                                    s.pump(cx);
                                }
                                None => {}
                            }
                        }
                        Ok(None) => {
                            // A ray between glyphs misses the rendered triangles.
                            // Keep the text box clickable in the editor view.
                            let text = scene.as_ref().and_then(|sc| {
                                sc.pick_where(&ray, |i| !i.locked && !i.is_plane && i.is_text)
                            });
                            let text = text.or_else(|| {
                                scene.as_ref().and_then(|sc| slight(sc, &eye, at, reach))
                            });
                            let hit = fallback.into_iter().chain(text)
                                .min_by(|a, b| a.distance.total_cmp(&b.distance));
                            if let Some(hit) = hit {
                                activate(s, hit.id, cx);
                            } else if let Some(handle) = double_click {
                                // Flat text in camera view uses the regular picker.
                                s.double_click(press, handle, cx);
                            } else {
                                s.pick(press, cx);
                            }
                        }
                        Err(hit) => {
                            if let Some(id) = hit.and_then(|h| unlocked(h.id)) {
                                activate(s, id, cx);
                            } else if let Some(handle) = double_click {
                                s.double_click(press, handle, cx);
                            }
                        }
                    }
                });
            })
            .detach();
            return true;
        }
        let Some(hit) = scene.pick_where(&ray, |i| (free || !i.is_plane) && !i.locked) else {
            return false;
        };
        activate(self, hit.id, cx);
        true
    }
    /// Outlines the 3D object a click at `at` would select. The rendered
    /// surface answers, as it does for the click, one question at a time.
    pub(super) fn studio_hover_ask(&mut self, at: [f64; 2], frame: ViewFrame, cx: &mut Context<Self>) {
        let (Some(scene), Some(eye)) = (self.studio.scene.clone(), self.studio.eye()) else {
            return;
        };
        if self.studio.hover_asking {
            self.studio.hover_next = Some(at);
            return;
        }
        let free = self.studio.free_look;
        let ray = eye.ray(at);
        let near = scene.pick_where(&ray, |i| {
            !i.locked && (i.role == Role::Light || i.is_null && (free || !i.is_plane) || free && i.is_plane)
        });
        let uv = [
            (at[0] / frame.size[0]) as f32,
            (at[1] / frame.size[1]) as f32,
        ];
        let Some(rx) = self.host.pick_surface(uv, pm_engine_service::SurfaceQueryKind::Hover, cx) else {
            let hit = scene.pick_where(&ray, |i| (free || !i.is_plane) && !i.locked);
            self.studio_hover_layer(hit.map(|h| h.id), cx);
            return;
        };
        let reach = self.tokens.metrics.hit as f64 / 2. / frame.scale;
        self.studio.hover_asking = true;
        let turn = self.studio.hover_turn;
        cx.spawn(async move |this, cx| {
            let reply = rx.recv().await;
            let _ = this.update(cx, |s, cx| {
                s.studio.hover_asking = false;
                // A frame that changed meanwhile says nothing; the next move
                // or question does.
                if let Ok(Ok(reply)) = reply {
                    let id = match reply.hit {
                        Some(h) => {
                            let far = length(sub(h.point.map(f64::from), eye.pose.position));
                            near.filter(|n| n.distance < far).map(|n| n.id)
                                .or_else(|| (!locked(&scene, &h.layer)).then_some(h.layer))
                        }
                        None => near.or_else(|| slight(&scene, &eye, at, reach)).map(|n| n.id),
                    };
                    if s.studio.hover_turn == turn && !s.studio.busy() {
                        s.studio_hover_layer(id, cx);
                    }
                }
                if let Some(at) = s.studio.hover_next.take()
                    && let Some(frame) = s.host.frame(s.bounds, cx)
                {
                    s.studio_hover_ask(at, frame, cx);
                }
            });
        })
        .detach();
    }
    /// Outlines `layer` in the viewer: under the pointer there, or its row
    /// under the pointer in the Outliner or the timeline.
    pub fn studio_hover_layer(&mut self, layer: Option<String>, cx: &mut Context<Self>) {
        if layer.is_none() {
            self.studio.hover_next = None;
        }
        if self.studio.hovered != layer {
            self.studio.hovered = layer;
            // The Outliner's `layerHover:` runs inside the controller's own
            // update, and drawing reads the controller: after it, like `refresh`.
            self.redraw(cx);
        }
    }
    pub(super) fn studio_hover_leave(&mut self, cx: &mut Context<Self>) {
        self.studio.hover_turn = self.studio.hover_turn.wrapping_add(1);
        self.studio_hover_layer(None, cx);
    }
    /// Double-click on a 3D layer: an imported model's part under the
    /// pointer becomes the focus of Properties (its material slot opens and
    /// is marked), with the model the only selected layer. Anything else, or
    /// a miss on the model's triangles, is an ordinary click.
    fn studio_part(&mut self, id: String, eye: Eye, at: [f64; 2], cx: &mut Context<Self>) {
        let (kernel, project) = (self.kernel.clone(), self.project.clone());
        let assets = self.host.scene3d_assets(cx);
        let time = self.host.time(cx);
        let ray = eye.ray(at);
        let layer = id.clone();
        cx.spawn(async move |this, cx| {
            let picked = cx
                .background_executor()
                .spawn(async move {
                    let p = kernel.published(&project)?;
                    let assets = assets?;
                    let picked = pm_panel_studio3d::viewport::model_part(
                        &p.snapshot,
                        time,
                        &layer,
                        None,
                        Some(&ray),
                        &*assets,
                    )
                    .ok()
                    .flatten()?;
                    Some((p.snapshot.doc_id, p.snapshot.render_comp(), picked))
                })
                .await;
            let _ = this.update(cx, |s, cx| match picked {
                Some((document, comp, hit)) => {
                    let Some(p) = s.kernel.published(&s.project) else {
                        return;
                    };
                    if p.snapshot.doc_id != document || p.snapshot.render_comp() != comp {
                        return;
                    }
                    s.studio_select_part(id.clone(), &hit.part.key, cx);
                    // After this update: Properties' facts read these gizmos.
                    let (host, slot) = (s.host.clone(), hit.part.material.map(|slot| slot as u64));
                    cx.defer(move |cx| host.focus_part(&id, slot, cx));
                }
                None => s.studio_select(id, false, cx),
            });
        })
        .detach();
    }
    fn studio_select_part(&self, id: String, key: &str, cx: &mut Context<Self>) {
        let Ok(part) = pm_panel_studio3d::properties::select_part(&id, Some(key)) else {
            return;
        };
        let (kernel, project) = (self.kernel.clone(), self.project.clone());
        cx.background_executor()
            .spawn(async move {
                let selected = SelectionCall::Batch(vec![
                    SelectionCall::Layers {
                        ids: vec![id],
                        add: false,
                    },
                    part,
                ]);
                let _ = kernel
                    .call(&project, Request::new(Caller::native(), selected.user()))
                    .await;
            })
            .detach();
    }
    /// Select a layer the pointer found; ⇧ adds or removes it.
    fn studio_select(&mut self, id: String, shift: bool, cx: &mut Context<Self>) {
        let (kernel, project) = (self.kernel.clone(), self.project.clone());
        let ids = if shift && self.studio.selected.contains(&id) {
            self.studio
                .selected
                .iter()
                .filter(|s| **s != id)
                .cloned()
                .collect()
        } else {
            vec![id.clone()]
        };
        let add = shift && !self.studio.selected.contains(&id);
        let layers = SelectionCall::Layers { ids, add };
        let selection = if self.studio.part.is_some() {
            SelectionCall::Batch(vec![layers, SelectionCall::Channel(None)])
        } else {
            layers
        };
        cx.background_executor()
            .spawn(async move {
                kernel
                    .call(&project, Request::new(Caller::native(), selection.user()))
                    .await;
            })
            .detach();
    }
    /// Light tool: aim the selected light at the point, or add a Softbox
    /// whose highlight lands there (Reflect, §6).
    fn studio_light(&mut self, eye: Eye, at: [f64; 2], cx: &mut Context<Self>) {
        let Some(scene) = self.studio.scene.clone() else {
            return;
        };
        let models = Scene {
            items: scene
                .items
                .iter()
                .filter(|i| i.role == Role::Object && !i.is_null)
                .cloned()
                .collect(),
            ..(*scene).clone()
        };
        let Some(hit) = models.pick(&eye.ray(at)) else {
            self.host
                .report("Click a model to put light there.".into(), cx);
            return;
        };
        self.studio_light_at(eye, hit.point, hit.normal, cx);
    }
    fn studio_light_at(&mut self, eye: Eye, point: Vec3, normal: Vec3, cx: &mut Context<Self>) {
        let Some(scene) = self.studio.scene.clone() else {
            return;
        };
        struct At {
            point: Vec3,
            normal: Vec3,
        }
        let hit = At { point, normal };
        let viewer = eye.pose.position;
        let time = self.host.time(cx);
        // Add armed adds even with a light selected; otherwise the selected
        // light is aimed.
        let light = scene
            .items
            .iter()
            .find(|i| i.role == Role::Light && self.studio.selected.contains(&i.id) && !i.locked)
            .filter(|_| !self.studio.light_add);
        let kind = match self.studio.light_kind.as_str() {
            k @ ("spot" | "point" | "sun") => k,
            _ => "area",
        };
        let name = match kind {
            "spot" => "Spotlight",
            "point" => "Bulb",
            "sun" => "Sun",
            _ => "Softbox",
        };
        let comp = None;
        // A mirror placement can land under the ground (a side face seen from
        // above); a light there lights nothing, so it stays above the floor.
        // Values are rounded so the transform wells read cleanly.
        let place = |p: Vec3| -> Vec3 {
            let r = |v: f64| (v * 100.).round() / 100.;
            [r(p[0]), r(p[1].max(hit.point[1].max(0.) + 0.5)), r(p[2])]
        };
        let (label, args, select) = if let Some(light) = light {
            let distance = length(sub(light.pivot, light.target.unwrap_or(hit.point))).max(1.);
            // Direct faces the light at the point, along the surface; Reflect
            // places it so its highlight lands there.
            let placed = if self.studio.light_aim == "direct" {
                Ok(add(hit.point, mul(normalize(hit.normal), distance)))
            } else {
                pm_scene3d::light_tool::highlight_placement(hit.point, hit.normal, viewer, distance)
            };
            let Ok(p) = placed else {
                return;
            };
            let p = place(p);
            (
                "Aim Light",
                serde_json::json!({"operation":"update_light","target":light.id,"patch":{"p":{
                    "x":p[0],"y":p[1],"z":p[2],
                    "targetX":(hit.point[0]*100.).round()/100.,"targetY":(hit.point[1]*100.).round()/100.,"targetZ":(hit.point[2]*100.).round()/100.}}}),
                None,
            )
        } else {
            let distance = (length(sub(viewer, hit.point)) * 0.6).clamp(1.5, 12.);
            let Ok(p) = pm_scene3d::light_tool::highlight_placement(
                hit.point, hit.normal, viewer, distance,
            ) else {
                return;
            };
            let p = place(p);
            let id = pm_kernel::new_id("L");
            let size = ((distance * 0.6) * 10.).round() / 10.;
            let mut light = serde_json::json!({"type":kind,"p":{
                "x":p[0],"y":p[1],"z":p[2],
                "targetX":(hit.point[0]*100.).round()/100.,"targetY":(hit.point[1]*100.).round()/100.,"targetZ":(hit.point[2]*100.).round()/100.}});
            if kind == "area" {
                light["p"]["width"] = serde_json::json!(size);
                light["p"]["height"] = serde_json::json!(((size * 0.62) * 10.).round() / 10.);
                light["p"]["intensity"] = serde_json::json!(6);
            }
            if self.studio.light_add {
                // Add is one click.
                self.studio_ui("studioLightAdd", "off", cx);
            }
            (
                match kind {
                    "spot" => "Add Spotlight",
                    "point" => "Add Bulb",
                    "sun" => "Add Sun",
                    _ => "Add Softbox",
                },
                serde_json::json!({"operation":"add_light","id":id,"name":name,"light":light}),
                Some(id),
            )
        };
        let command: Command = Scene3dCommand::Apply {
            comp,
            args: pm_scene3d::to_model(&args),
            selection: vec![],
            time,
            autokey: false,
        }
        .into();
        self.queue
            .push_back(Job::Transact(label, vec![command], select));
        self.pump(cx);
    }
    /// Pointer motion while a 3D press is held. `true` when it was ours.
    pub(super) fn studio_move(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) -> bool {
        if let Some(lo) = self.studio.light_orbit.as_mut() {
            let d = event.position - lo.origin;
            let (dx, dy) = (f32::from(d.x) as f64, f32::from(d.y) as f64);
            if !lo.active {
                if dx.hypot(dy) < self.tokens.metrics.drag_threshold as f64 {
                    return true;
                }
                lo.active = true;
                self.queue.push_back(Job::Begin("Orbit Light"));
            }
            let fine = if event.modifiers.shift { 0.1 } else { 1. };
            let pose = orbit(lo.start, dx * fine, dy * fine);
            let r = |v: f64| (v * 100.).round() / 100.;
            let command: Command = Scene3dCommand::Apply {
                comp: None,
                args: pm_scene3d::to_model(&serde_json::json!({"operation":"update_light","target":lo.id,
                    "patch":{"p":{"x":r(pose.position[0]),"y":r(pose.position[1]),"z":r(pose.position[2])}}})),
                selection: vec![],
                time: lo.time,
                autokey: false,
            }
            .into();
            self.queue.push_back(Job::Step(vec![command], true));
            self.pump(cx);
            return true;
        }
        if let Some(nav) = &self.studio.nav {
            let (Some(scene), Some(frame)) =
                (self.studio.scene.clone(), self.host.frame(self.bounds, cx))
            else {
                return true;
            };
            let d = event.position - nav.origin;
            let (dx, dy) = (f32::from(d.x) as f64, f32::from(d.y) as f64);
            let fine = if event.modifiers.shift && nav.mode != Nav::Pan {
                0.1
            } else {
                1.
            };
            let eye = scene.eye(Some(nav.start));
            let pose = match nav.mode {
                Nav::Orbit => orbit(nav.start, dx * fine, dy * fine),
                Nav::Pan => {
                    let (right, up) = eye.right_up();
                    let height = frame.size[1] * frame.scale;
                    pan(
                        nav.start,
                        dx,
                        dy,
                        self.studio.nav_lens(&scene),
                        height,
                        right,
                        up,
                    )
                }
                Nav::Dolly => dolly(nav.start, dy * fine, self.studio.nav_lens(&scene)),
            };
            self.studio_nav_set(pose, false, cx);
            return true;
        }
        let Some(frame) = self.host.frame(self.bounds, cx) else {
            return self.studio.drag.is_some();
        };
        if self.studio.drag.is_none()
            && let Some(layer) = self.studio.part_pick.clone()
            && let Some(eye) = self.studio.eye()
        {
            let at = self.to_comp(event.position, frame);
            self.studio_hover_pick(layer, eye, at, cx);
            self.cursor = CursorStyle::Crosshair;
            cx.notify();
            return true;
        }
        let Some(drag) = self.studio.drag.as_mut() else {
            return false;
        };
        let moved = event.position - drag.screen;
        if !drag.active {
            if f32::from(moved.x).hypot(f32::from(moved.y)) < self.tokens.metrics.drag_threshold {
                return true;
            }
            drag.active = true;
            let plural = drag.items.len() > 1;
            let lights = drag.items.iter().all(|i| i.role == Role::Light);
            let scale = self.studio.tool == Tool::Scale;
            let label = if drag.part.is_some() {
                match self.studio.tool {
                    Tool::Rotate => "Rotate Model Part",
                    Tool::Scale => "Scale Model Part",
                    _ => "Move Model Part",
                }
            } else {
                match (drag.handle, plural) {
                    (Handle::Target(_), _) => "Aim Light",
                    (Handle::Ring(_), _) if lights => "Aim Light",
                    (Handle::Plane | Handle::Axis(_) | Handle::Pair(_), false)
                        if lights && !scale =>
                    {
                        "Move Light"
                    }
                    (Handle::Plane | Handle::Axis(_) | Handle::Pair(_), true)
                        if lights && !scale =>
                    {
                        "Move Lights"
                    }
                    (Handle::Ring(_), false) => "Rotate 3D Layer",
                    (Handle::Ring(_), true) => "Rotate 3D Layers",
                    (Handle::Uniform, false) | (Handle::Axis(_), false)
                        if self.studio.tool == Tool::Scale =>
                    {
                        "Scale 3D Layer"
                    }
                    (Handle::Uniform, true) | (Handle::Axis(_), true)
                        if self.studio.tool == Tool::Scale =>
                    {
                        "Scale 3D Layers"
                    }
                    (_, false) => "Move 3D Layer",
                    (_, true) => "Move 3D Layers",
                }
            };
            self.queue.push_back(Job::Begin(label));
        }
        let at = [
            f32::from(event.position.x - frame.origin.x) as f64 / frame.scale,
            f32::from(event.position.y - frame.origin.y) as f64 / frame.scale,
        ];
        let fine = if event.modifiers.shift { 0.1 } else { 1. };
        let snap = event.modifiers.control || event.modifiers.secondary();
        let d = [
            (at[0] - drag.origin[0]) * fine,
            (at[1] - drag.origin[1]) * fine,
        ];
        let eye = drag.eye;
        let tool = self.studio.tool;
        let mut commands = vec![];
        let mut offset = [0.; 3];
        let basis = drag.basis;
        let screen_axis = |i: usize| -> Option<[f64; 2]> {
            let (c, _) = eye.project(drag.pivot)?;
            let (t, _) = eye.project(add(drag.pivot, mul(basis[i], drag.length)))?;
            Some([t[0] - c[0], t[1] - c[1]])
        };
        let along = |i: usize| -> f64 {
            screen_axis(i).map_or(0., |s| {
                let l2 = (s[0] * s[0] + s[1] * s[1]).max(1e-9);
                (d[0] * s[0] + d[1] * s[1]) / l2
            })
        };
        let move_axis = |i: usize| {
            let distance = eye.axis_drag(drag.pivot, basis[i], drag.length, d)?;
            Some(mul(basis[i], if snap { distance.round() } else { distance }))
        };
        if let Some(part) = &drag.part {
            use pm_scene3d::render::gltf::math;
            let mut values = serde_json::Map::new();
            match (drag.handle, tool) {
                (Handle::Ring(axis), Tool::Rotate) => {
                    let Some((c, _)) = eye.project(drag.pivot) else {
                        return true;
                    };
                    let a = [drag.origin[0] - c[0], drag.origin[1] - c[1]];
                    let b = [at[0] - c[0], at[1] - c[1]];
                    let mut degrees = (a[0] * b[1] - a[1] * b[0])
                        .atan2(a[0] * b[0] + a[1] * b[1])
                        .to_degrees()
                        * fine;
                    if dot(basis[axis], sub(eye.pose.target, eye.pose.position)) > 0. {
                        degrees = -degrees;
                    }
                    if snap {
                        degrees = (degrees / 15.).round() * 15.;
                    }
                    values.insert(
                        ["rx", "ry", "rz"][axis].into(),
                        serde_json::json!(part.transform.rotation[axis] + degrees),
                    );
                }
                (handle, Tool::Scale) => {
                    let mut factor = match handle {
                        Handle::Axis(axis) => 1. + along(axis),
                        _ => ((d[0] - d[1]) * 0.01).exp(),
                    };
                    if snap {
                        factor = (factor * 10.).round() / 10.;
                    }
                    values.insert(
                        "scale".into(),
                        serde_json::json!((part.transform.scale * factor.max(0.01)).min(10000.)),
                    );
                }
                (_, Tool::Move) => {
                    let (right, up) = eye.right_up();
                    let units = eye.units_per_pixel(drag.pivot);
                    let planar = add(mul(right, d[0] * units), mul(up, -d[1] * units));
                    let world = match drag.handle {
                        Handle::Axis(i) => {
                            let Some(delta) = move_axis(i) else { return true };
                            delta
                        }
                        Handle::Pair(i) => {
                            let Some(delta) = eye.plane_drag(drag.pivot, basis[i], drag.origin, d) else {
                                return true;
                            };
                            if snap { delta.map(f64::round) } else { delta }
                        }
                        _ if snap => planar.map(f64::round),
                        _ => planar,
                    };
                    let Ok(inverse) = pm_scene3d::geometry::inverse(part.layer_world) else {
                        return true;
                    };
                    let local = sub(math::apply(&inverse, world), math::apply(&inverse, [0.; 3]));
                    for (axis, key) in ["x", "y", "z"].into_iter().enumerate() {
                        if local[axis].abs() > 1e-9 || world == [0.; 3] {
                            values.insert(
                                key.into(),
                                serde_json::json!(part.transform.position[axis] + local[axis]),
                            );
                        }
                    }
                    drag.offset = world;
                }
                _ => return true,
            }
            let Some(p) = self.kernel.published(&self.project) else {
                return true;
            };
            match pm_panel_studio3d::properties::part_commands(
                &p,
                drag.time,
                &drag.items[0].id,
                &part.part.key,
                &part.part.name,
                &serde_json::Value::Object(values),
            ) {
                Ok(commands) => self.queue.push_back(Job::Step(commands, true)),
                Err(error) => self.host.report(error.to_string(), cx),
            }
            self.pump(cx);
            self.draw(cx);
            return true;
        }
        // ⌥ while moving a light carries its target along (Electron), so it
        // keeps aiming the same way. Sun lights always carry target on Move
        // (Blender-style directional sun: moving relocates the icon without
        // tilting the sun; rotating or dragging ◆ aims it).
        let carry = event.modifiers.alt;
        let aim_by = |item: &Item, w: Vec3, commands: &mut Vec<Command>| {
            if let Some(aim) = item.aim {
                let local = parent_vector(item.parent_world, w);
                for (a, key) in ["light.targetX", "light.targetY", "light.targetZ"]
                    .iter()
                    .enumerate()
                {
                    commands.push(set(&item.id, key, aim[a] + local[a], drag.time));
                }
            }
        };
        for item in &drag.items {
            let id = item.id.as_str();
            let light = item.role == Role::Light;
            let carry_target = carry || item.light.as_deref() == Some("sun");
            match (drag.handle, tool) {
                (Handle::Target(_), _) => {
                    // The aim point slides in the view plane through it.
                    let Some(target) = item.target else {
                        continue;
                    };
                    let upp = eye.units_per_pixel(target);
                    let (r, u) = eye.right_up();
                    let mut w = add(mul(r, d[0] * upp), mul(u, -d[1] * upp));
                    if snap {
                        w = w.map(f64::round);
                    }
                    aim_by(item, w, &mut commands);
                }
                (Handle::Ring(i), _) if light => {
                    // Rotating a light swings its aim about its position: the
                    // renderer aims lights by their target, not their rotation.
                    let (Some(target), Some((c, _))) = (item.target, eye.project(drag.pivot))
                    else {
                        continue;
                    };
                    let a = [drag.origin[0] - c[0], drag.origin[1] - c[1]];
                    let b = [at[0] - c[0], at[1] - c[1]];
                    let mut deg = (a[0] * b[1] - a[1] * b[0])
                        .atan2(a[0] * b[0] + a[1] * b[1])
                        .to_degrees()
                        * fine;
                    let f = normalize(sub(eye.pose.target, eye.pose.position));
                    if dot(basis[i], f) < 0. {
                        deg = -deg;
                    }
                    if snap {
                        deg = (deg / 15.).round() * 15.;
                    }
                    let v = sub(target, item.pivot);
                    let w = sub(add(item.pivot, turn(v, basis[i], -deg)), target);
                    aim_by(item, w, &mut commands);
                }
                (Handle::Axis(i), Tool::Move) => {
                    let Some(w) = move_axis(i) else { return true };
                    let c = channel_delta(item, w);
                    let zero = c.iter().all(|v| v.abs() <= 1e-9);
                    for (a, key) in ["position.x", "position.y", "position.z"]
                        .iter()
                        .enumerate()
                    {
                        // An axis the move doesn't touch keeps its keyframes.
                        if c[a].abs() > 1e-9 || (zero && a == i) {
                            commands.push(set(id, key, item.position[a] + c[a], drag.time));
                        }
                    }
                    if light && carry_target {
                        aim_by(item, w, &mut commands);
                    }
                    offset = w;
                }
                (Handle::Pair(k), _) => {
                    let Some(mut w) = eye.plane_drag(drag.pivot, basis[k], drag.origin, d) else {
                        return true;
                    };
                    if snap {
                        w = w.map(f64::round);
                    }
                    let c = channel_delta(item, w);
                    for (a, key) in ["position.x", "position.y", "position.z"]
                        .iter()
                        .enumerate()
                    {
                        commands.push(set(id, key, item.position[a] + c[a], drag.time));
                    }
                    if light && carry_target {
                        aim_by(item, w, &mut commands);
                    }
                    offset = w;
                }
                (Handle::Plane, _) => {
                    let upp = drag.grab_units_per_pixel;
                    let (r, u) = eye.right_up();
                    let mut w = add(mul(r, d[0] * upp), mul(u, -d[1] * upp));
                    if snap {
                        w = w.map(f64::round);
                    }
                    let c = channel_delta(item, w);
                    for (i, key) in ["position.x", "position.y", "position.z"]
                        .iter()
                        .enumerate()
                    {
                        commands.push(set(id, key, item.position[i] + c[i], drag.time));
                    }
                    if light && carry_target {
                        aim_by(item, w, &mut commands);
                    }
                    offset = w;
                }
                (Handle::Ring(i), _) => {
                    let Some((c, _)) = eye.project(drag.pivot) else {
                        continue;
                    };
                    let a = [drag.origin[0] - c[0], drag.origin[1] - c[1]];
                    let b = [at[0] - c[0], at[1] - c[1]];
                    let mut deg = (a[0] * b[1] - a[1] * b[0])
                        .atan2(a[0] * b[0] + a[1] * b[1])
                        .to_degrees()
                        * fine;
                    // Screen angles turn the other way when the axis faces us.
                    let f = normalize(sub(eye.pose.target, eye.pose.position));
                    if dot(basis[i], f) < 0. {
                        deg = -deg;
                    }
                    if snap {
                        deg = (deg / 15.).round() * 15.;
                    }
                    // Composition space is the scene turned 180° about X:
                    // Y and Z turn the other way in its channels.
                    if item.pixels.is_some() && i > 0 {
                        deg = -deg;
                    }
                    let key = ["rotation.x", "rotation.y", "rotation"][i];
                    commands.push(set(id, key, item.rotation[i] - deg, drag.time));
                }
                (Handle::Axis(i), Tool::Scale) => {
                    let mut k = (1. + along(i)).max(0.01);
                    if snap {
                        k = (k * 10.).round() / 10.;
                    }
                    if light {
                        match item.light.as_deref() {
                            Some("area") => match i {
                                0 => commands.push(set(
                                    id,
                                    "light.width",
                                    (item.shape[0].max(0.01) * k).max(0.01),
                                    drag.time,
                                )),
                                1 => commands.push(set(
                                    id,
                                    "light.height",
                                    (item.shape[1].max(0.01) * k).max(0.01),
                                    drag.time,
                                )),
                                _ => {
                                    commands.push(set(
                                        id,
                                        "light.width",
                                        (item.shape[0].max(0.01) * k).max(0.01),
                                        drag.time,
                                    ));
                                    commands.push(set(
                                        id,
                                        "light.height",
                                        (item.shape[1].max(0.01) * k).max(0.01),
                                        drag.time,
                                    ));
                                }
                            },
                            Some("spot") => {
                                commands.push(set(
                                    id,
                                    "light.angle",
                                    (item.shape[2].max(1.) * k).clamp(1., 89.),
                                    drag.time,
                                ));
                            }
                            _ => {}
                        }
                    } else {
                        let key = ["scale.x", "scale.y", "scale.z"][i];
                        commands.push(set(id, key, item.scale[i] * k, drag.time));
                    }
                }
                (Handle::Uniform, _) => {
                    let mut k = ((d[0] - d[1]) * 0.01).exp();
                    if snap {
                        k = (k * 10.).round() / 10.;
                    }
                    let k = k.max(0.01);
                    if light {
                        match item.light.as_deref() {
                            Some("area") => {
                                commands.push(set(
                                    id,
                                    "light.width",
                                    (item.shape[0].max(0.01) * k).max(0.01),
                                    drag.time,
                                ));
                                commands.push(set(
                                    id,
                                    "light.height",
                                    (item.shape[1].max(0.01) * k).max(0.01),
                                    drag.time,
                                ));
                            }
                            Some("spot") => {
                                commands.push(set(
                                    id,
                                    "light.angle",
                                    (item.shape[2].max(1.) * k).clamp(1., 89.),
                                    drag.time,
                                ));
                            }
                            _ => {}
                        }
                    } else {
                        for (i, key) in ["scale.x", "scale.y", "scale.z"].iter().enumerate() {
                            commands.push(set(id, key, item.scale[i] * k, drag.time));
                        }
                    }
                }
                _ => {}
            }
        }
        if let Some(drag) = self.studio.drag.as_mut() {
            drag.offset = offset;
        }
        self.queue.push_back(Job::Step(commands, true));
        self.pump(cx);
        self.draw(cx);
        true
    }
    /// Release. `true` when a 3D press was held.
    pub(super) fn studio_up(&mut self, commit: bool, cx: &mut Context<Self>) -> bool {
        if let Some(orbit) = self.studio.light_orbit.take() {
            if orbit.active {
                self.queue.push_back(Job::Finish(commit));
                self.pump(cx);
            }
            self.cursor = CursorStyle::Arrow;
            cx.notify();
            return true;
        }
        if let Some(nav) = self.studio.nav.take() {
            if commit {
                self.studio_cam_nav_end(true, cx);
            } else if nav.had_cam_nav {
                // Resume settling the camera move from before this drag.
                self.studio_nav_set(nav.start, true, cx);
            } else {
                self.studio.cam_nav = None;
                self.studio.free = nav.prev_free;
                if self.studio.free_look != nav.was_free {
                    self.studio.free_look = nav.was_free;
                    self.studio.look_pending = Some(nav.was_free);
                    self.studio_ui("studioLook", if nav.was_free { "free" } else { "camera" }, cx);
                }
                self.studio_push_view(cx);
            }
            self.cursor = CursorStyle::Arrow;
            cx.notify();
            self.draw(cx);
            return true;
        }
        let Some(drag) = self.studio.drag.take() else {
            return false;
        };
        if drag.active {
            self.queue.push_back(Job::Finish(commit));
            self.pump(cx);
        } else if let Some(press) = drag.click.filter(|_| commit)
            && let Some(frame) = self.host.frame(self.bounds, cx)
        {
            // A click, not a move: another object in or in front of the
            // selected one's box is as easy to select as one beside it.
            self.studio_pick(press, frame, None, cx);
        }
        self.draw(cx);
        true
    }
    /// Scrolling and pinching in the 3D view, as Blender's defaults:
    /// - a mouse wheel zooms toward the view centre, 1.2× a notch; ⌃+wheel
    ///   pans sideways and ⇧+wheel up and down, also when the mouse's driver
    ///   smooths the wheel into points;
    /// - a trackpad's two-finger scroll orbits, ⇧ pans, ⌃ zooms (⌘ and ⌥
    ///   zoom too, as before), and a pinch zooms.
    /// In camera view the camera itself moves, stored once the input pauses.
    /// Whether a scroll belongs to the 3D view rather than the 2D viewer.
    pub(super) fn studio_wheel_owned(&self, _cx: &mut Context<Self>) -> bool {
        self.studio.scene.is_some()
            && (self.studio.fly.is_some()
                || self.studio.nav.is_some()
                || self.studio.free_look
                || self.studio.cam_nav.is_some())
    }
    pub(super) fn studio_wheel(
        &mut self,
        event: &ScrollWheelEvent,
        line: Pixels,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(scene) = self.studio.scene.clone() else {
            return false;
        };
        if self.studio.fly.is_some() || self.studio.nav.is_some() {
            return true;
        }
        // Camera view: a scroll navigates the view (the viewer's own zoom and
        // pan), never the authored camera (PM-367).
        if !self.studio.free_look && self.studio.cam_nav.is_none() {
            return false;
        }
        let m = event.modifiers;
        let frame = self.host.frame(self.bounds, cx);
        let Some(start) = self.studio_nav_start(cx) else {
            return true;
        };
        let height = frame.map_or(1., |f| f.size[1] * f.scale);
        let (right, up) = scene.eye(Some(start)).right_up();
        // A smoothed wheel is a wheel: parts of a notch. Its thumb wheel, only
        // ever sideways, keeps turning the view.
        let delta = match event.delta {
            ScrollDelta::Pixels(d)
                if (d.y != px(0.) || m.control || m.shift) && smooth_wheel(d) =>
            {
                ScrollDelta::Lines(d.map(|v| f32::from(v) / NOTCH_POINTS))
            }
            ScrollDelta::Lines(l) => ScrollDelta::Lines(l.map(|v| v / NOTCH_LINES)),
            delta => delta,
        };
        let pose = match delta {
            ScrollDelta::Lines(l) => {
                let (lx, ly) = (l.x as f64, l.y as f64);
                if m.control {
                    // Sideways: a notch up pans right, as Blender.
                    let n = if ly != 0. { ly } else { lx };
                    pan(
                        start,
                        -n * height * PAN_STEP,
                        0.,
                        self.studio.nav_lens(&scene),
                        height,
                        right,
                        up,
                    )
                } else if m.shift {
                    let n = if ly != 0. { ly } else { lx };
                    pan(
                        start,
                        0.,
                        n * height * PAN_STEP,
                        self.studio.nav_lens(&scene),
                        height,
                        right,
                        up,
                    )
                } else {
                    zoom_step(start, ly, self.studio.nav_lens(&scene))
                }
            }
            ScrollDelta::Pixels(_) => {
                let d = event.delta.pixel_delta(line);
                let (dx, dy) = (f32::from(d.x) as f64, f32::from(d.y) as f64);
                if m.control || m.secondary() || m.alt || self.studio.tool == Tool::Zoom {
                    dolly(start, -dy, self.studio.nav_lens(&scene))
                } else if m.shift {
                    pan(
                        start,
                        dx,
                        dy,
                        self.studio.nav_lens(&scene),
                        height,
                        right,
                        up,
                    )
                } else {
                    orbit(start, dx, dy)
                }
            }
        };
        self.studio_nav_set(pose, true, cx);
        true
    }
    /// Pinching zooms the editor view (Blender's trackpad zoom); in camera
    /// view the viewer zooms, never the authored camera (PM-367).
    pub(crate) fn studio_pinch(&mut self, delta: f64, cx: &mut Context<Self>) -> bool {
        let Some(scene) = self.studio.scene.clone() else {
            return false;
        };
        if self.studio.fly.is_some() || self.studio.nav.is_some() {
            return true;
        }
        if !self.studio.free_look && self.studio.cam_nav.is_none() {
            return false;
        }
        let Some(start) = self.studio_nav_start(cx) else {
            return true;
        };
        // Pinching out moves closer; a positive dolly moves away.
        self.studio_nav_set(
            dolly(start, -delta * 400., self.studio.nav_lens(&scene)),
            true,
            cx,
        );
        true
    }
    /// Tracks the handle under the pointer; `true` when it changed, so the
    /// overlay redraws with that handle in text colour.
    pub(super) fn studio_hover(&mut self, at: [f64; 2], frame: ViewFrame) -> bool {
        let next = if self.studio.active() && !self.studio.busy() {
            self.studio_handle(at, frame)
                .filter(|h| *h != Handle::Plane)
        } else {
            None
        };
        let changed = next != self.studio.hover;
        self.studio.hover = next;
        changed
    }
    /// Highlight a specific model part in the 3D viewport while browsing the
    /// searchable part picker, or clear the preview with `None`.
    /// Callers already holding a mutable lease on `Controller` pass `assets`
    /// and `time` directly so this never re-enters `ControllerDelegate`.
    pub fn set_hovered_part(
        &mut self,
        target: Option<(String, String)>,
        assets: Option<Arc<dyn pm_scene3d::geometry::AssetGeometry>>,
        time: f64,
        cx: &mut Context<Self>,
    ) {
        self.studio.hovered_part_seq = self.studio.hovered_part_seq.wrapping_add(1);
        let seq = self.studio.hovered_part_seq;
        let Some((layer, key)) = target else {
            if self.studio.hovered_part.take().is_some() {
                self.redraw(cx);
            }
            return;
        };
        let (kernel, project) = (self.kernel.clone(), self.project.clone());
        cx.spawn(async move |this, cx| {
            let found = cx
                .background_executor()
                .spawn(async move {
                    let p = kernel.published(&project)?;
                    let assets = assets?;
                    pm_panel_studio3d::viewport::model_part(
                        &p.snapshot,
                        time,
                        &layer,
                        Some(&key),
                        None,
                        &*assets,
                    )
                    .ok()
                    .flatten()
                })
                .await;
            let _ = this.update(cx, |s, cx| {
                if s.studio.hovered_part_seq != seq {
                    return;
                }
                s.studio.hovered_part = found;
                s.draw(cx);
                cx.notify();
            });
        })
        .detach();
    }
    /// Live hover raycast while Viewport Part Pick Mode is active.
    fn studio_hover_pick(&mut self, layer: String, eye: Eye, at: [f64; 2], cx: &mut Context<Self>) {
        self.studio.hovered_part_seq = self.studio.hovered_part_seq.wrapping_add(1);
        let seq = self.studio.hovered_part_seq;
        let (kernel, project) = (self.kernel.clone(), self.project.clone());
        let assets = self.host.scene3d_assets(cx);
        let time = self.host.time(cx);
        let ray = eye.ray(at);
        cx.spawn(async move |this, cx| {
            let found = cx
                .background_executor()
                .spawn(async move {
                    let p = kernel.published(&project)?;
                    let assets = assets?;
                    pm_panel_studio3d::viewport::model_part(
                        &p.snapshot,
                        time,
                        &layer,
                        None,
                        Some(&ray),
                        &*assets,
                    )
                    .ok()
                    .flatten()
                })
                .await;
            let _ = this.update(cx, |s, cx| {
                if s.studio.hovered_part_seq != seq || s.studio.part_pick.is_none() {
                    return;
                }
                if s.studio.hovered_part.as_ref().map(|p| &p.part.key)
                    != found.as_ref().map(|p| &p.part.key)
                {
                    s.studio.hovered_part = found;
                    s.draw(cx);
                    cx.notify();
                }
            });
        })
        .detach();
    }
    /// Toggles Viewport Part Pick Mode for `layer`. Returns `true` when active.
    pub fn toggle_part_pick(&mut self, layer: String, cx: &mut Context<Self>) -> bool {
        self.studio.focus_pick = None;
        self.studio.hovered_part = None;
        self.studio.hovered_part_seq = self.studio.hovered_part_seq.wrapping_add(1);
        let active = if self.studio.part_pick.as_deref() == Some(layer.as_str()) {
            self.studio.part_pick = None;
            self.cursor = CursorStyle::Arrow;
            false
        } else {
            self.studio.part_pick = Some(layer);
            self.cursor = CursorStyle::Crosshair;
            true
        };
        self.redraw(cx);
        active
    }
    /// The cursor promises what a press does over the 3D view.
    pub(super) fn studio_cursor(&self, at: [f64; 2], frame: ViewFrame) -> Option<CursorStyle> {
        if !self.studio.active() {
            return None;
        }
        if self.studio.part_pick.is_some() {
            return Some(CursorStyle::Crosshair);
        }
        Some(match self.studio.tool {
            Tool::Orbit | Tool::Pan => CursorStyle::OpenHand,
            Tool::Zoom => CursorStyle::ResizeUpDown,
            Tool::Light => {
                let eye = self.studio.eye()?;
                let scene = self.studio.scene.as_ref()?;
                let hit = scene.pick(&eye.ray(at)).filter(|h| {
                    scene
                        .items
                        .iter()
                        .any(|i| i.id == h.id && i.role == Role::Object)
                });
                if hit.is_some() {
                    CursorStyle::Crosshair
                } else {
                    CursorStyle::Arrow
                }
            }
            _ => match self.studio_handle(at, frame) {
                Some(Handle::Plane | Handle::Marker(_, false)) => CursorStyle::OpenHand,
                Some(Handle::Target(_)) => CursorStyle::Crosshair,
                // A handle shows the arrow, as a native control: never the
                // pointing hand (the owner's rule, native conventions).
                Some(_) => CursorStyle::Arrow,
                None => return None,
            },
        })
    }
}
/// The corner pairs of a box's twelve edges (bit 0 = +X, 1 = +Y, 2 = +Z).
const BOX_EDGES: [(usize, usize); 12] = [
    (0, 1),
    (2, 3),
    (4, 5),
    (6, 7),
    (0, 2),
    (1, 3),
    (4, 6),
    (5, 7),
    (0, 4),
    (1, 5),
    (2, 6),
    (3, 7),
];
/// An object too small or thin on screen to click exactly, within `reach` of
/// `at` (composition pixels): the nearest to the eye.
fn slight(scene: &Scene, eye: &Eye, at: [f64; 2], reach: f64) -> Option<pm_panel_studio3d::viewport::Hit> {
    scene
        .items
        .iter()
        .filter(|i| i.role == Role::Object && !i.is_plane && !i.locked)
        .filter_map(|i| {
            let (mut lo, mut hi, mut depth) = ([f64::INFINITY; 2], [f64::NEG_INFINITY; 2], f64::INFINITY);
            for corner in i.box_corners? {
                let (p, d) = eye.project(corner)?;
                for k in 0..2 {
                    lo[k] = lo[k].min(p[k]);
                    hi[k] = hi[k].max(p[k]);
                }
                depth = depth.min(d);
            }
            let small = (hi[0] - lo[0]).min(hi[1] - lo[1]) <= 2. * reach;
            let near = (0..2).all(|k| at[k] >= lo[k] - reach && at[k] <= hi[k] + reach);
            (small && near).then(|| pm_panel_studio3d::viewport::Hit {
                id: i.id.clone(),
                point: i.pivot,
                normal: [0., 0., 1.],
                distance: depth,
            })
        })
        .min_by(|a, b| a.distance.total_cmp(&b.distance))
}
/// A 3D item the viewer must not pick: locked, or not in the scene.
fn locked(scene: &Scene, id: &str) -> bool {
    scene.items.iter().any(|i| i.id == id && i.locked)
}
#[cfg(test)]
mod light_marker_tests {
    use super::{Eye, View, length, marker_place, turn};
    use pm_scene3d::navigation::Lens;
    fn eye() -> Eye {
        Eye {
            pose: View {
                ortho: false,
                roll: 0.,
                position: [0., 0., 5.],
                target: [0., 0., 0.],
                zoom: 1.,
            },
            lens: Lens::Perspective {
                fov: 40.,
                aspect: 16. / 9.,
                near: 0.01,
                far: 100.,
            },
            width: 640.,
            height: 360.,
        }
    }
    #[test]
    fn a_light_in_view_sits_where_it_projects() {
        let (m, edge) = marker_place(&eye(), [0., 0., 0.], [0., 0., 640., 360.], 10.).unwrap();
        assert!((m[0] - 320.).abs() < 1e-6 && (m[1] - 180.).abs() < 1e-6);
        assert!(edge.is_none());
    }
    #[test]
    fn a_light_outside_or_behind_is_pinned_to_the_visible_edge_pointing_at_it() {
        let vis = [0., 0., 640., 360.];
        // Far to the right: pinned at the right edge, pointing right.
        let (m, edge) = marker_place(&eye(), [50., 0., 0.], vis, 10.).unwrap();
        assert!((m[0] - 630.).abs() < 1e-6, "{m:?}");
        assert!(edge.unwrap()[0] > 0.9);
        // Behind the eye and up: still pinned, pointing up.
        let (m, edge) = marker_place(&eye(), [0., 5., 9.], vis, 10.).unwrap();
        assert!((m[1] - 10.).abs() < 1e-6, "{m:?}");
        assert!(edge.unwrap()[1] < -0.9);
        // A narrower visible area (the editor view covering the panel) pins inside it.
        let (m, _) = marker_place(&eye(), [50., 0., 0.], [100., 0., 500., 360.], 10.).unwrap();
        assert!((m[0] - 490.).abs() < 1e-6, "{m:?}");
    }
    #[test]
    fn rotating_a_lights_aim_keeps_its_distance() {
        let v = [0., 0., -3.];
        let w = turn(v, [0., 1., 0.], 90.);
        assert!((length(w) - 3.).abs() < 1e-9);
        assert!((w[0] + 3.).abs() < 1e-9 && w[2].abs() < 1e-9, "{w:?}");
    }
    #[test]
    fn parent_vector_and_world_basis_transform_through_rotated_parent_null() {
        // Parent null rotated +90 deg around Y (column-major):
        // local X -> (0, 0, -1), local Y -> (0, 1, 0), local Z -> (1, 0, 0)
        // translated by (10, 2, -5) and scaled by 2.
        let parent_world = [
            0., 0., -2., 0.,
            0., 2., 0., 0.,
            2., 0., 0., 0.,
            10., 2., -5., 1.,
        ];
        // A world +X move of +4 maps to +2 along parent's local +Z axis.
        let local = super::parent_vector(parent_world, [4., 0., 0.]);
        assert!(local[0].abs() < 1e-9 && local[1].abs() < 1e-9 && (local[2] - 2.).abs() < 1e-9, "{local:?}");
        // World basis extracts unit world axes from `item.world`.
        let item = super::Item {
            id: "child".into(),
            role: super::Role::Object,
            is_null: false,
            is_plane: false,
            is_text: false,
            name: "Child".into(),
            locked: false,
            bounds: pm_scene3d::navigation::Bounds { min: [-1.; 3], max: [1.; 3] },
            box_corners: None,
            pivot: [10., 2., -5.],
            target: None,
            aim: None,
            light: None,
            shape: [0.; 3],
            position: [0.; 3],
            rotation: [0.; 3],
            scale: [100.; 3],
            world: parent_world,
            parent_world,
            pixels: None,
        };
        let extrusion = super::Item { pixels: Some(0.01), ..item.clone() };
        assert_eq!(super::channel_delta(&extrusion, [4., 0., 0.]), local);
        let basis = super::world_basis(&item);
        assert!((basis[0][2] + 1.).abs() < 1e-9, "{basis:?}");
        assert!((basis[1][1] - 1.).abs() < 1e-9, "{basis:?}");
        assert!((basis[2][0] - 1.).abs() < 1e-9, "{basis:?}");
    }
}
