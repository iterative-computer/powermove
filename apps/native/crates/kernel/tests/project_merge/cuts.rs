//! Cuts and gaps, made on both sides of a merge.

use pm_kernel::commands::timing::{TimeEdge, TimingCommand};

use super::*;

const REEL: &str = r##"{
  "id": "P", "name": "Test", "compId": "main", "created": 1,
  "assets": {"vid": {"id": "vid", "kind": "video", "name": "Interview.mov", "w": 10, "h": 10, "dur": 60, "fingerprint": "x"}},
  "comps": {
    "main": {"id": "main", "name": "Main", "w": 200, "h": 100, "fps": 25, "dur": 60, "bg": "#000000", "markers": [], "layers": []}
  }
}"##;

fn clip(id: &str, kind: &str, from: f64, dur: f64, track: u32) -> Command {
    let content = match kind {
        "video" | "audio" => r#"{"asset":"vid","trim":{"v":10,"kf":[],"expr":null}}"#,
        _ => "{}",
    };
    let Command::Layer(LayerCommand::Add(mut layer)) = add("main", id, kind, content) else {
        unreachable!()
    };
    (layer.from, layer.duration, layer.track) = (Some(from), Some(dur), Some(track));
    LayerCommand::Add(layer).into()
}

/// Four clips after each other with their sound, and titles over them.
fn reel() -> DocumentStore {
    let mut store = DocumentStore::new_untitled(parse(REEL).unwrap());
    for (n, id) in ["v1", "v2", "v3", "v4"].into_iter().enumerate() {
        let from = n as f64 * 4.;
        apply(&mut store, clip(id, "video", from, 4., 0));
        apply(
            &mut store,
            clip(&id.replace('v', "a"), "audio", from, 4., 0),
        );
    }
    apply(&mut store, clip("t1", "solid", 1., 2., 1));
    apply(&mut store, clip("t2", "solid", 9., 2., 1));
    apply(&mut store, key("v2", "k1", 5., 10.));
    apply(&mut store, key("v2", "k3", 7., 30.));
    store
}

fn key(layer: &str, id: &str, time: f64, value: f64) -> Command {
    KeyframeCommand::Add {
        layer_id: layer.into(),
        channel: "opacity".into(),
        time,
        key_id: id.into(),
        value: Some(Value::from(value)),
    }
    .into()
}

fn list(ids: &[&str]) -> Vec<String> {
    ids.iter().map(|id| (*id).to_owned()).collect()
}

fn split_at(ids: &[&str], time: f64, new: &[&str]) -> Command {
    TimingCommand::Split {
        layer_ids: list(ids),
        time,
        new_ids: list(new),
    }
    .into()
}

fn shift(ids: &[&str], delta: f64) -> Command {
    TimingCommand::Move {
        layer_ids: list(ids),
        delta,
    }
    .into()
}

/// Takes the start of a clip up to `time` out and closes the gap.
fn close(id: &str, time: f64) -> Command {
    TimingCommand::RippleTrim {
        layer_ids: list(&[id]),
        edge: TimeEdge::In,
        time,
    }
    .into()
}

fn case(ours: Vec<Command>, theirs: Vec<Command>) -> Case {
    let side = |edits: Vec<Command>| {
        let mut store = reel();
        edits.into_iter().for_each(|edit| apply(&mut store, edit));
        tree(&value(&store))
    };
    Case {
        base: side(vec![]),
        ours: side(ours),
        theirs: side(theirs),
    }
}

fn number(project: &Value, layer: &str, key: &str) -> f64 {
    at(project, layer)
        .unwrap()
        .get(key)
        .unwrap()
        .as_f64()
        .unwrap()
}

/// When a clip starts and ends, to a millisecond.
fn span(project: &Value, layer: &str) -> (f64, f64) {
    let from = number(project, layer, "from");
    let round = |t: f64| (t * 1000.).round() / 1000.;
    (round(from), round(from + number(project, layer, "dur")))
}

/// The times and values of a clip's opacity keyframes.
fn opacity(project: &Value, layer: &str) -> Vec<(f64, f64)> {
    let opacity = at(project, layer).unwrap().get("p").unwrap().get("opacity");
    let keys = opacity.unwrap().get("kf").unwrap().as_array().unwrap();
    let num = |key: &Value, of: &str| key.get(of).unwrap().as_f64().unwrap();
    keys.iter()
        .map(|k| ((num(k, "t") * 1000.).round() / 1000., num(k, "v")))
        .collect()
}

/// The clips over each other on one track.
fn overlaps(files: &Files) -> HashSet<(String, String)> {
    let mut clips: Vec<(String, String, f64, f64)> = Vec::new();
    for (path, bytes) in files.iter().filter(|(path, _)| path.contains("/layers/")) {
        let file = parse_bytes(bytes).unwrap();
        let layer = file.get("value").unwrap();
        let num = |key: &str| layer.get(key).and_then(Value::as_f64).unwrap_or(0.);
        let kind = layer.get("type").unwrap().as_str().unwrap();
        if kind == "group" {
            continue;
        }
        let kind = if kind == "audio" { "audio" } else { "video" };
        let (comp, _) = path.split_once("/layers/").unwrap();
        let group = layer.get("group").map(to_canonical_string);
        let track = format!("{comp} {group:?} {kind} {}", num("track"));
        let mut id = layer.get("id").unwrap().as_str().unwrap().to_owned();
        // A cut both made has one id in the merge.
        if let Some(cut) = layer.get("cutFrom") {
            let at = cut.get("at").unwrap().as_f64().unwrap();
            id = format!("{} at {at:.2}", cut.get("layer").unwrap().as_str().unwrap());
        }
        clips.push((track, id, num("from"), num("from") + num("dur")));
    }
    let mut out = HashSet::new();
    for (n, a) in clips.iter().enumerate() {
        for b in &clips[n + 1..] {
            if a.0 == b.0 && a.2 < b.3 - 1e-3 && b.2 < a.3 - 1e-3 {
                let (first, last) = if a.1 < b.1 {
                    (&a.1, &b.1)
                } else {
                    (&b.1, &a.1)
                };
                out.insert((first.clone(), last.clone()));
            }
        }
    }
    out
}

fn no_new_overlaps(case: &Case, merged: &Files) {
    let had: HashSet<_> = [&case.ours, &case.theirs]
        .into_iter()
        .flat_map(overlaps)
        .collect();
    let new: Vec<_> = overlaps(merged)
        .into_iter()
        .filter(|pair| !had.contains(pair))
        .collect();
    assert!(new.is_empty(), "over each other: {new:?}");
}

/// The merge without a question, checked from both sides.
fn clean(case: &Case) -> Value {
    let (merged, out) = case.check();
    assert_eq!(merged.conflicts, []);
    no_new_overlaps(case, &merged.files);
    for side in [&case.ours, &case.theirs, &merged.files] {
        let again = merge(side, &merged.files, side, &BTreeMap::new()).unwrap();
        assert_eq!(again, merged, "merging again changes nothing");
    }
    out
}

fn layers(project: &Value) -> usize {
    let main = project.get("comps").unwrap().get("main").unwrap();
    main.get("layers").unwrap().as_array().unwrap().len()
}

// ── Cuts ────────────────────────────────────────────────────────────────────

#[test]
fn the_same_cut_made_twice_is_one() {
    let case = case(
        vec![split_at(&["v2", "a2"], 6., &["m1", "m2"])],
        vec![split_at(&["v2", "a2"], 6., &["n1", "n2"])],
    );
    let out = clean(&case);
    assert_eq!(layers(&out), 12);
    assert_eq!((span(&out, "v2"), span(&out, "m1")), ((4., 6.), (6., 8.)));
    assert_eq!(opacity(&out, "m1").len(), opacity(&out, "v2").len());
    assert!(at(&out, "n1").is_none() && at(&out, "n2").is_none());
}

#[test]
fn a_change_to_a_clip_reaches_every_piece_of_it() {
    let case = case(
        vec![
            split_at(&["v2"], 5.4, &["m1"]),
            split_at(&["m1"], 6.6, &["m2"]),
        ],
        vec![
            glow("v2", "fx", None),
            set("v2", "position.x", 77., 5.),
            key("v2", "k2", 7.4, 55.),
            rename("v2", "Close-up"),
        ],
    );
    let out = clean(&case);
    for piece in ["v2", "m1", "m2"] {
        let layer = at(&out, piece).unwrap();
        assert_eq!(
            layer.get("fx").unwrap().as_array().unwrap().len(),
            1,
            "{piece}"
        );
        let x = layer
            .get("p")
            .unwrap()
            .get("position.x")
            .unwrap()
            .get("v")
            .unwrap();
        assert_eq!(x.as_f64(), Some(77.), "{piece}");
        assert!(
            text(&out, piece, "name").unwrap().starts_with("Close-up"),
            "{piece}"
        );
    }
    // At 7.4 s, 0.8 s into the last piece.
    assert!(
        opacity(&out, "m2").contains(&(0.8, 55.)),
        "{:?}",
        opacity(&out, "m2")
    );
    assert!(
        opacity(&out, "v2").contains(&(3.4, 55.)),
        "{:?}",
        opacity(&out, "v2")
    );
}

#[test]
fn a_cut_clip_that_was_moved_or_slipped_is_with_all_its_pieces() {
    let cut = || vec![split_at(&["t2"], 10., &["m1"])];
    let out = clean(&case(cut(), vec![shift(&["t2"], 20.)]));
    assert_eq!(
        (span(&out, "t2"), span(&out, "m1")),
        ((29., 30.), (30., 31.))
    );

    let slip = TimingCommand::Slip {
        layer_id: "v4".into(),
        source_in: 13.,
    };
    let cut = vec![split_at(&["v4"], 14., &["m1"])];
    let out = clean(&case(cut, vec![slip.into()]));
    let trim = |id: &str| {
        let trim = at(&out, id).unwrap().get("d").unwrap().get("trim").unwrap();
        trim.get("v").unwrap().as_f64().unwrap()
    };
    assert_eq!(
        (span(&out, "v4"), span(&out, "m1")),
        ((12., 14.), (14., 16.))
    );
    assert_eq!((trim("v4"), trim("m1")), (13., 15.));
}

#[test]
fn a_trim_past_a_cut_takes_what_is_behind_it() {
    let trim = |time| {
        TimingCommand::TrimOut {
            layer_ids: list(&["v4"]),
            time,
        }
        .into()
    };
    let cut = || vec![split_at(&["v4"], 14., &["m1"])];
    let out = clean(&case(cut(), vec![trim(15.)]));
    assert_eq!(
        (span(&out, "v4"), span(&out, "m1")),
        ((12., 14.), (14., 15.))
    );
    let out = clean(&case(cut(), vec![trim(13.)]));
    assert_eq!(span(&out, "v4"), (12., 13.));
    assert!(at(&out, "m1").is_none());
}

#[test]
fn different_cuts_of_a_clip_are_one_question() {
    let case = case(
        vec![split_at(&["v2", "a2"], 5., &["m1", "m2"])],
        vec![
            set("v2", "position.x", 77., 5.),
            split_at(&["v2", "a2"], 7., &["n1", "n2"]),
        ],
    );
    let (merged, _) = case.check();
    let conflict = one(&merged);
    assert_eq!(conflict.property.as_deref(), Some("Cut"));
    assert_eq!(
        conflict.said,
        ["Cut at 5 s", "Cut at 7 s"].map(|s| Some(s.to_owned()))
    );
    no_new_overlaps(&case, &merged.files);
    for (choice, end, piece, gone) in [
        (Choice::Ours, 5., "m1", "n1"),
        (Choice::Theirs, 7., "n1", "m1"),
    ] {
        let merged = case.all(choice);
        no_new_overlaps(&case, &merged.files);
        let out = case.accept(&merged);
        assert_eq!(span(&out, "v2"), (4., end));
        assert_eq!(span(&out, piece), (end, 8.));
        assert!(at(&out, gone).is_none());
        // What they did to the clip beside cutting it is no question.
        for piece in ["v2", piece] {
            let x = at(&out, piece).unwrap().get("p").unwrap().get("position.x");
            assert_eq!(x.unwrap().get("v").unwrap().as_f64(), Some(77.));
        }
    }
}

#[test]
fn another_cut_beside_the_same_one_is_taken() {
    let case = case(
        vec![split_at(&["v2"], 5., &["m1"])],
        vec![
            split_at(&["v2"], 5., &["n1"]),
            split_at(&["n1"], 7., &["n2"]),
        ],
    );
    let out = clean(&case);
    assert_eq!(layers(&out), 12);
    assert_eq!((span(&out, "m1"), span(&out, "n2")), ((5., 7.), (7., 8.)));
}

#[test]
fn a_clip_cut_while_it_was_deleted_is_one_question() {
    let case = case(vec![split_at(&["v2"], 5., &["m1"])], vec![delete("v2")]);
    let (merged, _) = case.check();
    assert_eq!(one(&merged).kind, ConflictKind::Deleted);
    let out = case.accept(&case.all(Choice::Ours));
    assert!(at(&out, "v2").is_some() && at(&out, "m1").is_some());
    let out = case.accept(&case.all(Choice::Theirs));
    assert!(at(&out, "v2").is_none() && at(&out, "m1").is_none());
}

#[test]
fn a_piece_taken_out_stays_out() {
    let case = case(
        vec![split_at(&["v2"], 5., &["m1"]), delete("m1")],
        vec![set("v2", "position.x", 77., 5.)],
    );
    let out = clean(&case);
    assert_eq!(span(&out, "v2"), (4., 5.));
    assert_eq!(layers(&out), 10);
}

#[test]
fn only_a_cut_says_what_it_was_cut_from() {
    let says = |files: &Files| -> Vec<String> {
        let of = files
            .iter()
            .filter(|(_, bytes)| String::from_utf8_lossy(bytes).contains("cutFrom"));
        of.map(|(path, _)| path.clone()).collect()
    };
    let duplicate = LayerCommand::Duplicate {
        layer_ids: list(&["m1"]),
        new_ids: list(&["copy"]),
    };
    let case = case(
        vec![split_at(&["v2"], 5., &["m1"]), duplicate.into()],
        vec![shift(&["t2"], 1.), glow("v1", "fx", None)],
    );
    assert_eq!(says(&case.theirs), Vec::<String>::new());
    assert_eq!(says(&case.ours), ["comps/main/layers/m1.json"]);
}

/// The released app keeps what it doesn't know, so a copy it makes of a piece
/// says it was cut too.
#[test]
fn a_copy_that_says_it_was_cut_is_a_clip_of_its_own() {
    for clip in ["v2", "t2"] {
        let time = if clip == "v2" { 6. } else { 10. };
        let mut case = case(
            vec![split_at(&[clip], time, &["m1"])],
            vec![glow(clip, "fx", None)],
        );
        let mut project = join(&case.ours, &Value::Null).unwrap();
        let mut copy = at(&project, "m1").unwrap().clone();
        let layer = copy.as_object_mut().unwrap();
        layer.insert("id", "copy".into());
        layer.insert("from", 30_f64.into());
        let comps = project.as_object_mut().unwrap().get_mut("comps").unwrap();
        let main = comps.as_object_mut().unwrap().get_mut("main").unwrap();
        let layers = main.as_object_mut().unwrap().get_mut("layers").unwrap();
        layers.as_array_mut().unwrap().insert(0, copy.clone());
        case.ours = tree(&project);
        let out = clean(&case);
        assert_eq!(at(&out, "copy"), Some(&copy));
        for piece in [clip, "m1"] {
            let effects = at(&out, piece).unwrap().get("fx").unwrap();
            assert_eq!(effects.as_array().unwrap().len(), 1, "{piece}");
        }
    }
}

// ── The same thing added twice ──────────────────────────────────────────────

#[test]
fn what_both_added_alike_is_there_once() {
    let edits = |name: &str| {
        let id = format!("{name}title");
        let title = rename(&id, "Title");
        vec![
            clip(&id, "solid", 20., 2., 1),
            title,
            glow(&id, &format!("{name}fx"), None),
        ]
    };
    let out = clean(&case(edits("m"), edits("n")));
    assert_eq!(layers(&out), 11);
    let fx = at(&out, "mtitle").unwrap().get("fx").unwrap();
    assert_eq!(fx.as_array().unwrap().len(), 1);

    // Not where they differ, and not two of one person's own.
    let named = |id: &str, from: f64| [clip(id, "solid", from, 2., 1), rename(id, "Title")];
    let two = named("m1", 20.)
        .into_iter()
        .chain(named("m2", 24.))
        .chain(named("m3", 24.));
    let out = clean(&case(two.collect(), named("n1", 30.).into()));
    assert_eq!(layers(&out), 14);
}

#[test]
fn an_effect_both_added_alike_is_there_once() {
    let fx = |out: &Value| {
        let fx = at(out, "v1")
            .unwrap()
            .get("fx")
            .unwrap()
            .as_array()
            .unwrap();
        fx.len()
    };
    let out = clean(&case(
        vec![glow("v1", "m", None)],
        vec![glow("v1", "n", None)],
    ));
    assert_eq!(fx(&out), 1);
    let changed = vec![glow("v1", "n", None), {
        EffectCommand::Set {
            layer_id: "v1".into(),
            effect: "n".into(),
            patch: EffectPatch {
                enabled: Some(false),
                ..EffectPatch::default()
            },
        }
        .into()
    }];
    let out = clean(&case(vec![glow("v1", "m", None)], changed));
    assert_eq!(fx(&out), 2);
}

// ── Gaps ────────────────────────────────────────────────────────────────────

#[test]
fn what_was_added_after_a_closed_gap_is_asked_about_once() {
    let case = case(
        vec![close("v2", 6.)],
        vec![
            clip("new", "solid", 12., 1., 1),
            clip("more", "solid", 14., 1., 1),
            clip("before", "solid", 3.2, 0.5, 2),
        ],
    );
    let (merged, out) = case.check();
    let conflict = one(&merged);
    assert_eq!(conflict.kind, ConflictKind::Gap);
    assert_eq!(conflict.chosen, Some(Choice::Ours));
    let gap = conflict.ours.as_ref().unwrap();
    let num = |key: &str| gap.get(key).unwrap().as_f64().unwrap();
    assert_eq!((num("by"), num("gaps")), (-2., 1.));
    // Moved, until someone says otherwise.
    assert_eq!(
        (span(&out, "new"), span(&out, "more")),
        ((10., 11.), (12., 13.))
    );
    assert_eq!(span(&out, "before"), (3.2, 3.7));
    for (choice, from) in [(Choice::Ours, 10.), (Choice::Theirs, 12.)] {
        let merged = case.all(choice);
        no_new_overlaps(&case, &merged.files);
        let out = case.accept(&merged);
        assert_eq!(span(&out, "new").0, from);
        assert_eq!(span(&out, "v3"), (6., 10.));
    }
}

#[test]
fn a_clip_moved_after_a_closed_gap_is_part_of_the_question() {
    let case = case(vec![close("v2", 6.)], vec![shift(&["t2"], 4.)]);
    let (merged, out) = case.check();
    assert_eq!(one(&merged).kind, ConflictKind::Gap);
    assert_eq!(span(&out, "t2"), (11., 13.));
    let out = case.accept(&case.all(Choice::Theirs));
    assert_eq!(span(&out, "t2"), (13., 15.));
}

#[test]
fn gaps_closed_on_both_sides_are_both_closed() {
    let case = case(vec![close("v1", 1.)], vec![close("v3", 10.)]);
    let (merged, out) = case.check();
    assert_eq!(merged.conflicts, []);
    assert_eq!(span(&out, "v2"), (3., 7.));
    assert_eq!(span(&out, "v3"), (7., 9.));
    assert_eq!(span(&out, "v4"), (9., 13.));
    no_new_overlaps(&case, &merged.files);
}

#[test]
fn a_gap_closed_on_both_sides_is_closed_once() {
    let out = clean(&case(vec![close("v2", 6.)], vec![close("v2", 6.)]));
    assert_eq!(span(&out, "v4"), (10., 14.));
}

/// A ripple on the pictures' track leaves the titles, and what the other side
/// put with them, where they are.
#[test]
fn a_gap_closed_on_one_track_moves_only_what_is_on_it() {
    let close = TimingCommand::InTracks {
        lanes: Vec::new(),
        command: Box::new(TimingCommand::RippleTrim {
            layer_ids: list(&["v2"]),
            edge: TimeEdge::In,
            time: 6.,
        }),
    };
    let theirs = vec![
        clip("title", "solid", 12., 1., 1),
        clip("shot", "video", 16., 1., 0),
    ];
    let case = case(vec![close.into()], theirs);
    let (merged, out) = case.check();
    assert_eq!(one(&merged).kind, ConflictKind::Gap);
    assert_eq!((span(&out, "shot").0, span(&out, "title").0), (14., 12.));
    assert_eq!((span(&out, "v4").0, span(&out, "a4").0), (10., 12.));
}

#[test]
fn clips_put_in_one_place_are_not_over_each_other() {
    let case = case(
        vec![
            clip("mine", "solid", 20., 4., 1),
            clip("mine2", "solid", 24., 4., 1),
        ],
        vec![clip("their", "solid", 22., 4., 1)],
    );
    let out = clean(&case);
    assert_eq!(number(&out, "mine", "track"), 1.);
    assert_eq!(number(&out, "their", "track"), 2.);
}

// ── An answer is kept ───────────────────────────────────────────────────────

/// The questions of `case` answered by `choose`, until nothing is asked;
/// how often each was asked.
fn answered(
    case: &Case,
    mut choose: impl FnMut(usize, &Conflict) -> Choice,
) -> (Merged, Vec<Conflict>) {
    let (mut choices, mut asked) = (BTreeMap::new(), Vec::new());
    for _ in 0..10 {
        let merged = case.with(&choices);
        case.accept(&merged);
        if merged.conflicts.is_empty() {
            return (merged, asked);
        }
        for conflict in merged.conflicts {
            assert!(
                !choices.contains_key(&conflict.id),
                "asked again: {conflict:#?}"
            );
            choices.insert(conflict.id.clone(), choose(asked.len(), &conflict));
            asked.push(conflict);
        }
    }
    panic!("it keeps asking");
}

#[test]
fn answers_that_do_not_go_together_are_asked_again_as_one() {
    // The group is renamed here and deleted there, where a layer also went
    // into it.
    let case = Case::new(
        vec![
            rename("g1", "Kept"),
            into_group("a", Some("g1")),
            rename("a", "Mine"),
        ],
        vec![
            into_group("a", Some("g2")),
            rename("a", "Theirs"),
            delete("g1"),
        ],
    );
    for picks in 0..8 {
        let (merged, asked) = answered(&case, |n, _| {
            if picks >> n & 1 == 0 {
                Choice::Ours
            } else {
                Choice::Theirs
            }
        });
        let out = joined(&merged);
        // The last answer about a value is the one that holds.
        for conflict in &asked {
            let later = asked
                .iter()
                .rev()
                .find(|c| c.file == conflict.file && c.path == conflict.path);
            let place = conflict.path.is_empty() || conflict.kind == ConflictKind::Moved;
            if place || later.is_none_or(|c| c.id != conflict.id) {
                continue;
            }
            let n = asked.iter().position(|c| c.id == conflict.id).unwrap();
            let want = if picks >> n & 1 == 0 {
                &conflict.ours
            } else {
                &conflict.theirs
            };
            let held = parse_bytes(&merged.files[&conflict.file]).unwrap();
            assert_eq!(
                value_at(&held, &conflict.path),
                want.as_ref(),
                "{picks}: {asked:#?}"
            );
        }
        assert!(at(&out, "a").is_some());
    }
}

#[test]
fn two_answers_that_make_a_loop_are_asked_again() {
    let case = Case::new(
        vec![parent("a", Some("b"))],
        vec![parent("a", Some("c")), parent("b", Some("a"))],
    );
    for picks in 0..8 {
        answered(&case, |n, _| {
            if picks >> n & 1 == 0 {
                Choice::Ours
            } else {
                Choice::Theirs
            }
        });
    }
}

// ── Random editing ──────────────────────────────────────────────────────────

/// One thing an editor does on the timeline.
fn trim(project: &Value, dice: &mut Dice) -> Command {
    let main = project.get("comps").unwrap().get("main").unwrap();
    let ids: Vec<String> = main
        .get("layers")
        .and_then(Value::as_array)
        .unwrap()
        .iter()
        .filter_map(|l| Some(l.get("id")?.as_str()?.to_owned()))
        .collect();
    let new = |dice: &mut Dice| format!("n{:x}", dice.roll(usize::MAX));
    let id = dice.pick(&ids);
    let whole = |v: f64| (v * 25.).round() / 25.;
    let (from, dur) = (number(project, &id, "from"), number(project, &id, "dur"));
    let inside = whole(from + dur * (1 + dice.roll(3)) as f64 / 4.);
    let edge = [TimeEdge::In, TimeEdge::Out][dice.roll(2)];
    match dice.roll(24) {
        0..=4 => split_at(&[&id], inside, &[&new(dice)]),
        5 => shift(&[&id], [-1., 1., 6., 20.][dice.roll(4)]),
        6 => TimingCommand::TrimIn {
            layer_ids: vec![id],
            time: inside,
        }
        .into(),
        7 => TimingCommand::TrimOut {
            layer_ids: vec![id],
            time: inside,
        }
        .into(),
        8..=10 => TimingCommand::RippleTrim {
            layer_ids: vec![id],
            edge,
            time: inside,
        }
        .into(),
        11 => key(&id, &new(dice), inside, dice.roll(100) as f64),
        12 => set(&id, "position.x", dice.roll(100) as f64, inside),
        13 => clip(
            &new(dice),
            ["solid", "video"][dice.roll(2)],
            dice.roll(20) as f64,
            2.,
            dice.roll(3) as u32,
        ),
        14 => delete(&id),
        15 => TimingCommand::Slip {
            layer_id: id,
            source_in: dice.roll(20) as f64,
        }
        .into(),
        16 => TimingCommand::Roll {
            layer_id: id,
            edge,
            time: inside,
        }
        .into(),
        17 => TimingCommand::Slide {
            layer_id: id,
            delta: [-0.4, 0.4, 1.][dice.roll(3)],
        }
        .into(),
        18 => TimingCommand::SetSpeed {
            layer_id: id,
            speed: [0.5, 2.][dice.roll(2)],
            ripple: dice.roll(2) == 0,
            keep_pitch: None,
        }
        .into(),
        19 | 20 => {
            let new_ids = ids.iter().map(|_| new(dice)).collect();
            TimingCommand::Split {
                layer_ids: ids,
                time: inside,
                new_ids,
            }
            .into()
        }
        21 | 22 => TimingCommand::InTracks {
            lanes: Vec::new(),
            command: Box::new(TimingCommand::RippleTrim {
                layer_ids: vec![id],
                edge,
                time: inside,
            }),
        }
        .into(),
        _ => rename(&id, &new(dice)),
    }
}

fn editing(seeds: std::ops::Range<u64>, most: usize) {
    let start = value(&reel());
    let (mut clean, mut asked, mut gaps, mut cuts) = (0, 0, 0, 0);
    for seed in seeds {
        let [ours, theirs] = [1, 2].map(|side| {
            let mut store = DocumentStore::new_untitled(start.clone());
            let mut dice = Dice(seed.wrapping_mul(1_000_003).wrapping_add(side));
            let (mut left, mut project) = (1 + dice.roll(most), value(&store));
            for _ in 0..most * 6 {
                let edit = trim(&project, &mut dice);
                if left > 0 && store.transact("Edit", Origin::Interface, &[edit]).is_ok() {
                    project = value(&store);
                    left -= 1;
                }
            }
            tree(&project)
        });
        let case = Case {
            base: tree(&start),
            ours,
            theirs,
        };
        let result = std::panic::catch_unwind(|| {
            let (merged, _) = case.check();
            no_new_overlaps(&case, &merged.files);
            let twice = merge(&case.theirs, &merged.files, &case.theirs, &BTreeMap::new()).unwrap();
            assert_eq!(twice.files, merged.files, "merging again changes nothing");
            let mut dice = Dice(seed);
            for choice in [Some(Choice::Ours), Some(Choice::Theirs), None] {
                let (done, _) = answered(&case, |_, _| {
                    choice
                        .clone()
                        .unwrap_or([Choice::Ours, Choice::Theirs][dice.roll(2)].clone())
                });
                no_new_overlaps(&case, &done.files);
            }
            merged.conflicts
        });
        let conflicts = result.unwrap_or_else(|_| panic!("seed {seed}"));
        if conflicts.is_empty() {
            clean += 1;
        } else {
            asked += 1;
        }
        gaps += conflicts
            .iter()
            .filter(|c| c.kind == ConflictKind::Gap)
            .count();
        cuts += conflicts
            .iter()
            .filter(|c| c.property.as_deref() == Some("Cut"))
            .count();
    }
    println!("{clean} without a question, {asked} with; {gaps} gaps, {cuts} cuts");
    assert!(clean > 0 && asked > 0 && gaps > 0 && cuts > 0);
}

#[test]
fn random_timeline_edits_a() {
    editing(2500..2650, 3);
}

#[test]
fn random_timeline_edits_b() {
    editing(5050..5130, 8);
}
