//! `packages/registry/src/wire/reviews.ts`: a video sent to a client by a
//! link, and what they wrote on it. Only the app's side: the page has its own. What is
//! written again is what the app keeps to read offline.
use super::{Sha1, Sha256, Time, Uuid, avatar::{Avatar, Who}, shown};
use serde::{Deserialize, Deserializer, Serialize};

/// Frames in a second, as `num / den`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rate {
    pub num: u32,
    pub den: u32,
}
impl Rate {
    /// When frame `at` begins, in seconds of the video.
    pub fn seconds(self, at: u32) -> f64 {
        f64::from(at) * f64::from(self.den) / f64::from(self.num)
    }
}
/// Ticks of the composition.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Range {
    pub start: i64,
    pub end: i64,
}
/// The video's own measures.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Film {
    pub width: u32,
    pub height: u32,
    pub frame_rate: Rate,
    pub frames: u32,
    pub audio: bool,
}
/// A sheet of small frames, left to right and down: one for every `every`
/// frames from the first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Strip {
    pub every: u32,
    pub columns: u32,
    pub count: u32,
    pub width: u32,
    pub height: u32,
}
/// Lines drawn on the picture, each from point to point; a point is where it
/// is across and down, 0 to 1. A line of one point is a tap.
pub type Ink = Vec<Vec<[f64; 2]>>;

/// Whoever wrote on the page: the name they typed, which nobody checked.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Visitor {
    pub id: Uuid,
    #[serde(deserialize_with = "super::name")]
    pub name: String,
    pub face: String,
    pub colour: String,
}
impl Visitor {
    pub fn avatar(&self) -> Avatar {
        Avatar::Face { face: self.face.clone(), colour: self.colour.clone() }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Answer {
    Approved,
    /// They asked for changes.
    Changes,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Answered {
    pub by: Visitor,
    pub answer: Answer,
    pub at: Time,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum VideoState {
    /// A Mac draws or sends it.
    Making,
    Ready,
    /// Taken back, its notes with it.
    Withdrawn,
    /// Its bytes are gone; its notes and their pictures are not.
    Removed,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct VideoFile {
    pub sha256: Sha256,
    pub size: u64,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewVideo {
    pub id: Uuid,
    /// 1 for V1, in the order Send was pressed.
    pub number: u32,
    pub state: VideoState,
    #[serde(flatten)]
    pub film: Film,
    /// The version of the edit it was made from, which may be on the sender's
    /// Mac only.
    pub commit: Option<Sha1>,
    pub comp: String,
    pub range: Range,
    pub by: Option<Who>,
    pub at: Time,
    pub ready_at: Option<Time>,
    pub video: Option<VideoFile>,
    pub strip: Option<Strip>,
    /// Somebody at the link played it.
    pub played: bool,
    pub answers: Vec<Answered>,
    /// Notes on earlier videos that the client is shown as done since this
    /// one.
    pub done: Vec<Uuid>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ReviewState {
    On,
    /// Turned off, and can be turned on again.
    Off,
    /// Past its date.
    Ended,
    Suspended,
    /// The workspace's plan has no links any more.
    Lapsed,
}
/// What this account may do with a link.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum May {
    /// Send new videos, see to notes and change the link.
    Send,
    Read,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NoteCount {
    pub open: u32,
    pub all: u32,
}
/// A link made for one client and one composition.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Review {
    pub id: Uuid,
    pub workspace_id: Uuid,
    /// The project's own id. It says which links to show with a project and
    /// opens nothing.
    pub document_id: String,
    /// The shared project it belongs to; `None`: only its maker reads it.
    pub project_id: Option<Uuid>,
    pub comp: String,
    /// Who it is for, which only this side sees.
    #[serde(deserialize_with = "super::name")]
    pub client: String,
    /// What the page calls the video.
    #[serde(deserialize_with = "super::name")]
    pub title: String,
    pub state: ReviewState,
    /// `None` for those who only read it.
    pub url: Option<String>,
    pub password: bool,
    pub ends_at: Option<Time>,
    pub download: bool,
    /// New notes are taken.
    pub comments: bool,
    pub by: Option<Who>,
    pub created_at: Time,
    pub may: May,
    pub videos: Vec<ReviewVideo>,
    pub notes: NoteCount,
}
/// Paragraphs a stranger typed, without what hides or turns text around.
fn words<'de, D: Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    let text = String::deserialize(d)?;
    let lines: Vec<_> = text.lines().take(200).map(|line| line.chars().collect::<Vec<_>>()).collect();
    let line = |line: &Vec<char>| line.chunks(200).map(|part| part.iter().collect::<String>()).map(|part| {
        // `shown` trims: a space where a long line was cut stays.
        let (before, after) = (part.starts_with(' '), part.ends_with(' ') && part.len() > 1);
        format!("{}{}{}", if before { " " } else { "" }, shown(&part), if after { " " } else { "" })
    }).collect::<String>().trim().to_owned();
    Ok(lines.iter().map(line).collect::<Vec<_>>().join("\n").trim().to_owned())
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ReviewReply {
    pub id: Uuid,
    pub by: Visitor,
    #[serde(deserialize_with = "words")]
    pub text: String,
    pub at: Time,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum NoteState {
    Open,
    Done,
    Dismissed,
}
/// Who saw to a note, and in which version of the edit.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SeenTo {
    pub by: Option<Who>,
    pub at: Time,
    pub commit: Option<Sha1>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewNote {
    pub id: Uuid,
    pub video_id: Uuid,
    pub by: Visitor,
    /// The frame of the video it was written on, from 0; `None` is about the
    /// whole video.
    pub frame: Option<u32>,
    #[serde(deserialize_with = "words")]
    pub text: String,
    pub ink: Ink,
    pub at: Time,
    pub edited_at: Option<Time>,
    pub replies: Vec<ReviewReply>,
    pub state: NoteState,
    pub seen_to: Option<SeenTo>,
    /// Its frame is kept as a picture.
    pub still: bool,
}
/// A link as Workspace Settings lists it.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewRow {
    pub id: Uuid,
    #[serde(deserialize_with = "super::name")]
    pub client: String,
    #[serde(deserialize_with = "super::name")]
    pub title: String,
    #[serde(deserialize_with = "super::names")]
    pub project_name: Option<String>,
    pub by: Option<Who>,
    pub created_at: Time,
    pub sent_at: Option<Time>,
    pub state: ReviewState,
    pub videos: u32,
    pub bytes: u64,
    pub mine: bool,
}
/// What a notice of kind `review_round` says: a client wrote, and has stopped
/// for now.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Round {
    pub id: Uuid,
    pub document_id: String,
    #[serde(deserialize_with = "super::name")]
    pub client: String,
    #[serde(deserialize_with = "super::name")]
    pub title: String,
    pub video_id: Uuid,
    pub number: u32,
    pub notes: u32,
    pub answer: Option<Answer>,
}

/// Makes a link. The ids are this Mac's, so that asking again makes no
/// second.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NewReview {
    pub id: Uuid,
    pub document_id: String,
    pub project_id: Option<Uuid>,
    pub comp: String,
    pub client: String,
    pub title: String,
    pub password: Option<String>,
    /// `YYYY-MM-DDTHH:MM:SSZ`.
    pub ends_at: Option<String>,
    pub download: bool,
}
/// What to change of a link; `None` leaves it. The inner `None` of a password
/// or a date takes it off.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewChange {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub client: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub password: Option<Option<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ends_at: Option<Option<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub download: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub comments: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub on: Option<bool>,
}
/// Send was pressed.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NewVideo {
    pub id: Uuid,
    #[serde(flatten)]
    pub film: Film,
    pub commit: Option<Sha1>,
    pub comp: String,
    pub range: Range,
    /// Notes of the link that the client is shown as done with it.
    pub done: Vec<Uuid>,
}
/// Where a video is, for a while. It takes ranges.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileLink {
    pub url: String,
    pub expires_at: Time,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{from_value, json};

    #[test]
    fn a_strangers_words_keep_their_lines_and_nothing_hidden() {
        #[derive(Deserialize)]
        struct Said(#[serde(deserialize_with = "words")] String);
        let said = |text: &str| from_value::<Said>(json!(text)).unwrap().0;
        assert_eq!(said("  Bigger,\nplease\u{202e}.\u{0}  "), "Bigger,\nplease.");
        let long = "word ".repeat(300);
        assert_eq!(said(&long), long.trim());
    }
    #[test]
    fn a_time_is_written_as_it_was_read() {
        for time in ["1970-01-01T00:00:00.000Z", "2024-02-29T23:59:59.999Z", "2026-12-31T09:05:07.040Z", "2100-03-01T00:00:00.000Z"] {
            assert_eq!(json!(from_value::<Time>(json!(time)).unwrap()), json!(time));
        }
    }
    #[test]
    fn a_change_says_only_what_changes() {
        let change = ReviewChange { password: Some(None), on: Some(false), ..Default::default() };
        assert_eq!(json!(change), json!({ "password": null, "on": false }));
    }
    #[test]
    fn a_new_video_is_flat() {
        let film = Film { width: 1920, height: 1080, frame_rate: Rate { num: 25, den: 1 }, frames: 50, audio: true };
        let id = Uuid::new("7a37bb09-0bbb-404a-ae16-8883a046ebb5").unwrap();
        let sent = NewVideo { id, film, commit: None, comp: "C1".into(), range: Range { start: 0, end: 9 }, done: vec![] };
        assert_eq!(json!(sent)["frameRate"], json!({ "num": 25, "den": 1 }));
        assert_eq!(sent.film.frame_rate.seconds(50), 2.);
    }
}
