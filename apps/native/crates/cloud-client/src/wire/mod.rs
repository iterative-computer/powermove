//! What the cloud's `/v2` routes say, as `packages/registry/src/wire` has it.
//! Every id, hash and time is checked as it is read.
pub mod avatar;
pub mod library;
pub mod billing;
pub mod people;
pub mod renders;
pub mod reviews;
pub mod sync;

use pm_ext_history::ObjectId;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::fmt;

/// A string held to a rule, so one from elsewhere can name a file, a ref or
/// part of an address.
macro_rules! checked {
    ($(#[$doc:meta])* $name:ident, $ok:expr) => {
        $(#[$doc])*
        #[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
        #[serde(transparent)]
        pub struct $name(String);
        impl $name {
            pub fn new(text: impl Into<String>) -> Option<Self> {
                let text = text.into();
                let ok: fn(&str) -> bool = $ok;
                ok(&text).then_some(Self(text))
            }
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }
        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
                Self::new(String::deserialize(d)?)
                    .ok_or_else(|| serde::de::Error::custom(concat!("not a ", stringify!($name))))
            }
        }
        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }
        impl fmt::Debug for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }
    };
}
impl Uuid {
    pub fn random() -> pm_ext_history::Result<Self> {
        let id = pm_ext_history::registry::new_id()?;
        Ok(Self(id.trim_start_matches("ext_").to_owned()))
    }
}
fn hex(text: &str) -> bool {
    text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}
fn uuid(text: &str) -> bool {
    text.len() == 36
        && text.bytes().enumerate().all(|(at, b)| match at {
            8 | 13 | 18 | 23 => b == b'-',
            _ => matches!(b, b'0'..=b'9' | b'a'..=b'f'),
        })
}
checked!(
    /// A workspace, a project, an invite, a Mac's key, an upload.
    Uuid,
    uuid
);
checked!(
    /// The SHA-256 of a file's bytes, in lowercase hex.
    Sha256,
    |text| text.len() == 64 && hex(text)
);
checked!(
    /// An extension in a library (`ext_<uuid>`).
    ExtensionCloudId,
    |text| text.strip_prefix("ext_").is_some_and(uuid)
);
checked!(
    /// An extension's own id: the name of its folder.
    ExtensionId,
    pm_ext_history::extension_id
);

/// The id of a git object: a commit, a tree or a file.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Sha1(pub ObjectId);
impl fmt::Display for Sha1 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}
impl fmt::Debug for Sha1 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}
impl From<ObjectId> for Sha1 {
    fn from(id: ObjectId) -> Self {
        Self(id)
    }
}
impl Serialize for Sha1 {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(&self.0)
    }
}
impl<'de> Deserialize<'de> for Sha1 {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let text = String::deserialize(d)?;
        if text.len() != 40 || !hex(&text) {
            return Err(serde::de::Error::custom("not a git object's id"));
        }
        ObjectId::from_hex(text.as_bytes())
            .map(Self)
            .map_err(serde::de::Error::custom)
    }
}

/// A moment, in milliseconds since 1970 (UTC).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Time(pub i64);
impl Time {
    /// `YYYY-MM-DDTHH:MM:SS[.fff]Z`.
    fn parse(text: &str) -> Option<Self> {
        let number = |range: std::ops::Range<usize>| -> Option<i64> {
            let digits = text.get(range)?;
            (digits.bytes().all(|b| b.is_ascii_digit())).then(|| digits.parse().ok())?
        };
        let marks = [(4, b'-'), (7, b'-'), (10, b'T'), (13, b':'), (16, b':')];
        if !text.ends_with('Z') || marks.iter().any(|(at, b)| text.as_bytes().get(*at) != Some(b)) {
            return None;
        }
        let (year, month, day) = (number(0..4)?, number(5..7)?, number(8..10)?);
        if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
            return None;
        }
        // Days since 1970 (proleptic Gregorian), counting years from March.
        let (y, m) = if month > 2 { (year, month - 3) } else { (year - 1, month + 9) };
        let days = 365 * y + y.div_euclid(4) - y.div_euclid(100) + y.div_euclid(400)
            + (153 * m + 2) / 5 + day - 1 - 719_468;
        let seconds = number(11..13)? * 3600 + number(14..16)? * 60 + number(17..19)?;
        let millis = match text.as_bytes().get(19)? {
            b'.' => number(20..23)?,
            _ => 0,
        };
        Some(Self((days * 86_400 + seconds) * 1000 + millis))
    }
    pub fn seconds(self) -> i64 {
        self.0.div_euclid(1000)
    }
}
/// As the cloud writes it, for what is kept on this Mac.
impl Serialize for Time {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let (day, ms) = (self.0.div_euclid(86_400_000) + 719_468, self.0.rem_euclid(86_400_000));
        // The other way round than `parse`.
        let of = day.rem_euclid(146_097);
        let years = (of - of / 1460 + of / 36_524 - of / 146_096) / 365;
        let rest = of - (365 * years + years / 4 - years / 100);
        let m = (5 * rest + 2) / 153;
        let (month, day_of) = (if m < 10 { m + 3 } else { m - 9 }, rest - (153 * m + 2) / 5 + 1);
        let year = years + day.div_euclid(146_097) * 400 + i64::from(month < 3);
        let (h, min, sec, ms) = (ms / 3_600_000, ms / 60_000 % 60, ms / 1000 % 60, ms % 1000);
        s.collect_str(&format_args!("{year:04}-{month:02}-{day_of:02}T{h:02}:{min:02}:{sec:02}.{ms:03}Z"))
    }
}
impl<'de> Deserialize<'de> for Time {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        Self::parse(&String::deserialize(d)?).ok_or_else(|| serde::de::Error::custom("not a time"))
    }
}

/// A name someone else typed: one line, without the characters that hide or
/// turn text around, and no longer than a line can show.
pub(crate) fn name<'de, D: Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    Ok(shown(&String::deserialize(d)?))
}
pub(crate) fn names<'de, D: Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    Ok(Option::<String>::deserialize(d)?.map(|text| shown(&text)))
}
/// `text` as [`name`] lets it through.
pub fn shown(text: &str) -> String {
    let hidden = |c: char| {
        c.is_control()
            || matches!(c, '\u{61c}' | '\u{200b}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{feff}')
    };
    let line: String = text.chars().filter(|c| !hidden(*c)).take(200).collect();
    line.trim().to_owned()
}
