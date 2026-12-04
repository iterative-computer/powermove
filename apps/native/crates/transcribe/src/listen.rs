//! Listening to a join: the joined sound around a cut, heard again by the
//! speech model and forced through the aligner, against the words that
//! should play there. A word clipped at the cut is missing, heard as a
//! fragment, or the letters the cut took score far under the same word in
//! its own recording; a doubled word is heard on both sides of the cut; a
//! breath the cut splits plays with no word on it.
use crate::{
    align::LetterFit,
    perception::{is_filler, token, uncontract},
    pipeline::Word,
};
use serde_json::{Value, json};

/// Which edge of a word a cut took: none, its end (at an out edge) or its
/// start (at an in edge).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cut {
    Whole,
    End,
    Start,
}
/// A word that should play in the listened window, window seconds.
#[derive(Clone, Debug)]
pub struct Said {
    pub text: String,
    pub start: f64,
    pub end: f64,
    /// The share of the word that plays (1 when whole), by its transcript times.
    pub kept: f64,
    pub cut: Cut,
}
/// One join as listened to, all times window seconds.
pub struct Join<'a> {
    /// The cut.
    pub at: f64,
    pub expected: &'a [Said],
    /// What the speech model heard, aligned.
    pub heard: &'a [Word],
    /// The expected words forced onto the window's sound, index for index.
    pub fits: &'a [Option<LetterFit>],
    /// The same words forced onto their own recording, uncut (index for
    /// index; `None` where not read).
    pub reference: &'a [Option<LetterFit>],
    /// Breaths the cut splits.
    pub breaths: &'a [(f64, f64)],
    /// Clicks near the cut.
    pub clicks: &'a [f64],
    /// The words the cut removes (w244: "Um anyways" was heard and called
    /// clean): one heard near the cut that should not play is `left`.
    pub gone: &'a [String],
}

/// Words this near the cut (seconds) are judged; further out the window
/// only gives the speech model context.
pub const NEAR_CUT: f64 = 0.5;
/// A letter forced onto sound that lacks it scores under this (mean
/// log-probability; a spoken letter scores near 0).
pub const LOW: f32 = -3.;
/// ... and this much under the same letters in the word's own recording.
pub const DROP: f32 = 2.5;
/// Under this, the letters are not there at all, whatever the recording.
pub const LOST: f32 = -7.;
/// A word the cut left less than this share of is judged only when heard.
pub const REMNANT: f64 = 0.35;
/// A word cut this near (seconds) is this join's; further, another join's
/// in the same window.
pub const AT_CUT: f64 = 0.04;
/// A word the cut took a good part of (under [`HALF_KEPT`] plays) is
/// clipped on a weaker sign: its cut letters under [`SOFT`] and at least
/// [`SOFT_DROP`] under its own recording.
pub const HALF_KEPT: f64 = 0.75;
pub const SOFT: f32 = -2.;
pub const SOFT_DROP: f32 = 1.5;
/// Words near the cut scoring under this on average are garbled.
pub const GARBLED: f32 = -4.5;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Op {
    Same(usize, usize),
    Near(usize, usize),
    Other(usize, usize),
    Missing(usize),
    Extra(usize),
}
fn compared(text: &str) -> String {
    let t = token(text);
    uncontract(&t).to_owned()
}
fn edits(a: &str, b: &str) -> usize {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for i in 1..=a.len() {
        let mut prev = row[0];
        row[0] = i;
        for j in 1..=b.len() {
            let cur = row[j];
            row[j] = (prev + usize::from(a[i - 1] != b[j - 1]))
                .min(row[j] + 1)
                .min(row[j - 1] + 1);
            prev = cur;
        }
    }
    row[b.len()]
}
/// `heard` is a piece of `said`: its start or its end.
fn fragment(said: &str, heard: &str) -> bool {
    heard.len() >= 2
        && heard.len() < said.len()
        && (said.starts_with(heard) || said.ends_with(heard))
}
fn near(a: &str, b: &str) -> bool {
    fragment(a, b)
        || fragment(b, a)
        || (a.len().max(b.len()) >= 4 && edits(a, b) <= 1)
        || (a.len().max(b.len()) >= 7 && edits(a, b) <= 2)
}
/// The cheapest word-for-word alignment of what was said and what was heard.
fn align(said: &[String], heard: &[String]) -> Vec<Op> {
    let (n, m) = (said.len(), heard.len());
    let cost = |i: usize, j: usize| -> f64 {
        if said[i] == heard[j] {
            0.
        } else if near(&said[i], &heard[j]) {
            0.5
        } else {
            1.
        }
    };
    let mut d = vec![vec![0f64; m + 1]; n + 1];
    for (i, row) in d.iter_mut().enumerate() {
        row[0] = i as f64;
    }
    for j in 0..=m {
        d[0][j] = j as f64;
    }
    for i in 1..=n {
        for j in 1..=m {
            d[i][j] = (d[i - 1][j - 1] + cost(i - 1, j - 1))
                .min(d[i - 1][j] + 1.)
                .min(d[i][j - 1] + 1.);
        }
    }
    let (mut i, mut j, mut ops) = (n, m, vec![]);
    while i > 0 || j > 0 {
        if i > 0 && j > 0 && (d[i][j] - (d[i - 1][j - 1] + cost(i - 1, j - 1))).abs() < 1e-9 {
            let c = cost(i - 1, j - 1);
            ops.push(if c == 0. {
                Op::Same(i - 1, j - 1)
            } else if c < 1. {
                Op::Near(i - 1, j - 1)
            } else {
                Op::Other(i - 1, j - 1)
            });
            (i, j) = (i - 1, j - 1);
        } else if i > 0 && (d[i][j] - (d[i - 1][j] + 1.)).abs() < 1e-9 {
            ops.push(Op::Missing(i - 1));
            i -= 1;
        } else {
            ops.push(Op::Extra(j - 1));
            j -= 1;
        }
    }
    ops.reverse();
    ops
}
fn r2(v: f64) -> f64 {
    (v * 100.).round() / 100.
}
fn r1(v: f32) -> f64 {
    (f64::from(v) * 10.).round() / 10.
}
fn quote(words: impl Iterator<Item = impl AsRef<str>>) -> String {
    words
        .map(|w| w.as_ref().trim().to_owned())
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// What one join sounds like: `verdict` (`clean`, `clipped:<word>`,
/// `doubled:<word>`, `left:<word>` (a word the cut removes still plays),
/// `garbled`, `breath-cut` or `click`), its confidence,
/// the words heard and expected, and the measurements behind it.
pub fn verdict(j: &Join) -> Value {
    let said: Vec<usize> = (0..j.expected.len())
        .filter(|&i| {
            let t = compared(&j.expected[i].text);
            !t.is_empty() && !is_filler(&t)
        })
        .collect();
    let heard: Vec<usize> = (0..j.heard.len())
        .filter(|&i| {
            let t = compared(&j.heard[i].text);
            !t.is_empty() && !is_filler(&t)
        })
        .collect();
    let said_t: Vec<String> = said
        .iter()
        .map(|&i| compared(&j.expected[i].text))
        .collect();
    let heard_t: Vec<String> = heard.iter().map(|&i| compared(&j.heard[i].text)).collect();
    let ops = align(&said_t, &heard_t);
    // What became of expected word `e` (an index into `expected`).
    let fate = |e: usize| -> Option<Op> {
        let k = said.iter().position(|&s| s == e)?;
        ops.iter().copied().find(|op| match *op {
            Op::Same(a, _) | Op::Near(a, _) | Op::Other(a, _) | Op::Missing(a) => a == k,
            Op::Extra(_) => false,
        })
    };
    let mid = |w: &Said| (w.start + w.end) / 2.;
    // A sliver of a word the cut took nearly all of, which nobody hears,
    // was cut on purpose: not a word to play.
    let remnant =
        |e: usize| j.expected[e].kept < REMNANT && matches!(fate(e), Some(Op::Missing(_)) | None);
    let said: Vec<usize> = said.iter().copied().filter(|&e| !remnant(e)).collect();
    let said_t: Vec<String> = said
        .iter()
        .map(|&i| compared(&j.expected[i].text))
        .collect();
    let ops = align(&said_t, &heard_t);
    let fate = |e: usize| -> Option<Op> {
        let k = said.iter().position(|&s| s == e)?;
        ops.iter().copied().find(|op| match *op {
            Op::Same(a, _) | Op::Near(a, _) | Op::Other(a, _) | Op::Missing(a) => a == k,
            Op::Extra(_) => false,
        })
    };
    // The words either side of the cut: the one it took the end (or start)
    // of, else the last one played before it (first after it), when near.
    let out = said
        .iter()
        .copied()
        .find(|&i| j.expected[i].cut == Cut::End && (j.expected[i].end - j.at).abs() <= AT_CUT)
        .or_else(|| {
            said.iter()
                .copied()
                .filter(|&i| mid(&j.expected[i]) < j.at && j.at - j.expected[i].end <= NEAR_CUT)
                .last()
        });
    let into = said
        .iter()
        .copied()
        .find(|&i| j.expected[i].cut == Cut::Start && (j.expected[i].start - j.at).abs() <= AT_CUT)
        .or_else(|| {
            said.iter()
                .copied()
                .find(|&i| mid(&j.expected[i]) > j.at && j.expected[i].start - j.at <= NEAR_CUT)
        });
    let mut flags: Vec<(String, f64)> = vec![];
    let mut sides = serde_json::Map::new();
    for (name, word) in [("out", out), ("in", into)] {
        let Some(e) = word else { continue };
        let w = &j.expected[e];
        let edge = |f: &LetterFit| if name == "out" { f.tail } else { f.head };
        let fit = j.fits.get(e).copied().flatten();
        let reference = j.reference.get(e).copied().flatten();
        let (heard_as, asr) = match fate(e) {
            Some(Op::Same(_, h)) => (Some(&j.heard[heard[h]].text), "heard"),
            Some(Op::Near(_, h)) => {
                let t = &heard_t[h];
                let what = if fragment(&said_t[said.iter().position(|&s| s == e).unwrap_or(0)], t) {
                    "fragment"
                } else {
                    "near"
                };
                (Some(&j.heard[heard[h]].text), what)
            }
            Some(Op::Other(_, h)) => (Some(&j.heard[heard[h]].text), "other"),
            _ => (None, "missing"),
        };
        let at_edge = fit.map(|f| edge(&f));
        let drop = at_edge.zip(reference.map(|r| edge(&r))).map(|(a, r)| r - a);
        let fit_bad =
            at_edge.is_some_and(|a| a < LOST || (a < LOW && drop.is_none_or(|d| d >= DROP)));
        let asr_bad = matches!(asr, "missing" | "fragment");
        let kept_bad = w.kept < 0.9;
        let soft = w.kept < HALF_KEPT
            && at_edge.is_some_and(|a| a < SOFT)
            && drop.is_none_or(|d| d >= SOFT_DROP);
        let clipped = (fit_bad && (asr_bad || kept_bad || at_edge.is_some_and(|a| a < LOST)))
            || (asr_bad && (kept_bad || at_edge.is_some_and(|a| a < LOW)))
            || soft;
        let evidence = [fit_bad || soft, asr_bad, kept_bad]
            .iter()
            .filter(|b| **b)
            .count();
        if clipped {
            let confidence = match evidence {
                3 => 0.95,
                2 => 0.8,
                _ => 0.6,
            };
            flags.push((format!("clipped:{}", w.text.trim()), confidence));
        }
        sides.insert(
            name.into(),
            json!({
                "word": w.text.trim(), "kept": r2(w.kept), "heardAs": heard_as.map(|t| t.trim()),
                "asr": asr,
                "edgeScore": at_edge.map(r1), "recordedEdgeScore": reference.map(|r| r1(edge(&r))),
                "drop": drop.map(r1), "score": fit.map(|f| r1(f.score)),
            }),
        );
    }
    // Doubled: the same word heard (or forced and found) on both sides of
    // the cut, or a cut-off start of the word the next side says whole.
    let near_cut = |a: f64, b: f64| b >= j.at - NEAR_CUT && a <= j.at + NEAR_CUT;
    // A repeat the speaker made across the join is theirs, not the cut's
    // (w230: "right people. People will take"): the first ends a sentence
    // and the second starts the next (a "that that" restart stays doubled).
    let own = |x: &Said, _: &Said| x.text.trim_end_matches(['"', '\'', ')', '”', '’']).ends_with(['.', '?', '!']);
    let own_across = |t: &str| {
        said.windows(2).any(|q| {
            let (x, y) = (&j.expected[q[0]], &j.expected[q[1]]);
            compared(&x.text) == t && compared(&y.text) == t && mid(x) < j.at && mid(y) > j.at && own(x, y)
        })
    };
    let mut doubled = None;
    for p in heard.windows(2) {
        let (a, b) = (&j.heard[p[0]], &j.heard[p[1]]);
        let (ta, tb) = (compared(&a.text), compared(&b.text));
        let same = ta == tb || (ta.len() >= 2 && tb.len() > ta.len() + 1 && tb.starts_with(&ta));
        if same && a.start < j.at + 0.1 && b.end > j.at - 0.1 && near_cut(a.start, b.end) {
            // The speaker's own repeat, played whole on one side, is not the join's.
            let one_side = said.windows(2).any(|q| {
                let (x, y) = (&j.expected[q[0]], &j.expected[q[1]]);
                compared(&x.text) == ta
                    && (compared(&y.text) == tb)
                    && ((x.end <= j.at && y.end <= j.at + 0.02)
                        || (x.start >= j.at - 0.02 && y.start >= j.at))
            });
            if !one_side && !(ta == tb && own_across(&ta)) {
                doubled = Some((b.text.trim().to_owned(), 0.85));
                break;
            }
        }
    }
    if doubled.is_none() {
        for q in said.windows(2) {
            let (x, y) = (&j.expected[q[0]], &j.expected[q[1]]);
            let (tx, ty) = (compared(&x.text), compared(&y.text));
            if tx == ty && mid(x) < j.at && mid(y) > j.at && near_cut(x.start, y.end) && !own(x, y) {
                let found = |e: usize| {
                    j.fits
                        .get(e)
                        .copied()
                        .flatten()
                        .is_some_and(|f| f.score >= LOW)
                };
                if found(q[0]) && found(q[1]) {
                    doubled = Some((y.text.trim().to_owned(), 0.7));
                    break;
                }
            }
        }
    }
    if let Some((w, c)) = doubled {
        flags.push((format!("doubled:{w}"), c));
    }
    // A word the cut removes, heard near the cut more often than the words
    // that should play there say it (fillers too: "um" heard where it was
    // cut). Heard against expected both ways: missing and clipped above,
    // present-but-cut here.
    let near_heard = |t: &str| {
        j.heard
            .iter()
            .filter(|h| h.end >= j.at - NEAR_CUT && h.start <= j.at + NEAR_CUT && compared(&h.text) == t)
            .count()
    };
    let near_said = |t: &str| {
        j.expected
            .iter()
            .filter(|w| w.end >= j.at - NEAR_CUT && w.start <= j.at + NEAR_CUT && compared(&w.text) == t)
            .count()
    };
    // A same-word join (w247: "that that", one delivery cut and the other
    // kept) plays the word on purpose; the speech model times it a little
    // off the transcript, so one near-cut window can count it where the
    // other doesn't. Such a word is left only when the whole window is
    // heard saying it more often than it should play.
    let count_heard = |t: &str| j.heard.iter().filter(|h| compared(&h.text) == t).count();
    let count_said = |t: &str| j.expected.iter().filter(|w| compared(&w.text) == t).count();
    let mut seen = vec![];
    for g in j.gone {
        let t = compared(g);
        if t.is_empty() || seen.contains(&t) {
            continue;
        }
        seen.push(t.clone());
        let kept_here = j
            .expected
            .iter()
            .any(|w| compared(&w.text) == t && w.end >= j.at - NEAR_CUT - 0.25 && w.start <= j.at + NEAR_CUT + 0.25);
        let left = if kept_here {
            count_heard(&t) > count_said(&t)
        } else {
            near_heard(&t) > near_said(&t)
        };
        if left {
            flags.push((format!("left:{}", g.trim().trim_matches(|c: char| !c.is_alphanumeric() && c != '\'')), if is_filler(&t) { 0.75 } else { 0.6 }));
            break;
        }
    }
    // Garbled: words near the cut heard as something else, or scoring
    // low throughout where their own recording does not.
    let explained = |e: usize| Some(e) == out || Some(e) == into;
    let mut wrong = 0;
    for op in &ops {
        match *op {
            Op::Other(a, _) | Op::Missing(a)
                if near_cut(j.expected[said[a]].start, j.expected[said[a]].end)
                    && !explained(said[a]) =>
            {
                wrong += 1;
            }
            Op::Extra(b) if near_cut(j.heard[heard[b]].start, j.heard[heard[b]].end) => wrong += 1,
            _ => {}
        }
    }
    let low: Vec<f32> = said
        .iter()
        .filter(|&&e| near_cut(j.expected[e].start, j.expected[e].end))
        .filter_map(|&e| {
            let f = j.fits.get(e).copied().flatten()?;
            let fine = j
                .reference
                .get(e)
                .copied()
                .flatten()
                .is_none_or(|r| r.score - f.score >= DROP);
            fine.then_some(f.score)
        })
        .collect();
    let mean_low = (!low.is_empty()).then(|| low.iter().sum::<f32>() / low.len() as f32);
    if wrong >= 2 || mean_low.is_some_and(|m| m < GARBLED) {
        flags.push((
            "garbled".into(),
            if wrong >= 2 && mean_low.is_some_and(|m| m < GARBLED) {
                0.8
            } else {
                0.55
            },
        ));
    }
    // A breath the cut splits with no word on it; a click at the cut.
    let worded = |a: f64, b: f64| j.heard.iter().any(|w| w.start < b && a < w.end);
    if j.breaths.iter().any(|&(a, b)| !worded(a, b)) {
        flags.push(("breath-cut".into(), 0.6));
    }
    if j.clicks.iter().any(|c| (c - j.at).abs() <= 0.05) {
        flags.push(("click".into(), 0.6));
    }
    let (verdict, confidence) = flags.first().cloned().unwrap_or_else(|| {
        (
            "clean".into(),
            if heard.is_empty() && !said.is_empty() {
                0.4
            } else {
                0.8
            },
        )
    });
    json!({
        "verdict": verdict,
        "confidence": confidence,
        "heard": quote(j.heard.iter().map(|w| w.text.as_str())),
        "expected": quote(j.expected.iter().map(|w| w.text.as_str())),
        "flags": flags.iter().map(|(f, _)| f.as_str()).collect::<Vec<_>>(),
        "words": sides,
        "nearCutMismatches": wrong,
        "nearCutScore": mean_low.map(r1),
    })
}

/// The second ear (the aligner's own model, given no words: see
/// [`crate::align::greedy`]) on the words either side of the cut at `at`:
/// each is `whole` when it hears that word (or one a letter off) over the
/// word's time, `part` when it hears only its start or end, `missing` when
/// it hears neither. All times window seconds.
pub fn second_ear(expected: &[Said], at: f64, heard: &[Word]) -> Value {
    const SLACK: f64 = 0.12;
    let mid = |w: &Said| (w.start + w.end) / 2.;
    let out = expected.iter().filter(|w| mid(w) < at && at - w.end <= NEAR_CUT && !compared(&w.text).is_empty()).last();
    let into = expected.iter().find(|w| mid(w) > at && w.start - at <= NEAR_CUT && !compared(&w.text).is_empty());
    let mut sides = serde_json::Map::new();
    for (name, w) in [("out", out), ("in", into)] {
        let Some(w) = w else { continue };
        let t = compared(&w.text);
        let over: Vec<String> = heard
            .iter()
            .filter(|h| h.end > w.start - SLACK && h.start < w.end + SLACK)
            .map(|h| compared(&h.text))
            .collect();
        let joined = over.concat();
        // Greedy letters run words together ("a living" as "aliving"): the
        // word may be anywhere in what is heard over its time.
        let piece = (t.len().div_ceil(2)).max(2).min(t.len());
        let part = t.is_ascii() && (piece..t.len()).any(|k| joined.contains(&t[..k]) || joined.contains(&t[t.len() - k..]));
        let verdict = if over.iter().any(|h| *h == t || (t.len() >= 4 && near(&t, h) && !fragment(&t, h))) || joined.contains(t.as_str()) {
            "whole"
        } else if part || over.iter().any(|h| fragment(&t, h)) {
            "part"
        } else {
            "missing"
        };
        sides.insert(name.into(), json!({"word": w.text.trim(), "verdict": verdict, "heard": over.join(" ")}));
    }
    let near_words = quote(heard.iter().filter(|h| h.end >= at - NEAR_CUT && h.start <= at + NEAR_CUT).map(|h| h.text.as_str()));
    json!({"heard": near_words, "out": sides.get("out"), "in": sides.get("in")})
}
/// A disagreement this near the cut (seconds from the cut to the words
/// heard, or to the hole where a word should be) is the cut's.
pub const TEXT_AT_CUT: f64 = 0.25;
/// The text judge (w257): each ear's words in the window (the speech model's
/// fresh decode of the rendered join, and the aligner's own free decode)
/// set against the words the edit keeps, in order, by their spoken letters
/// ([`crate::verify::diff`]): never by the read's times, which chose the cut
/// and so can't check it. `meant` is every word the edit keeps (its `at`, in
/// window seconds, only breaks ties between repeats). A word missing,
/// clipped, garbled, doubled or left in at the cut is the verdict when both
/// ears find it; one ear alone is `unsure`.
pub fn by_text(meant: &[crate::verify::Meant], ear: &[Word], second: &[Word], at: f64) -> Value {
    use crate::verify::{Kind, Mismatch, diff_with};
    let at_cut = |m: &Mismatch| !m.edge && m.start - TEXT_AT_CUT <= at && at <= m.end + TEXT_AT_CUT && !(m.kind == Kind::Extra && m.instead.split_whitespace().all(is_filler));
    let judge = |words: &[Word], loose: bool| -> Option<Mismatch> { diff_with(meant, words, true, loose).mismatches.into_iter().find(|m| at_cut(m)) };
    let (first, other) = (judge(ear, false), judge(second, true));
    let verdict_of = |m: &Mismatch| -> String {
        let first_word = |text: &str| text.split_whitespace().next().unwrap_or("").to_owned();
        match m.kind {
            Kind::Clipped => format!("clipped:{}", m.clipped.and_then(|k| meant.get(k)).map_or_else(|| first_word(&m.said), |w| w.text.trim().to_owned())),
            Kind::Missing => format!("missing:{}", first_word(&m.said)),
            Kind::Garbled => "garbled".to_owned(),
            Kind::Doubled => format!("doubled:{}", first_word(&m.instead)),
            Kind::Extra => format!("left:{}", first_word(&m.instead)),
        }
    };
    let show = |m: &Option<Mismatch>| match m {
        Some(m) => json!({"kind": m.kind, "meant": m.said, "heard": m.instead, "at": [r2(m.start), r2(m.end)]}),
        None => json!("clean"),
    };
    let (verdict, unsure) = match (&first, &other) {
        (Some(a), Some(_)) => (verdict_of(a), None),
        (Some(a), None) | (None, Some(a)) => ("clean".to_owned(), Some(verdict_of(a))),
        (None, None) => ("clean".to_owned(), None),
    };
    let mut out = json!({"verdict": verdict, "ear": show(&first), "secondEar": show(&other)});
    if let Some(u) = unsure {
        out["unsure"] = json!(u);
    }
    out
}
/// The level and brightness either side of a cut (`pcm` at 16 kHz, `at`
/// window seconds): the step in dB across the 10 ms each side, and each
/// side's brightness (energy of the sample-to-sample difference over the
/// energy: about 0.1 in a vowel, 1–3 in a hiss). A step of many dB with a
/// change of brightness is a sound cut off mid-way, or a click.
pub fn discontinuity(pcm: &[f32], at: f64) -> Value {
    const RATE: f64 = 16_000.;
    let i = (at * RATE).round() as usize;
    let n = (0.01 * RATE) as usize;
    if i < n + 1 || i + n > pcm.len() {
        return Value::Null;
    }
    let side = |a: usize, b: usize| -> (f64, f64) {
        let (mut e, mut d) = (0f64, 0f64);
        for k in a..b {
            let x = f64::from(pcm[k]);
            e += x * x;
            let y = x - f64::from(pcm[k - 1]);
            d += y * y;
        }
        (10. * (e / (b - a) as f64 + 1e-12).log10(), if e > 0. { d / e } else { 0. })
    };
    let (before, bright_before) = side(i - n, i);
    let (after, bright_after) = side(i, i + n);
    json!({"beforeDb": r2(before), "afterDb": r2(after), "stepDb": r2(after - before),
        "brightness": [r2(bright_before), r2(bright_after)]})
}
/// One verdict for a join from every judge: the ear (the speech model and
/// the letter fits, [`verdict`], with `ear_words` its words either side),
/// the second ear ([`second_ear`]), the levels (an edge that cuts into a
/// word while it sounds) and the words (the same word played on both
/// sides). A doubled or garbled word by ear stands, and a clipped one when
/// the speech model itself lost the word (missing, or heard a fragment) or
/// the levels put an edge in a sounding word: the letter fits alone don't
/// call a word the speech model hears clipped (w233, calibrated on 221
/// labelled joins from rounds 5–7 and the same joins clipped 150 ms: false
/// alarms 11.2% to 1.6%, precision 0.84 to 0.97, recall 0.78 to 0.74; the
/// second ear only added false alarms). Then a word doubled across the cut;
/// then an edge the levels say cuts a sounding word, which is clipped unless
/// the second ear hears that word whole and the sound doesn't step across
/// the cut by [`STEP_DB`] or more. Otherwise the ear's. Returns the verdict
/// and the judges, with whether they agree (and `unsure`: an ear's clip the
/// other judges don't bear out).
pub const STEP_DB: f64 = 12.;
pub fn one_verdict(ear: &str, ear_words: &Value, second: &Value, edge_in_word: [Option<&str>; 2], doubled: Option<&str>, step: &Value) -> (String, Value) {
    let second_of = |side: &str| second[side]["verdict"].as_str().unwrap_or("unheard");
    let step_db = step["stepDb"].as_f64();
    let levels = edge_in_word.iter().zip(["out", "in"]).find_map(|(w, side)| w.map(|w| (side, w)));
    let lost = |word: &str| {
        ["out", "in"].iter().any(|side| {
            compared(ear_words[side]["word"].as_str().unwrap_or("")) == compared(word)
                && matches!(ear_words[side]["asr"].as_str(), Some("missing" | "fragment"))
        })
    };
    let unsure = ear
        .strip_prefix("clipped:")
        .filter(|w| !lost(w) && levels.is_none())
        .map(|_| ear.to_owned());
    let ear_fault = unsure.is_none() && ["clipped:", "doubled:", "garbled", "left:"].iter().any(|p| ear.starts_with(p));
    let ear = if unsure.is_some() { "clean" } else { ear };
    let (verdict, why) = if ear_fault {
        (ear.to_owned(), "by ear")
    } else if let Some(w) = doubled {
        (format!("doubled:{w}"), "by the words: the same word plays on both sides of the cut")
    } else if let Some((side, w)) = levels {
        let whole = compared(second[side]["word"].as_str().unwrap_or("")) == compared(w) && second_of(side) == "whole";
        if whole && step_db.is_none_or(|d| d.abs() < STEP_DB) {
            (ear.to_owned(), "the levels say the edge is in a sounding word, but the second ear hears it whole and the sound doesn't step across the cut")
        } else {
            (format!("clipped:{w}"), "by the levels: the edge cuts into a sounding word, and the second ear doesn't hear it whole")
        }
    } else {
        (ear.to_owned(), "by ear")
    };
    let flagged = |v: &str| v != "clean" && !v.is_empty();
    let second_says = match (second_of("out"), second_of("in")) {
        ("part" | "missing", _) => format!("{}:{}", second_of("out"), second["out"]["word"].as_str().unwrap_or("")),
        (_, "part" | "missing") => format!("{}:{}", second_of("in"), second["in"]["word"].as_str().unwrap_or("")),
        _ => "clean".to_owned(),
    };
    let levels_says = levels.map_or("clean".to_owned(), |(_, w)| format!("sounding:{w}"));
    let words_says = doubled.map_or("clean".to_owned(), |w| format!("doubled:{w}"));
    let agree = [ear, second_says.as_str(), levels_says.as_str(), words_says.as_str()]
        .iter()
        .all(|v| flagged(v) == flagged(&verdict));
    let mut judges = json!({"ear": ear, "secondEar": second_says, "levels": levels_says, "words": words_says, "agree": agree, "why": why});
    if let Some(u) = unsure {
        judges["unsure"] = json!(u);
        judges["why"] = json!("the letters at the cut score low, but the speech model hears the word and the levels don't put the edge in it");
    }
    (verdict, judges)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn said(text: &str, start: f64, end: f64) -> Said {
        Said {
            text: text.into(),
            start,
            end,
            kept: 1.,
            cut: Cut::Whole,
        }
    }
    fn word(text: &str, start: f64, end: f64) -> Word {
        Word {
            text: text.into(),
            start,
            end,
            confidence: None,
        }
    }
    fn meant(text: &str, from: f64, step: f64) -> Vec<crate::verify::Meant> {
        text.split_whitespace().enumerate().map(|(i, t)| crate::verify::Meant { text: t.into(), at: from + step * i as f64 }).collect()
    }
    fn heard_words(text: &str, from: f64) -> Vec<Word> {
        text.split_whitespace().enumerate().map(|(i, t)| word(t, from + 0.3 * i as f64, from + 0.3 * i as f64 + 0.25)).collect()
    }
    #[test]
    fn the_text_judge_finds_a_clipped_number_both_ears_hear_whatever_the_read_said() {
        // The edit keeps "editing. 150,000 views, 1 million" and the cut sits
        // before "150,000" (0.6 s into the window). The read put the
        // number a second off; the ears hear its head gone.
        let all = meant("I'm the king of editing. 150,000 views, 1 million views,", -1.5, 0.3);
        let ear = heard_words("editing 80,000 views one million", 0.);
        let second = heard_words("editing ty thousand views one milion", 0.);
        let v = by_text(&all, &ear, &second, 0.3);
        assert_eq!(v["verdict"], "clipped:150,000", "{v}");
        // One ear alone is unsure, and a clean join is clean.
        let v = by_text(&all, &ear, &heard_words("editing one hundred fifty thousand views one million", 0.), 0.3);
        assert_eq!((v["verdict"].as_str(), v["unsure"].as_str()), (Some("clean"), Some("clipped:150,000")), "{v}");
        let clean = heard_words("editing 150,000 views one million", 0.);
        assert_eq!(by_text(&all, &clean, &clean, 0.3)["verdict"], "clean");
        // A disagreement away from the cut is not this join's.
        let late = heard_words("editing 150,000 views one billion", 0.);
        assert_eq!(by_text(&all, &late, &late, 0.3)["verdict"], "clean");
        // Doubled at the cut, and a word the cut removes still playing.
        // The clipped word is named, not the first of the run.
        let run = heard_words("of editors 80,000 views one million", 0.);
        assert_eq!(by_text(&all, &run, &heard_words("of editor ty thousand views one milion", 0.), 0.6)["verdict"], "clipped:150,000");
        let both = heard_words("of editing editing 150,000 views", 0.);
        assert_eq!(by_text(&all, &both, &both, 0.45)["verdict"], "doubled:editing");
        let left = heard_words("of editing okay 150,000 views", 0.);
        assert_eq!(by_text(&all, &left, &left, 0.45)["verdict"], "left:okay");
    }
    fn fit(start: f64, end: f64, head: f32, tail: f32) -> Option<LetterFit> {
        Some(LetterFit {
            start,
            end,
            score: (head + tail) / 2.,
            head,
            tail,
        })
    }
    fn judge(
        expected: &[Said],
        heard: &[Word],
        fits: &[Option<LetterFit>],
        reference: &[Option<LetterFit>],
    ) -> Value {
        verdict(&Join {
            at: 1.,
            expected,
            heard,
            fits,
            reference,
            breaths: &[],
            clicks: &[],
            gone: &[],
        })
    }
    #[test]
    fn a_join_heard_as_said_is_clean() {
        let e = [
            said("we", 0.5, 0.7),
            said("tried", 0.72, 0.95),
            said("people", 1.05, 1.4),
        ];
        let h = [
            word("We", 0.5, 0.7),
            word("tried.", 0.72, 0.95),
            word("People", 1.05, 1.4),
        ];
        let f = [
            fit(0.5, 0.7, -0.2, -0.2),
            fit(0.72, 0.95, -0.3, -0.5),
            fit(1.05, 1.4, -0.4, -0.2),
        ];
        let v = judge(&e, &h, &f, &[None, None, None]);
        assert_eq!(v["verdict"], "clean", "{v}");
        assert_eq!(v["words"]["in"]["word"], "people");
    }
    #[test]
    fn a_word_whose_start_the_cut_took_is_clipped() {
        let mut p = said("people", 1.0, 1.3);
        (p.kept, p.cut) = (0.7, Cut::Start);
        let e = [said("we", 0.5, 0.7), said("tried", 0.72, 0.95), p];
        // Heard as a fragment, and its first letters forced onto nothing.
        let h = [
            word("we", 0.5, 0.7),
            word("tried", 0.72, 0.95),
            word("eople", 1.0, 1.3),
        ];
        let f = [
            fit(0.5, 0.7, -0.2, -0.2),
            fit(0.72, 0.95, -0.3, -0.5),
            fit(1.0, 1.3, -8., -0.3),
        ];
        let r = [None, None, fit(0., 0.4, -0.5, -0.3)];
        let v = judge(&e, &h, &f, &r);
        assert_eq!(v["verdict"], "clipped:people", "{v}");
        assert_eq!(v["confidence"], 0.95);
        assert_eq!(v["words"]["in"]["asr"], "fragment");
        // The model restoring the word from context still leaves the letters.
        let h = [
            word("we", 0.5, 0.7),
            word("tried", 0.72, 0.95),
            word("people", 1.0, 1.3),
        ];
        assert_eq!(judge(&e, &h, &f, &r)["verdict"], "clipped:people");
        // A word whose own recording scores as low at that letter is not.
        let r = [None, None, fit(0., 0.4, -7.5, -0.3)];
        let f = [f[0], f[1], fit(1.0, 1.3, -6., -0.3)];
        assert_eq!(judge(&e, &h, &f, &r)["verdict"], "clean");
    }
    #[test]
    fn a_word_cut_at_another_join_in_the_window_is_not_this_ones() {
        let mut s = said("sometimes", 1.8, 2.1);
        (s.kept, s.cut) = (0.8, Cut::Start);
        let e = [said("scroll", 0.6, 0.9), said("for", 1.05, 1.2), s];
        let h = [
            word("scroll", 0.6, 0.9),
            word("for", 1.05, 1.2),
            word("sometimes", 1.8, 2.1),
        ];
        let f = [
            fit(0.6, 0.9, -0.2, -0.2),
            fit(1.05, 1.2, -0.2, -0.2),
            fit(1.8, 2.1, -8., -0.2),
        ];
        let v = judge(&e, &h, &f, &[None, None, None]);
        assert_eq!(v["verdict"], "clean", "{v}");
        assert_eq!(v["words"]["in"]["word"], "for");
    }
    #[test]
    fn half_a_word_with_weak_cut_letters_is_clipped() {
        let mut l = said("like", 1.0, 1.16);
        (l.kept, l.cut) = (0.48, Cut::Start);
        let e = [said("goes", 0.5, 0.8), l];
        let h = [word("goes", 0.5, 0.8), word("like", 1.0, 1.16)];
        let f = [fit(0.5, 0.8, -0.2, -0.2), fit(1.0, 1.16, -2.9, -0.2)];
        assert_eq!(judge(&e, &h, &f, &[None, None])["verdict"], "clipped:like");
        // Whole, the same score is the speaker's.
        let e = [said("goes", 0.5, 0.8), said("like", 1.0, 1.3)];
        assert_eq!(judge(&e, &h, &f, &[None, None])["verdict"], "clean");
    }
    #[test]
    fn a_sliver_of_a_cut_word_nobody_hears_is_not_clipped() {
        let mut i = said("ill", 0.98, 1.02);
        (i.kept, i.cut) = (0.14, Cut::Start);
        let e = [said("comments", 0.4, 0.9), i, said("follow", 1.05, 1.3)];
        let h = [word("comments", 0.4, 0.9), word("follow", 1.05, 1.3)];
        let f = [
            fit(0.4, 0.9, -0.2, -0.2),
            fit(0.98, 1.02, -11., -11.),
            fit(1.05, 1.3, -0.2, -0.2),
        ];
        let v = judge(&e, &h, &f, &[None, None, None]);
        assert_eq!(v["verdict"], "clean", "{v}");
        assert_eq!(v["words"]["in"]["word"], "follow");
    }
    /// w230: the speaker's own repeat across a join is not doubled: the
    /// first ends a sentence ("people. People").
    #[test]
    fn a_repeat_the_speaker_made_across_a_join_is_not_doubled() {
        let e = [said("people.", 0.6, 0.9), said("People", 1.1, 1.4), said("will", 1.45, 1.6)];
        let h = [word("people.", 0.6, 0.9), word("People", 1.1, 1.4), word("will", 1.45, 1.6)];
        let f = [fit(0.6, 0.9, -0.2, -0.2), fit(1.1, 1.4, -0.2, -0.2), fit(1.45, 1.6, -0.2, -0.2)];
        let v = judge(&e, &h, &f, &[None, None, None]);
        assert_eq!(v["verdict"], "clean", "{v}");
    }
    #[test]
    fn a_word_the_cut_removes_heard_at_the_join_is_left() {
        // IMG_6254 round 10: "crazy. [Um] anyways" cut, but the um's sound
        // sat outside the range cut: heard "crazy um anyways".
        let e = [said("crazy.", 0.4, 0.9), said("anyways,", 1.2, 1.6)];
        let h = [word("crazy", 0.4, 0.9), word("um", 0.95, 1.15), word("anyways", 1.2, 1.6)];
        let f = [fit(0.4, 0.9, -0.2, -0.2), fit(1.2, 1.6, -0.2, -0.2)];
        let gone = ["Um".to_owned()];
        let v = verdict(&Join { at: 1., expected: &e, heard: &h, fits: &f, reference: &[None, None], breaths: &[], clicks: &[], gone: &gone });
        assert_eq!(v["verdict"], "left:Um", "{v}");
        // Gone, it is clean; and a word said on purpose near the join (the
        // same word kept) is not one the cut left.
        let h2 = [word("crazy", 0.4, 0.9), word("anyways", 1.2, 1.6)];
        let v = verdict(&Join { at: 1., expected: &e, heard: &h2, fits: &f, reference: &[None, None], breaths: &[], clicks: &[], gone: &gone });
        assert_eq!(v["verdict"], "clean", "{v}");
        let e3 = [said("so", 0.4, 0.6), said("so", 1.2, 1.4)];
        let h3 = [word("so", 0.4, 0.6), word("so", 1.2, 1.4)];
        let gone3 = ["so".to_owned()];
        let v = verdict(&Join { at: 1., expected: &e3, heard: &h3, fits: &[fit(0.4, 0.6, -0.2, -0.2), fit(1.2, 1.4, -0.2, -0.2)], reference: &[None, None], breaths: &[], clicks: &[], gone: &gone3 });
        assert!(!v["verdict"].as_str().unwrap_or("").starts_with("left"), "{v}");
        // w247: "that that", the first cut and the second kept: the speech
        // model hears the kept one early, inside the near-cut window, while
        // the transcript times it just past it. Heard equals expected: one
        // delivery plays, which is no word left.
        let e4 = [said("know", 0.2, 0.45), said("that", 1.56, 1.75), said("works", 1.8, 2.1)];
        let h4 = [word("know", 0.2, 0.45), word("that", 1.42, 1.6), word("works", 1.8, 2.1)];
        let gone4 = ["that".to_owned()];
        let f4 = [fit(0.2, 0.45, -0.2, -0.2), fit(1.56, 1.75, -0.2, -0.2), fit(1.8, 2.1, -0.2, -0.2)];
        let v = verdict(&Join { at: 1., expected: &e4, heard: &h4, fits: &f4, reference: &[None, None, None], breaths: &[], clicks: &[], gone: &gone4 });
        assert!(!v["verdict"].as_str().unwrap_or("").starts_with("left"), "{v}");
        // Both deliveries heard where one should play: that one is left.
        let h5 = [word("know", 0.2, 0.45), word("that", 0.9, 1.0), word("that", 1.42, 1.6), word("works", 1.8, 2.1)];
        let v = verdict(&Join { at: 1., expected: &e4, heard: &h5, fits: &f4, reference: &[None, None, None], breaths: &[], clicks: &[], gone: &gone4 });
        assert!(v["flags"].as_array().unwrap().iter().any(|f| f == "left:that"), "{v}");
        // One verdict: the ear's "left" stands.
        let (one, _) = one_verdict("left:Um", &json!({}), &json!({}), [None, None], None, &json!({}));
        assert_eq!(one, "left:Um");
    }
    #[test]
    fn a_word_heard_on_both_sides_is_doubled() {
        let e = [
            said("the", 0.6, 0.8),
            said("the", 1.1, 1.25),
            said("plan", 1.3, 1.6),
        ];
        let h = [
            word("the", 0.6, 0.8),
            word("the", 1.1, 1.25),
            word("plan", 1.3, 1.6),
        ];
        let f = [
            fit(0.6, 0.8, -0.2, -0.2),
            fit(1.1, 1.25, -0.2, -0.2),
            fit(1.3, 1.6, -0.2, -0.2),
        ];
        let v = judge(&e, &h, &f, &[None, None, None]);
        assert_eq!(v["verdict"], "doubled:the", "{v}");
        // The model may hear it once; both forced and found still says so.
        let v = judge(
            &e,
            &[word("the", 0.6, 1.25), word("plan", 1.3, 1.6)],
            &f,
            &[None, None, None],
        );
        assert_eq!(v["verdict"], "doubled:the", "{v}");
        // The speaker's own "the the" on one side is not the join's.
        let e = [
            said("the", 0.3, 0.45),
            said("the", 0.5, 0.65),
            said("plan", 1.1, 1.4),
        ];
        let h = [
            word("the", 0.3, 0.45),
            word("the", 0.5, 0.65),
            word("plan", 1.1, 1.4),
        ];
        let f = [
            fit(0.3, 0.45, -0.2, -0.2),
            fit(0.5, 0.65, -0.2, -0.2),
            fit(1.1, 1.4, -0.2, -0.2),
        ];
        assert_eq!(judge(&e, &h, &f, &[None, None, None])["verdict"], "clean");
    }
    #[test]
    fn a_breath_with_no_word_on_it_is_cut_and_noise_near_the_cut_is_garbled() {
        let e = [said("so", 0.5, 0.7), said("today", 1.2, 1.5)];
        let h = [word("so", 0.5, 0.7), word("today", 1.2, 1.5)];
        let f = [fit(0.5, 0.7, -0.2, -0.2), fit(1.2, 1.5, -0.2, -0.2)];
        let v = verdict(&Join {
            at: 1.,
            expected: &e,
            heard: &h,
            fits: &f,
            reference: &[None, None],
            breaths: &[(0.95, 1.1)],
            clicks: &[],
            gone: &[],
        });
        assert_eq!(v["verdict"], "breath-cut", "{v}");
        // Words heard as others either side of a cleanly heard join.
        let e = [
            said("we", 0.55, 0.7),
            said("went", 0.72, 0.95),
            said("there", 1.05, 1.3),
            said("quickly", 1.32, 1.6),
        ];
        let h = [
            word("he", 0.55, 0.7),
            word("went", 0.72, 0.95),
            word("there", 1.05, 1.3),
            word("slowly", 1.32, 1.6),
        ];
        let f = [
            fit(0.55, 0.7, -1., -1.),
            fit(0.72, 0.95, -0.2, -0.2),
            fit(1.05, 1.3, -0.2, -0.2),
            fit(1.32, 1.6, -1., -1.),
        ];
        let v = judge(&e, &h, &f, &[None, None, None, None]);
        assert_eq!(v["verdict"], "garbled", "{v}");
    }
    #[test]
    fn the_second_ear_hears_the_words_either_side() {
        let e = [said("for", 0.2, 0.4), said("a", 0.45, 0.5), said("living", 0.55, 0.95), said("sometimes", 1.05, 1.5)];
        let h = [word("for", 0.2, 0.38), word("alivin", 0.44, 0.9), word("sometimes", 1.06, 1.48)];
        let v = second_ear(&e, 1.0, &h);
        assert_eq!(v["out"]["word"], "living", "{v}");
        assert_eq!(v["out"]["verdict"], "part", "{v}");
        assert_eq!(v["in"]["verdict"], "whole", "{v}");
        let v = second_ear(&e, 1.0, &[word("for", 0.2, 0.38), word("ometimes", 1.1, 1.48)]);
        assert_eq!(v["out"]["verdict"], "missing", "{v}");
        assert_eq!(v["in"]["verdict"], "part", "{v}");
    }
    #[test]
    fn one_verdict_from_every_judge() {
        let whole = json!({"out": {"word": "uh", "verdict": "whole"}, "in": {"word": "sometimes", "verdict": "whole"}});
        let part = json!({"out": {"word": "uh", "verdict": "whole"}, "in": {"word": "sometimes", "verdict": "part"}});
        let calm = json!({"stepDb": -3.0});
        let heard = json!({"out": {"word": "guys.", "asr": "heard"}, "in": {"word": "today", "asr": "heard"}});
        let lost = json!({"out": {"word": "guys.", "asr": "heard"}, "in": {"word": "today", "asr": "fragment"}});
        // The ear's clip stands when the speech model lost the word...
        assert_eq!(one_verdict("clipped:today", &lost, &whole, [None, None], None, &calm).0, "clipped:today");
        // ... or the levels put the edge in it.
        assert_eq!(one_verdict("clipped:today", &heard, &whole, [None, Some("today")], None, &calm).0, "clipped:today");
        // The letter fits alone don't (w233: "today" at 0.63 s, heard whole): clean, unsure.
        let (v, j) = one_verdict("clipped:today", &heard, &part, [None, None], None, &calm);
        assert_eq!(v, "clean");
        assert_eq!(j["unsure"], "clipped:today");
        assert_eq!(j["ear"], "clean");
        // A doubled word by ear stands.
        assert_eq!(one_verdict("doubled:so", &heard, &whole, [None, None], None, &calm).0, "doubled:so");
        // The levels say an edge in "sometimes": the second ear hears it whole, no step: clean, overruled.
        let (v, j) = one_verdict("clean", &Value::Null, &whole, [None, Some("sometimes")], None, &calm);
        assert_eq!(v, "clean");
        assert_eq!(j["agree"], false);
        assert_eq!(j["levels"], "sounding:sometimes");
        // ... heard only in part: clipped.
        assert_eq!(one_verdict("clean", &Value::Null, &part, [None, Some("sometimes")], None, &calm).0, "clipped:sometimes");
        // ... or a hard step across the cut: clipped.
        assert_eq!(one_verdict("clean", &Value::Null, &whole, [None, Some("sometimes")], None, &json!({"stepDb": 18.0})).0, "clipped:sometimes");
        // The words say doubled though the ear heard it clean (w231: "them. So become").
        let (v, j) = one_verdict("clean", &Value::Null, &whole, [None, None], Some("so"), &calm);
        assert_eq!(v, "doubled:so");
        assert_eq!(j["words"], "doubled:so");
        // All clean: agree.
        assert_eq!(one_verdict("clean", &Value::Null, &whole, [None, None], None, &calm).1["agree"], true);
    }
    #[test]
    fn discontinuity_measures_the_step_and_brightness() {
        let mut pcm = vec![0f32; 16_000];
        for (k, v) in pcm.iter_mut().enumerate().take(8_000) {
            *v = (0.3 * (k as f64 * 2. * std::f64::consts::PI * 150. / 16_000.).sin()) as f32;
        }
        let d = discontinuity(&pcm, 0.5);
        assert!(d["stepDb"].as_f64().unwrap() < -40., "{d}");
        assert!(d["brightness"][0].as_f64().unwrap() < 0.1, "{d}");
    }
}
