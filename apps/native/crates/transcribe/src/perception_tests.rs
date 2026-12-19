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
/// level-pitched tone, as "uhh"), "uhh" (the same in the voice's register),
/// or "hiss" (unvoiced noise at speaking level).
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
                // A hesitation held in the voice's own register.
                "uhh" => 160.,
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
    // w248: stretches of digital silence (muted, gated, a silent title card)
    // are no room: the room is the live recording's own, and the air between
    // the words is quiet, not a breath.
    let mut carded = vec![0f32; (2. * RATE) as usize];
    carded.extend(&pcm);
    carded.extend(vec![0f32; (2. * RATE) as usize]);
    let (levels, carded_room, quiet) = read(&carded);
    assert!((carded_room.room_db - room.room_db).abs() < 3., "{carded_room:?} vs {room:?}");
    assert!(quiet[levels.index(4.0)], "the live room between the words is quiet");
    let words = [w("one", 2.5, 3.5), w("two", 4.5, 5.5)];
    assert!(breath_around(&levels, &carded_room, &words, 4.0).is_none(), "room tone is not a breath");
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
            (3.2, 3.7, "voice"),
            (5.3, 5.8, "voice"),
            // "a" drawn out on one pitch, then a pause.
            (6.3, 6.8, "hum"),
            (7.3, 7.8, "voice"),
        ],
    );
    let (levels, _, _) = read(&pcm);
    let words = [
        w("So,", 0.2, 0.7),
        w("um,", 1.0, 1.4),
        w("today", 3.2, 3.7),
        w("we", 5.3, 5.8),
        w("a", 6.3, 6.8),
        w("go", 7.3, 7.8),
    ];
    let found = fillers(&words, &levels, &pcm, RATE, None);
    let at = |found: &[Filler], t: f64| found.iter().find(|f| f.start <= t && t <= f.end).cloned();
    let um = at(&found, 1.2).expect("transcript um");
    assert_eq!((um.by, um.word), ("transcript", Some(1)));
    let drawn = at(&found, 6.5).expect("a drawn-out a");
    assert_eq!((drawn.by, drawn.word), ("sound", Some(4)));
    // The same sound read as a number is a word, not a filler.
    let mut counted = words.clone();
    counted[4] = w("21", 6.3, 6.8);
    assert!(at(&fillers(&counted, &levels, &pcm, RATE, None), 6.5).is_none());
    // Words whose pitch moves are not fillers.
    assert!(at(&found, 3.45).is_none() && at(&found, 0.45).is_none(), "{found:?}");
    // w250: never from identity alone: where the second ear hears the word
    // itself ("a"), it is the word, drawn out or not.
    let ear = [w("a", 6.4, 6.44)];
    assert!(at(&fillers(&words, &levels, &pcm, RATE, Some(&ear)), 6.5).is_none());
    let ear = [w("ah", 6.4, 6.6)];
    assert!(at(&fillers(&words, &levels, &pcm, RATE, Some(&ear)), 6.5).is_some(), "the ear hears a hesitation, not the word");
}

#[test]
fn a_filler_the_transcript_dropped_becomes_a_word_only_among_the_speech() {
    // w248: "I was, [uhh] really excited" with no "uh" written: the hum goes
    // into the words. Held tones in a long stretch (a music bed between
    // answers) and one before the first word stay unexplained.
    let pcm = sound(
        16.,
        &[
            (0.6, 1.0, "hum"),
            (1.3, 1.7, "voice"),
            (2.0, 2.4, "voice"),
            (2.8, 3.3, "uhh"),
            (3.6, 4.1, "voice"),
            (4.6, 5.0, "voice"),
            // A long gap holding several held tones: not a hesitation.
            (6.0, 6.8, "hum"),
            (7.4, 8.2, "hum"),
            (9.0, 9.8, "hum"),
            (11.0, 11.4, "voice"),
            (11.8, 12.2, "voice"),
        ],
    );
    let (levels, _, _) = read(&pcm);
    let words = vec![
        w("I", 1.3, 1.7),
        w("was,", 2.0, 2.4),
        w("really", 3.6, 4.1),
        w("excited.", 4.6, 5.0),
        w("So", 11.0, 11.4),
        w("yeah.", 11.8, 12.2),
    ];
    // The second ear spells the hum "a", and a held note in the bed too.
    let ear = [w("i", 1.32, 1.36), w("was", 2.02, 2.2), w("a", 2.98, 3.02), w("really", 3.62, 3.9), w("a", 7.6, 7.64), w("so", 11.02, 11.1)];
    let gaps: Vec<(usize, f64, f64)> = (0..words.len() - 1).map(|i| (i, words[i].end, words[i + 1].start)).collect();
    let heard = crate::ear::heard_in_gaps(&words, &gaps, &ear);
    assert_eq!(heard.len(), 1, "{heard:?}");
    assert!(heard[0].start >= 2.7 && heard[0].end <= 3.4, "{heard:?}");
    // Put in, the hum is a filler by its word.
    let mut all = words.clone();
    crate::ear::put_in(&mut all, &heard);
    let found = fillers(&all, &levels, &pcm, RATE, None);
    assert!(found.iter().any(|f| f.word == Some(2) && f.start <= 3.0 && 3.0 <= f.end), "{found:?}");
}

/// w250: a restart needs an abandoned first delivery. "It's been a, it's
/// been a busy week" and "I, I knew" are restarts; "to little girls, to
/// little kids" (a complete parallel), "very, very" (emphasis), "hi. Hi,"
/// (a sentence said twice) and a first saying that ran on are not.
#[test]
fn a_restart_needs_an_abandoned_delivery() {
    let said = |text: &str, from: f64| -> Vec<Word> {
        text.split(' ').enumerate().map(|(k, t)| w(t, from + k as f64 * 0.3, from + k as f64 * 0.3 + 0.22)).collect()
    };
    let levels = Levels::from_pcm(&sound(12., &[(0., 12., "voice")]), RATE);
    let room = room(&levels);
    let kinds = |words: &[Word]| {
        let (kept, apart) = abandoned(retakes(words, &levels), words, &levels, &room);
        (kept.into_iter().map(|g| g.phrase).collect::<Vec<_>>(), apart.into_iter().map(|g| g.phrase).collect::<Vec<_>>())
    };
    let (kept, _) = kinds(&said("It's been a, it's been a busy week.", 0.));
    assert_eq!(kept, ["It's been a,"]);
    let (kept, _) = kinds(&said("so I, I knew from the start", 0.));
    assert_eq!(kept, ["I,"]);
    let (kept, apart) = kinds(&said("I talk to little girls, to little kids about space", 0.));
    assert!(kept.is_empty() && apart == ["to little"], "{kept:?} {apart:?}");
    let (kept, apart) = kinds(&said("that is very, very specific", 0.));
    assert!(kept.is_empty() && apart == ["very,"], "{kept:?} {apart:?}");
    let (kept, apart) = kinds(&said("hi. Hi, everyone", 0.));
    assert!(kept.is_empty() && apart.len() == 1, "{kept:?} {apart:?}");
    // The further words broken off by a filler: abandoned.
    let (kept, _) = kinds(&said("I would tell uh I would tell myself", 0.));
    assert_eq!(kept, ["I would tell"]);
}

#[test]
fn a_word_dropped_before_its_clause_restarts_is_a_stumble() {
    // w237: "So just like never, [pause] I never stop going." Only the first
    // "never" goes; "I" plays once, before the second.
    let said = [("So", 0.0, 0.08), ("just", 0.14, 0.28), ("like", 0.34, 0.48), ("never,", 0.66, 0.88), ("I", 1.12, 1.24), ("never", 1.38, 1.62), ("stop", 1.72, 1.92), ("going.", 2.0, 2.26)];
    let words: Vec<Word> = said.iter().map(|(t, a, b)| w(t, *a, *b)).collect();
    let levels = Levels::from_pcm(&sound(3., &[(0., 3., "voice")]), RATE);
    let groups = retakes(&words, &levels);
    let g = groups.iter().find(|g| g.phrase.starts_with("never")).expect("the dropped never");
    assert_eq!(g.kind, "stumble", "{groups:#?}");
    assert_eq!(g.deliveries[0].text, "never,", "{groups:#?}");
    // With no pause or comma after the first, the rule doesn't fire (the
    // two-word restart "He never he never" is the phrase the read finds).
    let plain: Vec<Word> = [("He", 0.0, 0.1), ("never", 0.12, 0.3), ("he", 0.32, 0.4), ("never", 0.42, 0.6), ("went.", 0.62, 0.9)]
        .iter()
        .map(|(t, a, b)| w(t, *a, *b))
        .collect();
    assert!(retakes(&plain, &levels).iter().all(|g| !g.phrase.starts_with("never")));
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
    let clarified: Vec<Word> = [
        "it", "sits", "in", "the", "kitchen.", "Like", "it", "charges", "in", "the", "kitchen.",
    ]
    .iter()
    .enumerate()
    .map(|(i, t)| w(t, i as f64 * 0.4, i as f64 * 0.4 + 0.3))
    .collect();
    let g = retakes(&clarified, &levels);
    let kitchen = g
        .iter()
        .find(|g| g.phrase.contains("the kitchen"))
        .expect("found");
    assert_eq!(
        (kitchen.kind, kitchen.confidence),
        ("repeat", "low"),
        "{g:#?}"
    );
    assert!(
        kitchen
            .note
            .is_some_and(|n| n.contains("possibly deliberate"))
    );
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
    // w248: the same words inside a phrase abandon nothing.
    let flowing: Vec<Word> = ["Wait", "until", "you", "see", "it.", "I'm", "sorry", "to", "hear", "that."]
        .iter()
        .enumerate()
        .map(|(i, t)| w(t, i as f64 * 0.3, i as f64 * 0.3 + 0.25))
        .collect();
    assert!(super::cues(&flowing).is_empty(), "{:?}", super::cues(&flowing));
    let paused = [w("Okay", 0., 0.3), w("wait", 0.4, 0.6), w("let", 1.2, 1.3), w("me", 1.35, 1.45), w("start", 1.5, 1.7), w("over", 1.75, 2.)];
    let said: Vec<String> = super::cues(&paused).iter().map(|c| c["text"].as_str().unwrap().to_owned()).collect();
    assert_eq!(said, ["wait", "let me start over"]);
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
        pcm: None,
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
    assert_eq!(place_edge_within(&c, 1.62, false, None, None), Placed::Kept);
    assert_eq!(place_edge_within(&c, 3.3, false, None, None), Placed::Kept);
    // 1.46 s is in "alpha" while it sounds; quiet starts a frame or two on.
    match place_edge_within(&c, 1.46, false, None, None) {
        Placed::Snapped { to, word } => {
            assert_eq!(word, "“alpha”");
            assert!(to > 1.5 && to - 1.46 <= SNAP_LIMIT + 1e-6, "{to}");
            assert!(c.quiet_at(to));
        }
        other => panic!("{other:?}"),
    }
    // The middle of "beta": quiet is over half a second away either side.
    match place_edge_within(&c, 2.3, false, None, None) {
        Placed::Held {
            word,
            quiet_before,
            quiet_after,
            db,
            ..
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
    match place_edge_within(&c, 1.5, false, None, None) {
        Placed::Held { word, .. } => assert_eq!(word, "sound at speaking level no word explains"),
        other => panic!("{other:?}"),
    }
    assert!(matches!(place_edge_within(&c, 1.95, false, None, None), Placed::Snapped { .. }));
}

/// w248: the one-breath dip is read against the recording's own speaking
/// level, so the same words recorded 10 dB quieter (a distant lav) or 30 dB
/// hotter (a phone held close) are cut at the same place.
#[test]
fn the_one_breath_dip_follows_the_recording_level() {
    let base = sound(
        4.,
        &[
            (0.0, 0.4, "voice"),
            (1.0, 1.5, "voice"),
            (1.53, 1.9, "hum"),
            (2.5, 3.0, "voice"),
            (3.0, 3.5, "voice"),
        ],
    );
    let words = [
        w("Okay", 0.0, 0.4),
        w("but", 1.0, 1.5),
        w("um", 1.53, 1.9),
        w("it", 2.5, 3.0),
        w("goes", 3.0, 3.5),
    ];
    for gain in [0.3f32, 1., 30.] {
        let pcm: Vec<f32> = base.iter().map(|v| v * gain).collect();
        let (levels, _, quiet) = read(&pcm);
        let same = |t: f64| t;
        let c = clip(&words, &levels, &quiet, &same);
        match place_edge_within(&c, 1.52, false, None, None) {
            Placed::Snapped { to, word } => {
                assert!((to - 1.5).abs() < 1e-6, "gain {gain}: {to}");
                assert!(word.starts_with("the dip between “but” and “um”"), "gain {gain}: {word}");
            }
            other => panic!("gain {gain}: {other:?}"),
        }
    }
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
    match place_edge_within(&c, 1.52, false, None, None) {
        Placed::Snapped { to, word } => {
            assert!((to - 1.5).abs() < 1e-6, "{to}");
            assert!(word.starts_with("the dip between “but” and “um”"), "{word}");
        }
        other => panic!("{other:?}"),
    }
    match place_edge_within(&c, 3.0, false, None, None) {
        Placed::Held { word, .. } => assert_eq!(word, "“it” and “goes” where they run together"),
        other => panic!("{other:?}"),
    }
    // The clip's very first word starts at the media's first moment.
    assert_eq!(place_edge_within(&c, 0.0, false, None, None), Placed::Kept);
}

/// "um" runs into "today" in one breath: the voice dips about 12 dB between
/// them and never near room tone (the old -44 dBFS rule can't fire). The
/// edge goes at the lowest point, on a zero crossing (an out edge on the
/// frame there), and the joined sound
/// (each side faded `JOIN_FADE`) has no step a click would make. Inside a
/// steady vowel there is no such dip and the edge is held.
#[test]
fn words_said_in_one_breath_are_cut_at_their_lowest_point_without_a_click() {
    let n = (3. * RATE) as usize;
    let mut seed = 11u32;
    let mut phase = 0f64;
    let pcm: Vec<f32> = (0..n)
        .map(|k| {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
            let room = (f64::from((seed >> 9) & 0xffff) / 32768. - 1.) * 0.0008;
            let t = k as f64 / RATE;
            if !(1.0..2.0).contains(&t) {
                return room as f32;
            }
            let hz = if t < 1.5 { 118. } else { 150. + 50. * ((t - 1.5) * 7.).sin() };
            phase += 2. * std::f64::consts::PI * hz / RATE;
            let ramp = ((t - 1.0) / 0.01).min((2.0 - t) / 0.01).min(1.);
            let dip = 0.12 + 0.88 * ((t - 1.5).abs() / 0.012).min(1.);
            (room + 0.25 * ramp * dip * (phase.sin() + 0.3 * (2. * phase).sin())) as f32
        })
        .collect();
    let (levels, _, quiet) = read(&pcm);
    let words = [w("um", 1.0, 1.5), w("today", 1.5, 2.0)];
    let same = |t: f64| t;
    let slice = |a: f64, b: f64| {
        let (i, j) = ((a * RATE).round() as usize, ((b * RATE).round() as usize).min(n));
        (j > i).then(|| pcm[i..j].to_vec())
    };
    let mut c = clip(&words, &levels, &quiet, &same);
    // Levels only: no quiet in reach, no -44 dBFS dip, so held as before.
    assert!(matches!(place_edge_within(&c, 1.53, false, None, None), Placed::Held { .. }));
    c.pcm = Some(&slice);
    let (to, dip_db, below_db) = match place_edge_within(&c, 1.53, false, None, None) {
        Placed::Tight { to, word, dip_db, below_db } => {
            assert_eq!(word, "the lowest point between “um” and “today”");
            (to, dip_db, below_db)
        }
        other => panic!("{other:?}"),
    };
    assert!((to - 1.5).abs() < 0.006, "{to}");
    assert!(below_db >= DIP_BELOW_DB && dip_db > -44., "{dip_db} {below_db}");
    // On a zero crossing.
    let i = (to * RATE).round() as usize;
    assert!((pcm[i - 1] <= 0.) != (pcm[i] <= 0.), "{} {}", pcm[i - 1], pcm[i]);
    // The cut joins the quiet before "um" to `to`, each side faded.
    let fade = (JOIN_FADE * RATE) as usize;
    let a = (0.95 * RATE) as usize;
    let mut out: Vec<f32> = pcm[..a].to_vec();
    for k in 0..fade {
        let g = (fade - k) as f32 / fade as f32;
        let at = out.len() - fade + k;
        out[at] *= g;
    }
    let seam = out.len();
    out.extend(pcm[i..].iter().enumerate().map(|(k, v)| v * (k as f32 / fade as f32).min(1.)));
    let natural = pcm[i..i + 160].windows(2).map(|p| (p[1] - p[0]).abs()).fold(0f32, f32::max);
    let step = out[seam - 3..seam + 3].windows(2).map(|p| (p[1] - p[0]).abs()).fold(0f32, f32::max);
    assert!(step < 0.01 && step <= natural, "a step of {step} at the join ({natural} in the voice)");
    // The same cut straight in at the asked moment steps far more.
    let raw = (1.53 * RATE) as usize;
    assert!((pcm[raw] - pcm[a - 1]).abs() > 0.05, "{}", pcm[raw]);
    // An out edge lands on a frame (the piece before it ends on one): here
    // the dip is on a frame.
    match place_edge_within(&c, 1.5, true, None, None) {
        Placed::Tight { to, .. } => assert!(((to * 30.).round() - to * 30.).abs() < 1e-6 && (to - 1.5).abs() < 0.06, "{to}"),
        other => panic!("{other:?}"),
    }
    // Mid-vowel: nothing dips under the voice either side; held.
    assert!(matches!(place_edge_within(&c, 1.75, false, None, None), Placed::Held { .. }), "{:?}", place_edge_within(&c, 1.75, false, None, None));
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
    // w231: the same breath taken whole, the out edge just past its end:
    // not split.
    let whole = join(&side(1.37), &side(2.9));
    let b = &whole["audio"]["breaths"];
    assert!(b.as_array().unwrap().iter().all(|x| x["touchesCut"] == false), "{whole}");
    assert!(whole["audio"]["speechDb"]["in"].as_f64().is_some(), "{whole}");
    assert_eq!(a["clicks"][0]["side"], "in", "{a}");
    assert!((a["clicks"][0]["at"].as_f64().unwrap() - 0.05).abs() <= 0.02, "{a}");
    let jump = a["levelJumpDb"].as_f64().unwrap();
    assert!((jump - 6.).abs() <= 1., "{a}");
    // Evened in the mix (the louder side's clip at -6 dB): no jump is heard.
    let mixed = join_in_mix(&side(1.2), &side(2.9), [0., -6.]);
    assert!(mixed["audio"]["levelJumpDb"].as_f64().unwrap().abs() <= 1., "{mixed}");
    assert!(!mixed["problems"].to_string().contains("dB louder"), "{mixed}");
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

/// w236: the air either side of a join, when neither side is speech: a
/// louder, brighter hiss after the cut than before it is the room changing.
#[test]
fn a_join_says_when_the_room_tone_steps_or_changes_tone() {
    let mut pcm = sound(5., &[(0.5, 1.0, "voice"), (3.0, 3.5, "voice")]);
    let at = |t: f64| (t * RATE) as usize;
    let mut seed = 7u32;
    // White hiss (bright) from 2.5 s on, 20 dB over the room before it.
    for v in &mut pcm[at(2.5)..at(3.0)] {
        seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
        *v += (f64::from((seed >> 9) & 0xffff) / 32768. - 1.) as f32 * 0.004;
    }
    let (levels, room, quiet) = read(&pcm);
    let words = [w("the", 0.5, 1.0), w("cat", 3.0, 3.5)];
    let side = |edge: f64| Side { words: &words, levels: &levels, room: &room, quiet: &quiet, edge, rate: 1. };
    let j = join(&side(1.3), &side(2.8));
    let a = &j["audio"];
    assert!(a["roomJumpDb"].as_f64().unwrap() >= ROOM_STEP_DB, "{a}");
    let problems = j["problems"].to_string();
    assert!(problems.contains("the room tone steps") && problems.contains("up at the cut"), "{problems}");
    // The same room either side: no step, and the same tone.
    let j = join(&side(1.3), &side(2.2));
    assert!(a["toneJumpDb"].is_number() || a["toneJumpDb"].is_null());
    assert!(j["audio"]["roomJumpDb"].as_f64().unwrap().abs() < ROOM_STEP_DB, "{j}");
    assert!(!j["problems"].to_string().contains("room tone"), "{j}");
    assert!(!j["problems"].to_string().contains("the air turns"), "{j}");
}

#[test]
fn a_word_timed_late_or_short_takes_its_sound_up_to_its_neighbours() {
    // "um" sounds 1.00–1.40 but is read at 1.12–1.40; "today" sounds
    // 1.60–2.00 but is read at 1.60–1.86; "so" read late by more than the
    // reach (sound from 3.00, read at 3.30) keeps its start.
    let pcm = sound(
        5.,
        &[
            (0.2, 0.6, "voice"),
            (1.0, 1.4, "voice"),
            (1.6, 2.0, "voice"),
            (3.0, 3.6, "voice"),
        ],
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

#[test]
fn a_tight_edge_never_enters_the_word_it_keeps() {
    // "um" then "today" in one breath, the lowest point at 1.50 s, but the
    // aligned words say "today" starts at 1.47 and "um" ends at 1.46: the
    // dip is in "today"'s onset.
    let n = (3. * RATE) as usize;
    let mut seed = 11u32;
    let mut phase = 0f64;
    let pcm: Vec<f32> = (0..n)
        .map(|k| {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
            let room = (f64::from((seed >> 9) & 0xffff) / 32768. - 1.) * 0.0008;
            let t = k as f64 / RATE;
            if !(1.0..2.0).contains(&t) {
                return room as f32;
            }
            let hz = if t < 1.5 { 118. } else { 150. + 50. * ((t - 1.5) * 7.).sin() };
            phase += 2. * std::f64::consts::PI * hz / RATE;
            let ramp = ((t - 1.0) / 0.01).min((2.0 - t) / 0.01).min(1.);
            let dip = 0.12 + 0.88 * ((t - 1.5).abs() / 0.012).min(1.);
            (room + 0.25 * ramp * dip * (phase.sin() + 0.3 * (2. * phase).sin())) as f32
        })
        .collect();
    let (levels, _, quiet) = read(&pcm);
    let words = [w("um", 1.0, 1.46), w("today", 1.47, 2.0)];
    let same = |t: f64| t;
    let slice = |a: f64, b: f64| {
        let (i, j) = ((a * RATE).round() as usize, ((b * RATE).round() as usize).min(n));
        (j > i).then(|| pcm[i..j].to_vec())
    };
    let mut c = clip(&words, &levels, &quiet, &same);
    c.pcm = Some(&slice);
    // Where "today" begins (the um is cut): not past 1.47.
    match place_edge_within(&c, 1.47, false, None, None) {
        Placed::Tight { to, .. } | Placed::Snapped { to, .. } => assert!(to <= 1.47 + 1e-6, "{to}"),
        _ => {}
    }
    // Where a kept "um" ends (today is cut): free to go to 1.50.
    match place_edge_within(&c, 1.47, true, None, None) {
        Placed::Tight { to, .. } => assert!(to >= 1.46 - 1e-6, "{to}"),
        other => panic!("{other:?}"),
    }
}

#[test]
fn on_a_noisy_floor_an_edge_snaps_to_the_local_room_tone() {
    // Street noise (about -33 dBFS) from 0.3 s on, louder than the quiet
    // start the room is measured from, so no step after it is quiet; "rich"
    // sounds 0.5–1.0 but is timed to 1.3 (over the pause), "asking"
    // 1.6–2.1.
    let n = (3. * RATE) as usize;
    let mut seed = 5u32;
    let pcm: Vec<f32> = (0..n)
        .map(|k| {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
            let t = k as f64 / RATE;
            let amp = if (0.3..2.6).contains(&t) {
                0.04
            } else {
                0.0008
            };
            let noise = (f64::from((seed >> 9) & 0xffff) / 32768. - 1.) * amp;
            let voiced = (0.5..1.0).contains(&t) || (1.6..2.1).contains(&t);
            let v = if voiced {
                0.3 * (2. * std::f64::consts::PI * 140. * t).sin()
            } else {
                0.
            };
            (noise + v) as f32
        })
        .collect();
    let (levels, _, quiet) = read(&pcm);
    assert!(
        !quiet[levels.index(1.3)],
        "the street is not quiet by the absolute measure"
    );
    let words = [w("rich", 0.5, 1.3), w("asking", 1.6, 2.1)];
    let same = |t: f64| t;
    let c = clip(&words, &levels, &quiet, &same);
    // In "rich"'s timing but only street sound: onto the room tone near it.
    match place_edge_within(&c, 1.1, true, None, None) {
        Placed::Snapped { to, word } => {
            assert!((to - 1.1).abs() <= SNAP_LIMIT + 1e-6 && to > 1.02, "{to}");
            assert!(word.contains("room tone"), "{word}");
        }
        other => panic!("{other:?}"),
    }
    // In the middle of the voiced word: no room tone in reach.
    assert!(
        !matches!(place_edge_within(&c, 0.75, true, None, None), Placed::Snapped { ref word, .. } if word.contains("room tone"))
    );
}

/// An edge never moves past the words its cut names: "crazy" runs straight
/// into a short "um" with quiet just after it; the out edge asked at the
/// start of "um" would snap onto that quiet (keeping "um"), but with the
/// cut naming "um" it stays at or before the word's start.
#[test]
fn an_edge_never_moves_past_the_words_its_cut_names() {
    let pcm = sound(3., &[(1.0, 1.5, "voice"), (1.5, 1.56, "voice")]);
    let (levels, _, quiet) = read(&pcm);
    let words = [w("crazy", 1.0, 1.5), w("um", 1.5, 1.56)];
    let same = |t: f64| t;
    let c = clip(&words, &levels, &quiet, &same);
    match place_edge_within(&c, 1.5, true, None, None) {
        Placed::Snapped { to, .. } => assert!(to > 1.56, "{to}"),
        other => panic!("{other:?}"),
    }
    match place_edge_within(&c, 1.5, true, Some(1.5), None) {
        Placed::Snapped { to, .. } | Placed::Tight { to, .. } => assert!(to <= 1.5 + NAMED_SLACK + 1e-6, "{to}"),
        Placed::Held { quiet_after, .. } => assert!(quiet_after.is_some_and(|t| t > 1.56), "{quiet_after:?}"),
        Placed::Kept => panic!("an edge in sounding words is never kept"),
    }
    // A named word timed onto the quiet after "crazy" plays nothing there:
    // the edge may snap past its start onto that quiet.
    let pcm = sound(3., &[(1.0, 1.5, "voice")]);
    let (levels, _, quiet) = read(&pcm);
    let words = [w("crazy", 1.0, 1.5), w("um", 1.5, 1.56)];
    let c = clip(&words, &levels, &quiet, &same);
    match place_edge_within(&c, 1.49, true, Some(1.5), None) {
        Placed::Snapped { to, .. } => assert!(to > 1.5 && to < 1.6, "{to}"),
        other => panic!("{other:?}"),
    }
}

/// A breath is a run over the room but under speaking level that no word
/// covers, 0.1 s or more; found from any moment in it or a step beside it.
#[test]
fn a_breath_is_found_around_a_moment() {
    let n = (3. * RATE) as usize;
    let mut seed = 5u32;
    let pcm: Vec<f32> = (0..n)
        .map(|k| {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
            let noise = (f64::from((seed >> 9) & 0xffff) / 32768. - 1.) as f32;
            let t = k as f64 / RATE;
            let voice = if (0.5..1.0).contains(&t) || (1.6..2.2).contains(&t) {
                0.25 * ((t * 2. * std::f64::consts::PI * 140.).sin() as f32)
            } else {
                0.
            };
            // A breath 1.2–1.45 s: noise far over the room, well under the voice.
            let breath = if (1.2..1.45).contains(&t) { noise * 0.01 } else { 0. };
            noise * 0.0008 + voice + breath
        })
        .collect();
    let (levels, room, _) = read(&pcm);
    let words = [w("one", 0.5, 1.0), w("two", 1.6, 2.2)];
    let (a, b) = breath_around(&levels, &room, &words, 1.3).expect("breath");
    assert!((a - 1.2).abs() <= 0.04 && (b - 1.45).abs() <= 0.04, "{a} {b}");
    assert_eq!(breath_around(&levels, &room, &words, 1.21), Some((a, b)));
    assert_eq!(breath_around(&levels, &room, &words, 0.75), None);
    assert_eq!(breath_around(&levels, &room, &words, 2.6), None);
}

/// A word's own low point is not the room: on a noisy floor, "people" has a
/// 60 ms stretch down at the street's level (a stop's closure) a frame or
/// three before the cut, where it runs into "are". The edge where the
/// piece ends never snaps back into "people" onto that dip (w222: a reel
/// clipped "people" that way).
#[test]
fn a_room_tone_snap_never_lands_inside_the_word_it_keeps() {
    let n = (3. * RATE) as usize;
    let mut seed = 9u32;
    let pcm: Vec<f32> = (0..n)
        .map(|k| {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
            let t = k as f64 / RATE;
            let amp = if (0.3..2.8).contains(&t) { 0.04 } else { 0.0008 };
            let noise = (f64::from((seed >> 9) & 0xffff) / 32768. - 1.) * amp;
            let voiced = ((1.6..2.1).contains(&t) && !(1.98..2.04).contains(&t)) || (2.12..2.3).contains(&t);
            let v = if voiced { 0.3 * (2. * std::f64::consts::PI * 140. * t).sin() } else { 0. };
            (noise + v) as f32
        })
        .collect();
    let (levels, _, quiet) = read(&pcm);
    let words = [w("people", 1.6, 2.1), w("are", 2.12, 2.3)];
    let same = |t: f64| t;
    let c = clip(&words, &levels, &quiet, &same);
    // The dip is room tone by the measure (the street after "are" sets it),
    // three frames before the edge.
    assert!(c.room_tone(2.1, &[2.0]).is_some(), "the dip reads as the room");
    match place_edge_within(&c, 2.1, true, None, None) {
        Placed::Snapped { to, .. } | Placed::Tight { to, .. } => {
            assert!(!(1.62..2.08).contains(&to), "{to} is inside \"people\"")
        }
        Placed::Held { .. } => {}
        Placed::Kept => panic!("the edge sits where the words run together"),
    }
}

/// An applied edge inside a word that sounds, which the cut doesn't take
/// whole, splits it; on quiet, or inside a word the cut takes, it doesn't.
#[test]
fn an_edge_splits_a_word_only_while_it_sounds_and_stays() {
    let pcm = sound(3., &[(1.0, 1.5, "voice"), (1.8, 2.3, "voice")]);
    let (levels, _, quiet) = read(&pcm);
    let words = [w("select", 1.0, 1.5), w("few", 1.8, 2.3)];
    let same = |t: f64| t;
    let c = clip(&words, &levels, &quiet, &same);
    // A pause cut 1.45–1.85 reaches into both words.
    assert_eq!(splits_word(&c, 1.45, (1.45, 1.85)).map(|w| w.text.as_str()), Some("select"));
    assert_eq!(splits_word(&c, 1.85, (1.45, 1.85)).map(|w| w.text.as_str()), Some("few"));
    // In the gap, on quiet: fine. Inside a word the cut takes whole: fine.
    assert!(splits_word(&c, 1.6, (1.6, 1.75)).is_none());
    assert!(splits_word(&c, 1.2, (0.95, 1.55)).is_none());
}

/// A word with its own loudness curve: `shape` gives the amplitude at each
/// fraction of it, over a gliding voiced tone.
fn say(pcm: &mut [f32], a: f64, b: f64, shape: &dyn Fn(f64) -> f64) {
    let (x, y) = ((a * RATE) as usize, ((b * RATE) as usize).min(pcm.len()));
    let mut phase = 0f64;
    for (k, v) in pcm[x..y].iter_mut().enumerate() {
        let t = k as f64 / RATE;
        phase += 2. * std::f64::consts::PI * (150. + 40. * (t * 9.).sin()) / RATE;
        *v += (shape(t / (b - a)) * (phase.sin() + 0.3 * (2. * phase).sin())) as f32;
    }
}
#[test]
fn two_deliveries_of_one_word_said_back_to_back_match_on_their_sound() {
    // "so that that works": "so" runs into the first "that", which runs into
    // the second, with no quiet anywhere; "works" after a pause.
    let that = |f: f64| {
        // A soft onset, a peak, a dip (the vowel into "t"), a burst.
        if f < 0.15 { 0.02 + 0.25 * f / 0.15 } else if f < 0.45 { 0.27 } else if f < 0.6 { 0.06 } else if f < 0.8 { 0.2 } else { 0.2 * (1. - f) / 0.2 + 0.02 }
    };
    let so = |f: f64| 0.18 * (1. - 0.5 * f) + 0.03;
    let mut pcm = sound(3., &[]);
    say(&mut pcm, 0.70, 1.00, &so);
    say(&mut pcm, 1.00, 1.22, &that);
    say(&mut pcm, 1.22, 1.44, &that);
    say(&mut pcm, 1.80, 2.20, &so);
    let read = |a: f64, b: f64| -> Option<Vec<f32>> {
        let (x, y) = ((a.max(0.) * RATE) as usize, ((b * RATE) as usize).min(pcm.len()));
        (x < y).then(|| pcm[x..y].to_vec())
    };
    // Word times a few tens of milliseconds off, as at a restart.
    let m = same_word(&read, &w("that", 1.03, 1.20), &w("that", 1.25, 1.44)).unwrap();
    assert!(m.matched(), "{m:?}");
    assert!((m.lag - 0.22).abs() <= 0.011, "{m:?}");
    assert!((m.second - 1.22).abs() <= 0.02, "{m:?}");
    assert!((m.first - 1.00).abs() <= 0.02, "{m:?}");
    // A different word after it doesn't match: held as before.
    let mut other = sound(3., &[]);
    say(&mut other, 0.70, 1.00, &so);
    say(&mut other, 1.00, 1.22, &that);
    say(&mut other, 1.22, 1.44, &|f: f64| 0.04 + 0.25 * f);
    let read = |a: f64, b: f64| -> Option<Vec<f32>> {
        let (x, y) = ((a.max(0.) * RATE) as usize, ((b * RATE) as usize).min(other.len()));
        (x < y).then(|| other[x..y].to_vec())
    };
    let m = same_word(&read, &w("that", 1.03, 1.20), &w("that", 1.25, 1.44)).unwrap();
    assert!(!m.matched(), "{m:?}");
}

#[test]
fn restart_groups_say_which_joins_can_go_on_the_same_word_and_overlaps_merge() {
    let that = |f: f64| if f < 0.15 { 0.02 + 0.25 * f / 0.15 } else if f < 0.45 { 0.27 } else if f < 0.6 { 0.06 } else { 0.2 * (1. - f) + 0.02 };
    let flat = |_: f64| 0.2;
    let mut pcm = sound(4., &[]);
    say(&mut pcm, 0.70, 1.00, &flat);
    say(&mut pcm, 1.00, 1.22, &that);
    say(&mut pcm, 1.22, 1.44, &that);
    say(&mut pcm, 1.44, 1.80, &flat);
    say(&mut pcm, 2.40, 2.70, &flat);
    say(&mut pcm, 2.70, 3.00, &flat);
    let (levels, _, quiet) = read(&pcm);
    let words = [
        w("so", 0.70, 1.00),
        w("that", 1.00, 1.22),
        w("that", 1.22, 1.44),
        w("works,", 1.44, 1.80),
        w("that", 2.40, 2.70),
        w("works.", 2.70, 3.00),
    ];
    let mut groups = retakes(&words, &levels);
    // "that that" (a repeat) and "that works, that works" (a restart)
    // overlap: one group, every saying once.
    assert_eq!(groups.len(), 1, "{groups:#?}");
    let texts: Vec<&str> = groups[0].deliveries.iter().map(|d| d.text.as_str()).collect();
    assert_eq!(texts, ["that", "that works,", "that works."], "{groups:#?}");
    assert_eq!(groups[0].kind, "restart");
    let reader = |a: f64, b: f64| -> Option<Vec<f32>> {
        let (x, y) = ((a.max(0.) * RATE) as usize, ((b * RATE) as usize).min(pcm.len()));
        (x < y).then(|| pcm[x..y].to_vec())
    };
    same_word_joins(&mut groups, &words, &levels, &quiet, &reader);
    let first = &groups[0].same_word[0];
    assert_eq!(first.deliveries, [0, 1]);
    assert!(first.capable && first.runs_together, "{first:?}");
}

/// w227 "um today": "um" sounds to 1.55 s and "today" from 1.62 s, but the
/// transcript has "um" end at 1.50 and "today" start at 1.70. An in edge
/// left 0.05 s before the timed "today" (1.65, in its sound) or one on the
/// tail of "um" (1.53) goes to the lowest point between them; one already
/// there stays, and so does an edge with real air around it.
#[test]
fn an_edge_between_close_words_goes_to_the_lowest_point_between_them() {
    let pcm = sound(3., &[(1.0, 1.55, "voice"), (1.62, 2.0, "voice")]);
    let (levels, _, quiet) = read(&pcm);
    let words = [w("um", 1.0, 1.5), w("today", 1.7, 2.0)];
    let same = |t: f64| t;
    let c = clip(&words, &levels, &quiet, &same);
    for at in [1.65, 1.53] {
        let (to, here, low) = onto_dip(&c, at, false, Some(1.5), Some(1.7)).unwrap_or_else(|| panic!("{at} stays"));
        assert!(to > 1.55 && to < 1.62, "{at} → {to}");
        assert!(here - low >= DIP_GAIN_DB, "{here} {low}");
    }
    assert!(onto_dip(&c, 1.58, false, Some(1.5), Some(1.7)).is_none());
    // Out edge, mirrored: "today" kept before a cut "um".
    let pcm = sound(3., &[(1.0, 1.4, "voice"), (1.47, 2.0, "voice")]);
    let (levels, _, quiet) = read(&pcm);
    let words = [w("today", 1.0, 1.35), w("um", 1.52, 2.0)];
    let c = clip(&words, &levels, &quiet, &same);
    let (to, _, _) = onto_dip(&c, 1.49, true, Some(1.52), Some(1.35)).expect("moves");
    assert!(to > 1.4 && to < 1.47, "{to}");
    // Words 0.6 s apart: their air is the speaker's, not a dip to find.
    assert!(onto_dip(&c, 1.49, true, Some(1.95), Some(1.35)).is_none());
}

/// The IMG_6254 "um → today" join as round 4 measured it (peak dBFS per
/// 20 ms): "um" fading to −16 by 17.12, −31 at 17.18–17.20, the "t" of
/// "today" at −25 from 17.20, voiced from 17.24. The transcript has "um" to
/// 17.12 and "today" from 17.18; tighten's in edge at 17.20 sat on the "t"
/// (listening: clipped:today). It goes into the low before it.
#[test]
fn the_um_today_in_edge_goes_before_the_t() {
    let n = (18.0 * RATE) as usize;
    let env = |t: f64| -> f64 {
        let at = [(16.88, -60.), (16.9, -12.), (17.08, -15.), (17.12, -16.), (17.14, -20.), (17.16, -25.), (17.18, -31.), (17.2, -25.), (17.22, -31.), (17.24, -20.), (17.28, -8.), (17.4, -8.), (17.42, -60.)];
        let i = at.iter().rposition(|(x, _)| *x <= t).unwrap_or(0);
        if t < at[0].0 { -70. } else { at[i].1 }
    };
    let pcm: Vec<f32> = (0..n)
        .map(|k| {
            let t = k as f64 / RATE;
            (10f64.powf(env(t) / 20.) * (t * 2. * std::f64::consts::PI * 180.).sin()) as f32
        })
        .collect();
    let (levels, _, quiet) = read(&pcm);
    let words = [w("um", 16.9, 17.12), w("today", 17.18, 17.34)];
    let same = |t: f64| t;
    let c = clip(&words, &levels, &quiet, &same);
    let (to, _, _) = onto_dip(&c, 17.2, false, Some(17.12), Some(17.18)).expect("the edge on the t moves");
    assert!(to >= 17.16 && to < 17.2, "{to}");
}

/// w229: a clause begun again on its first word after a pause ("so I
/// actually … I read now.") is a restart group, and the group lists its
/// ways to cut in the gate's order: keeping the clean first delivery and
/// cutting the second's "I" (c) keeps every word, so it comes before
/// cutting the first (b), the whole false start (d) and the dip (e), which
/// drop "actually".
#[test]
fn a_restarted_clause_lists_its_candidates_keeping_every_word_first() {
    let pcm = sound(5., &[(0., 0.3, "voice"), (0.5, 0.8, "voice"), (0.85, 0.95, "voice"), (1.0, 1.4, "voice"), (2.2, 2.3, "voice"), (2.45, 2.7, "voice"), (2.75, 3.1, "voice")]);
    let (levels, _, quiet) = read(&pcm);
    let words = [
        w("Well.", 0., 0.3),
        w("so", 0.5, 0.8),
        w("I", 0.85, 0.95),
        w("actually", 1.0, 1.4),
        w("I", 2.2, 2.3),
        w("read", 2.45, 2.7),
        w("now.", 2.75, 3.1),
    ];
    let mut groups = retakes(&words, &levels);
    let g = groups.iter().position(|g| g.kind == "restart").expect("restart group");
    assert_eq!(groups[g].deliveries[0].text, "I actually", "{groups:#?}");
    assert_eq!(groups[g].deliveries[1].text, "I read", "{groups:#?}");
    restart_candidates(&mut groups, &words, &levels, &quiet);
    let alts: Vec<&str> = groups[g].candidates.iter().map(|c| c.alt).collect();
    assert_eq!(alts, ["c", "b", "d", "e"], "{groups:#?}");
    let c = &groups[g].candidates[0];
    assert_eq!(c.text, "I");
    assert!(c.keeps_every_word && c.quiet == Some([true, true]), "{c:?}");
    assert!(c.cut[0] > 1.4 && c.cut[0] < 2.2 && c.cut[1] > 2.3 && c.cut[1] < 2.45, "{c:?}");
    assert_eq!(c.reads, "so I actually | read now.");
    assert_eq!(groups[g].candidates[2].text, "so I actually");
    // Said in one sentence with no pause before the second "I", it's no restart.
    let plain = [w("I", 0., 0.1), w("think", 0.15, 0.4), w("I", 0.45, 0.55), w("can.", 0.6, 0.9)];
    assert!(retakes(&plain, &levels).is_empty());
}

/// w230: the speaker's own "people. People" across a join (a sentence ends,
/// the next starts on the same word) is not a doubled word.
#[test]
fn a_sentence_ending_and_the_next_starting_on_one_word_is_not_doubled() {
    let words = vec![w("right", 0.3, 0.5), w("people.", 0.55, 0.9), w("People", 1.6, 1.9), w("will", 1.95, 2.1)];
    let pcm = sound(3., &[(0.3, 0.9, "voice"), (1.6, 2.1, "voice")]);
    let (levels, room, quiet) = read(&pcm);
    let out = Side { words: &words, levels: &levels, room: &room, quiet: &quiet, edge: 1.2, rate: 1. };
    let into = Side { words: &words, levels: &levels, room: &room, quiet: &quiet, edge: 1.4, rate: 1. };
    assert_eq!(join(&out, &into)["doubled"], Value::Null);
}

/// w231: a word the aligner put on one frame ("I", 20 ms) is re-timed from
/// the sound: from its onset (the rise out of the dip after the word
/// before) to at least its plausible length, ending at the dip before the
/// next word; a word of plausible length stays.
#[test]
fn an_implausibly_short_word_is_retimed_from_its_onset() {
    let pcm = sound(3., &[(0.3, 0.7, "voice"), (1.04, 1.2, "voice"), (1.3, 1.8, "voice")]);
    let levels = Levels::from_pcm(&pcm, RATE);
    let mut words = vec![w("never,", 0.3, 0.7), w("I", 1.1, 1.12), w("never", 1.3, 1.8)];
    let moved = lengthen_short(&mut words, &levels);
    assert_eq!(moved.len(), 1, "{words:?}");
    assert_eq!(moved[0], (1, (1.1, 1.12)));
    let i = &words[1];
    assert!((i.start - 1.04).abs() <= 0.021, "{i:?}");
    assert!(i.end - i.start >= plausible_length("I") - 1e-9, "{i:?}");
    assert!(i.end <= 1.3 + 1e-9 && i.end >= 1.18, "{i:?}");
    assert_eq!((words[0].start, words[0].end), (0.3, 0.7));
    assert_eq!((words[2].start, words[2].end), (1.3, 1.8));
    assert!(plausible_length("I") >= SHORT_FLOOR && plausible_length("genuinely") <= SHORT_CAP);
}

/// w231: "and and" over a music bed: the bed rises under the first
/// delivery's soft onset and falls under the second's, so their onsets don't
/// match, but their vowels do: matched from the second's vowel, the lag
/// still cuts at the onsets.
#[test]
fn two_deliveries_under_a_bed_match_from_the_vowel() {
    let and = |f: f64| if f < 0.3 { 0.01 } else if f < 0.75 { 0.3 } else { 0.3 * (1. - f) / 0.25 + 0.01 };
    let mut pcm = sound(3., &[]);
    // The bed: a low hum, louder under the first onset than under the second.
    let (x, y) = ((0.5 * RATE) as usize, (2.0 * RATE) as usize);
    for (k, v) in pcm[x..y].iter_mut().enumerate() {
        let t = 0.5 + k as f64 / RATE;
        let level = if (1.0..1.07).contains(&t) { 0.06 * (t - 1.0) / 0.07 } else if (1.22..1.29).contains(&t) { 0.06 * (1. - (t - 1.22) / 0.07) } else { 0.01 };
        *v += (level * (2. * std::f64::consts::PI * 61. * t).sin()) as f32;
    }
    say(&mut pcm, 1.00, 1.22, &and);
    say(&mut pcm, 1.22, 1.44, &and);
    let read = |a: f64, b: f64| -> Option<Vec<f32>> {
        let (x, y) = ((a.max(0.) * RATE) as usize, ((b * RATE) as usize).min(pcm.len()));
        (x < y).then(|| pcm[x..y].to_vec())
    };
    let m = same_word(&read, &w("and", 1.0, 1.2), &w("and", 1.24, 1.44)).unwrap();
    assert!(m.matched(), "{m:?}");
    assert!((m.lag - 0.22).abs() <= 0.016, "{m:?}");
}

/// w241: "trick." is timed to 1.48 s; its voice runs to 1.50, the "k"
/// closes (quiet) to 1.54 and bursts to 1.60. An out edge in the closure's
/// quiet used to stay there and cut the burst: the gate moves it past the
/// release, and a join whose out edge sits there is heard as a clip.
#[test]
fn a_cut_never_takes_a_words_release_and_the_join_says_so() {
    let pcm = sound(4., &[(1.0, 1.5, "voice"), (1.54, 1.6, "hiss"), (3.0, 3.4, "voice")]);
    let (levels, room, quiet) = read(&pcm);
    let words = [w("trick.", 1.0, 1.48), w("And", 3.0, 3.4)];
    assert!((release_end(&levels, &quiet, 1.48, 3.0) - 1.6).abs() < 0.021, "{}", release_end(&levels, &quiet, 1.48, 3.0));
    // A word that just stops has no release past its sound.
    assert!(release_end(&levels, &quiet, 3.4, 4.0) <= 3.42);
    let same = |t: f64| t;
    let c = clip(&words, &levels, &quiet, &same);
    match place_edge_within(&c, 1.52, true, None, Some(1.48)) {
        Placed::Snapped { to, word } => assert!(to >= 1.6 - 1e-6 && to < 1.7 && word.contains("release"), "{to} {word}"),
        other => panic!("{other:?}"),
    }
    // Past the release: kept where asked.
    assert_eq!(place_edge_within(&c, 1.8, true, None, Some(1.48)), Placed::Kept);
    let side = |edge: f64| Side { words: &words, levels: &levels, room: &room, quiet: &quiet, edge, rate: 1. };
    let cut = join(&side(1.52), &side(2.9));
    assert_eq!(cut["edgeInWord"]["out"], "trick.", "{cut}");
    let clean = join(&side(1.7), &side(2.9));
    assert_eq!(clean["edgeInWord"]["out"], Value::Null, "{clean}");
}

/// w241 (replay of round 9's reels): "people are they", said in one breath.
/// The kept word's release runs into the words the cut names, so the
/// release rule steps aside: the edge is never moved onto running speech by
/// it (it went to "are"'s start, -16.8 dBFS, instead of being held).
#[test]
fn a_release_that_runs_into_the_cut_words_moves_nothing() {
    let pcm = sound(3., &[(1.0, 1.9, "voice")]);
    let (levels, _, quiet) = read(&pcm);
    let words = [w("people", 1.0, 1.4), w("are", 1.42, 1.6), w("they", 1.62, 1.9)];
    let same = |t: f64| t;
    let c = clip(&words, &levels, &quiet, &same);
    match place_edge_within(&c, 1.39, true, Some(1.42), Some(1.4)) {
        Placed::Snapped { word, .. } => assert!(!word.contains("release"), "{word}"),
        Placed::Kept => panic!("an edge in running speech is never kept"),
        _ => {}
    }
}

/// w246: a word whose timing stops before its soft last sound (an "s" 10 dB
/// under the vowel, well over the room) reaches out to where it stops, never
/// into the next word; a word the caller skips (a filler on its hum) stays.
#[test]
fn word_edges_reach_out_to_their_own_sound() {
    let mut pcm = sound(4., &[(1.0, 1.4, "voice"), (1.4, 1.52, "hiss"), (1.6, 2.2, "voice")]);
    for v in &mut pcm[(1.4 * RATE) as usize..(1.52 * RATE) as usize] {
        *v *= 0.3;
    }
    let (levels, _, _) = read(&pcm);
    let mut words = [w("comments", 1.0, 1.38), w("and", 1.6, 2.2)];
    let moved = edges_on_sound(&mut words, &levels, None, &|_| false);
    assert_eq!(moved.len(), 1, "{moved:?}");
    assert!((words[0].end - 1.52).abs() <= 0.03, "{:?}", words[0]);
    assert!(words[0].end <= words[1].start);
    assert_eq!(words[1].start, 1.6);
    let mut kept = [w("comments", 1.0, 1.38), w("and", 1.6, 2.2)];
    assert!(edges_on_sound(&mut kept, &levels, None, &|i| i == 0).is_empty());
    assert_eq!(kept[0].end, 1.38);
}

/// w258, the five-tips take: a list says a new item each time ("1 million
/// views, 6 million views") and is no restart; a phrase begun again and
/// dropped, then redone after a reset ("150,000 views. 150,000… Okay.
/// 150,000 views,") is a retake, the last saying the one to keep.
#[test]
fn a_list_is_no_restart_and_a_phrase_redone_after_a_reset_is_a_retake() {
    let said = [
        ("150,000", 7.5, 8.3), ("views.", 8.3, 8.7), ("150,000", 8.7, 8.86), ("Okay.", 10.67, 11.16),
        ("150,000", 11.48, 12.02), ("views,", 12.02, 12.3), ("1", 12.32, 12.46), ("million", 12.46, 12.88), ("views,", 12.88, 13.02),
        ("6", 13.02, 13.3), ("million", 13.3, 13.7), ("views,", 13.7, 14.0), ("60,000", 14.1, 14.6), ("likes.", 14.6, 15.0),
    ];
    let words: Vec<Word> = said.iter().map(|(t, a, b)| w(t, *a, *b)).collect();
    let levels = Levels::from_pcm(&sound(16., &[(7., 15.5, "voice")]), RATE);
    let groups = retakes(&words, &levels);
    assert!(
        groups.iter().all(|g| !g.phrase.contains("million")),
        "a list of items is no restart: {groups:#?}"
    );
    let g = groups
        .iter()
        .find(|g| g.phrase.starts_with("150,000 views"))
        .unwrap_or_else(|| panic!("the redone take: {groups:#?}"));
    assert_eq!(g.kind, "restart", "{g:#?}");
    assert_eq!(g.confidence, "high", "{g:#?}");
    assert_eq!(g.deliveries.last().unwrap().start, 11.48, "{g:#?}");
    // A real restart is still one.
    let again: Vec<Word> = [("we", 0.0, 0.2), ("were", 0.2, 0.4), ("in", 0.4, 0.5), ("the,", 0.5, 0.7), ("we", 1.2, 1.4), ("were", 1.4, 1.6), ("in", 1.6, 1.7), ("the", 1.7, 1.8), ("city.", 1.8, 2.2)]
        .iter()
        .map(|(t, a, b)| w(t, *a, *b))
        .collect();
    assert!(retakes(&again, &levels).iter().any(|g| g.kind == "restart"));
}

/// w258, five-tips: speech the transcript timed short ("million" ends at
/// 1.4 s by its time but sounds on to 1.62 s, at speaking level, with a
/// sound gap after it). A pause cut whose start falls in that sound is not
/// kept where asked: it moves onto the quiet after it, or is held; and an
/// edge whose kept side approaches on quiet stays put.
#[test]
fn an_edge_at_speech_level_no_word_explains_is_moved_or_held() {
    let pcm = sound(3., &[(1.0, 1.62, "voice"), (2.1, 2.8, "voice")]);
    let (levels, _, quiet) = read(&pcm);
    let words = [w("million", 1.0, 1.4), w("views", 2.1, 2.8)];
    let same = |t: f64| t;
    let c = clip(&words, &levels, &quiet, &same);
    match place_edge_within(&c, 1.6, true, None, Some(1.4)) {
        Placed::Snapped { to, .. } => assert!(to >= 1.62, "{to}"),
        Placed::Held { .. } => {}
        other => panic!("an edge in speech was kept: {other:?}"),
    }
    // Just past the sound: quiet at the instant, but the kept piece would
    // play the voice right up to the cut and stop it dead.
    let past = (1.62 * 30_f64).ceil() / 30.;
    assert!(c.approach(past, true).is_some());
    match place_edge_within(&c, past, true, None, Some(1.4)) {
        Placed::Snapped { to, .. } => assert!(to >= 1.62 + EDGE_APPROACH - 1. / 30., "{to}"),
        Placed::Held { .. } => {}
        other => panic!("an edge right after speech was kept: {other:?}"),
    }
    assert!(c.approach(1.6, true).is_some());
    assert!(c.approach(1.8, true).is_none());
    assert_eq!(place_edge_within(&c, 1.8, true, None, Some(1.4)), Placed::Kept);
}
