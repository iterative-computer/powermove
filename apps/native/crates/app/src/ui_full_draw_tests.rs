//! Every step of the workspace shows what a full redraw of the window shows:
//! presses, focus moves, shortcuts and drags draw only the views they change
//! (P-ASKED), so a view left out would keep an old picture.
use super::*;
use gpui::{KeyDownEvent, Keystroke};

/// The frame a step left, then the same frame with every view drawn again.
fn compare(ws: &mut Workspace, step: &str, wrong: &mut Vec<String>) {
    let mut probe = Probe::start();
    // A published tree compiles in the background before its view shows it,
    // and showing it may publish again.
    loop {
        ws.settle(&mut probe, None);
        if ws.drain(&mut probe) == 0 {
            break;
        }
    }
    // Fades and springs run to their end: one still moving differs between
    // any two draws.
    comes_to_rest(ws, step);
    let shown = ws.vcx.update(|window, _| window.painted_primitives());
    ws.vcx.update(|window, _| window.refresh());
    ws.vcx.run_until_parked();
    let full = ws.vcx.update(|window, _| window.painted_primitives());
    let only = |a: &[String], b: &[String]| -> Vec<String> {
        let b: std::collections::HashSet<_> = b.iter().collect();
        a.iter().filter(|p| !b.contains(p)).take(2).cloned().collect()
    };
    let (stale, missing) = (only(&shown, &full), only(&full, &shown));
    if !stale.is_empty() || !missing.is_empty() || shown.len() != full.len() {
        wrong.push(format!(
            "{step}: {} drawn, {} in full\n  stale {stale:#?}\n  missing {missing:#?}",
            shown.len(),
            full.len()
        ));
    }
}

/// Delivers frames until the window asks for no more. An animation ends after
/// so much time and a slow machine draws fewer frames of it, so only many
/// frames over a long time mean a view that keeps asking. Time alone does not:
/// a run stopped for a minute (another lane's quiet timing) came back past
/// any limit in seconds.
fn comes_to_rest(ws: &mut Workspace, step: &str) {
    let start = Instant::now();
    let mut frames = 0;
    let mut asked = std::collections::BTreeMap::new();
    loop {
        for at in ws.vcx.update(|window, _| window.next_frame_askers()) {
            *asked.entry((at.file(), at.line())).or_insert(0) += 1;
        }
        if ws.vcx.update(|window, cx| window.simulate_next_frame(cx)) == 0 {
            return;
        }
        ws.vcx.run_until_parked();
        frames += 1;
        assert!(
            frames < 1000 || start.elapsed() < Duration::from_secs(30),
            "{step}: something never comes to rest, {frames} frames in {:?}, asked for by {asked:#?}",
            start.elapsed()
        );
        std::thread::sleep(Duration::from_millis(4));
    }
}

/// Up to `most` controls of a panel, spread over its painted ones.
fn controls(ws: &mut Workspace, panel: &str, most: usize) -> Vec<Point<Pixels>> {
    let Some(view) = ws.dock.views.borrow().get(panel).cloned() else {
        return vec![];
    };
    ws.vcx.update(|window, _| window.refresh());
    ws.vcx.run_until_parked();
    let Some(body) = ws.rect(panel) else {
        return vec![];
    };
    let ids = nodes(&view, &ws.vcx, |n| {
        !role(n).is_empty() || matches!(n.r#type.as_str(), "button" | "input")
    });
    let mut spots: Vec<Point<Pixels>> = vec![];
    for id in ids {
        if let Some(b) = painted(&view, &mut ws.vcx, id) {
            let c = b.center();
            if f32::from(c.y) > body.y + 40.
                && f32::from(c.y) < body.y + body.h
                && !spots.contains(&c)
            {
                spots.push(c);
            }
        }
    }
    let every = spots.len().div_ceil(most).max(1);
    spots.into_iter().step_by(every).collect()
}

fn press(ws: &mut Workspace, at: Point<Pixels>, down: bool) {
    if down {
        ws.vcx
            .simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
    } else {
        ws.vcx
            .simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
    }
}

fn key(ws: &mut Workspace, stroke: &str) {
    ws.vcx.simulate_event(KeyDownEvent {
        keystroke: Keystroke::parse(stroke).unwrap(),
        is_held: false,
        prefer_character_input: false,
    });
}

#[gpui::test]
fn a_step_shows_what_a_full_draw_shows(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let mut ws = workspace(cx).expect("the workspace opens");
    let ws = &mut ws;
    let mut wrong = vec![];
    compare(ws, "at rest", &mut wrong);
    let outside = point(px(864.), px(2.));
    let mut pressed = 0;
    for panel in ["inspector", "layer-effects", "color", "fxbrowser", "assets"] {
        ws.show_tab(panel);
        for (i, at) in controls(ws, panel, 5).into_iter().enumerate() {
            pressed += 1;
            ws.vcx.simulate_mouse_move(at, None, Modifiers::none());
            compare(ws, &format!("{panel} {i} hovered"), &mut wrong);
            press(ws, at, true);
            compare(ws, &format!("{panel} {i} pressed"), &mut wrong);
            // Let go beside it: nothing is clicked, the press still ends.
            ws.vcx
                .simulate_mouse_move(outside, MouseButton::Left, Modifiers::none());
            compare(ws, &format!("{panel} {i} dragged off"), &mut wrong);
            press(ws, outside, false);
            compare(ws, &format!("{panel} {i} let go"), &mut wrong);
            // The keys take the hover off, and move the focus.
            ws.vcx.simulate_mouse_move(at, None, Modifiers::none());
            key(ws, "f13");
            compare(ws, &format!("{panel} {i} key"), &mut wrong);
            ws.vcx.update(|window, cx| window.focus_next(cx));
            compare(ws, &format!("{panel} {i} focus next"), &mut wrong);
            ws.vcx.simulate_mouse_move(outside, None, Modifiers::none());
            ws.vcx.update(|window, cx| window.blur(cx));
            compare(ws, &format!("{panel} {i} blurred"), &mut wrong);
        }
    }
    assert!(pressed >= 15, "only {pressed} controls were pressed");
    for layer in ["l1", "l2", "l0"] {
        let Some(b) = ws.rows.get(layer).copied() else {
            continue;
        };
        let at = point(b.origin.x + px(12.), b.center().y);
        press(ws, at, true);
        compare(ws, &format!("row {layer} pressed"), &mut wrong);
        press(ws, at, false);
        let mut probe = Probe::start();
        ws.settle(&mut probe, None);
        ws.refresh(&mut probe, None);
        compare(ws, &format!("row {layer} selected"), &mut wrong);
    }
    for tab in ["assets", "layer-effects"] {
        ws.show_tab(tab);
        compare(ws, &format!("tab {tab}"), &mut wrong);
    }
    assert!(
        wrong.is_empty(),
        "{} steps kept an old picture:\n{}",
        wrong.len(),
        wrong.iter().take(12).cloned().collect::<Vec<_>>().join("\n")
    );
}

/// Rows stand where a full draw at the same offset puts them once a flick
/// comes to rest, and the panel scrolls as far as before it: rows left out
/// of a draw took less room than they do, so Effects moved up 8 points.
#[gpui::test]
fn a_flick_leaves_the_rows_where_a_full_draw_puts_them(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let mut ws = workspace(cx).expect("the workspace opens");
    let ws = &mut ws;
    let mut wrong = vec![];
    for panel in ["fxbrowser", "inspector", "layer-effects", "assets", "color"] {
        ws.show_tab(panel);
        let Some(at) = scroll_target(ws, panel, false) else {
            // Everything the Colour page has fits its panel.
            assert_eq!(panel, "color", "{panel} scrolls");
            continue;
        };
        let step = |ws: &mut Workspace, y: f32| {
            let d = point(px(0.), px(y));
            ws.vcx.simulate_event(wheel(at, d, TouchPhase::Moved, false));
            ws.vcx.run_until_parked();
        };
        let view = ws.dock.views.borrow()[panel].clone();
        let range = |ws: &Workspace| view.read_with(&ws.vcx, |v, _| v.test_scroll_ranges());
        let mut whole = None;
        for steps in [1, 2, 4, 8, 16] {
            // From the top, at rest.
            step(ws, 10_000.);
            ws.vcx.executor().advance_clock(Duration::from_millis(900));
            compare(ws, &format!("{panel} at the top"), &mut wrong);
            let whole = whole.get_or_insert_with(|| range(ws)).clone();
            for _ in 0..steps {
                step(ws, -120.);
            }
            compare(ws, &format!("{panel} flicked {steps} steps"), &mut wrong);
            let now = range(ws);
            if now != whole {
                wrong.push(format!("{panel} flicked {steps} steps: scrolls {now:?}, not {whole:?}"));
            }
        }
    }
    assert!(
        wrong.is_empty(),
        "{} flicks moved something:\n{}",
        wrong.len(),
        wrong.iter().take(12).cloned().collect::<Vec<_>>().join("\n")
    );
}

/// A flick shows complete rows however far it goes past what the panel had
/// recorded, and one of Properties, whose rows are all recorded as it begins,
/// draws the panel once.
#[gpui::test]
fn a_flick_shows_what_a_full_draw_shows(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let mut ws = workspace(cx).expect("the workspace opens");
    let ws = &mut ws;
    let mut wrong = vec![];
    for panel in ["inspector", "layer-effects", "fxbrowser", "assets"] {
        ws.show_tab(panel);
        let at = scroll_target(ws, panel, false).expect("the panel scrolls");
        let step = |ws: &mut Workspace, y: f32| {
            let d = point(px(0.), px(y));
            ws.vcx.simulate_event(wheel(at, d, TouchPhase::Moved, false));
            ws.vcx.run_until_parked();
        };
        let view = ws.dock.views.borrow()[panel].clone();
        for steps in [1, 2, 4, 8, 16] {
            // From the top, at rest.
            step(ws, 10_000.);
            ws.vcx.executor().advance_clock(Duration::from_millis(900));
            compare(ws, &format!("{panel} at the top"), &mut wrong);
            let renders = view.read_with(&ws.vcx, |v, _| v.renders);
            for _ in 0..steps {
                step(ws, -120.);
            }
            if panel == "inspector" {
                let drew = view.read_with(&ws.vcx, |v, _| v.renders) - renders;
                assert!(drew <= 1, "{steps} steps drew Properties {drew} times");
            }
            compare(ws, &format!("{panel} flicked {steps} steps"), &mut wrong);
        }
    }
    assert!(
        wrong.is_empty(),
        "{} steps kept an old picture:\n{}",
        wrong.len(),
        wrong.iter().take(12).cloned().collect::<Vec<_>>().join("\n")
    );
}

/// A page recorded whole by a flick shows what a full draw shows while a
/// panel is dragged over it, or is the page itself, before the scroll has
/// settled: as it is picked up, scrolled under the drag, and sent back or
/// dropped where the page takes another height.
#[gpui::test]
fn a_flicked_page_stays_whole_while_a_panel_is_dragged(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let mut ws = workspace(cx).expect("the workspace opens");
    let ws = &mut ws;
    let mut wrong = vec![];
    let flick = |ws: &mut Workspace, at: Point<Pixels>, y: f32| {
        for _ in 0..4 {
            let d = point(px(0.), px(y));
            ws.vcx.simulate_event(wheel(at, d, TouchPhase::Moved, false));
            ws.vcx.run_until_parked();
        }
    };
    let to = |ws: &mut Workspace, at: Point<Pixels>| {
        ws.vcx.simulate_mouse_move(at, MouseButton::Left, Modifiers::none());
        ws.vcx.run_until_parked();
    };
    for (dragged, drop) in [("assets", false), ("inspector", false), ("assets", true), ("inspector", true)] {
        let what = format!("{dragged} {}", if drop { "dropped" } else { "sent back" });
        ws.show_tab(dragged);
        ws.show_tab("inspector");
        let at = scroll_target(ws, "inspector", false).expect("Properties scrolls");
        flick(ws, at, 10_000.);
        ws.vcx.executor().advance_clock(Duration::from_millis(900));
        compare(ws, &format!("{what}: at the top"), &mut wrong);
        let top = scroll_position(ws, "inspector", false);
        flick(ws, at, -60.);
        assert_ne!(scroll_position(ws, "inspector", false), top, "{what}: scrolled");
        let tab = ws.editor.read_with(&ws.vcx, |e, _| e.tab_rect(dragged)).expect("a tab to drag");
        let hold = point(px(tab.x + tab.w / 2.), px(tab.y + tab.h / 2.));
        press(ws, hold, true);
        to(ws, hold + point(px(0.), px(30.)));
        assert!(ws.editor.read_with(&ws.vcx, |e, _| e.dragging_panel()), "{what}: a drag");
        compare(ws, &format!("{what}: picked up"), &mut wrong);
        // Low in Properties, or in the Project panel for Properties itself:
        // what is let go there docks below.
        let over = ws.rect(if dragged == "inspector" { "assets" } else { "inspector" }).expect("a panel");
        let over = point(px(over.x + over.w / 2.), px(over.y + over.h * 0.85));
        to(ws, over);
        compare(ws, &format!("{what}: over a panel"), &mut wrong);
        flick(ws, at, -60.);
        compare(ws, &format!("{what}: scrolled under the drag"), &mut wrong);
        flick(ws, at, 30.);
        let before = ws.rect("inspector").map(|r| (r.x, r.y, r.h));
        if drop {
            to(ws, over);
            press(ws, over, false);
        } else {
            key(ws, "escape");
            press(ws, over, false);
        }
        ws.vcx.run_until_parked();
        assert!(!ws.editor.read_with(&ws.vcx, |e, _| e.dragging_panel()), "{what}: the drag is over");
        compare(ws, &format!("{what}: let go"), &mut wrong);
        let after = ws.rect("inspector").map(|r| (r.x, r.y, r.h));
        assert_eq!(after != before, drop, "{what}: Properties stands {after:?}, stood {before:?}");
        let at = scroll_target(ws, "inspector", false).expect("Properties scrolls");
        flick(ws, at, -60.);
        compare(ws, &format!("{what}: scrolled after"), &mut wrong);
    }
    assert!(
        wrong.is_empty(),
        "{} steps kept an old picture:\n{}",
        wrong.len(),
        wrong.iter().take(12).cloned().collect::<Vec<_>>().join("\n")
    );
}
