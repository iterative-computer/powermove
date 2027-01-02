//! Listening to a composition's joins (`pm.review({ listen: true })`): the
//! mix around each cut is rendered, every window is heard again in one job
//! by the on-device speech model, each window goes through the word
//! aligner, and what is heard is set against the words that should play
//! there ([`pm_transcribe::listen`]). A clipped word, a doubled word, a cut
//! breath or garbled words at a join are found by ear, not by the
//! transcript's times alone.
use crate::{dialogue::Linear, transcription};
use pm_kernel::Published;
use pm_transcribe::{
    align::{self, LetterFit},
    listen::{self as l, Cut, Said},
    perception as p,
    pipeline::{Resampler, Word},
};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, atomic::AtomicBool},
    time::Instant,
};

const RATE: f64 = 16_000.;
/// Seconds listened to either side of a cut (out to the nearest gap
/// between words, at most [`STRETCH`] further).
const SPAN: f64 = 1.;
const STRETCH: f64 = 0.6;
/// Silence between windows in the one transcription job.
const GAP: f64 = 0.6;
/// Context either side of a word read again from its own recording.
const CONTEXT: f64 = 0.3;
/// A window's words heard before (by the window's sound, the words expected
/// in it and [`HEARING`]), kept in the profile's media cache so the same
/// audio gets the same verdict in every review and every session (w233: joins
/// nobody touched flipped clean and clipped between reviews).
const HEARING: &str = "listen-7";
/// Words heard this near the composition's start (seconds) have little sound
/// before them (w233: "today" at 0.63 s was flagged at three different edges).
pub const START_CONTEXT: f64 = 1.;

/// A clip whose words can be expected: its media and timing.
pub struct Piece<'a> {
    pub path: &'a PathBuf,
    pub clip: Linear,
}
/// A word the composition plays, composition seconds, with where it comes
/// from.
struct Played {
    said: Said,
    path: PathBuf,
    source: (f64, f64),
}
/// Only the words the edit means to play: a word a recorded cut removes is
/// never expected, wherever the cut's edge sits in it (w261).
fn played(
    pieces: &[Piece],
    words: &HashMap<PathBuf, Arc<crate::dialogue::Reading>>,
    intent: &crate::intent::Intent,
) -> Vec<Played> {
    let mut out: Vec<Played> = vec![];
    for piece in pieces {
        let Some(reading) = words.get(piece.path) else {
            continue;
        };
        let c = piece.clip;
        let (s0, s1) = (c.trim, c.source(c.from + c.dur));
        for w in reading.words.iter().filter(|w| p::spoken(w)) {
            if w.end <= s0 || w.start >= s1 || intent.removes(piece.path, w) {
                continue;
            }
            let (a, b) = (w.start.max(s0), w.end.min(s1));
            let kept = (b - a) / (w.end - w.start).max(1e-6);
            if kept < 0.1 {
                continue;
            }
            let cut = if w.start < s0 - 0.005 {
                Cut::Start
            } else if w.end > s1 + 0.005 {
                Cut::End
            } else {
                Cut::Whole
            };
            out.push(Played {
                said: Said {
                    text: w.text.trim().to_owned(),
                    start: c.composition(a),
                    end: c.composition(b),
                    kept,
                    cut,
                },
                path: piece.path.clone(),
                source: (w.start, w.end),
            });
        }
    }
    out.sort_by(|a, b| a.said.start.total_cmp(&b.said.start));
    // A picture and its separated sound play the same words once.
    out.dedup_by(|b, a| {
        p::token(&a.said.text) == p::token(&b.said.text)
            && (a.said.start - b.said.start).abs() < 0.02
    });
    out
}
/// Under the loudest voice of its file by this much (dB), a word's voice is
/// a quieter one: off-mic, across the room.
const QUIETER_VOICE_DB: f64 = 6.;
/// How far (dB) the voice saying `word` (played in [a, b], composition
/// seconds) sits under its file's loudest voice, when it is a quieter one.
fn quieter_voice(
    played: &[Played],
    words: &HashMap<PathBuf, Arc<crate::dialogue::Reading>>,
    a: f64,
    b: f64,
    word: &str,
) -> Option<f64> {
    let w = played
        .iter()
        .find(|w| w.said.start < b && w.said.end > a && p::token(&w.said.text) == p::token(word))?;
    let value = &words.get(&w.path)?.value;
    let levels: Vec<f64> = value["speakers"]["levelsDb"]
        .as_array()?
        .iter()
        .filter_map(Value::as_f64)
        .collect();
    let loudest = levels.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let speaker = value["words"].as_array()?.iter().find_map(|x| {
        let start = x.get(1)?.as_f64()?;
        ((start - w.source.0).abs() < 0.005).then(|| x.get(3)?.as_u64()).flatten()
    })? as usize;
    let by = loudest - levels.get(speaker)?;
    (levels.len() > 1 && by >= QUIETER_VOICE_DB).then_some(by)
}
/// The composition's mix over each span (composition seconds), 16 kHz mono.
fn render(
    published: &Published,
    profile: &Path,
    comp: &str,
    spans: &[(f64, f64)],
) -> Result<Vec<Vec<f32>>, String> {
    const MIX: u32 = 48_000;
    let sources = crate::media::sources(published, profile).map_err(|e| e.to_string())?;
    let resolver = move |asset_id: &str| sources.get(asset_id).cloned();
    let cache = pm_audio::SourceCache::new(64 << 20, 0);
    let result = (|| -> Result<Vec<Vec<f32>>, String> {
        let graph = pm_audio::MixGraph::build(
            &published.snapshot.document,
            comp,
            &mut pm_eval::Evaluator::new(),
            &cache,
            &resolver,
        )
        .map_err(|e| e.to_string())?;
        let graph = Arc::new(graph);
        spans
            .iter()
            .map(|&(a, b)| {
                // Each window from a mixer of its own, so its samples depend
                // on the composition alone, never on the window rendered
                // before it.
                let mut mixer = pm_audio::Mixer::new(
                    pm_audio::MixFormat::stereo(MIX),
                    published.snapshot.document.clone(),
                    graph.clone(),
                    pm_eval::Evaluator::new(),
                    cache.clone(),
                );
                let (first, end) = (
                    (a * f64::from(MIX)).round() as i64,
                    (b * f64::from(MIX)).round() as i64,
                );
                let mut resampler = Resampler::new(MIX);
                let mut out = Vec::with_capacity(((b - a) * RATE) as usize + 64);
                let mut planes = vec![vec![], vec![]];
                pm_audio::offline::render(&mut mixer, first, end, 4096, |_, inter| {
                    for (c, plane) in planes.iter_mut().enumerate() {
                        plane.clear();
                        plane.extend(inter.iter().skip(c).step_by(2).copied());
                    }
                    resampler.push(&planes, &mut out);
                    Ok(())
                })
                .map_err(|e| e.to_string())?;
                resampler.finish(&mut out);
                out.truncate(((b - a) * RATE).round() as usize);
                Ok(out)
            })
            .collect()
    })();
    cache.shutdown();
    result
}
fn ms(t: Instant) -> u64 {
    t.elapsed().as_millis() as u64
}
fn r2(v: f64) -> f64 {
    (v * 100.).round() / 100.
}
/// How a word fits its own recording, uncut. Kept: a cut nudged until it
/// sounds right asks for the same few words every time.
fn own_fit(aligner: &align::Aligner, w: &Played) -> Option<LetterFit> {
    type Key = (PathBuf, Option<std::time::SystemTime>, [u64; 2], String);
    static KEPT: Mutex<Option<HashMap<Key, Option<LetterFit>>>> = Mutex::new(None);
    let changed = std::fs::metadata(&w.path).and_then(|m| m.modified()).ok();
    let key = (w.path.clone(), changed, [w.source.0.to_bits(), w.source.1.to_bits()], w.said.text.clone());
    let kept = || KEPT.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(fit) = kept().as_ref().and_then(|k| k.get(&key)) {
        return *fit;
    }
    let pcm = crate::dialogue::pcm(&w.path, (w.source.0 - CONTEXT).max(0.), w.source.1 + CONTEXT)?;
    let fit = align::letter_fits(&aligner.emissions(&pcm), &[w.said.text.as_str()])[0];
    let mut kept = kept();
    let kept = kept.get_or_insert_default();
    if kept.len() >= 4096 {
        kept.clear();
    }
    kept.insert(key, fit);
    fit
}
/// Listens to every join in `joins` (each gets `listen`, and a problem for
/// any join that does not sound clean); returns what it took.
#[allow(clippy::too_many_arguments)]
pub fn joins(
    published: &Published,
    profile: &Path,
    comp: &str,
    duration: f64,
    pieces: &[Piece],
    words: &HashMap<PathBuf, Arc<crate::dialogue::Reading>>,
    intent: &crate::intent::Intent,
    joins: &mut [Value],
) -> Value {
    let started = Instant::now();
    if joins.is_empty() {
        return json!({"joins": 0, "ms": 0});
    }
    let played = played(pieces, words, intent);
    // Every join of the composition (a piece of a media meeting another that
    // skips its source), whether or not it is listened to now.
    let mut cuts_at: Vec<f64> = vec![];
    for p in pieces {
        let end = p.clip.from + p.clip.dur;
        let skips = pieces.iter().any(|q| {
            q.path == p.path && (q.clip.from - end).abs() < 1e-3 && (q.clip.trim - p.clip.source(end)).abs() > 1e-3
        });
        if skips {
            cuts_at.push(end);
        }
    }
    // Each window: a second either side of the cut, out to a gap.
    let windows: Vec<(f64, f64)> = joins
        .iter()
        .map(|j| {
            let at = j["at"].as_f64().unwrap_or(0.);
            let (mut a, mut b) = ((at - SPAN).max(0.), (at + SPAN).min(duration.max(at)));
            for w in &played {
                if w.said.start < a && w.said.end > a && a - w.said.start <= STRETCH {
                    a = (w.said.start - 0.05).max(0.);
                }
                if w.said.start < b && w.said.end > b && w.said.end - b <= STRETCH {
                    b = (w.said.end + 0.05).min(duration.max(at));
                }
            }
            (a, b)
        })
        .collect();
    // Each join's own stretch of the window: never past the joins either
    // side (w247: restoring a pause cut 0.6 s before an "and" join changed
    // that join's window, and its verdict flipped clean to clipped). The
    // verdict is kept by the sound and words of its own two pieces, so a
    // change elsewhere in the edit keeps it; the ear still hears the whole
    // window for context.
    let own: Vec<(f64, f64)> = joins
        .iter()
        .zip(&windows)
        .map(|(j, &(a, b))| {
            let at = j["at"].as_f64().unwrap_or(0.);
            let lo = cuts_at.iter().copied().filter(|&c| c < at - 1e-3 && c > a).fold(a, f64::max);
            let hi = cuts_at.iter().copied().filter(|&c| c > at + 1e-3 && c < b).fold(b, f64::min);
            (lo, hi)
        })
        .collect();
    let lap = Instant::now();
    let sound = match render(published, profile, comp, &windows) {
        Ok(s) => s,
        Err(e) => {
            return json!({"joins": joins.len(), "error": format!("The mix could not be rendered: {e}")});
        }
    };
    let render_ms = ms(lap);
    // A join heard before, with the same sound around it and the same words
    // expected, keeps its verdict: a later review hears only what changed
    // (w227: every pass took about 11 s), and the same audio always gets the
    // same verdict (w233). The sound is keyed at 16-bit depth, so a
    // difference no one can hear doesn't make a new verdict.
    let store = crate::media::cache_root(profile).join("listen");
    let keys: Vec<String> = windows
        .iter()
        .zip(&own)
        .zip(&sound)
        .zip(joins.iter())
        .map(|(((&(wa, _), &(a, b)), pcm), join)| {
            let mut h = blake3::Hasher::new();
            h.update(HEARING.as_bytes());
            let (i, k) = (((a - wa) * RATE).round().max(0.) as usize, ((b - wa) * RATE).round().max(0.) as usize);
            for x in &pcm[i.min(pcm.len())..k.min(pcm.len())] {
                h.update(&((x.clamp(-1., 1.) * 32767.).round() as i16).to_le_bytes());
            }
            let ms = |t: f64| ((t * 1000.).round() as i64).to_le_bytes();
            h.update(&ms(join["at"].as_f64().unwrap_or(0.) - a));
            for w in played.iter().filter(|w| w.said.start < b && w.said.end > a) {
                h.update(w.said.text.as_bytes());
                h.update(&ms(w.said.start - a));
                h.update(&ms(w.said.end - a));
                h.update(&ms(w.said.kept));
            }
            h.update(join["gone"].to_string().as_bytes());
            h.update(join["owed"].to_string().as_bytes());
            h.update(join["audio"]["breaths"].to_string().as_bytes());
            h.update(join["audio"]["clicks"].to_string().as_bytes());
            h.finalize().to_hex()[..32].to_owned()
        })
        .collect();
    let cached: Vec<Option<Value>> = keys
        .iter()
        .map(|k| {
            std::fs::read(store.join(format!("{k}.json")))
                .ok()
                .and_then(|b| serde_json::from_slice(&b).ok())
        })
        .collect();
    let reused = cached.iter().filter(|c| c.is_some()).count();
    // Each window not heard before is heard on its own, with a little
    // silence either side: what a window hears never depends on the other
    // windows of the review (one job for all of them chunked them
    // differently whenever any join changed).
    let lap = Instant::now();
    let gap = vec![0f32; (GAP * RATE) as usize];
    let aligner = transcription::word_aligner();
    // The speech model and the aligner's own (two devices) hear the new
    // windows at the same time.
    let (heard_by, mut ems) = std::thread::scope(|both| {
        // Six windows at a time (w242: the aligner ran window after window,
        // about 1 s a join, 90% of a review with listen).
        let ems = aligner.as_deref().map(|aligner| {
            let (sound, cached) = (&sound, &cached);
            both.spawn(move || {
                let mut ems: Vec<Option<align::Emissions>> = Vec::with_capacity(sound.len());
                for (chunk, base) in sound.chunks(6).zip((0..).step_by(6)) {
                    if pm_transcribe::lifetime::closing() {
                        break;
                    }
                    std::thread::scope(|s| {
                        let handles: Vec<_> = chunk
                            .iter()
                            .enumerate()
                            .map(|(j, pcm)| {
                                let need = cached[base + j].is_none();
                                s.spawn(move || need.then(|| aligner.emissions(pcm)))
                            })
                            .collect();
                        ems.extend(handles.into_iter().map(|h| h.join().unwrap_or(None)));
                    });
                }
                ems
            })
        });
        let heard_by: Result<Vec<Vec<Word>>, _> = sound
            .iter()
            .zip(&cached)
            .map(|(s, hit)| {
                if hit.is_some() {
                    return Ok(vec![]);
                }
                let one = [&gap[..], s, &gap].concat();
                transcription::hear(one, Arc::new(AtomicBool::new(false)))
            })
            .collect();
        (heard_by, ems.and_then(|e| e.join().ok()).unwrap_or_default())
    });
    let heard_by = match heard_by {
        Ok(heard) => heard,
        Err(e) => {
            return json!({"joins": joins.len(), "error": format!("Listening needs the speech model: {e}")});
        }
    };
    let hear_ms = ms(lap);
    let lap = Instant::now();
    let mut counts: HashMap<String, usize> = HashMap::new();
    for (k, join) in joins.iter_mut().enumerate() {
        if pm_transcribe::lifetime::closing() {
            return json!({"error": "Listening was cancelled."});
        }
        let (a, b) = windows[k];
        let mut v = match cached[k].clone() {
            Some(hit) => hit,
            None => {
                let at = join["at"].as_f64().unwrap_or(0.) - a;
                let len = sound[k].len() as f64 / RATE;
                let mut heard: Vec<Word> = heard_by[k]
                    .iter()
                    .filter(|w| {
                        let mid = (w.start + w.end) / 2. - GAP;
                        (-0.05..len + 0.05).contains(&mid)
                    })
                    .map(|w| Word {
                        text: w.text.clone(),
                        start: (w.start - GAP).max(0.),
                        end: (w.end - GAP).min(len),
                        confidence: w.confidence,
                    })
                    .collect();
                let mut here: Vec<&Played> = played
                    .iter()
                    .filter(|w| w.said.start < b && w.said.end > a)
                    .collect();
                let mut expected: Vec<Said> = here
                    .iter()
                    .map(|w| Said {
                        start: w.said.start - a,
                        end: w.said.end - a,
                        ..w.said.clone()
                    })
                    .collect();
                let mut unplaced: Vec<String> = vec![];
                let mut second: Vec<Word> = vec![];
                let mut fits = vec![None; expected.len()];
                let mut reference: Vec<Option<LetterFit>> = vec![None; expected.len()];
                if let Some(aligner) = &aligner {
                    let em = match ems.get_mut(k).and_then(Option::take) {
                        Some(em) => em,
                        None => aligner.emissions(&sound[k]),
                    };
                    // The second ear: what the aligner's own model hears here, given no words.
                    second = align::greedy(&em);
                    align::refine(&em, &mut heard);
                    let texts: Vec<&str> = expected.iter().map(|w| w.text.as_str()).collect();
                    fits = align::letter_fits(&em, &texts);
                    // A word near the cut that scores low is read again in its own
                    // recording, uncut: a speaker's own soft edge is not the cut's.
                    for (i, w) in here.iter().enumerate() {
                        let near = expected[i].end >= at - l::NEAR_CUT
                            && expected[i].start <= at + l::NEAR_CUT;
                        let weak = if expected[i].kept < l::HALF_KEPT {
                            l::SOFT
                        } else {
                            l::LOW
                        };
                        let suspect = fits[i]
                            .is_none_or(|f| f.head < weak || f.tail < weak || f.score < l::GARBLED);
                        if !near || !suspect || fits[i].is_none() {
                            continue;
                        }
                        reference[i] = own_fit(aligner, w);
                    }
                    // A word nobody hears that doesn't sound like itself in its own
                    // recording either has the wrong times in the transcript: it
                    // can't be expected here, and forcing it would push its
                    // neighbours.
                    let said = |i: usize| {
                        heard
                            .iter()
                            .any(|h| p::token(&h.text) == p::token(&expected[i].text))
                    };
                    let misplaced: Vec<usize> = (0..expected.len())
                        .filter(|&i| reference[i].is_some_and(|r| r.score < l::LOW) && !said(i))
                        .collect();
                    if !misplaced.is_empty() {
                        unplaced = misplaced
                            .iter()
                            .map(|&i| expected[i].text.clone())
                            .collect();
                        for &i in misplaced.iter().rev() {
                            expected.remove(i);
                            here.remove(i);
                            reference.remove(i);
                        }
                        let texts: Vec<&str> = expected.iter().map(|w| w.text.as_str()).collect();
                        fits = align::letter_fits(&em, &texts);
                    }
                }
                let audio = &join["audio"];
                let breaths: Vec<(f64, f64)> = audio["breaths"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|x| x["touchesCut"] == true)
                    .filter_map(|x| Some((at + x["start"].as_f64()?, at + x["end"].as_f64()?)))
                    .collect();
                let clicks: Vec<f64> = audio["clicks"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|x| Some(at + x["at"].as_f64()?))
                    .collect();
                let gone: Vec<String> = join["gone"].as_array().into_iter().flatten().filter_map(|g| g.as_str().map(str::to_owned)).collect();
                let mut v = l::verdict(&l::Join {
                    at,
                    expected: &expected,
                    heard: &heard,
                    fits: &fits,
                    reference: &reference,
                    breaths: &breaths,
                    clicks: &clicks,
                    gone: &gone,
                });
                if !unplaced.is_empty() {
                    v["unplaced"] = json!(unplaced);
                }
                if aligner.is_some() {
                    v["secondEar"] = l::second_ear(&expected, at, &second);
                    // The text judge (w257): both ears' words set against
                    // every word the edit keeps, in order, by their letters;
                    // the read's times only break ties between repeats.
                    // The words the cut took without naming them are meant
                    // too, at the join: not hearing them is a word lost.
                    let mut meant: Vec<pm_transcribe::verify::Meant> = played
                        .iter()
                        .map(|w| pm_transcribe::verify::Meant { text: w.said.text.clone(), at: w.said.start - a })
                        .collect();
                    let owed = join["owed"].as_array().into_iter().flatten().filter_map(Value::as_str);
                    let place = meant.partition_point(|m| m.at < at - 1e-4);
                    meant.splice(place..place, owed.map(|t| pm_transcribe::verify::Meant { text: t.to_owned(), at }));
                    v["text"] = l::by_text(&meant, &heard, &second, at);
                    // A word both ears pass over is held to its letters too
                    // (the listener's test): forced onto this window's
                    // sound, against the same word in its own recording.
                    // Letters that fit nearly as well are in the sound (a
                    // name, a quieter voice): unsure, not the verdict.
                    let lost = v["text"]["verdict"].as_str().is_some_and(|t| ["clipped:", "missing:", "garbled"].iter().any(|k| t.starts_with(k)));
                    let said: Vec<String> = v["text"]["ear"]["meant"].as_str().unwrap_or("").split_whitespace().map(p::token).collect();
                    if lost && let Some(aligner) = &aligner {
                        let near = |i: usize| (expected[i].start.max(at) - expected[i].end.min(at)).max(0.);
                        let mut held = vec![];
                        for word in &said {
                            let Some(i) = (0..expected.len()).filter(|&i| p::token(&expected[i].text) == *word).min_by(|&x, &y| near(x).total_cmp(&near(y))) else { continue };
                            let Some(fit) = fits.get(i).copied().flatten() else { continue };
                            let w = here[i];
                            if let Some(own) = own_fit(aligner, w) {
                                held.push((word.clone(), fit.score, own.score));
                            }
                        }
                        if !held.is_empty() && held.iter().all(|(_, here, own)| *here >= own - l::DROP) {
                            let t = v["text"]["verdict"].clone();
                            v["text"]["unsure"] = t;
                            v["text"]["verdict"] = json!("clean");
                            v["text"]["letters"] = json!(held.iter().map(|(w, h, o)| json!({"word": w, "here": (f64::from(*h) * 100.).round() / 100., "recording": (f64::from(*o) * 100.).round() / 100.})).collect::<Vec<_>>());
                        }
                    }
                }
                v["discontinuity"] = l::discontinuity(&sound[k], at);
                if std::fs::create_dir_all(&store).is_ok() {
                    let path = store.join(format!("{}.json", keys[k]));
                    let tmp = path.with_extension("tmp");
                    if std::fs::write(&tmp, v.to_string()).is_ok() {
                        let _ = std::fs::rename(&tmp, &path);
                    }
                }
                v
            }
        };
        v["window"] = json!([r2(a), r2(b)]);
        // One verdict per join (w231): the ear, the second ear, the levels
        // and the words, each said, with whether they agree.
        let ear = v["verdict"].as_str().unwrap_or("clean").to_owned();
        // A join cut at a dip or on the same word sits in sound by design:
        // the levels don't judge it.
        // (A fade over another voice, `overlap`, is no dip: levels judge it.)
        // A run-in cut (a filler cut where it runs into a kept word) sits in
        // sound by design too: the ears judge it.
        let tight = join["tight"].is_object() && (join["tight"]["overlap"] != true || join["tight"]["runIn"] == true);
        let edge = |side: &str| join["edgeInWord"][side].as_str().filter(|_| !tight).map(str::to_owned);
        let (out_w, in_w) = (edge("out"), edge("in"));
        let doubled = join["doubled"].as_str().map(str::to_owned);
        let (one, judges) = l::one_verdict(&ear, &v["words"], &v["secondEar"], [out_w.as_deref(), in_w.as_deref()], doubled.as_deref(), &v["discontinuity"]);
        v["ear"] = json!(ear);
        // Both ears, by text, hear a word lost, doubled or left at the cut
        // that the judges by time called clean: the words stand (w257: the
        // read's times put "150,000" a second away, and every judge by time
        // agreed with them).
        let (one, judges) = match v["text"]["verdict"].as_str().filter(|t| *t != "clean") {
            Some(t) if one == "clean" => {
                let mut j = judges;
                j["text"] = json!(t);
                j["agree"] = json!(false);
                j["why"] = json!(format!("by text: both ears' words, set against the words the edit keeps, find “{}” where the edit means “{}” at the cut", v["text"]["ear"]["heard"].as_str().unwrap_or(""), v["text"]["ear"]["meant"].as_str().unwrap_or("")));
                (t.to_owned(), j)
            }
            _ => {
                let mut j = judges;
                j["text"] = v["text"]["verdict"].clone();
                if let Some(u) = v["text"]["unsure"].as_str() {
                    j["textUnsure"] = json!(u);
                }
                (one, j)
            }
        };
        // A word of a quieter voice than the file's main one (w237: an
        // interviewer's line under the guest's mic was heard "clipped"): the
        // speech model hears that voice poorly, so its losing the word is no
        // clip unless the levels put the edge in it.
        let (one, judges) = match one.strip_prefix("clipped:") {
            Some(word) if judges["levels"] == "clean" => match quieter_voice(&played, words, a, b, word) {
                Some(by) => {
                    v["quieterVoice"] = json!(format!("“{word}” is a voice {by:.0} dB under the main one, which the speech model hears poorly; the levels don't put the edge in it"));
                    v["confidence"] = json!(0.35);
                    let mut j = judges;
                    j["unsure"] = json!(one);
                    j["why"] = json!("a quieter voice: the speech model's miss is no clip, and the levels don't put the edge in it");
                    ("clean".to_owned(), j)
                }
                None => (one, judges),
            },
            _ => (one, judges),
        };
        if let Some(u) = judges["unsure"].as_str() {
            v["unsure"] = json!(format!("{u}: by the letter fits alone; the speech model hears the word and the levels don't put the edge in it"));
            v["confidence"] = json!(0.35);
        }
        // A word in the composition's first second has little sound before it
        // to be heard against (w233: "today" at 0.63 s): a clip there that
        // only the speech model heard, with the levels clean, is a weak call.
        if let Some(word) = one.strip_prefix("clipped:") {
            let first = played.iter().find(|w| w.said.start < START_CONTEXT && w.said.end > a && w.said.start < b && p::token(&w.said.text) == p::token(word));
            if let Some(w) = first.filter(|_| judges["levels"] == "clean") {
                v["confidence"] = json!(v["confidence"].as_f64().unwrap_or(0.6).min(0.5));
                v["nearStart"] = json!(format!("{} s from the composition's start: the ear hears little before it", r2(w.said.start)));
            }
        }
        // A word inside the cut's span that the cut doesn't name is a word
        // the edit keeps whose sound the cut took (w261: "the earth. flew
        // F-22s" graded clean while the join's own lists had "I" gone): lost
        // by construction, whatever the ears made of the join.
        let owed: Vec<&str> = join["owed"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
        let (one, judges) = match owed.first() {
            Some(w) if !one.starts_with("missing:") && !one.starts_with("clipped:") => {
                let mut j = judges;
                j["owed"] = json!(owed);
                j["agree"] = json!(false);
                j["why"] = json!(format!("the cut takes “{}”, which it doesn't name: the edit keeps it, and its sound is cut", owed.join(" ")));
                v["confidence"] = json!(1.0);
                (format!("missing:{w}"), j)
            }
            _ => (one, judges),
        };
        v["verdict"] = json!(one);
        v["judges"] = judges;
        let verdict = v["verdict"].as_str().unwrap_or("clean").to_owned();
        *counts
            .entry(verdict.split(':').next().unwrap_or("clean").to_owned())
            .or_default() += 1;
        if verdict != "clean" {
            let (kind, word) = verdict.split_once(':').unwrap_or((&verdict, ""));
            let problem = match kind {
                "clipped" => format!(
                    "heard: “{word}” sounds clipped at the cut (heard “{}”)",
                    v["heard"].as_str().unwrap_or("")
                ),
                "doubled" => format!("heard: “{word}” plays on both sides of the cut"),
                "missing" => format!(
                    "heard: “{word}” is gone at the cut, a word the edit keeps (heard “{}”)",
                    v["text"]["ear"]["heard"].as_str().unwrap_or("")
                ),
                "left" => format!(
                    "heard: “{word}” still plays at the cut, a word the cut removes (heard “{}”): its sound sits outside the range cut (pm.media.locate finds it)",
                    v["heard"].as_str().unwrap_or("")
                ),
                "garbled" => format!(
                    "heard: the words at the cut come out as “{}”, not “{}”",
                    v["heard"].as_str().unwrap_or(""),
                    v["expected"].as_str().unwrap_or("")
                ),
                "breath-cut" => "heard: a breath plays cut off at the cut".to_owned(),
                _ => "heard: a click at the cut".to_owned(),
            };
            if let Some(problems) = join["problems"].as_array_mut() {
                problems.push(json!(problem));
            }
        }
        join["listen"] = v;
    }
    json!({
        "joins": joins.len(),
        "verdicts": counts,
        "aligned": aligner.is_some(),
        "reused": reused,
        "ms": {"render": render_ms, "hear": hear_ms, "align": ms(lap), "total": ms(started)},
    })
}
