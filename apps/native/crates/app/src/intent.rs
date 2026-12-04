//! What the edit means to play (w261): the one definition every check of an
//! edit grades against. Review's listening, the export's read-back and the
//! edit transcript each used to guess intent from where a cut's edges
//! landed (a word's share of its transcript time, or its middle), so a cut
//! that took "you know" with its edge on the quiet inside "you" left "you"
//! meant and flagged "missing:you", and a cut that took a kept "I" with its
//! filler graded the join clean because "I"'s middle was gone too.
//!
//! Intent comes from the cut records instead. Each recorded cut names the
//! words it removes: those transcript words (matched by their letters to
//! the instances nearest the cut's media span) are removed, wherever its
//! edges sit. A word inside a recorded cut's span that the cut doesn't name
//! is owed: the edit means to keep it, so a check that doesn't hear it has
//! found a word lost at the join. Only audible layers play words.
use pm_transcribe::{perception as p, pipeline::Word};
use serde_json::Value;
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::PathBuf,
    sync::Arc,
};

/// A named word this far outside its cut's span (seconds) is still that
/// cut's (the gate moves edges onto quiet, past a word's transcript time).
const NEAR_SPAN: f64 = 0.25;

/// Whether `layer` plays sound in the mix: on, not muted, its sound not
/// turned off or down to nothing. A muted overlay's words are never
/// dialogue.
pub fn audible(layer: &Value) -> bool {
    let d = &layer["d"];
    if layer["on"] == false || layer["enabled"] == false || layer["hidden"] == true {
        return false;
    }
    if d["audioMuted"] == true || d["muted"] == true {
        return false;
    }
    // As the mixer plays it: a picture's own sound only when it carries it.
    if layer["type"] == "video" && d["embeddedAudio"] != true {
        return false;
    }
    let gain = if layer["type"] == "audio" { &d["gain"] } else { &d["audioGain"] };
    let loudest = match gain {
        Value::Number(n) => n.as_f64(),
        Value::Object(o) => {
            let keys: Vec<f64> = o.get("kf").and_then(Value::as_array).into_iter().flatten().filter_map(|k| k["v"].as_f64()).collect();
            if keys.is_empty() { o.get("v").and_then(Value::as_f64) } else { keys.into_iter().reduce(f64::max) }
        }
        _ => None,
    };
    loudest.is_none_or(|g| g > 1e-3)
}

/// A word of a media's reading, by identity: its media and its start
/// (milliseconds, source seconds).
pub type WordId = (PathBuf, i64);
pub fn id_of(path: &std::path::Path, w: &Word) -> WordId {
    (path.to_path_buf(), (w.start * 1000.).round() as i64)
}

/// One recorded cut's intent.
#[derive(Clone, Debug)]
pub struct CutIntent {
    pub id: String,
    pub path: PathBuf,
    /// Where its join plays now (composition seconds).
    pub time: f64,
    /// The media span it leaves out (source seconds).
    pub source: (f64, f64),
    /// The words it removes, in order.
    pub removes: Vec<Word>,
    /// The words inside its span it doesn't name: the edit keeps them.
    pub owed: Vec<Word>,
}
/// The edit's intent: every recorded cut's, and the words they remove.
#[derive(Clone, Debug, Default)]
pub struct Intent {
    pub cuts: Vec<CutIntent>,
    pub removed: HashSet<WordId>,
}
impl Intent {
    pub fn removes(&self, path: &std::path::Path, w: &Word) -> bool {
        self.removed.contains(&id_of(path, w))
    }
    /// The recorded cut whose join plays at `at` (composition seconds,
    /// within half a frame of `frame`) on `path`.
    pub fn at(&self, path: &std::path::Path, at: f64, frame: f64) -> Option<&CutIntent> {
        self.cuts.iter().find(|c| c.path == path && (c.time - at).abs() <= frame / 2. + 1e-3)
    }
}

/// The words a cut record names, by their spoken letters.
fn named(words: &str) -> Vec<String> {
    words.split(|c: char| c.is_whitespace() || c == ',').map(p::token).filter(|t| !t.is_empty()).collect()
}

/// Every recorded cut of `comp` (its layers' cut records) set against its
/// media's reading (`words`, by media path; `originals` maps a media id to
/// its path).
pub fn of(comp: &Value, originals: &BTreeMap<String, PathBuf>, words: &HashMap<PathBuf, Arc<crate::dialogue::Reading>>) -> Intent {
    let mut out = Intent::default();
    let audible_layers: HashSet<&str> = comp["layers"].as_array().into_iter().flatten().filter(|l| audible(l)).filter_map(|l| l["id"].as_str()).collect();
    for r in pm_mcp::cut_review::list(comp) {
        if r["layerId"].as_str().is_none_or(|l| !audible_layers.contains(l)) && !audible_partner(comp, &r) {
            continue;
        }
        let Some(path) = r["mediaId"].as_str().and_then(|m| originals.get(m)) else { continue };
        let Some(reading) = words.get(path) else { continue };
        let (Some(s0), Some(s1)) = (r["source"][0].as_f64(), r["source"][1].as_f64()) else { continue };
        let spoken: Vec<&Word> = reading.words.iter().filter(|w| p::spoken(w)).collect();
        let mid = |w: &Word| (w.start + w.end) / 2.;
        let inside = |w: &Word| mid(w) > s0 && mid(w) < s1;
        let mut tokens = named(r["words"].as_str().unwrap_or(""));
        if tokens.is_empty() {
            // A cut by time with no words named means what it took.
            tokens = spoken.iter().filter(|w| inside(w)).map(|w| p::token(&w.text)).collect();
        }
        let mut owed_count: HashMap<String, usize> = HashMap::new();
        for t in &tokens {
            *owed_count.entry(t.clone()).or_default() += 1;
        }
        // The instances nearest the span first: inside it, then by how much
        // of the word it overlaps, then by distance.
        let overlap = |w: &Word| w.end.min(s1) - w.start.max(s0);
        let mut candidates: Vec<&Word> = spoken
            .iter()
            .copied()
            .filter(|w| w.end > s0 - NEAR_SPAN && w.start < s1 + NEAR_SPAN && owed_count.contains_key(&p::token(&w.text)))
            .collect();
        candidates.sort_by(|a, b| inside(b).cmp(&inside(a)).then(overlap(b).total_cmp(&overlap(a))));
        let mut removes: Vec<Word> = vec![];
        for w in candidates {
            let k = owed_count.get_mut(&p::token(&w.text)).expect("candidate token");
            if *k > 0 {
                *k -= 1;
                removes.push(w.clone());
            }
        }
        removes.sort_by(|a, b| a.start.total_cmp(&b.start));
        let owed: Vec<Word> = spoken
            .iter()
            .filter(|w| inside(w) && !removes.iter().any(|x| x.start == w.start) && !p::is_filler(&p::token(&w.text)))
            .map(|w| (*w).clone())
            .collect();
        for w in &removes {
            out.removed.insert(id_of(path, w));
        }
        out.cuts.push(CutIntent {
            id: r["id"].as_str().unwrap_or_default().to_owned(),
            path: path.clone(),
            time: r["time"].as_f64().unwrap_or(0.),
            source: (s0, s1),
            removes,
            owed,
        });
    }
    out
}
/// A cut listed on a muted picture whose linked sound plays (the list shows
/// the video's copy of a linked pair's record).
fn audible_partner(comp: &Value, r: &Value) -> bool {
    let id = r["id"].as_str();
    comp["layers"].as_array().into_iter().flatten().any(|l| {
        audible(l) && l["cuts"].as_array().is_some_and(|cs| cs.iter().any(|c| c["id"].as_str() == id))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    fn word(text: &str, start: f64, end: f64) -> Word {
        Word { text: text.into(), start, end, confidence: None }
    }
    fn reading(words: &[(&str, f64, f64)]) -> Arc<crate::dialogue::Reading> {
        Arc::new(crate::dialogue::Reading { words: words.iter().map(|(t, a, b)| word(t, *a, *b)).collect(), recovered: vec![], value: json!({}) })
    }
    /// A clip of media `m` cut once: the piece before plays source 0–`a`,
    /// the piece after from `b`, with a cut record naming `named`.
    fn comp(a: f64, b: f64, named: &str, muted: bool) -> Value {
        json!({"layers": [
            {"id": "one", "type": "video", "from": 0, "dur": a, "d": {"asset": "m", "trim": 0, "speed": 1, "embeddedAudio": true, "audioMuted": muted}},
            {"id": "two", "type": "video", "from": a, "dur": 5, "d": {"asset": "m", "trim": b, "speed": 1, "embeddedAudio": true, "audioMuted": muted},
             "cuts": [{"id": "cut1", "kind": "filler", "reason": "x", "words": named, "edge": "in", "source": [a, b]}]}
        ]})
    }
    fn originals() -> BTreeMap<String, PathBuf> {
        BTreeMap::from([("m".to_owned(), PathBuf::from("/m.mov"))])
    }
    #[test]
    fn a_named_word_whose_edge_sits_inside_it_is_removed_and_an_unnamed_one_cut_is_owed() {
        // "I you know flew": the cut names "you know"; its out edge sits on
        // the quiet inside "you" (1.0–1.3, edge 1.05), and it took "I" too.
        let words = HashMap::from([(PathBuf::from("/m.mov"), reading(&[("the", 0.2, 0.4), ("earth.", 0.45, 0.8), ("I", 0.85, 0.95), ("you", 1.0, 1.3), ("know,", 1.3, 1.6), ("flew", 1.7, 2.0)]))]);
        let c = comp(0.82, 1.62, "you know", false);
        let i = of(&c, &originals(), &words);
        assert_eq!(i.cuts.len(), 1);
        let texts: Vec<&str> = i.cuts[0].removes.iter().map(|w| w.text.as_str()).collect();
        assert_eq!(texts, ["you", "know,"]);
        assert_eq!(i.cuts[0].owed.iter().map(|w| w.text.as_str()).collect::<Vec<_>>(), ["I"]);
        let near_edge = comp(1.05, 1.62, "you know", false);
        let i = of(&near_edge, &originals(), &words);
        assert!(i.removes(Path::new("/m.mov"), &word("you", 1.0, 1.3)), "{i:?}");
        assert!(i.cuts[0].owed.is_empty(), "{i:?}");
        // A muted clip plays no words: nothing to grade.
        assert!(of(&comp(1.05, 1.62, "you know", true), &originals(), &words).cuts.is_empty());
    }
    #[test]
    fn a_repeated_word_named_once_removes_the_instance_in_the_span() {
        let words = HashMap::from([(PathBuf::from("/m.mov"), reading(&[("go", 1.0, 1.2), ("go", 1.3, 1.5), ("home.", 1.6, 2.0)]))]);
        let i = of(&comp(1.25, 1.55, "go", false), &originals(), &words);
        assert_eq!(i.cuts[0].removes.iter().map(|w| w.start).collect::<Vec<_>>(), [1.3]);
        // A cut by time naming nothing means what it took.
        let i = of(&comp(1.25, 1.55, "", false), &originals(), &words);
        assert_eq!(i.cuts[0].removes.iter().map(|w| w.start).collect::<Vec<_>>(), [1.3]);
    }
    use std::path::Path;
    #[test]
    fn muted_or_silent_layers_are_not_audible() {
        assert!(audible(&json!({"type": "video", "d": {"embeddedAudio": true}})));
        assert!(!audible(&json!({"type": "video", "d": {}})));
        assert!(!audible(&json!({"type": "video", "d": {"embeddedAudio": true, "audioMuted": true}})));
        assert!(!audible(&json!({"type": "audio", "d": {"gain": 0}})));
        assert!(audible(&json!({"type": "audio", "d": {"gain": {"v": 0, "kf": [{"t": 0, "v": 0}, {"t": 1, "v": 1}]}}})));
        assert!(!audible(&json!({"type": "video", "on": false, "d": {"embeddedAudio": true}})));
    }
}
