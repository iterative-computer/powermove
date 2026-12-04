//! What a recording says, set against what it should say, by text (w257).
//!
//! The checks on an edit used to ask "is the word the read put here heard
//! here?": the read's times chose what to expect, so a word the read timed
//! wrong was expected in the wrong place and the check agreed with the read
//! that made the cut. Here the words heard in a fresh decode of the rendered
//! audio (their own times, from that decode) are aligned with the words the
//! edit means to keep, in order, by their spoken letters. Where the two
//! disagree is found from the text alone; the read's times serve only to
//! break ties between repeats of the same words.
use crate::{pipeline::Word, spoken::spoken};
use serde::Serialize;

/// A word the edit means to play, with where the edit's read puts it (in
/// the heard words' clock): a hint between repeated words, never a test.
#[derive(Clone, Debug)]
pub struct Meant {
    pub text: String,
    pub at: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    /// Meant words that are not heard at all.
    Missing,
    /// A meant word heard only in part (its head or tail gone).
    Clipped,
    /// Meant words heard as other words.
    Garbled,
    /// Words heard that the edit doesn't mean to play.
    Extra,
    /// A meant word heard twice in a row.
    Doubled,
}

/// One place the recording and the meant words disagree.
#[derive(Clone, Debug, Serialize)]
pub struct Mismatch {
    pub kind: Kind,
    /// Indices into the meant words.
    pub meant: Vec<usize>,
    /// Indices into the heard words.
    pub heard: Vec<usize>,
    /// Where it sounds, in the heard words' clock: the heard words
    /// involved, or the hole between the words heard either side.
    pub start: f64,
    pub end: f64,
    /// The meant words and what was heard instead.
    pub said: String,
    pub instead: String,
    /// The meant word heard only in part, when one is (a clipped word in a
    /// run that disagrees as a whole).
    pub clipped: Option<usize>,
    /// At the first or last word the recording holds (a window's edge,
    /// where a word may be cut by the window, not the edit).
    pub edge: bool,
}

/// The result of setting heard words against meant words.
#[derive(Clone, Debug, Default, Serialize)]
pub struct Diff {
    /// Per meant word: the heard word it was matched to, whole.
    pub matched: Vec<Option<usize>>,
    pub mismatches: Vec<Mismatch>,
    /// The meant words the recording covers (`window`: the stretch the
    /// heard words were aligned to; otherwise all of them).
    pub covered: (usize, usize),
}

/// A word heard as another costs more than one heard missing or extra, so
/// the words that agree line up first (an unheard head of a number is a
/// skip beside a match, not a run of substitutions shifted one word over).
const SUBSTITUTE: f64 = 1.4;
/// Each word that agrees is worth one: the alignment holding the most
/// agreeing words wins, so a window can't drop a stretch of meant words and
/// call the heard ones there extra.
const MATCH: f64 = -1.;
/// Words a speaker drops in without meaning them: heard but not written,
/// they cost little.
const HESITATIONS: &[&str] = &["uh", "um", "uhm", "umm", "ah", "er", "erm", "eh", "hmm", "mm", "mhm"];

fn levenshtein(a: &[char], b: &[char]) -> usize {
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.iter().enumerate() {
        let mut prev = row[0];
        row[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let next = (row[j + 1] + 1).min(row[j] + 1).min(prev + usize::from(ca != cb));
            prev = row[j + 1];
            row[j + 1] = next;
        }
    }
    row[b.len()]
}
/// Two spoken tokens that are the same word to an ear: equal without
/// apostrophes, "a" for "one" in a number, "ok" for "okay"; and, from a
/// letter decoder (`loose`), a spelling one letter in four off (a speech
/// model writes real words, where "billion" is not "million").
pub fn same_as(a: &str, b: &str, loose: bool) -> bool {
    let strip = |s: &str| s.chars().filter(|c| *c != '\'').collect::<Vec<char>>();
    let (x, y) = (strip(a), strip(b));
    if x == y {
        return true;
    }
    if matches!((a, b), ("a", "one") | ("one", "a") | ("ok", "okay") | ("okay", "ok")) {
        return true;
    }
    let short = x.len().min(y.len());
    loose && short >= 4 && levenshtein(&x, &y) <= short / 4
}
/// [`same_as`], loose.
pub fn same(a: &str, b: &str) -> bool {
    same_as(a, b, true)
}

struct Token {
    text: String,
    word: usize,
    at: f64,
    end: f64,
}
/// Informal spellings a speech model writes for the words a script spells
/// out ("gonna" for "going to"): compared as the words they stand for.
const INFORMAL: &[(&str, &[&str])] = &[
    ("gonna", &["going", "to"]),
    ("wanna", &["want", "to"]),
    ("gotta", &["got", "to"]),
    ("kinda", &["kind", "of"]),
    ("sorta", &["sort", "of"]),
    ("lemme", &["let", "me"]),
    ("gimme", &["give", "me"]),
    ("dunno", &["don't", "know"]),
    ("cause", &["because"]),
    ("cuz", &["because"]),
    ("alright", &["all", "right"]),
];
/// A word's spoken tokens, informal spellings spelled out.
fn said(text: &str) -> Vec<String> {
    spoken(text)
        .into_iter()
        .flat_map(|t| match INFORMAL.iter().find(|(w, _)| *w == t) {
            Some((_, full)) => full.iter().map(|s| (*s).to_owned()).collect(),
            None => vec![t],
        })
        .collect()
}
fn tokens_of_meant(meant: &[Meant]) -> Vec<Token> {
    let mut out = vec![];
    for (i, m) in meant.iter().enumerate() {
        for t in said(&m.text) {
            out.push(Token { text: t, word: i, at: m.at, end: m.at });
        }
    }
    out
}
fn tokens_of_heard(heard: &[Word]) -> Vec<Token> {
    let mut out = vec![];
    for (i, w) in heard.iter().enumerate() {
        let words = said(&w.text);
        let n = words.len().max(1) as f64;
        let step = (w.end - w.start).max(0.) / n;
        for (k, t) in words.into_iter().enumerate() {
            let at = w.start + step * k as f64;
            out.push(Token { text: t, word: i, at, end: at + step });
        }
    }
    out
}

#[derive(Clone, Copy, PartialEq)]
enum Op {
    Match,
    Sub,
    /// A meant token not heard.
    Skip,
    /// A heard token not meant.
    Extra,
}

/// Sets `heard` (a fresh decode of the recording) against `meant` (what the
/// edit should say there, in order). `window`: the recording is a stretch of
/// the edit, so it may start and end anywhere in the meant words (their
/// unheard head and tail are free); otherwise it is all of them.
pub fn diff(meant: &[Meant], heard: &[Word], window: bool) -> Diff {
    diff_with(meant, heard, window, false)
}
/// [`diff`] for a letter decoder's words (`loose`: a spelling one letter in
/// four off is the same word).
pub fn diff_with(meant: &[Meant], heard: &[Word], window: bool, loose: bool) -> Diff {
    let e = tokens_of_meant(meant);
    let h = tokens_of_heard(heard);
    let (n, m) = (e.len(), h.len());
    let mut out = Diff { matched: vec![None; meant.len()], mismatches: vec![], covered: (0, meant.len()) };
    if n == 0 && m == 0 {
        return out;
    }
    // Cost of the best alignment of e[..i] with h[..j].
    let w = m + 1;
    let mut cost = vec![f64::INFINITY; (n + 1) * w];
    let mut back = vec![Op::Match; (n + 1) * w];
    let extra_cost = |j: usize| -> f64 {
        let t = h[j].text.as_str();
        if HESITATIONS.contains(&t) { 0.3 } else { 1. }
    };
    // Between repeats, the place nearer where the read puts the word: a
    // small cost per second apart, far below one mistake.
    let near = |i: usize, j: usize| -> f64 { (e[i].at - h[j].at).abs().min(60.) * 1e-4 };
    // A window begins and ends between meant words, never inside one: an
    // unheard head of a word is the cut's to answer for, not free.
    let starts_word = |i: usize| i == 0 || i == n || e[i].word != e[i - 1].word;
    cost[0] = 0.;
    for i in 1..=n {
        cost[i * w] = if window && starts_word(i) { 0. } else { i as f64 };
        back[i * w] = Op::Skip;
    }
    for j in 1..=m {
        cost[j] = cost[j - 1] + extra_cost(j - 1);
        back[j] = Op::Extra;
    }
    for i in 1..=n {
        for j in 1..=m {
            let same_word = same_as(&e[i - 1].text, &h[j - 1].text, loose);
            let diag = cost[(i - 1) * w + j - 1] + if same_word { MATCH } else { SUBSTITUTE } + near(i - 1, j - 1);
            let skip = cost[(i - 1) * w + j] + 1.;
            let extra = cost[i * w + j - 1] + extra_cost(j - 1);
            let (best, op) = if diag <= skip && diag <= extra {
                (diag, if same_word { Op::Match } else { Op::Sub })
            } else if skip <= extra {
                (skip, Op::Skip)
            } else {
                (extra, Op::Extra)
            };
            cost[i * w + j] = best;
            back[i * w + j] = op;
        }
    }
    // A window may end anywhere in the meant words.
    let mut i = if window {
        (0..=n).filter(|&i| starts_word(i)).min_by(|&a, &b| cost[a * w + m].total_cmp(&cost[b * w + m])).unwrap_or(n)
    } else {
        n
    };
    let mut j = m;
    let last = i;
    let mut ops: Vec<(Op, Option<usize>, Option<usize>)> = vec![];
    while i > 0 || j > 0 {
        if j == 0 {
            if window {
                break;
            }
            ops.push((Op::Skip, Some(i - 1), None));
            i -= 1;
            continue;
        }
        if i == 0 {
            ops.push((Op::Extra, None, Some(j - 1)));
            j -= 1;
            continue;
        }
        match back[i * w + j] {
            Op::Match | Op::Sub => {
                let op = back[i * w + j];
                ops.push((op, Some(i - 1), Some(j - 1)));
                i -= 1;
                j -= 1;
            }
            Op::Skip => {
                ops.push((Op::Skip, Some(i - 1), None));
                i -= 1;
            }
            Op::Extra => {
                ops.push((Op::Extra, None, Some(j - 1)));
                j -= 1;
            }
        }
    }
    ops.reverse();
    let first = ops.iter().find_map(|o| o.1).unwrap_or(i);
    let word_of = |t: Option<usize>| t.map(|t| e[t].word);
    out.covered = if e.is_empty() {
        (0, 0)
    } else {
        (e[first.min(n.saturating_sub(1))].word, word_of(last.checked_sub(1)).map_or(0, |w| w + 1))
    };
    // A meant word is heard whole when every one of its tokens matched.
    let mut tokens_in = vec![0usize; meant.len()];
    let mut matched_in = vec![0usize; meant.len()];
    let mut heard_by: Vec<Option<usize>> = vec![None; meant.len()];
    for t in &e {
        tokens_in[t.word] += 1;
    }
    for (op, a, b) in &ops {
        if *op == Op::Match
            && let (Some(a), Some(b)) = (a, b)
        {
            matched_in[e[*a].word] += 1;
            heard_by[e[*a].word].get_or_insert(h[*b].word);
        }
    }
    for k in 0..meant.len() {
        if tokens_in[k] > 0 && matched_in[k] == tokens_in[k] {
            out.matched[k] = heard_by[k];
        }
    }
    let whole = |k: usize| tokens_in[k] == 0 || matched_in[k] == tokens_in[k];
    let bad = |o: &(Op, Option<usize>, Option<usize>)| match o.0 {
        Op::Match => o.1.is_some_and(|a| !whole(e[a].word)),
        Op::Extra => o.2.is_some_and(|b| extra_cost(b) >= 1.),
        _ => true,
    };
    let (first_heard, last_heard) = (0, m.saturating_sub(1));
    let mut k = 0;
    while k < ops.len() {
        if !bad(&ops[k]) {
            k += 1;
            continue;
        }
        let mut end = k;
        while end + 1 < ops.len() && bad(&ops[end + 1]) {
            end += 1;
        }
        let run = &ops[k..=end];
        let mut meant_words: Vec<usize> = run.iter().filter_map(|o| word_of(o.1)).filter(|&x| !whole(x)).collect();
        meant_words.dedup();
        let mut heard_tokens: Vec<usize> = run.iter().filter(|o| o.0 != Op::Match).filter_map(|o| o.2).collect();
        heard_tokens.dedup();
        let mut heard_words: Vec<usize> = heard_tokens.iter().map(|&t| h[t].word).collect();
        heard_words.dedup();
        let clipped = meant_words.iter().copied().find(|&x| matched_in[x] > 0);
        let partial = clipped.is_some();
        // Heard twice: an extra word the same as the meant word beside it.
        let beside: Vec<usize> = [ops[..k].iter().rev().find_map(|o| word_of(o.1)), ops[end + 1..].iter().find_map(|o| word_of(o.1))]
            .into_iter()
            .flatten()
            .collect();
        let doubled = meant_words.is_empty()
            && !heard_words.is_empty()
            && heard_words.iter().all(|&hw| {
                beside.iter().any(|&mw| {
                    let a = spoken(&meant[mw].text).concat();
                    let b = spoken(&heard[hw].text).concat();
                    !a.is_empty() && same_as(&a, &b, loose)
                })
            });
        let kind = if meant_words.is_empty() {
            if doubled { Kind::Doubled } else { Kind::Extra }
        } else if partial {
            Kind::Clipped
        } else if heard_words.is_empty() {
            Kind::Missing
        } else {
            Kind::Garbled
        };
        // Where: the heard tokens of the run, else the hole between the
        // heard tokens either side.
        let (start, finish) = match (heard_tokens.first(), heard_tokens.last()) {
            (Some(&a), Some(&b)) => (h[a].at, h[b].end),
            _ => {
                let before = ops[..k].iter().rev().find_map(|o| o.2).map(|t| h[t].end);
                let after = ops[end + 1..].iter().find_map(|o| o.2).map(|t| h[t].at);
                let b = before.or(after).unwrap_or(0.);
                let a = after.or(before).unwrap_or(0.);
                (b.min(a), a.max(b))
            }
        };
        let touches = |t: usize| t == first_heard || t == last_heard;
        let edge = m == 0
            || run.iter().filter_map(|o| o.2).any(touches)
            || ops[..k].iter().all(|o| o.2.is_none())
            || ops[end + 1..].iter().all(|o| o.2.is_none());
        let said = meant_words.iter().map(|&x| meant[x].text.trim()).collect::<Vec<_>>().join(" ");
        let instead = heard_words.iter().map(|&x| heard[x].text.trim()).collect::<Vec<_>>().join(" ");
        out.mismatches.push(Mismatch {
            kind,
            meant: meant_words,
            heard: heard_words,
            start,
            end: finish,
            said,
            instead,
            clipped,
            edge,
        });
        k = end + 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    fn meant(text: &str, from: f64) -> Vec<Meant> {
        text.split_whitespace().enumerate().map(|(i, t)| Meant { text: t.into(), at: from + 0.3 * i as f64 }).collect()
    }
    fn heard(text: &str, from: f64) -> Vec<Word> {
        text.split_whitespace()
            .enumerate()
            .map(|(i, t)| Word { text: t.into(), start: from + 0.3 * i as f64, end: from + 0.3 * i as f64 + 0.25, confidence: None })
            .collect()
    }
    #[test]
    fn the_same_words_agree_however_they_are_written() {
        let d = diff(&meant("150,000 views, 1 million views.", 0.), &heard("one hundred fifty thousand views one million views", 0.), false);
        assert!(d.mismatches.is_empty(), "{:?}", d.mismatches);
        assert!(d.matched.iter().all(Option::is_some));
        // A letter decoder's near spelling, and "a hundred and fifty".
        let d = diff_with(&meant("I'm the king of editing. 150,000", 0.), &heard("im the king of editin a hundred and fifty thousand", 0.), false, true);
        assert!(d.mismatches.iter().all(|m| m.kind == Kind::Extra && m.instead == "and"), "{:?}", d.mismatches);
    }
    #[test]
    fn a_clipped_number_is_found_by_its_letters_not_its_times() {
        // The five-tips cut: "150,000" lost its head; the read's times
        // put it a second away, which changes nothing.
        let d = diff(&meant("editing. 150,000 views, 1 million views,", 5.), &heard("editing eighty thousand views one million views", 0.), false);
        assert_eq!(d.mismatches.len(), 1, "{:?}", d.mismatches);
        let m = &d.mismatches[0];
        assert_eq!(m.kind, Kind::Clipped);
        assert_eq!(m.said, "150,000");
        assert_eq!(m.instead, "eighty");
        assert!((m.start - 0.3).abs() < 1e-9, "{}", m.start);
    }
    #[test]
    fn missing_doubled_and_garbled_words() {
        let d = diff(&meant("I know what you might think", 0.), &heard("I know you might think", 0.), false);
        assert_eq!(d.mismatches.len(), 1);
        assert_eq!((d.mismatches[0].kind, d.mismatches[0].said.as_str()), (Kind::Missing, "what"));
        // The hole sits between "know" and "you".
        assert!(d.mismatches[0].start >= 0.55 && d.mismatches[0].end <= 0.61, "{:?}", d.mismatches[0]);
        let d = diff(&meant("and then we left", 0.), &heard("and and then we left", 0.), false);
        assert_eq!(d.mismatches.len(), 1);
        assert_eq!(d.mismatches[0].kind, Kind::Doubled);
        let d = diff(&meant("bro's been doing this", 0.), &heard("bro's bean coding this", 0.), false);
        assert_eq!(d.mismatches.len(), 1, "{:?}", d.mismatches);
        assert_eq!(d.mismatches[0].kind, Kind::Garbled);
        // A hesitation the edit kept unwritten costs nothing.
        let d = diff(&meant("so we went", 0.), &heard("so um we went", 0.), false);
        assert!(d.mismatches.is_empty(), "{:?}", d.mismatches);
        // An informal spelling is the words it stands for.
        let d = diff(&meant("we are going to win", 0.), &heard("we are gonna win", 0.), false);
        assert!(d.mismatches.is_empty(), "{:?}", d.mismatches);
    }
    #[test]
    fn a_window_finds_its_place_among_the_meant_words() {
        let all = meant("one two three four five six seven eight nine ten", 0.);
        let d = diff(&all, &heard("four five six", 0.9), true);
        assert!(d.mismatches.is_empty(), "{:?}", d.mismatches);
        assert_eq!(d.covered, (3, 6));
        // A word lost inside the window, and one cut at its edge.
        let d = diff(&all, &heard("thr four six seven", 0.6), true);
        let kinds: Vec<(Kind, bool, &str)> = d.mismatches.iter().map(|m| (m.kind, m.edge, m.said.as_str())).collect();
        assert!(kinds.contains(&(Kind::Missing, false, "five")), "{kinds:?}");
        // Repeats: the read's place breaks the tie.
        let rep = meant("views one views two views", 0.);
        let d = diff(&rep, &heard("views two", 0.9), true);
        assert_eq!(d.covered, (2, 4));
    }
}
