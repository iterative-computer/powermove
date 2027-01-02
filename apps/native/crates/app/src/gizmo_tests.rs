//! Viewer gizmos: real pointer input through the mounted viewer panel into kernel
//! gestures. The scene is real; the engine overlay is observed at its entry point.
use crate::comments::CommentsSurface;
use crate::gizmo::{GizmoSurface, Host, Navigate, Tool, ViewFrame, text::TextInput};
use crate::v4_view::{Natives, SurfaceView};
use crate::v4_view_tests::{
    PROJECT, Rig, bounds, publication, rig, rig_project, settle, tokens, window,
};
use gpui::{
    App, AppContext, Bounds, CursorStyle, Entity, Modifiers, MouseButton, MouseDownEvent,
    MouseUpEvent, Pixels, Point, TestAppContext, VisualTestContext, point, px, size,
};
use pm_engine_service::OverlayLine;
use pm_kernel::{Call, Caller, HistoryCall, Request, SelectionCall};
use pm_shell::text::TextEvent;
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::Arc,
};

type SurfacePick = async_channel::Receiver<Result<pm_engine_service::SurfaceReply, String>>;

#[derive(Default)]
struct Recorder {
    canvas_focuses: Cell<usize>,
    /// How far the interface's one panel has moved.
    panel_shift: Cell<f64>,
    surface_pick: Cell<Option<SurfacePick>>,
    refuses_3d: Cell<bool>,
    studio_view: Cell<Option<pm_engine_service::studio::FreeView>>,
    /// Every look handed to the viewer: `true` for the editor view.
    studio_looks: RefCell<Vec<bool>>,
    /// The shape the viewer was last given: `true` for the whole body.
    studio_shape: Cell<bool>,
    /// Views sent while the viewer had the other view's shape.
    studio_misshapen: Cell<usize>,
    playing: Cell<bool>,
    lines: RefCell<Vec<OverlayLine>>,
    /// The marks sent with them (handles, knob, anchor rings, keyline).
    marks: RefCell<Vec<crate::gizmo_layer::Mark>>,
    reports: RefCell<Vec<String>>,
    tool: Cell<Option<Tool>>,
    navigation: RefCell<Vec<Navigate>>,
    menus: Cell<usize>,
    commands: RefCell<Vec<String>>,
    input: RefCell<Option<Rc<FakeInput>>>,
    /// The text editor takes the keyboard a present after it is asked to
    /// (AppKit), not at once.
    late_focus: Cell<bool>,
    #[cfg(not(target_os = "macos"))]
    canvas_field: Cell<bool>,
    variant: RefCell<Option<String>>,
    /// Input times drag steps stamped for the viewer trace.
    stamps: RefCell<Vec<f64>>,
    /// The composition size the viewer reports, when not 640 by 360.
    size: Cell<Option<[f64; 2]>>,
    scale: Cell<Option<f64>>,
    time: Cell<Option<f64>>,
    /// Compositions a double-clicked precomp asked to open.
    opened: RefCell<Vec<String>>,
    /// Model geometry a part pick loads, and the parts it focused.
    assets: RefCell<Option<Arc<dyn pm_scene3d::geometry::AssetGeometry>>>,
    parts: RefCell<Vec<(String, Option<u64>)>>,
    /// The gizmos `focus_part` reads, as Properties' facts read the app's.
    handles: RefCell<Option<Entity<GizmoSurface>>>,
    /// An entity `frame` reads, as the app's host reads its controller.
    lease: RefCell<Option<Entity<u8>>>,
    /// Files dropped on the viewer.
    files: RefCell<Vec<std::path::PathBuf>>,
    chosen: RefCell<Vec<std::path::PathBuf>>,
    svg_drop_point: Cell<Option<[f64; 2]>>,
    /// Where each outline was placed over the viewer.
    placements: RefCell<Vec<Option<crate::gizmo_layer::Placement>>>,
    /// What each outline shows (`Host::depicts`).
    depicts: RefCell<Vec<crate::gizmo_layer::Depicts>>,
    /// The viewer's outline lock, fed as the app's viewer feeds it.
    lock: crate::gizmo_layer::Lock,
    /// Focused group changes requested by double-clicking a group or empty canvas.
    focused_groups: RefCell<Vec<Option<String>>>,
    /// The comments over the viewer, which the Comment tool writes in.
    comments: RefCell<Option<Entity<CommentsSurface>>>,
    seeks: RefCell<Vec<f64>>,
    /// Where comments keep their files.
    folder: RefCell<Option<std::path::PathBuf>>,
    posted: Cell<usize>,
    agent_requests: RefCell<Vec<String>>,
}
/// The canvas editor without AppKit: typing is an event, as from NSTextView.
#[derive(Default)]
pub(crate) struct FakeInput {
    value: RefCell<String>,
    selection: Cell<(usize, usize)>,
    events: RefCell<Vec<TextEvent>>,
    wake: RefCell<Option<Rc<dyn Fn()>>>,
    focused: Cell<bool>,
    late_focus: Cell<bool>,
    /// Typed but not yet handed to the editor (the window's key queue
    /// behind a busy frame): it arrives when asked, or after the edit.
    pending: RefCell<String>,
}
impl FakeInput {
    fn send(&self, event: TextEvent) {
        self.events.borrow_mut().push(event);
        let wake = self.wake.borrow().clone();
        if let Some(wake) = wake {
            wake();
        }
    }
    fn type_text(&self, text: &str) {
        self.value.borrow_mut().push_str(text);
        let n = self.value.borrow().encode_utf16().count();
        self.selection.set((n, n));
        self.send(TextEvent::Changed(self.value.borrow().clone()));
    }
    fn key(&self, key: &'static str) {
        self.send(TextEvent::Key(key));
    }
    /// Keys typed faster than they are handed over: still on their way.
    fn type_queued(&self, text: &str) {
        self.pending.borrow_mut().push_str(text);
    }
}
impl TextInput for FakeInput {
    fn value(&self) -> String {
        self.value.borrow().clone()
    }
    fn selection(&self) -> (usize, usize) {
        self.selection.get()
    }
    fn set_selection(&self, start: usize, end: usize) {
        let n = self.value.borrow().encode_utf16().count();
        self.selection.set((start.min(n), end.min(n)));
    }
    fn replace_value(&self, value: &str) {
        *self.value.borrow_mut() = value.into();
    }
    fn composing(&self) -> bool {
        false
    }
    fn focused(&self) -> bool {
        self.focused.get()
    }
    fn focus(&self) {
        if !self.late_focus.get() {
            self.focused.set(true);
        }
    }
    fn set_font(&self, _: &str, _: f64) {}
    fn misspelled(&self) -> Vec<(usize, usize)> {
        vec![]
    }
    fn context_menu(&self, _: (usize, usize)) {}
    fn place(&self, _: Bounds<Pixels>, _: Bounds<Pixels>) {}
    fn stage_caret(&self, _: Option<(Bounds<Pixels>, Bounds<Pixels>)>) {}
    fn stage_input_rect(&self, _: Option<Bounds<Pixels>>) {}
    fn marked_range(&self) -> Option<(usize, usize)> {
        None
    }
    fn take_events(&self) -> Vec<TextEvent> {
        std::mem::take(&mut *self.events.borrow_mut())
    }
    fn on_event(&self, wake: Rc<dyn Fn()>) {
        *self.wake.borrow_mut() = Some(wake);
    }
    fn take_pending(&self) {
        let queued = std::mem::take(&mut *self.pending.borrow_mut());
        if !queued.is_empty() {
            self.type_text(&queued);
        }
    }
}
struct Recording(Rc<Recorder>);
impl Host for Recording {
    fn still(&self, _: f64, _: &App) -> Option<crate::gizmo::Still> {
        Some(std::sync::Arc::new(|| Some(image::RgbaImage::from_pixel(320, 180, image::Rgba([0, 0, 0, 255])))))
    }
    fn comment_folder(&self, id: &str, _: &App) -> Option<std::path::PathBuf> {
        Some(self.0.folder.borrow().as_ref()?.join(id))
    }
    fn choose_files(&self, _: &mut App) -> Option<async_channel::Receiver<Vec<std::path::PathBuf>>> {
        let (tx, rx) = async_channel::bounded(1);
        tx.try_send(self.0.chosen.take()).unwrap();
        Some(rx)
    }
    // One panel at 100, 300 with one control in it.
    fn window_still(&self, _: &App) -> Option<crate::gizmo::Still> {
        Some(std::sync::Arc::new(|| Some(image::RgbaImage::from_pixel(800, 600, image::Rgba([0, 0, 0, 255])))))
    }
    fn place_at(&self, area: [f64; 4], _: Option<(String, [f64; 4])>, _: &App) -> Option<(pm_kernel::CommentPlace, [f64; 4])> {
        let click = area[2] == 0.;
        let marked = if click { [120., 340., 40., 20.] } else { area };
        let place = pm_kernel::CommentPlace {
            panel: "timeline".into(),
            panel_name: "Timeline".into(),
            control: click.then(|| "add-key".into()),
            control_name: click.then(|| "Add Keyframe".into()),
            area: [marked[0] - 100., marked[1] - 300., marked[2], marked[3]],
            size: [400., 200.],
        };
        Some((place, marked))
    }
    fn placed(&self, place: &pm_kernel::CommentPlace, _: &App) -> Option<[f64; 4]> {
        let [x, y, w, h] = place.area;
        Some([x + 100. + self.0.panel_shift.get(), y + 300., w, h])
    }
    fn comment_posted(&self, _: &mut App) {
        self.0.posted.set(self.0.posted.get() + 1);
    }
    fn ask_agent(&self, prompt: String, _: &mut App) {
        self.0.agent_requests.borrow_mut().push(prompt);
    }
    fn focus_canvas(&self, _: &mut gpui::Window, _: &mut App) {
        self.0.canvas_focuses.set(self.0.canvas_focuses.get() + 1);
    }
    fn time(&self, _: &App) -> f64 {
        self.0.time.get().unwrap_or(0.5)
    }
    fn playing(&self, _: &App) -> bool {
        self.0.playing.get()
    }
    fn frame(&self, bounds: Bounds<Pixels>, cx: &App) -> Option<ViewFrame> {
        if let Some(lease) = self.0.lease.borrow().as_ref() {
            let _ = lease.read(cx);
        }
        // The view moves with the pans asked for, as the app's does.
        let pan = self.0.navigation.borrow().iter().fold(point(px(0.), px(0.)), |sum, n| {
            match n {
                Navigate::Pan(by) => sum + *by,
                _ => sum,
            }
        });
        Some(ViewFrame {
            origin: bounds.origin + point(px(20.), px(20.)) + pan,
            scale: self.0.scale.get().unwrap_or(1.),
            size: self.0.size.get().unwrap_or([640., 360.]),
        })
    }
    fn tool(&self, _: &App) -> Tool {
        self.0.tool.get().unwrap_or(Tool::Select)
    }
    fn overlay(
        &self,
        lines: Vec<OverlayLine>,
        at: Option<crate::gizmo_layer::Placement>,
        _: &mut App,
    ) {
        self.0.lock.draw(crate::gizmo_layer::Drawing {
            depicts: self
                .0
                .depicts
                .borrow()
                .last()
                .copied()
                .filter(|_| at.is_some())
                .unwrap_or(crate::gizmo_layer::Depicts::Now),
            lines: lines.clone(),
            marks: vec![],
            at,
            time: None,
            scale: 2.,
            since: std::time::Instant::now(),
        });
        *self.0.lines.borrow_mut() = lines;
        self.0.placements.borrow_mut().push(at);
    }
    fn outline_lock(&self, _: &App) -> Option<crate::gizmo_layer::Lock> {
        Some(self.0.lock.clone())
    }
    fn marks(&self, marks: Vec<crate::gizmo_layer::Mark>, _: &mut App) {
        *self.0.marks.borrow_mut() = marks;
    }
    fn depicts(&self, depicts: crate::gizmo_layer::Depicts, _: Option<f64>, _: &mut App) {
        self.0.depicts.borrow_mut().push(depicts);
    }
    fn navigate(&self, change: Navigate, _: &mut App) {
        self.0.navigation.borrow_mut().push(change);
    }
    fn layer_menu(&self, _: Option<String>, _: &mut gpui::Window, _: &mut App) {
        self.0.menus.set(self.0.menus.get() + 1);
    }
    fn report(&self, message: String, _: &mut App) {
        self.0.reports.borrow_mut().push(message);
    }
    fn comment_area(&self, area: Option<[f64; 4]>, cx: &mut App) {
        let comments = self.0.comments.borrow().clone().unwrap();
        cx.defer(move |cx| comments.update(cx, |c, cx| c.mark(area, cx)));
    }
    fn comment(&self, area: [f64; 4], cx: &mut App) {
        let comments = self.0.comments.borrow().clone().unwrap();
        cx.defer(move |cx| comments.update(cx, |c, cx| c.begin(area, cx)));
    }
    fn vector_seek(&self, at: f64, _: &mut App) {
        self.0.seeks.borrow_mut().push(at);
        self.0.time.set(Some(at));
    }
    fn command(&self, name: &str, _: &mut App) {
        self.0.commands.borrow_mut().push(name.into());
    }
    fn open_composition(&self, comp: String, _: &mut App) {
        self.0.opened.borrow_mut().push(comp);
    }
    fn focus_group(&self, group: Option<String>, _: &mut App) {
        self.0.focused_groups.borrow_mut().push(group);
    }
    fn refuses_3d(&self, _: &App) -> bool {
        self.0.refuses_3d.get()
    }
    fn pick_surface(
        &self,
        _: [f32; 2],
        _: pm_engine_service::SurfaceQueryKind,
        _: &App,
    ) -> Option<SurfacePick> {
        self.0.surface_pick.take()
    }
    fn scene3d_assets(&self, _: &App) -> Option<Arc<dyn pm_scene3d::geometry::AssetGeometry>> {
        self.0.assets.borrow().clone()
    }
    fn focus_part(&self, layer: &str, slot: Option<u64>, cx: &mut App) {
        if let Some(handles) = self.0.handles.borrow().as_ref() {
            let _ = handles.read(cx).vector_facts(false);
        }
        self.0.parts.borrow_mut().push((layer.into(), slot));
    }
    fn studio_shape(&self, free: bool, _: &mut App) {
        self.0.studio_shape.set(free);
    }
    fn studio_view(&self, view: Option<pm_engine_service::studio::FreeView>, cx: &mut App) {
        if self.0.studio_shape.get() != view.is_some() {
            self.0.studio_misshapen.set(self.0.studio_misshapen.get() + 1);
        }
        self.0.studio_view.set(view);
        self.0.studio_looks.borrow_mut().push(view.is_some());
        if let Some(owner) = self.0.lease.borrow().as_ref() {
            owner.read(cx);
        }
    }
    fn input(&self, at: f64, _: &mut App) {
        self.0.stamps.borrow_mut().push(at);
    }
    fn drop_files(&self, paths: Vec<std::path::PathBuf>, _: bool, _: &mut App) {
        self.0.files.borrow_mut().extend(paths);
    }
    fn drop_files_at(
        &self,
        paths: Vec<std::path::PathBuf>,
        alt: bool,
        point: Option<[f64; 2]>,
        cx: &mut App,
    ) {
        self.0.svg_drop_point.set(point);
        self.drop_files(paths, alt, cx);
    }
    fn shape_variant(&self, _: &App) -> String {
        self.0
            .variant
            .borrow()
            .clone()
            .unwrap_or_else(|| "rect".into())
    }
    fn text_input(
        &self,
        initial: &str,
        _window: &mut gpui::Window,
        _cx: &mut App,
    ) -> Option<Rc<dyn TextInput>> {
        #[cfg(not(target_os = "macos"))]
        if self.0.canvas_field.get() {
            return crate::gizmo::text::native_input(initial, _window, _cx);
        }
        let input = Rc::new(FakeInput::default());
        input.late_focus.set(self.0.late_focus.get());
        *input.value.borrow_mut() = initial.into();
        *self.0.input.borrow_mut() = Some(input.clone());
        Some(input)
    }
}
struct Stage {
    rig: Rig,
    surface: Entity<GizmoSurface>,
    comments: Entity<CommentsSurface>,
    recorder: Rc<Recorder>,
    vcx: VisualTestContext,
    _view: Entity<SurfaceView>,
}
/// One visible square with a real transform at its anchor.
pub(crate) fn project() -> String {
    project_of("image")
}
fn project_of(kind: &str) -> String {
    let channel = |key: &str, v: f64| format!(r#""{key}":{{"v":{v},"kf":[]}}"#);
    let channels = [
        ("opacity", 100.),
        ("position.x", 200.),
        ("position.y", 150.),
        ("scale.x", 100.),
        ("scale.y", 100.),
        ("anchor.x", 0.),
        ("anchor.y", 0.),
        ("rotation", 0.),
    ]
    .map(|(key, v)| channel(key, v))
    .join(",");
    format!(
        r##"{{"id":"integration","name":"Square","compId":"c","w":640,"h":360,"fps":30,"dur":10,"bg":"#000000","assets":{{}},"comps":{{}},"layers":[{{"id":"l0","type":"{kind}","name":"Square","from":0,"dur":2,"on":true,"p":{{{channels}}},"d":{{"w":100,"h":100}},"fx":[]}}]}}"##
    )
}
#[gpui::test]
fn a_corner_resizes_a_shape_instead_of_scaling_it(cx: &mut TestAppContext) {
    let mut s = stage_on(cx, &project_of("shape"));
    let before = s.pose();
    let (_, corner, _) = s.points();
    let at = s.point_of(corner);
    s.drag(cx, at, point(px(50.), px(20.)), Modifiers::none());
    let after = s.pose();
    assert_eq!(after.scale, before.scale);
    assert_eq!(after.corners[0], before.corners[0]);
    assert_eq!(
        after.corners[2],
        [before.corners[2][0] + 50., before.corners[2][1] + 20.]
    );
    s.undo(cx);
    assert_eq!(s.pose().corners, before.corners);
}
/// The owner's case: a picture whose top sits on the frame's top edge; its
/// bottom handles are dragged to just short of the frame's bottom edge.
#[gpui::test]
fn a_bottom_handle_lands_the_bottom_edge_on_the_frame(cx: &mut TestAppContext) {
    // The 100 × 100 picture at the top of the 640 × 360 frame.
    let top = project().replace(r#""position.y":{"v":150"#, r#""position.y":{"v":50"#);
    for (handle, by) in [(5, [0., 257.]), (4, [257., 257.]), (6, [-257., 257.])] {
        let mut s = stage_on(cx, &top);
        let before = s.pose();
        assert_eq!(before.corners[0][1], 0.);
        let from = s.point_of(before.handle(handle));
        s.drag(cx, from, point(px(by[0]), px(by[1])), Modifiers::none());
        let after = s.pose();
        // The top stays and the bottom sticks to the frame's bottom edge;
        // the picture keeps its aspect.
        assert!(after.corners[0][1].abs() < 1e-6, "{handle}: {:?}", after.corners);
        assert!((after.corners[2][1] - 360.).abs() < 1e-6, "{handle}: {:?}", after.corners);
        let width = after.corners[1][0] - after.corners[0][0];
        assert!((width - 360.).abs() < 1e-6, "{handle}: {:?}", after.corners);
        s.undo(cx);
        assert_eq!(s.pose().corners, before.corners);
    }
}
/// A side handle snaps its edge to the frame's centre line or edge; Command
/// drags freely.
#[gpui::test]
fn a_side_handle_snaps_its_edge_and_command_lets_it_go(cx: &mut TestAppContext) {
    let solid = project_of("solid");
    let mut s = stage_on(cx, &solid);
    let before = s.pose();
    // The right edge (300) to just short of the frame's centre (320).
    let from = s.point_of(before.handle(3));
    s.drag(cx, from, point(px(17.), px(0.)), Modifiers::none());
    let after = s.pose();
    assert!((after.corners[1][0] - 320.).abs() < 1e-6, "{:?}", after.corners);
    assert_eq!(after.corners[0][0], before.corners[0][0]);
    assert_eq!(after.corners[2][1], before.corners[2][1], "no aspect kept");
    s.undo(cx);
    let from = s.point_of(before.handle(3));
    s.drag(cx, from, point(px(17.), px(0.)), Modifiers::secondary_key());
    assert!((s.pose().corners[1][0] - 317.).abs() < 1e-6);
}
/// Two side-by-side squares for picking.
fn pair() -> String {
    project().replace(
        r#""fx":[]}]}"#,
        r#""fx":[]},{"id":"l1","type":"shape","name":"Other","from":0,"dur":2,"on":true,"p":{"opacity":{"v":100,"kf":[]},"position.x":{"v":450,"kf":[]},"position.y":{"v":150,"kf":[]},"scale.x":{"v":100,"kf":[]},"scale.y":{"v":100,"kf":[]},"rotation":{"v":0,"kf":[]}},"d":{"w":100,"h":100},"fx":[]}]}"#,
    )
}
fn stage(cx: &mut TestAppContext) -> Stage {
    stage_on(cx, &project())
}
fn stage_on(cx: &mut TestAppContext, project: &str) -> Stage {
    let mut stage = unposed(cx, project);
    stage.refresh(cx);
    stage
}
/// A stage that does not wait for a box (headless text has no fonts).
fn unposed(cx: &mut TestAppContext, project: &str) -> Stage {
    let rig = rig_project("viewer", project);
    rig.kernel
        .call(
            PROJECT,
            Request::new(
                Caller::native(),
                SelectionCall::Layers {
                    ids: vec!["l0".into()],
                    add: false,
                },
            ),
        )
        .wait()
        .unwrap()
        .unwrap();
    let first = publication(&rig);
    let natives = Natives::default();
    let recorder = Rc::new(Recorder::default());
    let host = Rc::new(Recording(recorder.clone()));
    let kernel = rig.kernel.clone();
    let surface = cx.new(|_| GizmoSurface::new(kernel, PROJECT.into(), tokens(), host.clone()));
    natives
        .views
        .borrow_mut()
        .insert("viewer.gizmos".into(), surface.clone().into());
    let kernel = rig.kernel.clone();
    let comments = cx.new(|_| CommentsSurface::new(kernel, PROJECT.into(), tokens(), host));
    natives
        .views
        .borrow_mut()
        .insert("viewer.comments".into(), comments.clone().into());
    *recorder.comments.borrow_mut() = Some(comments.clone());
    let (view, vcx) = window(cx, &rig, first, natives);
    Stage {
        rig,
        surface,
        comments,
        recorder,
        vcx,
        _view: view,
    }
}
impl Stage {
    fn refresh(&mut self, cx: &mut TestAppContext) {
        self.surface.update(&mut self.vcx, |s, cx| s.refresh(cx));
        let surface = self.surface.clone();
        settle(cx, move |cx| {
            surface.read_with(cx, |s, _| s.idle() && s.refresh_complete())
        });
    }
    fn point_of(&mut self, comp: [f64; 2]) -> Point<Pixels> {
        let origin = bounds(&mut self.vcx, "viewer.gizmos").origin;
        let scale = self.recorder.scale.get().unwrap_or(1.) as f32;
        origin + point(px(20. + comp[0] as f32 * scale), px(20. + comp[1] as f32 * scale))
    }
    fn drag(
        &mut self,
        cx: &mut TestAppContext,
        from: Point<Pixels>,
        by: Point<Pixels>,
        m: Modifiers,
    ) {
        let surface = self.surface.clone();
        self.vcx.simulate_mouse_down(from, MouseButton::Left, m);
        for step in 1..=3 {
            let at = from + point(by.x * (step as f32 / 3.), by.y * (step as f32 / 3.));
            self.vcx.simulate_mouse_move(at, MouseButton::Left, m);
            let s = surface.clone();
            settle(cx, move |cx| s.read_with(cx, |s, _| s.idle()));
        }
        self.vcx.simulate_mouse_up(from + by, MouseButton::Left, m);
        let s = surface.clone();
        settle(cx, move |cx| s.read_with(cx, |s, _| s.idle()));
        assert!(
            self.recorder.reports.borrow().is_empty(),
            "{:?}",
            self.recorder.reports.borrow()
        );
        self.refresh(cx);
    }
    fn undo(&mut self, cx: &mut TestAppContext) {
        self.rig
            .kernel
            .call(
                PROJECT,
                Request::new(Caller::native(), Call::History(HistoryCall::Undo)),
            )
            .wait()
            .unwrap()
            .unwrap();
        self.refresh(cx);
    }
    fn pose(&self) -> crate::gizmo::Pose {
        self.surface
            .read_with(&self.vcx, |s, _| s.poses()[0].clone())
    }
    fn points(&self) -> ([f64; 2], [f64; 2], [f64; 2]) {
        self.surface
            .read_with(&self.vcx, |s, _| s.points().unwrap())
    }
}
#[gpui::test]
fn the_engine_receives_a_box_and_handles_for_the_selection(cx: &mut TestAppContext) {
    use crate::gizmo_layer::Shape;
    let s = stage(cx);
    let lines = s.recorder.lines.borrow();
    assert!(lines.len() >= 4, "{} lines", lines.len());
    assert!(lines.iter().all(|l| l.ends.iter().all(|v| v.is_finite())));
    // viewer-chrome.md: the box as four
    // device-pixel near-white hairlines (its lines only clear geometry),
    // eight small pure-white handles that turn with the box, a hairline grey
    // edge and a dropped shadow, no knob, a tiny white anchor; no colour.
    let marks = s.recorder.marks.borrow();
    let t = tokens();
    assert!(
        lines.iter().all(|l| l.color[3] == 0.),
        "the box draws as marks"
    );
    let handles: Vec<_> = marks
        .iter()
        .filter(|m| matches!(m.shape, Shape::Turned(..)))
        .collect();
    assert_eq!(handles.len(), 8);
    assert!(
        handles
            .iter()
            .all(|m| m.fill == Some([1., 1., 1., 1.]) && m.width == 0. && !m.under)
    );
    assert!(handles.iter().all(|m| m.size == t.metrics.transform_handle));
    assert!(
        handles
            .iter()
            .all(|m| m.halo.is_some_and(|h| h.offset > 0.)),
        "a drop shadow"
    );
    let hairlines: Vec<_> = marks.iter().filter(|m| m.under).collect();
    assert_eq!(hairlines.len(), 4, "one hairline per edge");
    assert!(
        hairlines
            .iter()
            .all(|m| m.width == 0. && m.stroke.is_some_and(|c| c[..3] == [1., 1., 1.]))
    );
    let circles: Vec<_> = marks.iter().filter(|m| m.shape == Shape::Circle).collect();
    assert_eq!(circles.len(), 1, "the anchor's ring, and no rotation knob");
    assert_eq!(circles[0].size, t.metrics.transform_anchor);
    assert!(
        handles
            .iter()
            .all(|m| m.shape == Shape::Turned(0., t.metrics.transform_handle_radius))
    );
    let colourful = |c: &[f32; 4]| c[0] != c[1] || c[1] != c[2];
    assert!(
        !marks
            .iter()
            .any(|m| m.fill.iter().chain(&m.stroke).any(colourful)),
        "no colour"
    );
}
/// The handle under the pointer grows a little (with a deeper shadow), and
/// goes back once the pointer leaves it; a press keeps it so for the drag.
#[gpui::test]
fn the_handle_under_the_pointer_lights_up(cx: &mut TestAppContext) {
    use crate::gizmo_layer::Shape;
    let mut s = stage(cx);
    let lit = |s: &Stage| {
        s.recorder
            .marks
            .borrow()
            .iter()
            .filter(|m| {
                matches!(m.shape, Shape::Turned(..)) && m.size > tokens().metrics.transform_handle
            })
            .count()
    };
    assert_eq!(lit(&s), 0);
    let (center, corner, _) = s.points();
    let p = s.point_of(corner);
    s.vcx.simulate_mouse_move(p, None, Modifiers::none());
    cx.run_until_parked();
    assert_eq!(lit(&s), 1, "the bottom-right handle");
    let p = s.point_of(center);
    s.vcx.simulate_mouse_move(p, None, Modifiers::none());
    cx.run_until_parked();
    assert_eq!(lit(&s), 0);
    let from = s.point_of(corner);
    s.vcx.simulate_mouse_move(from, None, Modifiers::none());
    s.vcx
        .simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
    s.vcx.simulate_mouse_move(
        from + point(px(20.), px(20.)),
        MouseButton::Left,
        Modifiers::none(),
    );
    cx.run_until_parked();
    assert_eq!(lit(&s), 1, "held through the drag");
    s.vcx.simulate_mouse_up(
        from + point(px(20.), px(20.)),
        MouseButton::Left,
        Modifiers::none(),
    );
    cx.run_until_parked();
}
#[gpui::test]
fn dragging_the_body_moves_the_layer_and_undo_restores_it(cx: &mut TestAppContext) {
    let mut s = stage(cx);
    let before = s.pose();
    let (body, ..) = s.points();
    let at = s.point_of([body[0] + 30., body[1] + 30.]);
    s.drag(cx, at, point(px(40.), px(-10.)), Modifiers::none());
    let after = s.pose();
    assert_eq!(after.position[0], before.position[0] + 40.);
    assert_eq!(after.position[1], before.position[1] - 10.);
    s.undo(cx);
    assert_eq!(s.pose().position, before.position);
}
/// A move's outline follows the pointer as a drag step of its own: drawn as
/// each move event lands, it goes on screen only with the picture of the
/// revision the kernel gives that step, never before it (it ran ahead of the
/// layer it outlines by several frames when it was put on screen at once).
#[gpui::test]
fn a_moves_outline_waits_for_the_picture_of_its_step(cx: &mut TestAppContext) {
    use crate::gizmo_layer::Depicts;
    let mut s = stage(cx);
    let lock = s.recorder.lock.clone();
    let base = s.rig.kernel.published(PROJECT).unwrap().snapshot.revision;
    lock.retired(base, 0);
    let (body, ..) = s.points();
    let from = s.point_of([body[0] + 30., body[1] + 30.]);
    let first = |s: &Stage| s.recorder.lines.borrow()[0].ends;
    let before = first(&s);
    s.vcx
        .simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
    let to = from + point(px(40.), px(-10.));
    s.vcx
        .simulate_mouse_move(to, MouseButton::Left, Modifiers::none());
    // Drawn at the pointer before the kernel answers, as a step...
    let moved = first(&s);
    let comp = |n: f32, side: usize| f64::from(n) * [640., 360.][side];
    assert!(
        (comp(moved[0], 0) - comp(before[0], 0) - 40.).abs() < 0.01,
        "{before:?} -> {moved:?}"
    );
    assert!(
        (comp(moved[1], 1) - comp(before[1], 1) + 10.).abs() < 0.01,
        "{before:?} -> {moved:?}"
    );
    assert!(matches!(s.recorder.depicts.borrow().last(), Some(Depicts::Step(_))));
    // ...that no picture puts on screen before its answer.
    let shown = lock.shown().len();
    lock.presented(base + 100, 0);
    assert_eq!(lock.shown().len(), shown, "never ahead of the picture");
    let surface = s.surface.clone();
    settle(cx, move |cx| surface.read_with(cx, |g, _| g.idle()));
    let published = s.rig.kernel.published(PROJECT).unwrap().snapshot.revision;
    assert!(published > base);
    lock.presented(published - 1, 0);
    assert_eq!(lock.shown().len(), shown, "an earlier picture keeps the earlier box");
    lock.presented(published, 0);
    assert_eq!(lock.shown().last(), Some(&Some(published)));
    s.vcx
        .simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
    let surface = s.surface.clone();
    settle(cx, move |cx| surface.read_with(cx, |g, _| g.idle()));
}
/// A corner drag's box is read back from the kernel's publication: it shows
/// that publication's revision, as the picture under it does.
#[gpui::test]
fn a_scales_box_shows_the_revision_it_was_read_from(cx: &mut TestAppContext) {
    let mut s = stage(cx);
    let (_, corner, _) = s.points();
    let at = s.point_of(corner);
    s.vcx
        .simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
    s.vcx
        .simulate_mouse_move(at + point(px(30.), px(20.)), MouseButton::Left, Modifiers::none());
    let surface = s.surface.clone();
    settle(cx, move |cx| surface.read_with(cx, |g, _| g.idle()));
    s.refresh(cx);
    let published = s.rig.kernel.published(PROJECT).unwrap().snapshot.revision;
    assert_eq!(
        s.recorder.depicts.borrow().last(),
        Some(&crate::gizmo_layer::Depicts::Revision(published))
    );
    s.vcx.simulate_mouse_up(
        at + point(px(30.), px(20.)),
        MouseButton::Left,
        Modifiers::none(),
    );
    let surface = s.surface.clone();
    settle(cx, move |cx| surface.read_with(cx, |g, _| g.idle()));
}
#[gpui::test]
fn an_untraced_drag_reads_no_input_times(cx: &mut TestAppContext) {
    assert!(!pm_engine_service::trace::enabled());
    let mut s = stage(cx);
    let (body, ..) = s.points();
    let at = s.point_of([body[0] + 30., body[1] + 30.]);
    s.drag(cx, at, point(px(40.), px(-10.)), Modifiers::none());
    assert!(s.recorder.reports.borrow().is_empty());
    assert!(s.recorder.stamps.borrow().is_empty());
}
/// A corner drag whose release the viewer never hears (it was drawn again
/// or covered while held) still ends when the window reports the release:
/// the Scale edit is closed and kept, nothing is left open to block a save.
#[gpui::test]
fn a_drag_whose_release_the_viewer_never_hears_still_ends(cx: &mut TestAppContext) {
    let mut s = stage(cx);
    let before = s.pose();
    let (_, corner, _) = s.points();
    let at = s.point_of(corner);
    s.vcx
        .simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
    s.vcx.simulate_mouse_move(
        at + point(px(50.), px(50.)),
        MouseButton::Left,
        Modifiers::none(),
    );
    let surface = s.surface.clone();
    settle(cx, move |cx| surface.read_with(cx, |g, _| g.idle()));
    let open = |s: &Stage| s.rig.kernel.published(PROJECT).unwrap().entry.is_some();
    assert!(open(&s), "the drag holds its edit");
    // The window's report of the release, without the viewer's mouse-up.
    let surface = s.surface.clone();
    s.vcx.update(|window, cx| {
        surface.update(cx, |g, cx| assert!(g.release_unheard(window, cx)));
    });
    let surface = s.surface.clone();
    settle(cx, move |cx| surface.read_with(cx, |g, _| g.idle()));
    let kernel = s.rig.kernel.clone();
    settle(cx, move |_| kernel.published(PROJECT).unwrap().entry.is_none());
    s.refresh(cx);
    assert!(s.pose().scale[0] > before.scale[0], "the scale is kept");
    // A second report (the viewer did hear it) changes nothing.
    let surface = s.surface.clone();
    s.vcx.update(|window, cx| {
        surface.update(cx, |g, cx| assert!(!g.release_unheard(window, cx)));
    });
}
#[gpui::test]
fn dragging_a_corner_scales_and_undo_restores_it(cx: &mut TestAppContext) {
    let mut s = stage(cx);
    let before = s.pose();
    let (_, corner, _) = s.points();
    let at = s.point_of(corner);
    s.drag(cx, at, point(px(50.), px(50.)), Modifiers::none());
    let after = s.pose();
    assert!(after.scale[0] > before.scale[0], "{:?}", after.scale);
    assert!(after.scale[1] > before.scale[1]);
    s.undo(cx);
    assert_eq!(s.pose().scale, before.scale);
}
#[gpui::test]
fn the_rotate_handle_turns_about_the_anchor_and_undo_restores_it(cx: &mut TestAppContext) {
    let mut s = stage(cx);
    let before = s.pose();
    let (.., rotate) = s.points();
    let at = s.point_of(rotate);
    s.drag(cx, at, point(px(60.), px(20.)), Modifiers::none());
    assert!(s.pose().rotation > before.rotation, "{}", s.pose().rotation);
    s.undo(cx);
    assert_eq!(s.pose().rotation, before.rotation);
}
/// A turn and then a move are two undo steps: each Cmd-Z undoes exactly one
/// (PM-433: two presses once undid only one).
#[gpui::test]
fn a_turn_then_a_move_undo_one_step_each(cx: &mut TestAppContext) {
    let mut s = stage(cx);
    let start = s.pose();
    let (.., rotate) = s.points();
    let at = s.point_of(rotate);
    s.drag(cx, at, point(px(60.), px(20.)), Modifiers::none());
    let turned = s.pose();
    assert!(turned.rotation != start.rotation);
    let (body, ..) = s.points();
    let at = s.point_of(body);
    s.drag(cx, at, point(px(40.), px(-10.)), Modifiers::none());
    let moved = s.pose();
    assert_ne!(moved.position, turned.position);
    s.undo(cx);
    let once = s.pose();
    assert_eq!(once.position, turned.position, "the first undo undoes the move");
    assert_eq!(once.rotation, turned.rotation, "and only the move");
    s.undo(cx);
    let twice = s.pose();
    assert_eq!(twice.rotation, start.rotation, "the second undoes the turn");
    assert_eq!(twice.position, start.position);
}
/// While the rotate handle is held the box is already turned with the layer
/// (it does not wait for the kernel's read-back), and it is the box the
/// layer has once released, under a parent scaled 200 % × 100 % too.
#[gpui::test]
fn a_held_turn_draws_the_box_turned_as_it_will_be(cx: &mut TestAppContext) {
    let parented = project()
        .replacen(r#""id":"l0","#, r#""id":"l0","parent":"pa","#, 1)
        .replace(
            r#""layers":["#,
            r#""layers":[{"id":"pa","type":"null","name":"Parent","from":0,"dur":2,"on":true,"p":{"position.x":{"v":0,"kf":[]},"position.y":{"v":0,"kf":[]},"scale.x":{"v":200,"kf":[]},"scale.y":{"v":100,"kf":[]},"rotation":{"v":0,"kf":[]},"anchor.x":{"v":0,"kf":[]},"anchor.y":{"v":0,"kf":[]},"opacity":{"v":100,"kf":[]}},"d":{},"fx":[]},"#,
        );
    for json in [project(), parented] {
        let mut s = stage_on(cx, &json);
        let (.., rotate) = s.points();
        let from = s.point_of(rotate);
        let by = point(px(60.), px(20.));
        s.vcx
            .simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
        for step in 1..=3 {
            let at = from + point(by.x * (step as f32 / 3.), by.y * (step as f32 / 3.));
            s.vcx
                .simulate_mouse_move(at, MouseButton::Left, Modifiers::none());
            let surface = s.surface.clone();
            settle(cx, move |cx| surface.read_with(cx, |g, _| g.idle()));
        }
        let held = s.pose();
        let [a, b, ..] = held.corners;
        assert!((a[1] - b[1]).abs() > 1., "the held box is level: {held:?}");
        s.vcx
            .simulate_mouse_up(from + by, MouseButton::Left, Modifiers::none());
        let surface = s.surface.clone();
        settle(cx, move |cx| surface.read_with(cx, |g, _| g.idle()));
        s.refresh(cx);
        let released = s.pose();
        assert_eq!(held.rotation, released.rotation);
        for (h, r) in held.corners.iter().zip(released.corners.iter()) {
            assert!(
                (h[0] - r[0]).abs() < 1e-6 && (h[1] - r[1]).abs() < 1e-6,
                "held {:?} released {:?}",
                held.corners,
                released.corners
            );
        }
    }
}
#[gpui::test]
fn the_anchor_tool_moves_the_anchor_and_keeps_the_picture(cx: &mut TestAppContext) {
    let mut s = stage(cx);
    s.surface
        .update(&mut s.vcx, |g, _| g.set_snapping_for_test(false));
    s.recorder.tool.set(Some(Tool::Anchor));
    let before = s.pose();
    let at = s.point_of(before.anchor);
    s.drag(cx, at, point(px(16.), px(12.)), Modifiers::none());
    let after = s.pose();
    assert_eq!(after.local_anchor[0], before.local_anchor[0] + 16.);
    assert_eq!(after.position[0], before.position[0] + 16.);
    for (a, b) in after.corners.iter().zip(before.corners.iter()) {
        assert!((a[0] - b[0]).abs() < 1e-6, "{a:?} {b:?}");
    }
    s.undo(cx);
    assert_eq!(s.pose().local_anchor, before.local_anchor);
}
#[gpui::test]
fn the_opposite_corner_stays_fixed_while_scaling(cx: &mut TestAppContext) {
    let mut s = stage(cx);
    let before = s.pose();
    let (_, corner, _) = s.points();
    let at = s.point_of(corner);
    s.drag(cx, at, point(px(50.), px(30.)), Modifiers::none());
    let after = s.pose();
    assert_eq!(after.scale, [140., 140.], "pictures keep their aspect");
    assert_eq!(after.corners[0], before.corners[0]);
}
#[gpui::test]
fn a_solid_scales_each_axis_freely(cx: &mut TestAppContext) {
    let mut s = stage_on(cx, &project_of("solid"));
    let (_, corner, _) = s.points();
    let width = s.pose().corners[1][0] - s.pose().corners[0][0];
    let height = s.pose().corners[3][1] - s.pose().corners[0][1];
    let at = s.point_of([corner[0] - 2., corner[1] - 2.]);
    s.drag(
        cx,
        at,
        point(px(width as f32 / 2.), px(height as f32 / 4.)),
        Modifiers::none(),
    );
    assert_eq!(s.pose().scale, [150., 125.]);
}
#[gpui::test]
fn option_scales_from_the_centre_and_shift_keeps_the_aspect(cx: &mut TestAppContext) {
    let mut s = stage(cx);
    let before = s.pose();
    let (_, corner, _) = s.points();
    let at = s.point_of(corner);
    let both = Modifiers {
        alt: true,
        shift: true,
        ..Default::default()
    };
    s.drag(cx, at, point(px(50.), px(10.)), both);
    let after = s.pose();
    assert_eq!(after.scale[0], after.scale[1]);
    assert!(after.scale[0] > before.scale[0]);
    assert_eq!(after.position, before.position);
}
#[gpui::test]
fn shift_locks_a_move_to_its_dominant_axis(cx: &mut TestAppContext) {
    let mut s = stage(cx);
    let before = s.pose();
    let at = s.point_of([210., 160.]);
    s.drag(cx, at, point(px(40.), px(10.)), Modifiers::shift());
    let after = s.pose();
    assert_eq!(
        after.position,
        [before.position[0] + 40., before.position[1]]
    );
}
#[gpui::test]
fn viewer_snapping_off_leaves_rotation_free_unless_a_modifier_is_held(cx: &mut TestAppContext) {
    for group in [false, true] {
        let mut s = stage_on(cx, &pair());
        s.surface
            .update(&mut s.vcx, |g, _| g.set_snapping_for_test(false));
        let (grip, centre) = if group {
            select_ids(&mut s, cx, &["l0", "l1"]);
            let (grip, centre, _) = s
                .surface
                .read_with(&s.vcx, |g, _| g.group_points())
                .unwrap();
            (grip, centre)
        } else {
            (s.points().2, s.pose().anchor)
        };
        // The same drag should land at three distinct angles.
        let [x, y] = [grip[0] - centre[0], grip[1] - centre[1]];
        let (sin, cos) = 26.25_f64.to_radians().sin_cos();
        let by = point(
            px((cos * x - sin * y - x) as f32),
            px((sin * x + cos * y - y) as f32),
        );
        for (mods, expected) in [
            (Modifiers::none(), 26.25),
            (Modifiers::shift(), 30.),
            (Modifiers::secondary_key(), 45.),
            (
                Modifiers {
                    control: true,
                    ..Default::default()
                },
                45.,
            ),
        ] {
            let at = s.point_of(grip);
            s.drag(cx, at, by, mods);
            let angle = s.pose().rotation;
            assert!(
                (angle - expected).abs() < 0.01,
                "group={group}: {angle} vs {expected}"
            );
            s.undo(cx);
        }
    }
}
#[gpui::test]
fn shift_rotates_in_fifteen_degree_steps(cx: &mut TestAppContext) {
    let mut s = stage(cx);
    let (.., rotate) = s.points();
    let at = s.point_of(rotate);
    s.drag(cx, at, point(px(60.), px(20.)), Modifiers::shift());
    assert_eq!(s.pose().rotation.rem_euclid(15.), 0.);
    assert_ne!(s.pose().rotation, 0.);
}
#[gpui::test]
fn option_moves_the_anchor_and_lets_the_picture_shift(cx: &mut TestAppContext) {
    let mut s = stage(cx);
    s.recorder.tool.set(Some(Tool::Anchor));
    let before = s.pose();
    let at = s.point_of(before.anchor);
    s.drag(cx, at, point(px(16.), px(12.)), Modifiers::alt());
    let after = s.pose();
    assert_eq!(after.local_anchor, [16., 12.]);
    assert_eq!(after.position, before.position);
    assert_eq!(after.corners[0][0], before.corners[0][0] - 16.);
}
#[gpui::test]
fn pressing_another_layer_selects_it_and_the_same_drag_moves_it(cx: &mut TestAppContext) {
    let mut s = stage_on(cx, &pair());
    let at = s.point_of([460., 160.]);
    s.drag(cx, at, point(px(-30.), px(0.)), Modifiers::none());
    assert_eq!(s.pose().id, "l1");
    assert_eq!(s.pose().position, [420., 150.]);
    let selected = s
        .rig
        .kernel
        .published(PROJECT)
        .unwrap()
        .selection
        .layers()
        .to_vec();
    assert_eq!(selected, vec!["l1".to_string()]);
}
/// The change bar goes to a layer that isn't selected yet: corners stand round
/// that one, read for itself, and nothing round the one it comes from.
#[gpui::test]
fn what_the_change_bar_shows_is_marked_before_it_is_selected(cx: &mut TestAppContext) {
    let mut s = stage_on(cx, &pair());
    let marks = |s: &Stage| s.recorder.marks.borrow().iter().map(|mark| mark.at).collect::<Vec<_>>();
    let boxed = marks(&s);
    s.surface.update(&mut s.vcx, |g, cx| g.look_at(Some("l1".into()), cx));
    let recorder = s.recorder.clone();
    settle(cx, move |_| recorder.marks.borrow().len() == 8);
    let shown = marks(&s);
    assert_ne!(shown, boxed);
    // Between it and the edge, round 400 to 500 of 640 across.
    assert!(shown.iter().all(|[x, _]| (0.6..0.8).contains(x)), "{shown:?}");
    assert_eq!(s.rig.kernel.published(PROJECT).unwrap().selection.layers(), ["l0".to_string()]);
    // What is gone stands nowhere.
    s.surface.update(&mut s.vcx, |g, cx| g.look_at(Some(String::new()), cx));
    let recorder = s.recorder.clone();
    settle(cx, move |_| recorder.marks.borrow().is_empty());
}
/// A tap-to-click (down and up in the same instant) picks like a held press.
#[gpui::test]
fn an_instant_click_on_another_layer_selects_it(cx: &mut TestAppContext) {
    let mut s = stage_on(cx, &pair());
    let at = s.point_of([460., 160.]);
    s.vcx
        .simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
    s.vcx
        .simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
    let kernel = s.rig.kernel.clone();
    settle(cx, move |_| {
        kernel.published(PROJECT).unwrap().selection.layers() == ["l1".to_string()]
    });
}
#[gpui::test]
fn a_click_on_empty_canvas_clears_the_selection(cx: &mut TestAppContext) {
    let mut s = stage(cx);
    let at = s.point_of([20., 20.]);
    s.vcx
        .simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
    s.vcx
        .simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
    let kernel = s.rig.kernel.clone();
    settle(cx, move |_| {
        kernel
            .published(PROJECT)
            .unwrap()
            .selection
            .layers()
            .is_empty()
    });
}
#[gpui::test]
fn escape_during_a_move_restores_through_the_kernel(cx: &mut TestAppContext) {
    let mut s = stage(cx);
    let before = s.pose();
    let at = s.point_of([210., 160.]);
    s.vcx
        .simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
    s.vcx.simulate_mouse_move(
        at + point(px(30.), px(0.)),
        MouseButton::Left,
        Modifiers::none(),
    );
    let surface = s.surface.clone();
    let idle = surface.clone();
    settle(cx, move |cx| idle.read_with(cx, |g, _| g.idle()));
    assert!(surface.read_with(&s.vcx, |g, _| g.gesture_active()));
    assert!(surface.update(&mut s.vcx, |g, cx| g.cancel(cx)));
    let idle = surface.clone();
    settle(cx, move |cx| idle.read_with(cx, |g, _| g.idle()));
    s.refresh(cx);
    assert_eq!(s.pose().position, before.position);
}
#[gpui::test]
fn the_hand_tool_drags_the_view_without_editing(cx: &mut TestAppContext) {
    let mut s = stage(cx);
    s.recorder.tool.set(Some(Tool::Hand));
    let before = s.pose();
    let at = s.point_of([210., 160.]);
    s.drag(cx, at, point(px(30.), px(-12.)), Modifiers::none());
    let moved: Vec<_> = s.recorder.navigation.borrow().clone();
    assert_eq!(moved.len(), 3);
    let total = moved
        .iter()
        .fold(point(px(0.), px(0.)), |sum, change| match change {
            Navigate::Pan(by) => sum + *by,
            other => panic!("{other:?}"),
        });
    assert_eq!(total, point(px(30.), px(-12.)));
    assert_eq!(s.pose().position, before.position);
}
/// The cursor says what a press does (viewer.ts updateStageCursor): move
/// inside the selection, turn just outside a corner (its arc wrapping that
/// corner) and with the Rotate tool, zoom in with the Zoom tool and zoom out
/// while ⌥ is held.
#[gpui::test]
fn the_viewer_cursor_says_what_a_press_does(cx: &mut TestAppContext) {
    let mut s = stage(cx);
    let (center, _, rotate) = s.points();
    let c = s.pose().corners;
    let mid = [(c[0][0] + c[2][0]) / 2., (c[0][1] + c[2][1]) / 2.];
    let toward = |p: [f64; 2]| (p[1] - mid[1]).atan2(p[0] - mid[0]).to_degrees();
    let mut at = |s: &mut Stage, comp: [f64; 2], m: Modifiers| {
        let p = s.point_of(comp);
        s.vcx.simulate_mouse_move(p, None, m);
        cx.run_until_parked();
        s.surface.read_with(&s.vcx, |g, _| g.cursor_style())
    };
    assert_eq!(at(&mut s, center, Modifiers::none()), CursorStyle::Move);
    let top_right = crate::gizmo::rotate_cursor(toward(c[1]));
    #[cfg(target_os = "macos")]
    assert!(
        matches!(top_right, CursorStyle::Custom(_)),
        "AppKit draws the turn cursor"
    );
    assert_eq!(at(&mut s, rotate, Modifiers::none()), top_right);
    // Outside the bottom-left corner the arc wraps that corner instead.
    let m = tokens().metrics;
    let out = f64::from(m.hit / 2. + m.rotate_reach / 2.) / 2f64.sqrt();
    let bottom_left = at(&mut s, [c[3][0] - out, c[3][1] + out], Modifiers::none());
    assert_eq!(bottom_left, crate::gizmo::rotate_cursor(toward(c[3])));
    #[cfg(target_os = "macos")]
    assert_ne!(bottom_left, top_right);
    // Further out than the turn zone, nothing.
    let far = f64::from(m.hit + m.rotate_reach) + 4.;
    let away = [c[0][0] - far, c[0][1] - far];
    assert_eq!(at(&mut s, away, Modifiers::none()), CursorStyle::Arrow);
    s.recorder.tool.set(Some(Tool::Rotate));
    assert_eq!(
        at(&mut s, away, Modifiers::none()),
        crate::gizmo::rotate_cursor(-45.)
    );
    s.recorder.tool.set(Some(Tool::Zoom));
    assert_eq!(at(&mut s, center, Modifiers::none()), CursorStyle::ZoomIn);
    assert_eq!(at(&mut s, center, Modifiers::alt()), CursorStyle::ZoomOut);
    // Letting go of ⌥ without moving flips it back.
    s.vcx.simulate_modifiers_change(Modifiers::none());
    cx.run_until_parked();
    assert_eq!(
        s.surface.read_with(&s.vcx, |g, _| g.cursor_style()),
        CursorStyle::ZoomIn
    );
}
#[gpui::test]
fn viewer_tool_menu_and_shortcuts_keep_hand_zoom_and_rotate_available(cx: &mut TestAppContext) {
    use pm_shell::keyboard::Effect;

    let mut s = stage(cx);
    let (center, _, _) = s.points();
    let point = s.point_of(center);
    let tools = pm_shell::menu::tools();
    for (key, command, tool, cursor) in [
        ("h", "toolHand", Tool::Hand, CursorStyle::OpenHand),
        ("z", "toolZoom", Tool::Zoom, CursorStyle::ZoomIn),
        (
            "w",
            "toolRotate",
            Tool::Rotate,
            crate::gizmo::rotate_cursor(-45.),
        ),
    ] {
        let item = tools.iter().find(|item| item.command == command).unwrap();
        assert_eq!(item.chord, key);
        let mut resolver = pm_shell::keyboard::Resolver::with(pm_shell::keymap::current());
        let effects = resolver.submit(pm_shell::keyboard::Key {
            token: 1,
            chord: key.into(),
            field: false,
            repeat: false,
            up: false,
            compat: false,
        });
        assert!(matches!(
            effects.first(),
            Some(Effect::Dispatch { command, args, .. })
                if command == &item.command && args == &item.args
        ));
        // The window's command handler supplies the selected tool to this host.
        s.recorder.tool.set(Some(tool));
        s.vcx.simulate_mouse_move(point, None, Modifiers::none());
        cx.run_until_parked();
        assert_eq!(s.surface.read_with(&s.vcx, |g, _| g.cursor_style()), cursor);
    }
}

/// The selection's outline moves with the view while the Hand drags it, not
/// on release.
#[gpui::test]
fn the_outline_follows_a_hand_pan_while_held(cx: &mut TestAppContext) {
    let mut s = stage(cx);
    s.recorder.tool.set(Some(Tool::Hand));
    let origin = |s: &Stage| {
        s.recorder
            .placements
            .borrow()
            .iter()
            .rev()
            .find_map(|p| *p)
            .expect("an outline placed")
            .origin
    };
    let before = origin(&s);
    let at = s.point_of([210., 160.]);
    s.vcx
        .simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
    s.vcx.simulate_mouse_move(
        at + point(px(30.), px(-12.)),
        MouseButton::Left,
        Modifiers::none(),
    );
    // Still held: the outline is where the view now is.
    let held = origin(&s);
    assert_eq!([held[0] - before[0], held[1] - before[1]], [30., -12.]);
    s.vcx.simulate_mouse_up(
        at + point(px(30.), px(-12.)),
        MouseButton::Left,
        Modifiers::none(),
    );
}
#[gpui::test]
fn the_zoom_tool_keeps_the_point_under_the_pointer(cx: &mut TestAppContext) {
    let mut s = stage(cx);
    s.recorder.tool.set(Some(Tool::Zoom));
    let at = s.point_of([300., 100.]);
    s.vcx.simulate_click(at, Modifiers::alt());
    let [Navigate::Zoom { factor, .. }] = s.recorder.navigation.borrow().clone()[..] else {
        panic!("one zoom step");
    };
    assert_eq!(factor, 0.8);
    let center = point(px(500.), px(300.));
    let pointer = point(px(700.), px(400.));
    let change = Navigate::Zoom {
        factor: 2.,
        at: pointer,
    };
    let (zoom, pan) = crate::gizmo::navigated(change, 1., [0., 0.], center, 8.);
    assert_eq!(zoom, 2.);
    // 200, 100 from centre now lands 400, 200 out: the view moves back by that.
    assert_eq!(pan, [-200., -100.]);
}
/// A trackpad's two-finger drag pans the 2D viewer with the fingers, and keeps
/// gliding through the momentum after they lift; a mouse wheel still zooms.
#[gpui::test]
fn a_two_finger_drag_pans_the_viewer(cx: &mut TestAppContext) {
    let mut s = stage(cx);
    let at = s.point_of([300., 100.]);
    let scroll = |dx: f32, dy: f32, is_momentum: bool| gpui::ScrollWheelEvent {
        is_momentum,
        position: at,
        delta: gpui::ScrollDelta::Pixels(point(px(dx), px(dy))),
        modifiers: Modifiers::none(),
        touch_phase: gpui::TouchPhase::Moved,
    };
    s.vcx.simulate_event(scroll(12., -5., false));
    s.vcx.simulate_event(scroll(3., -1., true));
    s.vcx.simulate_event(gpui::ScrollWheelEvent {
        is_momentum: false,
        position: at,
        delta: gpui::ScrollDelta::Lines(point(0., 1.)),
        modifiers: Modifiers::none(),
        touch_phase: gpui::TouchPhase::Moved,
    });
    let navigation = s.recorder.navigation.borrow().clone();
    assert_eq!(
        navigation[..2],
        [
            Navigate::Pan(point(px(12.), px(-5.))),
            Navigate::Pan(point(px(3.), px(-1.))),
        ]
    );
    assert!(matches!(navigation[2..], [Navigate::Zoom { .. }]), "{navigation:?}");
}
/// The app's state and its delegate in the shape that panicked: the owner holds
/// the surface, updates it during its own update, and the host reads the owner.
struct Owner {
    surface: Option<Entity<GizmoSurface>>,
    overlays: usize,
}
impl gpui::Render for Owner {
    fn render(&mut self, _: &mut gpui::Window, _: &mut gpui::Context<Self>) -> impl gpui::IntoElement {
        gpui::div()
    }
}
struct OwnerHost(gpui::WeakEntity<Owner>);
impl Host for OwnerHost {
    fn time(&self, cx: &App) -> f64 {
        self.0
            .upgrade()
            .map_or(0., |o| o.read(cx).overlays as f64 * 0.)
    }
    fn playing(&self, cx: &App) -> bool {
        self.0.upgrade().is_some_and(|o| o.read(cx).overlays > 99)
    }
    fn frame(&self, bounds: Bounds<Pixels>, cx: &App) -> Option<ViewFrame> {
        self.0.upgrade()?.read(cx);
        Some(ViewFrame {
            origin: bounds.origin,
            scale: 1.,
            size: [640., 360.],
        })
    }
    fn tool(&self, _: &App) -> Tool {
        Tool::Select
    }
    fn overlay(&self, _: Vec<OverlayLine>, _: Option<crate::gizmo_layer::Placement>, cx: &mut App) {
        let _ = self.0.update(cx, |o, _| o.overlays += 1);
    }
    fn navigate(&self, _: Navigate, _: &mut App) {}
    fn layer_menu(&self, _: Option<String>, _: &mut gpui::Window, _: &mut App) {}
    fn report(&self, _: String, _: &mut App) {}
    fn pause(&self, cx: &mut App) {
        // As the app's: it reads the owner to reach the viewer.
        if let Some(o) = self.0.upgrade() {
            o.read(cx);
        }
    }
}
/// Acceptance run 26 (PM-480, 2 of 2): Return with a text layer selected,
/// from the controller's own command. The edit reads the controller (the
/// time, pausing playback) through the host: run inside the owner's update
/// it aborted the app; it starts once that update is over.
#[gpui::test]
fn return_on_a_selected_text_during_the_owners_update_never_reads_it_while_leased(
    cx: &mut TestAppContext,
) {
    let rig = rig_project(
        "viewer",
        &project_of("text").replace(r#""d":{"w":100,"h":100}"#, r#""d":{"text":"Hi"}"#),
    );
    let select = SelectionCall::Layers {
        ids: vec!["l0".into()],
        add: false,
    };
    rig.kernel
        .call(PROJECT, Request::new(Caller::native(), select))
        .wait()
        .unwrap()
        .unwrap();
    let kernel = rig.kernel.clone();
    cx.executor().allow_parking();
    let (owner, vcx) = cx.add_window_view(|_, _| Owner {
        surface: None,
        overlays: 0,
    });
    let weak = owner.downgrade();
    let surface = vcx.new(|_| {
        GizmoSurface::new(kernel, PROJECT.into(), tokens(), Rc::new(OwnerHost(weak)))
    });
    owner.update(vcx, |o, _| o.surface = Some(surface.clone()));
    // Controller::command("text.editSelected"), under the owner's lease.
    let edits = owner.update_in(vcx, |o, window, cx| {
        let surface = o.surface.clone().unwrap();
        crate::gizmo::text::edit_selected_text_after(surface, window, cx)
    });
    assert!(edits, "one unlocked text layer is selected");
    vcx.run_until_parked();
    let open = surface.clone();
    settle(cx, move |cx| open.read_with(cx, |g, _| g.text_open().is_some()));
}
/// Acceptance run 26 (PM-480): digits typed for a number field that did not
/// take the click turned the view 3D (0) and orbited it. View ▸ 3D's keys
/// act only while the 3D view has the keyboard, in Free View; elsewhere
/// digits do what v1's did. Fly Navigation's key is not a digit.
#[test]
fn digits_reach_the_3d_view_only_while_it_has_the_keyboard_in_free_view() {
    assert!(!crate::gizmo::studio_key("nav", true, true, false));
    assert!(!crate::gizmo::studio_key("look", true, true, false), "0 never turns 3D on by key");
    assert!(!crate::gizmo::studio_key("nav", false, true, true), "the 3D view has no keyboard");
    assert!(crate::gizmo::studio_key("nav", true, true, true));
    assert!(
        crate::gizmo::studio_key("look", true, true, true),
        "0 leaves Free View"
    );
    assert!(crate::gizmo::studio_key("fly", false, true, false));
    assert!(!crate::gizmo::studio_key("fly", false, false, false));
}
#[gpui::test]
fn refreshing_during_the_owners_update_never_reads_it_while_leased(cx: &mut TestAppContext) {
    let rig = rig_project("viewer", &project());
    let kernel = rig.kernel.clone();
    let owner = cx.new(|_| Owner {
        surface: None,
        overlays: 0,
    });
    let weak = owner.downgrade();
    let surface =
        cx.new(|_| GizmoSurface::new(kernel, PROJECT.into(), tokens(), Rc::new(OwnerHost(weak))));
    owner.update(cx, |o, _| o.surface = Some(surface));
    // Controller::refresh, tick_builtins and toggleLayerControls, each under lease.
    owner.update(cx, |o, cx| {
        let surface = o.surface.clone().unwrap();
        surface.update(cx, |s, cx| s.refresh(cx));
    });
    owner.update(cx, |o, cx| {
        let surface = o.surface.clone().unwrap();
        surface.update(cx, |s, cx| s.toggle_controls(cx));
    });
    let check = owner.clone();
    settle(cx, move |cx| check.read_with(cx, |o, _| o.overlays >= 2));
    // The pointer over an Outliner row (`layerHover:`), then off it.
    for row in [Some("l0".to_owned()), None] {
        let drawn = owner.read_with(cx, |o, _| o.overlays);
        owner.update(cx, |o, cx| {
            let surface = o.surface.clone().unwrap();
            surface.update(cx, |s, cx| s.studio_hover_layer(row, cx));
        });
        let check = owner.clone();
        settle(cx, move |cx| check.read_with(cx, |o, _| o.overlays > drawn));
    }
}
#[gpui::test]
fn zoom_stops_at_what_the_view_state_accepts_and_the_display_can_show(_: &mut TestAppContext) {
    use pm_panel_viewerchrome::Navigation;
    let at = point(px(0.), px(0.));
    let zoom = |limit: f64| {
        let change = Navigate::Zoom { factor: 10., at };
        crate::gizmo::navigated(change, 4., [0., 0.], at, limit).0
    };
    assert_eq!(zoom(100.), 8.);
    let limit = pm_shell::zoom_limit([1920., 1080.], 2.);
    assert!((limit - 2.1333).abs() < 1e-3);
    assert_eq!(zoom(limit), limit);
    let stored = Navigation {
        fit: false,
        zoom: zoom(100.),
        pan: Default::default(),
    };
    assert!(stored.checked().is_ok());
}
/// A hand drag under load: publications of earlier steps land between events.
#[gpui::test]
fn publications_never_undo_navigation_they_are_behind(_: &mut TestAppContext) {
    use pm_panel_viewerchrome::{Navigation, Point as Pan};
    let center = point(px(0.), px(0.));
    let mut view = crate::gizmo::ViewPlacement::default();
    let step = Navigate::Pan(point(px(10.), px(0.)));
    view.navigate(step, center, 8.);
    view.navigate(step, center, 8.);
    let behind = Navigation {
        fit: false,
        zoom: 1.,
        pan: Pan { x: 10., y: 0. },
    };
    view.adopt(&behind);
    view.navigate(step, center, 8.);
    assert_eq!(view.pan, [30., 0.]);
    // Two wheel steps in one frame both count, without a render between them.
    let at = point(px(0.), px(0.));
    let wheel = Navigate::Zoom { factor: 2., at };
    view.navigate(wheel, center, 8.);
    view.navigate(wheel, center, 8.);
    assert_eq!(view.scale.get(), 4.);
    view.written();
    view.adopt(&behind);
    assert_eq!(view.pan, [10., 0.]);
}
/// Hand protection written by a nudge or Center Anchor must not stop the viewer.
#[gpui::test]
fn a_drag_edits_a_channel_a_previous_hand_edit_protected(cx: &mut TestAppContext) {
    let protected = project().replace(
        r#""fx":[]}]}"#,
        r#""fx":[],"locked_intent":{"position.x":"human"}}]}"#,
    );
    let mut s = stage_on(cx, &protected);
    let before = s.pose();
    let (centre, _, _) = s.points();
    let at = s.point_of(centre);
    s.drag(cx, at, point(px(30.), px(0.)), Modifiers::none());
    assert_eq!(s.pose().position[0], before.position[0] + 30.);
    let p = s.rig.kernel.published(PROJECT).unwrap();
    let root = p.snapshot.root().unwrap();
    let layer = pm_kernel::model::find_layer(root, "l0")
        .and_then(|at| pm_kernel::model::layer_at(root, &at))
        .unwrap();
    assert!(
        layer
            .get("locked_intent")
            .and_then(|i| i.get("position.y"))
            .is_some()
    );
}
/// A selected group and its member: the member follows the group, once.
#[gpui::test]
fn dragging_a_group_with_its_member_moves_the_member_once(cx: &mut TestAppContext) {
    let grouped = pair()
        .replace(
            r#""id":"l1","type":"shape""#,
            r#""id":"l1","group":"g","type":"shape""#,
        )
        .replace(
            r#""layers":[{"#,
            r#""layers":[{"id":"g","type":"group","name":"Group","from":0,"dur":2,"on":true,"p":{"position.x":{"v":0,"kf":[]},"position.y":{"v":0,"kf":[]},"scale.x":{"v":100,"kf":[]},"scale.y":{"v":100,"kf":[]},"rotation":{"v":0,"kf":[]},"opacity":{"v":100,"kf":[]}},"d":{},"fx":[]},{"#,
        );
    let mut s = stage_on(cx, &grouped);
    s.rig
        .kernel
        .call(
            PROJECT,
            Request::new(
                Caller::native(),
                SelectionCall::Layers {
                    ids: vec!["g".into(), "l1".into()],
                    add: false,
                },
            ),
        )
        .wait()
        .unwrap()
        .unwrap();
    s.refresh(cx);
    let at = s.point_of([460., 160.]);
    s.drag(cx, at, point(px(40.), px(0.)), Modifiers::none());
    let p = s.rig.kernel.published(PROJECT).unwrap();
    let mut mirror = pm_kernel::QueryMirror::new(&p);
    let mut x = |id: &str| {
        mirror
            .queries()
            .evaluate(None, id, "position.x", 0.5)
            .unwrap()
            .as_f64()
            .unwrap()
    };
    assert_eq!((x("g"), x("l1")), (40., 450.));
}
#[gpui::test]
fn right_click_cancels_a_viewer_gizmo_drag_and_then_opens_menus_normally(cx: &mut TestAppContext) {
    let mut s = stage(cx);
    let before = s.pose();
    let history = s.rig.kernel.published(PROJECT).unwrap().history.entries;
    let (_, corner, _) = s.points();
    let at = s.point_of(corner);
    let moved = at + point(px(50.), px(50.));
    let outside = point(px(-5.), px(-5.));
    let none = Modifiers::none();
    s.vcx.simulate_mouse_down(at, MouseButton::Left, none);
    s.vcx.simulate_mouse_move(moved, MouseButton::Left, none);
    let surface = s.surface.clone();
    settle(cx, move |cx| surface.read_with(cx, |g, _| g.idle()));
    assert!(s.rig.kernel.published(PROJECT).unwrap().entry.is_some());
    s.vcx.simulate_mouse_down(outside, MouseButton::Right, none);
    s.vcx.simulate_mouse_up(outside, MouseButton::Right, none);
    s.vcx.simulate_mouse_move(moved, MouseButton::Left, none);
    s.vcx.simulate_mouse_up(moved, MouseButton::Left, none);
    let surface = s.surface.clone();
    settle(cx, move |cx| surface.read_with(cx, |g, _| g.idle()));
    assert!(s.rig.kernel.published(PROJECT).unwrap().entry.is_none());
    assert_eq!(s.rig.kernel.published(PROJECT).unwrap().history.entries, history);
    s.refresh(cx);
    assert_eq!(s.pose().scale, before.scale);
    assert_eq!(s.recorder.menus.get(), 0);

    let at = s.point_of([320., 180.]);
    s.vcx.simulate_mouse_down(at, MouseButton::Right, none);
    s.vcx.simulate_mouse_up(at, MouseButton::Right, none);
    let recorder = s.recorder.clone();
    settle(cx, move |_| recorder.menus.get() == 1);
    assert_eq!(s.recorder.menus.get(), 1);
}

#[gpui::test]
fn a_secondary_press_selects_the_layer_and_opens_the_layer_menu(cx: &mut TestAppContext) {
    let mut s = stage_on(cx, &pair());
    let at = s.point_of([460., 160.]);
    let (kernel, recorder) = (s.rig.kernel.clone(), s.recorder.clone());
    s.vcx
        .simulate_mouse_down(at, MouseButton::Right, Modifiers::none());
    s.vcx
        .simulate_mouse_up(at, MouseButton::Right, Modifiers::none());
    settle(cx, move |_| recorder.menus.get() == 1);
    let selected = kernel
        .published(PROJECT)
        .unwrap()
        .selection
        .layers()
        .to_vec();
    assert_eq!(selected, ["l1"]);
}
/// The Resolution pop-up reaches the quality the engine renders the viewer at.
#[gpui::test]
fn the_resolution_popup_changes_the_render_scale(cx: &mut TestAppContext) {
    let rig = rig("viewer", 1);
    let first = publication(&rig);
    let (view, mut vcx) = window(cx, &rig, first, Natives::default());
    vcx.run_until_parked();
    let quality = |rig: &Rig| {
        let ui = rig.kernel.published(PROJECT).unwrap().ui_state.clone();
        crate::viewer2::engine_quality(pm_panel_viewerchrome::Chrome::read(&ui).unwrap().quality)
    };
    assert_eq!(quality(&rig), pm_engine_service::Quality::Auto);
    let popup = view
        .read_with(&vcx, |v, _| v.semantic_id_starting("viewer.quality"))
        .expect("Resolution pop-up");
    view.update(&mut vcx, |v, cx| {
        v.change_semantic(&popup, serde_json::json!("0.5"), cx)
    });
    let check = rig.kernel.clone();
    settle(cx, move |_| {
        let ui = check.published(PROJECT).unwrap().ui_state.clone();
        pm_panel_viewerchrome::Chrome::read(&ui).is_ok_and(|c| {
            crate::viewer2::engine_quality(c.quality) == pm_engine_service::Quality::Half
        })
    });
    assert_eq!(quality(&rig), pm_engine_service::Quality::Half);
}
/// A selected layer the playhead is outside of draws no box (viewer.ts
/// visibleSelectionLayers); the active one keeps its own.
#[gpui::test]
fn a_selected_layer_outside_the_playhead_has_no_box(cx: &mut TestAppContext) {
    let later = pair().replace(
        r#""name":"Other","from":0,"dur":2"#,
        r#""name":"Other","from":1,"dur":1"#,
    );
    let mut s = stage_on(cx, &later);
    let both = SelectionCall::Layers {
        ids: vec!["l0".into(), "l1".into()],
        add: false,
    };
    let call = Request::new(Caller::native(), both);
    s.rig.kernel.call(PROJECT, call).wait().unwrap().unwrap();
    s.refresh(cx);
    let ids: Vec<String> = s.surface.read_with(&s.vcx, |g, _| {
        g.poses().iter().map(|p| p.id.clone()).collect()
    });
    assert_eq!(ids, ["l0".to_string()]);
}
fn layer_value(kernel: &pm_kernel::KernelHandle, id: &str) -> Option<pm_model::Value> {
    let p = kernel.published(PROJECT).unwrap();
    let root = p.snapshot.root().unwrap();
    let at = pm_kernel::model::find_layer(root, id)?;
    Some(pm_kernel::model::layer_at(root, &at)?.to_value())
}
/// A static channel value: `p` of a layer, or of its first mask.
fn channel(layer: &pm_model::Value, mask: bool, key: &str) -> Option<f64> {
    let owner = if mask {
        layer.get("masks")?.as_array()?.first()?
    } else {
        layer
    };
    owner.get("p")?.get(key)?.get("v")?.as_f64()
}
#[gpui::test]
fn shape_previews_invert_only_while_drawing(cx: &mut TestAppContext) {
    use crate::gizmo_layer::drawing;
    let mut s = stage(cx);
    let start = s.point_of([300., 200.]);
    let end = s.point_of([360., 240.]);
    let inverted = |s: &Stage| {
        let at = s.recorder.placements.borrow().last().copied().flatten().unwrap();
        drawing(&s.recorder.lines.borrow(), &s.recorder.marks.borrow(), at, 2.)
            .into_iter()
            .filter(|(look, _)| look.invert)
            .map(|(look, path)| {
                assert_eq!(look.stroke, Some([1.; 4]));
                assert_eq!(look.fill, None);
                path.len()
            })
            .collect::<Vec<_>>()
    };
    for (variant, edges) in [("rect", 4), ("ellipse", 32)] {
        s.recorder.tool.set(Some(Tool::Shape));
        *s.recorder.variant.borrow_mut() = Some(variant.into());
        s.vcx.simulate_mouse_down(start, MouseButton::Left, Modifiers::none());
        s.vcx.simulate_mouse_move(end, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
        assert_eq!(inverted(&s), [edges]);
        assert!(s.surface.update(&mut s.vcx, |g, cx| g.cancel(cx)));
        s.vcx.simulate_mouse_up(end, MouseButton::Left, Modifiers::none());
        assert!(inverted(&s).is_empty());
    }
}

/// Shape tool with nothing selected: the drag draws a new shape layer of
/// the drawn size at Scale 100% (After Effects; v1 drew a 100 px shape
/// scaled to it, which stretched strokes and corners), selected, in one
/// undo step.
#[gpui::test]
fn the_shape_tool_draws_a_shape_layer_from_a_drag(cx: &mut TestAppContext) {
    let mut s = stage_on(cx, &project_of("shape"));
    let none = SelectionCall::Layers {
        ids: vec![],
        add: false,
    };
    s.rig
        .kernel
        .call(PROJECT, Request::new(Caller::native(), none))
        .wait()
        .unwrap()
        .unwrap();
    cx.run_until_parked();
    let before_selection = s.rig.kernel.published(PROJECT).unwrap().selection.clone();
    s.recorder.tool.set(Some(Tool::Shape));
    let at = s.point_of([300., 200.]);
    // The stage's drag waits for a selected layer's box; there is none yet.
    let m = Modifiers::none();
    s.vcx.simulate_mouse_down(at, MouseButton::Left, m);
    for step in 1..=3 {
        let by = step as f32 / 3.;
        s.vcx
            .simulate_mouse_move(at + point(px(60. * by), px(40. * by)), MouseButton::Left, m);
        cx.run_until_parked();
    }
    s.vcx
        .simulate_mouse_up(at + point(px(60.), px(40.)), MouseButton::Left, m);
    let kernel = s.rig.kernel.clone();
    settle(cx, move |_| {
        !kernel.published(PROJECT).unwrap().selection.layers().is_empty()
    });
    let p = s.rig.kernel.published(PROJECT).unwrap();
    let id = p.selection.layers()[0].clone();
    let layer = layer_value(&s.rig.kernel, &id).unwrap();
    assert_eq!(
        layer.get("type").and_then(pm_model::Value::as_str),
        Some("shape")
    );
    assert_eq!(channel(&layer, false, "position.x"), Some(330.));
    assert_eq!(channel(&layer, false, "position.y"), Some(220.));
    assert_eq!(channel(&layer, false, "scale.x").unwrap_or(100.), 100.);
    assert_eq!(channel(&layer, false, "scale.y").unwrap_or(100.), 100.);
    let content = |key: &str| layer.get("d")?.get(key)?.as_f64();
    assert_eq!((content("w"), content("h")), (Some(60.), Some(40.)));
    s.refresh(cx);
    let corners = s.pose().corners;
    assert_eq!((corners[0], corners[2]), ([300., 200.], [360., 240.]), "where it was drawn");
    let undo = Request::new(Caller::native(), Call::History(HistoryCall::Undo));
    s.rig.kernel.call(PROJECT, undo).wait().unwrap().unwrap();
    assert!(layer_value(&s.rig.kernel, &id).is_none(), "one undo step");
    assert_eq!(
        s.rig.kernel.published(PROJECT).unwrap().selection,
        before_selection
    );
    s.rig
        .kernel
        .call(PROJECT, Request::new(Caller::native(), HistoryCall::Redo))
        .wait()
        .unwrap()
        .unwrap();
    assert!(layer_value(&s.rig.kernel, &id).is_some());
    assert_eq!(
        s.rig.kernel.published(PROJECT).unwrap().selection.layers(),
        [id]
    );
}
/// A shape v1 drew (a 100 px source scaled to the drawn size) opens and
/// stands exactly where it did: only newly drawn shapes changed.
#[gpui::test]
fn a_shape_v1_drew_stands_where_it_did(cx: &mut TestAppContext) {
    let v1 = project_of("shape")
        .replace(r#""position.x":{"v":200,"#, r#""position.x":{"v":330,"#)
        .replace(r#""position.y":{"v":150,"#, r#""position.y":{"v":220,"#)
        .replace(r#""scale.x":{"v":100,"#, r#""scale.x":{"v":60,"#)
        .replace(r#""scale.y":{"v":100,"#, r#""scale.y":{"v":40,"#);
    let s = stage_on(cx, &v1);
    let pose = s.pose();
    assert_eq!(pose.scale, [60., 40.]);
    assert_eq!((pose.corners[0], pose.corners[2]), ([300., 200.], [360., 240.]));
}
/// With a maskable layer selected the drawn box becomes a mask on it.
#[gpui::test]
fn the_shape_tool_draws_a_mask_on_a_selected_image(cx: &mut TestAppContext) {
    let mut s = stage(cx);
    s.recorder.tool.set(Some(Tool::Shape));
    let at = s.point_of([300., 200.]);
    s.drag(cx, at, point(px(60.), px(40.)), Modifiers::none());
    let kernel = s.rig.kernel.clone();
    settle(cx, move |_| {
        layer_value(&kernel, "l0").is_some_and(|l| channel(&l, true, "w").is_some())
    });
    let layer = layer_value(&s.rig.kernel, "l0").unwrap();
    assert_eq!(channel(&layer, true, "feather"), Some(0.));
    assert_eq!(channel(&layer, true, "w"), Some(60.));
    assert_eq!(channel(&layer, true, "h"), Some(40.));
    let p = s.rig.kernel.published(PROJECT).unwrap();
    assert_eq!(p.selection.layers(), ["l0".to_string()]);
}

/// Acceptance run 27 (PM-502): with a shape layer selected the Shape tool
/// draws a mask on it, as over any other layer (After Effects), not a new
/// layer as v1 did.
#[gpui::test]
fn the_shape_tool_draws_a_mask_on_a_selected_shape_layer(cx: &mut TestAppContext) {
    let mut s = stage_on(cx, &project_of("shape"));
    s.recorder.tool.set(Some(Tool::Shape));
    let at = s.point_of([300., 200.]);
    s.drag(cx, at, point(px(60.), px(40.)), Modifiers::none());
    let kernel = s.rig.kernel.clone();
    settle(cx, move |_| {
        layer_value(&kernel, "l0").is_some_and(|l| channel(&l, true, "w").is_some())
    });
    let layer = layer_value(&s.rig.kernel, "l0").unwrap();
    assert_eq!(channel(&layer, true, "w"), Some(60.));
    assert_eq!(channel(&layer, true, "h"), Some(40.));
    let p = s.rig.kernel.published(PROJECT).unwrap();
    assert_eq!(p.selection.layers(), ["l0".to_string()], "no new layer");
}
fn text_of(layer: &pm_model::Value) -> Option<String> {
    layer.get("d")?.get("text")?.as_str().map(str::to_owned)
}
#[gpui::test]
fn the_text_tool_keeps_the_key_typed_until_its_text_has_the_keyboard(cx: &mut TestAppContext) {
    // Acceptance run 25: Command-T, a click, a key, 20 times under load; the
    // first ones made nothing. The key typed after the click is held for
    // the text; it was handed over when the editor was only asked for the
    // keyboard, which AppKit moves a present later, so it ran as a shortcut
    // and the empty text left nothing (PM-465).
    let mut s = stage(cx);
    s.recorder.tool.set(Some(Tool::Text));
    s.recorder.late_focus.set(true);
    let at = s.point_of([400., 300.]);
    s.vcx.simulate_click(at, Modifiers::none());
    let recorder = s.recorder.clone();
    settle(cx, move |_| recorder.input.borrow().is_some());
    let input = s.recorder.input.borrow().clone().unwrap();
    cx.run_until_parked();
    assert!(!input.focused());
    assert!(pm_shell::typing::expecting(), "still waiting: the editor has no keyboard yet");
    input.focused.set(true);
    settle(cx, |_| !pm_shell::typing::expecting());
}
#[cfg(not(target_os = "macos"))]
#[gpui::test]
fn viewer_canvas_field_commits_typing_instead_of_running_shortcuts(cx: &mut TestAppContext) {
    let mut s = stage(cx);
    s.recorder.canvas_field.set(true);
    s.recorder.tool.set(Some(Tool::Text));
    let at = s.point_of([400., 300.]);
    s.vcx.simulate_click(at, Modifiers::none());
    let kernel = s.rig.kernel.clone();
    settle(cx, move |_| kernel.published(PROJECT).unwrap().selection.layers() != ["l0"]);
    let id = s.rig.kernel.published(PROJECT).unwrap().selection.layers()[0].clone();
    s.vcx.simulate_input("Draft");
    s.vcx.simulate_keystrokes("ctrl-a");
    s.vcx.simulate_input("Drift");
    s.vcx.simulate_keystrokes("escape");
    let surface = s.surface.clone();
    settle(cx, move |cx| surface.read_with(cx, |g, _| g.text_open().is_none()));
    assert_eq!(layer_value(&s.rig.kernel, &id).and_then(|l| text_of(&l)).as_deref(), Some("Drift"));
}

/// The Text tool's click makes a layer inside one gesture: typing writes it,
/// Command-Return commits, the layer is named after its text, the tool goes
/// back to Select and one Undo removes it all.
#[gpui::test]
fn the_text_tool_types_a_new_layer_in_one_undo_step(cx: &mut TestAppContext) {
    let mut s = stage(cx);
    let mut review = crate::see_changes::State::default();
    assert!(!review.follow_edits(&s.rig.kernel.published(PROJECT).unwrap()));
    s.recorder.tool.set(Some(Tool::Text));
    let at = s.point_of([400., 300.]);
    s.vcx.simulate_click(at, Modifiers::none());
    let recorder = s.recorder.clone();
    settle(cx, move |_| recorder.input.borrow().is_some());
    let input = s.recorder.input.borrow().clone().unwrap();
    let kernel = s.rig.kernel.clone();
    settle(cx, move |_| {
        kernel.published(PROJECT).unwrap().selection.layers() != ["l0"]
    });
    let id = s.rig.kernel.published(PROJECT).unwrap().selection.layers()[0].clone();
    for part in ["Hel", "lo", " there"] {
        input.type_text(part);
        cx.run_until_parked();
    }
    let kernel = s.rig.kernel.clone();
    let probe = id.clone();
    settle(cx, move |_| {
        layer_value(&kernel, &probe)
            .and_then(|l| text_of(&l))
            .as_deref()
            == Some("Hello there")
    });
    input.key("commit");
    let surface = s.surface.clone();
    settle(cx, move |cx| {
        surface.read_with(cx, |g, _| g.text_open().is_none())
    });
    let layer = layer_value(&s.rig.kernel, &id).unwrap();
    assert_eq!(
        layer.get("type").and_then(pm_model::Value::as_str),
        Some("text")
    );
    assert_eq!(
        layer.get("name").and_then(pm_model::Value::as_str),
        Some("Hello there")
    );
    assert_eq!(channel(&layer, false, "position.x"), Some(400.));
    assert!(
        review.follow_edits(&s.rig.kernel.published(PROJECT).unwrap()),
        "typing a new layer must retire the previous agent's review marks"
    );
    assert_eq!(s.recorder.commands.borrow().as_slice(), ["toolSelect"]);
    let undo = Request::new(Caller::native(), Call::History(HistoryCall::Undo));
    s.rig.kernel.call(PROJECT, undo).wait().unwrap().unwrap();
    assert!(layer_value(&s.rig.kernel, &id).is_none(), "one undo step");
    assert!(layer_value(&s.rig.kernel, "l0").is_some());
}
/// How a fast typist ends a text edit.
#[derive(Clone, Copy, Debug)]
enum Ending {
    /// Escape, which the window's key handling sends ahead of queued keys.
    Escape,
    /// Command-Return in the text.
    CommandReturn,
    /// A click on the canvas away from the text.
    ClickOutside,
    /// Another tool from the toolbar: the text loses the keyboard.
    ToolSwitch,
}
/// Types "Hello", then " there" faster than it is handed to the editor (it
/// is still on its way when the edit ends), ends the edit `ending`'s way and
/// returns what the layer holds.
fn fast_typing_then(cx: &mut TestAppContext, ending: Ending) -> Option<String> {
    let mut s = stage(cx);
    s.recorder.tool.set(Some(Tool::Text));
    let at = s.point_of([400., 300.]);
    s.vcx.simulate_click(at, Modifiers::none());
    let recorder = s.recorder.clone();
    settle(cx, move |_| recorder.input.borrow().is_some());
    let kernel = s.rig.kernel.clone();
    settle(cx, move |_| {
        kernel.published(PROJECT).unwrap().selection.layers() != ["l0"]
    });
    let id = s.rig.kernel.published(PROJECT).unwrap().selection.layers()[0].clone();
    let input = s.recorder.input.borrow().clone().unwrap();
    input.type_text("Hello");
    cx.run_until_parked();
    input.type_queued(" there");
    match ending {
        Ending::Escape => {
            assert!(s.surface.update(&mut s.vcx, |g, cx| g.cancel(cx)));
        }
        Ending::CommandReturn => input.key("commit"),
        Ending::ClickOutside => {
            let away = s.point_of([40., 40.]);
            s.vcx.simulate_click(away, Modifiers::none());
        }
        Ending::ToolSwitch => {
            s.recorder.tool.set(Some(Tool::Hand));
            input.focused.set(false);
            input.send(TextEvent::Blurred);
        }
    }
    let surface = s.surface.clone();
    settle(cx, move |cx| surface.read_with(cx, |g, _| g.text_open().is_none()));
    assert!(input.pending.borrow().is_empty(), "{ending:?}: a key was left over");
    layer_value(&s.rig.kernel, &id).and_then(|l| text_of(&l))
}
// PM-459: typing fast and ending the edit at once keeps every key typed before the
// end, however it ends; none is left to land on the canvas as a shortcut.
#[gpui::test]
fn fast_typing_then_escape_keeps_every_key(cx: &mut TestAppContext) {
    assert_eq!(fast_typing_then(cx, Ending::Escape).as_deref(), Some("Hello there"));
}
#[gpui::test]
fn fast_typing_then_command_return_keeps_every_key(cx: &mut TestAppContext) {
    assert_eq!(
        fast_typing_then(cx, Ending::CommandReturn).as_deref(),
        Some("Hello there")
    );
}
#[gpui::test]
fn fast_typing_then_a_click_outside_keeps_every_key(cx: &mut TestAppContext) {
    assert_eq!(
        fast_typing_then(cx, Ending::ClickOutside).as_deref(),
        Some("Hello there")
    );
}
#[gpui::test]
fn fast_typing_then_another_tool_keeps_every_key(cx: &mut TestAppContext) {
    assert_eq!(
        fast_typing_then(cx, Ending::ToolSwitch).as_deref(),
        Some("Hello there")
    );
}
/// Leaving a fresh layer empty leaves no layer and no history entry.
#[gpui::test]
fn an_empty_new_text_leaves_nothing_behind(cx: &mut TestAppContext) {
    let mut s = stage(cx);
    let before = s.rig.kernel.published(PROJECT).unwrap();
    s.recorder.tool.set(Some(Tool::Text));
    let at = s.point_of([400., 300.]);
    s.vcx.simulate_click(at, Modifiers::none());
    let recorder = s.recorder.clone();
    settle(cx, move |_| recorder.input.borrow().is_some());
    let kernel = s.rig.kernel.clone();
    settle(cx, move |_| {
        kernel.published(PROJECT).unwrap().selection.layers() != ["l0"]
    });
    let id = s.rig.kernel.published(PROJECT).unwrap().selection.layers()[0].clone();
    let input = s.recorder.input.borrow().clone().unwrap();
    input.focused.set(false);
    input.send(TextEvent::Blurred);
    let surface = s.surface.clone();
    settle(cx, move |cx| {
        surface.read_with(cx, |g, _| g.text_open().is_none())
    });
    assert!(layer_value(&s.rig.kernel, &id).is_none());
    let after = s.rig.kernel.published(PROJECT).unwrap();
    assert_eq!(after.history.entries, before.history.entries);
    assert_eq!(after.selection, before.selection);
    let undo = Request::new(Caller::native(), Call::History(HistoryCall::Undo));
    let reply = s
        .rig
        .kernel
        .call(PROJECT, undo)
        .wait()
        .unwrap()
        .unwrap()
        .reply;
    assert!(layer_value(&s.rig.kernel, "l0").is_some(), "{reply:?}");
    assert!(
        !matches!(reply, pm_kernel::Reply::Bool(true)),
        "nothing to undo: {reply:?}"
    );
}
/// Return edits the selected text layer; Escape (a blur) commits the change
/// as one "Edit Text" step that Undo reverts.
#[gpui::test]
fn return_edits_the_selected_text_and_undo_reverts_it(cx: &mut TestAppContext) {
    let mut s = unposed(
        cx,
        &project_of("text").replace(r#""d":{"w":100,"h":100}"#, r#""d":{"text":"Hi"}"#),
    );
    let surface = s.surface.clone();
    s.vcx.update(|window, cx| {
        assert!(crate::gizmo::text::edit_selected_text_after(
            surface.clone(),
            window,
            cx
        ))
    });
    let recorder = s.recorder.clone();
    settle(cx, move |_| recorder.input.borrow().is_some());
    let input = s.recorder.input.borrow().clone().unwrap();
    assert_eq!(input.value(), "Hi");
    input.type_text(" all");
    let kernel = s.rig.kernel.clone();
    settle(cx, move |_| {
        layer_value(&kernel, "l0")
            .and_then(|l| text_of(&l))
            .as_deref()
            == Some("Hi all")
    });
    input.focused.set(false);
    input.send(TextEvent::Blurred);
    let surface = s.surface.clone();
    settle(cx, move |cx| {
        surface.read_with(cx, |g, _| g.text_open().is_none())
    });
    assert_eq!(
        layer_value(&s.rig.kernel, "l0")
            .and_then(|l| text_of(&l))
            .as_deref(),
        Some("Hi all")
    );
    assert!(
        s.recorder.commands.borrow().is_empty(),
        "the Select tool stays"
    );
    let undo = Request::new(Caller::native(), Call::History(HistoryCall::Undo));
    s.rig.kernel.call(PROJECT, undo).wait().unwrap().unwrap();
    assert_eq!(
        layer_value(&s.rig.kernel, "l0")
            .and_then(|l| text_of(&l))
            .as_deref(),
        Some("Hi")
    );
}

#[gpui::test]
fn text_edit_survives_pause_settling_and_return_resumes_the_highlight(cx: &mut TestAppContext) {
    let mut stage = unposed(
        cx,
        &project_of("text").replace(
            r#""d":{"w":100,"h":100}"#,
            r#""d":{"text":{"v":"Hello","kf":[],"expr":null}}"#,
        ),
    );
    stage.recorder.playing.set(true);
    let surface = stage.surface.clone();
    stage.vcx.update(|window, cx| {
        assert!(crate::gizmo::text::edit_selected_text_after(surface, window, cx))
    });
    let recorder = stage.recorder.clone();
    settle(cx, move |_| recorder.input.borrow().is_some());
    let input = stage.recorder.input.borrow().clone().unwrap();
    assert_eq!(input.value(), "Hello");
    stage.recorder.playing.set(false);
    stage.recorder.time.set(Some(0.5 + 1. / 30.));
    stage.surface.update(cx, |g, cx| g.refresh(cx));
    let kernel = stage.rig.kernel.clone();
    settle(cx, move |_| kernel.published(PROJECT).unwrap().entry.is_some());
    input.set_selection(1, 4);
    input.send(TextEvent::Selection { start: 1, end: 4 });
    input.focused.set(false);
    input.send(TextEvent::Blurred);
    let surface = stage.surface.clone();
    let kernel = stage.rig.kernel.clone();
    settle(cx, move |cx| {
        surface.read_with(cx, |g, _| g.text_selection() == Some(("l0", 1, 4)))
            && kernel.published(PROJECT).unwrap().entry.is_none()
    });
    let surface = stage.surface.clone();
    stage.vcx.update(|window, cx| {
        assert!(crate::gizmo::text::edit_selected_text_after(surface, window, cx))
    });
    let resumed = input.clone();
    settle(cx, move |_| resumed.focused());
    assert_eq!(input.selection(), (1, 4));
    stage.surface.update(cx, |g, cx| assert!(g.finish_text(false, cx)));
}

#[gpui::test]
fn text_character_shortcuts_keep_the_range_on_blur_and_undo_together(cx: &mut TestAppContext) {
    let mut stage = unposed(
        cx,
        &project_of("text").replace(
            r#""d":{"w":100,"h":100}"#,
            r#""d":{"text":"A😀BC","weight":400,"size":36,"italic":false}"#,
        ),
    );
    let surface = stage.surface.clone();
    stage.vcx.update(|window, cx| {
        assert!(crate::gizmo::text::edit_selected_text_after(surface, window, cx))
    });
    let recorder = stage.recorder.clone();
    settle(cx, move |_| recorder.input.borrow().is_some());
    let input = stage.recorder.input.borrow().clone().unwrap();
    input.set_selection(1, 3);
    input.send(TextEvent::Selection { start: 1, end: 3 });
    for key in ["larger", "larger10", "bold", "italic", "italic"] {
        input.key(key);
    }
    input.focused.set(false);
    input.send(TextEvent::Blurred);
    let kernel = stage.rig.kernel.clone();
    settle(cx, move |_| {
        kernel.published(PROJECT).unwrap().entry.is_none()
            && layer_value(&kernel, "l0").is_some_and(|l| l.get("d").unwrap().get("styles").is_some())
    });
    stage.surface.read_with(cx, |g, _| assert_eq!(g.text_selection(), Some(("l0", 1, 3))));
    let layer = layer_value(&stage.rig.kernel, "l0").unwrap();
    let d = layer.get("d").unwrap();
    assert_eq!(d.get("size").unwrap().as_f64(), Some(36.));
    let styles = d.get("styles").unwrap().as_array().unwrap();
    assert_eq!(styles.len(), 1);
    let value = |field| styles[0].get("p").unwrap().get(field).unwrap().get("v").unwrap();
    assert_eq!(value("size").as_f64(), Some(47.));
    assert_eq!(value("weight").as_f64(), Some(700.));
    assert_eq!(value("italic").as_bool(), Some(false));
    stage.surface.update(cx, |g, cx| assert!(g.finish_text(false, cx)));
    let undo = Request::new(Caller::native(), HistoryCall::Undo);
    stage.rig.kernel.call(PROJECT, undo).wait().unwrap().unwrap();
    let layer = layer_value(&stage.rig.kernel, "l0").unwrap();
    assert!(layer.get("d").unwrap().get("styles").is_none());
    assert!(layer.get("compat").is_none());
}

fn pen_geometry(path: &pm_model::Value) -> Option<&pm_model::Value> {
    path.get("p")?.get("path")?.get("v")
}

fn pen_points(path: &pm_model::Value) -> Option<&[pm_model::Value]> {
    Some(pen_geometry(path)?.get("contours")?.as_array()?.first()?.get("points")?.as_array()?)
}

/// The Pen tool on a selected image: clicks draw a mask path (a drag pulls
/// out mirrored tangents), a click on the first vertex closes it, and each
/// press is its own undo step.
#[gpui::test]
fn vector_pen_draws_a_closed_mask_path_on_the_selected_layer(cx: &mut TestAppContext) {
    let mut s = stage(cx);
    s.recorder.tool.set(Some(Tool::Pen));
    let press =
        |s: &mut Stage, cx: &mut TestAppContext, at: [f64; 2], by: Option<Point<Pixels>>| {
            let p = s.point_of(at);
            match by {
                Some(by) => s.drag(cx, p, by, Modifiers::none()),
                None => {
                    s.vcx.simulate_click(p, Modifiers::none());
                    let surface = s.surface.clone();
                    settle(cx, move |cx| surface.read_with(cx, |g, _| g.idle()));
                }
            }
            s.surface.update(&mut s.vcx, |g, cx| g.refresh(cx));
        };
    for (vertices, (at, by)) in [
        ([300., 100.], None),
        ([400., 100.], Some(point(px(30.), px(0.)))),
        ([400., 250.], None),
    ]
    .into_iter()
    .enumerate()
    {
        let vertices = vertices + 1;
        press(&mut s, cx, at, by);
        let surface = s.surface.clone();
        settle(cx, move |cx| {
            surface.read_with(cx, |g, _| g.pen_vertices() == vertices)
        });
    }
    let before_close = s.rig.kernel.published(PROJECT).unwrap().history.entries;
    press(&mut s, cx, [300., 100.], None);
    let kernel = s.rig.kernel.clone();
    let closed = move |kernel: &pm_kernel::KernelHandle| {
        layer_value(kernel, "l0").is_some_and(|layer| {
            let path = layer.get("masks").unwrap().as_array().unwrap()[0].get("path").unwrap();
            pen_geometry(path).is_some_and(closed_somewhere)
        })
    };
    let surface = s.surface.clone();
    settle(cx, move |cx| closed(&kernel) && surface.read_with(cx, |g, _| g.idle()));
    assert_eq!(s.recorder.commands.borrow().last().map(String::as_str), Some("toolEditPoints"));
    assert_eq!(s.rig.kernel.published(PROJECT).unwrap().history.entries, before_close);
    let layer = layer_value(&s.rig.kernel, "l0").unwrap();
    let path = layer.get("masks").unwrap().as_array().unwrap()[0].get("path").unwrap();
    let v = pen_points(path).unwrap();
    assert_eq!(v.len(), 3);
    let x = |i: usize, k: &str| v[i].get(k)?.as_f64();
    assert_eq!(x(0, "x"), Some(100.), "the image origin is 200,150");
    assert_eq!(x(1, "outX"), Some(30.));
    assert_eq!(x(1, "inX"), Some(-30.));
    assert_eq!(v[1].get("mirroring").and_then(pm_model::Value::as_str), Some("angleAndLength"));
    // Closing folds into the last placed point.
    s.undo(cx);
    assert!(!closed(&s.rig.kernel));
    let layer = layer_value(&s.rig.kernel, "l0").unwrap();
    assert_eq!(pen_points(layer.get("masks").unwrap().as_array().unwrap()[0].get("path").unwrap()).unwrap().len(), 2);
}

/// The Star variant draws a star shape layer named for it, even over a
/// maskable selection (only rectangles and ellipses become masks).
#[gpui::test]
fn the_star_variant_draws_a_star_layer(cx: &mut TestAppContext) {
    let mut s = stage(cx);
    s.recorder.tool.set(Some(Tool::Shape));
    *s.recorder.variant.borrow_mut() = Some("star".into());
    let at = s.point_of([300., 200.]);
    s.drag(cx, at, point(px(60.), px(40.)), Modifiers::none());
    let kernel = s.rig.kernel.clone();
    settle(cx, move |_| {
        kernel.published(PROJECT).unwrap().selection.layers() != ["l0"]
    });
    let id = s.rig.kernel.published(PROJECT).unwrap().selection.layers()[0].clone();
    let layer = layer_value(&s.rig.kernel, &id).unwrap();
    assert_eq!(
        layer.get("name").and_then(pm_model::Value::as_str),
        Some("Star")
    );
    assert_eq!(
        layer
            .get("d")
            .and_then(|d| d.get("shape"))
            .and_then(pm_model::Value::as_str),
        Some("star")
    );
}
/// A Select-tool drag from empty canvas selects the layers it encloses;
/// Shift toggles them instead.
#[gpui::test]
fn a_marquee_selects_the_layers_it_encloses(cx: &mut TestAppContext) {
    let mut s = stage_on(cx, &pair());
    let clear = SelectionCall::Layers {
        ids: vec![],
        add: false,
    };
    s.rig
        .kernel
        .call(PROJECT, Request::new(Caller::native(), clear))
        .wait()
        .unwrap()
        .unwrap();
    s.surface.update(&mut s.vcx, |g, cx| g.refresh(cx));
    cx.run_until_parked();
    let entries = s.rig.kernel.published(PROJECT).unwrap().history.entries;
    // Around the first square (150..250, 100..200) only.
    let from = s.point_of([120., 80.]);
    s.vcx
        .simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
    let surface = s.surface.clone();
    settle(cx, move |cx| surface.read_with(cx, |g, _| g.idle()));
    for step in 1..=4 {
        let at = from + point(px(40. * step as f32), px(35. * step as f32));
        s.vcx
            .simulate_mouse_move(at, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
    }
    s.vcx.simulate_mouse_up(
        from + point(px(160.), px(140.)),
        MouseButton::Left,
        Modifiers::none(),
    );
    let kernel = s.rig.kernel.clone();
    settle(cx, move |_| {
        kernel.published(PROJECT).unwrap().selection.layers() == ["l0"]
    });
    let published = s.rig.kernel.published(PROJECT).unwrap();
    assert_eq!(published.history.entries, entries + 1);
    assert_eq!(published.history.undo_label.as_deref(), Some("Selection"));
    s.undo(cx);
    assert!(
        s.surface
            .read_with(&s.vcx, |g, _| g.refresh_complete() && g.poses().is_empty())
    );
    assert!(
        s.rig
            .kernel
            .published(PROJECT)
            .unwrap()
            .selection
            .layers()
            .is_empty()
    );
    s.rig
        .kernel
        .call(PROJECT, Request::new(Caller::native(), HistoryCall::Redo))
        .wait()
        .unwrap()
        .unwrap();
    s.refresh(cx);
    assert_eq!(s.surface.read_with(&s.vcx, |g, _| g.poses().len()), 1);
    assert_eq!(
        s.rig.kernel.published(PROJECT).unwrap().selection.layers(),
        ["l0"]
    );
}
/// A marquee whose release the viewer never hears (the button came up over
/// another view) ends when the window reports the release: the rectangle is
/// gone and it selects what it encloses, as a heard release does.
#[gpui::test]
fn a_marquee_whose_release_the_viewer_never_hears_still_ends(cx: &mut TestAppContext) {
    let mut s = stage_on(cx, &pair());
    let clear = SelectionCall::Layers {
        ids: vec![],
        add: false,
    };
    s.rig
        .kernel
        .call(PROJECT, Request::new(Caller::native(), clear))
        .wait()
        .unwrap()
        .unwrap();
    s.surface.update(&mut s.vcx, |g, cx| g.refresh(cx));
    cx.run_until_parked();
    let from = s.point_of([120., 80.]);
    s.vcx
        .simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
    let surface = s.surface.clone();
    settle(cx, move |cx| surface.read_with(cx, |g, _| g.idle()));
    for step in 1..=4 {
        let at = from + point(px(40. * step as f32), px(35. * step as f32));
        s.vcx
            .simulate_mouse_move(at, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
    }
    assert!(s.surface.read_with(&s.vcx, |g, _| g.marquee_drawn()));
    let surface = s.surface.clone();
    s.vcx.update(|window, cx| {
        surface.update(cx, |g, cx| assert!(g.release_unheard(window, cx)));
    });
    assert!(!s.surface.read_with(&s.vcx, |g, _| g.marquee_drawn()));
    let kernel = s.rig.kernel.clone();
    settle(cx, move |_| {
        kernel.published(PROJECT).unwrap().selection.layers() == ["l0"]
    });
    // A second report changes nothing.
    let surface = s.surface.clone();
    s.vcx.update(|window, cx| {
        surface.update(cx, |g, cx| assert!(!g.release_unheard(window, cx)));
    });
}
/// A move that brings the box's right edge within 8 points of the
/// composition's centre snaps onto it; Command moves freely.
#[gpui::test]
fn moves_snap_to_the_composition_centre_unless_command_is_held(cx: &mut TestAppContext) {
    let mut s = stage(cx);
    // The square spans 150..250; 250 + 66 lands 4 short of the centre at 320.
    let (centre, _, _) = s.points();
    let at = s.point_of(centre);
    s.drag(cx, at, point(px(66.), px(0.)), Modifiers::none());
    assert_eq!(s.pose().position, [270., 150.]);
    s.undo(cx);
    let at = s.point_of(centre);
    s.drag(cx, at, point(px(66.), px(0.)), Modifiers::secondary_key());
    assert_eq!(s.pose().position, [266., 150.]);
}
/// Two selected layers share one box: dragging its corner scales both about
/// the opposite corner, and one Undo restores them.
#[gpui::test]
fn the_common_box_scales_a_multiple_selection(cx: &mut TestAppContext) {
    let mut s = stage_on(cx, &pair());
    let both = SelectionCall::Layers {
        ids: vec!["l0".into(), "l1".into()],
        add: false,
    };
    s.rig
        .kernel
        .call(PROJECT, Request::new(Caller::native(), both))
        .wait()
        .unwrap()
        .unwrap();
    s.refresh(cx);
    let surface = s.surface.clone();
    settle(cx, move |cx| {
        surface.read_with(cx, |g, _| g.poses().len() == 2)
    });
    let poses = s.surface.read_with(&s.vcx, |g, _| g.poses());
    let corner = [
        poses
            .iter()
            .flat_map(|p| p.corners)
            .map(|c| c[0])
            .fold(f64::MIN, f64::max),
        poses
            .iter()
            .flat_map(|p| p.corners)
            .map(|c| c[1])
            .fold(f64::MIN, f64::max),
    ];
    let left = poses
        .iter()
        .flat_map(|p| p.corners)
        .map(|c| c[0])
        .fold(f64::MAX, f64::min);
    let top = poses
        .iter()
        .flat_map(|p| p.corners)
        .map(|c| c[1])
        .fold(f64::MAX, f64::min);
    let at = s.point_of(corner);
    let by = point(px((corner[0] - left) as f32), px((corner[1] - top) as f32));
    s.drag(cx, at, by, Modifiers::none());
    let poses = s.surface.read_with(&s.vcx, |g, _| g.poses());
    let l0 = poses.iter().find(|p| p.id == "l0").unwrap();
    assert_eq!(l0.scale, [200., 200.]);
    assert_eq!(
        l0.position,
        [left + (200. - left) * 2., top + (150. - top) * 2.]
    );
    // A parametric shape grows by its size, not its scale.
    let l1 = layer_value(&s.rig.kernel, "l1").unwrap();
    assert_eq!(channel(&l1, false, "scale.x"), Some(100.));
    let w = l1.get("d").and_then(|d| d.get("w")).cloned().unwrap();
    assert_eq!(
        w.as_f64()
            .or_else(|| w.get("v").and_then(pm_model::Value::as_f64)),
        Some(200.)
    );
    s.undo(cx);
    let poses = s.surface.read_with(&s.vcx, |g, _| g.poses());
    assert!(poses.iter().all(|p| p.scale == [100., 100.]));
}
/// A selection's common box snaps as one layer's does: its right handle
/// dragged to just short of the frame's right edge lands on it (both layers
/// scaled by one factor); Command drags freely.
#[gpui::test]
fn the_common_box_handle_snaps_its_edge_and_command_lets_it_go(cx: &mut TestAppContext) {
    for command in [false, true] {
        let mut s = stage_on(cx, &pair());
        select_ids(&mut s, cx, &["l0", "l1"]);
        let surface = s.surface.clone();
        settle(cx, move |cx| surface.read_with(cx, |g, _| g.poses().len() == 2));
        let right = |s: &Stage| {
            s.surface.read_with(&s.vcx, |g, _| {
                g.poses().iter().flat_map(|p| p.corners).map(|c| c[0]).fold(f64::MIN, f64::max)
            })
        };
        // The box spans 100…500 × 100…200; its right edge goes to 637.
        assert_eq!(right(&s), 500.);
        let at = s.point_of([500., 150.]);
        let modifiers = if command { Modifiers::secondary_key() } else { Modifiers::none() };
        s.drag(cx, at, point(px(137.), px(0.)), modifiers);
        // Free, the edge goes where the pointer does (sizes round to 1/1000).
        let (want, within) = if command { (637., 1e-2) } else { (640., 1e-6) };
        assert!((right(&s) - want).abs() < within, "command {command}: {}", right(&s));
    }
}

fn world(kernel: &pm_kernel::KernelHandle, id: &str) -> [f64; 6] {
    let p = kernel.published(PROJECT).unwrap();
    pm_kernel::QueryMirror::new(&p)
        .queries()
        .world_matrix(None, id, 0.5)
        .unwrap()
}
fn select_ids(s: &mut Stage, cx: &mut TestAppContext, ids: &[&str]) {
    let ids = ids.iter().map(|i| (*i).to_owned()).collect();
    let select = SelectionCall::Layers { ids, add: false };
    s.rig
        .kernel
        .call(PROJECT, Request::new(Caller::native(), select))
        .wait()
        .unwrap()
        .unwrap();
    s.refresh(cx);
}
/// A child of a parent scaled 200 % × 100 % turns with the common box: its
/// world matrix becomes the turned one (rotation, scale and skew solved
/// under the parent), not a rotation channel bumped by the angle.
#[gpui::test]
fn the_common_box_turns_a_child_of_a_nonuniform_parent_exactly(cx: &mut TestAppContext) {
    let parented = pair()
        .replacen(
            r#""id":"l0","type":"image","name":"Square","from":0,"dur":2,"on":true,"p":{"#,
            r#""id":"l0","parent":"pa","type":"image","name":"Square","from":0,"dur":2,"on":true,"p":{"skew":{"v":0,"kf":[]},"#,
            1,
        )
        .replace(
            r#""layers":["#,
            r#""layers":[{"id":"pa","type":"null","name":"Parent","from":0,"dur":2,"on":true,"p":{"position.x":{"v":0,"kf":[]},"position.y":{"v":0,"kf":[]},"scale.x":{"v":200,"kf":[]},"scale.y":{"v":100,"kf":[]},"rotation":{"v":0,"kf":[]},"anchor.x":{"v":0,"kf":[]},"anchor.y":{"v":0,"kf":[]},"opacity":{"v":100,"kf":[]}},"d":{},"fx":[]},"#,
        );
    let mut s = unposed(cx, &parented);
    select_ids(&mut s, cx, &["l0", "l1"]);
    let before = world(&s.rig.kernel, "l0");
    let (handle, centre, _) = s
        .surface
        .read_with(&s.vcx, |g, _| g.group_points())
        .unwrap();
    // A quarter turn clockwise about the box centre.
    let r = [handle[0] - centre[0], handle[1] - centre[1]];
    let to = [centre[0] - r[1], centre[1] + r[0]];
    let at = s.point_of(handle);
    s.drag(
        cx,
        at,
        point(
            px((to[0] - handle[0]) as f32),
            px((to[1] - handle[1]) as f32),
        ),
        Modifiers::shift(),
    );
    let after = world(&s.rig.kernel, "l0");
    let w = before;
    let turned = [-w[1], w[0], -w[3], w[2]];
    for (got, want) in after[..4].iter().zip(turned) {
        assert!((got - want).abs() < 1e-3, "{after:?} vs {turned:?}");
    }
}
/// A mirrored layer (negative scale) stays mirrored through a common resize.
#[gpui::test]
fn the_common_box_keeps_a_mirrored_layer_mirrored(cx: &mut TestAppContext) {
    let mirrored = pair().replacen(
        r#""scale.x":{"v":100,"kf":[]}"#,
        r#""scale.x":{"v":-100,"kf":[]}"#,
        1,
    );
    let mut s = unposed(cx, &mirrored);
    select_ids(&mut s, cx, &["l0", "l1"]);
    let (_, centre, corner) = s
        .surface
        .read_with(&s.vcx, |g, _| g.group_points())
        .unwrap();
    let at = s.point_of(corner);
    let by = [(corner[0] - centre[0]) * 2., (corner[1] - centre[1]) * 2.];
    s.drag(
        cx,
        at,
        point(px(by[0] as f32), px(by[1] as f32)),
        Modifiers::none(),
    );
    let l0 = layer_value(&s.rig.kernel, "l0").unwrap();
    assert_eq!(channel(&l0, false, "scale.x"), Some(-200.));
    assert_eq!(channel(&l0, false, "scale.y"), Some(200.));
}
#[test]
fn solving_local_transforms_round_trips_and_keeps_mirrors() {
    use crate::gizmo::solve_local;
    // An unrotated child of a 200 % × 100 % parent, turned 45°.
    let parent = Some([2., 0., 0., 1.]);
    let (s, c) = 45f64.to_radians().sin_cos();
    let desired = [2. * c, 2. * s, -s, c];
    let local = solve_local(parent, desired, 1., 0.).unwrap();
    // Rotating a child of a non-uniform parent needs skew, not just rotation.
    assert!(local.skew.abs() > 1., "{local:?}");
    let mirrored = solve_local(None, [-1., 0., 0., 1.], -1., 0.).unwrap();
    assert_eq!((mirrored.scale_x, mirrored.rotation.round()), (-1., 0.));
    assert!(solve_local(Some([1., 0., 0., 0.]), desired, 1., 0.).is_none());
}
/// The first Pen click with nothing selected makes a path layer, its path
/// and vertex as one undo step; the next click extends that same path.
#[gpui::test]
fn vector_pen_first_click_makes_a_path_layer_in_one_undo_step(cx: &mut TestAppContext) {
    let mut s = stage(cx);
    let clear = SelectionCall::Layers {
        ids: vec![],
        add: false,
    };
    s.rig
        .kernel
        .call(PROJECT, Request::new(Caller::native(), clear))
        .wait()
        .unwrap()
        .unwrap();
    s.recorder.tool.set(Some(Tool::Pen));
    s.surface.update(&mut s.vcx, |g, cx| g.refresh(cx));
    cx.run_until_parked();
    let count = |s: &Stage| {
        let p = s.rig.kernel.published(PROJECT).unwrap();
        pm_kernel::model::list_layers(p.snapshot.root().unwrap(), None).len()
    };
    let before = count(&s);
    let click = |s: &mut Stage, cx: &mut TestAppContext, at: [f64; 2]| {
        let p = s.point_of(at);
        s.vcx.simulate_click(p, Modifiers::none());
        let surface = s.surface.clone();
        settle(cx, move |cx| surface.read_with(cx, |g, _| g.idle()));
        s.surface.update(&mut s.vcx, |g, cx| g.refresh(cx));
    };
    let before_history = s.rig.kernel.published(PROJECT).unwrap().history.entries;
    click(&mut s, cx, [400., 300.]);
    let kernel = s.rig.kernel.clone();
    settle(cx, move |_| {
        kernel.published(PROJECT).unwrap().selection.layers().len() == 1
    });
    let surface = s.surface.clone();
    settle(cx, move |cx| {
        surface.read_with(cx, |g, _| g.pen_paths() == [1])
    });
    let first = s.rig.kernel.published(PROJECT).unwrap();
    assert_eq!(
        first.history.entries,
        before_history + 1,
        "first vertex and selection are one document step"
    );
    assert_eq!(
        first.history.undo_label.as_deref(),
        Some("Draw path vertex")
    );
    assert_eq!(first.history.applied, before_history + 1);
    drop(first);
    click(&mut s, cx, [500., 300.]);
    let surface = s.surface.clone();
    settle(cx, move |cx| {
        surface.read_with(cx, |g, _| g.pen_paths() == [2])
    });
    assert_eq!(count(&s), before + 1);
    let published = s.rig.kernel.published(PROJECT).unwrap();
    let id = published.selection.primary().unwrap();
    let layer = layer_value(&s.rig.kernel, id).unwrap();
    assert_eq!(layer.get("name").and_then(pm_model::Value::as_str), Some("Path 1"));
    assert_eq!(channel(&layer, false, "anchor.x"), Some(450.));
    assert_eq!(channel(&layer, false, "anchor.y"), Some(300.));
    assert_eq!(channel(&layer, false, "position.x"), Some(450.));
    let path = layer.get("d").unwrap().get("paths").unwrap().as_array().unwrap().first().unwrap();
    let width = path.get("p").and_then(|p| p.get("strokeWidth")?.get("v")?.as_f64());
    assert_eq!(width, Some(4.));
    drop(published);
    let created = s.rig.kernel.published(PROJECT).unwrap().selection.clone();
    assert_eq!(
        s.rig.kernel.published(PROJECT).unwrap().history.entries,
        before_history + 2
    );
    let undo = || Request::new(Caller::native(), Call::History(HistoryCall::Undo));
    s.rig.kernel.call(PROJECT, undo()).wait().unwrap().unwrap();
    s.rig.kernel.call(PROJECT, undo()).wait().unwrap().unwrap();
    assert_eq!(count(&s), before, "two clicks, two steps, nothing left");
    assert!(
        s.rig
            .kernel
            .published(PROJECT)
            .unwrap()
            .selection
            .is_empty()
    );
    s.rig
        .kernel
        .call(PROJECT, Request::new(Caller::native(), HistoryCall::Redo))
        .wait()
        .unwrap()
        .unwrap();
    assert_eq!(s.rig.kernel.published(PROJECT).unwrap().selection, created);
}
/// Quick clicks with the Pen, each before the last one's edit has landed,
/// are four corner vertices on one new path layer: none is lost, none makes
/// a layer of its own, and no tangent follows the pointer afterwards.
#[gpui::test]
fn vector_pen_quick_clicks_each_place_a_corner_vertex(cx: &mut TestAppContext) {
    let mut s = stage(cx);
    let clear = SelectionCall::Layers {
        ids: vec![],
        add: false,
    };
    s.rig
        .kernel
        .call(PROJECT, Request::new(Caller::native(), clear))
        .wait()
        .unwrap()
        .unwrap();
    s.recorder.tool.set(Some(Tool::Pen));
    s.surface.update(&mut s.vcx, |g, cx| g.refresh(cx));
    cx.run_until_parked();
    let count = |kernel: &pm_kernel::KernelHandle| {
        let p = kernel.published(PROJECT).unwrap();
        pm_kernel::model::list_layers(p.snapshot.root().unwrap(), None).len()
    };
    let before = count(&s.rig.kernel);
    for at in [[300., 100.], [400., 100.], [400., 250.], [300., 250.]] {
        let p = s.point_of(at);
        s.vcx.simulate_click(p, Modifiers::none());
    }
    let kernel = s.rig.kernel.clone();
    let vertices = move |kernel: &pm_kernel::KernelHandle| {
        let p = kernel.published(PROJECT).unwrap();
        let id = p.selection.layers().first().cloned()?;
        let layer = layer_value(kernel, &id)?;
        let paths = layer.get("d")?.get("paths")?.as_array()?.clone();
        Some(
            paths
                .iter()
                .map(|path| pen_points(path).map(<[_]>::to_vec))
                .collect::<Option<Vec<_>>>()?,
        )
    };
    let surface = s.surface.clone();
    settle(cx, move |cx| {
        surface.read_with(cx, |g, _| g.idle())
            && vertices(&kernel).is_some_and(|paths| paths.len() == 1 && paths[0].len() == 4)
    });
    assert_eq!(count(&s.rig.kernel), before + 1, "one new path layer");
    let paths = vertices(&s.rig.kernel).unwrap();
    for v in &paths[0] {
        for k in ["inX", "inY", "outX", "outY"] {
            assert_eq!(
                v.get(k).and_then(pm_model::Value::as_f64),
                Some(0.),
                "a click is a corner: {k}"
            );
        }
    }
}
/// A read that lands while the first Pen click is still held (its vertex
/// added, its new layer not yet selected) keeps the open path: the next
/// click adds to it instead of starting a second path.
#[gpui::test]
fn vector_pen_read_during_a_held_click_keeps_the_open_path(cx: &mut TestAppContext) {
    let mut s = stage(cx);
    let clear = SelectionCall::Layers {
        ids: vec![],
        add: false,
    };
    s.rig
        .kernel
        .call(PROJECT, Request::new(Caller::native(), clear))
        .wait()
        .unwrap()
        .unwrap();
    s.recorder.tool.set(Some(Tool::Pen));
    s.surface.update(&mut s.vcx, |g, cx| g.refresh(cx));
    cx.run_until_parked();
    let first = s.point_of([300., 100.]);
    s.vcx
        .simulate_mouse_down(first, MouseButton::Left, Modifiers::none());
    // A document read can land while the point is still a local preview.
    let surface = s.surface.clone();
    settle(cx, move |cx| surface.read_with(cx, |g, _| g.idle()));
    s.surface.update(&mut s.vcx, |g, cx| g.refresh(cx));
    for _ in 0..40 {
        cx.run_until_parked();
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    s.vcx
        .simulate_mouse_up(first, MouseButton::Left, Modifiers::none());
    let surface = s.surface.clone();
    settle(cx, move |cx| surface.read_with(cx, |g, _| g.idle()));
    s.surface.update(&mut s.vcx, |g, cx| g.refresh(cx));
    cx.run_until_parked();
    let second = s.point_of([400., 100.]);
    s.vcx.simulate_click(second, Modifiers::none());
    let kernel = s.rig.kernel.clone();
    let paths = move |kernel: &pm_kernel::KernelHandle| {
        let p = kernel.published(PROJECT).unwrap();
        let id = p.selection.layers().first().cloned()?;
        let layer = layer_value(kernel, &id)?;
        let paths = layer.get("d")?.get("paths")?.as_array()?.clone();
        Some(
            paths
                .iter()
                .map(|path| pen_points(path).map(<[_]>::len))
                .collect::<Option<Vec<_>>>()?,
        )
    };
    let surface = s.surface.clone();
    settle(cx, move |cx| {
        surface.read_with(cx, |g, _| g.idle())
            && paths(&kernel).is_some_and(|p| p.iter().sum::<usize>() == 2)
    });
    assert_eq!(paths(&s.rig.kernel), Some(vec![2]), "one path, both vertices");
}
/// A new path layer's path closes on a click on its first vertex, as a
/// mask path does.
#[gpui::test]
fn vector_pen_click_on_the_first_vertex_closes_a_new_path_layer(cx: &mut TestAppContext) {
    let mut s = stage(cx);
    let clear = SelectionCall::Layers {
        ids: vec![],
        add: false,
    };
    s.rig
        .kernel
        .call(PROJECT, Request::new(Caller::native(), clear))
        .wait()
        .unwrap()
        .unwrap();
    s.recorder.tool.set(Some(Tool::Pen));
    s.surface.update(&mut s.vcx, |g, cx| g.refresh(cx));
    cx.run_until_parked();
    let click = |s: &mut Stage, cx: &mut TestAppContext, at: [f64; 2]| {
        let p = s.point_of(at);
        s.vcx.simulate_click(p, Modifiers::none());
        let surface = s.surface.clone();
        settle(cx, move |cx| surface.read_with(cx, |g, _| g.idle()));
        s.surface.update(&mut s.vcx, |g, cx| g.refresh(cx));
    };
    for (n, at) in [[300., 100.], [400., 100.], [400., 250.], [300., 250.]]
        .into_iter()
        .enumerate()
    {
        click(&mut s, cx, at);
        let surface = s.surface.clone();
        settle(cx, move |cx| {
            surface.read_with(cx, |g, _| g.pen_paths() == [n + 1])
        });
    }
    click(&mut s, cx, [300., 100.]);
    let kernel = s.rig.kernel.clone();
    settle(cx, move |_| {
        let p = kernel.published(PROJECT).unwrap();
        let id = p.selection.layers().first().cloned();
        id.and_then(|id| layer_value(&kernel, &id))
            .is_some_and(|l| closed_somewhere(&l))
    });
}
/// Whether any `closed` channel under `v` is on (a mask's or a shape path's).
fn closed_somewhere(v: &pm_model::Value) -> bool {
    if let Some(map) = v.as_object() {
        let on = map
            .get("closed")
            .and_then(|c| c.get("v").or(Some(c)))
            .is_some_and(|c| *c == pm_model::Value::Bool(true));
        return on || map.values().any(closed_somewhere);
    }
    v.as_array().is_some_and(|a| a.iter().any(closed_somewhere))
}
/// Escape during a marquee leaves the selection as it was.
#[gpui::test]
fn escape_during_a_marquee_keeps_the_selection(cx: &mut TestAppContext) {
    let mut s = stage_on(cx, &pair());
    let from = s.point_of([20., 20.]);
    s.vcx
        .simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
    let surface = s.surface.clone();
    settle(cx, move |cx| surface.read_with(cx, |g, _| g.idle()));
    s.vcx.simulate_mouse_move(
        from + point(px(60.), px(60.)),
        MouseButton::Left,
        Modifiers::none(),
    );
    cx.run_until_parked();
    assert!(s.surface.update(&mut s.vcx, |g, cx| g.cancel(cx)));
    s.vcx.simulate_mouse_up(
        from + point(px(60.), px(60.)),
        MouseButton::Left,
        Modifiers::none(),
    );
    cx.run_until_parked();
    let p = s.rig.kernel.published(PROJECT).unwrap();
    assert_eq!(p.selection.layers(), ["l0".to_string()]);
}
/// A layer is selected (the kernel's selection, as a click makes it) in a
/// composition the viewer reports with no width, and one whose position is
/// beyond what a float holds. The viewer's gizmos publish their overlay lines for it;
/// what the editing viewer hands the engine from them (guides first, then
/// the gizmo's lines, as `Controller::set_gizmos` does) is drawable, where
/// unwrapping the lines as they came aborted the app on the main thread.
#[gpui::test]
fn a_selection_in_a_zero_size_or_far_off_composition_publishes_drawable_overlays(
    cx: &mut TestAppContext,
) {
    use pm_engine_service::OverlayGeometry;
    let drawable = |l: &OverlayLine| l.ends.iter().chain(&l.color).all(|v| v.is_finite());
    let mut undrawable = 0;
    for (project, size) in [
        // The viewer reports a composition with no width (the size overlay
        // math divides by); the stored project is an ordinary one, because
        // this rig's panel mount refuses a stored width of 0.
        (
            project_of("shape").replace("Square", "No width"),
            [0., 360.],
        ),
        (
            project_of("shape").replace(r#""position.x":{"v":200"#, r#""position.x":{"v":1e42"#),
            [640., 360.],
        ),
    ] {
        assert_ne!(project, project_of("shape"), "the fixture was changed");
        let mut s = unposed(cx, &project);
        s.recorder.size.set(Some(size));
        s.surface.update(&mut s.vcx, |s, cx| s.refresh(cx));
        let surface = s.surface.clone();
        settle(cx, move |cx| surface.read_with(cx, |s, _| s.idle()));
        let lines = s.recorder.lines.borrow().clone();
        undrawable += lines.iter().filter(|l| !drawable(l)).count();
        if lines.iter().any(|l| !drawable(l)) {
            assert!(
                OverlayGeometry::new(lines.clone()).is_err(),
                "taken as they came, these lines are refused"
            );
        }
        let guides = crate::viewer2::overlay_lines(true, true, &Default::default());
        // Never fails and never panics, whatever the lines hold.
        let _published =
            OverlayGeometry::lossy(guides.iter().copied().chain(lines.iter().copied()));
        // What it keeps is exactly what the engine accepts.
        let kept: Vec<OverlayLine> = guides
            .iter()
            .chain(lines.iter().filter(|l| drawable(l)))
            .copied()
            .take(OverlayGeometry::MAX_LINES)
            .collect();
        assert!(kept.len() >= guides.len(), "the guides are kept");
        OverlayGeometry::new(kept).expect("drawable overlay geometry");
    }
    assert!(
        undrawable > 0,
        "the selection really produced lines that cannot be drawn"
    );
}
/// Option-drag in the viewer: the layer stays and a copy takes the move,
/// selected; one Undo step removes it.
#[gpui::test]
fn option_dragging_the_body_leaves_the_layer_and_moves_a_copy(cx: &mut TestAppContext) {
    let mut s = stage(cx);
    let layers = |s: &Stage| {
        let p = s.rig.kernel.published(PROJECT).unwrap();
        pm_kernel::model::list_layers(p.snapshot.root().unwrap(), None)
    };
    let position = |s: &Stage, id: &str| {
        let p = s.rig.kernel.published(PROJECT).unwrap();
        ["position.x", "position.y"].map(|channel| {
            pm_kernel::QueryMirror::new(&p)
                .queries()
                .evaluate(None, id, channel, 0.)
                .unwrap()
                .as_f64()
                .unwrap()
        })
    };
    let original = layers(&s)[0].id.clone();
    let before = position(&s, &original);
    let before_selection = s.rig.kernel.published(PROJECT).unwrap().selection.clone();
    let (body, ..) = s.points();
    let at = s.point_of([body[0] + 30., body[1] + 30.]);
    let option = Modifiers {
        alt: true,
        ..Modifiers::none()
    };
    s.drag(cx, at, point(px(40.), px(-10.)), option);
    let after = layers(&s);
    assert_eq!(after.len(), 2, "one copy");
    assert_eq!(position(&s, &original), before, "the layer stays");
    let copy = after.iter().find(|l| l.id != original).unwrap().id.clone();
    assert_eq!(position(&s, &copy), [before[0] + 40., before[1] - 10.]);
    let p = s.rig.kernel.published(PROJECT).unwrap();
    assert_eq!(
        p.selection.layers(),
        std::slice::from_ref(&copy),
        "the copy is selected"
    );
    assert_eq!(p.history.undo_label.as_deref(), Some("Duplicate"));
    drop(p);
    // The copy was the selection, so Undo leaves no box to wait for.
    s.rig
        .kernel
        .call(
            PROJECT,
            Request::new(Caller::native(), Call::History(HistoryCall::Undo)),
        )
        .wait()
        .unwrap()
        .unwrap();
    assert_eq!(layers(&s).len(), 1, "one Undo step");
    assert_eq!(position(&s, &original), before);
    assert_eq!(
        s.rig.kernel.published(PROJECT).unwrap().selection,
        before_selection
    );
    s.rig
        .kernel
        .call(PROJECT, Request::new(Caller::native(), HistoryCall::Redo))
        .wait()
        .unwrap()
        .unwrap();
    assert_eq!(layers(&s).len(), 2);
    assert_eq!(
        s.rig.kernel.published(PROJECT).unwrap().selection.layers(),
        [copy]
    );
}

/// View ▸ Show Rulers: a press in the top ruler makes a horizontal guide
/// that follows the pointer and settles on the composition's centre within
/// reach; dragged back into the ruler it goes.
#[gpui::test]
fn a_guide_comes_out_of_a_ruler_settles_and_goes_back(cx: &mut TestAppContext) {
    use crate::gizmo::viewer_rulers::{Axis, RulerGuide};
    let mut s = stage(cx);
    s.surface
        .update(&mut s.vcx, |g, cx| g.set_rulers(true, false, cx));
    let origin = bounds(&mut s.vcx, "viewer.gizmos").origin;
    let none = Modifiers::none();
    // The top band is the ruler's height; the frame starts 20 pt in.
    let ruler = origin + point(px(100.), px(8.));
    s.vcx.simulate_mouse_down(ruler, MouseButton::Left, none);
    // 178 composition pixels down is 2 from the centre of a 360 tall frame.
    let near_centre = origin + point(px(100.), px(20. + 178.));
    s.vcx
        .simulate_mouse_move(near_centre, MouseButton::Left, none);
    s.vcx
        .simulate_mouse_up(near_centre, MouseButton::Left, none);
    let guides = s
        .surface
        .read_with(&s.vcx, |g, _| g.ruler_guides().to_vec());
    assert_eq!(
        guides,
        vec![RulerGuide {
            axis: Axis::Horizontal,
            at: 180.
        }]
    );
    assert!(
        s.recorder.navigation.borrow().is_empty(),
        "a guide drag moves no view"
    );
    // Back into the ruler: gone.
    let on_guide = origin + point(px(300.), px(20. + 180.));
    s.vcx.simulate_mouse_down(on_guide, MouseButton::Left, none);
    s.vcx.simulate_mouse_move(ruler, MouseButton::Left, none);
    s.vcx.simulate_mouse_up(ruler, MouseButton::Left, none);
    assert!(
        s.surface
            .read_with(&s.vcx, |g, _| g.ruler_guides().is_empty())
    );
}

/// The middle button pans whatever the tool; Space held over the viewer is
/// the hand, and its release says whether it panned (then it does not play).
#[gpui::test]
fn the_middle_button_and_space_pan_whatever_the_tool(cx: &mut TestAppContext) {
    let mut s = stage(cx);
    let none = Modifiers::none();
    let from = s.point_of([10., 10.]);
    let to = from + point(px(30.), px(12.));
    s.vcx.simulate_mouse_down(from, MouseButton::Middle, none);
    s.vcx.simulate_mouse_move(to, MouseButton::Middle, none);
    s.vcx.simulate_mouse_up(to, MouseButton::Middle, none);
    let pans = |s: &Stage| {
        s.recorder
            .navigation
            .borrow()
            .iter()
            .filter(|n| matches!(n, Navigate::Pan(_)))
            .count()
    };
    assert!(pans(&s) >= 1, "the middle button pans");
    let before = pans(&s);
    let surface = s.surface.clone();
    s.vcx
        .update(|_, cx| surface.update(cx, |g, cx| g.arm_space(cx)));
    s.drag(cx, from, point(px(25.), px(0.)), none);
    assert!(
        pans(&s) > before,
        "Space and a press pan, not move the layer"
    );
    let surface = s.surface.clone();
    let panned = s
        .vcx
        .update(|window, cx| surface.update(cx, |g, cx| g.release_space(window, cx)));
    assert!(panned, "it panned: the release does not play");
    let surface = s.surface.clone();
    s.vcx
        .update(|_, cx| surface.update(cx, |g, cx| g.arm_space(cx)));
    let surface = s.surface.clone();
    let panned = s
        .vcx
        .update(|window, cx| surface.update(cx, |g, cx| g.release_space(window, cx)));
    assert!(!panned, "no drag: the release plays");
}
#[gpui::test]
fn releasing_space_inside_the_hosts_own_update_does_not_double_lease(cx: &mut TestAppContext) {
    // `viewer.spaceUp` runs inside the controller's update, and the hover
    // that follows reads the controller through `Host::frame`: it must wait
    // until that update is over (two aborts on 2026-11-13).
    let mut s = stage(cx);
    let lease = s.vcx.update(|_, cx| cx.new(|_| 0u8));
    *s.recorder.lease.borrow_mut() = Some(lease.clone());
    let surface = s.surface.clone();
    s.vcx
        .update(|_, cx| surface.update(cx, |g, cx| g.arm_space(cx)));
    let surface = s.surface.clone();
    let panned = s.vcx.update(|window, cx| {
        lease.update(cx, |_, cx| {
            surface.update(cx, |g, cx| g.release_space(window, cx))
        })
    });
    assert!(!panned, "no drag: the release plays");
    s.vcx.run_until_parked();
}
// Viewer selection parity with the shipped viewer (viewer.ts onDown, dblclick).
fn select(s: &Stage, ids: &[&str]) {
    s.rig
        .kernel
        .call(
            PROJECT,
            Request::new(
                Caller::native(),
                SelectionCall::Layers {
                    ids: ids.iter().map(|id| id.to_string()).collect(),
                    add: false,
                },
            ),
        )
        .wait()
        .unwrap()
        .unwrap();
}
fn selected(s: &Stage) -> Vec<String> {
    s.rig
        .kernel
        .published(PROJECT)
        .unwrap()
        .selection
        .layers()
        .to_vec()
}
/// Down and up in place, then the surface's picks and queue settle.
fn click(s: &mut Stage, cx: &mut TestAppContext, comp: [f64; 2], m: Modifiers, count: usize) {
    let at = s.point_of(comp);
    s.vcx.simulate_event(MouseDownEvent {
        button: MouseButton::Left,
        position: at,
        modifiers: m,
        click_count: count,
        first_mouse: false,
    });
    s.vcx.simulate_event(MouseUpEvent {
        button: MouseButton::Left,
        position: at,
        modifiers: m,
        click_count: count,
    });
    let surface = s.surface.clone();
    settle(cx, move |cx| surface.read_with(cx, |s, _| s.idle()));
}
fn grouped() -> String {
    pair()
        .replace(
            r#""id":"l1","type":"shape""#,
            r#""id":"l1","group":"g","type":"shape""#,
        )
        .replace(
            r#""layers":[{"#,
            r#""layers":[{"id":"g","type":"group","name":"Group","from":0,"dur":2,"on":true,"p":{"position.x":{"v":0,"kf":[]},"position.y":{"v":0,"kf":[]},"scale.x":{"v":100,"kf":[]},"scale.y":{"v":100,"kf":[]},"rotation":{"v":0,"kf":[]},"opacity":{"v":100,"kf":[]}},"d":{},"fx":[]},{"#,
        )
}
/// A click on one layer of a multiple selection keeps the selection: it was
/// a move that never moved (viewer.ts `startMove(... click)`).
#[gpui::test]
fn a_click_on_a_member_of_a_multiple_selection_keeps_it(cx: &mut TestAppContext) {
    let mut s = stage_on(cx, &pair());
    select(&s, &["l0", "l1"]);
    s.refresh(cx);
    click(&mut s, cx, [460., 160.], Modifiers::none(), 1);
    assert_eq!(selected(&s), ["l0", "l1"]);
    // ⇧ on a member still takes it out.
    click(&mut s, cx, [460., 160.], Modifiers::shift(), 1);
    let kernel = s.rig.kernel.clone();
    settle(cx, move |_| {
        kernel.published(PROJECT).unwrap().selection.layers() == ["l0".to_string()]
    });
}
/// The gap inside a multiple selection's common box belongs to the
/// selection: a drag there moves every layer, a click there clears.
#[gpui::test]
fn the_gap_in_a_multiple_selection_moves_it_and_a_click_there_clears(cx: &mut TestAppContext) {
    let mut s = stage_on(cx, &pair());
    select(&s, &["l0", "l1"]);
    s.refresh(cx);
    let at = s.point_of([380., 200.]);
    s.drag(cx, at, point(px(0.), px(20.)), Modifiers::none());
    let p = s.rig.kernel.published(PROJECT).unwrap();
    let mut mirror = pm_kernel::QueryMirror::new(&p);
    let mut y = |id: &str| {
        mirror
            .queries()
            .evaluate(None, id, "position.y", 0.5)
            .unwrap()
            .as_f64()
            .unwrap()
    };
    assert_eq!((y("l0"), y("l1")), (170., 170.));
    assert_eq!(selected(&s), ["l0", "l1"]);
    click(&mut s, cx, [380., 200.], Modifiers::none(), 1);
    let kernel = s.rig.kernel.clone();
    settle(cx, move |_| {
        kernel
            .published(PROJECT)
            .unwrap()
            .selection
            .layers()
            .is_empty()
    });
}
/// A click selects the outermost group; a double-click descends one level
/// to the member under the pointer (viewer.ts drillTarget).
#[gpui::test]
fn a_double_click_descends_into_the_group_under_the_pointer(cx: &mut TestAppContext) {
    let mut s = stage_on(cx, &grouped());
    select(&s, &[]);
    click(&mut s, cx, [460., 160.], Modifiers::none(), 1);
    let kernel = s.rig.kernel.clone();
    settle(cx, move |_| {
        kernel.published(PROJECT).unwrap().selection.layers() == ["g".to_string()]
    });
    click(&mut s, cx, [460., 160.], Modifiers::none(), 2);
    let kernel = s.rig.kernel.clone();
    settle(cx, move |_| {
        kernel.published(PROJECT).unwrap().selection.layers() == ["l1".to_string()]
    });
    // Nothing deeper: another double-click leaves the member selected.
    click(&mut s, cx, [460., 160.], Modifiers::none(), 2);
    assert_eq!(selected(&s), ["l1"]);
    assert!(s.recorder.opened.borrow().is_empty());
}
/// A double-click on a precomp opens its composition (viewer.ts dblclick).
#[gpui::test]
fn a_double_click_on_a_precomp_opens_its_composition(cx: &mut TestAppContext) {
    let precomp = pair()
        .replace(
            r#""id":"l1","type":"shape""#,
            r#""id":"l1","type":"precomp""#,
        )
        .replace(r#""d":{"w":100,"h":100},"fx":[]}]}"#, r#""d":{"comp":"c2","w":100,"h":100},"fx":[]}]}"#)
        .replace(
            r#""comps":{}"#,
            r##""comps":{"c2":{"id":"c2","name":"Inner","w":100,"h":100,"fps":30,"dur":2,"bg":"#000000","layers":[]}}"##,
        );
    assert!(precomp.contains(r#""comp":"c2""#));
    let mut s = stage_on(cx, &precomp);
    click(&mut s, cx, [460., 160.], Modifiers::none(), 1);
    click(&mut s, cx, [460., 160.], Modifiers::none(), 2);
    let recorder = s.recorder.clone();
    settle(cx, move |_| *recorder.opened.borrow() == ["c2".to_string()]);
}
/// Hovering outlines what a click would select: the outermost group, the
/// leaf with ⌘, nothing over a layer already selected (viewer.ts hover).
#[gpui::test]
fn hovering_outlines_what_a_click_would_select(cx: &mut TestAppContext) {
    let mut s = stage_on(cx, &grouped());
    let hover = |s: &mut Stage, cx: &mut TestAppContext, comp: [f64; 2], m: Modifiers| {
        let at = s.point_of(comp);
        s.vcx.simulate_mouse_move(at, None, m);
        let surface = s.surface.clone();
        settle(cx, move |cx| surface.read_with(cx, |s, _| s.idle()));
        s.surface.read_with(&s.vcx, |g, _| g.hovered())
    };
    // l0 is selected by the stage.
    assert_eq!(
        hover(&mut s, cx, [460., 160.], Modifiers::none()),
        Some("g".into())
    );
    assert_eq!(
        hover(&mut s, cx, [460., 160.], Modifiers::secondary_key()),
        Some("l1".into())
    );
    assert_eq!(hover(&mut s, cx, [210., 160.], Modifiers::none()), None);
    assert_eq!(hover(&mut s, cx, [600., 340.], Modifiers::none()), None);
    // The outline is drawn: four more lines than the selection alone.
    let before = s.recorder.lines.borrow().len();
    hover(&mut s, cx, [460., 160.], Modifiers::none());
    assert_eq!(s.recorder.lines.borrow().len(), before + 4);
    // A press takes it away.
    let at = s.point_of([460., 160.]);
    s.vcx
        .simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
    assert_eq!(s.surface.read_with(&s.vcx, |g, _| g.hovered()), None);
    s.vcx
        .simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
}
/// A timeline row under the pointer outlines its layer as a viewer hover
/// does: a group's bounds, a layer inside it, nothing on the selection,
/// nothing once the time leaves the layer, and nothing when the pointer
/// leaves the rows.
#[gpui::test]
fn a_hovered_timeline_row_outlines_its_layer(cx: &mut TestAppContext) {
    let mut s = stage_on(cx, &grouped());
    let row = |s: &mut Stage, cx: &mut TestAppContext, layer: Option<&str>| {
        let layer = layer.map(str::to_owned);
        s.surface
            .update(&mut s.vcx, |g, cx| g.timeline_hover(layer, cx));
        let surface = s.surface.clone();
        settle(cx, move |cx| surface.read_with(cx, |s, _| s.idle()));
        s.surface.read_with(&s.vcx, |g, _| g.hovered())
    };
    let before = s.recorder.lines.borrow().len();
    assert_eq!(row(&mut s, cx, Some("g")), Some("g".into()));
    assert_eq!(
        s.recorder.lines.borrow().len(),
        before + 4,
        "the outline is drawn"
    );
    assert_eq!(row(&mut s, cx, Some("l1")), Some("l1".into()));
    // l0 is selected by the stage: its own outline is enough.
    assert_eq!(row(&mut s, cx, Some("l0")), None);
    assert_eq!(row(&mut s, cx, Some("l1")), Some("l1".into()));
    // Past the layer's end (2 s) it is not on screen: nothing.
    s.recorder.time.set(Some(3.));
    s.refresh(cx);
    let surface = s.surface.clone();
    settle(cx, move |cx| {
        surface.read_with(cx, |s, _| s.idle() && s.hovered().is_none())
    });
    s.recorder.time.set(None);
    s.refresh(cx);
    let surface = s.surface.clone();
    settle(cx, move |cx| {
        surface.read_with(cx, |s, _| s.idle() && s.hovered().is_some())
    });
    assert_eq!(row(&mut s, cx, None), None);
}
/// A double-click on an imported model picks the part under the pointer:
/// the model alone is selected and Properties is asked to reveal that
/// part's material slot (viewer.ts dblclick → scene3d.pickPart).
#[gpui::test]
fn a_double_click_on_an_imported_model_focuses_the_part_under_the_pointer(cx: &mut TestAppContext) {
    let mut s = stage(cx);
    let dir = std::env::temp_dir().join(pm_kernel::new_id("pm-part-pick"));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("camera.glb");
    // The body covers the middle of the frame; the lens sits to its right.
    std::fs::write(
        &path,
        pm_scene3d::import::quads_glb(&[
            (
                "Body",
                [[-2., -1., 0.], [0.3, -1., 0.], [0.3, 1., 0.], [-2., 1., 0.]],
            ),
            (
                "Lens",
                [[0.6, -1., 0.], [2., -1., 0.], [2., 1., 0.], [0.6, 1., 0.]],
            ),
        ]),
    )
    .unwrap();
    *s.recorder.assets.borrow_mut() = Some(Arc::new(pm_scene3d::geometry::FileAssets::new(
        [("asset".to_string(), path)].into(),
    )));
    let transact = |s: &Stage, command: pm_kernel::Command| {
        let call = Call::Transact {
            label: None,
            expected_revision: None,
            body: pm_kernel::WriteBody::Commands(vec![command]),
        };
        let ack = s
            .rig
            .kernel
            .call(PROJECT, Request::new(Caller::native(), call))
            .wait()
            .unwrap()
            .unwrap();
        assert!(
            !matches!(ack.reply, pm_kernel::Reply::Throw(_)),
            "{:?}",
            ack.reply
        );
    };
    transact(
        &s,
        pm_kernel::MediaCommand::AddAsset {
            asset_id: "asset".into(),
            asset: pm_scene3d::to_model(
                &serde_json::json!({"id":"asset","kind":"model","name":"camera.glb","format":"glb"}),
            ),
        }
        .into(),
    );
    transact(
        &s,
        pm_kernel::Scene3dCommand::Apply {
            comp: None,
            args: pm_scene3d::to_model(&serde_json::json!({"operation":"add_object","id":"model",
                "object":{"source":{"assetId":"asset"},"useSourceMaterials":true}})),
            selection: vec![],
            time: 0.,
            autokey: false,
        }
        .into(),
    );
    s.refresh(cx);
    let surface = s.surface.clone();
    settle(cx, move |cx| {
        surface.read_with(cx, |g, _| g.studio_active())
    });
    s.recorder.handles.replace(Some(s.surface.clone()));
    // The first click selects the model, the second picks its part.
    click(&mut s, cx, [320., 180.], Modifiers::none(), 1);
    click(&mut s, cx, [320., 180.], Modifiers::none(), 2);
    let recorder = s.recorder.clone();
    settle(cx, move |_| !recorder.parts.borrow().is_empty());
    assert_eq!(*s.recorder.parts.borrow(), [("model".to_string(), Some(0))]);
    let kernel = s.rig.kernel.clone();
    settle(cx, move |_| {
        let p = kernel.published(PROJECT).unwrap();
        p.selection.layers() == ["model".to_string()] && p.selection.channel() == Some("studioPart:0_0:model")
    });
    // Further right along the middle, the lens answers with its own slot.
    for x in (330..640).step_by(10) {
        click(&mut s, cx, [x as f64, 180.], Modifiers::none(), 2);
        if s.recorder
            .parts
            .borrow()
            .last()
            .is_some_and(|p| p.1 == Some(1))
        {
            break;
        }
    }
    assert_eq!(
        s.recorder.parts.borrow().last(),
        Some(&("model".to_string(), Some(1)))
    );
    s.recorder.handles.take();
    let _ = std::fs::remove_dir_all(dir);
}
/// The stage with a camera, a softbox and a box added as Studio 3D layers.
fn studio_apply(s: &mut Stage, args: serde_json::Value) {
    let ack = s
        .rig
        .kernel
        .call(
            PROJECT,
            Request::new(
                Caller::native(),
                Call::Transact {
                    label: None,
                    expected_revision: None,
                    body: pm_kernel::WriteBody::Commands(vec![
                        pm_kernel::Scene3dCommand::Apply {
                            comp: None,
                            args: pm_scene3d::to_model(&args),
                            selection: vec![],
                            time: 0.,
                            autokey: false,
                        }
                        .into(),
                    ]),
                },
            ),
        )
        .wait()
        .unwrap()
        .unwrap();
    assert!(
        !matches!(ack.reply, pm_kernel::Reply::Throw(_)),
        "{:?}",
        ack.reply
    );
}
fn studio_stage(cx: &mut TestAppContext) -> Stage {
    stage_with_studio_layers(cx, true)
}
fn stage_with_studio_layers(cx: &mut TestAppContext, with_model: bool) -> Stage {
    let mut s = stage(cx);
    for args in [
        serde_json::json!({"operation":"add_camera","id":"cam","patch":{"p":{"x":0,"y":1,"z":6,"targetX":0,"targetY":0,"targetZ":0}}}),
        serde_json::json!({"operation":"add_object","id":"box","object":{"source":{"primitive":"box"}}}),
        serde_json::json!({"operation":"add_light","id":"key","light":{"type":"area","p":{"x":1.2,"y":1,"z":1.5,"targetX":0.2,"targetY":0.5,"targetZ":0,"width":1,"height":0.6}}}),
    ] {
        if !with_model && args["operation"] == "add_object" {
            continue;
        }
        studio_apply(&mut s, args);
    }
    s.refresh(cx);
    let surface = s.surface.clone();
    settle(cx, move |cx| {
        surface.read_with(cx, |g, _| g.studio_active())
    });
    s
}
fn studio_text_stage(cx: &mut TestAppContext, extruded: bool) -> (Stage, [f64; 2]) {
    // The second layer ensures a surface query even when the title is flat.
    let mut project: serde_json::Value = serde_json::from_str(&pair()).unwrap();
    let title = &mut project["layers"][0];
    title["type"] = "text".into();
    title["threeD"] = true.into();
    title["d"] = serde_json::json!({"text":"A B","size":40,"extrusion":{"enabled":extruded}});
    let shape = &mut project["layers"][1];
    shape["threeD"] = true.into();
    shape["d"]["extrusion"] = serde_json::json!({"enabled":true});
    let project = project.to_string();
    let mut s = unposed(cx, &project);
    select(&s, &[]);
    s.refresh(cx);
    // Supply measured bounds only. Headless tests have no font registry.
    let p = s.rig.kernel.published(PROJECT).unwrap();
    let scene = pm_panel_studio3d::viewport::scene_with_bounds(&p, 0.5, |_| {
        Some(pm_kernel::Bounds {
            x0: 0.,
            y0: 0.,
            x1: 80.,
            y1: 40.,
            w: 80.,
            h: 40.,
            ax: 0.,
            ay: 0.,
        })
    })
    .unwrap();
    let title = scene.items.iter().find(|i| i.id == "l0").unwrap();
    let at = scene.eye(None).project(title.pivot).unwrap().0;
    s.surface
        .update(&mut s.vcx, |g, _| g.set_measured_scene(scene));
    (s, [at[0] + 30., at[1] + 15.])
}

fn studio_surface_miss(s: &Stage) {
    let (sender, reply) = async_channel::bounded(1);
    s.recorder.surface_pick.set(Some(reply));
    sender
        .try_send(Ok(pm_engine_service::SurfaceReply {
            stamp: pm_engine_service::Stamp {
                generation: 1,
                doc_id: 1,
                revision: 1,
                sequence: 1,
            },
            time: pm_protocol::common::Ticks::ZERO,
            hit: None,
            grid: None,
        }))
        .unwrap();
}

#[gpui::test]
fn studio_flat_text_double_click_edits_after_a_surface_miss(cx: &mut TestAppContext) {
    let (mut s, at) = studio_text_stage(cx, false);
    select(&s, &["l0"]);
    studio_surface_miss(&s);
    click(&mut s, cx, at, Modifiers::none(), 2);
    assert!(s.recorder.surface_pick.take().is_none());
    settle(cx, |_| s.recorder.input.borrow().is_some());
    let input = s.recorder.input.borrow().clone().unwrap();
    assert_eq!(input.value(), "A B");
    assert_eq!(input.selection(), (0, 3));
    input.replace_value("New title");
    input.send(TextEvent::Changed(input.value()));
    settle(cx, |_| {
        layer_value(&s.rig.kernel, "l0").and_then(|l| text_of(&l)).as_deref() == Some("New title")
    });
}

#[gpui::test]
fn studio_text_accepts_clicks_between_glyphs_and_double_clicks_to_edit(cx: &mut TestAppContext) {
    let (mut s, between) = studio_text_stage(cx, true);
    studio_surface_miss(&s);
    click(&mut s, cx, between, Modifiers::none(), 1);
    assert!(s.recorder.surface_pick.take().is_none());
    settle(cx, |_| selected(&s) == ["l0"]);
    click(&mut s, cx, between, Modifiers::none(), 2);
    settle(cx, |_| s.recorder.input.borrow().is_some());
}

#[gpui::test]
fn selected_2d_layer_drags_without_waiting_for_a_3d_surface(cx: &mut TestAppContext) {
    let mut s = studio_stage(cx);
    select_ids(&mut s, cx, &["l0"]);
    let before = s.pose().position;
    let (body, ..) = s.points();
    let at = s.point_of(body);
    // A displayed frame accepts asynchronous picks. Hold the reply until
    // after mouse-up so the drag cannot depend on the render worker.
    let (_sender, reply) = async_channel::bounded(1);
    s.recorder.surface_pick.set(Some(reply));
    // Command: the box's outline is close enough to snap to.
    s.drag(cx, at, point(px(40.), px(-10.)), Modifiers::secondary_key());
    assert_eq!(s.pose().position, [before[0] + 40., before[1] - 10.]);
    assert!(s.recorder.surface_pick.take().is_some());
    s.undo(cx);
    assert_eq!(s.pose().position, before);
    // A click in the same place still picks an overlapping model.
    let (_sender, reply) = async_channel::bounded(1);
    s.recorder.surface_pick.set(Some(reply));
    click(&mut s, cx, body, Modifiers::none(), 1);
    assert!(s.recorder.surface_pick.take().is_none());
}

/// Where the card draws no 3D, a click goes to what can be seen: a flat layer
/// is chosen and dragged in one go, and the engine isn't asked for a surface.
#[gpui::test]
fn without_3d_a_flat_layer_takes_the_click(cx: &mut TestAppContext) {
    let mut s = studio_stage(cx);
    s.recorder.refuses_3d.set(true);
    let before = s.pose().position;
    let (body, ..) = s.points();
    let (_sender, reply) = async_channel::bounded(1);
    s.recorder.surface_pick.set(Some(reply));
    select_ids(&mut s, cx, &[]);
    click(&mut s, cx, body, Modifiers::none(), 1);
    settle(cx, |_| selected(&s) == ["l0"]);
    assert!(s.recorder.surface_pick.take().is_some());
    s.refresh(cx);
    let at = s.point_of(body);
    s.drag(cx, at, point(px(40.), px(-10.)), Modifiers::secondary_key());
    assert_eq!(s.pose().position, [before[0] + 40., before[1] - 10.]);
}

/// The engine's answer to the next surface question: `layer`, or nothing.
fn surface_answers(s: &Stage, layer: Option<&str>) {
    let (sender, reply) = async_channel::bounded(1);
    let at = s.surface.read_with(&s.vcx, |g, _| {
        g.studio_scene().unwrap().items.iter().find(|i| Some(i.id.as_str()) == layer).map(|i| i.pivot)
    });
    sender
        .try_send(Ok(pm_engine_service::SurfaceReply {
            stamp: pm_engine_service::Stamp { generation: 1, doc_id: 1, revision: 1, sequence: 1 },
            time: pm_protocol::common::Ticks::ZERO,
            hit: layer.zip(at).map(|(layer, at)| pm_engine_service::surface::SurfaceHit {
                layer: layer.into(),
                instance: 0,
                point: at.map(|v| v as f32),
                normal: [0., 0., 1.],
            }),
            grid: None,
        }))
        .unwrap();
    s.recorder.surface_pick.set(Some(reply));
}

/// A press inside the selected object's box moves it, but a click there
/// selects what is under the pointer: something in front of it or inside it.
#[gpui::test]
fn a_click_inside_the_selected_box_selects_what_is_there(cx: &mut TestAppContext) {
    let mut s = studio_stage(cx);
    studio_apply(&mut s, serde_json::json!({"operation":"add_object","id":"ball",
        "object":{"source":{"primitive":"sphere"},"p":{"x":-0.25,"y":-0.2,"z":1.5,"sx":0.2,"sy":0.2,"sz":0.2}}}));
    select_ids(&mut s, cx, &["box"]);
    refresh_3d(&mut s, cx);
    let place = |s: &Stage, body: bool| {
        s.surface.read_with(&s.vcx, |g, cx| g.studio_place(body, cx)).expect("room for a click")
    };
    let on_box = place(&s, true);
    surface_answers(&s, Some("ball"));
    click(&mut s, cx, on_box, Modifiers::none(), 1);
    settle(cx, |_| selected(&s) == ["ball"]);
    refresh_3d(&mut s, cx);
    let beside = place(&s, false);
    surface_answers(&s, Some("box"));
    click(&mut s, cx, beside, Modifiers::none(), 1);
    settle(cx, |_| selected(&s) == ["box"]);
    // The same click on what is selected already leaves it so.
    refresh_3d(&mut s, cx);
    surface_answers(&s, Some("box"));
    click(&mut s, cx, on_box, Modifiers::none(), 1);
    assert!(s.recorder.surface_pick.take().is_none(), "asked");
    assert_eq!(selected(&s), ["box"]);
}

/// The object a click would select is outlined; a row of the Outliner
/// outlines its own.
#[gpui::test]
fn the_object_under_the_pointer_is_outlined(cx: &mut TestAppContext) {
    let mut s = studio_stage(cx);
    select_ids(&mut s, cx, &[]);
    refresh_3d(&mut s, cx);
    let hovered = |s: &Stage| s.surface.read_with(&s.vcx, |g, _| g.studio_hovered());
    let at = s.surface.read_with(&s.vcx, |g, _| {
        let scene = g.studio_scene().unwrap();
        let object = scene.items.iter().find(|i| i.id == "box").unwrap();
        scene.eye(None).project(object.pivot).unwrap().0
    });
    surface_answers(&s, Some("box"));
    let over = s.point_of(at);
    s.vcx.simulate_mouse_move(over, None, Modifiers::none());
    settle(cx, |_| hovered(&s).as_deref() == Some("box"));
    surface_answers(&s, None);
    let away = s.point_of([4., 4.]);
    s.vcx.simulate_mouse_move(away, None, Modifiers::none());
    settle(cx, |_| hovered(&s).is_none());
    s.surface.update(&mut s.vcx, |g, cx| g.studio_hover_layer(Some("box".into()), cx));
    assert_eq!(hovered(&s).as_deref(), Some("box"));
}

/// An Outliner row's highlight is a command: it comes while the controller
/// the host reads is being updated, which used to end the app.
#[gpui::test]
fn an_outliner_row_highlights_while_the_controller_is_updating(cx: &mut TestAppContext) {
    let mut s = studio_stage(cx);
    select_ids(&mut s, cx, &[]);
    refresh_3d(&mut s, cx);
    let controller = s.vcx.new(|_| 0u8);
    s.recorder.lease.replace(Some(controller.clone()));
    let surface = s.surface.clone();
    for layer in [Some("box"), None] {
        let drawn = s.recorder.placements.borrow().len();
        controller.update(&mut s.vcx, |_, cx| {
            surface.update(cx, |g, cx| g.studio_hover_layer(layer.map(str::to_owned), cx));
        });
        assert_eq!(surface.read_with(&s.vcx, |g, _| g.studio_hovered()).as_deref(), layer);
        assert!(s.recorder.placements.borrow().len() > drawn, "the outline is redrawn");
    }
}

#[gpui::test]
fn a_light_alone_does_not_intercept_2d_picking(cx: &mut TestAppContext) {
    let mut s = stage_with_studio_layers(cx, false);
    select_ids(&mut s, cx, &["l0"]);
    let (body, ..) = s.points();
    select_ids(&mut s, cx, &[]);
    let (_sender, reply) = async_channel::bounded(1);
    s.recorder.surface_pick.set(Some(reply));
    click(&mut s, cx, body, Modifiers::none(), 1);
    assert!(s.recorder.surface_pick.take().is_some());
    assert_eq!(selected(&s), ["l0"]);
}

/// Refresh for a 3D selection: it has no 2D poses to wait for.
fn refresh_3d(s: &mut Stage, cx: &mut TestAppContext) {
    s.surface.update(&mut s.vcx, |g, cx| g.refresh(cx));
    let surface = s.surface.clone();
    settle(cx, move |cx| surface.read_with(cx, |g, _| g.idle()));
}
/// A pointer drag on 3D handles, as `Stage::drag` without its 2D refresh.
fn drag_3d(s: &mut Stage, cx: &mut TestAppContext, from: Point<Pixels>, by: Point<Pixels>) {
    let m = Modifiers::none();
    s.vcx.simulate_mouse_down(from, MouseButton::Left, m);
    for step in 1..=3 {
        let at = from + point(by.x * (step as f32 / 3.), by.y * (step as f32 / 3.));
        s.vcx.simulate_mouse_move(at, MouseButton::Left, m);
        let g = s.surface.clone();
        settle(cx, move |cx| g.read_with(cx, |g, _| g.idle()));
    }
    s.vcx.simulate_mouse_up(from + by, MouseButton::Left, m);
    let g = s.surface.clone();
    settle(cx, move |cx| g.read_with(cx, |g, _| g.idle()));
    assert!(
        s.recorder.reports.borrow().is_empty(),
        "{:?}",
        s.recorder.reports.borrow()
    );
    refresh_3d(s, cx);
}
fn undo_3d(s: &mut Stage, cx: &mut TestAppContext) {
    s.rig
        .kernel
        .call(
            PROJECT,
            Request::new(Caller::native(), Call::History(HistoryCall::Undo)),
        )
        .wait()
        .unwrap()
        .unwrap();
    refresh_3d(s, cx);
}
/// The document's layer `id`, as stored.
fn stored(s: &Stage, id: &str) -> serde_json::Value {
    let p = s.rig.kernel.published(PROJECT).unwrap();
    let root = pm_scene3d::from_model(&p.snapshot.root().unwrap().to_value()).unwrap();
    fn find(v: &serde_json::Value, id: &str) -> Option<serde_json::Value> {
        match v {
            serde_json::Value::Object(o) => {
                if o.get("id").and_then(|i| i.as_str()) == Some(id) && o.contains_key("p") {
                    return Some(v.clone());
                }
                o.values().find_map(|c| find(c, id))
            }
            serde_json::Value::Array(a) => a.iter().find_map(|c| find(c, id)),
            _ => None,
        }
    }
    find(&root, id).unwrap_or_else(|| panic!("no layer {id} in {root}"))
}
/// Looking around a 3D composition (scroll, the Hand tool) moves only the
/// editor view: the document — the shot camera's position, aim and keys —
/// is untouched, nothing pans the 2D viewer, and View camera returns.
#[gpui::test]
fn navigating_3d_moves_only_the_editor_view_and_view_camera_returns(cx: &mut TestAppContext) {
    let mut s = studio_stage(cx);
    let document = |s: &Stage| {
        pm_scene3d::from_model(
            &s.rig
                .kernel
                .published(PROJECT)
                .unwrap()
                .snapshot
                .root()
                .unwrap()
                .to_value(),
        )
        .unwrap()
    };
    let before = document(&s);
    assert!(!s.surface.read_with(&s.vcx, |g, _| g.studio_free()));
    // In the 3D view (the editor view; camera view never moves the camera).
    s.surface
        .update(&mut s.vcx, |g, cx| g.studio_setting("look", "free", cx));
    cx.run_until_parked();
    // A trackpad's two-finger scroll orbits.
    let at = s.point_of([320., 180.]);
    s.vcx.simulate_event(gpui::ScrollWheelEvent {
        is_momentum: false,
        position: at,
        delta: gpui::ScrollDelta::Pixels(point(px(60.), px(-20.))),
        modifiers: Modifiers::none(),
        touch_phase: gpui::TouchPhase::Moved,
    });
    cx.run_until_parked();
    let orbited = s.surface.read_with(&s.vcx, |g, _| g.studio_free_pose());
    assert!(orbited.is_some(), "the editor view moved");
    assert!(s.surface.read_with(&s.vcx, |g, _| g.studio_free()));
    // ⇧ pans and a wheel dollies; the Hand tool's drag orbits too.
    for (delta, m) in [
        (
            gpui::ScrollDelta::Pixels(point(px(30.), px(10.))),
            Modifiers::shift(),
        ),
        (gpui::ScrollDelta::Lines(point(0., 3.)), Modifiers::none()),
    ] {
        s.vcx.simulate_event(gpui::ScrollWheelEvent {
            is_momentum: false,
            position: at,
            delta,
            modifiers: m,
            touch_phase: gpui::TouchPhase::Moved,
        });
        cx.run_until_parked();
    }
    s.recorder.tool.set(Some(Tool::Hand));
    let from = s.point_of([100., 100.]);
    s.vcx
        .simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
    s.vcx.simulate_mouse_move(
        from + point(px(80.), px(30.)),
        MouseButton::Left,
        Modifiers::none(),
    );
    s.vcx.simulate_mouse_up(
        from + point(px(80.), px(30.)),
        MouseButton::Left,
        Modifiers::none(),
    );
    cx.run_until_parked();
    s.recorder.tool.set(Some(Tool::Select));
    let moved = s
        .surface
        .read_with(&s.vcx, |g, _| g.studio_free_pose())
        .unwrap();
    assert_ne!(Some(moved), orbited, "the Hand tool moved the editor view");
    // Nothing reached the document or the 2D view.
    assert_eq!(document(&s), before, "navigation never edits the shot");
    assert!(s.recorder.navigation.borrow().is_empty());
    // View camera returns to the shot.
    s.surface
        .update(&mut s.vcx, |g, cx| g.studio_setting("look", "camera", cx));
    let surface = s.surface.clone();
    settle(cx, move |cx| {
        surface.update(cx, |g, cx| {
            g.refresh(cx);
            !g.studio_free()
        })
    });
    assert_eq!(document(&s), before);
}
/// View ▸ 2D / 3D (3) switches between the composition as shot and the
/// scene's editor view, and remembers the choice for this composition.
#[gpui::test]
fn two_d_three_d_toggles_the_look_and_remembers_it_per_composition(cx: &mut TestAppContext) {
    let mut s = studio_stage(cx);
    assert!(!s.surface.read_with(&s.vcx, |g, _| g.studio_free()));
    let kept = |s: &Stage| {
        let p = s.rig.kernel.published(PROJECT).unwrap();
        let comp = p.snapshot.render_comp();
        p.ui_state
            .viewer
            .get("studioLookByComp")
            .and_then(|m| m.get(&comp))
            .and_then(pm_model::Value::as_str)
            .map(str::to_owned)
    };
    s.surface
        .update(&mut s.vcx, |g, cx| g.studio_setting("look", "toggle", cx));
    let surface = s.surface.clone();
    settle(cx, move |cx| {
        surface.update(cx, |g, cx| {
            g.refresh(cx);
            g.studio_free()
        })
    });
    let kernel = s.rig.kernel.clone();
    settle(cx, move |_| {
        let p = kernel.published(PROJECT).unwrap();
        p.ui_state
            .viewer
            .get("studioLook")
            .and_then(pm_model::Value::as_str)
            == Some("free")
    });
    assert_eq!(kept(&s).as_deref(), Some("free"));
    s.surface
        .update(&mut s.vcx, |g, cx| g.studio_setting("look", "toggle", cx));
    let surface = s.surface.clone();
    settle(cx, move |cx| {
        surface.update(cx, |g, cx| {
            g.refresh(cx);
            !g.studio_free()
        })
    });
    let kernel = s.rig.kernel.clone();
    settle(cx, move |_| {
        let p = kernel.published(PROJECT).unwrap();
        p.ui_state
            .viewer
            .get("studioLook")
            .and_then(pm_model::Value::as_str)
            == Some("camera")
    });
    assert_eq!(kept(&s).as_deref(), Some("camera"));
}
/// A light's marker selects it and drags it in the view plane (Electron's
/// light markers); its target stays, and Undo restores the position.
#[gpui::test]
fn a_light_marker_selects_and_moves_the_light_and_undo_restores_it(cx: &mut TestAppContext) {
    let mut s = studio_stage(cx);
    let (marker, _) = s
        .surface
        .read_with(&s.vcx, |g, _| g.studio_light_points("key"))
        .expect("the light has a marker in view");
    let before = stored(&s, "key");
    let from = s.point_of(marker);
    drag_3d(&mut s, cx, from, point(px(40.), px(-20.)));
    let kernel = s.rig.kernel.clone();
    settle(cx, move |_| {
        kernel.published(PROJECT).unwrap().selection.layers() == ["key".to_string()]
    });
    let after = stored(&s, "key");
    assert_ne!(
        after["p"]["position.x"], before["p"]["position.x"],
        "{after}"
    );
    assert_eq!(
        after["d"]["data"]["light"]["p"]["targetX"], before["d"]["data"]["light"]["p"]["targetX"],
        "a plain move keeps the light's aim point"
    );
    undo_3d(&mut s, cx);
    assert_eq!(
        stored(&s, "key")["p"]["position.x"],
        before["p"]["position.x"]
    );
}
/// The selected light's ◆ drags its target: the light stays where it is and
/// now aims elsewhere. Undo restores the aim.
#[gpui::test]
fn dragging_a_lights_target_aims_it_and_undo_restores_it(cx: &mut TestAppContext) {
    let mut s = studio_stage(cx);
    let (marker, _) = s
        .surface
        .read_with(&s.vcx, |g, _| g.studio_light_points("key"))
        .unwrap();
    click(&mut s, cx, marker, Modifiers::none(), 1);
    let kernel = s.rig.kernel.clone();
    settle(cx, move |_| {
        kernel.published(PROJECT).unwrap().selection.layers() == ["key".to_string()]
    });
    refresh_3d(&mut s, cx);
    let (_, target) = s
        .surface
        .read_with(&s.vcx, |g, _| g.studio_light_points("key"))
        .unwrap();
    let before = stored(&s, "key");
    let from = s.point_of(target.expect("an aimed light has a target in view"));
    drag_3d(&mut s, cx, from, point(px(0.), px(-30.)));
    let after = stored(&s, "key");
    assert_eq!(after["p"]["position.x"], before["p"]["position.x"]);
    assert_ne!(
        after["d"]["data"]["light"]["p"]["targetY"], before["d"]["data"]["light"]["p"]["targetY"],
        "{after}"
    );
    // The drag nudges the target from where it was, never from the origin.
    let y = |l: &serde_json::Value| {
        let v = &l["d"]["data"]["light"]["p"]["targetY"];
        v.as_f64().or(v["v"].as_f64()).unwrap()
    };
    assert!(
        (y(&after) - y(&before)).abs() < 1.0,
        "{} -> {}",
        y(&before),
        y(&after)
    );
    assert!(y(&before) > 0.4, "the fixture's target is off the origin");
    undo_3d(&mut s, cx);
    assert_eq!(
        stored(&s, "key")["d"]["data"]["light"]["p"]["targetY"],
        before["d"]["data"]["light"]["p"]["targetY"]
    );
}
/// Writes the overlay strokes the viewer would draw for a selected light, at
/// the shot and while looking around, for offscreen review (no screen needed).
/// `PM_PANEL_CAPTURE=… cargo test … dump_light_overlays -- --ignored`
#[gpui::test]
#[ignore = "writes JSON; set PM_PANEL_CAPTURE"]
fn dump_light_overlays(cx: &mut TestAppContext) {
    let dir = std::env::var("PM_PANEL_CAPTURE").unwrap_or_else(|_| "/tmp/pm-shots/panels".into());
    std::fs::create_dir_all(&dir).unwrap();
    let mut s = studio_stage(cx);
    let dump = |s: &mut Stage, cx: &mut TestAppContext, name: &str| {
        s.surface.update(&mut s.vcx, |g, cx| g.redraw(cx));
        cx.run_until_parked();
        let lines: Vec<_> = s
            .recorder
            .lines
            .borrow()
            .iter()
            .map(|l| serde_json::json!({"ends": l.ends, "color": l.color}))
            .collect();
        std::fs::write(
            format!("{dir}/{name}.json"),
            serde_json::to_string(&serde_json::json!({"size":[640,360],"lines":lines})).unwrap(),
        )
        .unwrap();
    };
    let (marker, _) = s
        .surface
        .read_with(&s.vcx, |g, _| g.studio_light_points("key"))
        .unwrap();
    click(&mut s, cx, marker, Modifiers::none(), 1);
    let kernel = s.rig.kernel.clone();
    settle(cx, move |_| {
        kernel.published(PROJECT).unwrap().selection.layers() == ["key".to_string()]
    });
    refresh_3d(&mut s, cx);
    dump(&mut s, cx, "overlay-shot-light-selected");
    in_3d(&mut s, cx);
    let at = s.point_of([320., 180.]);
    s.vcx.simulate_event(gpui::ScrollWheelEvent {
        is_momentum: false,
        position: at,
        delta: gpui::ScrollDelta::Pixels(point(px(140.), px(-40.))),
        modifiers: Modifiers::none(),
        touch_phase: gpui::TouchPhase::Moved,
    });
    s.vcx.simulate_event(gpui::ScrollWheelEvent {
        is_momentum: false,
        position: at,
        delta: gpui::ScrollDelta::Lines(point(0., 4.)),
        modifiers: Modifiers::none(),
        touch_phase: gpui::TouchPhase::Moved,
    });
    cx.run_until_parked();
    refresh_3d(&mut s, cx);
    dump(&mut s, cx, "overlay-editor-view-light-selected");
}
/// The overlay has a fixed budget (`OverlayGeometry::MAX_LINES`): with three
/// lights, one selected, while looking around, everything still fits, so no
/// marker or handle is cut off.
#[gpui::test]
fn lights_handles_and_the_camera_fit_the_overlay_budget(cx: &mut TestAppContext) {
    let mut s = studio_stage(cx);
    for (id, x) in [("fill", -1.5), ("rim", 0.4)] {
        s.rig
            .kernel
            .call(
                PROJECT,
                Request::new(
                    Caller::native(),
                    Call::Transact {
                        label: None,
                        expected_revision: None,
                        body: pm_kernel::WriteBody::Commands(vec![
                            pm_kernel::Scene3dCommand::Apply {
                                comp: None,
                                args: pm_scene3d::to_model(&serde_json::json!({"operation":"add_light","id":id,
                                    "light":{"type":"spot","p":{"x":x,"y":1.4,"z":1.,"targetX":0,"targetY":0,"targetZ":0}}})),
                                selection: vec![],
                                time: 0.,
                                autokey: false,
                            }
                            .into(),
                        ]),
                    },
                ),
            )
            .wait()
            .unwrap()
            .unwrap();
    }
    refresh_3d(&mut s, cx);
    let (marker, _) = s
        .surface
        .read_with(&s.vcx, |g, _| g.studio_light_points("key"))
        .unwrap();
    click(&mut s, cx, marker, Modifiers::none(), 1);
    let kernel = s.rig.kernel.clone();
    settle(cx, move |_| {
        kernel.published(PROJECT).unwrap().selection.layers() == ["key".to_string()]
    });
    in_3d(&mut s, cx);
    let at = s.point_of([320., 180.]);
    s.vcx.simulate_event(gpui::ScrollWheelEvent {
        is_momentum: false,
        position: at,
        delta: gpui::ScrollDelta::Pixels(point(px(40.), px(-10.))),
        modifiers: Modifiers::none(),
        touch_phase: gpui::TouchPhase::Moved,
    });
    cx.run_until_parked();
    refresh_3d(&mut s, cx);
    s.surface.update(&mut s.vcx, |g, cx| g.redraw(cx));
    cx.run_until_parked();
    let n = s.recorder.lines.borrow().len();
    assert!(
        n > 40 && n < pm_engine_service::OverlayGeometry::MAX_LINES,
        "{n} lines"
    );
}

/// Files dragged from Finder and released over the viewer are its: the
/// host gets them (to import and place at the playhead), and the drop goes
/// no further (the window's own drop would import them a second time).
#[gpui::test]
fn files_dropped_on_the_viewer_are_imported_there(cx: &mut TestAppContext) {
    let mut s = stage(cx);
    let at = s.point_of([320., 180.]);
    let paths = vec![std::path::PathBuf::from("/media/drop-a.mov")];
    s.vcx.simulate_event(gpui::FileDropEvent::Entered {
        position: at,
        paths: gpui::ExternalPaths(paths.clone().into()),
    });
    s.vcx
        .simulate_event(gpui::FileDropEvent::Pending { position: at });
    s.vcx
        .simulate_event(gpui::FileDropEvent::Submit { position: at });
    s.vcx.run_until_parked();
    assert_eq!(*s.recorder.files.borrow(), paths);
}

#[gpui::test]
fn svg_drop_uses_the_cursor_in_composition_pixels(cx: &mut TestAppContext) {
    let mut s = stage(cx);
    s.recorder.scale.set(Some(2.));
    let origin = s.point_of([0., 0.]);
    let at = s.point_of([56., 78.]);
    let paths = vec![std::path::PathBuf::from("/media/Mark.SVG")];
    s.vcx.simulate_event(gpui::FileDropEvent::Entered {
        position: at,
        paths: gpui::ExternalPaths(paths.clone().into()),
    });
    s.vcx
        .simulate_event(gpui::FileDropEvent::Pending { position: at });
    s.vcx.run_until_parked();
    let outline = bounds(&mut s.vcx, "svg-drop-target");
    assert_eq!(outline.origin, origin);
    assert_eq!(outline.size, gpui::size(px(1280.), px(720.)));
    s.vcx
        .simulate_event(gpui::FileDropEvent::Submit { position: at });
    s.vcx.run_until_parked();
    assert_eq!(*s.recorder.files.borrow(), paths);
    assert_eq!(s.recorder.svg_drop_point.get(), Some([56., 78.]));
    assert!(s.vcx.debug_bounds("svg-drop-target").is_none());
}

#[gpui::test]
fn studio_view_commands_run_after_the_controller_update(cx: &mut TestAppContext) {
    let mut s = studio_stage(cx);
    let owner = gpui::VisualContext::new_window_entity(&mut s.vcx, |_, _| 0);
    *s.recorder.lease.borrow_mut() = Some(owner.clone());
    let capture = Rc::new(Cell::new(false));
    let command = |vcx: &mut VisualTestContext, group: &str, value: &str| {
        let recorder = s.recorder.clone();
        owner.update_in(vcx, |_, window, cx| {
            // The delegate reads the owner while pushing each view.
            crate::session::defer_studio_view(
                s.surface.clone(),
                group.into(),
                value.into(),
                capture.clone(),
                move || recorder.canvas_focuses.set(recorder.canvas_focuses.get() + 1),
                window,
                cx,
            );
        });
    };

    command(&mut s.vcx, "fly", "");
    assert!(s.surface.read_with(&s.vcx, |g, _| g.studio_flying()));
    assert!(capture.get());
    assert_eq!(s.recorder.canvas_focuses.get(), 1);

    s.surface.update(&mut s.vcx, |g, cx| g.studio_fly_end(false, cx));
    assert!(!s.surface.read_with(&s.vcx, |g, _| g.studio_flying()));
    assert!(!capture.get());

    command(&mut s.vcx, "look", "free");
    assert!(s.surface.read_with(&s.vcx, |g, _| g.studio_free()));
    assert!(!capture.get());
    assert_eq!(s.recorder.canvas_focuses.get(), 1);
}

/// Camera / Viewport from the viewer bar: it only writes the setting.
fn bar_look(s: &Stage, look: &str) {
    let p = s.rig.kernel.published(PROJECT).unwrap();
    let mut next = s.rig.kernel.state().ui.get(PROJECT).unwrap_or(&p.ui_state).clone();
    next.viewer.as_object_mut().unwrap().insert("studioLook", look.into());
    s.rig
        .kernel
        .state_transaction(pm_kernel::state::StateTransaction {
            expected_revision: None,
            ops: vec![pm_kernel::state::StateOp::Ui { project: PROJECT.into(), next }],
        })
        .wait()
        .unwrap()
        .unwrap();
}
fn published_look(s: &Stage) -> Option<String> {
    let p = s.rig.kernel.published(PROJECT).unwrap();
    p.ui_state.viewer.get("studioLook").and_then(pm_model::Value::as_str).map(str::to_owned)
}

#[gpui::test]
fn the_bar_switches_camera_and_viewport_while_playing(cx: &mut TestAppContext) {
    let mut s = studio_stage(cx);
    refresh_3d(&mut s, cx);
    s.recorder.playing.set(true);
    refresh_3d(&mut s, cx);
    s.recorder.studio_looks.borrow_mut().clear();
    for (look, free) in [("free", true), ("camera", false), ("free", true), ("camera", false)] {
        bar_look(&s, look);
        refresh_3d(&mut s, cx);
        assert_eq!(s.recorder.studio_view.get().is_some(), free, "the picture follows {look}");
        assert_eq!(s.recorder.studio_misshapen.get(), 0, "the shape comes before the view");
        assert_eq!(s.surface.read_with(&s.vcx, |g, _| g.studio_free()), free);
        assert!(s.recorder.lines.borrow().is_empty(), "no handles over a playing picture");
    }
    assert_eq!(*s.recorder.studio_looks.borrow(), [true, false, true, false]);
}

#[gpui::test]
fn the_menu_opens_the_viewport_on_the_playing_frame_without_handles(cx: &mut TestAppContext) {
    let mut s = studio_stage(cx);
    // The camera travels from x 0 to x 3 in the first two seconds.
    for (time, x) in [(0., 0.), (2., 3.)] {
        let args = serde_json::json!({"operation":"set_camera","target":"cam","patch":{"p":{"x":x}}});
        let ack = s
            .rig
            .kernel
            .call(
                PROJECT,
                Request::new(
                    Caller::native(),
                    Call::Transact {
                        label: None,
                        expected_revision: None,
                        body: pm_kernel::WriteBody::Commands(vec![
                            pm_kernel::Scene3dCommand::Apply {
                                comp: None,
                                args: pm_scene3d::to_model(&args),
                                selection: vec![],
                                time,
                                autokey: true,
                            }
                            .into(),
                        ]),
                    },
                ),
            )
            .wait()
            .unwrap()
            .unwrap();
        assert!(!matches!(ack.reply, pm_kernel::Reply::Throw(_)), "{:?}", ack.reply);
    }
    select_ids(&mut s, cx, &["box"]);
    s.recorder.time.set(Some(0.));
    refresh_3d(&mut s, cx);
    s.recorder.playing.set(true);
    refresh_3d(&mut s, cx);
    s.recorder.marks.borrow_mut().clear();
    s.recorder.time.set(Some(2.));
    for free in [true, false, true] {
        s.surface.update(&mut s.vcx, |g, cx| g.studio_setting("look", "toggle", cx));
        refresh_3d(&mut s, cx);
        let recorder = s.recorder.clone();
        settle(cx, move |_| recorder.studio_view.get().is_some() == free);
        if let Some(view) = s.recorder.studio_view.get() {
            assert!((view.eye[0] - 3.).abs() < 0.01, "opened where the shot was: {:?}", view.eye);
        }
        assert_eq!(s.surface.read_with(&s.vcx, |g, _| g.studio_free()), free);
        assert!(s.recorder.marks.borrow().is_empty(), "no handles over a playing picture");
    }
}

/// Quick clicks: the write of an earlier one lands after a later click.
#[gpui::test]
fn quick_switches_never_flip_the_view_back(cx: &mut TestAppContext) {
    for playing in [false, true] {
        let mut s = studio_stage(cx);
        refresh_3d(&mut s, cx);
        // The editor view is known, so each switch shows at once.
        s.surface.update(&mut s.vcx, |g, cx| {
            g.studio_setting("look", "free", cx);
            g.studio_setting("look", "camera", cx);
        });
        let surface = s.surface.clone();
        settle(cx, move |cx| surface.read_with(cx, |g, _| g.studio_settled()));
        refresh_3d(&mut s, cx);
        let surface = s.surface.clone();
        settle(cx, move |cx| surface.read_with(cx, |g, _| !g.rereading()));
        s.recorder.playing.set(playing);
        s.recorder.studio_looks.borrow_mut().clear();
        // Viewport, then Camera, before the first is written. The viewer reads
        // the project before either lands, and again as the first does.
        let (first, second) = s.surface.update(&mut s.vcx, |g, cx| {
            let first = g.studio_hold_writes();
            g.studio_setting("look", "free", cx);
            let second = g.studio_hold_writes();
            g.studio_setting("look", "camera", cx);
            g.refresh(cx);
            (first, second)
        });
        let surface = s.surface.clone();
        settle(cx, move |cx| surface.read_with(cx, |g, _| !g.rereading()));
        assert_ne!(published_look(&s).as_deref(), Some("free"));
        drop(first);
        let kernel = s.rig.kernel.clone();
        settle(cx, move |_| {
            let p = kernel.published(PROJECT).unwrap();
            p.ui_state.viewer.get("studioLook").and_then(pm_model::Value::as_str) == Some("free")
        });
        s.surface.update(&mut s.vcx, |g, cx| g.refresh(cx));
        let surface = s.surface.clone();
        settle(cx, move |cx| surface.read_with(cx, |g, _| !g.rereading()));
        assert_eq!(*s.recorder.studio_looks.borrow(), [true, false], "playing: {playing}");
        drop(second);
        let surface = s.surface.clone();
        settle(cx, move |cx| surface.read_with(cx, |g, _| g.studio_settled()));
        refresh_3d(&mut s, cx);
        s.recorder.studio_looks.borrow_mut().clear();
        let mut chosen = vec![];
        for i in 0..9 {
            let free = i % 2 == 0;
            chosen.push(free);
            s.surface.update(&mut s.vcx, |g, cx| {
                g.studio_setting("look", "toggle", cx);
                g.refresh(cx);
            });
            // Other parts of the app write to the project's view meanwhile.
            s.rig.kernel.state_transaction(pm_kernel::state::StateTransaction {
                expected_revision: None,
                ops: vec![pm_kernel::state::StateOp::Setting {
                    key: "studioExtensions".into(),
                    value: Some(pm_model::Value::Array(vec![pm_model::Value::from(i as f64)])),
                }],
            });
            cx.run_until_parked();
        }
        let surface = s.surface.clone();
        settle(cx, move |cx| surface.read_with(cx, |g, _| g.studio_settled()));
        refresh_3d(&mut s, cx);
        assert_eq!(*s.recorder.studio_looks.borrow(), chosen, "playing: {playing}");
        assert_eq!(published_look(&s).as_deref(), Some("free"));
        assert!(s.surface.read_with(&s.vcx, |g, _| g.studio_free()));
    }
}

#[gpui::test]
fn fly_from_2d_in_a_grouped_composition_without_a_camera(cx: &mut TestAppContext) {
    let project = r#"{
        "id":"c","name":"Do anything","w":640,"h":360,"fps":30,"dur":5,
        "layers":[
            {"id":"card","type":"group","threeD":true,"from":0,"dur":2,"on":true,"p":{},"d":{},"fx":[]},
            {"id":"child","group":"card","type":"shape","from":0,"dur":2,"on":true,"p":{},"d":{"w":120,"h":80},"fx":[]},
            {"id":"caption","group":"card","type":"text","threeD":true,"from":0,"dur":2,"on":true,"p":{},"d":{},"fx":[]},
            {"id":"light-control","type":"null","threeD":true,"from":0,"dur":2,"on":true,"p":{},"d":{},"fx":[]},
            {"id":"wash","type":"adjustment","from":0,"dur":5,"on":true,"p":{},"d":{},"fx":[]},
            {"id":"l0","type":"solid","from":0,"dur":5,"on":true,"p":{},"d":{"w":640,"h":360},"fx":[]}
        ]
    }"#;
    let mut s = stage_on(cx, project);
    let published = s.rig.kernel.published(PROJECT).unwrap();
    let root = published.snapshot.root().unwrap();
    let rows = pm_kernel::model::list_layers(root, published.snapshot.open_comp().as_deref());
    assert!(
        !crate::session::project_disabled_commands(Some(&published), &rows).contains("studio.view"),
        "Fly Navigation must be available in the menu and command palette"
    );
    let active_scene = pm_panel_studio3d::viewport::scene(&published, 0.5).unwrap();
    assert!(!active_scene.has_camera);
    assert!(active_scene.items.iter().any(|item| item.id == "light-control"));
    let empty_scene = pm_panel_studio3d::viewport::scene(&published, 3.).unwrap();
    assert!(!empty_scene.has_camera);
    assert!(empty_scene.items.is_empty());

    let binding = pm_shell::keyboard::shipped()
        .into_iter()
        .find(|binding| binding.id == "native.fly")
        .unwrap();
    assert_eq!(binding.chord, "shift+`");
    assert_eq!(binding.command, "studio.view");
    let group = binding.args[0].as_str().unwrap();
    let value = binding.args[1].as_str().unwrap();

    let capture = Rc::new(Cell::new(false));
    let input = gpui::VisualContext::new_window_entity(&mut s.vcx, |_, _| ());
    let start_fly = |s: &mut Stage| {
        input.update_in(&mut s.vcx, |_, window, cx| {
            assert!(s.surface.read(cx).studio_takes_key(group, false, window));
            crate::session::defer_studio_view(
                s.surface.clone(),
                group.into(),
                value.into(),
                capture.clone(),
                || {},
                window,
                cx,
            );
        });
        assert!(capture.get());
        assert!(s.surface.read_with(&s.vcx, |g, _| g.studio_free()));
    };
    let ui_is = |flying: &str, look: &str, s: &Stage| {
        let p = s.rig.kernel.published(PROJECT).unwrap();
        let viewer = &p.ui_state.viewer;
        viewer.get("studioFly").and_then(pm_model::Value::as_str) == Some(flying)
            && viewer.get("studioLook").and_then(pm_model::Value::as_str) == Some(look)
    };

    for time in [3., 0.5] {
        s.recorder.time.set(Some(time));
        s.refresh(cx);
        assert!(s.recorder.studio_view.get().is_none());
        assert!(!s.surface.read_with(&s.vcx, |g, _| g.studio_free()));
        start_fly(&mut s);
        settle(cx, |_| ui_is("on", "free", &s));

        let initial = s.recorder.studio_view.get().unwrap();
        let end = s.surface.update(&mut s.vcx, |g, cx| {
            g.studio_fly_pointer(point(px(100.), px(100.)), cx);
            g.studio_fly_pointer(point(px(110.), px(100.)), cx);
            assert_ne!(s.recorder.studio_view.get().unwrap().target, initial.target);
            g.studio_fly_advance(2., 0.5, cx);
            g.studio_free_pose().unwrap()
        });
        let pushed = s.recorder.studio_view.get().unwrap();
        assert_ne!(end.position, initial.eye);
        assert_eq!(pushed.eye, end.position);
        assert_eq!(pushed.target, end.target);

        let keep = time == 0.5;
        s.vcx.simulate_keystrokes(if keep { "enter" } else { "escape" });
        assert!(!capture.get());
        settle(cx, |_| ui_is("off", if keep { "free" } else { "camera" }, &s));
        if keep {
            assert_eq!(s.surface.read_with(&s.vcx, |g, _| g.studio_free_pose()), Some(end));
            assert_eq!(s.recorder.studio_view.get(), Some(pushed));
        } else {
            assert!(!s.surface.read_with(&s.vcx, |g, _| g.studio_free()));
            assert!(s.recorder.studio_view.get().is_none());
        }
    }
    assert_eq!(s.rig.kernel.published(PROJECT).unwrap().revision(), published.revision());
    assert!(s.recorder.reports.borrow().is_empty());
}

#[gpui::test]
fn flat_3d_layers_keep_shot_gizmos_and_support_navigation_and_fly(cx: &mut TestAppContext) {
    let project =
        project_of("shape").replace(r#""type":"shape""#, r#""type":"shape","threeD":true"#);
    let mut stage = stage_on(cx, &project);
    let shot = stage.pose().corners;
    let revision = stage.rig.kernel.published(PROJECT).unwrap().revision();
    stage.surface.update(&mut stage.vcx, |g, cx| {
        assert!(g.studio_active());
        assert!(!g.studio_free());
        g.studio_setting("look", "free", cx);
        let front = g.studio_free_pose().unwrap();
        g.studio_setting("nav", "orbit-right", cx);
        let orbited = g.studio_free_pose().unwrap();
        assert_ne!(orbited.position, front.position);
        g.studio_setting("nav", "pan-right", cx);
        let panned = g.studio_free_pose().unwrap();
        assert_ne!(panned.target, orbited.target);
        g.studio_setting("nav", "zoom-in", cx);
        assert_ne!(g.studio_free_pose().unwrap().position, panned.position);
        g.studio_frame(cx);
        assert_ne!(g.studio_free_pose().unwrap().target, panned.target);
        g.studio_setting("look", "camera", cx);
    });
    assert_eq!(stage.pose().corners, shot);
    stage.surface.update(&mut stage.vcx, |g, cx| {
        g.studio_setting("fly", "", cx);
        assert!(g.studio_flying());
        g.studio_fly_end(false, cx);
        assert!(!g.studio_flying());
        assert!(!g.studio_free());
        g.studio_setting("fly", "", cx);
        let start = g.studio_free_pose().unwrap();
        g.studio_fly_advance(2., 1., cx);
        let end = g.studio_free_pose().unwrap();
        assert_ne!(end.position, start.position);
        g.studio_fly_end(true, cx);
        assert_eq!(g.studio_free_pose(), Some(end));
        assert!(!g.studio_flying());
        assert!(g.studio_free());
    });
    assert_eq!(
        stage.rig.kernel.published(PROJECT).unwrap().revision(),
        revision
    );
    assert!(stage.recorder.reports.borrow().is_empty());
}

/// Fly navigation (Shift+`, Blender's Fly) through the shot camera: confirm
/// stores the flight on the camera as one Undo (the camera and its point of
/// interest move together, so it looks where the flight ended).
#[gpui::test]
fn flying_through_the_camera_stores_the_flight_as_one_undo(cx: &mut TestAppContext) {
    let mut s = studio_stage(cx);
    let before = stored(&s, "cam");
    s.surface.update(&mut s.vcx, |g, cx| g.studio_setting("fly", "", cx));
    assert!(s.surface.read_with(&s.vcx, |g, _| g.studio_flying()));
    s.surface
        .update(&mut s.vcx, |g, cx| g.studio_fly_advance(3., 1., cx));
    s.surface.update(&mut s.vcx, |g, cx| g.studio_fly_end(true, cx));
    let kernel = s.rig.kernel.clone();
    let z0 = before["p"]["position.z"].clone();
    settle(cx, move |_| {
        let p = kernel.published(PROJECT).unwrap();
        let root = pm_scene3d::from_model(&p.snapshot.root().unwrap().to_value()).unwrap();
        root.to_string().contains("\"cam\"") && {
            fn find(v: &serde_json::Value) -> Option<serde_json::Value> {
                match v {
                    serde_json::Value::Object(o) if o.get("id").and_then(|i| i.as_str()) == Some("cam") && o.contains_key("p") => Some(v.clone()),
                    serde_json::Value::Object(o) => o.values().find_map(find),
                    serde_json::Value::Array(a) => a.iter().find_map(find),
                    _ => None,
                }
            }
            find(&root).is_some_and(|c| c["p"]["position.z"] != z0)
        }
    });
    let after = stored(&s, "cam");
    let num = |v: &serde_json::Value| v.as_f64().or(v["v"].as_f64()).unwrap();
    // It flew forward, toward what it looked at (−Z from z = 6).
    assert!(num(&after["p"]["position.z"]) < num(&before["p"]["position.z"]), "{after}");
    // Rotation-only camera: flying forward moves position.z while keeping
    // rotation unchanged (no Point of Interest dependency).
    assert_eq!(after["d"]["data"]["camera"]["autoOrient"], "off");
    assert!(
        (num(&after["p"]["rotation.x"]) - num(&before["p"]["rotation.x"])).abs() < 1e-6,
        "{after}"
    );
    assert!(
        (num(&after["p"]["rotation.y"]) - num(&before["p"]["rotation.y"])).abs() < 1e-6,
        "{after}"
    );
    assert!(!s.surface.read_with(&s.vcx, |g, _| g.studio_free()), "back to the shot");
    undo_3d(&mut s, cx);
    assert_eq!(stored(&s, "cam")["p"]["position.z"], before["p"]["position.z"]);
}
/// Cancel returns exactly to where the flight began and writes nothing.
#[gpui::test]
fn cancelling_a_flight_restores_the_view_and_writes_nothing(cx: &mut TestAppContext) {
    let mut s = studio_stage(cx);
    let doc = |s: &Stage| s.rig.kernel.published(PROJECT).unwrap().snapshot.root().unwrap().to_value();
    let before = doc(&s);
    s.surface.update(&mut s.vcx, |g, cx| g.studio_setting("fly", "", cx));
    s.surface
        .update(&mut s.vcx, |g, cx| g.studio_fly_advance(4., 1., cx));
    s.surface.update(&mut s.vcx, |g, cx| g.studio_fly_end(false, cx));
    cx.run_until_parked();
    assert!(!s.surface.read_with(&s.vcx, |g, _| g.studio_flying()));
    assert!(!s.surface.read_with(&s.vcx, |g, _| g.studio_free()), "back to the shot");
    assert_eq!(doc(&s), before);
}
/// In the editor view, a kept flight moves only the view.
#[gpui::test]
fn flying_the_editor_view_never_writes_the_project(cx: &mut TestAppContext) {
    let mut s = studio_stage(cx);
    s.surface
        .update(&mut s.vcx, |g, cx| g.studio_setting("look", "free", cx));
    cx.run_until_parked();
    let doc = |s: &Stage| s.rig.kernel.published(PROJECT).unwrap().snapshot.root().unwrap().to_value();
    let before = doc(&s);
    let start = s.surface.read_with(&s.vcx, |g, _| g.studio_free_pose()).unwrap();
    s.surface.update(&mut s.vcx, |g, cx| g.studio_setting("fly", "", cx));
    s.surface
        .update(&mut s.vcx, |g, cx| g.studio_fly_advance(2., 1., cx));
    s.surface.update(&mut s.vcx, |g, cx| g.studio_fly_end(true, cx));
    cx.run_until_parked();
    let end = s.surface.read_with(&s.vcx, |g, _| g.studio_free_pose()).unwrap();
    assert_ne!(end.position, start.position, "the view flew");
    assert!(s.surface.read_with(&s.vcx, |g, _| g.studio_free()));
    assert_eq!(doc(&s), before);
}
/// Shift+` does nothing in a 2D composition.
#[gpui::test]
fn fly_needs_a_3d_composition(cx: &mut TestAppContext) {
    let mut s = stage(cx);
    s.surface.update(&mut s.vcx, |g, cx| g.studio_setting("fly", "", cx));
    assert!(!s.surface.read_with(&s.vcx, |g, _| g.studio_flying()));
}

// Blender's default 3D navigation
fn in_3d(s: &mut Stage, cx: &mut TestAppContext) {
    s.surface
        .update(&mut s.vcx, |g, cx| g.studio_setting("look", "free", cx));
    cx.run_until_parked();
}
fn scroll(s: &mut Stage, cx: &mut TestAppContext, delta: gpui::ScrollDelta, m: Modifiers) {
    let at = s.point_of([320., 180.]);
    s.vcx.simulate_event(gpui::ScrollWheelEvent {
        is_momentum: false,
        position: at,
        delta,
        modifiers: m,
        touch_phase: gpui::TouchPhase::Moved,
    });
    cx.run_until_parked();
}
fn view(s: &Stage) -> pm_scene3d::navigation::Pose {
    s.surface
        .read_with(&s.vcx, |g, _| g.studio_free_pose())
        .expect("an editor view")
}
fn reach(p: pm_scene3d::navigation::Pose) -> f64 {
    pm_scene3d::navigation::length(pm_scene3d::navigation::sub(p.position, p.target))
}
fn applied(s: &Stage) -> usize {
    s.rig.kernel.published(PROJECT).unwrap().history.applied
}
fn ctrl() -> Modifiers {
    Modifiers {
        control: true,
        ..Default::default()
    }
}
/// A mouse wheel notch zooms 1.2× toward the view centre; ⌃+wheel pans
/// sideways and ⇧+wheel up and down, keeping the distance (Blender).
#[gpui::test]
fn the_mouse_wheel_zooms_in_blenders_steps_and_pans_with_ctrl_or_shift(cx: &mut TestAppContext) {
    let mut s = studio_stage(cx);
    in_3d(&mut s, cx);
    let h = applied(&s);
    let a = view(&s);
    let notch = gpui::ScrollDelta::Lines(point(0., crate::gizmo::studio3d::NOTCH_LINES));
    scroll(&mut s, cx, notch, Modifiers::none());
    let b = view(&s);
    assert!((reach(a) / reach(b) - 1.2).abs() < 1e-6, "{} {}", reach(a), reach(b));
    assert_eq!(b.target, a.target, "toward the view centre");
    scroll(&mut s, cx, notch, ctrl());
    let c = view(&s);
    assert!((reach(c) - reach(b)).abs() < 1e-6 && c.target != b.target);
    assert!((c.target[1] - b.target[1]).abs() < 1e-6, "⌃: sideways only");
    scroll(&mut s, cx, notch, Modifiers::shift());
    let d = view(&s);
    assert!(d.target[1] != c.target[1], "⇧: up and down");
    // The shot never moved.
    assert_eq!(applied(&s), h);
}
/// The real AppKit events behind it: a smoothed wheel has no scroll phases, a
/// trackpad has, and a scripted scroll isn't the event AppKit handled last.
#[cfg(target_os = "macos")]
#[test]
fn appkit_tells_a_smoothed_wheel_from_a_trackpad() {
    use objc2_core_graphics::{CGEvent, CGEventField, CGScrollEventUnit};
    let event = |field: Option<CGEventField>| {
        let e = CGEvent::new_scroll_wheel_event2(None, CGScrollEventUnit::Pixel, 2, -12, 3, 0)
            .unwrap();
        if let Some(field) = field {
            CGEvent::set_integer_value_field(Some(&e), field, 2);
        }
        let e = objc2_app_kit::NSEvent::eventWithCGEvent(&e).unwrap();
        assert!(e.hasPreciseScrollingDeltas());
        e
    };
    let from = crate::gizmo::studio3d::from_wheel;
    let wheel = event(None);
    let delta = point(px(wheel.scrollingDeltaX() as f32), px(wheel.scrollingDeltaY() as f32));
    assert_eq!(delta.y, px(-12.));
    assert!(from(&wheel, delta), "a smoothed wheel");
    assert!(!from(&event(Some(CGEventField::ScrollWheelEventScrollPhase)), delta), "a trackpad");
    assert!(!from(&event(Some(CGEventField::ScrollWheelEventMomentumPhase)), delta), "its glide");
    assert!(!from(&wheel, point(px(0.), px(-300.))), "a scripted scroll");
}
/// A mouse wheel its driver smooths (Logi Options+) reports points, as a
/// trackpad does: it still zooms, out toward the hand and in away from it.
#[gpui::test]
fn a_smoothed_mouse_wheel_zooms_instead_of_orbiting(cx: &mut TestAppContext) {
    let mut s = studio_stage(cx);
    in_3d(&mut s, cx);
    let h = applied(&s);
    let points = |x: f32, y: f32| gpui::ScrollDelta::Pixels(point(px(x), px(y)));
    let heading = |p: pm_scene3d::navigation::Pose| {
        pm_scene3d::navigation::normalize(pm_scene3d::navigation::sub(p.position, p.target))
    };
    let same = |a: [f64; 3], b: [f64; 3]| (0..3).all(|i| (a[i] - b[i]).abs() < 1e-6);
    crate::gizmo::studio3d::SMOOTH_WHEEL.with(|w| w.set(Some(true)));
    let a = view(&s);
    for _ in 0..4 {
        scroll(&mut s, cx, points(0., -10.), Modifiers::none());
    }
    let b = view(&s);
    assert!((reach(b) / reach(a) - 1.2).abs() < 1e-6, "a notch out: {} {}", reach(a), reach(b));
    assert!(b.target == a.target && same(heading(a), heading(b)), "no orbit");
    scroll(&mut s, cx, points(0., 40.), Modifiers::none());
    assert!((reach(view(&s)) - reach(a)).abs() < 1e-6, "and back in");
    // macOS turns ⇧+wheel sideways; it pans up and down, as a stepped wheel.
    let c = view(&s);
    scroll(&mut s, cx, points(40., 0.), Modifiers::shift());
    let d = view(&s);
    assert!(d.target[1] != c.target[1] && (reach(d) - reach(c)).abs() < 1e-6, "⇧ pans");
    // The thumb wheel turns the view.
    scroll(&mut s, cx, points(40., 0.), Modifiers::none());
    assert!(!same(heading(view(&s)), heading(d)), "the thumb wheel orbits");
    crate::gizmo::studio3d::SMOOTH_WHEEL.with(|w| w.set(None));
    assert_eq!(applied(&s), h, "the 3D view writes nothing");
}
/// A trackpad's two-finger scroll orbits, ⇧ pans, ⌃ zooms; a pinch zooms.
#[gpui::test]
fn the_trackpad_orbits_pans_with_shift_and_zooms_with_ctrl_or_a_pinch(cx: &mut TestAppContext) {
    let mut s = studio_stage(cx);
    in_3d(&mut s, cx);
    let a = view(&s);
    scroll(&mut s, cx, gpui::ScrollDelta::Pixels(point(px(40.), px(0.))), Modifiers::none());
    let b = view(&s);
    assert!(b.target == a.target && (reach(b) - reach(a)).abs() < 1e-6 && b.position != a.position, "orbit");
    scroll(&mut s, cx, gpui::ScrollDelta::Pixels(point(px(20.), px(10.))), Modifiers::shift());
    let c = view(&s);
    assert!(c.target != b.target && (reach(c) - reach(b)).abs() < 1e-6, "pan");
    scroll(&mut s, cx, gpui::ScrollDelta::Pixels(point(px(0.), px(30.))), ctrl());
    let d = view(&s);
    assert!(d.target == c.target && reach(d) < reach(c), "zoom in");
    s.surface.update(&mut s.vcx, |g, cx| {
        g.studio_pinch(0.1, cx);
    });
    assert!(reach(view(&s)) < reach(d), "pinching out zooms in");
}
/// Middle drag orbits, ⇧ pans, ⌃ zooms (Blender's middle mouse).
#[gpui::test]
fn the_middle_button_orbits_pans_and_zooms(cx: &mut TestAppContext) {
    let mut s = studio_stage(cx);
    in_3d(&mut s, cx);
    let mut drag = |s: &mut Stage, m: Modifiers| {
        let from = s.point_of([300., 180.]);
        let to = from + point(px(30.), px(40.));
        s.vcx.simulate_mouse_down(from, MouseButton::Middle, m);
        s.vcx.simulate_mouse_move(to, MouseButton::Middle, m);
        s.vcx.simulate_mouse_up(to, MouseButton::Middle, m);
        cx.run_until_parked();
        view(s)
    };
    let a = view(&s);
    let b = drag(&mut s, Modifiers::none());
    assert!(b.target == a.target && b.position != a.position, "orbit");
    let c = drag(&mut s, Modifiers::shift());
    assert!(c.target != b.target, "pan");
    let d = drag(&mut s, ctrl());
    assert!(d.target == c.target && (reach(d) - reach(c)).abs() > 1e-6, "zoom");
    assert!(s.recorder.navigation.borrow().is_empty(), "the 2D view never panned");
}
#[gpui::test]
fn right_click_restores_the_3d_view_after_orbit_pan_or_dolly(cx: &mut TestAppContext) {
    let mut s = studio_stage(cx);
    let history = applied(&s);
    let from = s.point_of([300., 180.]);
    let to = from + point(px(30.), px(40.));
    // Starting in the shot, even the switch into Free View is reverted.
    let none = Modifiers::none();
    s.vcx.simulate_mouse_down(from, MouseButton::Middle, none);
    s.vcx.simulate_mouse_move(to, MouseButton::Middle, none);
    assert!(s.surface.read_with(&s.vcx, |g, _| g.studio_free()));
    s.vcx.simulate_mouse_down(to, MouseButton::Right, none);
    s.vcx.simulate_mouse_up(to, MouseButton::Right, none);
    s.vcx.simulate_mouse_up(to, MouseButton::Middle, none);
    assert!(!s.surface.read_with(&s.vcx, |g, _| g.studio_free()));

    in_3d(&mut s, cx);
    let before = view(&s);
    for modifiers in [Modifiers::alt(), Modifiers { alt: true, shift: true, ..none }, Modifiers { alt: true, control: true, ..none }] {
        s.vcx.simulate_mouse_down(from, MouseButton::Left, modifiers);
        s.vcx.simulate_mouse_move(to, MouseButton::Left, modifiers);
        assert_ne!(view(&s), before);
        s.vcx.simulate_mouse_down(to, MouseButton::Right, none);
        s.vcx.simulate_mouse_up(to, MouseButton::Right, none);
        s.vcx.simulate_mouse_move(to, MouseButton::Left, modifiers);
        s.vcx.simulate_mouse_up(to, MouseButton::Left, none);
        assert_eq!(view(&s), before);
    }
    assert_eq!(applied(&s), history);
    assert_eq!(s.recorder.menus.get(), 0);
}

/// In camera view a scroll navigates the view (the viewer's own zoom), and
/// a middle drag leaves for the editor view from where the camera stands
/// (Blender with Lock Camera to View off): the authored camera never moves
/// and no undo step is made (PM-367).
#[gpui::test]
fn navigating_in_camera_view_never_moves_the_authored_camera(cx: &mut TestAppContext) {
    let mut s = studio_stage(cx);
    let h = applied(&s);
    let before = stored(&s, "cam");
    scroll(&mut s, cx, gpui::ScrollDelta::Lines(point(0., 1.)), Modifiers::none());
    scroll(&mut s, cx, gpui::ScrollDelta::Lines(point(0., 1.)), Modifiers::none());
    assert!(!s.surface.read_with(&s.vcx, |g, _| g.studio_free()), "still the camera's framing");
    assert!(!s.recorder.navigation.borrow().is_empty(), "the viewer zoomed");
    cx.executor().advance_clock(std::time::Duration::from_millis(500));
    cx.run_until_parked();
    assert_eq!(applied(&s), h, "no undo step");
    assert_eq!(stored(&s, "cam"), before, "the camera is as authored");
    let from = s.point_of([300., 180.]);
    let to = from + point(px(30.), px(40.));
    s.vcx.simulate_mouse_down(from, MouseButton::Middle, Modifiers::none());
    s.vcx.simulate_mouse_move(to, MouseButton::Middle, Modifiers::none());
    s.vcx.simulate_mouse_up(to, MouseButton::Middle, Modifiers::none());
    cx.executor().advance_clock(std::time::Duration::from_millis(500));
    cx.run_until_parked();
    assert!(s.surface.read_with(&s.vcx, |g, _| g.studio_free()), "the editor view orbits");
    assert_eq!(applied(&s), h, "no undo step");
    assert_eq!(stored(&s, "cam"), before, "the camera is as authored");
}
/// The numpad views (number row too): Front looks down −Z from +Z, orbit
/// steps undo each other, + zooms one notch.
#[gpui::test]
fn numpad_view_keys_set_the_editor_view(cx: &mut TestAppContext) {
    let mut s = studio_stage(cx);
    in_3d(&mut s, cx);
    let h = applied(&s);
    let key = |s: &mut Stage, v: &str| {
        let v = v.to_string();
        s.surface
            .update(&mut s.vcx, move |g, cx| g.studio_setting("nav", &v, cx));
    };
    key(&mut s, "front");
    let f = view(&s);
    let dir = pm_scene3d::navigation::normalize(pm_scene3d::navigation::sub(f.position, f.target));
    assert!((dir[2] - 1.).abs() < 1e-9, "{dir:?}");
    key(&mut s, "orbit-right");
    assert!(view(&s).position != f.position);
    key(&mut s, "orbit-left");
    let back = view(&s);
    assert!((0..3).all(|i| (back.position[i] - f.position[i]).abs() < 1e-9));
    key(&mut s, "zoom-in");
    assert!((reach(f) / reach(view(&s)) - 1.2).abs() < 1e-6);
    assert_eq!(applied(&s), h, "the 3D view writes nothing");
}

#[gpui::test]
fn ortho_toggle_auto_perspective_and_roll_are_editor_only(cx: &mut TestAppContext) {
    let mut s = studio_stage(cx);
    in_3d(&mut s, cx);
    let h = applied(&s);
    let key = |s: &mut Stage, v: &str| {
        s.surface
            .update(&mut s.vcx, |g, cx| g.studio_setting("nav", v, cx));
    };
    let a = view(&s);
    key(&mut s, "persp");
    assert!(view(&s).ortho);
    assert_eq!(view(&s).position, a.position);
    key(&mut s, "persp");
    assert_eq!(view(&s), a);
    key(&mut s, "front");
    assert!(view(&s).ortho);
    key(&mut s, "opposite");
    assert!(view(&s).ortho);
    key(&mut s, "orbit-right");
    assert!(!view(&s).ortho);
    key(&mut s, "roll-left");
    assert_eq!(view(&s).roll, -15.);
    key(&mut s, "roll-right");
    assert_eq!(view(&s).roll, 0.);
    key(&mut s, "front");
    scroll(
        &mut s,
        cx,
        gpui::ScrollDelta::Pixels(point(px(20.), px(0.))),
        Modifiers::none(),
    );
    assert!(!view(&s).ortho);
    assert_eq!(applied(&s), h);
}

#[gpui::test]
fn ortho_and_roll_from_camera_view_leave_the_shot_untouched(cx: &mut TestAppContext) {
    for value in ["persp", "front", "roll-left", "roll-right"] {
        let mut s = studio_stage(cx);
        let h = applied(&s);
        let before = stored(&s, "cam");
        s.surface
            .update(&mut s.vcx, |g, cx| g.studio_setting("nav", value, cx));
        assert!(s.surface.read_with(&s.vcx, |g, _| g.studio_free()));
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(500));
        cx.run_until_parked();
        assert_eq!(applied(&s), h);
        assert_eq!(stored(&s, "cam"), before);
    }
}

#[gpui::test]
fn two_d_three_d_returns_to_camera_after_the_last_layer_is_removed(cx: &mut TestAppContext) {
    let mut s = studio_stage(cx);
    s.surface.update(&mut s.vcx, |g, cx| g.studio_setting("look", "toggle", cx));
    for _ in 0..3 { undo_3d(&mut s, cx); }
    let surface = s.surface.clone();
    settle(cx, move |cx| surface.update(cx, |g, cx| {
        g.refresh(cx);
        !g.studio_active() && !g.studio_free()
    }));
    s.surface.update(&mut s.vcx, |g, cx| {
        g.studio_setting("look", "toggle", cx);
        assert!(!g.studio_free());
    });
}

#[gpui::test]
fn switching_to_2d_ends_fly_and_releases_its_shortcut_capture(cx: &mut TestAppContext) {
    let mut s = studio_stage(cx);
    s.surface.update(&mut s.vcx, |g, cx| g.studio_setting("fly", "", cx));
    assert!(s.surface.read_with(&s.vcx, |g, _| g.studio_flying()));
    s.surface.update(&mut s.vcx, |g, cx| g.studio_setting("look", "camera", cx));
    assert!(!s.surface.read_with(&s.vcx, |g, _| g.studio_flying()));
    assert!(!s.surface.read_with(&s.vcx, |g, _| g.studio_free()));
}

#[gpui::test]
fn toggling_to_2d_during_fly_uses_the_view_on_screen(cx: &mut TestAppContext) {
    let mut s = studio_stage(cx);
    s.surface.update(&mut s.vcx, |g, cx| g.studio_setting("fly", "", cx));
    s.surface.update(&mut s.vcx, |g, cx| g.studio_setting("look", "toggle", cx));
    assert!(!s.surface.read_with(&s.vcx, |g, _| g.studio_flying()));
    assert!(!s.surface.read_with(&s.vcx, |g, _| g.studio_free()));
}

/// Recorded-event regressions: accumulation, window-point anchor, Fit exit and limits.
#[gpui::test]
fn viewer_zoom_synthetic_sequences(_: &mut TestAppContext) {
    use crate::gizmo::{ViewPlacement, ZoomInput};
    use gpui::{PinchEvent, ScrollDelta, ScrollWheelEvent, TouchPhase};
    let at = point(px(731.25), px(419.5));
    let center = point(px(518.), px(303.));
    let mut view = ViewPlacement::default();
    view.scale.set(0.74); // Fit as displayed before the first input.
    let original = [(731.25 - 518.) / 0.74, (419.5 - 303.) / 0.74];
    let assert_anchor = |v: &ViewPlacement| {
        assert!((518. + v.pan[0] + original[0] * v.scale.get() - 731.25).abs() < 0.5);
        assert!((303. + v.pan[1] + original[1] * v.scale.get() - 419.5).abs() < 0.5);
    };
    let mut input = ZoomInput::default();
    for delta in [0.01, 0.02, 0.03, 0.04, -0.01, -0.02, -0.03] {
        let before = view.scale.get();
        let event = PinchEvent {
            position: at,
            delta,
            phase: TouchPhase::Moved,
            ..Default::default()
        };
        view.navigate(input.pinch(&event).unwrap(), center, 8.);
        assert_eq!(view.scale.get() > before, delta > 0.);
        assert!(view.zoom.is_some(), "first zoom leaves Fit");
        assert_anchor(&view);
        let duplicate = ScrollWheelEvent {
            position: at,
            delta: ScrollDelta::Pixels(point(px(0.), px(-50.))),
            modifiers: Modifiers::secondary_key(),
            ..Default::default()
        };
        assert!(
            input.wheel(&duplicate).is_none(),
            "magnify owns the gesture"
        );
    }
    let input = ZoomInput::default();
    let mut wheel = ScrollWheelEvent {
        position: at,
        delta: ScrollDelta::Pixels(point(px(0.), px(5.))),
        modifiers: Modifiers {
            alt: true,
            ..Modifiers::none()
        },
        ..Default::default()
    };
    for _ in 0..20 {
        let before = view.scale.get();
        view.navigate(input.wheel(&wheel).unwrap(), center, 8.);
        assert!(view.scale.get() > before);
        assert_anchor(&view);
    }
    wheel.touch_phase = TouchPhase::Ended;
    wheel.is_momentum = true;
    for _ in 0..20 {
        assert!(input.wheel(&wheel).is_none());
    }
    wheel.is_momentum = false;
    wheel.touch_phase = TouchPhase::Moved;
    for dy in [10000., 10000., -10000., -10000.] {
        wheel.delta = ScrollDelta::Pixels(point(px(0.), px(dy)));
        view.navigate(input.wheel(&wheel).unwrap(), center, 0.8);
        assert!((0.05..=0.8).contains(&view.scale.get()));
        assert_anchor(&view);
    }
    for _ in 0..20 {
        let before = view.scale.get();
        view.navigate(input.wheel(&wheel).unwrap(), center, 0.8);
        assert!(view.scale.get() <= before);
        assert_anchor(&view);
    }
    assert_eq!(view.scale.get(), 0.05);
    let clamped_pan = view.pan;
    view.navigate(input.wheel(&wheel).unwrap(), center, 0.8);
    assert_eq!(view.pan, clamped_pan, "the limit cannot accumulate anchor drift");
    wheel.delta = ScrollDelta::Pixels(point(px(0.), px(10000.)));
    view.navigate(input.wheel(&wheel).unwrap(), center, 0.8);
    assert_eq!(view.scale.get(), 0.1, "reversal starts at the clamped value");
    assert_anchor(&view);
}

#[gpui::test]
fn selecting_in_viewer_claims_canvas_keyboard_focus(cx: &mut TestAppContext) {
    let mut s = stage(cx);
    select(&s, &[]);
    s.surface.update(&mut s.vcx, |g, cx| g.refresh(cx));
    assert_eq!(s.recorder.canvas_focuses.get(), 0);
    click(&mut s, cx, [210., 160.], Modifiers::none(), 1);
    assert_eq!(selected(&s), ["l0"]);
    assert_eq!(s.recorder.canvas_focuses.get(), 1);
}

fn gradient_test_layer(p: &pm_kernel::Published) -> pm_model::Value {
    let root = p.snapshot.root().unwrap();
    let loc = pm_kernel::model::find_layer(root, "l0").unwrap();
    pm_kernel::model::layer_at(root, &loc).unwrap().to_value()
}
fn gradient_handle_project(animated: bool) -> String {
    let mut p: serde_json::Value = serde_json::from_str(&project()).unwrap();
    let keys = if animated {
        serde_json::json!([{"i":"start","t":0,"v":20}])
    } else {
        serde_json::json!([])
    };
    p["layers"][0]["fx"] = serde_json::json!([{"id":"ramp","type":"gradient","version":2,"open":true,"on":true,"p":{
        "startX":{"v":20,"kf":keys},"startY":{"v":20,"kf":[]},"endX":{"v":80,"kf":[]},"endY":{"v":80,"kf":[]},"rampShape":{"v":0,"kf":[]}
    }}]);
    p.to_string()
}
#[gpui::test]
fn gradient_handle_drag_is_one_undo_and_keys_animated_params(cx: &mut TestAppContext) {
    let mut s = stage_on(cx, &gradient_handle_project(true));
    let before = gradient_test_layer(&s.rig.kernel.published(PROJECT).unwrap());
    let points = s.surface.read_with(&s.vcx, |s, _| s.effect_points());
    assert_eq!(points.len(), 2);
    let at = s.point_of(points[0]);
    s.drag(cx, at, point(px(15.), px(8.)), Modifiers::none());
    let p = s.rig.kernel.published(PROJECT).unwrap();
    let mut q = pm_kernel::QueryMirror::new(&p);
    assert_eq!(
        q.queries()
            .evaluate_property(None, "l0", "ramp.startX", 0.5)
            .unwrap()
            .as_f64(),
        Some(35.)
    );
    let layer = gradient_test_layer(&p);
    let keys = layer
        .get("fx")
        .unwrap()
        .as_array()
        .unwrap()[0]
        .get("p")
        .unwrap()
        .get("startX")
        .unwrap()
        .get("kf")
        .unwrap()
        .as_array()
        .unwrap();
    assert_eq!(keys.len(), 2);
    s.undo(cx);
    let after = gradient_test_layer(&s.rig.kernel.published(PROJECT).unwrap());
    assert_eq!(before, after);
}

#[gpui::test]
fn agent_shader_handle_drives_its_uniform(cx: &mut TestAppContext) {
    let mut project: serde_json::Value = serde_json::from_str(&project()).unwrap();
    project["layers"][0]["type"] = serde_json::json!("shader");
    project["layers"][0]["d"] = serde_json::json!({"w":100,"h":100,"code":"uniform float uX; // @param 20\nuniform float uY; // @param 20\nvoid main(){fragColor=vec4(1.);}","uniforms":{"uX":{"v":20,"kf":[]},"uY":{"v":20,"kf":[]}},"viewerHandles":[{"kind":"point","point":{"x":"uX","y":"uY"}}]});
    let mut s = stage_on(cx, &project.to_string());
    let points = s.surface.read_with(&s.vcx, |s, _| s.effect_points());
    assert_eq!(points.len(), 1);
    let at = s.point_of(points[0]);
    s.drag(cx, at, point(px(12.), px(9.)), Modifiers::none());
    let p = s.rig.kernel.published(PROJECT).unwrap();
    let mut q = pm_kernel::QueryMirror::new(&p);
    assert_eq!(
        q.queries()
            .evaluate_property(None, "l0", "u.uX", 0.5)
            .unwrap()
            .as_f64(),
        Some(32.)
    );
    s.undo(cx);
    let p = s.rig.kernel.published(PROJECT).unwrap();
    let mut q = pm_kernel::QueryMirror::new(&p);
    assert_eq!(
        q.queries()
            .evaluate_property(None, "l0", "u.uX", 0.5)
            .unwrap()
            .as_f64(),
        Some(20.)
    );
}

#[gpui::test]
fn gradient_handle_drag_inverts_layer_rotation_and_nonuniform_scale(cx: &mut TestAppContext) {
    let mut project: serde_json::Value =
        serde_json::from_str(&gradient_handle_project(false)).unwrap();
    project["layers"][0]["p"]["scale.x"]["v"] = serde_json::json!(200);
    project["layers"][0]["p"]["scale.y"]["v"] = serde_json::json!(50);
    project["layers"][0]["p"]["rotation"]["v"] = serde_json::json!(90);
    let mut s = stage_on(cx, &project.to_string());
    let points = s.surface.read_with(&s.vcx, |s, _| s.effect_points());
    let at = s.point_of(points[0]);
    s.drag(cx, at, point(px(-5.), px(20.)), Modifiers::none());
    let p = s.rig.kernel.published(PROJECT).unwrap();
    let mut q = pm_kernel::QueryMirror::new(&p);
    assert!(
        (q.queries()
            .evaluate_property(None, "l0", "ramp.startX", 0.5)
            .unwrap()
            .as_f64()
            .unwrap()
            - 30.)
            .abs()
            < 1e-6
    );
    assert!(
        (q.queries()
            .evaluate_property(None, "l0", "ramp.startY", 0.5)
            .unwrap()
            .as_f64()
            .unwrap()
            - 30.)
            .abs()
            < 1e-6
    );
}

fn gradient_stop_project(animated: bool) -> String {
    let mut p: serde_json::Value = serde_json::from_str(&gradient_handle_project(false)).unwrap();
    p["layers"][0]["fx"][0]["version"] = serde_json::json!(3);
    let stops =
        serde_json::json!([{"position":0,"color":[1,0,0,1]},{"position":1,"color":[0,0,1,1]}]);
    p["layers"][0]["fx"][0]["p"]["stops"] = serde_json::json!({"v":stops,"kf":if animated {serde_json::json!([{"i":"stops0","t":0,"v":stops}])}else{serde_json::json!([])}});
    p.to_string()
}
fn ramp_at(s: &Stage, t: f64) -> [f64; 2] {
    let points = s.surface.read_with(&s.vcx, |g, _| g.effect_points());
    [
        points[0][0] + (points[1][0] - points[0][0]) * t,
        points[0][1] + (points[1][1] - points[0][1]) * t,
    ]
}
fn stop_values(s: &Stage) -> Vec<pm_fx_defs::handles::Stop> {
    let p = s.rig.kernel.published(PROJECT).unwrap();
    let value = pm_kernel::QueryMirror::new(&p)
        .queries()
        .evaluate_property(None, "l0", "ramp.stops", 0.5)
        .unwrap();
    let value = serde_json::from_str(&pm_model::json::to_canonical_string(&value)).unwrap();
    let stored = pm_fx_defs::handles::validate_stops(&value).unwrap();
    assert_eq!(s.surface.read_with(&s.vcx, |g, _| g.effect_stop_values()), stored);
    stored
}
fn add_middle_stop(s: &mut Stage, cx: &mut TestAppContext) {
    let at = ramp_at(s, 0.5);
    click(s, cx, at, Modifiers::none(), 1);
    s.refresh(cx);
}
#[gpui::test]
fn gradient_stop_click_line_adds_interpolated_colour_and_one_undo(cx: &mut TestAppContext) {
    let mut s = stage_on(cx, &gradient_stop_project(false));
    add_middle_stop(&mut s, cx);
    let stops = stop_values(&s);
    assert_eq!(stops.len(), 3);
    assert_eq!(stops[1].position, 0.5);
    assert_eq!(stops[1].color, [0.5, 0., 0.5, 1.]);
    s.undo(cx);
    assert_eq!(stop_values(&s).len(), 2);
}
#[gpui::test]
fn gradient_stop_drag_moves_along_line_and_is_one_keyframed_undo(cx: &mut TestAppContext) {
    let mut s = stage_on(cx, &gradient_stop_project(true));
    add_middle_stop(&mut s, cx);
    let from = ramp_at(&s, 0.5);
    let to = ramp_at(&s, 0.75);
    let at = s.point_of(from);
    s.drag(
        cx,
        at,
        point(px((to[0] - from[0]) as f32), px((to[1] - from[1]) as f32)),
        Modifiers::none(),
    );
    assert!((stop_values(&s)[1].position - 0.75).abs() < 1e-6);
    let p = s.rig.kernel.published(PROJECT).unwrap();
    let layer = gradient_test_layer(&p);
    let keys = layer
        .get("fx")
        .unwrap()
        .as_array()
        .unwrap()[0]
        .get("p")
        .unwrap()
        .get("stops")
        .unwrap()
        .get("kf")
        .unwrap()
        .as_array()
        .unwrap();
    assert_eq!(keys.len(), 2);
    s.undo(cx);
    assert_eq!(stop_values(&s)[1].position, 0.5);
}
#[gpui::test]
fn gradient_stop_off_line_removal_uses_screen_points_and_preserves_two(cx: &mut TestAppContext) {
    let mut s = stage_on(cx, &gradient_stop_project(false));
    add_middle_stop(&mut s, cx);
    let at = s.point_of(ramp_at(&s, 0.5));
    // The diagonal ramp's perpendicular has unit direction (-sqrt(.5),sqrt(.5)).
    let n = (0.5f32).sqrt();
    s.drag(cx, at, point(px(-25. * n), px(25. * n)), Modifiers::none());
    assert_eq!(stop_values(&s).len(), 2);
    s.undo(cx);
    assert_eq!(stop_values(&s).len(), 3);
    let at = s.point_of(ramp_at(&s, 0.5));
    s.drag(cx, at, point(px(-23. * n), px(23. * n)), Modifiers::none());
    assert_eq!(stop_values(&s).len(), 3);
    let at = s.point_of(ramp_at(&s, 0.5));
    s.drag(cx, at, point(px(-25. * n), px(25. * n)), Modifiers::none());
    let endpoint = ramp_at(&s, 0.);
    click(
        &mut s,
        cx,
        [endpoint[0] + 6., endpoint[1]],
        Modifiers::none(),
        1,
    );
    s.vcx.simulate_keystrokes("backspace");
    cx.run_until_parked();
    s.refresh(cx);
    assert_eq!(stop_values(&s).len(), 2);
}
#[gpui::test]
fn gradient_stop_delete_key_removes_selected_stop_and_undo_restores_it(cx: &mut TestAppContext) {
    let mut s = stage_on(cx, &gradient_stop_project(false));
    add_middle_stop(&mut s, cx);
    s.vcx.simulate_keystrokes("backspace");
    let g = s.surface.clone();
    settle(cx, move |cx| g.read_with(cx, |g, _| g.idle()));
    s.refresh(cx);
    assert_eq!(stop_values(&s).len(), 2);
    s.undo(cx);
    assert_eq!(stop_values(&s).len(), 3);
}
#[gpui::test]
fn gradient_stop_double_click_opens_anchored_picker_and_edits_rgba(cx: &mut TestAppContext) {
    let mut s = stage_on(cx, &gradient_stop_project(true));
    add_middle_stop(&mut s, cx);
    let at = ramp_at(&s, 0.5);
    click(&mut s, cx, at, Modifiers::none(), 2);
    let b = s
        .surface
        .read_with(&s.vcx, |g, cx| g.effect_picker_rect(cx))
        .expect("anchored picker");
    let anchor = s.point_of(at);
    assert!(f32::from(b.origin.y - anchor.y).abs() < 170.);
    let picker = s.surface.read_with(&s.vcx, |g,_|g.effect_colour_entity()).expect("shared picker");
    picker.update(&mut s.vcx, |p,cx| { p.leave_fields(cx); p.set(crate::colour_model::Color([1.,0.,0.5,1.]),cx) });
    let g=s.surface.clone(); settle(cx,move|cx|g.read_with(cx,|g,_|g.idle()));
    assert_eq!(stop_values(&s)[1].color,[1.,0.,0.5,1.]);
    // A playhead publication cannot retarget the ongoing colour gesture.
    s.recorder.time.set(Some(1.));
    picker.update(&mut s.vcx, |p,cx|p.set(crate::colour_model::Color([1.,0.,0.5,0.25]),cx));
    let g=s.surface.clone(); settle(cx,move|cx|g.read_with(cx,|g,_|g.idle()));
    assert_eq!(stop_values(&s)[1].color,[1.,0.,0.5,0.25]);
    s.recorder.time.set(None);
    picker.update(&mut s.vcx, |p,cx|p.finish(true,cx));
    let g=s.surface.clone(); settle(cx,move|cx|g.read_with(cx,|g,_|g.idle()));
    s.refresh(cx);
    assert!(s.surface.read_with(&s.vcx,|g,_|g.effect_colour_entity()).is_none());
    // Closing the picker returns keyboard editing to its selected stop.
    s.vcx.simulate_keystrokes("backspace");
    let g=s.surface.clone();settle(cx,move|cx|g.read_with(cx,|g,_|g.idle()));s.refresh(cx);
    assert_eq!(stop_values(&s).len(),2);
    s.undo(cx);
    assert_eq!(stop_values(&s)[1].color,[1.,0.,0.5,0.25]);
    s.undo(cx);
    assert_eq!(stop_values(&s)[1].color,[0.5,0.,0.5,1.]);
    click(&mut s,cx,at,Modifiers::none(),2);
    let picker=s.surface.read_with(&s.vcx,|g,_|g.effect_colour_entity()).unwrap();
    picker.update(&mut s.vcx,|p,cx|{p.set(crate::colour_model::Color([0.,1.,0.,1.]),cx);p.finish(false,cx);});
    let g=s.surface.clone();settle(cx,move|cx|g.read_with(cx,|g,_|g.idle()));s.refresh(cx);
    assert_eq!(stop_values(&s)[1].color,[0.5,0.,0.5,1.]);
}

#[gpui::test]
fn agent_registered_shader_effect_stop_handle_drives_its_collection(cx: &mut TestAppContext) {
    let mut p: serde_json::Value = serde_json::from_str(&gradient_stop_project(false)).unwrap();
    p["layers"][0]["fx"][0]["type"] = serde_json::json!("agent.ramp");
    p["layers"][0]["fx"][0]["version"] = serde_json::json!(1);
    let mut s = stage_on(cx, &p.to_string());
    let mut definition = pm_fx_defs::catalog::main_catalog()
        .current("gradient")
        .unwrap()
        .clone();
    definition.id = "agent.ramp".into();
    definition.label = "Agent ramp".into();
    definition.frag = "o=pm_stops(v_uv.x);".into();
    definition.metadata.remove("legacy");
    definition.metadata.remove("rawShader");
    definition
        .metadata
        .insert("version".into(), serde_json::json!(1));
    s.rig
        .kernel
        .state_transaction(pm_kernel::state::StateTransaction {
            ops: vec![pm_kernel::state::StateOp::Register {
                registry: "effects".into(),
                entry: pm_kernel::state::Registration {
                    project: Some(PROJECT.into()),
                    token: "test.agent.ramp".into(),
                    owner: Caller::native().writer,
                    id: "agent.ramp".into(),
                    definition: pm_model::json::parse(&serde_json::to_string(&definition).unwrap())
                        .unwrap(),
                },
            }],
            ..Default::default()
        })
        .wait()
        .unwrap()
        .unwrap();
    s.refresh(cx);
    add_middle_stop(&mut s, cx);
    assert_eq!(stop_values(&s).len(), 3);
    let from = ramp_at(&s, 0.5);
    let to = ramp_at(&s, 0.75);
    let at = s.point_of(from);
    s.drag(
        cx,
        at,
        point(px((to[0] - from[0]) as f32), px((to[1] - from[1]) as f32)),
        Modifiers::none(),
    );
    assert!((stop_values(&s)[1].position - 0.75).abs() < 1e-6);
    s.undo(cx);
    assert_eq!(stop_values(&s)[1].position, 0.5);
}

#[gpui::test]
fn gradient_handle_shift_constrains_screen_angle_under_nonuniform_layer_transform(
    cx: &mut TestAppContext,
) {
    let mut project: serde_json::Value =
        serde_json::from_str(&gradient_handle_project(false)).unwrap();
    project["layers"][0]["p"]["scale.x"]["v"] = serde_json::json!(200);
    project["layers"][0]["p"]["scale.y"]["v"] = serde_json::json!(50);
    project["layers"][0]["p"]["rotation"]["v"] = serde_json::json!(30);
    let mut s = stage_on(cx, &project.to_string());
    let p = ramp_at(&s, 0.);
    let at = s.point_of(p);
    s.drag(
        cx,
        at,
        point(px(-30.), px(80.)),
        Modifiers {
            shift: true,
            ..Default::default()
        },
    );
    let p = s.surface.read_with(&s.vcx, |g, _| g.effect_points());
    let angle = (p[1][1] - p[0][1]).atan2(p[1][0] - p[0][0]);
    let step = std::f64::consts::FRAC_PI_4;
    assert!((angle - (angle / step).round() * step).abs() < 1e-6);
}

/// The begin reply can arrive while the pointer is still down and the queue is
/// empty. Its gesture id must survive until release (or cancellation).
#[gpui::test]
fn gradient_gesture_keeps_its_id_between_pointer_steps_and_cancels_cleanly(
    cx: &mut TestAppContext,
) {
    let mut s = stage_on(cx, &gradient_handle_project(false));
    let points = s.surface.read_with(&s.vcx, |g, _| g.effect_points());
    assert_eq!(points, vec![[170., 120.], [230., 180.]]);
    let from = s.point_of(points[0]);
    let to = from + point(px(10.), px(5.));
    s.vcx
        .simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
    s.vcx
        .simulate_mouse_move(to, MouseButton::Left, Modifiers::none());
    let surface = s.surface.clone();
    settle(cx, move |cx| surface.read_with(cx, |g, _| g.idle()));
    assert!(s.surface.read_with(&s.vcx, |g, _| g.effect_gesture_open()));
    // A publication arriving mid-drag must preserve the user's local preview.
    s.surface.update(&mut s.vcx, |g, cx| g.refresh(cx));
    assert_eq!(
        s.surface.read_with(&s.vcx, |g, _| g.effect_points())[0],
        [180., 125.]
    );
    s.surface.update(&mut s.vcx, |g, cx| assert!(g.cancel(cx)));
    let surface = s.surface.clone();
    settle(cx, move |cx| surface.read_with(cx, |g, _| g.idle()));
    s.refresh(cx);
    assert!(!s.surface.read_with(&s.vcx, |g, _| g.effect_gesture_open()));
    assert_eq!(
        s.surface.read_with(&s.vcx, |g, _| g.effect_points()),
        points
    );
    assert!(s.recorder.reports.borrow().is_empty());
    // Cancellation must also free the kernel for the next completed drag.
    s.drag(cx, from, point(px(12.), px(6.)), Modifiers::none());
    s.undo(cx);
    assert_eq!(
        s.surface.read_with(&s.vcx, |g, _| g.effect_points()),
        points
    );
}

#[gpui::test]
fn gradient_handles_read_stops_before_editing_and_map_drag_through_comp_zoom(
    cx: &mut TestAppContext,
) {
    let mut s = stage_on(cx, &gradient_stop_project(false));
    assert_eq!(stop_values(&s).len(), 2);
    for scale in [0.5, 2.] {
        s.recorder.scale.set(Some(scale));
        s.refresh(cx);
        let points = s.surface.read_with(&s.vcx, |g, _| g.effect_points());
        assert_eq!(points, vec![[170., 120.], [230., 180.]]);
        let from = s.point_of(points[0]);
        s.drag(cx, from, point(px(12.), px(6.)), Modifiers::none());
        let moved = s.surface.read_with(&s.vcx, |g, _| g.effect_points());
        assert_eq!(moved[0], [170. + 12. / scale, 120. + 6. / scale]);
        s.undo(cx);
        assert_eq!(
            s.surface.read_with(&s.vcx, |g, _| g.effect_points()),
            points
        );
    }
}

#[gpui::test]
fn gradient_handle_unheard_release_closes_the_kernel_gesture(cx: &mut TestAppContext) {
    let mut s = stage_on(cx, &gradient_handle_project(false));
    let before = s.surface.read_with(&s.vcx, |g,_| g.effect_points());
    let at = s.point_of(before[0]);
    s.vcx.simulate_mouse_down(at,MouseButton::Left,Modifiers::none());
    s.vcx.simulate_mouse_move(at+point(px(10.),px(5.)),MouseButton::Left,Modifiers::none());
    let surface=s.surface.clone();settle(cx,move|cx|surface.read_with(cx,|g,_|g.idle()));
    assert!(s.rig.kernel.published(PROJECT).unwrap().entry.is_some());
    let surface=s.surface.clone();
    s.vcx.update(|window,cx|surface.update(cx,|g,cx|assert!(g.release_unheard(window,cx))));
    let surface=s.surface.clone();settle(cx,move|cx|surface.read_with(cx,|g,_|g.idle()));
    assert!(s.rig.kernel.published(PROJECT).unwrap().entry.is_none());
    s.refresh(cx);
    assert_eq!(s.surface.read_with(&s.vcx,|g,_|g.effect_points())[0],[before[0][0]+10.,before[0][1]+5.]);
    s.undo(cx);
    assert_eq!(s.surface.read_with(&s.vcx,|g,_|g.effect_points()),before);
}

#[gpui::test]
fn selection_box_projects_through_plane_matrix_for_3d_layers_and_3d_groups(
    cx: &mut TestAppContext,
) {
    let project = r#"{
        "id":"c","name":"Main","w":1000,"h":600,"fps":30,"dur":4,
        "layers":[
            {
                "id":"l3d","type":"shape","name":"Tilted","threeD":true,
                "from":0,"dur":4,"on":true,
                "p":{
                    "position.x":{"v":650,"kf":[]},
                    "position.y":{"v":300,"kf":[]},
                    "position.z":{"v":400,"kf":[]},
                    "scale.x":{"v":100,"kf":[]},
                    "scale.y":{"v":100,"kf":[]},
                    "scale.z":{"v":100,"kf":[]},
                    "rotation":{"v":0,"kf":[]},
                    "rotation.x":{"v":15,"kf":[]},
                    "rotation.y":{"v":35,"kf":[]},
                    "anchor.x":{"v":0,"kf":[]},
                    "anchor.y":{"v":0,"kf":[]},
                    "anchor.z":{"v":0,"kf":[]},
                    "perspective":{"v":50,"kf":[]},
                    "opacity":{"v":100,"kf":[]}
                },
                "d":{"kind":"rect","w":200,"h":120,"stroke":0},
                "fx":[]
            },
            {
                "id":"g3d","type":"group","name":"Card3D","threeD":true,
                "from":0,"dur":4,"on":true,
                "p":{
                    "position.x":{"v":400,"kf":[]},
                    "position.y":{"v":300,"kf":[]},
                    "position.z":{"v":250,"kf":[]},
                    "scale.x":{"v":100,"kf":[]},
                    "scale.y":{"v":100,"kf":[]},
                    "scale.z":{"v":100,"kf":[]},
                    "rotation":{"v":0,"kf":[]},
                    "rotation.x":{"v":0,"kf":[]},
                    "rotation.y":{"v":-30,"kf":[]},
                    "anchor.x":{"v":0,"kf":[]},
                    "anchor.y":{"v":0,"kf":[]},
                    "anchor.z":{"v":0,"kf":[]},
                    "perspective":{"v":50,"kf":[]},
                    "opacity":{"v":100,"kf":[]}
                },
                "d":{},
                "fx":[]
            },
            {
                "id":"child","type":"shape","name":"Child","group":"g3d",
                "from":0,"dur":4,"on":true,
                "p":{
                    "position.x":{"v":0,"kf":[]},
                    "position.y":{"v":0,"kf":[]},
                    "scale.x":{"v":100,"kf":[]},
                    "scale.y":{"v":100,"kf":[]},
                    "rotation":{"v":0,"kf":[]},
                    "anchor.x":{"v":0,"kf":[]},
                    "anchor.y":{"v":0,"kf":[]},
                    "opacity":{"v":100,"kf":[]}
                },
                "d":{"kind":"rect","w":160,"h":100,"stroke":0},
                "fx":[]
            }
        ]
    }"#;
    let mut s = unposed(cx, project);
    for id in ["l3d", "g3d", "child"] {
        select_ids(&mut s, cx, &[id]);
        let poses = s.surface.read_with(&s.vcx, |g, _| g.poses());
        assert_eq!(poses.len(), 1, "selected {id}");
        let pose = &poses[0];
        let p = s.rig.kernel.published(PROJECT).unwrap();
        let mut mirror = pm_kernel::QueryMirror::new(&p);
        let plane = mirror
            .queries()
            .plane_matrix(None, id, 0.5, false)
            .unwrap();
        let b = crate::text_host::query(&p, |q| q.bounds(None, id, 0.5))
            .unwrap()
            .unwrap();
        let expected = [
            pm_eval::space3d::project_point(&plane, b.x0, b.y0),
            pm_eval::space3d::project_point(&plane, b.x1, b.y0),
            pm_eval::space3d::project_point(&plane, b.x1, b.y1),
            pm_eval::space3d::project_point(&plane, b.x0, b.y1),
        ];
        for (got, want) in pose.corners.iter().zip(expected) {
            assert!(
                (got[0] - want.0).abs() < 1e-4 && (got[1] - want.1).abs() < 1e-4,
                "{id} corner mismatch: got {got:?}, want {want:?}"
            );
        }
        // Perspective foreshortening makes the tilted box non-rectangular (trapezoid),
        // proving it is not a flat 2D world_matrix projection.
        let left_h = (pose.corners[3][1] - pose.corners[0][1]).hypot(
            pose.corners[3][0] - pose.corners[0][0],
        );
        let right_h = (pose.corners[2][1] - pose.corners[1][1]).hypot(
            pose.corners[2][0] - pose.corners[1][0],
        );
        assert!(
            (left_h - right_h).abs() > 1.0,
            "{id} should show perspective foreshortening: left={left_h}, right={right_h}"
        );
    }
}

#[gpui::test]
fn three_d_group_with_3d_children_keeps_box_at_90_deg_and_drags_children_in_3d(
    cx: &mut TestAppContext,
) {
    let project = r#"{
        "id":"c","name":"Main","w":1000,"h":600,"fps":30,"dur":4,
        "layers":[
            {
                "id":"g3d","type":"group","name":"Cube","threeD":true,
                "from":0,"dur":4,"on":true,
                "p":{
                    "position.x":{"v":500,"kf":[]},
                    "position.y":{"v":300,"kf":[]},
                    "position.z":{"v":200,"kf":[]},
                    "scale.x":{"v":100,"kf":[]},
                    "scale.y":{"v":100,"kf":[]},
                    "scale.z":{"v":100,"kf":[]},
                    "rotation":{"v":0,"kf":[]},
                    "rotation.x":{"v":0,"kf":[]},
                    "rotation.y":{"v":90,"kf":[]},
                    "anchor.x":{"v":500,"kf":[]},
                    "anchor.y":{"v":300,"kf":[]},
                    "anchor.z":{"v":200,"kf":[]},
                    "perspective":{"v":50,"kf":[]},
                    "opacity":{"v":100,"kf":[]}
                },
                "d":{},
                "fx":[]
            },
            {
                "id":"c1","type":"shape","name":"Side","group":"g3d","threeD":true,
                "from":0,"dur":4,"on":true,
                "p":{
                    "position.x":{"v":500,"kf":[]},
                    "position.y":{"v":300,"kf":[]},
                    "position.z":{"v":100,"kf":[]},
                    "scale.x":{"v":100,"kf":[]},
                    "scale.y":{"v":100,"kf":[]},
                    "scale.z":{"v":100,"kf":[]},
                    "rotation":{"v":0,"kf":[]},
                    "rotation.x":{"v":0,"kf":[]},
                    "rotation.y":{"v":-90,"kf":[]},
                    "anchor.x":{"v":0,"kf":[]},
                    "anchor.y":{"v":0,"kf":[]},
                    "anchor.z":{"v":0,"kf":[]},
                    "perspective":{"v":50,"kf":[]},
                    "opacity":{"v":100,"kf":[]}
                },
                "d":{"kind":"rect","w":140,"h":140,"stroke":0},
                "fx":[]
            }
        ]
    }"#;
    let mut s = unposed(cx, project);
    // 1. Even when the 3D group is rotated 90° edge-on, its 3D child facing the
    // camera still gives the group a valid, finite selection box enclosing it.
    select_ids(&mut s, cx, &["g3d"]);
    let poses = s.surface.read_with(&s.vcx, |g, _| g.poses());
    assert_eq!(poses.len(), 1, "edge-on 3D group with 3D child must keep its selection box");
    let w = (poses[0].corners[1][0] - poses[0].corners[0][0]).abs();
    let h = (poses[0].corners[3][1] - poses[0].corners[0][1]).abs();
    assert!(w > 50.0 && h > 50.0, "box should enclose 3D child: {w}x{h}");

    // 2. Selecting the 3D child inside the 90°-rotated group and dragging horizontally
    // on screen moves the child cleanly along its group's Z axis (not stuck/exploding).
    select_ids(&mut s, cx, &["c1"]);
    let child_poses = s.surface.read_with(&s.vcx, |g, _| g.poses());
    assert_eq!(child_poses.len(), 1);
    let drag_from = s.point_of(child_poses[0].anchor);
    s.drag(cx, drag_from, point(px(60.), px(0.)), Modifiers::none());
    let p = s.rig.kernel.published(PROJECT).unwrap();
    let mut mirror = pm_kernel::QueryMirror::new(&p);
    let new_z = mirror
        .queries()
        .evaluate(None, "c1", "position.z", 0.5)
        .unwrap()
        .as_f64()
        .unwrap();
    assert!(
        (new_z - 100.0).abs() > 20.0,
        "dragging 3D child inside 90°-rotated 3D group should move along local Z, got z={new_z}"
    );
}
#[gpui::test]
fn double_clicking_group_in_viewer_focuses_it_and_empty_canvas_exits(cx: &mut TestAppContext) {
    let mut s = stage_on(cx, &grouped());
    select(&s, &[]);
    // Double-click the group in the viewer -> focuses group "g" and selects child "l1".
    click(&mut s, cx, [460., 160.], Modifiers::none(), 1);
    let kernel = s.rig.kernel.clone();
    settle(cx, move |_| {
        kernel.published(PROJECT).unwrap().selection.layers() == ["g".to_string()]
    });
    click(&mut s, cx, [460., 160.], Modifiers::none(), 2);
    let recorder = s.recorder.clone();
    settle(cx, move |_| {
        *recorder.focused_groups.borrow() == [Some("g".to_string())]
    });
    assert_eq!(selected(&s), ["l1"]);

    // Persist focusedGroup = "g" in ui_state as Controller::focus_builtin_group does.
    let state = s.rig.kernel.state();
    let mut ui = state.ui.get(PROJECT).cloned().unwrap_or_default();
    let mut native = pm_model::Map::new();
    native.insert("focusedGroup", pm_model::Value::from("g"));
    let mut tl = pm_model::Map::new();
    tl.insert("nativeModel", pm_model::Value::Object(native));
    ui.timeline = std::sync::Arc::new(pm_model::Value::Object(tl));
    s.rig
        .kernel
        .state_transaction(pm_kernel::state::StateTransaction {
            expected_revision: Some(state.revision),
            ops: vec![pm_kernel::state::StateOp::Ui {
                project: PROJECT.into(),
                next: ui,
            }],
        })
        .wait()
        .unwrap()
        .unwrap();
    s.vcx.run_until_parked();

    // While focused on "g", clicking outside layer "l0" (at [210, 160]) hits nothing,
    // and double-clicking empty canvas exits group focus back to None.
    click(&mut s, cx, [210., 160.], Modifiers::none(), 2);
    let recorder = s.recorder.clone();
    settle(cx, move |_| {
        *recorder.focused_groups.borrow() == [Some("g".to_string()), None]
    });
}
#[path = "drag_latency_viewer_tests.rs"]
mod drag_latency_metrics;
#[path = "agent_glow_drag_tests.rs"]
mod agent_glow_drag;

#[gpui::test]
fn vector_pen_finish_stays_ready_then_escape_returns_to_move(cx: &mut TestAppContext) {
    let mut s = stage(cx);
    s.recorder.tool.set(Some(Tool::Pen));
    for at in [[300., 100.], [400., 100.]] {
        let pos = s.point_of(at);
        s.vcx.simulate_click(pos, Modifiers::none());
        s.refresh(cx);
    }
    let kernel = s.rig.kernel.clone();
    let published = || kernel.published(PROJECT).unwrap().history.entries;
    let entries = published();
    s.surface
        .update(&mut s.vcx, |g, cx| g.finish_pen(false, cx));
    assert!(s.recorder.commands.borrow().is_empty());
    assert_eq!(
        published(),
        entries,
        "finishing an open path has no undo entry"
    );
    s.surface
        .update(&mut s.vcx, |g, cx| g.finish_pen(false, cx));
    assert_eq!(s.recorder.commands.borrow().as_slice(), ["toolSelect"]);
    assert_eq!(published(), entries);
}

#[gpui::test]
fn vector_edit_points_insert_bend_and_cut_use_one_undo_step_each(cx: &mut TestAppContext) {
    let mut s = stage(cx);
    s.recorder.tool.set(Some(Tool::Pen));
    for at in [[300., 100.], [400., 100.], [500., 100.]] {
        let pos = s.point_of(at);
        s.vcx.simulate_click(pos, Modifiers::none());
        s.refresh(cx);
    }
    s.surface.update(&mut s.vcx, |g, cx| g.finish_pen(true, cx));
    assert_eq!(
        s.recorder.commands.borrow().last().map(String::as_str),
        Some("toolEditPoints")
    );
    let mode = |s: &mut Stage, cx: &mut TestAppContext, tool: Tool| {
        s.recorder.tool.set(Some(tool));
        s.refresh(cx);
    };
    let click = |s: &mut Stage, cx: &mut TestAppContext, at| {
        let pos = s.point_of(at);
        s.vcx.simulate_click(pos, Modifiers::none());
        s.refresh(cx);
    };
    let history = |s: &Stage| s.rig.kernel.published(PROJECT).unwrap().history.entries;
    let paths = |s: &Stage| s.surface.read_with(&s.vcx, |g, _| g.pen_paths());
    let before = history(&s);
    mode(&mut s, cx, Tool::EditPoints);
    click(&mut s, cx, [350., 100.]);
    assert_eq!(paths(&s), [4]);
    assert_eq!(history(&s), before + 1);
    mode(&mut s, cx, Tool::Bend);
    let from = s.point_of([375., 100.]);
    s.drag(cx, from, point(px(0.), px(24.)), Modifiers::none());
    assert_eq!(history(&s), before + 2);
    mode(&mut s, cx, Tool::Cut);
    click(&mut s, cx, [400., 100.]);
    assert_eq!(paths(&s), [3, 2]);
    assert_eq!(history(&s), before + 3);
    s.undo(cx);
    assert_eq!(paths(&s), [4]);
}

#[gpui::test]
fn vector_edit_points_key_then_nudge_adds_a_path_key(cx: &mut TestAppContext) {
    use crate::gizmo::PointKey;
    let mut s = stage(cx);
    s.recorder.tool.set(Some(Tool::Pen));
    for at in [[300., 100.], [400., 100.]] {
        let pos = s.point_of(at);
        s.vcx.simulate_click(pos, Modifiers::none());
        s.refresh(cx);
    }
    s.recorder.tool.set(Some(Tool::EditPoints));
    s.refresh(cx);
    let command = |s: &mut Stage, cx: &mut TestAppContext, command| {
        s.surface
            .update(&mut s.vcx, |g, cx| g.point_key(command, cx));
        s.refresh(cx);
    };
    command(&mut s, cx, PointKey::All);
    let key_values = |s: &Stage| {
        let layer = layer_value(&s.rig.kernel, "l0").unwrap();
        let path = layer.get("masks").unwrap().as_array().unwrap()[0]
            .get("path")
            .unwrap();
        path.get("p")
            .unwrap()
            .get("path")
            .unwrap()
            .get("kf")
            .unwrap()
            .as_array()
            .unwrap()
            .clone()
    };
    command(&mut s, cx, PointKey::Key);
    assert_eq!(key_values(&s).len(), 1);
    s.recorder.time.set(Some(0.75));
    s.refresh(cx);
    command(&mut s, cx, PointKey::Nudge([10., 1.]));
    let keys = key_values(&s);
    assert_eq!(keys.len(), 2);
    for index in 0..2 {
        let x = |key: usize| {
            keys[key]
                .get("v")
                .unwrap()
                .get("contours")
                .unwrap()
                .as_array()
                .unwrap()[0]
                .get("points")
                .unwrap()
                .as_array()
                .unwrap()[index]
                .get("x")
                .unwrap()
                .as_f64()
                .unwrap()
        };
        assert_eq!(x(1) - x(0), 10.);
    }
    s.undo(cx);
    assert_eq!(key_values(&s).len(), 1);
}

#[gpui::test]
fn vector_pen_undo_removes_the_last_point_and_keeps_drawing(cx: &mut TestAppContext) {
    use crate::gizmo::PointKey;
    let mut s = stage(cx);
    s.recorder.tool.set(Some(Tool::Pen));
    let click = |s: &mut Stage, cx: &mut TestAppContext, at| {
        let pos = s.point_of(at);
        s.vcx.simulate_click(pos, Modifiers::none());
        s.refresh(cx);
    };
    for at in [[300., 100.], [400., 100.], [500., 100.]] {
        click(&mut s, cx, at);
    }
    s.surface
        .update(&mut s.vcx, |g, cx| g.point_key(PointKey::Undo, cx));
    s.refresh(cx);
    assert_eq!(s.surface.read_with(&s.vcx, |g, _| g.pen_paths()), [2]);
    click(&mut s, cx, [500., 200.]);
    assert_eq!(s.surface.read_with(&s.vcx, |g, _| g.pen_paths()), [3]);
    assert!(s.recorder.commands.borrow().is_empty());
}

#[gpui::test]
fn vector_pen_adds_a_path_without_replacing_a_shape_preset(cx: &mut TestAppContext) {
    let project = project_of("shape").replace(
        r#""d":{"w":100,"h":100}"#,
        r##""d":{"shape":"rect","color":"#b0d0e8","w":100,"h":100}"##,
    );
    let mut s = stage_on(cx, &project);
    s.recorder.tool.set(Some(Tool::Pen));
    let before = s.rig.kernel.published(PROJECT).unwrap().history.entries;
    let pos = s.point_of([330., 100.]);
    s.vcx.simulate_click(pos, Modifiers::none());
    s.refresh(cx);
    assert!(
        s.recorder.reports.borrow().is_empty(),
        "{:?}",
        s.recorder.reports.borrow()
    );
    let paths = s.surface.read_with(&s.vcx, |g, _| g.pen_paths());
    assert_eq!(
        paths,
        [4, 1],
        "the original rectangle and the new path coexist"
    );
    assert_eq!(
        s.rig.kernel.published(PROJECT).unwrap().history.entries,
        before + 1
    );
    s.undo(cx);
    let layer = layer_value(&s.rig.kernel, "l0").unwrap();
    assert!(
        layer
            .get("d")
            .unwrap()
            .get("paths")
            .is_none_or(|paths| paths.as_array().unwrap().is_empty())
    );
}

#[gpui::test]
fn vector_edit_points_opens_the_outline_of_a_shape_preset(cx: &mut TestAppContext) {
    let project = project_of("shape").replace(
        r#""d":{"w":100,"h":100}"#,
        r##""d":{"shape":"ellipse","color":"#b0d0e8","w":100,"h":100}"##,
    );
    let mut s = stage_on(cx, &project);
    s.recorder.tool.set(Some(Tool::EditPoints));
    s.refresh(cx);
    assert!(
        s.recorder.reports.borrow().is_empty(),
        "{:?}",
        s.recorder.reports.borrow()
    );
    let exposed = s.surface.read_with(&s.vcx, |g, _| g.pen_paths());
    assert!(matches!(exposed.as_slice(), [count] if *count >= 4));
    let layer = layer_value(&s.rig.kernel, "l0").unwrap();
    let path = layer
        .get("d")
        .unwrap()
        .get("paths")
        .unwrap()
        .as_array()
        .unwrap()
        .first()
        .unwrap();
    assert!(pen_geometry(path).is_some_and(closed_somewhere));
    let points = pen_points(path).unwrap();
    let first = points.first().unwrap();
    let last = points.last().unwrap();
    assert_ne!(
        (first.get("x"), first.get("y")),
        (last.get("x"), last.get("y"))
    );
    s.undo(cx);
    assert_eq!(
        s.recorder.commands.borrow().last().map(String::as_str),
        Some("toolSelect")
    );
    let restored = layer_value(&s.rig.kernel, "l0").unwrap();
    assert!(
        restored
            .get("d")
            .unwrap()
            .get("paths")
            .is_none_or(|value| value.as_array().unwrap().is_empty())
    );
}

#[gpui::test]
fn vector_pen_continues_from_the_first_end_of_an_open_path(cx: &mut TestAppContext) {
    let mut s = stage(cx);
    s.recorder.tool.set(Some(Tool::Pen));
    let click = |s: &mut Stage, cx: &mut TestAppContext, at| {
        let pos = s.point_of(at);
        s.vcx.simulate_click(pos, Modifiers::none());
        s.refresh(cx);
    };
    click(&mut s, cx, [300., 100.]);
    click(&mut s, cx, [400., 100.]);
    s.surface
        .update(&mut s.vcx, |g, cx| g.finish_pen(false, cx));
    let entries = s.rig.kernel.published(PROJECT).unwrap().history.entries;
    click(&mut s, cx, [300., 100.]);
    assert_eq!(
        s.rig.kernel.published(PROJECT).unwrap().history.entries,
        entries
    );
    click(&mut s, cx, [250., 100.]);
    let layer = layer_value(&s.rig.kernel, "l0").unwrap();
    let path = layer.get("masks").unwrap().as_array().unwrap()[0]
        .get("path")
        .unwrap();
    let x: Vec<_> = pen_points(path)
        .unwrap()
        .iter()
        .map(|p| p.get("x").unwrap().as_f64().unwrap())
        .collect();
    assert_eq!(x, [50., 100., 200.]);
    assert_eq!(
        s.rig.kernel.published(PROJECT).unwrap().history.entries,
        entries + 1
    );
}

#[gpui::test]
fn vector_edit_points_marquee_publishes_selection_and_empty_click_exits(cx: &mut TestAppContext) {
    let mut s = stage(cx);
    s.recorder.tool.set(Some(Tool::Pen));
    for at in [[300., 100.], [400., 140.], [515., 235.]] {
        let pos = s.point_of(at);
        s.vcx.simulate_click(pos, Modifiers::none());
        s.refresh(cx);
    }
    s.recorder.tool.set(Some(Tool::EditPoints));
    s.refresh(cx);
    let origin = s.point_of([275., 85.]);
    s.drag(cx, origin, point(px(155.), px(85.)), Modifiers::none());
    let fact = s.surface.read_with(&s.vcx, |g, _| g.vector_facts(true).0);
    assert_eq!(fact["layer"], "l0");
    assert_eq!(fact["points"].as_array().unwrap().len(), 2);
    assert_eq!(
        fact["matrix"],
        serde_json::json!([1., 0., 0., 1., 200., 150.])
    );
    let pos = s.point_of([300., 100.]);
    let shift = Modifiers {
        shift: true,
        ..Modifiers::none()
    };
    s.vcx.simulate_click(pos, shift);
    s.refresh(cx);
    let fact = s.surface.read_with(&s.vcx, |g, _| g.vector_facts(true).0);
    assert_eq!(fact["points"].as_array().unwrap().len(), 1);
    let pos = s.point_of([60., 40.]);
    s.vcx.simulate_click(pos, Modifiers::none());
    s.refresh(cx);
    assert_eq!(
        s.recorder.commands.borrow().last().map(String::as_str),
        Some("toolSelect")
    );
}

/// Submits the card's words and waits for the thread they make.
fn comment(s: &mut Stage, cx: &mut TestAppContext, text: &str, threads: usize) {
    s.comments.update(&mut s.vcx, |c, cx| c.submit(text, cx));
    let comments = s.comments.clone();
    settle(cx, move |cx| {
        comments.read_with(cx, |c, _| c.idle() && c.threads().len() == threads)
    });
    s.vcx.run_until_parked();
}
#[gpui::test]
fn the_comment_tool_marks_an_area_or_a_point_and_its_pin_opens_the_thread(cx: &mut TestAppContext) {
    let mut s = stage_on(cx, &project_of("solid"));
    let before = s.pose().corners;
    s.recorder.tool.set(Some(Tool::Comment));
    // An area over the square: pinned to it. Nothing under the tool moves.
    let from = s.point_of([before[0][0] + 10., before[0][1] + 10.]);
    s.drag(cx, from, point(px(60.), px(40.)), Modifiers::none());
    assert!(s.comments.read_with(&s.vcx, |c, _| c.drafting()));
    assert!(pm_shell::typing::expecting(), "letters typed at once are the comment's");
    assert_eq!(s.pose().corners, before);
    comment(&mut s, cx, "Make this bigger", 1);
    let first = s.comments.read_with(&s.vcx, |c, _| c.threads()[0].clone());
    assert_eq!(first.area, [before[0][0] + 10., before[0][1] + 10., 60., 40.]);
    assert_eq!(first.layer.as_deref(), Some("l0"));
    assert_eq!(first.messages[0].text, "Make this bigger");
    assert!(!first.resolved && !first.messages[0].agent);
    // The square moves, and the pin with it.
    s.recorder.tool.set(Some(Tool::Select));
    let center = s.point_of([(before[0][0] + before[2][0]) / 2., (before[0][1] + before[2][1]) / 2.]);
    s.drag(cx, center + point(px(20.), px(20.)), point(px(30.), px(0.)), Modifiers::secondary_key());
    let moved = s.pose().corners[0][0] - before[0][0];
    assert!(moved > 1., "{moved}");
    s.comments.update(&mut s.vcx, |c, cx| c.refresh(cx));
    let comments = s.comments.clone();
    settle(cx, move |cx| comments.read_with(cx, |c, _| c.idle()));
    let follows = s.comments.read_with(&s.vcx, |c, _| c.threads()[0].area);
    assert!((follows[0] - first.area[0] - moved).abs() < 1e-6, "{follows:?} by {moved}");
    // A click on empty canvas marks a point there.
    s.recorder.tool.set(Some(Tool::Comment));
    s.recorder.time.set(Some(3.));
    click(&mut s, cx, [600., 340.], Modifiers::none(), 1);
    comment(&mut s, cx, "Add a caption", 2);
    let second = s.comments.read_with(&s.vcx, |c, _| c.threads()[1].clone());
    assert_eq!((second.area, second.time, second.layer.as_deref()), ([600., 340., 0., 0.], 3., None));
    // The first one's pin goes back to its moment and opens it.
    s.vcx.run_until_parked();
    let id: &'static str = Box::leak(format!("comment.pin.{}", first.id).into_boxed_str());
    let pin = bounds(&mut s.vcx, id).center();
    s.vcx.simulate_click(pin, Modifiers::none());
    let comments = s.comments.clone();
    settle(cx, move |cx| comments.read_with(cx, |c, _| c.idle()));
    assert_eq!(s.comments.read_with(&s.vcx, |c, _| c.opened().map(str::to_owned)), Some(first.id.clone()));
    assert_eq!(s.recorder.seeks.borrow().last(), Some(&first.time));
    // Answered there, then resolved: its pin goes, the thread stays.
    s.comments.update(&mut s.vcx, |c, cx| c.submit("130% is enough", cx));
    let comments = s.comments.clone();
    settle(cx, move |cx| comments.read_with(cx, |c, _| c.threads()[0].messages.len() == 2));
    s.comments.update(&mut s.vcx, |c, cx| c.resolve(first.id.clone(), true, cx));
    let comments = s.comments.clone();
    settle(cx, move |cx| comments.read_with(cx, |c, _| c.idle() && c.threads()[0].resolved));
    s.vcx.run_until_parked();
    assert!(s.vcx.debug_bounds(id).is_none());
    s.undo(cx);
    s.comments.update(&mut s.vcx, |c, cx| c.refresh(cx));
    let comments = s.comments.clone();
    settle(cx, move |cx| comments.read_with(cx, |c, _| c.idle() && !c.threads()[0].resolved));
}
#[gpui::test]
fn ask_agent_targets_only_the_open_comment_and_keeps_the_tool(cx: &mut TestAppContext) {
    let mut s = stage(cx);
    let _kept = drop_comment(&mut s, cx);
    assert!(s.vcx.debug_bounds("comment.agent").is_none());
    comment(&mut s, cx, "First request", 1);
    click(&mut s, cx, [100., 100.], Modifiers::none(), 1);
    comment(&mut s, cx, "Second request", 2);
    let threads = s.comments.read_with(&s.vcx, |c, _| c.threads().to_vec());
    let pin = bounds(&mut s.vcx, &format!("comment.pin.{}", threads[1].id)).center();
    s.vcx.simulate_click(pin, Modifiers::none());
    s.vcx.run_until_parked();
    let ask = bounds(&mut s.vcx, "comment.agent").center();
    s.vcx.simulate_click(ask, Modifiers::none());
    s.vcx.run_until_parked();
    let requests = s.recorder.agent_requests.borrow();
    assert_eq!(requests.len(), 1);
    assert!(requests[0].contains(&format!("pm.comments.get({:?})", threads[1].id)));
    assert!(!requests[0].contains(&threads[0].id));
    assert!(s.comments.read_with(&s.vcx, |c, _| !c.engaged() && c.threads() == threads));
    assert_eq!(s.recorder.tool.get(), Some(Tool::Comment));
    assert!(s.recorder.commands.borrow().is_empty());
    drop(requests);

    let id = threads[1].id.clone();
    s.comments.update(&mut s.vcx, |c, cx| c.resolve(id.clone(), true, cx));
    let comments = s.comments.clone();
    settle(cx, move |cx| comments.read_with(cx, |c, _| c.idle() && c.threads()[1].resolved));
    s.comments.update(&mut s.vcx, |c, cx| c.show(id, cx));
    s.vcx.run_until_parked();
    assert!(s.vcx.debug_bounds("comment.card").is_some());
    assert!(s.vcx.debug_bounds("comment.agent").is_none());
}
#[gpui::test]
fn comment_popup_groups_reply_controls_and_reopens_a_resolved_thread(cx: &mut TestAppContext) {
    let mut s = stage(cx);
    let _kept = drop_comment(&mut s, cx);
    comment(&mut s, cx, "Move the title", 1);
    let id = s.comments.read_with(&s.vcx, |c, _| c.threads()[0].id.clone());
    s.comments.update(&mut s.vcx, |c, cx| c.show(id.clone(), cx));
    s.vcx.run_until_parked();
    let pin = bounds(&mut s.vcx, &format!("comment.pin.{id}"));
    let card = bounds(&mut s.vcx, "comment.card");
    assert!(pin.right() < card.left() || pin.left() > card.right());
    let reply = bounds(&mut s.vcx, "comment.reply");
    for control in ["comment.attach", "comment.send"] {
        let button = bounds(&mut s.vcx, control);
        assert!(reply.contains(&button.center()));
    }
    assert!(bounds(&mut s.vcx, "comment.agent").bottom() < reply.top());

    let more = bounds(&mut s.vcx, "comment.more").center();
    s.vcx.simulate_click(more, Modifiers::none());
    s.vcx.run_until_parked();
    assert_eq!(crate::v4_native::last_menu(), [("Delete Comment".to_owned(), false)]);
    assert_eq!(s.comments.read_with(&s.vcx, |c, _| c.threads().len()), 1);

    let resolve = bounds(&mut s.vcx, "comment.resolve").center();
    s.vcx.simulate_click(resolve, Modifiers::none());
    let comments = s.comments.clone();
    settle(cx, move |cx| comments.read_with(cx, |c, _| c.idle() && c.threads()[0].resolved));
    s.comments.update(&mut s.vcx, |c, cx| c.show(id, cx));
    s.vcx.run_until_parked();
    assert!(s.vcx.debug_bounds("comment.reply").is_none());
    assert!(s.vcx.debug_bounds("comment.agent").is_none());
    let reopen = bounds(&mut s.vcx, "comment.reopen").center();
    s.vcx.simulate_click(reopen, Modifiers::none());
    let comments = s.comments.clone();
    settle(cx, move |cx| comments.read_with(cx, |c, _| c.idle() && !c.threads()[0].resolved));
    s.vcx.run_until_parked();
    assert!(s.vcx.debug_bounds("comment.reply").is_some());
    assert!(s.vcx.debug_bounds("comment.agent").is_some());
}
#[gpui::test]
fn a_canceled_or_empty_comment_writes_nothing(cx: &mut TestAppContext) {
    let mut s = stage(cx);
    s.recorder.tool.set(Some(Tool::Comment));
    let revision = |s: &Stage| s.rig.kernel.published(PROJECT).unwrap().revision();
    let before = revision(&s);
    click(&mut s, cx, [20., 20.], Modifiers::none(), 1);
    assert!(s.comments.read_with(&s.vcx, |c, _| c.drafting()));
    s.comments.update(&mut s.vcx, |c, cx| c.submit("   ", cx));
    assert!(s.comments.update(&mut s.vcx, |c, cx| c.close(cx)));
    assert!(!s.comments.read_with(&s.vcx, |c, _| c.drafting()));
    s.vcx.run_until_parked();
    assert_eq!(revision(&s), before);
}
/// A comment on the interface belongs to the control clicked, follows its
/// panel, carries a picture of the window, and is none of the picture's.
#[gpui::test]
fn a_comment_on_the_interface_follows_its_panel(cx: &mut TestAppContext) {
    let mut s = stage(cx);
    let kept = tempfile::tempdir().unwrap();
    *s.recorder.folder.borrow_mut() = Some(kept.path().to_owned());
    s.recorder.tool.set(Some(Tool::Comment));
    let (kernel, host) = (s.rig.kernel.clone(), Rc::new(Recording(s.recorder.clone())));
    let over = cx.new(|_| CommentsSurface::new(kernel, PROJECT.into(), tokens(), host).over_interface());
    struct Root(Entity<CommentsSurface>);
    impl gpui::Render for Root {
        fn render(&mut self, _: &mut gpui::Window, _: &mut gpui::Context<Self>) -> impl gpui::IntoElement {
            use gpui::{ParentElement as _, Styled as _};
            gpui::div().size_full().child(self.0.clone())
        }
    }
    let shown = over.clone();
    let (_, vcx) = cx.add_window_view(move |_, _| Root(shown));
    vcx.run_until_parked();
    assert!(over.read_with(vcx, |c, _| c.lets_through()), "the window works as ever");
    over.update(vcx, |c, cx| c.begin_at([130., 345., 0., 0.], None, cx));
    vcx.run_until_parked();
    assert!(over.read_with(vcx, |c, _| c.drafting() && c.engaged() && !c.lets_through()));
    over.update(vcx, |c, cx| c.submit("Make this blue", cx));
    let mine = over.clone();
    settle(vcx, move |cx| mine.read_with(cx, |c, _| c.idle() && c.threads().len() == 1));
    let thread = over.read_with(vcx, |c, _| c.threads()[0].clone());
    let place = thread.place.clone().unwrap();
    assert_eq!((place.panel.as_str(), place.control_name.as_deref()), ("timeline", Some("Add Keyframe")));
    assert_eq!(thread.area, [20., 40., 40., 20.]);
    assert_eq!(thread.messages[0].files.len(), 1, "the window as it was: {:?}", thread.messages[0].files);
    assert!(std::path::Path::new(&thread.messages[0].files[0].path).is_file());
    // Its pin is where the panel is now.
    s.recorder.panel_shift.set(50.);
    over.update(vcx, |_, cx| cx.notify());
    vcx.run_until_parked();
    assert_eq!(over.read_with(vcx, |c, cx| c.pin_at([175., 320.], cx)), Some(thread.id.clone()));
    assert_eq!(over.read_with(vcx, |c, cx| c.pin_at([125., 320.], cx)), None);
    // Asked for by name it opens with any tool, and the playhead stays.
    s.recorder.tool.set(Some(Tool::Select));
    over.update(vcx, |c, cx| c.show(thread.id.clone(), cx));
    vcx.run_until_parked();
    assert!(over.read_with(vcx, |c, _| c.opened() == Some(thread.id.as_str()) && c.engaged()));
    assert!(s.recorder.seeks.borrow().is_empty());
    let ask = bounds(vcx, "comment.agent").center();
    vcx.simulate_click(ask, Modifiers::none());
    vcx.run_until_parked();
    assert!(s.recorder.agent_requests.borrow()[0].contains(&thread.id));
    assert!(over.read_with(vcx, |c, _| c.lets_through()));
    // The picture has no such comment.
    s.comments.update(&mut s.vcx, |c, cx| c.refresh(cx));
    let comments = s.comments.clone();
    settle(cx, move |cx| comments.read_with(cx, |c, _| c.idle()));
    assert!(s.comments.read_with(&s.vcx, |c, _| c.threads().is_empty()));
}
/// The marked area shows while it is dragged out and stays while the comment
/// is written.
#[gpui::test]
fn a_comments_area_shows_as_it_is_dragged_and_while_it_is_written(cx: &mut TestAppContext) {
    let mut s = stage(cx);
    s.recorder.tool.set(Some(Tool::Comment));
    let (from, by) = (s.point_of([100., 100.]), point(px(80.), px(50.)));
    s.vcx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
    s.vcx.simulate_mouse_move(from + point(px(20.), px(20.)), MouseButton::Left, Modifiers::none());
    s.vcx.simulate_mouse_move(from + by, MouseButton::Left, Modifiers::none());
    s.vcx.run_until_parked();
    let dragged = bounds(&mut s.vcx, "comment.area");
    assert_eq!((dragged.origin, dragged.size), (from, size(px(80.), px(50.))));
    s.vcx.simulate_mouse_up(from + by, MouseButton::Left, Modifiers::none());
    s.vcx.run_until_parked();
    assert!(s.comments.read_with(&s.vcx, |c, _| c.drafting()));
    assert_eq!(bounds(&mut s.vcx, "comment.area"), dragged);
}
/// An empty comment goes with a click away or with its tool; one with
/// something in it stays.
#[gpui::test]
fn an_empty_comment_closes_with_a_click_away_or_its_tool(cx: &mut TestAppContext) {
    let mut s = stage(cx);
    let drafting = |s: &Stage| s.comments.read_with(&s.vcx, |c, _| c.drafting());
    let _kept = drop_comment(&mut s, cx);
    click(&mut s, cx, [60., 300.], Modifiers::none(), 1);
    s.vcx.run_until_parked();
    assert!(!drafting(&s), "a click away");
    let _kept = drop_comment(&mut s, cx);
    assert!(drafting(&s));
    s.recorder.tool.set(Some(Tool::Select));
    s.comments.update(&mut s.vcx, |c, cx| c.tool_changed(cx));
    assert!(!drafting(&s), "another tool");
    let _kept = drop_comment(&mut s, cx);
    let from = s.point_of([100., 100.]);
    s.drag(cx, from, point(px(80.), px(0.)), Modifiers::none());
    click(&mut s, cx, [60., 300.], Modifiers::none(), 1);
    s.comments.update(&mut s.vcx, |c, cx| c.tool_changed(cx));
    assert!(drafting(&s), "drawn on, it stays");
}
/// Drops a comment at `[300, 200]` with somewhere to keep its files.
fn drop_comment(s: &mut Stage, cx: &mut TestAppContext) -> tempfile::TempDir {
    let kept = tempfile::tempdir().unwrap();
    *s.recorder.folder.borrow_mut() = Some(kept.path().to_owned());
    s.recorder.tool.set(Some(Tool::Comment));
    click(s, cx, [300., 200.], Modifiers::none(), 1);
    s.vcx.run_until_parked();
    kept
}
fn folders(kept: &tempfile::TempDir) -> usize {
    std::fs::read_dir(kept.path()).unwrap().count()
}
#[gpui::test]
fn a_drawn_comment_keeps_its_frame_and_files_on_the_thread(cx: &mut TestAppContext) {
    let mut s = stage(cx);
    let kept = drop_comment(&mut s, cx);
    // Nothing yet to say: nothing is written.
    s.comments.update(&mut s.vcx, |c, cx| c.submit("  ", cx));
    assert!(s.comments.read_with(&s.vcx, |c, _| c.drafting()));
    // A drag on the picture draws; a click there loses nothing.
    let from = s.point_of([100., 100.]);
    s.drag(cx, from, point(px(80.), px(0.)), Modifiers::none());
    s.vcx.run_until_parked();
    click(&mut s, cx, [60., 300.], Modifiers::none(), 1);
    s.vcx.run_until_parked();
    let notes = kept.path().join("notes.txt");
    std::fs::write(&notes, "Match the brand red").unwrap();
    s.comments.update(&mut s.vcx, |c, cx| c.attach(vec![notes], cx));
    settle(cx, |_| true);
    s.vcx.run_until_parked();
    comment(&mut s, cx, "", 1);
    let thread = s.comments.read_with(&s.vcx, |c, _| c.threads()[0].clone());
    assert_eq!(thread.area, [300., 200., 0., 0.]);
    assert_eq!(thread.messages[0].text, "See my drawing.");
    assert_eq!(thread.ink.len(), 1);
    let (first, last) = (thread.ink[0][0], *thread.ink[0].last().unwrap());
    assert_eq!((first, last), ([100., 100.], [180., 100.]));
    let names: Vec<_> = thread.messages[0].files.iter().map(|f| f.name.as_str()).collect();
    assert_eq!(names, ["Annotated frame.png", "notes.txt"]);
    assert!(thread.messages[0].files.iter().all(|f| std::path::Path::new(&f.path).is_file()));
    // The line is in the frame, at the frame's own size.
    let frame = image::open(&thread.messages[0].files[0].path).unwrap().into_rgba8();
    assert_eq!(frame.dimensions(), (320, 180));
    let red = frame.get_pixel(70, 50).0;
    assert!(red[0] > 200 && red[2] < 120, "{red:?}");
    assert_eq!(s.recorder.posted.get(), 1);
}
#[cfg(target_os = "macos")]
#[gpui::test]
fn pasted_images_and_files_stay_with_the_comment(cx: &mut TestAppContext) {
    use crate::platform::AttachmentPaste;
    use objc2_app_kit::{NSPasteboard, NSPasteboardTypePNG};
    use objc2_foundation::{NSData, NSString};

    let mut s = stage(cx);
    let kept = drop_comment(&mut s, cx);
    let tx = s.comments.update(&mut s.vcx, |c, cx| c.paste_queue(cx).unwrap());
    let board = NSPasteboard::pasteboardWithName(&NSString::from_str("com.powermove.tests.paste.comment"));
    board.clearContents();
    let png = crate::comment_attach::encode_png(2, 2, &[255; 16]).unwrap();
    board.setData_forType(Some(&NSData::with_bytes(&png)), unsafe { NSPasteboardTypePNG });
    for _ in 0..2 {
        tx.try_send(AttachmentPaste::Image {
            board: board.name().to_string(),
            change_count: board.changeCount(),
        }).unwrap();
    }
    let notes = kept.path().join("notes.txt");
    std::fs::write(&notes, "Notes").unwrap();
    tx.try_send(AttachmentPaste::Files(vec![notes.clone()])).unwrap();
    drop(tx);
    s.vcx.run_until_parked();
    board.clearContents();
    std::fs::remove_file(notes).unwrap();
    comment(&mut s, cx, "", 1);
    let thread = s.comments.read_with(&s.vcx, |c, _| c.threads()[0].clone());
    assert_eq!(thread.messages[0].text, "See the attached files.");
    let names: Vec<_> = thread.messages[0].files.iter().map(|f| f.name.as_str()).collect();
    assert_eq!(names, ["Pasted image.png", "Pasted image 2.png", "notes.txt"]);
    for file in &thread.messages[0].files[..2] {
        assert_eq!(file.mime, "image/png");
        assert_eq!(std::fs::read(&file.path).unwrap(), png);
    }
    assert_eq!(std::fs::read_to_string(&thread.messages[0].files[2].path).unwrap(), "Notes");
    assert_eq!(folders(&kept), 1);
    assert_eq!(s.recorder.posted.get(), 1);
}

#[cfg(target_os = "macos")]
#[gpui::test]
fn reply_attachments_stay_with_their_message_across_retry_and_discard(cx: &mut TestAppContext) {
    use crate::platform::AttachmentPaste;
    use objc2_app_kit::{NSPasteboard, NSPasteboardTypePNG};
    use objc2_foundation::{NSData, NSString};

    let two = project().replace(
        r#""comps":{}"#,
        r##""comps":{"c2":{"id":"c2","name":"Inner","w":640,"h":360,"fps":30,"dur":2,"bg":"#000000","layers":[]}}"##,
    );
    let mut s = stage_on(cx, &two);
    let kept = drop_comment(&mut s, cx);
    let original = tempfile::tempdir().unwrap();
    let notes = original.path().join("notes.txt");
    std::fs::write(&notes, "Original").unwrap();
    s.comments.update(&mut s.vcx, |c, cx| c.attach(vec![notes.clone()], cx));
    s.vcx.run_until_parked();
    // A second pin or click cannot displace the draft while a send is pending.
    let too_long = "x".repeat(pm_kernel::commands::comments::MESSAGE_MAX + 1);
    s.comments.update(&mut s.vcx, |c, cx| {
        c.submit(&too_long, cx);
        c.show("other".into(), cx);
        c.begin([0.; 4], cx);
        assert!(c.opened().is_none() && !c.drafting());
    });
    let comments = s.comments.clone();
    settle(cx, move |cx| comments.read_with(cx, |c, _| c.idle() && c.drafting()));
    comment(&mut s, cx, "Opening comment", 1);
    let id = s.comments.read_with(&s.vcx, |c, _| c.threads()[0].id.clone());
    s.comments.update(&mut s.vcx, |c, cx| c.show(id, cx));
    s.vcx.run_until_parked();
    assert!(s.vcx.debug_bounds("comment.attach").is_some());

    let tx = s.comments.update(&mut s.vcx, |c, cx| c.paste_queue(cx).unwrap());
    let board = NSPasteboard::pasteboardWithName(&NSString::from_str("com.powermove.tests.paste.reply"));
    board.clearContents();
    let png = crate::comment_attach::encode_png(2, 2, &[255; 16]).unwrap();
    board.setData_forType(Some(&NSData::with_bytes(&png)), unsafe { NSPasteboardTypePNG });
    tx.try_send(AttachmentPaste::Image {
        board: board.name().to_string(),
        change_count: board.changeCount(),
    }).unwrap();
    std::fs::write(&notes, "First reply").unwrap();
    tx.try_send(AttachmentPaste::Files(vec![notes.clone()])).unwrap();
    s.vcx.run_until_parked();
    board.clearContents();
    assert!(s.comments.read_with(&s.vcx, |c, cx| c.writing(cx)));
    let ask = bounds(&mut s.vcx, "comment.agent").center();
    s.vcx.simulate_click(ask, Modifiers::none());
    s.vcx.run_until_parked();
    assert!(s.recorder.agent_requests.borrow().is_empty());
    assert!(s.comments.read_with(&s.vcx, |c, cx| c.opened().is_some() && c.writing(cx)));

    // Switching compositions parks the reply until its thread is visible again.
    for comp_id in ["c2", "c"] {
        let document = s.rig.kernel.published(PROJECT).unwrap().snapshot.doc_id;
        let open = Call::OpenComposition { comp_id: comp_id.into(), document };
        s.rig.kernel.call(PROJECT, Request::new(Caller::native(), open)).wait().unwrap().unwrap();
        s.comments.update(&mut s.vcx, |c, cx| c.refresh(cx));
        let comments = s.comments.clone();
        settle(cx, move |cx| comments.read_with(cx, |c, _| c.idle() && c.threads().is_empty() == (comp_id == "c2")));
        assert!(s.comments.read_with(&s.vcx, |c, cx| c.writing(cx)));
    }

    // A rejected send keeps both copies available for the retry.
    s.comments.update(&mut s.vcx, |c, cx| c.submit(&too_long, cx));
    let comments = s.comments.clone();
    settle(cx, move |cx| comments.read_with(cx, |c, _| c.idle()));
    assert_eq!(s.comments.read_with(&s.vcx, |c, _| c.threads()[0].messages.len()), 1);
    s.comments.update(&mut s.vcx, |c, cx| c.submit("", cx));
    let comments = s.comments.clone();
    settle(cx, move |cx| comments.read_with(cx, |c, _| c.idle() && c.threads()[0].messages.len() == 2));

    // A delayed paste from the previous message must not reach this one.
    tx.try_send(AttachmentPaste::Files(vec![notes.clone()])).unwrap();
    s.vcx.run_until_parked();
    assert!(!s.comments.read_with(&s.vcx, |c, cx| c.writing(cx)));
    std::fs::write(&notes, "Second reply").unwrap();
    s.recorder.chosen.borrow_mut().push(notes.clone());
    let clip = bounds(&mut s.vcx, "comment.attach").center();
    s.vcx.simulate_click(clip, Modifiers::none());
    s.vcx.run_until_parked();
    s.comments.update(&mut s.vcx, |c, cx| c.submit("Updated notes", cx));
    let comments = s.comments.clone();
    settle(cx, move |cx| comments.read_with(cx, |c, _| c.idle() && c.threads()[0].messages.len() == 3));

    s.comments.update(&mut s.vcx, |c, cx| c.attach(vec![notes.clone()], cx));
    s.vcx.run_until_parked();
    assert_eq!(folders(&kept), 4);
    let remove = bounds(&mut s.vcx, "comment.remove.0").center();
    s.vcx.simulate_click(remove, Modifiers::none());
    s.vcx.run_until_parked();
    assert!(!s.comments.read_with(&s.vcx, |c, cx| c.writing(cx)));
    assert!(notes.is_file());
    s.comments.update(&mut s.vcx, |c, cx| c.attach(vec![notes.clone()], cx));
    s.vcx.run_until_parked();
    s.comments.update(&mut s.vcx, |c, cx| c.close(cx));
    s.vcx.run_until_parked();
    assert_eq!(folders(&kept), 3);
    assert!(notes.is_file());
    let messages = s.comments.read_with(&s.vcx, |c, _| c.threads()[0].messages.clone());
    assert_eq!(std::fs::read_to_string(&messages[0].files[0].path).unwrap(), "Original");
    assert_eq!(messages[1].text, "See the attached files.");
    assert_eq!(messages[1].files.len(), 2);
    assert_eq!(std::fs::read(&messages[1].files[0].path).unwrap(), png);
    assert_eq!(std::fs::read_to_string(&messages[1].files[1].path).unwrap(), "First reply");
    assert_eq!(messages[2].files.len(), 1);
    assert_eq!(std::fs::read_to_string(&messages[2].files[0].path).unwrap(), "Second reply");
}

/// Another composition opened while a comment is written: its card waits with
/// the first one, and it is posted there.
#[gpui::test]
fn a_comment_stays_with_the_composition_it_was_started_in(cx: &mut TestAppContext) {
    let two = project().replace(
        r#""comps":{}"#,
        r##""comps":{"c2":{"id":"c2","name":"Inner","w":640,"h":360,"fps":30,"dur":2,"bg":"#000000","layers":[]}}"##,
    );
    let mut s = stage_on(cx, &two);
    let first = s.rig.kernel.published(PROJECT).unwrap().snapshot.open_comp();
    let _kept = drop_comment(&mut s, cx);
    assert!(s.vcx.debug_bounds("comment.card").is_some());
    let document = s.rig.kernel.published(PROJECT).unwrap().snapshot.doc_id;
    let open = Call::OpenComposition { comp_id: "c2".into(), document };
    s.rig.kernel.call(PROJECT, Request::new(Caller::native(), open)).wait().unwrap().unwrap();
    assert_ne!(s.rig.kernel.published(PROJECT).unwrap().snapshot.open_comp(), first);
    s.comments.update(&mut s.vcx, |_, cx| cx.notify());
    s.vcx.run_until_parked();
    assert!(s.vcx.debug_bounds("comment.card").is_none(), "not over the other composition");
    // Posted as the other one opened.
    s.comments.update(&mut s.vcx, |c, cx| c.submit("Too dark", cx));
    // Written off the main thread.
    let kernel = s.rig.kernel.clone();
    settle(cx, move |_| {
        kernel.published(PROJECT).unwrap().snapshot.root().unwrap().get("comments").is_some()
    });
    let published = s.rig.kernel.published(PROJECT).unwrap();
    let threads = published.snapshot.root().unwrap().get("comments").unwrap().to_value();
    let comp = threads.as_array().unwrap()[0].get("comp").and_then(|c| c.as_str().map(str::to_owned));
    assert_eq!(comp, first);
}
#[gpui::test]
fn a_comment_given_up_leaves_no_files(cx: &mut TestAppContext) {
    let mut s = stage(cx);
    let kept = drop_comment(&mut s, cx);
    let logo = tempfile::tempdir().unwrap();
    let path = logo.path().join("logo.png");
    std::fs::write(&path, b"png").unwrap();
    s.comments.update(&mut s.vcx, |c, cx| c.attach(vec![path.clone()], cx));
    settle(cx, |_| true);
    s.vcx.run_until_parked();
    assert_eq!(folders(&kept), 1);
    // Escape asks first; here there is nobody to ask, which is a yes.
    assert!(s.comments.update(&mut s.vcx, |c, cx| c.close(cx)));
    s.vcx.run_until_parked();
    assert!(!s.comments.read_with(&s.vcx, |c, _| c.drafting()));
    assert_eq!(folders(&kept), 0);
    assert!(path.is_file(), "the person's own file stays");
    assert_eq!(s.recorder.posted.get(), 0);
}
/// The whole recording without a microphone or a window: a drawn camera and
/// a silent voice.
#[gpui::test]
fn a_recording_over_the_viewer_goes_with_its_comment(cx: &mut TestAppContext) {
    use crate::comment_recording::{Recorder as Take, Shot};
    let Some((ffmpeg, _)) = crate::pro_media::ffmpeg() else {
        eprintln!("no FFmpeg here: skipped");
        return;
    };
    let mut s = stage(cx);
    let _kept = drop_comment(&mut s, cx);
    let parts = tempfile::tempdir().unwrap();
    crate::comment_recording::test_voice(&ffmpeg, parts.path());
    let area = pm_shell::window_capture::Area { x: 0., y: 0., w: 320., h: 180. };
    let take = Take::test_film(ffmpeg, Shot { window: 0, area }, parts, |s| {
        Some(image::RgbaImage::from_pixel(s.area.w as u32, s.area.h as u32, image::Rgba([9, 90, 200, 255])))
    })
    .unwrap();
    s.comments.update(&mut s.vcx, |c, cx| c.roll(take, None, cx));
    s.vcx.run_until_parked();
    // A click plays; a drag draws in the recording, not on the comment.
    click(&mut s, cx, [200., 200.], Modifiers::none(), 1);
    assert_eq!(s.recorder.commands.borrow().last().map(String::as_str), Some("play"));
    let from = s.point_of([100., 100.]);
    s.drag(cx, from, point(px(60.), px(0.)), Modifiers::none());
    s.vcx.run_until_parked();
    let drawn = |s: &Stage| s.comments.read_with(&s.vcx, |c, _| c.recording().map(|r| r.2));
    assert_eq!(drawn(&s), Some(true));
    // The playhead moves on: the drawing goes.
    s.recorder.time.set(Some(2.));
    std::thread::sleep(std::time::Duration::from_millis(400));
    cx.background_executor.advance_clock(std::time::Duration::from_millis(70));
    s.vcx.run_until_parked();
    assert_eq!(drawn(&s), Some(false));
    // Escape ends it and keeps it.
    assert!(s.comments.update(&mut s.vcx, |c, cx| c.close(cx)));
    s.vcx.run_until_parked();
    assert_eq!(drawn(&s), None);
    assert_eq!(s.recorder.seeks.borrow().last(), Some(&0.5), "back to the comment's moment");
    s.recorder.time.set(Some(0.5));
    comment(&mut s, cx, "", 1);
    let thread = s.comments.read_with(&s.vcx, |c, _| c.threads()[0].clone());
    assert_eq!(thread.messages[0].text, "Apply the changes in my recording.");
    assert!(thread.ink.is_empty());
    let movie = &thread.messages[0].files[0];
    assert_eq!((movie.name.as_str(), movie.mime.as_str()), ("Recording.mp4", "video/mp4"));
    let note = movie.note.as_deref().unwrap();
    assert!(note.contains("→0.500") && note.contains("Ink ") && note.contains("→2.000"), "{note}");
    assert!(pm_media::probe::probe(std::path::Path::new(&movie.path)).unwrap().probe.duration_us.unwrap() > 300_000);
}

#[gpui::test]
fn dragging_a_plane_keeps_the_grabbed_point_under_an_angled_camera(cx: &mut TestAppContext) {
    let mut s = stage_on(
        cx,
        &project_of("shape")
            .replace(r#""type":"shape""#, r#""type":"shape","threeD":true"#)
            .replace(
                r#""rotation":{"v":0"#,
                r#""position.z":{"v":0,"kf":[]},"rotation.y":{"v":-20,"kf":[]},"rotation":{"v":0"#,
            ),
    );
    let camera = pm_kernel::Scene3dCommand::Apply {
        comp: None,
        args: pm_scene3d::to_model(&serde_json::json!({
            "operation":"add_camera","id":"cam","patch":{"p":{
                "x":4,"y":1,"z":4,"targetX":0,"targetY":0,"targetZ":0
            }}
        })),
        selection: vec![],
        time: 0.,
        autokey: false,
    };
    s.rig
        .kernel
        .call(
            PROJECT,
            Request::new(
                Caller::native(),
                Call::Transact {
                    label: None,
                    expected_revision: None,
                    body: pm_kernel::WriteBody::Commands(vec![camera.into()]),
                },
            ),
        )
        .wait()
        .unwrap()
        .unwrap();
    select_ids(&mut s, cx, &["l0"]);
    let p = s.rig.kernel.published(PROJECT).unwrap();
    let bounds = pm_kernel::QueryMirror::new(&p)
        .queries()
        .bounds(None, "l0", 0.5)
        .unwrap()
        .unwrap();
    let project = |s: &Stage| {
        let p = s.rig.kernel.published(PROJECT).unwrap();
        let m = pm_kernel::QueryMirror::new(&p)
            .queries()
            .plane_matrix(None, "l0", 0.5, false)
            .unwrap();
        pm_eval::space3d::project_point(&m, bounds.x0 + 66., bounds.y0 + 40.)
    };
    let before = project(&s);
    let from = s.point_of([before.0, before.1]);
    s.drag(cx, from, point(px(94.), px(-24.)), Modifiers::secondary_key());
    let after = project(&s);
    assert!(
        (after.0 - before.0 - 94.).hypot(after.1 - before.1 + 24.) < 0.01,
        "{before:?} -> {after:?}"
    );
    let p = s.rig.kernel.published(PROJECT).unwrap();
    let z = pm_kernel::QueryMirror::new(&p)
        .queries()
        .evaluate(None, "l0", "position.z", 0.5)
        .unwrap();
    assert!(z.as_f64().unwrap().abs() > 10.);
    s.undo(cx);
    assert_eq!(project(&s), before);

    s.recorder.tool.set(Some(Tool::Anchor));
    let original = s.pose();
    let at = s.point_of(original.anchor);
    s.drag(cx, at, point(px(16.), px(12.)), Modifiers::none());
    let anchored = s.pose();
    assert_ne!(anchored.local_anchor, original.local_anchor);
    for (a, b) in anchored.corners.iter().zip(original.corners) {
        assert!((a[0] - b[0]).hypot(a[1] - b[1]) < 0.01, "{a:?} vs {b:?}");
    }
}
