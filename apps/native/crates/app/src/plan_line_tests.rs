//! The line of keys on the real kernel and the real timeline. The Controller
//! needs a window of the system's, which GPUI's tests have none of on the Mac:
//! here [`Stand`] has the keys, on every system. Where the tests' window is
//! enough for the Controller, `lease_tests` runs the same ones with that.
use super::*;
use crate::timeline_tests::{Recorder, Recording};
use crate::v4_view_tests::tokens;
// What `#[gpui::test]` writes is this one: GPUI's own comes with `super::*`.
use core::prelude::v1::test;
use gpui::TestAppContext;
use pm_kernel::{KernelActor, KernelConfig};
use serde_json::{Value, json};
use std::{rc::Rc, time::Instant};

pub(crate) const PROJECT: &str = "film";

/// Somebody at the keyboard of an open project with one layer, "plate".
pub(crate) trait Keyboard {
    fn kernel(&self) -> KernelHandle;
    /// Presses in one go: the window has shown none of them when the next comes,
    /// as in a project that is slow to draw.
    fn press(&mut self, presses: &[(&str, Value)]);
    /// What is copied, pasted so many times at once.
    fn paste(&mut self, times: usize);
    /// Selects without waiting for the window to show it.
    fn click(&mut self, id: &str);
    /// Runs the window until it shows `id` selected.
    fn until_selected(&mut self, id: &str);
    /// Waits for what was pressed to have run, whatever it came to.
    fn until_rest(&mut self);
    /// What the window said last.
    fn message(&self) -> String;

    fn select(&mut self, id: &str) {
        self.click(id);
        self.until_selected(id);
    }
    fn rest(&mut self) -> Vec<(String, f64)> {
        self.until_rest();
        self.stands()
    }
    /// Each layer's id and where it stands, as the kernel has them.
    fn stands(&self) -> Vec<(String, f64)> {
        let p = self.kernel().published(PROJECT).unwrap();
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
}
pub(crate) fn selection(id: &str) -> Call {
    let ids = vec![id.to_owned()];
    SelectionCall::User(Box::new(SelectionCall::Layers { ids, add: false })).into()
}

pub(crate) fn project() -> Value {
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
    })
}

/// Has the keys, and nothing else of a window.
struct Stand {
    kernel: KernelHandle,
    line: Line<Self>,
    shown: Option<Arc<Published>>,
    timeline: Entity<TimelineSurface>,
    message: String,
}
impl Keyed for Stand {
    type Sent = ();
    fn line(&self) -> &Line<Self> {
        &self.line
    }
    fn line_mut(&mut self) -> &mut Line<Self> {
        &mut self.line
    }
    fn kernel(&self) -> &KernelHandle {
        &self.kernel
    }
    fn project(&self) -> Option<&str> {
        Some(PROJECT)
    }
    fn shown(&self) -> Option<Arc<Published>> {
        self.shown.clone()
    }
    fn timeline(&self) -> Option<&Entity<TimelineSurface>> {
        Some(&self.timeline)
    }
    fn pressed_at(&self) -> f64 {
        0.
    }
    fn ask(&mut self, call: Call, cx: &mut Context<Self>) {
        let pending = self.kernel.call(PROJECT, Request::new(Caller::native(), call));
        cx.spawn(async move |this, cx| {
            let answer = pending.await;
            let _ = this.update(cx, |v, cx| v.handed_in((), answer, cx));
        })
        .detach();
    }
    fn hand_in(&mut self, plan: Plan, on: &Published, cx: &mut Context<Self>) -> Option<((), Answer)> {
        let Some(call) = crate::layer_commands::transaction(&plan, Some(on.revision())) else {
            if let Some(ids) = plan.select {
                self.ask(SelectionCall::User(Box::new(SelectionCall::Layers { ids, add: false })).into(), cx);
            }
            return None;
        };
        Some(((), self.kernel.call(PROJECT, Request::new(Caller::native(), call))))
    }
    fn handed_in(&mut self, _: (), answer: Option<Result<Ack, KernelFailure>>, _: &mut Context<Self>) {
        match answer {
            Some(Ok(Ack { reply: Reply::Throw(e), .. })) => self.message = e.to_string(),
            Some(Ok(_)) => {}
            other => self.message = format!("{other:?}"),
        }
    }
    fn say(&mut self, message: &str, _: &mut Context<Self>) {
        self.message = message.into();
    }
}
impl Stand {
    /// As the Controller takes these commands.
    fn command(&mut self, name: &str, args: &[Value], cx: &mut Context<Self>) {
        use crate::layer_commands::Route;
        match (name, crate::layer_commands::route(name, args)) {
            ("undo", _) => self.history_in_line(HistoryCall::EditorUndo { seal_left_open: true }, cx),
            ("redo", _) => self.history_in_line(HistoryCall::Redo, cx),
            (_, Some(Route::Plan(name))) => assert!(self.plan_in_line(name, args, cx)),
            (_, Some(Route::Timeline { frames, shift })) => {
                let name = name.to_owned();
                self.timeline_in_line(self.timeline.clone(), move |t, cx| t.command(&name, 0., frames, shift, cx), cx);
            }
            _ => panic!("{name} isn't one of the line's"),
        }
    }
}

struct Alone {
    stand: Entity<Stand>,
    cx: TestAppContext,
    actor: Option<KernelActor>,
}
impl Alone {
    fn new(cx: &mut TestAppContext) -> Self {
        // The kernel and the timeline's worker answer from threads of their own.
        cx.executor().allow_parking();
        let actor = KernelActor::spawn(KernelConfig::default());
        let kernel = actor.handle();
        let model = pm_model::json::parse(&project().to_string()).unwrap();
        kernel.open(PROJECT, pm_kernel::OpenSource::Untitled(model)).wait().unwrap().unwrap();
        let (told, outline) = (Rc::new(Recording(Rc::new(Recorder::default()))), Default::default());
        let timeline = cx.new(|cx| {
            TimelineSurface::new(kernel.clone(), PROJECT.into(), tokens(), told, outline, Default::default(), cx)
        });
        let stand =
            cx.new(|_| Stand { kernel, line: Line::default(), shown: None, timeline, message: String::new() });
        let mut alone = Self { stand, cx: cx.clone(), actor: Some(actor) };
        alone.until("the timeline", |v, cx| v.timeline.read(cx).idle());
        alone
    }
    /// Runs what waits, and shows what the kernel has by then.
    fn settle(&mut self) {
        self.cx.run_until_parked();
        self.stand.update(&mut self.cx, |v, _| v.shown = v.kernel.published(PROJECT));
    }
    fn until(&mut self, what: &str, ready: impl Fn(&Stand, &App) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            self.settle();
            if self.stand.read_with(&self.cx, |v, cx| ready(v, cx)) {
                return;
            }
            assert!(Instant::now() < deadline, "waited for {what}");
            std::thread::sleep(Duration::from_millis(2));
        }
    }
}
impl Drop for Alone {
    fn drop(&mut self) {
        self.actor.take().unwrap().shutdown();
    }
}
impl Keyboard for Alone {
    fn kernel(&self) -> KernelHandle {
        self.actor.as_ref().unwrap().handle()
    }
    fn press(&mut self, presses: &[(&str, Value)]) {
        self.stand.update(&mut self.cx, |v, cx| {
            for (name, args) in presses {
                v.command(name, args.as_array().unwrap(), cx);
            }
        });
    }
    fn paste(&mut self, times: usize) {
        self.stand.update(&mut self.cx, |v, cx| {
            let shown = v.shown.clone().unwrap();
            let (copied, _) = crate::layer_commands::copy_layers(&shown, None, false, &Default::default()).unwrap();
            let copied = Arc::new(copied);
            for _ in 0..times {
                let copied = copied.clone();
                assert!(v.made_in_line(move |on| copied.paste(on, 0.), cx));
            }
        });
    }
    fn click(&mut self, id: &str) {
        self.stand.update(&mut self.cx, |v, cx| v.ask(selection(id), cx));
    }
    fn until_selected(&mut self, id: &str) {
        self.until("the selection", |v, _| v.shown.as_ref().unwrap().selection.layers() == [id.to_owned()]);
    }
    fn until_rest(&mut self) {
        self.settle();
        // The arrow keys have rested too.
        self.cx.executor().advance_clock(NUDGE_IDLE + Duration::from_millis(20));
        self.until("the keys to have run", |v, cx| v.line_rests(cx));
    }
    fn message(&self) -> String {
        self.stand.read_with(&self.cx, |v, _| v.message.clone())
    }
}

/// Each of these with the keyboard `$desk` makes of a test's app.
macro_rules! key_tests {
    ($desk:expr) => {
        $crate::session::line_tests::key_tests! { $desk;
            quick_arrow_keys_all_count
            undo_keeps_its_place_among_quick_keys
            quick_keys_act_on_what_the_one_before_made
            a_waiting_key_keeps_the_selection_it_was_pressed_with
            two_quick_pastes_are_two
            a_key_is_refused_when_an_agent_wrote_meanwhile
            timeline_keys_keep_their_place_too
            quick_undos_take_back_each_step
        }
    };
    ($desk:expr; $($name:ident)*) => {$(
        #[gpui::test]
        fn $name(cx: &mut gpui::TestAppContext) {
            $crate::session::line_tests::$name(&mut $desk(cx));
        }
    )*};
}
pub(crate) use key_tests;
mod alone {
    super::key_tests!(super::Alone::new);
}

/// What only follows the keys, as Save does, finds all of them done.
#[gpui::test]
fn what_stands_behind_the_keys_finds_them_done(cx: &mut TestAppContext) {
    let mut desk = Alone::new(cx);
    desk.select("plate");
    desk.press(&vec![("nudgeSelection", json!([1, 0])); 5]);
    desk.press(&[("duplicate", json!([])), ("undo", json!([]))]);
    let (found, kernel) = (Rc::new(std::cell::Cell::new(None)), desk.kernel());
    let finds = found.clone();
    desk.stand.update(&mut desk.cx, |v, cx| {
        v.in_line(move |_, _| finds.set(Some(kernel.published(PROJECT).unwrap().revision())), cx);
    });
    assert_eq!(desk.rest(), [("plate".to_owned(), 5.)], "{}", desk.message());
    assert_eq!(found.get(), Some(desk.kernel().published(PROJECT).unwrap().revision()));
}

/// Each arrow key moves the layer, however fast they come, and the whole run
/// is one Undo step.
pub(crate) fn quick_arrow_keys_all_count(desk: &mut impl Keyboard) {
    desk.select("plate");
    desk.press(&[("nudgeSelection", json!([1, 0])), ("nudgeSelection", json!([1, 0])), ("nudgeSelection", json!([10, 0]))]);
    assert_eq!(desk.rest()[0].1, 12., "{}", desk.message());
    desk.press(&[("undo", json!([]))]);
    assert_eq!(desk.rest()[0].1, 0., "the run is one step");
}
/// Undo and Redo keep their place among the other keys.
pub(crate) fn undo_keeps_its_place_among_quick_keys(desk: &mut impl Keyboard) {
    desk.select("plate");
    desk.press(&[("duplicate", json!([])), ("undo", json!([])), ("nudgeSelection", json!([1, 0]))]);
    assert_eq!(desk.rest(), [("plate".to_owned(), 1.)], "{}", desk.message());
}
/// Duplicate selects what it made, and the keys after it act on that.
pub(crate) fn quick_keys_act_on_what_the_one_before_made(desk: &mut impl Keyboard) {
    desk.select("plate");
    desk.press(&[("duplicate", json!([])), ("duplicate", json!([])), ("nudgeSelection", json!([5, 0]))]);
    let stands = desk.rest();
    assert_eq!(stands.len(), 3, "{}", desk.message());
    assert_eq!(stands.iter().filter(|(_, x)| *x == 5.).count(), 1, "{stands:?}");
    assert_eq!(stands.iter().find(|(id, _)| id == "plate").unwrap().1, 0., "the newest copy moves");
}
/// A key that waits acts on what was selected as it was pressed.
pub(crate) fn a_waiting_key_keeps_the_selection_it_was_pressed_with(desk: &mut impl Keyboard) {
    desk.select("plate");
    desk.press(&[("duplicate", json!([]))]);
    desk.rest();
    desk.select("plate");
    let other = desk.stands().into_iter().map(|(id, _)| id).find(|id| id != "plate").unwrap();
    desk.press(&[("nudgeSelection", json!([1, 0])), ("nudgeSelection", json!([1, 0]))]);
    desk.click(&other);
    desk.press(&[("nudgeSelection", json!([7, 0]))]);
    let stands = desk.rest();
    let x = |id: &str| stands.iter().find(|(l, _)| l == id).unwrap().1;
    assert_eq!((x("plate"), x(&other)), (2., 7.), "{}", desk.message());
}
/// Copied layers pasted twice are there twice.
pub(crate) fn two_quick_pastes_are_two(desk: &mut impl Keyboard) {
    desk.select("plate");
    desk.paste(2);
    assert_eq!(desk.rest().len(), 3, "{}", desk.message());
}
/// An agent's edit the window hasn't shown yet is a real conflict: the key is
/// refused and says so.
pub(crate) fn a_key_is_refused_when_an_agent_wrote_meanwhile(desk: &mut impl Keyboard) {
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
/// The timeline's keys have a queue of their own: Undo, and the keys around
/// them, still run in the order they were pressed.
pub(crate) fn timeline_keys_keep_their_place_too(desk: &mut impl Keyboard) {
    desk.select("plate");
    desk.press(&[("nudgeSelection", json!([1, 0])), ("delete", json!([])), ("undo", json!([])), ("nudgeSelection", json!([1, 0]))]);
    assert_eq!(desk.rest(), [("plate".to_owned(), 2.)], "{}", desk.message());
    desk.press(&[("undo", json!([])), ("undo", json!([]))]);
    assert_eq!(desk.rest()[0].1, 0., "each run is a step of its own");
}
/// Duplicate, move, Delete, and all of it taken back at once: only the copy
/// was ever touched.
pub(crate) fn quick_undos_take_back_each_step(desk: &mut impl Keyboard) {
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
