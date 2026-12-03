use super::*;

const RATE: f64 = 16000.;

fn w(text: &str, start: f64, end: f64) -> Word {
    Word {
        text: text.into(),
        start,
        end,
        confidence: None,
    }
}
/// Room tone, then `parts` laid over it: (start, end, kind) where kind is
/// "voice" (a vowel-like tone that glides, as a word does), "hum" (a held
/// level-pitched tone, as "uhh"), or "hiss" (unvoiced noise at speaking level).
fn sound(seconds: f64, parts: &[(f64, f64, &str)]) -> Vec<f32> {
    let n = (seconds * RATE) as usize;
    let mut seed = 7u32;
    let mut noise = move || {
        seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
        (f64::from((seed >> 9) & 0xffff) / 32768. - 1.) as f32
    };
    let mut pcm: Vec<f32> = (0..n).map(|_| noise() * 0.0008).collect();
    for &(a, b, kind) in parts {
        let (x, y) = ((a * RATE) as usize, ((b * RATE) as usize).min(n));
        let mut phase = 0f64;
        for (k, v) in pcm[x..y].iter_mut().enumerate() {
            let t = k as f64 / RATE;
            let hz = match kind {
                // A word's pitch moves through it.
                "voice" => 140. + 60. * (t * 7.).sin(),
                _ => 118.,
            };
            phase += 2. * std::f64::consts::PI * hz / RATE;
            *v += match kind {
                "hiss" => noise() * 0.25,
                _ => (0.25 * phase.sin() + 0.08 * (2. * phase).sin()) as f32,
            };
        }
    }
    pcm
}
fn read(pcm: &[f32]) -> (Levels, Room, Vec<bool>) {
    let levels = Levels::from_pcm(pcm, RATE);
    let room = room(&levels);
    let quiet = quiet_steps(&levels, &room);
    (levels, room, quiet)
}

#[test]
fn levels_and_room_follow_the_recording() {
    let pcm = sound(4., &[(0.5, 1.5, "voice"), (2.5, 3.5, "voice")]);
    let (levels, room, quiet) = read(&pcm);
    assert_eq!(levels.rms.len(), 200);
    assert!((levels.step - 0.02).abs() < 1e-9);
    assert!(room.room_db < -60., "{room:?}");
    assert!(room.speech_db > -20., "{room:?}");
    assert!(quiet[levels.index(2.0)] && !quiet[levels.index(1.0)]);
}

#[test]
fn a_gap_is_quiet_or_holds_sound_no_word_explains() {
    // "hello <quiet> there <sound nobody transcribed> friend"
    let pcm = sound(
        6.,
        &[
            (0.2, 0.7, "voice"),
            (1.5, 2.0, "voice"),
            (2.6, 3.0, "voice"),
            (3.8, 4.3, "voice"),
        ],
    );
    let (levels, room, _) = read(&pcm);
    let words = [
        w("hello", 0.2, 0.7),
        w("there", 1.5, 2.0),
        w("friend", 3.8, 4.3),
    ];
    let gaps = gaps(&words, &levels, &room, GAP_SECONDS);
    let between: Vec<&Gap> = gaps
        .iter()
        .filter(|g| g.after_word.is_some() && g.before_word.is_some())
        .collect();
    assert_eq!(between.len(), 2, "{gaps:#?}");
    assert_eq!(
        (between[0].after_word, between[0].before_word),
        (Some(0), Some(1))
    );
    assert!(between[0].sound.runs.is_empty(), "quiet: {:?}", between[0]);
    let s = &between[1].sound;
    assert_eq!(s.runs.len(), 1, "{s:?}");
    assert!(
        (s.runs[0].start - 2.6).abs() <= 0.03 && (s.runs[0].end - 3.0).abs() <= 0.03,
        "{s:?}"
    );
    // The head and tail of the recording are gaps too.
    assert!(
        gaps.iter()
            .any(|g| g.after_word.is_none() && g.before_word == Some(0))
            == (0.2 >= GAP_SECONDS)
    );
    assert!(
        gaps.iter()
            .any(|g| g.after_word == Some(2) && g.before_word.is_none())
    );
}

#[test]
fn a_long_wordless_stretch_with_speech_is_a_hole_and_its_words_go_back() {
    let pcm = sound(
        8.,
        &[
            (0.2, 0.7, "voice"),
            (2.0, 3.0, "voice"),
            (5.5, 6.0, "voice"),
        ],
    );
    let (levels, room, _) = read(&pcm);
    let words = [w("one", 0.2, 0.7), w("four", 5.5, 6.0)];
    let gaps = gaps(&words, &levels, &room, GAP_SECONDS);
    let holes = holes(&gaps);
    assert_eq!(holes.len(), 1, "{holes:?}");
    assert!(
        (holes[0].start - 1.7).abs() <= 0.05 && (holes[0].end - 3.3).abs() <= 0.05,
        "{holes:?}"
    );
    // Heard on its own: two words inside, one that overlaps "four", one tag.
    let heard = vec![
        w("two", 2.0, 2.4),
        w("three", 2.5, 3.0),
        w("four", 5.5, 6.0),
        w("[music]", 2.0, 3.0),
    ];
    let back = recovered(&words, holes[0], heard);
    let texts: Vec<&str> = back.iter().map(|w| w.text.as_str()).collect();
    assert_eq!(texts, ["two", "three"]);
    // A short pause inside a sentence is not a hole, nor is a quiet wait.
    let quiet = sound(8., &[(0.2, 0.7, "voice"), (5.5, 6.0, "voice")]);
    let (levels, room, _) = read(&quiet);
    assert!(super::holes(&super::gaps(&words, &levels, &room, GAP_SECONDS)).is_empty());
}

#[test]
fn fillers_are_found_by_word_and_by_sound() {
    let pcm = sound(
        9.,
        &[
            (0.2, 0.7, "voice"),
            (1.0, 1.4, "voice"),
            // A held "uhh" the transcript left out.
            (2.0, 2.5, "hum"),
            (3.2, 3.7, "voice"),
            // A breath-like hiss: not a filler.
            (4.3, 4.6, "hiss"),
            (5.3, 5.8, "voice"),
            // "a" drawn out on one pitch.
            (6.3, 6.8, "hum"),
            (7.3, 7.8, "voice"),
        ],
    );
    let (levels, room, _) = read(&pcm);
    let words = [
        w("So,", 0.2, 0.7),
        w("um,", 1.0, 1.4),
        w("today", 3.2, 3.7),
        w("we", 5.3, 5.8),
        w("a", 6.3, 6.8),
        w("go", 7.3, 7.8),
    ];
    let gaps = gaps(&words, &levels, &room, 0.15);
    let found = fillers(&words, &gaps, &levels, &pcm, RATE);
    let at = |t: f64| found.iter().find(|f| f.start <= t && t <= f.end);
    let um = at(1.2).expect("transcript um");
    assert_eq!((um.by, um.word), ("transcript", Some(1)));
    let uh = at(2.25).expect("the hum nobody transcribed");
    assert_eq!((uh.by, uh.text.as_deref()), ("sound", None));
    assert!(
        uh.confidence >= 0.5 && uh.pitch_hz.is_some_and(|hz| (hz - 118.).abs() < 8.),
        "{uh:?}"
    );
    assert!(at(4.45).is_none(), "a hiss is not a filler: {found:?}");
    let drawn = at(6.5).expect("a drawn-out a");
    assert_eq!((drawn.by, drawn.word), ("sound", Some(4)));
    // Words whose pitch moves are not fillers.
    assert!(at(3.45).is_none() && at(0.45).is_none(), "{found:?}");
}

#[test]
fn restarts_retakes_stumbles_and_cues_are_located() {
    let text = "So what I, what I started... So what I started doing is crypt cryptography. Okay, okay. Sorry, let me start over.";
    let words: Vec<Word> = text
        .split(' ')
        .enumerate()
        .map(|(i, t)| w(t, i as f64 * 0.4, i as f64 * 0.4 + 0.3))
        .collect();
    let (order, found) = restarts(&words);
    assert_eq!(order.len(), words.len());
    assert!(
        found.contains(&Restart {
            at: 0,
            length: 3,
            next: 6,
            again: None
        }),
        "{found:?}"
    );
    assert!(
        found
            .iter()
            .any(|r| r.length == 1 && words[order[r.at]].text == "crypt"),
        "{found:?}"
    );
    let levels = Levels::from_pcm(&sound(10., &[(0., 10., "voice")]), RATE);
    let groups = retakes(&words, &levels);
    let restart = groups
        .iter()
        .find(|g| g.kind == "restart")
        .expect("restart group");
    assert_eq!(restart.deliveries[0].text, "So what I, what I started...");
    assert_eq!(restart.deliveries[1].text, "So what I");
    assert!(restart.deliveries.iter().all(|d| d.level_db.is_some()));
    assert!(
        groups
            .iter()
            .any(|g| g.kind == "stumble" && g.deliveries[0].text == "crypt"),
        "{groups:#?}"
    );
    assert!(
        groups
            .iter()
            .any(|g| g.kind == "repeat" && g.phrase == "Okay,"),
        "{groups:#?}"
    );
    assert_eq!(restart.confidence, "high");
    // A phrase that comes back after its sentence finished is a repeat,
    // possibly deliberate: "…in the kitchen. Like it charges in the kitchen."
    let clarified: Vec<Word> = ["it", "sits", "in", "the", "kitchen.", "Like", "it", "charges", "in", "the", "kitchen."]
        .iter()
        .enumerate()
        .map(|(i, t)| w(t, i as f64 * 0.4, i as f64 * 0.4 + 0.3))
        .collect();
    let g = retakes(&clarified, &levels);
    let kitchen = g.iter().find(|g| g.phrase.contains("the kitchen")).expect("found");
    assert_eq!((kitchen.kind, kitchen.confidence), ("repeat", "low"), "{g:#?}");
    assert!(kitchen.note.is_some_and(|n| n.contains("possibly deliberate")));
    // Phrases far apart are not restarts.
    let far: Vec<Word> = ["we", "can", "go", "x", "we", "can", "go"]
        .iter()
        .enumerate()
        .map(|(i, t)| w(t, i as f64 * 8., i as f64 * 8. + 0.3))
        .collect();
    assert!(restarts(&far).1.is_empty());
    let cues = cues(&words);
    let said: Vec<&str> = cues.iter().map(|c| c["text"].as_str().unwrap()).collect();
    assert_eq!(said, ["Sorry,", "let me start over."], "{cues:?}");
}

fn clip<'a>(
    words: &'a [Word],
    levels: &'a Levels,
    quiet: &'a [bool],
    source: &'a dyn Fn(f64) -> f64,
) -> Clip<'a> {
    Clip {
        words,
        levels,
        quiet,
        sound_db: room(levels).sound_db,
        source,
        from: 0.,
        end: levels.duration(),
        fps: 30.,
    }
}

#[test]
fn a_cut_edge_in_a_sounding_word_snaps_onto_quiet_or_is_held() {
    // "alpha" sounds 1.0–1.5 s though its timing says to 1.7 s; "beta" 1.8–2.8.
    let pcm = sound(4., &[(1.0, 1.5, "voice"), (1.8, 2.8, "voice")]);
    let (levels, _, quiet) = read(&pcm);
    let words = [w("alpha", 1.0, 1.7), w("beta", 1.8, 2.8)];
    let same = |t: f64| t;
    let c = clip(&words, &levels, &quiet, &same);
    // Inside the word's timing but on measured quiet: kept.
    assert_eq!(place_edge(&c, 1.62), Placed::Kept);
    assert_eq!(place_edge(&c, 3.3), Placed::Kept);
    // 1.46 s is in "alpha" while it sounds; quiet starts a frame or two on.
    match place_edge(&c, 1.46) {
        Placed::Snapped { to, word } => {
            assert_eq!(word, "“alpha”");
            assert!(to > 1.5 && to - 1.46 <= SNAP_LIMIT + 1e-6, "{to}");
            assert!(c.quiet_at(to));
        }
        other => panic!("{other:?}"),
    }
    // The middle of "beta": quiet is over half a second away either side.
    match place_edge(&c, 2.3) {
        Placed::Held {
            word,
            quiet_before,
            quiet_after,
            db,
        } => {
            assert_eq!(word, "“beta”");
            assert!(db > -20.);
            assert!(
                quiet_after.is_some_and(|t| (t - 2.83).abs() < 0.05),
                "{quiet_after:?}"
            );
            assert!(
                quiet_before.is_some_and(|t| (t - 1.77).abs() < 0.05),
                "{quiet_before:?}"
            );
        }
        other => panic!("{other:?}"),
    }
    // Speech the transcript has no word for is not cut into either.
    let missed = sound(4., &[(1.0, 2.0, "voice")]);
    let (levels, _, quiet) = read(&missed);
    let c = clip(&[], &levels, &quiet, &same);
    match place_edge(&c, 1.5) {
        Placed::Held { word, .. } => assert_eq!(word, "sound at speaking level no word explains"),
        other => panic!("{other:?}"),
    }
    assert!(matches!(place_edge(&c, 1.95), Placed::Snapped { .. }));
}

/// Words said in one breath: "but" runs into "um" with only a 30 ms dip of
/// room tone (no quiet run an edge could sit in). The edge goes at the dip;
/// where the voice never dips the edge is held, named for the two words, not
/// as sound no word explains. The media's first moment is always an edge.
#[test]
fn an_edge_between_words_said_in_one_breath_goes_at_their_dip() {
    let pcm = sound(
        4.,
        &[
            (0.0, 0.4, "voice"),
            (1.0, 1.5, "voice"),
            (1.53, 1.9, "hum"),
            (2.5, 3.0, "voice"),
            (3.0, 3.5, "voice"),
        ],
    );
    let (levels, _, quiet) = read(&pcm);
    let words = [
        w("Okay", 0.0, 0.4),
        w("but", 1.0, 1.5),
        w("um", 1.53, 1.9),
        w("it", 2.5, 3.0),
        w("goes", 3.0, 3.5),
    ];
    let same = |t: f64| t;
    let c = clip(&words, &levels, &quiet, &same);
    assert!(!c.quiet_at(1.51), "no quiet run at the junction");
    match place_edge(&c, 1.52) {
        Placed::Snapped { to, word } => {
            assert!((to - 1.5).abs() < 1e-6, "{to}");
            assert!(word.starts_with("the dip between “but” and “um”"), "{word}");
        }
        other => panic!("{other:?}"),
    }
    match place_edge(&c, 3.0) {
        Placed::Held { word, .. } => assert_eq!(word, "“it” and “goes” where they run together"),
        other => panic!("{other:?}"),
    }
    // The clip's very first word starts at the media's first moment.
    assert_eq!(place_edge(&c, 0.0), Placed::Kept);
}

#[test]
fn a_join_reports_its_pause_clipped_edges_voice_entry_and_doubled_words() {
    let pcm = sound(
        6.,
        &[
            (0.5, 1.0, "voice"),
            (1.2, 1.6, "voice"),
            (3.0, 3.4, "voice"),
            (3.5, 4.0, "voice"),
        ],
    );
    let (levels, room, quiet) = read(&pcm);
    let words = [
        w("the", 0.5, 1.0),
        w("cat", 1.2, 1.6),
        w("cat", 3.0, 3.4),
        w("sat", 3.5, 4.0),
    ];
    let side = |edge: f64| Side {
        words: &words,
        levels: &levels,
        room: &room,
        quiet: &quiet,
        edge,
        rate: 1.,
    };
    // A good join: after "the" (in quiet) to the second "cat".
    let good = join(&side(1.1), &side(2.9));
    assert_eq!(good["doubled"], Value::Null, "{good}");
    assert_eq!(good["problems"].as_array().unwrap().len(), 0, "{good}");
    assert!(
        (good["pause"].as_f64().unwrap() - 0.2).abs() <= 0.05,
        "{good}"
    );
    assert!(
        (good["voiceIn"].as_f64().unwrap() - 0.1).abs() <= 0.02,
        "{good}"
    );
    assert_eq!(good["outWords"], "the");
    // A bad join: plays "cat" twice, and its out edge clips "the".
    let bad = join(&side(1.7), &side(2.9));
    assert_eq!(bad["doubled"], "cat", "{bad}");
    let clipped = join(&side(0.8), &side(3.6));
    assert_eq!(clipped["edgeInWord"]["out"], "the", "{clipped}");
    assert_eq!(clipped["edgeInWord"]["in"], "sat", "{clipped}");
    assert_eq!(
        clipped["problems"].as_array().unwrap().len(),
        2,
        "{clipped}"
    );
}

#[test]
fn word_timings_that_run_over_quiet_come_in_to_the_sound() {
    // "crazy" sounds 1.0–1.4, then a wait, then an "um" (2.4–2.7) inside its
    // timing, which runs to the next word at 3.0.
    let pcm = sound(
        4.,
        &[(1.0, 1.4, "voice"), (2.4, 2.7, "hum"), (3.0, 3.5, "voice")],
    );
    let (levels, room, quiet) = read(&pcm);
    let words = [
        w("crazy.", 0.5, 3.0),
        w("Anyways,", 3.0, 3.5),
        w("so", 3.5, 3.52),
    ];
    let (moved, n) = on_sound(&words, &levels, &quiet);
    assert_eq!(n, 1);
    assert!(
        (moved[0].start - 1.0).abs() <= 0.03 && (moved[0].end - 1.4).abs() <= 0.03,
        "{:?}",
        moved[0]
    );
    assert_eq!(moved[1], words[1]);
    // The wait and the "um" it hid are now a gap the reads see.
    let gaps = gaps(&moved, &levels, &room, GAP_SECONDS);
    let g = gaps
        .iter()
        .find(|g| g.after_word == Some(0))
        .expect("gap after crazy");
    assert!(
        g.sound
            .runs
            .iter()
            .any(|r| r.start <= 2.45 && r.end >= 2.65),
        "{g:?}"
    );
}

#[test]
fn a_join_says_how_it_sounds_breaths_clicks_and_level_jumps() {
    // "the" then a breath that the out edge splits; after the cut a mouth
    // click, then "cat" said 6 dB louder.
    let mut pcm = sound(5., &[(0.5, 1.0, "voice"), (3.0, 3.5, "voice")]);
    let at = |t: f64| (t * RATE) as usize;
    let mut seed = 11u32;
    for v in &mut pcm[at(1.05)..at(1.35)] {
        seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
        *v += (f64::from((seed >> 9) & 0xffff) / 32768. - 1.) as f32 * 0.02;
    }
    for v in &mut pcm[at(3.0)..at(3.5)] {
        *v *= 2.;
    }
    pcm[at(2.95)] = 0.6;
    let (levels, room, quiet) = read(&pcm);
    let words = [w("the", 0.5, 1.0), w("cat", 3.0, 3.5)];
    let side = |edge: f64| Side {
        words: &words,
        levels: &levels,
        room: &room,
        quiet: &quiet,
        edge,
        rate: 1.,
    };
    let j = join(&side(1.2), &side(2.9));
    let a = &j["audio"];
    assert_eq!(a["envelopeDb"]["out"].as_array().unwrap().len(), 6, "{a}");
    assert_eq!(a["envelopeDb"]["in"].as_array().unwrap().len(), 6, "{a}");
    // The envelope reads the breath at the cut and the voice 0.1 s after it.
    let out_last = a["envelopeDb"]["out"][5].as_f64().unwrap();
    let in_late = a["envelopeDb"]["in"][3].as_f64().unwrap();
    assert!(out_last < room.sound_db && out_last > room.room_db + 8., "{a}");
    assert!(in_late > room.sound_db, "{a}");
    assert_eq!(a["voiceEnds"], "low sound", "{a}");
    assert_eq!(a["voiceStarts"], "clean", "{a}");
    assert_eq!(a["breaths"][0]["side"], "out", "{a}");
    assert_eq!(a["breaths"][0]["touchesCut"], true, "{a}");
    assert_eq!(a["clicks"][0]["side"], "in", "{a}");
    assert!((a["clicks"][0]["at"].as_f64().unwrap() - 0.05).abs() <= 0.02, "{a}");
    let jump = a["levelJumpDb"].as_f64().unwrap();
    assert!((jump - 6.).abs() <= 1., "{a}");
    assert_eq!(a["clean"], false);
    let problems: Vec<&str> = j["problems"].as_array().unwrap().iter().filter_map(Value::as_str).collect();
    assert!(problems.contains(&"the cut splits a breath"), "{problems:?}");
    assert!(problems.iter().any(|p| p.starts_with("a click 0.0") && p.ends_with("after the cut")), "{problems:?}");
    assert!(problems.iter().any(|p| p.contains("dB louder after the cut")), "{problems:?}");
    // A clean join between two even reads says so.
    let even = sound(5., &[(0.5, 1.0, "voice"), (3.0, 3.5, "voice")]);
    let (levels, room, quiet) = read(&even);
    let side = |edge: f64| Side {
        words: &words,
        levels: &levels,
        room: &room,
        quiet: &quiet,
        edge,
        rate: 1.,
    };
    let j = join(&side(1.15), &side(2.9));
    assert_eq!(j["audio"]["clean"], true, "{j}");
    assert_eq!(j["audio"]["voiceEnds"], "clean", "{j}");
    assert!(j["audio"]["levelJumpDb"].as_f64().unwrap().abs() < 1., "{j}");
}

#[test]
fn a_word_timed_late_or_short_takes_its_sound_up_to_its_neighbours() {
    // "um" sounds 1.00–1.40 but is read at 1.12–1.40; "today" sounds
    // 1.60–2.00 but is read at 1.60–1.86; "so" read late by more than the
    // reach (sound from 3.00, read at 3.30) keeps its start.
    let pcm = sound(
        5.,
        &[(0.2, 0.6, "voice"), (1.0, 1.4, "voice"), (1.6, 2.0, "voice"), (3.0, 3.6, "voice")],
    );
    let (levels, _, quiet) = read(&pcm);
    let words = [
        w("guys,", 0.2, 0.6),
        w("um", 1.12, 1.4),
        w("today", 1.6, 1.86),
        w("so", 3.3, 3.6),
    ];
    let (moved, n) = on_sound(&words, &levels, &quiet);
    assert!((moved[1].start - 1.0).abs() <= 0.03, "{:?}", moved[1]);
    assert!((moved[2].end - 2.0).abs() <= 0.03, "{:?}", moved[2]);
    assert_eq!(moved[3].start, 3.3, "{:?}", moved[3]);
    assert_eq!(moved[0], words[0]);
    assert_eq!(n, 2);
    // Read again, the words stay where they are.
    let (again, m) = on_sound(&moved, &levels, &quiet);
    assert_eq!(again, moved);
    assert_eq!(m, 0);
}
