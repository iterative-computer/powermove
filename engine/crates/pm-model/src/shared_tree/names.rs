//! File names from ids, which may hold anything, and places on this Mac.

use crate::hash::sha256_hex;
use crate::json::JsString;

/// The longest name written out; a longer id is cut and told apart by hash.
const MAX_NAME: usize = 160;

/// The file name of an id: the same id always gives the same name, and two ids
/// never give one, even on a disk that takes `La` and `lA` for the same.
///
/// `a`-`z`, `0`-`9`, `-` and `_` stand for themselves, a capital is `+` and
/// its small letter, and every other byte is `%` and two hex digits, so a name
/// has no `.`, no `/` and no accents. `node_modules`, a folder no history
/// keeps, starts with its `n` in hex. A file also holds its id, which is where
/// a reader takes it from.
pub fn encode(id: &JsString) -> String {
    let bytes = id.as_bytes();
    if bytes.is_empty() {
        return "%".to_owned();
    }
    if bytes == b"node_modules" {
        return "%6eode_modules".to_owned();
    }
    let mut out = String::with_capacity(bytes.len() + 4);
    for &b in bytes {
        if out.len() > MAX_NAME {
            out.push_str("%-");
            out.push_str(&sha256_hex(bytes));
            return out;
        }
        match b {
            b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' => out.push(b as char),
            b'A'..=b'Z' => {
                out.push('+');
                out.push(b.to_ascii_lowercase() as char);
            }
            _ => out.push_str(&format!("%{b:02x}")),
        }
    }
    out
}

/// Whether a string names a place on a computer, or holds such a name. A web
/// address with a folder called `users` is none.
pub fn is_machine_path(text: &JsString) -> bool {
    const ROOTS: [&str; 7] = [
        "/applications/",
        "/library/",
        "/opt/",
        "/system/",
        "/tmp/",
        "/var/",
        "~/",
    ];
    const ANYWHERE: [&str; 6] = [
        "/users/",
        "/home/",
        "/volumes/",
        "/private/",
        "\\users\\",
        "file:/",
    ];
    let bytes = text.as_bytes();
    // Every one holds a slash of some kind.
    if !bytes.contains(&b'/') && !bytes.contains(&b'\\') {
        return false;
    }
    let at = |i: usize, name: &str| {
        let end = bytes.len().min(i + name.len());
        bytes[i..end].eq_ignore_ascii_case(name.as_bytes())
    };
    ROOTS.iter().any(|root| at(0, root))
        || matches!(bytes, [drive, b':', b'\\', ..] if drive.is_ascii_alphabetic())
        || (0..bytes.len()).any(|i| {
            matches!(bytes[i], b'/' | b'\\' | b'f' | b'F')
                && ANYWHERE.iter().any(|name| at(i, name))
                && !in_web_address(&bytes[..i])
        })
}

/// Whether `before` ends inside an `http` or `https` address.
fn in_web_address(before: &[u8]) -> bool {
    let start = before
        .iter()
        .rposition(|b| matches!(b, b' ' | b'"' | b'\'' | b'(' | b'\n' | b','))
        .map_or(0, |i| i + 1);
    let word = &before[start..];
    word.starts_with(b"http://") || word.starts_with(b"https://")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_is_safe_and_belongs_to_one_id() {
        let long = "x".repeat(400);
        let longer = format!("{long}y");
        let ids = [
            "", ".", "..", "%", "+", "a", "A", "+a", "a/b", "a%2fb", ".git", "con.", "é",
            "e\u{301}", "La", "lA", "LA", "la", "C:\\x", "\0", &long, &longer, "%-",
        ];
        let mut seen = std::collections::HashSet::new();
        for id in ids {
            let name = encode(&JsString::from(id));
            assert!(!name.is_empty() && name.len() < 240, "{name}");
            assert!(
                name.bytes()
                    .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'+' | b'%')),
                "{name}"
            );
            assert!(seen.insert(name.to_lowercase()), "{id} gave {name} again");
        }
        assert_eq!(encode(&JsString::from("Cnwo0m7d")), "+cnwo0m7d");
        assert_eq!(encode(&JsString::from("node_modules")), "%6eode_modules");
    }

    #[test]
    fn a_place_on_a_mac_is_recognized_wherever_it_is_in_the_string() {
        for text in [
            "/Users/ada/a.mov",
            "file:///Users/ada/a.mov",
            "file://localhost/x",
            "url(\"/users/ada/a.png\")",
            "~/Movies/a.mov",
            "/Volumes/Footage/a.mov",
            "/private/var/folders/x",
            "{\"p\":\"/home/ada\"}",
            "C:\\Users\\ada",
            "see https://a.b/c /Users/ada",
        ] {
            assert!(is_machine_path(&JsString::from(text)), "{text}");
        }
        for text in [
            "",
            "/",
            "a/b",
            "//comment",
            "1/2",
            "image/png",
            "https://a.b/users/ada/a.png",
            "\\n",
        ] {
            assert!(!is_machine_path(&JsString::from(text)), "{text}");
        }
    }
}
