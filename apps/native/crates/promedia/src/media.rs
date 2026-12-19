//! Proxy/optimized relationships are separate from immutable original identity.
use crate::storage::invalid;
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, io, path::PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rational {
    pub numerator: u32,
    pub denominator: u32,
}
impl Rational {
    pub fn valid(self) -> bool {
        self.numerator != 0 && self.denominator != 0
    }
    pub fn equivalent(self, other: Self) -> bool {
        self.valid()
            && other.valid()
            && u64::from(self.numerator) * u64::from(other.denominator)
                == u64::from(other.numerator) * u64::from(self.denominator)
    }
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaInfo {
    pub width: u32,
    pub height: u32,
    pub frame_rate: Rational,
    pub time_base: Rational,
    pub start_tick: i64,
    pub duration_ticks: u64,
    pub alpha: bool,
    pub audio_channels: u16,
    pub audio_sample_rate: u32,
    /// Exact interpretation identity, e.g. primaries/transfer/matrix/range/ICC hash.
    pub colour: String,
}
impl MediaInfo {
    pub fn validate(&self) -> io::Result<()> {
        if self.width == 0
            || self.height == 0
            || !self.frame_rate.valid()
            || !self.time_base.valid()
            || self.duration_ticks == 0
            || self.colour.is_empty()
            || (self.audio_channels > 0 && self.audio_sample_rate == 0)
        {
            return Err(invalid("incomplete video metadata"));
        }
        Ok(())
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum RenditionKind {
    Proxy,
    Optimized,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Profile {
    pub width: u32,
    pub height: u32,
    pub codec: String,
    pub container: String,
}
impl Profile {
    pub fn validate(&self) -> io::Result<()> {
        if self.width == 0
            || self.height == 0
            || self.codec.is_empty()
            || self.container.is_empty()
            || !self.container.bytes().all(|b| b.is_ascii_alphanumeric())
        {
            return Err(invalid("invalid rendition profile"));
        }
        Ok(())
    }
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Artifact {
    pub path: PathBuf,
    pub fingerprint: [u8; 32],
    pub info: MediaInfo,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rendition {
    pub source: [u8; 32],
    pub profile: Profile,
    pub artifact: Artifact,
    pub online: bool,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaItem {
    pub id: String,
    pub original_identity: [u8; 32],
    pub authored_info: MediaInfo,
    pub original: Option<Artifact>,
    pub original_online: bool,
    pub renditions: BTreeMap<RenditionKind, Rendition>,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Availability {
    Original,
    ProxyOnly,
    OptimizedOnly,
    Offline,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MediaStatus {
    pub availability: Availability,
    pub proxy: Option<bool>,
    pub optimized: Option<bool>,
    pub export_warning: bool,
}
pub struct MediaCatalog {
    items: BTreeMap<String, MediaItem>,
}
impl MediaCatalog {
    pub fn new(project: String) -> io::Result<Self> {
        if project.is_empty() {
            return Err(invalid("empty project id"));
        }
        Ok(Self {
            items: BTreeMap::new(),
        })
    }
    /// Register offline/proxy-only records without inventing an original.
    pub fn register(&mut self, id: String, identity: [u8; 32], info: MediaInfo) -> io::Result<()> {
        info.validate()?;
        if id.is_empty() || self.items.contains_key(&id) {
            return Err(invalid("empty or duplicate media id"));
        }
        self.items.insert(
            id.clone(),
            MediaItem {
                id,
                original_identity: identity,
                authored_info: info,
                original: None,
                original_online: false,
                renditions: BTreeMap::new(),
            },
        );
        Ok(())
    }
    fn item(&mut self, id: &str) -> io::Result<&mut MediaItem> {
        self.items
            .get_mut(id)
            .ok_or_else(|| invalid("unknown media id"))
    }
    pub fn relink_original(&mut self, id: &str, artifact: Artifact) -> io::Result<()> {
        let item = self.item(id)?;
        if artifact.fingerprint != item.original_identity || artifact.info != item.authored_info {
            return Err(invalid("original relink identity/interpretation mismatch"));
        }
        item.original = Some(artifact);
        item.original_online = true;
        Ok(())
    }
    /// Migration/manual attach supplies original provenance even when offline.
    pub fn attach(
        &mut self,
        id: &str,
        kind: RenditionKind,
        rendition: Rendition,
    ) -> io::Result<Option<Rendition>> {
        let item = self.item(id)?;
        if rendition.source != item.original_identity {
            return Err(invalid("rendition source mismatch"));
        }
        validate_rendition(
            &item.authored_info,
            kind,
            &rendition.profile,
            &rendition.artifact.info,
        )?;
        Ok(item.renditions.insert(kind, rendition))
    }
    pub fn status(&self, id: &str) -> io::Result<MediaStatus> {
        let item = self.items.get(id).ok_or_else(|| invalid("unknown media"))?;
        let proxy = item.renditions.get(&RenditionKind::Proxy).map(|r| r.online);
        let optimized = item
            .renditions
            .get(&RenditionKind::Optimized)
            .map(|r| r.online);
        let availability = if item.original_online {
            Availability::Original
        } else if optimized == Some(true) {
            Availability::OptimizedOnly
        } else if proxy == Some(true) {
            Availability::ProxyOnly
        } else {
            Availability::Offline
        };
        Ok(MediaStatus {
            export_warning: !item.original_online,
            availability,
            proxy,
            optimized,
        })
    }
    /// Explicit preview selection; export defaults to the original and requires
    /// a separate user decision to use a derivative when the original is offline.
    pub fn resolve(&self, id: &str, preferred: Option<RenditionKind>) -> io::Result<&Artifact> {
        let item = self.items.get(id).ok_or_else(|| invalid("unknown media"))?;
        if let Some(kind) = preferred
            && let Some(r) = item.renditions.get(&kind).filter(|r| r.online)
        {
            return Ok(&r.artifact);
        }
        item.original
            .as_ref()
            .filter(|_| item.original_online)
            .ok_or_else(|| invalid("original media offline"))
    }
}

fn validate_rendition(
    original: &MediaInfo,
    kind: RenditionKind,
    profile: &Profile,
    output: &MediaInfo,
) -> io::Result<()> {
    profile.validate()?;
    output.validate()?;
    if output.width != profile.width
        || output.height != profile.height
        || (kind == RenditionKind::Optimized
            && (output.width != original.width || output.height != original.height))
        || !output.frame_rate.equivalent(original.frame_rate)
        || !output.time_base.equivalent(original.time_base)
        || output.start_tick != original.start_tick
        || output.duration_ticks != original.duration_ticks
        || output.alpha != original.alpha
        || output.audio_channels != original.audio_channels
        || output.audio_sample_rate != original.audio_sample_rate
        || output.colour != original.colour
    {
        return Err(invalid("rendition breaks authored timing, alpha, audio or colour"));
    }
    Ok(())
}
