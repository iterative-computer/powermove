//! The interface's words, as a mod renames them (`pm.chrome.strings`): whole
//! words and phrases the app shows (menus, panel tabs, panel text, the
//! status bar) replaced as they are drawn, so an editor's people read their
//! own names ("Project" for "Composition", "Clip" for "Layer"). Display only:
//! commands, ids and the project keep their own.
use std::borrow::Cow;
use std::collections::BTreeMap;
use std::sync::RwLock;

static WORDS: RwLock<Vec<(String, String)>> = RwLock::new(Vec::new());
static REVISION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Replaces the renames (longest phrase first, so "New Composition" wins
/// over "Composition"). Answers whether anything changed.
pub fn set(map: &BTreeMap<String, String>) -> bool {
    let mut next: Vec<(String, String)> = map
        .iter()
        .filter(|(from, _)| !from.trim().is_empty())
        .map(|(a, b)| (a.clone(), b.clone()))
        .collect();
    next.sort_by(|a, b| b.0.len().cmp(&a.0.len()).then_with(|| a.0.cmp(&b.0)));
    let Ok(mut words) = WORDS.write() else { return false };
    if *words == next {
        return false;
    }
    *words = next;
    REVISION.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    true
}
/// Moves whenever the renames change (menus are built again).
pub fn revision() -> u64 {
    REVISION.load(std::sync::atomic::Ordering::Relaxed)
}
fn boundary(text: &str, at: usize) -> bool {
    text[..at].chars().next_back().is_none_or(|c| !c.is_alphanumeric())
}
fn boundary_after(text: &str, at: usize) -> bool {
    text[at..].chars().next().is_none_or(|c| !c.is_alphanumeric())
}
/// `text` with the renames applied at word boundaries, case as given (a
/// plural takes its own entry: "Layers" → "Clips"), in one pass: at each
/// place the longest phrase that starts there is replaced, and what a rename
/// writes is never renamed again ("Composition" → "Project" stays "Project"
/// though "Project" → "Media" is a rename too).
pub fn apply(text: &str) -> Cow<'_, str> {
    let Ok(words) = WORDS.read() else { return Cow::Borrowed(text) };
    if words.is_empty() || text.is_empty() || !words.iter().any(|(from, _)| text.contains(from.as_str())) {
        return Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    let mut changed = false;
    while at < text.len() {
        let rest = &text[at..];
        // `words` is longest first: the first that fits wins.
        let hit = boundary(text, at)
            .then(|| {
                words.iter().find(|(from, _)| {
                    rest.starts_with(from.as_str()) && boundary_after(text, at + from.len())
                })
            })
            .flatten();
        if let Some((from, to)) = hit {
            out.push_str(to);
            at += from.len();
            changed = true;
        } else {
            let ch = rest.chars().next().expect("not at the end");
            out.push(ch);
            at += ch.len_utf8();
        }
    }
    if changed { Cow::Owned(out) } else { Cow::Borrowed(text) }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn whole_words_and_phrases_are_renamed_longest_first() {
        let map: BTreeMap<String, String> = [
            ("Composition", "Project"),
            ("New Composition", "New Project"),
            ("Layer", "Clip"),
            ("layers", "clips"),
        ]
        .into_iter()
        .map(|(a, b)| (a.to_owned(), b.to_owned()))
        .collect();
        set(&map);
        assert_eq!(apply("New Composition…"), "New Project…");
        assert_eq!(apply("Composition Settings"), "Project Settings");
        assert_eq!(apply("Layer"), "Clip");
        assert_eq!(apply("Layered"), "Layered", "words only");
        assert_eq!(apply("11 layers · 0 keyframes"), "11 clips · 0 keyframes");
        assert!(matches!(apply("Viewer"), Cow::Borrowed(_)));
        // A rename's result is not renamed again.
        let chain: BTreeMap<String, String> = [("Composition", "Project"), ("Project", "Media")]
            .into_iter()
            .map(|(a, b)| (a.to_owned(), b.to_owned()))
            .collect();
        set(&chain);
        assert_eq!(apply("Composition and Project"), "Project and Media");
        set(&BTreeMap::new());
        assert_eq!(apply("Layer"), "Layer");
    }
}
