//! A real pointer drag in the viewer hides the agent's glow and it returns
//! when the drag ends: the press reaches the glow through the gizmo
//! surface's own listeners (no entity is read for it).
use super::*;
use crate::agent_glow::{Look, Scripts, Trigger, viewer_pressed};

#[gpui::test]
fn a_drag_in_the_viewer_hides_the_agent_glow(cx: &mut TestAppContext) {
    let mut s = stage(cx);
    viewer_pressed(false);
    let glow = tokens().agent_glow();
    let running = Scripts {
        running: 1,
        generation: 1,
    };
    let t0 = std::time::Instant::now();
    let mut trigger = Trigger::default();
    trigger.write(t0, running);
    let at = |ms: u64| t0 + std::time::Duration::from_millis(ms);
    let quiet = || crate::agent_glow::is_pressed();
    assert_eq!(trigger.tick(at(200), running, quiet(), &glow), Look::On);

    let (body, ..) = s.points();
    let from = s.point_of([body[0] + 30., body[1] + 30.]);
    s.vcx
        .simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
    let surface = s.surface.clone();
    settle(cx, move |cx| surface.read_with(cx, |g, _| g.idle()));
    assert!(quiet(), "a press in the viewer counts as a drag");
    assert_eq!(trigger.tick(at(260), running, quiet(), &glow), Look::Hidden);
    for dx in [8., 16., 24.] {
        s.vcx.simulate_mouse_move(
            from + point(px(dx), px(0.)),
            MouseButton::Left,
            Modifiers::none(),
        );
        let surface = s.surface.clone();
        settle(cx, move |cx| surface.read_with(cx, |g, _| g.idle()));
        assert_eq!(trigger.tick(at(300), running, quiet(), &glow), Look::Hidden);
    }
    s.vcx.simulate_mouse_up(
        from + point(px(24.), px(0.)),
        MouseButton::Left,
        Modifiers::none(),
    );
    let surface = s.surface.clone();
    settle(cx, move |cx| surface.read_with(cx, |g, _| g.idle()));
    assert!(!quiet(), "the release ends the drag");
    assert_eq!(trigger.tick(at(400), running, quiet(), &glow), Look::On);
    s.refresh(cx);
}
