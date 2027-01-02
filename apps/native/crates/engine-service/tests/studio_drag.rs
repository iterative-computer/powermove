//! A 3D layer dragged in the viewer is seen moving, not only where it is let go.
#![cfg(feature = "kernel")]
use pm_engine_service::{EngineService, Output, Quality, SurfaceQueryKind, Viewer, ViewerConfig, studio::Preview};
use pm_kernel::{
    Call, Caller, Command, GestureCall, KernelActor, KernelConfig, KernelHandle, OpenSource, PropertyCommand, Reply, Request, commands::properties::SetProperty,
    WriteBody,
};
use pm_scene3d::{schema::Role, service::new_layer, to_model};
use serde_json::json;
use std::{
    sync::{Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant},
};

const WHEEL: &str = include_str!("fixtures/spoked-wheel.txt");

/// These time one GPU: one test at a time.
static ALONE: Mutex<()> = Mutex::new(());

/// The wheel in a viewer, once its finished picture is up.
fn open_wheel() -> (MutexGuard<'static, ()>, KernelActor, KernelHandle, EngineService, Viewer) {
    let alone = ALONE.lock().unwrap_or_else(PoisonError::into_inner);
    let mut comp = json!({"id":"c","w":1920,"h":1080,"fps":30,"dur":27.4,
        "backgroundFill":{"type":"solid","color":"#FFFFFF"},"layers":[]});
    let wheel = new_layer(&comp, "wheel", "Wheel", Role::Object, json!({"object":{"source":{"code":WHEEL}}}), json!({}), true, None, 0.).unwrap();
    comp["layers"] = json!([wheel]);
    let actor = KernelActor::spawn(KernelConfig::default());
    let kernel = actor.handle();
    kernel.open("p", OpenSource::Untitled(to_model(&json!({"id":"p","compId":"c","comps":{"c":comp},"assets":{}})))).wait().unwrap().unwrap();
    let service = EngineService::start(pm_gpu::Gpu::new("3d drag").unwrap()).unwrap();
    let viewer = service.viewer(ViewerConfig {
        snapshot: kernel.published("p").unwrap().snapshot.clone(),
        composition: "c".into(),
        media: Default::default(),
        output: Output { width: 1640, height: 922, display: 1, headroom: 1., crop: None },
        #[cfg(target_os = "macos")]
        layer: None,
        rate: pm_time::Rate::FPS_30,
        end: None,
        audio: false,
    }).unwrap();
    viewer.adapt_drags(true).unwrap();
    viewer.quality(Quality::Auto).unwrap();
    viewer.studio_preview(Preview::Refine).unwrap();
    let start = Instant::now();
    while !viewer.status().frame.is_some_and(|f| f.gpu_ok && f.settled) {
        assert!(start.elapsed() < Duration::from_secs(60), "{:?}", viewer.status());
        std::thread::sleep(Duration::from_millis(5));
    }
    eprintln!("settled after {:?}", start.elapsed());
    (alone, actor, kernel, service, viewer)
}

#[test]
fn a_dragged_3d_layer_is_drawn_while_it_moves() {
    let (_alone, _actor, kernel, _service, viewer) = open_wheel();
    let call = |c: Call| {
        let ack = kernel.call("p", Request::new(Caller::native(), c)).wait().unwrap().unwrap();
        assert!(!matches!(ack.reply, Reply::Throw(_)), "{:?}", ack.reply);
        ack
    };
    let drags = std::env::var("PM_DRAGS").ok().and_then(|n| n.parse().ok()).unwrap_or(6);
    let (mut frozen, mut waits) = (vec![], vec![]);
    for drag in 0..drags {
        let Reply::Gesture(gesture) = call(GestureCall::Begin { label: "Move 3D Layer".into() }.into()).reply else { panic!() };
        let (began, mut shown, mut stamps) = (Instant::now(), vec![], vec![]);
        for step in 0..90u32 {
            let at = began + Duration::from_millis(16) * step;
            while Instant::now() < at {
                let status = viewer.status();
                if let Some(f) = status.frame && f.gpu_ok && shown.last().is_none_or(|(r, _): &(u64, f64)| *r != f.stamp.revision) {
                    shown.push((f.stamp.revision, began.elapsed().as_secs_f64()));
                }
                std::thread::sleep(Duration::from_millis(1));
            }
            let body: Vec<Command> = [("position.x", f64::from(step) * 0.01), ("position.y", f64::from(step) * -0.005), ("position.z", 0.)]
                .map(|(key, v)| {
                    let mut set = SetProperty::new("wheel", key, pm_model::Value::Number(v), 0.);
                    set.preserve_hand_edits = false;
                    set.mark_intent = true;
                    PropertyCommand::Set(set).into()
                }).into();
            let t = Instant::now();
            call(GestureCall::Step { gesture, body: WriteBody::Commands(body), replace: true }.into());
            stamps.push(t.elapsed().as_secs_f64() * 1000.);
            viewer.publish(&kernel.published("p").unwrap()).unwrap();
        }
        let ack = call(GestureCall::Commit { gesture }.into());
        viewer.publish(&kernel.published("p").unwrap()).unwrap();
        let released = Instant::now();
        while viewer.status().frame.is_none_or(|f| !f.gpu_ok || f.stamp.revision < ack.revision) {
            assert!(released.elapsed() < Duration::from_secs(30), "{:?}", viewer.status());
            std::thread::sleep(Duration::from_millis(1));
        }
        let status = viewer.status();
        stamps.sort_by(f64::total_cmp);
        eprintln!("drag {drag}: {} pictures in 1.44 s, first at {:?}, kernel step median {:.2} max {:.2} ms, final {:?} after release, stale {}, {:?}",
            shown.len(), shown.get(1).map(|s| s.1), stamps[45], stamps[89], released.elapsed(), status.stale_rejections, status.error);
        waits.push(shown.get(1).map_or(1440, |s| (s.1 * 1000.) as u128));
        if shown.len() <= 10 {
            frozen.push((drag, shown.len()));
        }
        // The next drag starts at another point of the picture at rest, most of
        // them while its hardest tiles are traced: that once held it up longest.
        std::thread::sleep(Duration::from_millis([300, 1000, 1100, 1200, 1100, 2200][drag % 6]));
    }
    viewer.retire();
    assert!(frozen.is_empty(), "(drag, pictures) {frozen:?}");
    eprintln!("drags seen after {waits:?} ms");
    mostly_within(waits, 400);
}

/// All but one of these (milliseconds): another app can have the GPU for a moment.
fn mostly_within(mut waits: Vec<u128>, most: u128) {
    waits.sort();
    assert!(waits[waits.len() - 2] < most, "{waits:?} ms");
}

/// What a double-click means, a text to edit or a model, depends on what is
/// under it. That answer must not wait for a picture nobody asked for.
#[test]
fn a_click_is_answered_while_the_finished_picture_is_made() {
    let (_alone, _actor, kernel, _service, viewer) = open_wheel();
    let call = |c: Call| kernel.call("p", Request::new(Caller::native(), c)).wait().unwrap().unwrap();
    let mut waits = vec![];
    for (turn, rest) in [330u64, 450, 600, 800, 1000, 1300].into_iter().enumerate() {
        let mut set = SetProperty::new("wheel", "position.x", pm_model::Value::Number(0.1 * (turn + 1) as f64), 0.);
        set.preserve_hand_edits = false;
        set.mark_intent = true;
        let ack = call(Call::Transact { label: None, expected_revision: None, body: WriteBody::Commands(vec![PropertyCommand::Set(set).into()]) });
        viewer.publish(&kernel.published("p").unwrap()).unwrap();
        let asked = Instant::now();
        let shown = loop {
            if let Some(f) = viewer.status().frame.filter(|f| f.gpu_ok && f.stamp.revision >= ack.revision) { break f; }
            assert!(asked.elapsed() < Duration::from_secs(30), "{:?}", viewer.status());
            std::thread::sleep(Duration::from_millis(1));
        };
        std::thread::sleep(Duration::from_millis(rest));
        let clicked = Instant::now();
        let reply = viewer.pick_surface(shown.stamp, shown.time, [0.02, 0.02], SurfaceQueryKind::Click).unwrap().recv_blocking().unwrap();
        waits.push(clicked.elapsed().as_millis());
        assert!(reply.unwrap().hit.is_none());
        // The finished picture still comes, once the click is dealt with.
        while !viewer.status().frame.is_some_and(|f| f.gpu_ok && f.settled && f.stamp.revision >= ack.revision) {
            assert!(clicked.elapsed() < Duration::from_secs(30), "{:?}", viewer.status());
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    viewer.retire();
    eprintln!("clicks answered after {waits:?} ms");
    mostly_within(waits, 800);
}

/// Play starts moving soon after it is pressed, whatever the picture at rest
/// was still waiting for.
#[test]
fn play_starts_while_the_finished_picture_is_made() {
    use pm_protocol::{clock::{SeekMode, TransportCommand}, common::{PlaybackRate, Ticks}};
    let (_alone, _actor, kernel, _service, viewer) = open_wheel();
    let call = |c: Call| kernel.call("p", Request::new(Caller::native(), c)).wait().unwrap().unwrap();
    let mut waits = vec![];
    // `None` presses Play on a finished picture.
    for (turn, rest) in [None, Some(330u64), Some(600), Some(1000), Some(1300), None].into_iter().enumerate() {
        viewer.command(TransportCommand::Seek { time: Ticks::ZERO, mode: SeekMode::Exact }).unwrap();
        let mut set = SetProperty::new("wheel", "position.x", pm_model::Value::Number(0.1 * (turn + 1) as f64), 0.);
        set.preserve_hand_edits = false;
        set.mark_intent = true;
        let ack = call(Call::Transact { label: None, expected_revision: None, body: WriteBody::Commands(vec![PropertyCommand::Set(set).into()]) });
        viewer.publish(&kernel.published("p").unwrap()).unwrap();
        let asked = Instant::now();
        while !viewer.status().frame.is_some_and(|f| {
            f.gpu_ok && f.stamp.revision >= ack.revision && f.time == Ticks::ZERO && (rest.is_some() || f.settled)
        }) {
            assert!(asked.elapsed() < Duration::from_secs(30), "{:?}", viewer.status());
            std::thread::sleep(Duration::from_millis(1));
        }
        std::thread::sleep(Duration::from_millis(rest.unwrap_or(500)));
        let pressed = Instant::now();
        viewer.command(TransportCommand::Play { rate: PlaybackRate::NORMAL }).unwrap();
        let (mut times, mut shown) = (vec![], vec![]);
        while pressed.elapsed() < Duration::from_millis(1500) || shown.len() < 3 {
            if let Some(f) = viewer.status().frame.filter(|f| f.gpu_ok && f.time > Ticks::ZERO)
                && times.last() != Some(&f.time)
            {
                times.push(f.time);
                shown.push(pressed.elapsed().as_millis());
            }
            assert!(pressed.elapsed() < Duration::from_secs(30), "{:?}", viewer.status());
            std::thread::sleep(Duration::from_millis(1));
        }
        viewer.command(TransportCommand::Pause).unwrap();
        let gap = shown.windows(2).map(|w| w[1] - w[0]).max();
        eprintln!("play {rest:?}: moving after {} ms, {} pictures, longest gap {gap:?} ms", shown[0], shown.len());
        waits.push(shown[0]);
    }
    viewer.retire();
    mostly_within(waits, 800);
}
