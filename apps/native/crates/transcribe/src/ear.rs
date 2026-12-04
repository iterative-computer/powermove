//! The second ear (w250): the word aligner's own decode of a recording, with
//! no words given ([`crate::align::greedy`]), read beside the speech model's
//! transcript. A different model hears differently: it spells a hesitation
//! the transcript left out as a vowel ("a", "uh", "um") in the gap between
//! two words, it spells a real word as that word (so a drawn-out "and" or
//! "the" is never a filler by its identity), and it hears nothing where a
//! speech model's re-read of a hole made words up of music or noise. It
//! reuses the shipped aligner: no new model, no hand-made sound rules.
use crate::{perception as p, pipeline::Word};


/// How the second ear (the aligner's own decode, [`crate::align::greedy`])
/// spells a hesitation: a vowel, or a vowel with an h, m, n or r ("a",
/// "ah", "uh", "um", "er", "m"), at most three letters.
pub fn spelled_like_filler(text: &str) -> bool {
    let t = p::token(text);
    let n = t.chars().count();
    (1..=3).contains(&n)
        && t.chars().all(|c| "aeiouhmnry".contains(c))
        && t.chars().any(|c| "aeioum".contains(c))
        && !matches!(t.as_str(), "no" | "on" | "in" | "me" | "my" | "you" | "yo" | "oh" | "hey" | "hi" | "here" | "her" | "him" | "may" | "any" | "man" | "men" | "one" | "are" | "our" | "or" | "rim")
}
/// The ear's words over `a..b` (any overlap).
pub fn heard_over(ear: &[Word], a: f64, b: f64) -> impl Iterator<Item = &Word> {
    ear.iter().filter(move |w| w.end > a && w.start < b)
}
/// Whether the ear hears `word` itself where the transcript put it: one of
/// its words there spelled like it (the same first letter and most of the
/// letters, or a short word exactly).
pub fn ear_hears(ear: &[Word], word: &Word) -> bool {
    let t = p::token(&word.text);
    if t.is_empty() {
        return false;
    }
    heard_over(ear, word.start - 0.06, word.end + 0.06).any(|e| spells(e, word))
}
/// Whether the ear's word `e` spells the transcript's word `w`.
fn spells(e: &Word, w: &Word) -> bool {
    let (h, t) = (p::token(&e.text), p::token(&w.text));
    !t.is_empty() && (h == t || (t.len() >= 3 && h.len() >= 2 && h.chars().next() == t.chars().next() && common(&h, &t) * 3 >= t.len().max(h.len()) * 2))
}
/// Letters two spellings share in order (longest common subsequence).
fn common(a: &str, b: &str) -> usize {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    let mut row = vec![0usize; b.len() + 1];
    for x in &a {
        let mut prev = 0;
        for (j, y) in b.iter().enumerate() {
            let keep = row[j + 1];
            row[j + 1] = if x == y { prev + 1 } else { row[j + 1].max(row[j]) };
            prev = keep;
        }
    }
    row[b.len()]
}
/// Whether the ear hears any word at all over `a..b` (a word a speech model
/// re-read from a hole the ear hears nothing of is likely made up of music
/// or noise).
pub fn ear_hears_anything(ear: &[Word], a: f64, b: f64) -> bool {
    heard_over(ear, a - 0.06, b + 0.06).next().is_some()
}

/// A hesitation heard between two words, where the transcript has none.
/// Laughter as the ear spells it ("ha", "heh"): no hesitation.
fn laugh(text: &str) -> bool {
    let t = p::token(text);
    t.len() >= 2 && t.starts_with('h') && t.chars().skip(1).all(|c| "aeh".contains(c)) && (t.contains('a') || t.ends_with("eh"))
}
/// Whether the ear's vowel `e` belongs to the transcript's neighbouring
/// word `w` (before it or after it), mistimed by the transcript: the ear's
/// spelling of that word with the vowel matches it better than without
/// ("a" "n" "m" for "A&M" written "AM"), or the vowel is that word ("a").
fn part_of(ear: &[Word], e: &Word, w: &Word, before: bool) -> bool {
    let t = p::token(&w.text);
    if t.is_empty() {
        return false;
    }
    if p::token(&e.text) == t {
        return true;
    }
    // Inside the word's own time, and the ear spells the word nowhere else
    // ("I" heard as "a"): the word's own sound.
    let inside = if before { e.end <= w.end + 0.03 } else { e.start >= w.start - 0.03 };
    if inside && !heard_over(ear, w.start - 0.1, w.end + 0.1).any(|x| !std::ptr::eq(x, e) && spells(x, w)) {
        return true;
    }
    let (a, b) = if before { (w.start - 0.06, e.end) } else { (e.start, w.end + 0.06) };
    let with: String = heard_over(ear, a, b).map(|x| p::token(&x.text)).collect();
    let without: String = heard_over(ear, a, b).filter(|x| !std::ptr::eq(*x, e)).map(|x| p::token(&x.text)).collect();
    common(&with, &t) > common(&without, &t)
}

/// A hesitation the second ear heard in a gap between two words.
#[derive(Clone, Debug, PartialEq)]
pub struct Heard {
    pub start: f64,
    pub end: f64,
    /// What the ear spelled it as ("a", "uh", "um").
    pub spelled: String,
}
/// A gap this long or longer is no hesitation's (a bed between answers).
pub const GAP_MOST: f64 = 3.;
/// How far either side of the ear's letters a hesitation is taken to sound
/// (s): the ear's letters are a frame or two (its decode is spiky), the
/// sound longer. Never past the gap's words.
pub const AROUND: f64 = 0.2;
/// Hesitations in the gaps between words where the transcript wrote none:
/// at each gap (`after` a word, from `a` to `b`, the next spoken word after
/// it), the ear's words lying in the gap that are spelled like a hesitation,
/// that aren't laughter, and that aren't the neighbouring words' own sound
/// mistimed by the transcript ("a" "n" "m" for "A&M" written "AM"; "I"
/// heard as "a" inside its own time). The ear spelling a real word there
/// rules the gap out (a word the transcript missed, not a filler).
pub fn heard_in_gaps(words: &[Word], gaps: &[(usize, f64, f64)], ear: &[Word]) -> Vec<Heard> {
    let mut out: Vec<Heard> = vec![];
    for &(after, a, b) in gaps {
        if b - a > GAP_MOST || b <= a || after + 1 >= words.len() {
            continue;
        }
        let (before, next) = (&words[after], &words[after + 1]);
        let inside = |e: &Word| {
            let o = e.end.min(b) - e.start.max(a);
            o > 0. && o >= 0.5 * (e.end - e.start)
        };
        let said: Vec<&Word> = ear.iter().filter(|e| inside(e)).collect();
        if said.iter().any(|e| (!spelled_like_filler(&e.text) && p::token(&e.text).len() >= 2) || laugh(&e.text)) {
            continue;
        }
        for e in said {
            if !spelled_like_filler(&e.text) || part_of(ear, e, before, true) || part_of(ear, e, next, false) {
                continue;
            }
            let (x, y) = ((e.start - AROUND).max(a), (e.end + AROUND).min(b));
            match out.last_mut() {
                Some(h) if x <= h.end => h.end = h.end.max(y),
                _ => out.push(Heard { start: x, end: y, spelled: p::token(&e.text) }),
            }
        }
    }
    out
}
/// Puts heard hesitations into the words as "uh", in time order; returns
/// the words put in.
pub fn put_in(words: &mut Vec<Word>, heard: &[Heard]) -> Vec<Word> {
    let put: Vec<Word> = heard
        .iter()
        .map(|h| Word { text: "uh".into(), start: (h.start * 1000.).round() / 1000., end: (h.end * 1000.).round() / 1000., confidence: None })
        .collect();
    words.extend(put.iter().cloned());
    words.sort_by(|a, b| a.start.total_cmp(&b.start));
    put
}

/// Whether a word a speech model re-read from a hole in the transcript is
/// made up of the hole's music or noise (w250: "I would tell uh" read from a
/// b-roll bed, "that by" said again over "2030"): the second ear hears
/// nothing there, or hears something else while the word repeats one just
/// said before the hole (`said`: the words before it).
pub fn made_up(ear: &[Word], w: &Word, said: &[Word]) -> bool {
    if !ear_hears_anything(ear, w.start, w.end) {
        return true;
    }
    let t = p::token(&w.text);
    !ear_hears(ear, w) && said.iter().rev().take(4).any(|s| p::token(&s.text) == t)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn w(text: &str, start: f64, end: f64) -> Word {
        Word { text: text.into(), start, end, confidence: None }
    }
    fn gaps(words: &[Word]) -> Vec<(usize, f64, f64)> {
        (0..words.len() - 1).map(|i| (i, words[i].end, words[i + 1].start)).collect()
    }

    /// "so [uh] then": the ear spells the gap's sound "a"; it is heard and
    /// put into the words as "uh". Where the ear spells a word there ("the")
    /// it is a word the transcript missed, and laughter is no hesitation.
    #[test]
    fn a_hesitation_the_ear_spells_in_a_gap_is_heard() {
        let words = vec![w("so", 0.3, 0.7), w("then", 1.4, 1.8), w("we", 1.9, 2.3)];
        let ear = vec![w("so", 0.32, 0.4), w("a", 1.0, 1.04), w("then", 1.42, 1.6), w("we", 1.92, 2.0)];
        let heard = heard_in_gaps(&words, &gaps(&words), &ear);
        assert_eq!(heard.len(), 1, "{heard:?}");
        assert!((heard[0].start - 0.8).abs() < 1e-9 && (heard[0].end - 1.24).abs() < 1e-9, "{heard:?}");
        let mut all = words.clone();
        assert_eq!(put_in(&mut all, &heard).len(), 1);
        assert_eq!(all.iter().map(|w| w.text.as_str()).collect::<Vec<_>>(), ["so", "uh", "then", "we"]);
        let ear = vec![w("so", 0.32, 0.4), w("the", 1.0, 1.08), w("then", 1.42, 1.6)];
        assert!(heard_in_gaps(&words, &gaps(&words), &ear).is_empty());
        let ear = vec![w("so", 0.32, 0.4), w("ha", 1.0, 1.04), w("then", 1.42, 1.6)];
        assert!(heard_in_gaps(&words, &gaps(&words), &ear).is_empty());
        // A gap as long as a music bed between answers holds no hesitation.
        let words = vec![w("so", 0.3, 0.7), w("then", 4.4, 4.8)];
        let ear = vec![w("a", 2.0, 2.04)];
        assert!(heard_in_gaps(&words, &gaps(&words), &ear).is_empty());
    }

    /// The ear's vowel is a neighbouring word's own sound, mistimed by the
    /// transcript: "A&M" written "AM" from its "M" ("a" "n" "m"), or "I"
    /// spelled "a" inside the word's own time with no other spelling of it.
    #[test]
    fn a_neighbours_own_sound_is_no_hesitation() {
        let words = vec![w("Texas", 0.2, 0.7), w("AM", 1.0, 1.4)];
        let ear = vec![w("texas", 0.22, 0.6), w("a", 0.8, 0.82), w("n", 1.0, 1.02), w("m", 1.2, 1.24)];
        assert!(heard_in_gaps(&words, &gaps(&words), &ear).is_empty());
        let words = vec![w("door,", 0.2, 0.6), w("I", 0.95, 1.0), w("get", 1.1, 1.3)];
        let ear = vec![w("door", 0.22, 0.5), w("a", 0.93, 0.95), w("get", 1.12, 1.2)];
        assert!(heard_in_gaps(&words, &gaps(&words), &ear).is_empty());
    }

    #[test]
    fn the_ear_spells_hesitations_with_vowels() {
        for t in ["a", "ah", "uh", "um", "er", "m", "an", "am"] {
            assert!(spelled_like_filler(t), "{t}");
        }
        for t in ["the", "and", "no", "in", "you", "so", "oh", "or"] {
            assert!(!spelled_like_filler(t), "{t}");
        }
        assert!(laugh("ha") && laugh("haha") && laugh("heh") && !laugh("he") && !laugh("hum"));
    }

    /// A word re-read from a hole is kept when the ear hears it; made up of
    /// music when the ear hears nothing there, or when the ear hears
    /// something else and the word repeats one just said.
    #[test]
    fn a_reread_word_the_ear_does_not_hear_is_made_up() {
        let said = vec![w("that", 1.0, 1.2), w("by", 1.3, 1.5)];
        let ear = vec![w("twenty", 2.0, 2.4), w("thirty", 2.5, 2.9), w("tell", 5.0, 5.2)];
        assert!(made_up(&ear, &w("I", 3.6, 3.8), &said), "nothing heard there");
        assert!(made_up(&ear, &w("by", 2.5, 2.9), &said), "a repeat the ear hears as something else");
        assert!(!made_up(&ear, &w("thirty", 2.5, 2.9), &said));
        assert!(!made_up(&ear, &w("tell", 5.0, 5.25), &said));
        assert!(ear_hears(&ear, &w("Thirty.", 2.5, 2.9)) && !ear_hears(&ear, &w("by", 2.5, 2.9)));
    }
}
