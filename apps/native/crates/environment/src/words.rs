//! What a sentence written for the Mac says on another system.
//!
//! Every sentence is written once, as the Mac has it. [`here!`] gives a fixed
//! one in the words of the system the app is built for, [`local`] one that is
//! only known while the app runs, and [`HERE`] and [`COMPUTER`] go into a
//! `format!`. On a Mac all of them leave every word as it is.

/// The computer the app runs on, within a sentence.
pub const HERE: &str = if MAC { "this Mac" } else { "this computer" };
/// What such a thing is called: `their {COMPUTER}`, `This {COMPUTER}`.
pub const COMPUTER: &str = if MAC { "Mac" } else { "computer" };
/// Where secrets are kept: `in your {KEYRING}`.
pub const KEYRING: &str = if MAC { "Keychain" } else { "password keyring" };

const MAC: bool = cfg!(target_os = "macos");

/// A longer one stands before what it begins with, and one that begins earlier
/// in a sentence has what it cuts through with it. Never "a Mac" alone: that
/// may be what another computer is, or what something needs.
const WORDS: [(&str, &str); 40] = [
    ("with Touch ID or this Mac’s password", "with your password"),
    ("with Touch ID or your Mac’s password", "with your password"),
    ("with Touch ID or their Mac’s password", "with their password"),
    ("with Touch ID or its password", "with their password"),
    ("Touch ID or this Mac’s password", "your password"),
    ("Touch ID or your Mac’s password", "your password"),
    ("Touch ID or their Mac’s password", "their password"),
    ("Touch ID or its password", "their password"),
    ("with Touch ID", "with their password"),
    ("this Mac", "this computer"),
    (THIS, "This Computer"),
    ("Your Mac", "Your Computer"),
    ("your Mac", "your computer"),
    // What somebody else has may be either.
    ("their Macs", "their computers"),
    ("their Mac", "their computer"),
    ("Their Mac", "Their computer"),
    ("people’s Macs", "people’s computers"),
    ("Every Mac", "Every computer"),
    ("every Mac", "every computer"),
    ("all Macs", "all computers"),
    ("other Macs", "other computers"),
    ("another Mac", "another computer"),
    ("the Mac of", "the computer of"),
    ("whose Mac", "whose computer"),
    ("Whose Mac", "Whose computer"),
    ("in Keychain Access", "in Keyring Access"),
    ("in Keychain access", "in keyring access"),
    ("Keychain Access", "Keyring Access"),
    ("Keychain access", "Keyring access"),
    ("in Keychain", "in your password keyring"),
    ("Keychain", "password keyring"),
    ("Show in Finder", "Show in Folder"),
    ("in Finder", "in your file manager"),
    ("in System Settings", "in your system’s settings"),
    // In what an agent reads.
    ("macOS menu bar", "Menu bar"),
    ("Native macOS dialogs", "Native dialogs"),
    ("items macOS draws", "items the app draws"),
    ("macOS keychain", "password keyring"),
    ("(⌘K)", "(Ctrl+K)"),
    ("Command-Tab", "Alt-Tab"),
];
/// One of these is in every one of them.
const SIGNS: [&str; 8] = ["Mac", "macOS", "Keychain", "Touch ID", "Finder", "System Settings", "⌘K", "Command-Tab"];
const THIS: &str = "This Mac";

/// Whether `part` stands in `text` at `at`.
const fn stands(text: &[u8], at: usize, part: &[u8]) -> bool {
    if at + part.len() > text.len() {
        return false;
    }
    let mut n = 0;
    while n < part.len() {
        if text[at + n] != part[n] {
            return false;
        }
        n += 1;
    }
    true
}
/// What goes to `at`, and how much of `text` it stands for.
const fn next(text: &[u8], at: usize) -> Option<(&'static str, usize)> {
    let mut n = 0;
    while n < WORDS.len() {
        let (mac, here) = WORDS[n];
        let after = at + mac.len();
        // Not the beginning of another word, as of a MacBook.
        if stands(text, at, mac.as_bytes()) && !(after < text.len() && text[after].is_ascii_alphabetic()) {
            // A title has every word large; a sentence only begins with it.
            let begins = stands(mac.as_bytes(), 0, THIS.as_bytes()) && begins(text, at) && goes_on(text, after);
            return Some((if begins { "This computer" } else { here }, mac.len()));
        }
        n += 1;
    }
    None
}
const fn begins(text: &[u8], at: usize) -> bool {
    at == 0
        || text[at - 1] == b'\n'
        || at > 1 && text[at - 1] == b' ' && matches!(text[at - 2], b'.' | b':' | b'?' | b'!' | b'*')
}
/// Whether a small word follows.
const fn goes_on(text: &[u8], mut at: usize) -> bool {
    if stands(text, at, "’s".as_bytes()) {
        at += "’s".len();
    } else if stands(text, at, b"'s") {
        at += 2;
    }
    while at < text.len() && text[at] == b' ' {
        at += 1;
    }
    at < text.len() && text[at].is_ascii_lowercase()
}

/// A sentence or a title written for the Mac, as another system has it. Or a
/// whole document of them.
pub fn local(words: &str) -> std::borrow::Cow<'_, str> {
    let says = |text: &str| SIGNS.iter().any(|sign| text.contains(sign));
    if MAC || !says(words) {
        return words.into();
    }
    let mut out = String::with_capacity(words.len() + 16);
    for line in words.split_inclusive('\n') {
        let (text, mut at, mut kept) = (line.as_bytes(), 0, 0);
        let end = if says(line) { text.len() } else { 0 };
        while at < end {
            if let Some((here, long)) = next(text, at) {
                out += &line[kept..at];
                out += here;
                at += long;
                kept = at;
            } else {
                at += 1;
            }
        }
        out += &line[kept..];
    }
    out.into()
}

#[doc(hidden)]
pub const fn length(words: &str) -> usize {
    let text = words.as_bytes();
    if MAC {
        return text.len();
    }
    let (mut at, mut long) = (0, 0);
    while at < text.len() {
        match next(text, at) {
            Some((here, of)) => (at, long) = (at + of, long + here.len()),
            None => (at, long) = (at + 1, long + 1),
        }
    }
    long
}
#[doc(hidden)]
pub const fn written<const N: usize>(words: &str) -> [u8; N] {
    let (text, mut out) = (words.as_bytes(), [0; N]);
    let (mut at, mut to) = (0, 0);
    while at < text.len() {
        match if MAC { None } else { next(text, at) } {
            Some((here, of)) => {
                let mut n = 0;
                while n < here.len() {
                    out[to + n] = here.as_bytes()[n];
                    n += 1;
                }
                (at, to) = (at + of, to + here.len());
            }
            None => {
                out[to] = text[at];
                (at, to) = (at + 1, to + 1);
            }
        }
    }
    out
}

/// A fixed sentence written for the Mac, in the words of the system this is
/// built for. With two, the second is the other systems'.
#[macro_export]
macro_rules! here {
    ($words:expr $(,)?) => {{
        const WORDS: &str = $words;
        const LONG: usize = $crate::words::length(WORDS);
        const HERE: &str = match ::core::str::from_utf8(&$crate::words::written::<LONG>(WORDS)) {
            Ok(words) => words,
            Err(_) => panic!("not text"),
        };
        HERE
    }};
    ($mac:expr, $other:expr $(,)?) => {
        if cfg!(target_os = "macos") { $mac } else { $other }
    };
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_sentence_for_the_mac_says_what_this_computer_has() {
        macro_rules! same {
            ($($mac:literal => $other:literal),* $(,)?) => {$(
                let expected = if MAC { $mac } else { $other };
                assert_eq!(here!($mac), expected);
                assert_eq!(local($mac), expected);
            )*};
        }
        same! {
            "This Mac" => "This Computer",
            "Use This Mac’s Version" => "Use This Computer’s Version",
            "This Mac can’t do it. This Mac’s disk is full." => "This computer can’t do it. This computer’s disk is full.",
            "Keep This Mac’s" => "Keep This Computer’s",
            "It stays on this Mac" => "It stays on this computer",
            "This needs Touch ID or your Mac’s password." => "This needs your password.",
            "Approve it with Touch ID or its password." => "Approve it with their password.",
            "Do it with Touch ID or their Mac’s password." => "Do it with their password.",
            "Their Mac couldn’t. Robin’s Mac could." => "Their computer couldn’t. Robin’s Mac could.",
            "Saved in your Keychain. Keychain access" => "Saved in your password keyring. Keyring access",
            "Show in Finder" => "Show in Folder",
            "Saved.\n/** This Mac's versions, in the palette (⌘K). */\n" => "Saved.\n/** This computer's versions, in the palette (Ctrl+K). */\n",
            "on this MacBook" => "on this MacBook",
            "ProRes is made on a Mac only" => "ProRes is made on a Mac only",
            "Nothing of it — “…”" => "Nothing of it — “…”",
            "" => "",
        }
        assert_eq!(format!("on {HERE}, their {COMPUTER}, {KEYRING}"), local("on this Mac, their Mac, Keychain"));
    }
    /// "with Touch ID" would leave "or its password" of "Touch ID or its
    /// password" standing.
    #[test]
    fn no_words_cut_through_longer_ones() {
        let whole = |text: &str, at: usize| !text[at..].starts_with(|c: char| c.is_alphanumeric());
        for (n, (early, _)) in WORDS.iter().enumerate() {
            for (at, _) in early.match_indices(' ') {
                let cut = &early[at + 1..];
                for (long, _) in WORDS.iter().filter(|(long, _)| long.len() > cut.len() && long.starts_with(cut) && whole(long, cut.len())) {
                    let both = format!("{} {long}", &early[..at]);
                    assert!(WORDS[..n].iter().any(|(words, _)| *words == both), "{both:?} has to stand before {early:?}");
                }
            }
        }
    }
}
