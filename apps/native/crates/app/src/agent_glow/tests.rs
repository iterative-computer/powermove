use super::*;
use crate::mcp::agent_scripts::{is_aero_script, script};
use pm_model::Op;
use std::sync::Arc;

fn glow() -> AgentGlow {
    pm_design::Tokens::new(pm_design::Scheme::Dark, Default::default()).agent_glow()
}
fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}
fn change(origin: Origin, path: &[&str]) -> Change {
    let path: Vec<PathPart> = path.iter().map(|p| PathPart::Key((*p).into())).collect();
    Change {
        doc_id: 1,
        base_revision: 1,
        revision: 2,
        ops: Arc::from(vec![Op::Delete {
            path,
            id: "x".into(),
        }]),
        cause: ChangeCause::Write {
            label: "Edit".into(),
            origin,
            entry: None,
        },
    }
}
const RUNNING: Scripts = Scripts {
    running: 1,
    generation: 7,
};
const IDLE: Scripts = Scripts {
    running: 0,
    generation: 7,
};

#[test]
fn only_agent_writes_to_the_viewed_composition_count() {
    let layers = ["comps", "A", "layers"];
    assert!(writes_viewed(&change(Origin::Mcp, &layers), Some("A")));
    assert!(writes_viewed(&change(Origin::Agent, &layers), Some("A")));
    // Another composition, the person, an extension's panel.
    assert!(!writes_viewed(&change(Origin::Mcp, &layers), Some("B")));
    assert!(!writes_viewed(
        &change(Origin::Interface, &layers),
        Some("A")
    ));
    assert!(!writes_viewed(
        &change(Origin::Extension, &layers),
        Some("A")
    ));
    // Panels, media and the workspace are not the picture.
    assert!(!writes_viewed(
        &change(Origin::Mcp, &["panels", "p1"]),
        Some("A")
    ));
    assert!(!writes_viewed(
        &change(Origin::Mcp, &["media", "m1"]),
        Some("A")
    ));
    // A project kept at the root: its layers are the picture.
    assert!(writes_viewed(&change(Origin::Mcp, &["layers"]), None));
    assert!(!writes_viewed(&change(Origin::Mcp, &["comps", "A"]), None));
    // Undo is the person's.
    let mut undo = change(Origin::Mcp, &layers);
    undo.cause = ChangeCause::Undo {
        label: "Undo".into(),
    };
    assert!(!writes_viewed(&undo, Some("A")));
}

#[test]
fn a_short_script_never_lights_it() {
    let g = glow();
    let t0 = Instant::now();
    let mut trigger = Trigger::default();
    assert!(trigger.write(t0, RUNNING));
    assert_eq!(trigger.tick(t0 + ms(10), RUNNING, false, &g), Look::Off);
    // The script ends at 20 ms, before the 150 ms delay: never on, done.
    assert_eq!(trigger.tick(t0 + ms(60), IDLE, false, &g), Look::Off);
    assert!(!trigger.engaged());
    assert_eq!(trigger.tick(t0 + ms(200), IDLE, false, &g), Look::Off);
}

#[test]
fn an_edit_lights_it_after_the_delay_and_holds_for_the_tail() {
    let g = glow();
    let t0 = Instant::now();
    let mut trigger = Trigger::default();
    trigger.write(t0, RUNNING);
    assert_eq!(trigger.tick(t0 + ms(100), RUNNING, false, &g), Look::Off);
    assert_eq!(trigger.tick(t0 + ms(150), RUNNING, false, &g), Look::On);
    // Writing stopped but the script runs on (a render, a check): still on.
    assert_eq!(trigger.tick(t0 + ms(3000), RUNNING, false, &g), Look::On);
    // The script ends at 3 s: on through the tail, then off.
    assert_eq!(trigger.tick(t0 + ms(3050), IDLE, false, &g), Look::On);
    assert_eq!(trigger.tick(t0 + ms(3250), IDLE, false, &g), Look::On);
    assert_eq!(trigger.tick(t0 + ms(3350), IDLE, false, &g), Look::Off);
    assert!(!trigger.engaged());
}

#[test]
fn writes_outside_a_script_and_look_only_scripts_never_light_it() {
    let g = glow();
    let t0 = Instant::now();
    let mut trigger = Trigger::default();
    // A direct edit (no script running).
    assert!(!trigger.write(t0, IDLE));
    assert_eq!(trigger.tick(t0 + ms(500), RUNNING, false, &g), Look::Off);
    // A script that only reads or renders never calls write.
    assert_eq!(trigger.tick(t0 + ms(900), RUNNING, false, &g), Look::Off);
    assert!(!trigger.engaged());
}

#[test]
fn a_following_look_only_script_does_not_keep_it_on() {
    let g = glow();
    let t0 = Instant::now();
    let mut trigger = Trigger::default();
    trigger.write(t0, RUNNING);
    assert_eq!(trigger.tick(t0 + ms(200), RUNNING, false, &g), Look::On);
    // Its script ends; the next one (generation 8) only renders.
    let next = Scripts {
        running: 1,
        generation: 8,
    };
    assert_eq!(trigger.tick(t0 + ms(250), next, false, &g), Look::On);
    assert_eq!(trigger.tick(t0 + ms(600), next, false, &g), Look::Off);
    // Had it written, it would carry on at once.
    let mut trigger = Trigger::default();
    trigger.write(t0, RUNNING);
    trigger.tick(t0 + ms(200), RUNNING, false, &g);
    trigger.write(t0 + ms(260), next);
    assert_eq!(trigger.tick(t0 + ms(600), next, false, &g), Look::On);
}

#[test]
fn a_drag_scrub_or_playback_hides_it_and_it_returns() {
    let g = glow();
    let t0 = Instant::now();
    let mut trigger = Trigger::default();
    trigger.write(t0, RUNNING);
    assert_eq!(trigger.tick(t0 + ms(200), RUNNING, false, &g), Look::On);
    assert_eq!(trigger.tick(t0 + ms(250), RUNNING, true, &g), Look::Hidden);
    assert_eq!(trigger.tick(t0 + ms(900), RUNNING, false, &g), Look::On);
    // Quiet before it ever showed: stays off.
    let mut trigger = Trigger::default();
    trigger.write(t0, RUNNING);
    assert_eq!(trigger.tick(t0 + ms(200), RUNNING, true, &g), Look::Hidden);
}

#[test]
fn scripts_are_counted_while_they_run() {
    let before = scripts();
    let held = script();
    let during = scripts();
    assert!(during.running >= 1);
    assert!(during.generation > before.generation);
    drop(held);
    assert!(is_aero_script("script", r#"{"op":"run","args":{}}"#));
    assert!(!is_aero_script("script", r#"{"op":"types"}"#));
    assert!(!is_aero_script("edit", r#"{"op":"run"}"#));
}

#[test]
fn the_texture_is_premultiplied_dithered_and_falls_off() {
    let g = glow();
    let size = 256;
    let pixels = blob(size, g.color, g.ember, g.peak);
    let at = |x: usize, y: usize| &pixels[(y * size + x) * 4..(y * size + x) * 4 + 4];
    // Premultiplied: no channel exceeds alpha.
    assert!(
        pixels
            .chunks(4)
            .all(|p| p[0] <= p[3] && p[1] <= p[3] && p[2] <= p[3])
    );
    // Bright at the centre, gone at the rim.
    let centre = at(size / 2, size / 2)[3] as f32 / 255.;
    assert!((centre - g.peak).abs() < 0.02, "{centre}");
    assert_eq!(at(0, 0)[3], 0);
    // Along a radius the mean falls; the dither varies neighbours, so a
    // gradient never shows as flat bands of one value.
    let row: Vec<u8> = (size / 2..size).map(|x| at(x, size / 2)[3]).collect();
    let mean = |s: &[u8]| s.iter().map(|&v| v as f32).sum::<f32>() / s.len() as f32;
    let quarters: Vec<f32> = row.chunks(row.len() / 4).map(mean).collect();
    assert!(quarters.windows(2).all(|w| w[0] > w[1]), "{quarters:?}");
    let longest_run = row
        .chunk_by(|a, b| a == b)
        .filter(|r| r[0] > 0)
        .map(<[u8]>::len)
        .max()
        .unwrap();
    assert!(longest_run <= 6, "flat band of {longest_run} px");
    // The light cools from the agent's orange to its deeper red as it falls
    // off (dim orange reads as brown): green per unit of red drops outward.
    let green_share = |x: usize| {
        let p = at(x, size / 2);
        p[1] as f32 / p[0] as f32
    };
    let (core, tail) = (green_share(size / 2), green_share(size / 2 + size * 3 / 10));
    assert!(tail < core * 0.75, "core {core}, tail {tail}");
}
