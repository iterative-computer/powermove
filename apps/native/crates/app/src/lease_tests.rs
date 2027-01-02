//! The editor window as the app puts it together: the shell's Editor, the
//! Controller behind its `Bridge`, the surfaces and the panels' runtime. GPUI
//! ends the app when an entity is read or updated inside its own update, and
//! a stand-in for the Controller can't show that.
use super::*;
use crate::{
    mcp::Host as McpHost,
    session::{Bridge, Controller},
};
use gpui::{
    AppContext as _, Entity, ExternalPaths, FileDropEvent, Modifiers, PlatformInput, TestAppContext, VisualTestContext,
    point, px,
};
use pm_kernel::{KernelActor, KernelConfig, session::SessionSource};
use pm_shell::{Command, view::Editor};
use serde_json::{Value, json};
use std::{
    path::PathBuf,
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};

struct Desk {
    editor: Entity<Editor>,
    controller: Entity<Controller>,
    commands: async_channel::Receiver<Command>,
    vcx: VisualTestContext,
    actor: Option<KernelActor>,
    _profile: tempfile::TempDir,
}

fn project() -> Value {
    json!({
        "id": "film", "name": "Synthetic", "compId": "c", "w": 320, "h": 180, "fps": 30, "dur": 2,
        "bg": "#000000", "assets": {}, "comps": {},
        "layers": [{
            "id": "plate", "type": "solid", "name": "Plate", "on": true, "from": 0, "dur": 2,
            "blend": "normal", "masks": [], "fx": [], "d": {"w": 32, "h": 32, "color": "#ffffff"},
            "p": {
                "position.x": {"v": 0, "kf": []}, "position.y": {"v": 0, "kf": []},
                "anchor.x": {"v": 0, "kf": []}, "anchor.y": {"v": 0, "kf": []},
                "scale.x": {"v": 100, "kf": []}, "scale.y": {"v": 100, "kf": []},
                "rotation": {"v": 0, "kf": []}, "opacity": {"v": 100, "kf": []},
            },
        }],
        "comments": [{
            "id": "note", "comp": "c", "time": 0, "area": [10, 10, 0, 0], "created": 1,
            "items": [{"id": "i", "author": "Synthetic", "text": "Wider", "at": 1}],
            "interface": {"panel": "timeline", "name": "Timeline", "box": [4, 4, 20, 20], "size": [400, 200]},
        }],
    })
}

impl Desk {
    fn new(cx: &mut TestAppContext) -> Self {
        // The kernel, the engine and V8 answer from threads of their own.
        cx.executor().allow_parking();
        let root = tempfile::tempdir().unwrap();
        let profile = root.path().join("profile");
        let actor = KernelActor::spawn(KernelConfig {
            journal_root: Some(profile.join("journals")),
            ..Default::default()
        });
        mcp::attach(&actor.handle(), &profile).unwrap();
        let mcp = McpHost::new(actor.handle(), profile.clone());
        let model = pm_model::json::parse(&project().to_string()).unwrap();
        mcp.open("film".into(), SessionSource::New(model)).unwrap();
        let session = mcp.current().unwrap();
        let engine = Arc::new(pm_engine_service::EngineService::start(pm_gpu::Gpu::new("lease").unwrap()).unwrap());
        let tokens = crate::v4_view_tests::tokens();
        let kernel = actor.handle();
        let mut made = None;
        let (editor, vcx) = cx.add_window_view(|window, cx| {
            let (host, commands) = pm_shell::Host::install(window, tokens.clone(), cx);
            let controller =
                cx.new(|cx| Controller::new(kernel, engine, profile.clone(), None, mcp.clone(), host.clone(), cx));
            lifecycle::install(&controller, window, cx);
            viewer2::install(&controller, cx);
            playback::install(&controller, cx);
            // As in `main`, but for the account: it reads the keyring, and
            // without it nobody is signed in and nothing goes online.
            collab::init(&profile, cx);
            sharing::init(cx);
            collab::renders::init(cx);
            review::sending::init(cx);
            review::fix::init(mcp.kernel.clone(), &profile, cx);
            library_sync::init(mcp.kernel.clone(), cx);
            live::init(cx);
            providers::init(profile.clone(), cx);
            let bridge = Rc::new(Bridge(controller.clone()));
            // Made without the host: it then keeps no session of the person's.
            let mut editor = Editor::new(tokens, None, cx);
            editor.host = Some(host);
            pm_shell::integration::Integration::observe(&*bridge, cx);
            editor.integration = Some(bridge);
            made = Some((controller, commands));
            editor
        });
        let (controller, commands) = made.unwrap();
        let mut desk = Self { editor, controller, commands, vcx: vcx.clone(), actor: Some(actor), _profile: root };
        desk.vcx.update(|_, cx| {
            desk.controller.update(cx, |c, cx| c.apply_pending(entry::Pending::Session(session), cx))
        });
        desk.until("the project's surfaces", |c| c.builtins.gizmos.is_some() && c.published.is_some());
        desk
    }
    /// Runs the window until `ready` holds.
    fn until(&mut self, what: &str, ready: impl Fn(&Controller) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            self.settle();
            if self.controller.read_with(&self.vcx, |c, _| ready(c)) {
                return;
            }
            assert!(Instant::now() < deadline, "waited for {what}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    /// What waits, and the commands it sent, as the window's own loop runs them.
    fn settle(&mut self) {
        self.vcx.run_until_parked();
        while let Ok(command) = self.commands.try_recv() {
            self.run(command);
        }
    }
    /// The middle of the picture, once the window has drawn it.
    fn viewer(&mut self) -> gpui::Point<gpui::Pixels> {
        self.until("the viewer's place", |c| c.host.borrow().viewer_rect.get().is_some());
        let slot = self.controller.read_with(&self.vcx, |c, _| c.host.borrow().viewer_rect.get().unwrap());
        point(px(slot.x + slot.w / 2.), px(slot.y + slot.h / 2.))
    }
    fn shows(&self, panel: &str) -> bool {
        self.editor.read_with(&self.vcx, |e, _| e.layout.open_panels().contains(&panel))
    }
    fn run(&mut self, command: Command) {
        self.vcx.update(|window, cx| self.editor.update(cx, |e, cx| e.command(command, window, cx)));
        self.vcx.run_until_parked();
    }
    fn command(&mut self, name: &str, args: Vec<Value>) {
        self.run(Command { name: name.into(), args, token: None });
        self.settle();
    }
    /// What the app answers an extension's `operation`.
    fn ask(&mut self, operation: &str, input: Value) -> Result<(), String> {
        let runtime = self.controller.read_with(&self.vcx, |c, _| c.builtins.runtime.clone().unwrap());
        let source = format!(
            "export function activate({{ commands }}) {{
                commands.register({{ id: 'ask', title: 'Ask' }}, async () => {{
                    const id = runtime.engine('platform.enqueue', {{ operation: '{operation}', input: {input} }});
                    for (;;) {{
                        const said = runtime.engine('platform.poll', id);
                        if (said?.accepted) return;
                        if (said) throw Error(said.error);
                        await new Promise((resolve) => setTimeout(resolve, 2));
                    }}
                }});
            }}"
        );
        let graph = json!({
            "confined": false,
            "sources": {"powermove:bundle": "export * from './index.tsx';", "index.tsx": source},
            "edges": {"powermove:bundle": {"./index.tsx": "index.tsx"}},
        });
        self.wait(runtime.mount_extension("lease", &graph, None).unwrap()).unwrap();
        self.wait(runtime.run_command("lease", "ask", &[]).unwrap())
    }
    fn wait(&mut self, ticket: pm_runtime_v8::Ticket<pm_runtime_v8::Evaluation>) -> Result<(), String> {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            self.settle();
            if let Some(result) = ticket.try_take() {
                return result.map(drop).map_err(|e| e.to_string());
            }
            assert!(Instant::now() < deadline, "the extension got no answer");
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}
impl Drop for Desk {
    fn drop(&mut self) {
        self.actor.take().unwrap().shutdown();
    }
}

/// An extension's layout request asks the shell, which asks the Controller
/// for its panels.
#[gpui::test]
fn an_extension_may_ask_for_the_layout(cx: &mut TestAppContext) {
    let mut desk = Desk::new(cx);
    desk.ask("ext.layout.get", json!({})).unwrap();
}
#[gpui::test]
fn an_extension_is_told_of_a_replacement_nobody_registered(cx: &mut TestAppContext) {
    let mut desk = Desk::new(cx);
    let said = desk.ask("ext.panels.replace", json!({"builtinId": "assets", "replacementId": "nobody.panel"}));
    assert!(said.unwrap_err().contains("Unknown replacement panel: nobody.panel"));
}
#[gpui::test]
fn a_comment_on_the_interface_resolves_and_opens(cx: &mut TestAppContext) {
    let mut desk = Desk::new(cx);
    let resolved = |c: &Controller| {
        let comments = c.published.as_ref()?.snapshot.root()?.get("comments")?.to_value();
        Some(comments.as_array()?[0].get("status")?.as_str()? == "resolved")
    };
    desk.command("comment.resolve", vec![json!("note")]);
    desk.until("the comment to be resolved", |c| resolved(c) == Some(true));
    desk.command("comment.reopen", vec![json!("note")]);
    desk.until("the comment to be open again", |c| resolved(c) == Some(false));
    desk.command("panel:close:timeline", vec![]);
    assert!(!desk.shows("timeline"));
    desk.command("comment.open", vec![json!("note")]);
    assert!(desk.shows("timeline"), "its panel comes with it");
}
#[gpui::test]
fn a_layout_an_extension_asks_for_is_set(cx: &mut TestAppContext) {
    let mut desk = Desk::new(cx);
    assert!(desk.shows("inspector"));
    desk.command("workspaceSetLayout", vec![json!({"openPanels": ["viewer", "timeline"]})]);
    assert!(desk.shows("viewer") && !desk.shows("inspector"));
}
/// In a process of its own: the tab is a real window, which keeps its session,
/// and whether projects open as tabs is the whole program's.
#[gpui::test]
fn a_recent_project_opens_in_a_tab(cx: &mut TestAppContext) {
    const ALONE: &str = "PM_LEASE_ALONE";
    if std::env::var_os(ALONE).is_none() {
        let state = tempfile::tempdir().unwrap();
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "lease_tests::a_recent_project_opens_in_a_tab", "--nocapture"])
            .env(ALONE, "1")
            .env("PM_NATIVE_SHELL_STATE", state.path().join("layouts.json"))
            .status()
            .unwrap();
        // The state says that it ran, and where it wrote.
        assert!(status.success() && state.path().join("session.json").is_file());
        return;
    }
    let mut desk = Desk::new(cx);
    pm_shell::set_tabs_mode(true);
    desk.command("openRecentProject:other", vec![]);
    assert_eq!(desk.vcx.update(|_, cx| cx.windows().len()), 2);
    pm_shell::session::flush().unwrap();
}
#[gpui::test]
fn a_project_dropped_on_the_viewer_opens(cx: &mut TestAppContext) {
    let mut desk = Desk::new(cx);
    let position = desk.viewer();
    let paths = ExternalPaths([PathBuf::from("/synthetic/other.pmv")].into_iter().collect());
    desk.vcx.update(|window, cx| {
        window.dispatch_event(PlatformInput::FileDrop(FileDropEvent::Entered { position, paths }), cx);
        window.dispatch_event(PlatformInput::FileDrop(FileDropEvent::Submit { position }), cx);
    });
    desk.until("the project shown to close", |c| c.close_pending || c.session.is_none());
}
/// Space let go over the viewer hovers what is under the pointer: it draws,
/// and asks the Controller for the frame.
#[gpui::test]
fn space_let_go_over_the_viewer_draws_it(cx: &mut TestAppContext) {
    let mut desk = Desk::new(cx);
    let position = desk.viewer();
    desk.vcx.simulate_mouse_move(position, None, Modifiers::none());
    let gizmos = desk.controller.read_with(&desk.vcx, |c, _| c.builtins.gizmos.clone().unwrap());
    gizmos.update(&mut desk.vcx, |g, cx| g.arm_space(cx));
    desk.command("viewer.spaceUp", vec![]);
}

impl Desk {
    /// Presses in one go: the window has shown none of them when the next comes,
    /// as in a project that is slow to draw.
    fn press(&mut self, presses: &[(&str, Value)]) {
        self.vcx.update(|window, cx| {
            self.editor.update(cx, |e, cx| {
                for (name, args) in presses {
                    let args = args.as_array().cloned().unwrap_or_default();
                    e.command(Command { name: (*name).into(), args, token: None }, window, cx);
                }
            })
        });
    }
    fn kernel(&self) -> pm_kernel::KernelHandle {
        self.actor.as_ref().unwrap().handle()
    }
    /// Each layer's id and where it stands, as the kernel has them.
    fn stands(&self) -> Vec<(String, f64)> {
        let p = self.kernel().published("film").unwrap();
        let mut mirror = pm_kernel::QueryMirror::new(&p);
        let root = p.snapshot.root().unwrap();
        let comp = pm_kernel::model::comp_node(root, p.snapshot.open_comp().as_deref()).unwrap();
        let ids = pm_kernel::model::layers_of(comp).map(|l| l.get("id").unwrap().to_value().as_str().unwrap().to_owned());
        ids.map(|id| {
            let x = mirror.queries().evaluate(None, &id, "position.x", 0.).unwrap();
            (id, x.as_f64().unwrap())
        })
        .collect()
    }
    /// Waits for what was pressed to have run, whatever it came to.
    fn rest(&mut self) -> Vec<(String, f64)> {
        self.settle();
        // The arrow keys have rested too.
        self.vcx.executor().advance_clock(Duration::from_millis(200));
        let deadline = Instant::now() + Duration::from_secs(30);
        while !self.controller.read_with(&self.vcx, |c, cx| c.line_rests(cx)) {
            assert!(Instant::now() < deadline, "the keys are still running");
            std::thread::sleep(Duration::from_millis(5));
            self.settle();
        }
        self.stands()
    }
    fn select(&mut self, id: &str) {
        let ids = vec![id.to_owned()];
        let call = pm_kernel::SelectionCall::User(Box::new(pm_kernel::SelectionCall::Layers { ids, add: false }));
        self.controller.update(&mut self.vcx, |c, cx| c.call(call.into(), cx));
        self.until("the selection", |c| c.published.as_ref().unwrap().selection.layers() == [id.to_owned()]);
    }
    fn message(&self) -> String {
        self.controller.read_with(&self.vcx, |c, _| c.message.clone())
    }
}

/// Each arrow key moves the layer, however fast they come, and the whole run
/// is one Undo step.
#[gpui::test]
fn quick_arrow_keys_all_count(cx: &mut TestAppContext) {
    let mut desk = Desk::new(cx);
    desk.select("plate");
    desk.press(&[("nudgeSelection", json!([1, 0])), ("nudgeSelection", json!([1, 0])), ("nudgeSelection", json!([10, 0]))]);
    assert_eq!(desk.rest()[0].1, 12., "{}", desk.message());
    desk.command("undo", vec![]);
    assert_eq!(desk.rest()[0].1, 0., "the run is one step");
}
/// Undo and Redo keep their place among the other keys.
#[gpui::test]
fn undo_keeps_its_place_among_quick_keys(cx: &mut TestAppContext) {
    let mut desk = Desk::new(cx);
    desk.select("plate");
    desk.press(&[("duplicate", json!([])), ("undo", json!([])), ("nudgeSelection", json!([1, 0]))]);
    assert_eq!(desk.rest(), [("plate".to_owned(), 1.)], "{}", desk.message());
}
/// Duplicate selects what it made, and the keys after it act on that.
#[gpui::test]
fn quick_keys_act_on_what_the_one_before_made(cx: &mut TestAppContext) {
    let mut desk = Desk::new(cx);
    desk.select("plate");
    desk.press(&[("duplicate", json!([])), ("duplicate", json!([])), ("nudgeSelection", json!([5, 0]))]);
    let stands = desk.rest();
    assert_eq!(stands.len(), 3, "{}", desk.message());
    assert_eq!(stands.iter().filter(|(_, x)| *x == 5.).count(), 1, "{stands:?}");
    assert_eq!(stands.iter().find(|(id, _)| id == "plate").unwrap().1, 0., "the newest copy moves");
}
/// A key that waits acts on what was selected as it was pressed.
#[gpui::test]
fn a_waiting_key_keeps_the_selection_it_was_pressed_with(cx: &mut TestAppContext) {
    let mut desk = Desk::new(cx);
    desk.command("duplicate", vec![]);
    desk.select("plate");
    desk.command("duplicate", vec![]);
    desk.rest();
    desk.select("plate");
    let other = desk.stands().into_iter().map(|(id, _)| id).find(|id| id != "plate").unwrap();
    desk.press(&[("nudgeSelection", json!([1, 0])), ("nudgeSelection", json!([1, 0]))]);
    let call = pm_kernel::SelectionCall::User(Box::new(pm_kernel::SelectionCall::Layers { ids: vec![other.clone()], add: false }));
    desk.controller.update(&mut desk.vcx, |c, cx| c.call(call.into(), cx));
    desk.press(&[("nudgeSelection", json!([7, 0]))]);
    let stands = desk.rest();
    let x = |id: &str| stands.iter().find(|(l, _)| l == id).unwrap().1;
    assert_eq!((x("plate"), x(&other)), (2., 7.), "{}", desk.message());
}
/// Copied layers pasted twice are there twice.
#[gpui::test]
fn two_quick_pastes_are_two(cx: &mut TestAppContext) {
    let mut desk = Desk::new(cx);
    desk.select("plate");
    // The test's window has no desktop clipboard to paste from.
    desk.controller.update(&mut desk.vcx, |c, cx| {
        let published = c.published.clone().unwrap();
        let (copied, _) = layer_commands::copy_layers(&published, None, false, &c.media.originals).unwrap();
        let copied = Arc::new(copied);
        for _ in 0..2 {
            assert!(c.paste_layers(copied.clone(), 0., cx));
        }
    });
    assert_eq!(desk.rest().len(), 3, "{}", desk.message());
}
/// An agent's edit the window hasn't shown yet is a real conflict: the key is
/// refused and says so.
#[gpui::test]
fn a_key_is_refused_when_an_agent_wrote_meanwhile(cx: &mut TestAppContext) {
    let mut desk = Desk::new(cx);
    desk.select("plate");
    let handle = desk.kernel();
    let agent = pm_kernel::Caller::realm(7, 1, pm_kernel::Origin::Mcp);
    let name = pm_kernel::Command::SetLayerName { layer_id: "plate".into(), name: "Agent's".into() };
    let call = pm_kernel::Call::Transact {
        label: Some("Rename".into()),
        body: pm_kernel::WriteBody::Commands(vec![name]),
        expected_revision: None,
    };
    handle.call_blocking("film", pm_kernel::Request::new(agent, call)).unwrap();
    desk.press(&[("nudgeSelection", json!([1, 0]))]);
    assert_eq!(desk.rest()[0].1, 0.);
    assert!(desk.message().contains("project changed"), "{}", desk.message());
    // Shown by now, so the next one is the person's answer to it.
    desk.press(&[("nudgeSelection", json!([1, 0]))]);
    assert_eq!(desk.rest()[0].1, 1., "{}", desk.message());
}
/// An edit right after a frame step is made on the frame stepped to, though
/// the viewer's clock gets there later.
#[gpui::test]
fn an_edit_right_after_a_step_is_on_the_new_frame(cx: &mut TestAppContext) {
    let mut desk = Desk::new(cx);
    desk.until("the viewer", |c| c.viewer.as_ref().is_some_and(|v| v.status().clock.is_some()));
    desk.select("plate");
    desk.press(&[("nextFrame", json!([])), ("nextFrame", json!([])), ("nextFrame", json!([])), ("prevFrame", json!([])), ("split", json!([]))]);
    desk.rest();
    let p = desk.kernel().published("film").unwrap();
    let comp = pm_kernel::model::comp_node(p.snapshot.root().unwrap(), p.snapshot.open_comp().as_deref()).unwrap();
    let mut starts: Vec<f64> =
        pm_kernel::model::layers_of(comp).map(|l| l.get("from").unwrap().to_value().as_f64().unwrap()).collect();
    starts.sort_by(f64::total_cmp);
    assert_eq!(starts.len(), 2, "{}", desk.message());
    assert!((starts[1] - 2. / 30.).abs() < 1e-6, "{starts:?}");
}
/// The timeline's keys have a queue of their own: Undo, and the keys around
/// them, still run in the order they were pressed.
#[gpui::test]
fn timeline_keys_keep_their_place_too(cx: &mut TestAppContext) {
    let mut desk = Desk::new(cx);
    desk.until("the timeline", |c| c.builtins.timeline.is_some());
    desk.select("plate");
    desk.press(&[("nudgeSelection", json!([1, 0])), ("delete", json!([])), ("undo", json!([])), ("nudgeSelection", json!([1, 0]))]);
    assert_eq!(desk.rest(), [("plate".to_owned(), 2.)], "{}", desk.message());
    desk.press(&[("undo", json!([])), ("undo", json!([]))]);
    assert_eq!(desk.rest()[0].1, 0., "each run is a step of its own");
}
/// Duplicate, move, Delete, and all of it taken back at once: only the copy
/// was ever touched.
#[gpui::test]
fn quick_undos_take_back_each_step(cx: &mut TestAppContext) {
    let mut desk = Desk::new(cx);
    desk.until("the timeline", |c| c.builtins.timeline.is_some());
    desk.select("plate");
    let (none, right) = (json!([]), json!([1, 0]));
    let keys = [("duplicate", none.clone()), ("nudgeSelection", right.clone()), ("nudgeSelection", right), ("delete", none.clone())];
    let places = [&[0.][..], &[0., 2.], &[0., 0.], &[0.]];
    for (undos, places) in places.iter().enumerate() {
        desk.press(&keys);
        desk.press(&vec![("undo", none.clone()); undos]);
        let mut stands: Vec<f64> = desk.rest().iter().map(|(_, x)| *x).collect();
        stands.sort_by(f64::total_cmp);
        assert_eq!(&stands, places, "after {undos} undos: {}", desk.message());
        desk.press(&vec![("undo", none.clone()); 3 - undos]);
        assert_eq!(desk.rest(), [("plate".to_owned(), 0.)]);
        desk.select("plate");
    }
}
