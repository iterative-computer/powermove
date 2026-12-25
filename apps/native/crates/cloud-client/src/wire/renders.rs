//! `packages/registry/src/wire/renders.ts`: asking someone in a project to
//! render a version of it.
use super::{
    ExtensionCloudId, ExtensionId, Sha1, Sha256, Time, Uuid,
    people::Role,
    sync::{Guests, Stamp, Who},
};
use pm_protocol::priority::{DeliveryOptions, ExportSettings};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

/// An extension on the asker's screen: a version of the workspace's or the
/// project's, or a release of the Store's.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged, rename_all_fields = "camelCase")]
pub enum Running {
    Version {
        id: ExtensionCloudId,
        extension_id: ExtensionId,
        tree: Sha1,
        /// As in [`super::sync::HeldExtension`].
        #[serde(default, skip_serializing)]
        guests: Guests,
        #[serde(default, skip_serializing)]
        blocked: bool,
    },
    Store {
        /// `store:<repo>`.
        id: String,
        extension_id: ExtensionId,
        release: Uuid,
        /// The asker changed their copy: the release may not draw what they
        /// saw.
        #[serde(default)]
        edited: bool,
    },
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RenderState {
    Asked,
    Accepted,
    Declined,
    Cancelled,
    Expired,
    Done,
    Failed,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RenderFailure {
    FilesMissing,
    FontsMissing,
    ExtensionMissing,
    ExtensionFailed,
    DiskFull,
    Stopped,
    #[serde(other)]
    Failed,
}
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Failure {
    pub reason: RenderFailure,
    /// The version's files that stood in the way.
    pub media: Vec<Sha256>,
}
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Video {
    pub sha256: Sha256,
    pub size: u64,
    /// `stored`, or `removed` from the cloud since.
    pub state: String,
}
/// Everything that decides the picture is locked in it.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RenderRequest {
    pub id: Uuid,
    pub project_id: Uuid,
    pub commit: Sha1,
    /// The composition's id.
    pub comp: String,
    #[serde(deserialize_with = "settings")]
    pub settings: ExportSettings,
    /// Nothing else is loaded to draw it.
    pub extensions: Vec<Running>,
    /// Who asks, and who is asked; `None` for someone this account isn't to
    /// know.
    pub from: Option<Who>,
    pub to: Option<Who>,
    pub state: RenderState,
    pub asked_at: Time,
    pub expires_at: Time,
    pub answered_at: Option<Time>,
    pub ended_at: Option<Time>,
    /// Files whoever said yes gives from their own drive.
    pub drive: Vec<Sha256>,
    /// While accepted: how much of it is drawn, in thousandths, as the other
    /// Mac last said.
    #[serde(default)]
    pub drawn: u32,
    pub failure: Option<Failure>,
    /// The finished video, a file of the project's.
    pub video: Option<Video>,
}
/// A file the version uses that isn't in the cloud.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct RenderFile {
    pub sha256: Sha256,
    pub size: u64,
    /// `drive`: with whoever pushed it; `removed` from the cloud.
    pub state: String,
    /// What the project calls it: of one's own, show what it is called on
    /// this Mac.
    #[serde(deserialize_with = "super::name")]
    pub name: String,
    pub by: Stamp,
    /// This account said that it stays on their drive.
    pub yours: bool,
}
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct RenderDetail {
    pub request: RenderRequest,
    pub absent: Vec<RenderFile>,
}
/// How long ago a person's app was last there, and no closer than that.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum LastSeen {
    Now,
    Day,
    Week,
}
/// Someone who could be asked.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct RenderPerson {
    pub user: Who,
    #[serde(rename = "as")]
    pub role: Role,
    /// `None`: longer than a week ago, or never.
    pub seen: Option<LastSeen>,
}
/// Who can be asked to render the newest version this account reads, last
/// seen first.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct RenderPeople {
    /// `None`: there is no version yet.
    pub commit: Option<Sha1>,
    pub people: Vec<RenderPerson>,
    /// Someone has a `drive` one when it is `by` them.
    pub absent: Vec<RenderFile>,
}

/// What is asked for.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct AskRender {
    /// Made by whoever asks, so that asking twice is asking once.
    pub id: Uuid,
    pub commit: Sha1,
    pub comp: String,
    /// The account id of someone else in the project.
    pub to: String,
    pub extensions: Vec<Running>,
    /// [`asked`].
    pub settings: Value,
}

/// Someone else's settings: whatever is this Mac's own business stays its.
fn settings<'de, D: Deserializer<'de>>(d: D) -> Result<ExportSettings, D::Error> {
    let mut settings = ExportSettings::deserialize(d)?;
    settings.delivery = DeliveryOptions {
        preview: false,
        sequence_name: None,
        compat: vec![],
        ..settings.delivery
    };
    Ok(settings)
}
/// `settings` as a request says them. `None` for an export that isn't one
/// video file.
pub fn asked(settings: &ExportSettings) -> Option<Value> {
    let video = !settings.format.is_image();
    let mut said = serde_json::to_value(settings).ok().filter(|_| video)?;
    let delivery = said.get_mut("delivery")?.as_object_mut()?;
    for own in ["preview", "sequenceName", "compat"] {
        delivery.remove(own);
    }
    delivery.retain(|_, value| !value.is_null());
    Some(said)
}
