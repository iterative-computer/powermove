//! Captions from speech (today's `captions/time-map.ts` and `segment.ts`):
//! transcript words in source seconds are placed on the composition through a
//! clip's timing, then grouped into readable cues. Pure: the caller supplies
//! the clip's `composition time → source time` samples and new cue IDs.
use crate::{CaptionCue, CaptionWord, MIN_CUE_DURATION, display_length, join_words};

/// A clip's composition timing: `from`/`dur` in composition seconds and the
/// source time it shows at evenly spaced composition times from `from` to
/// `from + dur` (two samples for a constant-rate clip).
#[derive(Clone, Debug, PartialEq)]
pub struct ClipTiming {
    pub from: f64,
    pub dur: f64,
    pub samples: Vec<f64>,
}
impl ClipTiming {
    /// Constant-rate clips, the common case (`linearClip`).
    pub fn linear(from: f64, dur: f64, trim: f64, speed: f64) -> Self {
        Self {
            from,
            dur,
            samples: vec![trim, dur * speed + trim],
        }
    }
    fn segments(&self) -> Vec<[f64; 4]> {
        let steps = self.samples.len().saturating_sub(1);
        (0..steps)
            .map(|i| {
                let t = |i: usize| self.from + self.dur * i as f64 / steps as f64;
                [t(i), t(i + 1), self.samples[i], self.samples[i + 1]]
            })
            .collect()
    }
    /// The source span the clip shows, to transcribe only what is used.
    pub fn visible_source_range(&self) -> [f64; 2] {
        let (lo, hi) = self
            .samples
            .iter()
            .fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), s| {
                (lo.min(*s), hi.max(*s))
            });
        if lo > hi {
            return [0., 0.];
        }
        [lo.max(0.), hi.max(0.)]
    }
}
fn at([t0, t1, s0, s1]: [f64; 4], s: f64) -> f64 {
    let span = s1 - s0;
    if span.abs() < 1e-9 {
        t0
    } else {
        t0 + (s - s0) / span * (t1 - t0)
    }
}
/// First composition time at which the clip shows source time `s`.
fn first_crossing(list: &[[f64; 4]], s: f64, forward: bool) -> Option<f64> {
    if forward {
        let last = list.last()?;
        if s < list[0][2] || s > last[3] {
            return None;
        }
        let i = list.partition_point(|seg| seg[3] < s);
        return list.get(i).map(|seg| at(*seg, s));
    }
    list.iter()
        .find(|seg| s >= seg[2].min(seg[3]) && s <= seg[2].max(seg[3]))
        .map(|seg| at(*seg, s))
}
/// Words in composition time, in order. A word the clip shows more than once
/// (a remap that loops back) is placed at its first appearance; words cut by
/// the clip's edges are clipped to them and words it never shows are dropped.
pub fn map_words_to_composition(words: &[CaptionWord], clip: &ClipTiming) -> Vec<CaptionWord> {
    let list = clip.segments();
    if list.is_empty() {
        return vec![];
    }
    let [lo, hi] = {
        let (lo, hi) = clip
            .samples
            .iter()
            .fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), s| {
                (a.min(*s), b.max(*s))
            });
        [lo, hi]
    };
    let forward = list.iter().all(|seg| seg[3] >= seg[2]);
    let (start, end) = (clip.from, clip.from + clip.dur);
    let mut out: Vec<CaptionWord> = words
        .iter()
        .filter(|w| w.end >= lo && w.start <= hi)
        .filter_map(|w| {
            let ta = first_crossing(&list, w.start.max(lo), forward)?;
            let tb = first_crossing(&list, w.end.min(hi), forward)?;
            let (a, b) = (start.max(ta.min(tb)), end.min(ta.max(tb)));
            (b >= a).then(|| CaptionWord {
                text: w.text.clone(),
                start: a,
                end: b,
            })
        })
        .collect();
    out.sort_by(|a, b| a.start.total_cmp(&b.start));
    out
}

/// Readable-cue rules (`DEFAULT_SEGMENT_OPTIONS`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SegmentOptions {
    pub max_chars_per_line: usize,
    pub max_lines: usize,
    /// Seconds a cue may stay on screen.
    pub max_duration: f64,
    /// Seconds of silence that always start a new cue.
    pub pause: f64,
    /// Seconds a cue lingers after its last word when nothing follows.
    pub linger: f64,
    /// Shortest cue; short cues extend into the following gap.
    pub min_duration: f64,
    /// Most words a cue shows (0: no limit): reels show 1–4 at a time.
    pub max_words: usize,
}
impl Default for SegmentOptions {
    fn default() -> Self {
        Self {
            max_chars_per_line: 42,
            max_lines: 2,
            max_duration: 6.,
            pause: 0.7,
            linger: 0.4,
            min_duration: 0.8,
            max_words: 0,
        }
    }
}
const CLOSERS: &[char] = &['"', '\'', '”', '’', ')', ']'];
fn ends_with_any(text: &str, marks: &[char]) -> bool {
    text.trim_end_matches(CLOSERS)
        .chars()
        .next_back()
        .is_some_and(|c| marks.contains(&c))
}
fn sentence_end(text: &str) -> bool {
    ends_with_any(text, &['.', '!', '?', '…', '。', '！', '？'])
}
fn clause_end(text: &str) -> bool {
    ends_with_any(text, &[',', ';', ':', '—', '–', '、', '，', '；', '：'])
}
fn text_of(words: &[CaptionWord]) -> String {
    join_words(words.iter().map(|w| w.text.as_str()))
}
/// The words as they play, each sentence starting on a capital: a word that
/// follows a sentence's end (or opens the edit) and starts in lower case is
/// capitalised, so a cut that took a sentence's first words leaves "What do
/// you", not "what do you" (w238). Sentence ends inside quotes count.
pub fn capitalize_sentence_starts(words: &mut [CaptionWord]) {
    let mut starts = true;
    for w in words.iter_mut() {
        let trimmed = w.text.trim_start_matches(['"', '\'', '“', '‘', '(', '[', '¿', '¡']);
        if starts
            && let Some(first) = trimmed.chars().next()
            && first.is_lowercase()
        {
            let at = w.text.len() - trimmed.len();
            let upper: String = first.to_uppercase().collect();
            w.text = format!("{}{}{}", &w.text[..at], upper, &trimmed[first.len_utf8()..]);
        }
        if !w.text.trim().is_empty() {
            let bare = w.text.trim_end_matches(['"', '\'', '”', '’', ')', ']']);
            starts = sentence_end(bare);
        }
    }
}
/// What was said, with the transcript's mishearings corrected: each key (a
/// word or a phrase, matched case- and punctuation-insensitively) becomes its
/// value, a phrase one word spanning the words it replaced. Punctuation the
/// heard words carried stays around the replacement.
pub fn replace_words(words: &[CaptionWord], replace: &[(String, String)]) -> Vec<CaptionWord> {
    fn bare(text: &str) -> String {
        text.trim_matches(|c: char| !c.is_alphanumeric())
            .to_lowercase()
    }
    let rules: Vec<(Vec<String>, &str)> = replace
        .iter()
        .map(|(from, to)| {
            (
                from.split_whitespace().map(bare).collect::<Vec<_>>(),
                to.as_str(),
            )
        })
        .filter(|(from, _)| !from.is_empty() && from.iter().all(|w| !w.is_empty()))
        .collect();
    let mut out = Vec::with_capacity(words.len());
    let mut i = 0;
    'words: while i < words.len() {
        for (from, to) in &rules {
            let n = from.len();
            if i + n <= words.len() && (0..n).all(|k| bare(&words[i + k].text) == from[k]) {
                let first = &words[i].text;
                let last = &words[i + n - 1].text;
                let lead: String = first.chars().take_while(|c| !c.is_alphanumeric()).collect();
                let trail: String = {
                    let mut t: Vec<char> = last
                        .chars()
                        .rev()
                        .take_while(|c| !c.is_alphanumeric())
                        .collect();
                    t.reverse();
                    t.into_iter().collect()
                };
                // A replacement that carries its own punctuation keeps it
                // ("money can." → "money can't." is "can't.", not "can't..").
                let (lead, trail) = (
                    if to.starts_with(|c: char| !c.is_alphanumeric()) { String::new() } else { lead },
                    if to.ends_with(|c: char| !c.is_alphanumeric()) { String::new() } else { trail },
                );
                // One caption word per word of the replacement, so cue
                // lengths (maxWords) still count words (w230: a 3-word
                // replacement counted as one and a cue ran to 6 words): each
                // takes the time of the word it replaces when the counts
                // match, else a share of the span by its letters.
                let parts: Vec<&str> = to.split_whitespace().collect();
                let k = parts.len().max(1);
                let (start, end) = (words[i].start, words[i + n - 1].end);
                let letters: Vec<f64> = parts.iter().map(|p| p.chars().count().max(1) as f64).collect();
                let total: f64 = letters.iter().sum::<f64>().max(1.);
                let mut at = start;
                for (j, part) in parts.iter().enumerate() {
                    let (a, b) = if k == n {
                        (words[i + j].start, words[i + j].end)
                    } else {
                        let b = if j + 1 == k { end } else { at + (end - start) * letters[j] / total };
                        (at, b)
                    };
                    at = b;
                    let text = match (j == 0, j + 1 == k) {
                        (true, true) => format!("{lead}{part}{trail}"),
                        (true, false) => format!("{lead}{part}"),
                        (false, true) => format!("{part}{trail}"),
                        _ => (*part).to_owned(),
                    };
                    out.push(CaptionWord { text, start: a, end: b });
                }
                if parts.is_empty() {
                    out.push(CaptionWord { text: format!("{lead}{to}{trail}"), start, end });
                }
                i += n;
                continue 'words;
            }
        }
        out.push(words[i].clone());
        i += 1;
    }
    out
}
/// Cues inside a composition that ends at `end`: a cue starting past it
/// goes, and one running past it ends there (with its words).
pub fn within(mut cues: Vec<CaptionCue>, end: f64) -> Vec<CaptionCue> {
    if !(end.is_finite() && end > 0.) {
        return cues;
    }
    // To the millisecond under it: a cue read back in milliseconds never
    // reads as past the end.
    let end = (end * 1000.).floor() / 1000.;
    cues.retain(|c| c.start < end - 0.05);
    for c in &mut cues {
        c.end = c.end.min(end);
        if let Some(words) = c.words.as_mut() {
            words.retain(|w| w.start < end);
            for w in words.iter_mut() {
                w.end = w.end.min(end);
            }
        }
    }
    cues
}
/// Timed words to cues: at most two lines of about 42 characters, at most six
/// seconds on screen, a new cue after a pause or a sentence's end, and an
/// overfull cue broken at its last clause break in the back half.
pub fn segment_words(
    input: &[CaptionWord],
    options: SegmentOptions,
    make_id: &mut impl FnMut() -> String,
) -> Vec<CaptionCue> {
    segment_words_at_joins(input, options, &[], make_id)
}
/// As [`segment_words`], with the composition times where one clip cuts to
/// the next: a cue never spans a join (its words would read across a cut)
/// and never lingers past one.
pub fn segment_words_at_joins(
    input: &[CaptionWord],
    options: SegmentOptions,
    joins: &[f64],
    make_id: &mut impl FnMut() -> String,
) -> Vec<CaptionCue> {
    // The first join after `t`, with a little slack for words clipped to it.
    let join_after = |t: f64| {
        joins
            .iter()
            .copied()
            .filter(|j| *j > t + 1e-3)
            .fold(f64::INFINITY, f64::min)
    };
    let capacity = options.max_chars_per_line.max(8) * options.max_lines.max(1);
    let mut words: Vec<CaptionWord> = input
        .iter()
        .map(|w| CaptionWord {
            text: w.text.trim().to_owned(),
            start: w.start,
            end: w.end.max(w.start),
        })
        .filter(|w| !w.text.is_empty() && w.start.is_finite() && w.end.is_finite())
        .collect();
    words.sort_by(|a, b| a.start.total_cmp(&b.start));
    let mut groups: Vec<Vec<CaptionWord>> = vec![];
    let mut current: Vec<CaptionWord> = vec![];
    for word in words {
        if let Some(last) = current.last() {
            let gap = word.start - last.end;
            let mut grown = current.clone();
            grown.push(word.clone());
            let length = display_length(&text_of(&grown));
            let duration = word.end - current[0].start;
            if gap >= options.pause
                || word.start >= join_after(last.start) - 1e-3
                || sentence_end(&last.text) && display_length(&text_of(&current)) >= 12
            {
                groups.push(std::mem::take(&mut current));
            } else if options.max_words > 0 {
                // A phrase: split into cues below, once all of it is known.
            } else if (length > capacity || duration > options.max_duration)
                && !(sentence_end(&word.text)
                    && length <= capacity + capacity / 8
                    && duration <= options.max_duration + 1.5)
            {
                // A word that ends the sentence may overfill the cue a little
                // rather than leave "Station." to open the next sentence's
                // cue. Otherwise break at the sentence or clause mark that
                // leaves the most even halves (at least 12 characters each),
                // so neither half is an orphaned tail.
                let total = display_length(&text_of(&current));
                let split = (0..current.len() - 1)
                    .filter(|&i| sentence_end(&current[i].text) || clause_end(&current[i].text))
                    .map(|i| {
                        let left = display_length(&text_of(&current[..=i]));
                        (i, left.min(total.saturating_sub(left)))
                    })
                    .filter(|&(_, shorter)| shorter >= 12)
                    .max_by_key(|&(_, shorter)| shorter);
                match split {
                    Some((i, _)) => {
                        let rest = current.split_off(i + 1);
                        groups.push(std::mem::replace(&mut current, rest));
                    }
                    None => groups.push(std::mem::take(&mut current)),
                }
            }
        }
        current.push(word);
    }
    if !current.is_empty() {
        groups.push(current);
    }
    if options.max_words > 0 {
        groups = groups.into_iter().flat_map(|phrase| short_cues(phrase, options, capacity)).collect();
    }
    let mut cues: Vec<CaptionCue> = groups
        .into_iter()
        .map(|group| {
            let start = group[0].start;
            let end = group[group.len() - 1].end.max(start + MIN_CUE_DURATION);
            CaptionCue {
                id: make_id(),
                start,
                end,
                text: text_of(&group),
                words: Some(group),
            }
        })
        .collect();
    // Linger and the minimum duration only ever extend into free time.
    for i in 0..cues.len() {
        let next = cues.get(i + 1).map(|c| c.start);
        let limit = next
            .unwrap_or(f64::INFINITY)
            .min(join_after(cues[i].start).max(cues[i].end));
        let lingers = next.is_none_or(|n| n - cues[i].end >= options.pause);
        let wanted = (cues[i].end + if lingers { options.linger } else { 0. })
            .max(cues[i].start + options.min_duration);
        cues[i].end = cues[i].end.max(wanted.min(limit));
    }
    let raw = serde_json::to_value(&cues).unwrap_or_default();
    crate::normalize_cues(&raw, make_id)
}

/// Words that lean on the next one: a cue that ends on one reads cut off.
const LEANING: &[&str] = &[
    "a", "an", "the", "of", "to", "in", "on", "at", "for", "from", "with", "by", "as", "and", "but", "or", "if",
    "so", "my", "your", "his", "her", "our", "their", "its", "this", "that", "is", "was", "are", "were", "be",
    "i", "i'm", "we", "we're", "he", "she", "they", "you", "it", "it's", "not", "very",
];

/// How badly a cue may end between these two words: below zero is a good
/// place.
fn break_cost(before: &CaptionWord, after: &CaptionWord) -> f64 {
    let gap = (after.start - before.end).max(0.);
    let mut cost = -(gap * 4.).min(1.5);
    if sentence_end(&before.text) || clause_end(&before.text) {
        return cost - 3.;
    }
    let capital = |w: &CaptionWord| w.text.chars().next().is_some_and(char::is_uppercase);
    let bare = before.text.to_lowercase().replace('’', "'");
    if LEANING.contains(&bare.as_str()) {
        cost += 1.5;
    } else if capital(before) && capital(after) {
        // A name in two halves.
        cost += 4.;
    } else if before.text.ends_with(|c: char| c.is_ascii_digit()) {
        cost += 2.;
    }
    cost
}

/// A phrase as cues of at most `max_words`, split where it reads best as a
/// whole: at marks and breaths, names and numbers with their units kept
/// together, no word left to flash by on its own.
fn short_cues(phrase: Vec<CaptionWord>, options: SegmentOptions, capacity: usize) -> Vec<Vec<CaptionWord>> {
    let n = phrase.len();
    // The cheapest way to cue the first `i` words, and where its last cue starts.
    let mut best = vec![(0., 0); n + 1];
    for end in 1..=n {
        best[end].0 = f64::INFINITY;
        for start in (end.saturating_sub(options.max_words)..end).rev() {
            let cue = &phrase[start..end];
            let seconds = cue[cue.len() - 1].end - cue[0].start;
            let fits = display_length(&text_of(cue)) <= capacity && seconds <= options.max_duration;
            if !fits && cue.len() > 1 {
                break;
            }
            let mut cost = best[start].0 + 1.;
            if start > 0 {
                cost += break_cost(&phrase[start - 1], &phrase[start]);
            }
            if cue.len() == 1 {
                cost += 2.;
            }
            // Until the next cue: too short to read.
            let shown = phrase.get(end).map_or(seconds + options.linger, |next| next.start - cue[0].start);
            cost += (0.45 - shown).max(0.) * 8.;
            if cost < best[end].0 {
                best[end] = (cost, start);
            }
        }
    }
    let mut cues = vec![];
    let mut rest = phrase;
    while !rest.is_empty() {
        cues.push(rest.split_off(best[rest.len()].1));
    }
    cues.reverse();
    cues
}

#[cfg(test)]
mod tests {
    use super::*;
    fn w(text: &str, start: f64, end: f64) -> CaptionWord {
        CaptionWord {
            text: text.into(),
            start,
            end,
        }
    }
    /// w238: the first word playing after a sentence's end, or opening the
    /// edit, starts on a capital; mid-sentence words and "iPhone"-style
    /// words after a comma are left alone.
    #[test]
    fn sentence_starts_are_capitalised_after_a_cut() {
        let mut words = vec![
            w("so", 0., 0.2),
            w("right?", 0.2, 0.5),
            w("what", 0.6, 0.8),
            w("do", 0.8, 0.9),
            w("you", 0.9, 1.),
            w("think,", 1., 1.2),
            w("iPhone.\"", 1.2, 1.5),
            w("“okay", 1.6, 1.8),
            w("élan", 1.8, 2.),
        ];
        capitalize_sentence_starts(&mut words);
        let texts: Vec<&str> = words.iter().map(|w| w.text.as_str()).collect();
        assert_eq!(texts, ["So", "right?", "What", "do", "you", "think,", "iPhone.\"", "“Okay", "élan"]);
    }
    fn ids() -> impl FnMut() -> String {
        let mut n = 0;
        move || {
            n += 1;
            format!("c{n}")
        }
    }
    /// w227: a replacement with its own punctuation keeps it, not the heard
    /// word's too; cues end with the composition.
    #[test]
    fn replacement_punctuation_is_not_doubled_and_cues_end_with_the_composition() {
        let heard = [w("money", 0., 0.3), w("can.", 0.35, 0.6), w("So", 1.0, 1.2)];
        let fixed = replace_words(&heard, &[("money can.".into(), "money can't.".into())]);
        assert_eq!((fixed[0].text.as_str(), fixed[1].text.as_str()), ("money", "can't."));
        assert_eq!((fixed[1].start, fixed[1].end), (0.35, 0.6));
        let fixed = replace_words(&heard, &[("can".into(), "can't".into())]);
        assert_eq!(fixed[1].text, "can't.");
        let cues = segment_words(&heard, SegmentOptions::default(), &mut ids());
        let inside = within(cues, 1.1);
        assert!(inside.iter().all(|c| c.end <= 1.1 + 1e-9), "{inside:?}");
        assert!(inside.iter().all(|c| c.start < 1.1), "{inside:?}");
        assert!(within(inside, 0.02).is_empty());
    }
    #[test]
    fn a_trimmed_faster_clip_places_words_on_the_composition() {
        // Starts at 10 s showing source 4 s onward at 2×.
        let clip = ClipTiming::linear(10., 3., 4., 2.);
        assert_eq!(clip.visible_source_range(), [4., 10.]);
        let words = [
            w("before", 1., 2.),
            w("edge", 3.5, 4.5),
            w("in", 6., 7.),
            w("after", 11., 12.),
        ];
        let out = map_words_to_composition(&words, &clip);
        assert_eq!(out, vec![w("edge", 10., 10.25), w("in", 11., 11.5)]);
    }
    #[test]
    fn a_reversed_clip_keeps_each_word_at_its_first_appearance() {
        let clip = ClipTiming {
            from: 0.,
            dur: 4.,
            samples: vec![4., 3., 2., 1., 0.],
        };
        let out = map_words_to_composition(&[w("late", 3., 3.5), w("early", 0.5, 1.)], &clip);
        assert_eq!(out, vec![w("late", 0.5, 1.), w("early", 3., 3.5)]);
    }
    #[test]
    fn max_words_keeps_reel_cues_short_and_breaks_at_clauses() {
        let words: Vec<_> = "The most important thing, in your life is who you spend it with"
            .split(' ')
            .enumerate()
            .map(|(i, t)| w(t, i as f64 * 0.3, i as f64 * 0.3 + 0.25))
            .collect();
        let options = SegmentOptions {
            max_words: 3,
            ..SegmentOptions::default()
        };
        let cues = segment_words(&words, options, &mut ids());
        let texts: Vec<&str> = cues.iter().map(|c| c.text.as_str()).collect();
        assert!(
            cues.iter().all(|c| c.words.as_ref().unwrap().len() <= 3),
            "{texts:?}"
        );
        assert_eq!(texts[..2], ["The most", "important thing,"], "a clause mark ends the cue");
        let all: Vec<_> = cues.iter().flat_map(|c| c.words.clone().unwrap()).collect();
        assert_eq!(all.len(), words.len());
    }
    #[test]
    fn short_cues_keep_names_whole_and_leave_no_word_alone() {
        let cued = |text: &str| -> Vec<String> {
            let words: Vec<_> = text
                .split(' ')
                .enumerate()
                .map(|(i, t)| w(t, i as f64 * 0.3, i as f64 * 0.3 + 0.28))
                .collect();
            let options = SegmentOptions { max_words: 3, ..Default::default() };
            segment_words(&words, options, &mut ids()).into_iter().map(|c| c.text).collect()
        };
        assert_eq!(cued("and it was Chris Cassidy in the backseat"), ["and it was", "Chris Cassidy", "in the backseat"]);
        assert_eq!(cued("I had wanted to talk to you"), ["I had wanted", "to talk", "to you"]);
        assert_eq!(cued("it took 25 minutes, then we flew home"), ["it took", "25 minutes,", "then we", "flew home"]);
    }

    #[test]
    fn a_cue_never_spans_or_lingers_past_a_join() {
        // Two pieces cut together at 1.0 s, words running across the join
        // with no pause: the cut starts a new cue, and the cue before it
        // stops at the join instead of lingering over the next shot.
        let words = [
            w("you", 0.2, 0.4),
            w("look", 0.45, 0.95),
            w("like", 1.02, 1.2),
            w("your", 1.25, 1.4),
        ];
        let options = SegmentOptions {
            max_words: 3,
            ..SegmentOptions::default()
        };
        let cues = segment_words_at_joins(&words, options, &[1.0], &mut ids());
        let texts: Vec<&str> = cues.iter().map(|c| c.text.as_str()).collect();
        assert_eq!(texts, ["you look", "like your"]);
        assert!(cues[0].end <= 1.0 + 1e-9, "{}", cues[0].end);
        // Without joins the first cue reads across the cut.
        let whole = SegmentOptions { max_words: 4, ..options };
        assert_eq!(segment_words(&words, whole, &mut ids())[0].text, "you look like your");
    }
    #[test]
    fn misheard_words_and_phrases_are_replaced_keeping_their_times() {
        let words = [
            w("I", 0., 0.1),
            w("used", 0.1, 0.3),
            w("power", 0.3, 0.6),
            w("move,", 0.6, 0.9),
            w("Chiki.", 1.0, 1.4),
        ];
        let fixed = replace_words(
            &words,
            &[
                ("power move".into(), "Powermove".into()),
                ("chiki".into(), "Chike".into()),
            ],
        );
        let texts: Vec<_> = fixed.iter().map(|w| w.text.as_str()).collect();
        assert_eq!(texts, ["I", "used", "Powermove,", "Chike."]);
        assert_eq!((fixed[2].start, fixed[2].end), (0.3, 0.9));
    }
    /// w230: a replacement of more words than it replaces still counts its
    /// words against maxWords (one 6-word cue came out of maxWords 3).
    #[test]
    fn a_longer_replacement_keeps_cue_lengths() {
        let words = [w("We", 0., 0.2), w("use", 0.25, 0.5), w("pm", 0.55, 0.9), w("daily.", 0.95, 1.4)];
        let fixed = replace_words(&words, &[("pm".into(), "the Powermove app".into())]);
        let texts: Vec<_> = fixed.iter().map(|w| w.text.as_str()).collect();
        assert_eq!(texts, ["We", "use", "the", "Powermove", "app", "daily."]);
        assert!((fixed[2].start - 0.55).abs() < 1e-9 && (fixed[4].end - 0.9).abs() < 1e-9);
        assert!(fixed[2].end <= fixed[3].start + 1e-9 && fixed[3].end <= fixed[4].start + 1e-9);
        let options = SegmentOptions { max_words: 3, ..SegmentOptions::default() };
        let cues = segment_words(&fixed, options, &mut ids());
        assert!(cues.iter().all(|c| c.words.as_ref().unwrap().len() <= 3), "{cues:?}");
    }
    #[test]
    fn pauses_and_sentences_start_cues_and_short_cues_linger() {
        let words = [
            w("Hello", 0., 0.4),
            w("there.", 0.45, 0.9),
            w("This", 1.0, 1.2),
            w("is", 1.25, 1.4),
            w("a", 1.45, 1.5),
            w("test", 1.55, 1.9),
            w("after", 3.0, 3.3),
        ];
        let cues = segment_words(&words, SegmentOptions::default(), &mut ids());
        let texts: Vec<_> = cues.iter().map(|c| c.text.as_str()).collect();
        assert_eq!(texts, ["Hello there.", "This is a test", "after"]);
        // Continuous speech never lingers; a cue before a pause does.
        assert_eq!(cues[0].end, 0.9);
        assert_eq!(cues[1].end, 2.3);
        assert_eq!(cues[2].end, 3.8);
        assert_eq!(cues[1].words.as_ref().unwrap().len(), 4);
        // A short sentence does not end a cue on its own.
        let short = segment_words(
            &[w("Hi.", 0., 0.3), w("You", 0.4, 0.6)],
            SegmentOptions::default(),
            &mut ids(),
        );
        assert_eq!(short[0].text, "Hi. You");
    }
    #[test]
    fn an_overfull_cue_breaks_at_its_last_clause_in_the_back_half() {
        let text = "one two three four five six, seven eight nine ten eleven twelve thirteen";
        let words: Vec<_> = text
            .split(' ')
            .enumerate()
            .map(|(i, t)| w(t, i as f64 * 0.3, i as f64 * 0.3 + 0.25))
            .collect();
        let options = SegmentOptions {
            max_chars_per_line: 20,
            ..Default::default()
        };
        let cues = segment_words(&words, options, &mut ids());
        assert_eq!(cues[0].text, "one two three four five six,");
        assert!(cues.iter().all(|c| display_length(&c.text) <= 40));
    }
    /// What w188's interview captions got wrong: a cue broke inside "the
    /// International Space Station.", and the orphaned "Station." opened the
    /// next sentence's cue. Cues now end where sentences do.
    #[test]
    fn a_sentence_tail_is_never_orphaned_into_the_next_sentence() {
        let text = "I have you loud and clear, and welcome aboard the International Space Station. \
            First, I just want to thank you for taking the time to chat with us today.";
        let words: Vec<_> = text
            .split_whitespace()
            .enumerate()
            .map(|(i, t)| w(t, 16. + i as f64 * 0.32, 16. + i as f64 * 0.32 + 0.28))
            .collect();
        let cues = segment_words(&words, SegmentOptions::default(), &mut ids());
        let texts: Vec<_> = cues.iter().map(|c| c.text.as_str()).collect();
        for cue in &texts {
            let first = cue.split_whitespace().next().unwrap();
            assert!(
                !sentence_end(first),
                "a cue opens with a sentence tail: {texts:?}"
            );
            assert!(display_length(cue) <= 84 + 84 / 8, "{texts:?}");
        }
        assert!(
            texts
                .iter()
                .any(|t| t.ends_with("International Space Station.")),
            "{texts:?}"
        );
        assert!(
            texts.last().unwrap().ends_with("chat with us today."),
            "{texts:?}"
        );
    }
}
