//! The one picture an account has: `wire/avatar.ts`.
use super::Uuid;
use serde::{Deserialize, Deserializer, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Avatar {
    /// A drawn face, by its name and its colour's.
    Face { face: String, colour: String },
    /// A photo of the person's own, at `/v2/photos/<photo>`.
    Photo { photo: Uuid },
}
/// `None` for an account that is gone, for a server from before there were
/// any, and for a kind only a newer app knows.
pub(super) fn known<'de, D: Deserializer<'de>>(from: D) -> Result<Option<Avatar>, D::Error> {
    Ok(Avatar::deserialize(serde_json::Value::deserialize(from)?).ok())
}
/// Somebody, by their account's id.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Who {
    pub id: String,
    #[serde(deserialize_with = "super::name")]
    pub name: String,
    #[serde(default, deserialize_with = "known")]
    pub avatar: Option<Avatar>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_face_a_photo_and_what_a_newer_server_says_are_read() {
        let of = |avatar| serde_json::from_value::<Who>(json!({ "id": "a", "name": "ana", "avatar": avatar })).unwrap().avatar;
        let face = Avatar::Face { face: "dizzy".into(), colour: "blue".into() };
        assert_eq!(of(json!({ "face": "dizzy", "colour": "blue" })), Some(face));
        let photo = "7a37bb09-0bbb-404a-ae16-8883a046ebb5";
        assert_eq!(of(json!({ "photo": photo })), Some(Avatar::Photo { photo: Uuid::new(photo).unwrap() }));
        assert_eq!((of(json!({ "film": 3 })), of(json!(null))), (None, None));
        assert_eq!(serde_json::from_value::<Who>(json!({ "id": "a", "name": "ana" })).unwrap().avatar, None);
    }
}
