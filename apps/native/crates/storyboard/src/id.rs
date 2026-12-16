//! Ids of elements, comment threads and messages: eight ASCII letters or
//! digits (`a1B2c3D4`), like a project's, unique in their storyboard.
use std::fmt;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};

use serde::de::{self, Deserializer, Visitor};
use serde::{Deserialize, Serialize, Serializer};

const DIGITS: &[u8; 62] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";

/// An id: eight ASCII letters or digits. It is `Copy`, so selections and
/// indexes hold ids by value.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Id([u8; 8]);

impl Id {
    /// The id `text` names, when it has the shape of one.
    pub fn parse(text: &str) -> Option<Id> {
        let bytes: [u8; 8] = text.as_bytes().try_into().ok()?;
        bytes
            .iter()
            .all(u8::is_ascii_alphanumeric)
            .then_some(Id(bytes))
    }

    /// A random id. A document hands out unused ones with
    /// [`Document::fresh_id`](crate::Document::fresh_id).
    pub fn random() -> Id {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        static SEED: OnceLock<u64> = OnceLock::new();
        let seed = *SEED.get_or_init(|| {
            use std::hash::{BuildHasher, Hasher};
            let mut h = std::collections::hash_map::RandomState::new().build_hasher();
            h.write_u128(
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_nanos())
                    .unwrap_or_default(),
            );
            h.finish()
        });
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        // splitmix64 of seed + n: distinct per call, unpredictable across runs.
        let mut z = seed.wrapping_add(n.wrapping_mul(0x9E37_79B9_7F4A_7C15));
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^= z >> 31;
        let mut bytes = [0; 8];
        for byte in &mut bytes {
            *byte = DIGITS[(z % 62) as usize];
            z /= 62;
        }
        Id(bytes)
    }

    pub fn as_str(&self) -> &str {
        // Always ASCII letters and digits.
        std::str::from_utf8(&self.0).unwrap_or_default()
    }
}

impl fmt::Display for Id {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl fmt::Debug for Id {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Id({})", self.as_str())
    }
}

impl std::str::FromStr for Id {
    type Err = String;

    fn from_str(text: &str) -> Result<Id, String> {
        Id::parse(text).ok_or_else(|| not_an_id(text))
    }
}

pub(crate) fn not_an_id(text: &str) -> String {
    format!("“{text}” is not an id: ids are eight letters or digits")
}

impl Serialize for Id {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for Id {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Id, D::Error> {
        struct IdVisitor;
        impl Visitor<'_> for IdVisitor {
            type Value = Id;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("an id (eight letters or digits)")
            }

            fn visit_str<E: de::Error>(self, text: &str) -> Result<Id, E> {
                Id::parse(text).ok_or_else(|| E::custom(not_an_id(text)))
            }
        }
        deserializer.deserialize_str(IdVisitor)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_id_is_eight_letters_or_digits() {
        assert_eq!(Id::parse("a1B2c3D4").unwrap().as_str(), "a1B2c3D4");
        for bad in ["", "a1B2c3D", "a1B2c3D4e", "a1B2c3D_", "a1B2c3Dé"] {
            assert!(Id::parse(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn random_ids_have_the_shape_and_differ() {
        let ids: std::collections::HashSet<Id> = (0..10_000).map(|_| Id::random()).collect();
        assert_eq!(ids.len(), 10_000);
        assert!(ids.iter().all(|id| Id::parse(id.as_str()) == Some(*id)));
    }

    #[test]
    fn an_id_is_a_json_string() {
        let id = Id::parse("Sb4k9QzX").unwrap();
        assert_eq!(serde_json::to_string(&id).unwrap(), "\"Sb4k9QzX\"");
        assert_eq!(serde_json::from_str::<Id>("\"Sb4k9QzX\"").unwrap(), id);
        let error = serde_json::from_str::<Id>("\"nope\"")
            .unwrap_err()
            .to_string();
        assert!(error.contains("“nope” is not an id"), "{error}");
    }
}
