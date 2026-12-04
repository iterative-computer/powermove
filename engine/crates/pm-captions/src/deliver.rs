//! Subtitle deliverables: cues re-cut by phrase from their words to the rules
//! a platform or client sets (characters per line, lines per cue, shortest
//! and longest cue, reading speed), with each cue's lines broken where a
//! reader pauses. The words keep their times; only where cues begin and end
//! and how their text is laid out change.
use crate::{CaptionCue, CaptionWord, cue_words, text::trim};
use serde::{Deserialize, Serialize};

/// What a delivered subtitle file must meet.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Rules {
    /// Characters on one line (spaces and punctuation count).
    pub max_chars_per_line: usize,
    /// Lines in one cue.
    pub max_lines: usize,
    /// Shortest a cue stays on screen (seconds), when the next cue leaves room.
    pub min_duration: f64,
    /// Longest a cue stays on screen (seconds).
    pub max_duration: f64,
    /// Reading speed: characters per second a cue may ask for.
    pub max_cps: f64,
    /// Leave hesitations (um, uh, er…), a word said twice in a row and words
    /// cut off mid-way ("mo-") out of the text.
    pub drop_fillers: bool,
    /// The gap kept between one cue's end and the next one's start (seconds;
    /// two frames at 24 fps by default).
    pub gap: f64,
}
impl Default for Rules {
    fn default() -> Self {
        Self {
            max_chars_per_line: 42,
            max_lines: 2,
            min_duration: 5. / 6.,
            max_duration: 7.,
            max_cps: 20.,
            drop_fillers: false,
            gap: 2. / 24.,
        }
    }
}
impl Rules {
    /// Clamped to what a subtitle can be: at least 8 characters a line, 1–4
    /// lines, 0.3–20 s, 5–60 characters per second.
    pub fn sane(mut self) -> Self {
        self.max_chars_per_line = self.max_chars_per_line.clamp(8, 200);
        self.max_lines = self.max_lines.clamp(1, 4);
        self.max_duration = if self.max_duration.is_finite() { self.max_duration.clamp(0.5, 20.) } else { 7. };
        self.min_duration = if self.min_duration.is_finite() { self.min_duration.clamp(0., self.max_duration) } else { 5. / 6. };
        self.max_cps = if self.max_cps.is_finite() { self.max_cps.clamp(5., 60.) } else { 20. };
        self.gap = if self.gap.is_finite() { self.gap.clamp(0., 0.5) } else { 2. / 24. };
        self
    }
}

/// How the delivered cues meet the rules.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Report {
    pub cues: usize,
    /// The longest line, in characters.
    pub longest_line: usize,
    /// Cues with more lines than allowed (a single word too long for a line).
    pub over_lines: usize,
    /// Cues read faster than `max_cps` (the speech is faster than the rule
    /// allows without rewording), and the fastest.
    pub over_cps: usize,
    pub max_cps: f64,
    /// Cues shorter than `min_duration` (the next cue starts too soon) or
    /// longer than `max_duration` (one word held that long).
    pub short: usize,
    pub long: usize,
    /// Words left out by `drop_fillers`.
    pub dropped: Vec<String>,
}

/// A hesitation sound: um, uh, er, erm, ah, hmm, mm, uhm and their held
/// spellings (umm, uhhh, hmmm), in any case, with or without punctuation.
pub fn is_hesitation(word: &str) -> bool {
    let bare: String = word
        .chars()
        .filter(|c| c.is_alphabetic())
        .flat_map(char::to_lowercase)
        .collect();
    if bare.is_empty() || bare.len() > 6 {
        return false;
    }
    // Squeeze held letters: "ummm" → "um", "hmmm" → "hm".
    let mut squeezed = String::new();
    for c in bare.chars() {
        if !squeezed.ends_with(c) {
            squeezed.push(c);
        }
    }
    matches!(squeezed.as_str(), "um" | "uhm" | "uh" | "er" | "erm" | "ah" | "hm" | "m" | "eh")
}
fn bare(word: &str) -> String {
    word.chars()
        .filter(|c| c.is_alphanumeric() || *c == '\'')
        .flat_map(char::to_lowercase)
        .collect()
}
/// The words with hesitations, a word said twice in a row ("the the") and
/// cut-off words ("mo-") left out; what was left out, in order.
pub fn without_fillers(words: Vec<CaptionWord>) -> (Vec<CaptionWord>, Vec<String>) {
    let mut kept: Vec<CaptionWord> = Vec::with_capacity(words.len());
    let mut dropped = vec![];
    for w in words {
        let text = trim(&w.text).to_owned();
        let cut_off = text.ends_with('-') && text.chars().filter(|c| c.is_alphabetic()).count() <= 6;
        let repeat = kept.last().is_some_and(|k| {
            let (a, b) = (bare(&k.text), bare(&text));
            !a.is_empty() && a == b && w.start - k.end < 0.6 && !k.text.ends_with(['.', '?', '!'])
        });
        if is_hesitation(&text) || cut_off || repeat {
            // A dropped word's sentence end or comma stays on the word before.
            if let Some(mark) = text.chars().last().filter(|c| matches!(c, '.' | '?' | '!' | ','))
                && let Some(k) = kept.last_mut()
                && !k.text.ends_with(['.', '?', '!', ','])
            {
                k.text.push(mark);
            }
            dropped.push(text);
            continue;
        }
        // A sentence that started with a dropped word starts with a capital.
        let mut w = CaptionWord { text, ..w };
        if dropped.last().is_some_and(|d| d.chars().next().is_some_and(char::is_uppercase))
            && kept.last().is_none_or(|k| k.text.ends_with(['.', '?', '!']))
        {
            let mut chars = w.text.chars();
            if let Some(first) = chars.next() {
                w.text = first.to_uppercase().chain(chars).collect();
            }
        }
        kept.push(w);
        // A phrase restart ("it was it was", "I want to I want to"): the
        // first saying of two or three words said again at once goes.
        for n in [3, 2] {
            let k = kept.len();
            if k < 2 * n {
                continue;
            }
            let (first, second) = (&kept[k - 2 * n..k - n], &kept[k - n..]);
            let same = first.iter().zip(second).all(|(a, b)| !bare(&a.text).is_empty() && bare(&a.text) == bare(&b.text));
            let joined = first.iter().chain(second).collect::<Vec<_>>().windows(2).all(|p| p[1].start - p[0].end < 0.6);
            if same && joined && !first.iter().any(|w| w.text.ends_with(['.', '?', '!'])) {
                let gone: Vec<CaptionWord> = kept.drain(k - 2 * n..k - n).collect();
                // The restart's capital stays at a sentence's start.
                if gone[0].text.chars().next().is_some_and(char::is_uppercase) {
                    let w = &mut kept[k - 2 * n];
                    let mut chars = w.text.chars();
                    if let Some(c) = chars.next() {
                        w.text = c.to_uppercase().chain(chars).collect();
                    }
                }
                dropped.extend(gone.into_iter().map(|g| g.text));
                break;
            }
        }
    }
    (kept, dropped)
}

/// Words that open a phrase: a line or cue break reads best before them.
const PHRASE_OPENERS: &[&str] = &[
    "and", "but", "or", "so", "because", "that", "which", "who", "when", "where", "while", "if", "to", "of", "in",
    "on", "at", "for", "with", "from", "about", "into", "than", "then", "as", "like", "after", "before", "until",
    "y", "o", "pero", "que", "porque", "cuando", "donde", "und", "aber", "oder", "weil", "dass", "wenn", "et", "mais",
    "ou", "parce", "quand",
];
/// Words that lean on the word after them: a line or cue never reads well
/// ending on one ("…at the Johnson Space Center. I / serve as…").
const LEANERS: &[&str] = &[
    "a", "an", "the", "i", "we", "you", "he", "she", "they", "it's", "i'm", "we're", "you're", "they're", "my", "your",
    "our", "his", "her", "their", "its", "this", "these", "those", "to", "of", "in", "on", "at", "for", "with", "from",
    "by", "into", "and", "but", "or", "nor", "so", "if", "because", "than", "as", "is", "was", "are", "were", "be",
    "been", "has", "have", "had", "will", "would", "can", "could", "should", "not", "very", "el", "la", "los", "las",
    "un", "una", "de", "del", "en", "y", "que", "der", "die", "das", "den", "dem", "ein", "eine", "und", "zu", "im",
    "le", "les", "une", "des", "du", "et",
];
/// How well a break after word `i` reads (0 best): after a sentence, after a
/// clause mark, before a phrase opener, at a pause, else mid-phrase; worst
/// after a word that leans on the next.
fn break_cost(words: &[CaptionWord], i: usize) -> f64 {
    let Some(w) = words.get(i) else { return 0. };
    let Some(next) = words.get(i + 1) else { return 0. };
    let pause = (next.start - w.end).max(0.);
    let mut cost: f64 = if w.text.ends_with(['.', '?', '!', '…']) || w.text.ends_with(".\"") || w.text.ends_with("?\"") {
        0.
    } else if w.text.ends_with([',', ';', ':', '—', '–']) || w.text.ends_with(" -") {
        1.
    } else if PHRASE_OPENERS.contains(&bare(&next.text).as_str()) {
        2.
    } else {
        4.
    };
    if pause >= 0.25 {
        cost = (cost - 1.5).max(0.);
    }
    if cost > 1. && LEANERS.contains(&bare(&w.text).as_str()) {
        cost += 4.;
    }
    cost
}

/// The text of `words` laid out in at most `max_lines` lines of at most
/// `max_chars` characters, the break chosen where it reads best and the
/// lines balanced (a longer bottom line preferred). None when it can't fit.
pub fn lay_out(words: &[CaptionWord], max_chars: usize, max_lines: usize) -> Option<Vec<String>> {
    let len = |a: usize, b: usize| -> usize {
        words[a..b].iter().map(|w| w.text.chars().count()).sum::<usize>() + (b - a).saturating_sub(1)
    };
    let n = words.len();
    if n == 0 {
        return Some(vec![]);
    }
    if len(0, n) <= max_chars {
        return Some(vec![join(words)]);
    }
    // For each line count, the lines as a shortest path over break points:
    // each line costs where it breaks and how far it is from an even share.
    let total = len(0, n) as f64;
    let mut choice: Option<(f64, Vec<String>)> = None;
    for k in 2..=max_lines.min(n) {
        let share = total / k as f64;
        let mut best: Vec<Vec<Option<(f64, usize)>>> = vec![vec![None; k + 1]; n + 1];
        best[0][0] = Some((0., 0));
        for lines in 1..=k {
            for end in 1..=n {
                for start in (0..end).rev() {
                    let l = len(start, end);
                    if l > max_chars && end - start > 1 {
                        break;
                    }
                    let Some((before, _)) = best[start][lines - 1] else { continue };
                    let uneven = ((l as f64 - share) / max_chars as f64).powi(2) * 4.;
                    // A longer bottom line reads better than a longer top one.
                    let top_heavy = if end < n && l as f64 > share { 0.3 } else { 0. };
                    // A line that ends a sentence and starts the next with a
                    // word or two ("…Space Center. I serve / as…").
                    let orphan = end < n
                        && words[start..end - 1].iter().rposition(|w| w.text.ends_with(['.', '?', '!', '…'])).is_some_and(|j| end - start - 1 - j <= 2);
                    let cost = before + if end < n { break_cost(words, end - 1) } else { 0. } + uneven + top_heavy + if orphan { 3. } else { 0. };
                    if best[end][lines].is_none_or(|(c, _)| cost < c) {
                        best[end][lines] = Some((cost, start));
                    }
                }
            }
        }
        let Some((cost, _)) = best[n][k] else { continue };
        let cost = cost + (k - 2) as f64;
        if choice.as_ref().is_some_and(|(c, _)| *c <= cost) {
            continue;
        }
        let mut out = vec![];
        let (mut end, mut j) = (n, k);
        while j > 0 {
            let (_, start) = best[end][j]?;
            out.push(join(&words[start..end]));
            end = start;
            j -= 1;
        }
        out.reverse();
        choice = Some((cost, out));
    }
    choice.map(|(_, lines)| lines)
}
fn join(words: &[CaptionWord]) -> String {
    crate::join_words(words.iter().map(|w| w.text.as_str()))
}

/// The words of `cues` re-cut into cues that meet `rules`, each cue's text
/// broken into lines. Cue times follow the words: a cue starts with its
/// first word and stays up through its last, longer when its reading speed
/// or the shortest duration needs it and the next cue leaves room.
pub fn deliver(cues: &[CaptionCue], rules: &Rules) -> (Vec<CaptionCue>, Report) {
    let rules = rules.clone().sane();
    let mut words: Vec<CaptionWord> = cues.iter().flat_map(cue_words).filter(|w| !trim(&w.text).is_empty()).collect();
    words.sort_by(|a, b| a.start.total_cmp(&b.start));
    let mut report = Report::default();
    if rules.drop_fillers {
        let (kept, dropped) = without_fillers(words);
        words = kept;
        report.dropped = dropped;
    }
    let out = segment(&words, &rules);
    report.cues = out.len();
    for c in &out {
        let lines: Vec<&str> = c.text.lines().collect();
        report.longest_line = report.longest_line.max(lines.iter().map(|l| l.chars().count()).max().unwrap_or(0));
        if lines.len() > rules.max_lines {
            report.over_lines += 1;
        }
        let dur = c.end - c.start;
        let cps = reading(&c.text) / dur.max(1e-3);
        report.max_cps = report.max_cps.max((cps * 10.).round() / 10.);
        if cps > rules.max_cps + 0.05 {
            report.over_cps += 1;
        }
        if dur + 1e-3 < rules.min_duration {
            report.short += 1;
        }
        if dur > rules.max_duration + 1e-3 {
            report.long += 1;
        }
    }
    (out, report)
}
/// Characters a reader reads: the text without line breaks.
fn reading(text: &str) -> f64 {
    text.lines().map(|l| l.chars().count()).sum::<usize>() as f64 + text.lines().count().saturating_sub(1) as f64
}

/// Words into cues: the cheapest run of breaks, each cue costing where it
/// breaks, how much of a cue's room it leaves empty and how far past the
/// reading speed it runs.
fn segment(words: &[CaptionWord], rules: &Rules) -> Vec<CaptionCue> {
    let n = words.len();
    if n == 0 {
        return vec![];
    }
    let room = (rules.max_chars_per_line * rules.max_lines) as f64;
    // The end a cue of words[a..b] may stretch to: the next word less the gap.
    let reach = |a: usize, b: usize| -> f64 {
        let first = words[a].start;
        let limit = first + rules.max_duration;
        match words.get(b) {
            Some(next) => (next.start - rules.gap).min(limit).max(words[b - 1].end),
            None => limit.max(words[b - 1].end),
        }
    };
    let mut best: Vec<Option<(f64, usize)>> = vec![None; n + 1];
    best[0] = Some((0., 0));
    for b in 1..=n {
        for a in (0..b).rev() {
            let chunk = &words[a..b];
            let single = b - a == 1;
            // A pause of over a second is never held under one cue, and a
            // shorter one only when the text around it is short.
            if !single && chunk.windows(2).any(|p| p[1].start - p[0].end >= 1.) {
                break;
            }
            let held: f64 = chunk.windows(2).map(|p| (p[1].start - p[0].end - 0.3).max(0.)).sum();
            // A sentence's last word or two cut off from it, or the next
            // sentence's first word or two hung on the end ("…Space Center.
            // I serve"): a fragment the reader has to carry across cues.
            let ends = |w: &CaptionWord| w.text.ends_with(['.', '?', '!', '…']);
            let orphan = chunk[..chunk.len() - 1]
                .iter()
                .enumerate()
                .filter(|(_, w)| ends(w))
                .map(|(j, _)| (j + 1, chunk.len() - 1 - j))
                .any(|(head, tail)| (head <= 2 && a > 0 && !ends(&words[a - 1]) && head < chunk.len()) || (tail <= 2 && b < n && !ends(&words[b - 1])));
            let spoken = words[b - 1].end - words[a].start;
            if !single && spoken > rules.max_duration {
                break;
            }
            let Some(lines) = lay_out(chunk, rules.max_chars_per_line, rules.max_lines) else {
                if single {
                    continue;
                }
                break;
            };
            let Some((before, _)) = best[a] else { continue };
            // Its lines as laid out: one that ends a sentence and starts
            // the next with a word or two reads badly too.
            let line_orphan = lines.iter().any(|l| {
                let ws: Vec<&str> = l.split_whitespace().collect();
                ws[..ws.len().saturating_sub(1)].iter().rposition(|w| w.ends_with(['.', '?', '!', '…'])).is_some_and(|j| ws.len() - 1 - j <= 2)
            });
            let orphan = orphan || line_orphan;
            let text = lines.join("\n");
            let chars = reading(&text);
            let shown = (reach(a, b) - words[a].start).max(spoken).max(1e-3);
            let cps = chars / shown;
            // Linear and bounded: speech faster than the rule can't be read
            // slower by re-cutting it, only by breaking where a cue can
            // stay up into a pause (squared, it split sentences mid-phrase
            // to chase an unreachable rate, w262).
            let over = (cps - rules.max_cps).clamp(0., 6.);
            let empty = 1. - (chars / room).min(1.);
            // Where it breaks counts most: a cue that ends a phrase early
            // beats one filled to its room mid-phrase (w262).
            let cost = before + break_cost(words, b - 1) * 2.5 + empty * empty * 1.5 + over * 0.6 + held * 6. + if orphan { 3. } else { 0. } + 0.8;
            if best[b].is_none_or(|(c, _)| cost < c) {
                best[b] = Some((cost, a));
            }
        }
        if best[b].is_none() {
            // A word longer than a line: it gets a cue of its own.
            best[b] = best[b - 1].map(|(c, _)| (c + 10., b - 1));
        }
    }
    let mut spans = vec![];
    let mut b = n;
    while b > 0 {
        let a = best[b].map_or(b - 1, |(_, a)| a);
        spans.push((a, b));
        b = a;
    }
    spans.reverse();
    let mut out: Vec<CaptionCue> = Vec::with_capacity(spans.len());
    for (k, &(a, b)) in spans.iter().enumerate() {
        let chunk = &words[a..b];
        let lines = lay_out(chunk, rules.max_chars_per_line, rules.max_lines).unwrap_or_else(|| vec![join(chunk)]);
        let text = lines.join("\n");
        let start = chunk[0].start;
        let spoken_end = chunk[chunk.len() - 1].end.max(start + 0.04);
        let room_end = reach(a, b);
        let wanted = (start + rules.min_duration).max(start + reading(&text) / rules.max_cps).min(start + rules.max_duration);
        // Never past the next cue's start (words a transcript overlaps by a
        // few ms: w262 had a cue run 0.12 s into the next).
        let next_start = words.get(b).map(|w| w.start);
        let end = spoken_end.max(wanted.min(room_end));
        let end = match next_start {
            // The gap gives way to the cue's own last word; only words that
            // overlap the next cue's first are cut to its start.
            Some(next) if end > next - rules.gap => end.min((next - rules.gap).max(spoken_end.min(next))).max(start + 0.04),
            _ => end,
        };
        out.push(CaptionCue {
            id: format!("d{}", k + 1),
            // On whole milliseconds, never cutting into a word.
            start: (start * 1000. + 1e-6).floor() / 1000.,
            end: (end * 1000. - 1e-6).ceil() / 1000.,
            text,
            words: Some(chunk.to_vec()),
        });
    }
    out
}
fn round3(v: f64) -> f64 {
    (v * 1000.).round() / 1000.
}

/// A translation re-timed to the speech it translates: each sentence's
/// translated text spread over the source sentence's words (their times and
/// the pauses between them), word by word in proportion to where it falls
/// in the text, so a cue cut from it shows while that part is said.
pub fn retime(source: &[CaptionWord], translated: &str) -> Vec<CaptionWord> {
    let tokens: Vec<&str> = translated.split_whitespace().collect();
    if tokens.is_empty() || source.is_empty() {
        return vec![];
    }
    // The source's characters on its own timeline: each source word's share
    // of the text runs from its start to its end; pauses hold no text.
    let total_src: f64 = source.iter().map(|w| w.text.chars().count().max(1) as f64).sum();
    let at = |share: f64| -> f64 {
        let target = share.clamp(0., 1.) * total_src;
        let mut acc = 0.;
        for w in source {
            let len = w.text.chars().count().max(1) as f64;
            if acc + len >= target {
                let f = ((target - acc) / len).clamp(0., 1.);
                return w.start + f * (w.end - w.start);
            }
            acc += len;
        }
        source[source.len() - 1].end
    };
    let total: f64 = tokens.iter().map(|t| t.chars().count().max(1) as f64 + 1.).sum();
    let mut acc = 0.;
    tokens
        .iter()
        .map(|t| {
            let len = t.chars().count().max(1) as f64 + 1.;
            let (a, b) = (at(acc / total), at((acc + len - 1.) / total));
            acc += len;
            CaptionWord { text: (*t).to_owned(), start: round3(a), end: round3(b.max(a + 0.01)) }
        })
        .collect()
}

/// The words of every cue in order: a cue's own words, or (a cue typed
/// without them) its text spread evenly over its time.
pub fn words_of(cues: &[CaptionCue]) -> Vec<CaptionWord> {
    let mut out = vec![];
    for c in cues {
        match c.words.as_ref().filter(|w| !w.is_empty()) {
            Some(words) => out.extend(words.iter().cloned()),
            None => {
                let tokens: Vec<&str> = c.text.split_whitespace().collect();
                let step = (c.end - c.start) / tokens.len().max(1) as f64;
                out.extend(tokens.iter().enumerate().map(|(i, t)| CaptionWord {
                    text: (*t).to_owned(),
                    start: c.start + i as f64 * step,
                    end: c.start + (i as f64 + 0.9) * step,
                }));
            }
        }
    }
    out
}

/// The spoken sentences the cues hold, to translate one by one: their words
/// split after a sentence's end (. ? ! … and their full-width forms) or at
/// a pause of 0.7 s or more.
pub fn sentences(cues: &[CaptionCue]) -> Vec<Vec<CaptionWord>> {
    let words = words_of(cues);
    let mut out: Vec<Vec<CaptionWord>> = vec![];
    let mut current: Vec<CaptionWord> = vec![];
    for (i, w) in words.iter().enumerate() {
        let ends = w.text.trim_end_matches(['"', '\'', ')', '”', '’', '»']).ends_with(['.', '?', '!', '…', '。', '？', '！']);
        let pause = words.get(i + 1).is_some_and(|n| n.start - w.end >= 0.7);
        current.push(w.clone());
        if ends || pause {
            out.push(std::mem::take(&mut current));
        }
    }
    if !current.is_empty() {
        out.push(current);
    }
    out
}

/// Cues of a translation, one per sentence of [`sentences`] (`lines[i]`
/// translates sentence i), each re-timed to the speech it translates
/// ([`retime`]); cut to delivery rules with [`deliver`].
pub fn translated(cues: &[CaptionCue], lines: &[String]) -> Result<Vec<CaptionCue>, String> {
    let source = sentences(cues);
    if source.len() != lines.len() {
        return Err(format!(
            "The captions hold {} sentences and {} translated lines came: pass one line per sentence, in order.",
            source.len(),
            lines.len()
        ));
    }
    Ok(source
        .iter()
        .zip(lines)
        .enumerate()
        .filter_map(|(i, (words, line))| {
            let timed = retime(words, line);
            let (first, last) = (timed.first()?, timed.last()?);
            Some(CaptionCue {
                id: format!("t{}", i + 1),
                start: first.start,
                end: last.end,
                text: join(&timed),
                words: Some(timed.clone()),
            })
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn w(text: &str, start: f64, end: f64) -> CaptionWord {
        CaptionWord { text: text.into(), start, end }
    }
    /// Words of `text` at a steady `rate` words a second from `at`.
    fn speech(text: &str, at: f64, rate: f64) -> Vec<CaptionWord> {
        text.split_whitespace()
            .enumerate()
            .map(|(i, t)| w(t, at + i as f64 / rate, at + (i as f64 + 0.85) / rate))
            .collect()
    }
    fn cue(words: Vec<CaptionWord>) -> CaptionCue {
        CaptionCue {
            id: "c".into(),
            start: words[0].start,
            end: words[words.len() - 1].end,
            text: join(&words),
            words: Some(words),
        }
    }

    #[test]
    fn long_cues_are_cut_by_phrase_into_two_lines_of_42() {
        // One 88-character generated cue and a second long one.
        let a = speech("So the first thing I want to tell you is that the mission went far better than any of us had planned for.", 0., 3.);
        let b = speech("We launched on time, the weather held, and by the second orbit everything on board was working as designed.", 9., 3.);
        let (out, report) = deliver(&[cue(a), cue(b)], &Rules::default());
        assert!(out.len() >= 4, "{out:#?}");
        for c in &out {
            let lines: Vec<&str> = c.text.lines().collect();
            assert!(lines.len() <= 2 && lines.iter().all(|l| l.chars().count() <= 42), "{}", c.text);
        }
        assert_eq!(report.longest_line <= 42, true);
        assert_eq!(report.over_lines, 0);
        // No cue runs across the pause between the two sentences.
        assert!(out.iter().all(|c| !(c.start < 8. && c.end > 9.)));
        // A cue break falls after the comma or before "and", not mid-phrase.
        let breaks: Vec<String> = out.iter().map(|c| c.text.replace('\n', " ")).collect();
        assert!(breaks.iter().any(|t| t.ends_with("held,") || t.ends_with("time,") || t.ends_with('.')), "{breaks:?}");
        // Times stay on the words: every word inside its cue.
        for c in &out {
            for word in c.words.as_ref().unwrap() {
                assert!(word.start >= c.start - 1e-9 && word.end <= c.end + 1e-9);
            }
        }
        // Cues never overlap; one held past its words keeps the gap.
        for p in out.windows(2) {
            let spoken = p[0].words.as_ref().unwrap().last().unwrap().end;
            assert!(p[1].start >= p[0].end - 1e-9, "{p:#?}");
            assert!(p[0].end <= spoken + 1e-3 || p[1].start - p[0].end >= 2. / 24. - 1e-3, "{p:#?}");
        }
    }

    #[test]
    fn reading_speed_extends_into_the_pause_and_is_reported_when_speech_is_faster() {
        // A fast talker (6 words a second) then a 2 s pause.
        let fast = speech("This is a really quick line said far faster than anyone could read it.", 0., 6.);
        let (out, report) = deliver(&[cue(fast)], &Rules { max_cps: 17., ..Rules::default() });
        // The last cue holds into the pause so it can be read.
        let last = out.last().unwrap();
        let spoken_end = last.words.as_ref().unwrap().last().unwrap().end;
        assert!(last.end > spoken_end + 0.2, "{last:#?}");
        assert!(report.max_cps > 0.);
        // Slow speech meets the rule everywhere.
        let slow = speech("A calm and slow sentence that anyone can read with ease.", 0., 2.);
        let (_, r) = deliver(&[cue(slow)], &Rules { max_cps: 17., ..Rules::default() });
        assert_eq!(r.over_cps, 0, "{r:?}");
    }

    #[test]
    fn fillers_stutters_and_cut_off_words_are_dropped_when_asked() {
        let words = vec![
            w("Um,", 0., 0.3), w("so", 0.4, 0.6), w("the", 0.7, 0.8), w("the", 0.85, 0.95), w("mo-", 1.0, 1.1),
            w("module", 1.2, 1.6), w("uh", 1.7, 1.9), w("docked.", 2.0, 2.4),
        ];
        let (out, report) = deliver(&[cue(words.clone())], &Rules { drop_fillers: true, ..Rules::default() });
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].text, "So the module docked.");
        assert_eq!(report.dropped, vec!["Um,", "the", "mo-", "uh"]);
        // Kept when not asked.
        let (kept, _) = deliver(&[cue(words)], &Rules::default());
        assert!(kept[0].text.replace('\n', " ").starts_with("Um, so the the"));
        assert!(is_hesitation("Ummm.") && is_hesitation("hmm") && !is_hesitation("umbrella") && !is_hesitation("the"));
    }

    /// w262: a phrase restart goes with the fillers; no cue or line ends on
    /// a word that leans on the next ("…Space Center. I / serve"), and a
    /// cue never runs into the next when the transcript's words overlap.
    #[test]
    fn restarts_go_breaks_never_dangle_and_cues_never_overlap() {
        let words = vec![w("So", 0., 0.2), w("it", 0.3, 0.4), w("was", 0.45, 0.6), w("it", 0.7, 0.8), w("was", 0.85, 1.0), w("pretty", 1.1, 1.4), w("neat.", 1.5, 1.9)];
        let (out, report) = deliver(&[cue(words)], &Rules { drop_fillers: true, ..Rules::default() });
        assert_eq!(out[0].text, "So it was pretty neat.");
        assert_eq!(report.dropped, vec!["it", "was"]);
        // A fast talker: one long sentence and the next opening on "I".
        let fast = speech("Currently living here in Houston, I am a research pilot here at the Johnson Space Center. I serve as an instructor for the astronaut corps, so I have been here for about five years.", 0., 3.5);
        let (out, _) = deliver(&[cue(fast)], &Rules::default());
        let leans = ["a", "an", "the", "i", "for", "at", "as", "so", "and"];
        for c in &out {
            for line in c.text.lines() {
                let last = line.split_whitespace().last().unwrap().trim_end_matches([',', '.']).to_lowercase();
                assert!(!leans.contains(&last.as_str()) || line.ends_with(['.', ',']), "{:#?}", out.iter().map(|c| &c.text).collect::<Vec<_>>());
            }
        }
        assert!(out.iter().any(|c| c.text.replace('\n', " ").ends_with("Johnson Space Center.")), "{:#?}", out.iter().map(|c| &c.text).collect::<Vec<_>>());
        // Overlapping word times: the first cue ends before the second starts.
        let a = vec![w("Think", 13.28, 13.5), w("of", 13.55, 13.6), w("space", 13.65, 14.0), w("as", 14.05, 14.1), w("empty.", 14.2, 15.0)];
        let b = vec![w("We", 14.88, 15.1), w("have", 15.15, 15.4), w("winds.", 15.5, 16.0)];
        let (out, _) = deliver(&[cue(a), cue(b)], &Rules::default());
        for p in out.windows(2) {
            assert!(p[0].end <= p[1].start + 1e-9, "{out:#?}");
        }
    }

    #[test]
    fn short_cues_hold_for_the_minimum_when_the_next_leaves_room() {
        let a = vec![w("Yes.", 0., 0.3)];
        let b = vec![w("Right.", 3., 3.3)];
        let (out, r) = deliver(&[cue(a), cue(b)], &Rules::default());
        assert_eq!(out.len(), 2);
        assert!((out[0].end - 5. / 6.).abs() < 1e-3, "{out:#?}");
        assert_eq!(r.short, 0);
    }

    #[test]
    fn lines_break_before_a_phrase_and_lean_to_the_bottom() {
        let words = speech("We went back to the launch pad because the weather turned bad", 0., 3.);
        let lines = lay_out(&words, 42, 2).unwrap();
        assert_eq!(lines.len(), 2);
        assert!(lines.iter().all(|l| l.chars().count() <= 42));
        assert!(lines[1].starts_with("because") || lines[1].starts_with("to") , "{lines:?}");
        // One line when it is short.
        assert_eq!(lay_out(&speech("Short one.", 0., 3.), 42, 2).unwrap().len(), 1);
        // Can't fit three lines of text in two.
        assert!(lay_out(&speech(&"word ".repeat(40), 0., 3.), 42, 2).is_none());
    }

    #[test]
    fn a_translation_follows_the_speech_it_translates() {
        // "I went home. (pause) Then I slept." in two sentences with a pause.
        let src = vec![w("I", 0., 0.2), w("went", 0.25, 0.5), w("home.", 0.55, 1.0), w("Then", 3.0, 3.3), w("I", 3.35, 3.45), w("slept.", 3.5, 4.0)];
        let es = retime(&src[..3], "Me fui a casa.");
        assert_eq!(es.len(), 4);
        assert!(es[0].start >= 0. - 1e-9 && es[3].end <= 1.0 + 1e-9);
        assert!(es.windows(2).all(|p| p[1].start >= p[0].start));
        let es2 = retime(&src[3..], "Luego dormí.");
        let all: Vec<CaptionWord> = es.into_iter().chain(es2).collect();
        let (out, _) = deliver(&[cue(all)], &Rules::default());
        // The pause keeps the sentences apart.
        assert_eq!(out.len(), 2, "{out:#?}");
        assert!(out[1].start >= 3.0 - 1e-9);
    }

    #[test]
    fn a_translation_is_cut_from_the_sentences_and_timed_to_their_speech() {
        let cues = vec![
            cue(speech("Welcome back to the show. Today we talk", 0., 3.)),
            cue(speech("about rivers and how they move", 4., 3.)),
        ];
        let parts = sentences(&cues);
        assert_eq!(parts.len(), 3, "{parts:?}");
        assert_eq!(join(&parts[0]), "Welcome back to the show.");
        let lines: Vec<String> = ["Bienvenidos de nuevo al programa.", "Hoy hablamos", "de los ríos y de cómo se mueven"].map(String::from).to_vec();
        let out = translated(&cues, &lines).unwrap();
        assert_eq!(out.len(), 3);
        // Each translated sentence spans the speech it translates.
        assert!((out[0].start - parts[0][0].start).abs() < 0.01 && (out[0].end - parts[0].last().unwrap().end).abs() < 0.1, "{:?}", out[0]);
        assert!((out[2].start - 4.).abs() < 0.01, "{:?}", out[2]);
        assert!(translated(&cues, &lines[..2]).is_err());
        let (delivered, report) = deliver(&out, &Rules::default());
        assert!(report.over_lines == 0 && delivered.iter().all(|c| c.start >= 0.));
    }
}
