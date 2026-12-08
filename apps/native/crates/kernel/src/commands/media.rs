//! Media sources and project assets (`assets`, asset folders).
//!
//! Ports media replacement (`legacy/assistant/media-management.ts`,
//! `manage_media`/`replace_media`), the library's asset operations
//! (`legacy/core/library.ts`, `asset-folders.ts`). Importing files (decode,
//! probe, store bytes) is the media lane's; the core only records the
//! asset entry it produces.

use pm_model::{Map, Value};

use super::{Cx, values};
use crate::project_io::MediaEntry;
use std::sync::Arc;

/// An owned source carried by the clipboard, shared until the target can save it.
#[derive(Clone, Debug)]
pub struct CopiedMedia(pub Arc<MediaEntry>);

impl PartialEq for CopiedMedia {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}
use crate::error::CommandError;

/// Media commands.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum MediaCommand {
    /// Point a media layer (`image`, `video`, `audio`) at another asset,
    /// keeping its timing, trim and transform. Label "Replace Media".
    Replace { layer_id: String, asset_id: String },
    /// Record an imported asset entry (`assets[id]`: name, kind, size,
    /// duration, ...). Label "Import".
    AddAsset { asset_id: String, asset: Value },
    /// Add a new asset and carry over its embedded source, if it has one,
    /// with the archive originals it lists (`native3dSources`, by their ids
    /// in the target).
    AddCopy {
        asset_id: String,
        asset: Value,
        media: Option<CopiedMedia>,
        originals: Vec<(String, CopiedMedia)>,
    },
    /// Remove media (`MediaImport.removeAsset`): the layers showing it go
    /// with it, as before (children parented to them are unparented). Label
    /// "Remove Media".
    RemoveAsset { asset_id: String },
    /// Rename an asset. Label "Rename Media".
    RenameAsset { asset_id: String, name: String },
    /// A mod's own data on a media asset (`ext.<mod id>`: ratings,
    /// keywords, favourites), as on a layer: each namespace replaced whole,
    /// `null` removes it; Powermove reads none of it. Label "Change Media".
    SetExt { asset_id: String, ext: Value },
    /// Set or clear an asset's Interpret Footage overrides (`interpret`).
    /// Label "Interpret Footage".
    SetInterpretation {
        asset_id: String,
        interpret: Option<Value>,
    },
    /// Move assets into a library folder (`None`: the root). Label "Move
    /// to Folder".
    SetAssetFolder {
        asset_ids: Vec<String>,
        folder: Option<String>,
    },
}

impl MediaCommand {
    pub fn label(&self) -> String {
        match self {
            MediaCommand::Replace { .. } => "Replace Media",
            MediaCommand::AddAsset { .. } => "Import",
            MediaCommand::AddCopy { .. } => "Paste",
            MediaCommand::RemoveAsset { .. } => "Remove Media",
            MediaCommand::RenameAsset { .. } => "Rename Media",
            MediaCommand::SetExt { .. } => "Change Media",
            MediaCommand::SetInterpretation { .. } => "Interpret Footage",
            MediaCommand::SetAssetFolder { .. } => "Move to Folder",
        }
        .to_owned()
    }

    pub(super) fn plan(&self, cx: &mut Cx<'_>) -> Result<(), CommandError> {
        match self {
            MediaCommand::AddCopy { asset_id, asset, .. } => {
                if cx.lookup(&["assets".into(), asset_id.as_str().into()]).is_some() {
                    return Err(CommandError::Invalid(format!("Asset id already exists: {asset_id}")));
                }
                MediaCommand::AddAsset { asset_id: asset_id.clone(), asset: asset.clone() }.plan(cx)
            }
            MediaCommand::Replace { layer_id, asset_id } => {
                let (loc, layer) = cx.layer_mut_checked(layer_id)?;
                if !matches!(
                    values::text(&layer, "type"),
                    Some("image" | "video" | "audio")
                ) {
                    return Err(CommandError::Invalid(
                        "Choose an image, video or audio layer".into(),
                    ));
                }
                if cx
                    .lookup(&["assets".into(), asset_id.as_str().into()])
                    .is_none()
                {
                    return Err(CommandError::Invalid("Media not found".into()));
                }
                let mut path = loc.path();
                path.extend(["d".into(), "asset".into()]);
                cx.set(path, values::s(asset_id))
            }
            MediaCommand::AddAsset { asset_id, asset } => {
                if asset.as_object().is_none() {
                    return Err(CommandError::Invalid(
                        "An asset entry must be an object".into(),
                    ));
                }
                if cx.lookup(&["assets".into()]).is_none() {
                    cx.set(vec!["assets".into()], Value::Object(Map::new()))?;
                }
                let mut entry = asset.clone();
                values::obj(&mut entry).insert("id", values::s(asset_id));
                cx.set(vec!["assets".into(), asset_id.as_str().into()], entry)
            }
            MediaCommand::RemoveAsset { asset_id } => remove_asset(cx, asset_id),
            MediaCommand::SetExt { asset_id, ext } => {
                let asset = vec!["assets".into(), asset_id.as_str().into()];
                if cx.lookup(&asset).is_none() {
                    return Err(CommandError::Invalid("Media not found".into()));
                }
                let Value::Object(spaces) = ext else {
                    return Err(CommandError::Invalid("ext is an object of mod namespaces".into()));
                };
                let mut root = asset.clone();
                root.push("ext".into());
                for (space, value) in spaces.iter() {
                    let name = space.to_string_lossy();
                    if name.is_empty() || name.len() > 64 {
                        return Err(CommandError::Invalid("An ext namespace is a mod id".into()));
                    }
                    let mut path = root.clone();
                    path.push(name.as_str().into());
                    if value.is_null() {
                        cx.remove(path)?;
                    } else {
                        if cx.lookup(&root).is_none() {
                            cx.set(root.clone(), Value::Object(Default::default()))?;
                        }
                        cx.set(path, value.clone())?;
                    }
                }
                Ok(())
            }
            MediaCommand::RenameAsset { asset_id, name } => {
                let path = vec!["assets".into(), asset_id.as_str().into(), "name".into()];
                if cx.lookup(&path[..2]).is_none() {
                    return Err(CommandError::Invalid("Media not found".into()));
                }
                let t = values::js_trim(name);
                if t.is_empty() {
                    return Ok(());
                }
                cx.set(path, values::s(t))
            }
            MediaCommand::SetInterpretation {
                asset_id,
                interpret,
            } => {
                let asset = vec!["assets".into(), asset_id.as_str().into()];
                if cx.lookup(&asset).is_none() {
                    return Err(CommandError::Invalid("Media not found".into()));
                }
                let mut path = asset;
                path.push("interpret".into());
                match interpret {
                    Some(value) if value.as_object().is_some() => cx.set(path, value.clone()),
                    Some(_) => Err(CommandError::Invalid(
                        "An interpretation must be an object".into(),
                    )),
                    None if cx.lookup(&path).is_some() => cx.remove(path),
                    None => Ok(()),
                }
            }
            MediaCommand::SetAssetFolder { asset_ids, folder } => {
                set_asset_folder(cx, asset_ids, folder.as_deref())
            }
        }
    }
}

pub(crate) fn copied_media(command: &crate::Command) -> Vec<MediaEntry> {
    let crate::Command::Media(MediaCommand::AddCopy { asset_id, media, originals, .. }) = command else {
        return vec![];
    };
    media
        .iter()
        .map(|source| (asset_id, source))
        .chain(originals.iter().map(|(id, source)| (id, source)))
        .map(|(id, source)| {
            let mut entry = (*source.0).clone();
            entry.id = id.as_str().into();
            entry
        })
        .collect()
}

/// `moveItems` for media: an unknown folder means the top level, and assets
/// already there or missing are left alone.
fn set_asset_folder(
    cx: &mut Cx<'_>,
    asset_ids: &[String],
    folder: Option<&str>,
) -> Result<(), CommandError> {
    let to = folder.filter(|id| {
        cx.lookup(&["assetFolders".into(), (*id).into()])
            .is_some_and(|f| f.to_value().as_object().is_some())
    });
    for id in asset_ids {
        let path = vec!["assets".into(), id.as_str().into(), "folder".into()];
        let Some(asset) = cx.lookup(&path[..2]).map(pm_model::Node::to_value) else {
            continue;
        };
        if asset.as_object().is_none() {
            continue;
        }
        let current = values::text(&asset, "folder").filter(|id| {
            cx.lookup(&["assetFolders".into(), (*id).into()])
                .is_some_and(|f| f.to_value().as_object().is_some())
        });
        if current == to {
            continue;
        }
        match to {
            Some(to) => cx.set(path, values::s(to))?,
            None => cx.remove(path)?,
        }
    }
    Ok(())
}

/// `layerAssetId(layer)`: the asset a media layer shows.
fn layer_asset(layer: &Value) -> Option<&str> {
    layer.get("d")?.get("asset")?.as_str()
}

/// `PM.MediaImport.removeAsset(project, id)`: layers showing the asset go
/// with it (children parented to them are unparented), then the entry.
fn remove_asset(cx: &mut Cx<'_>, asset_id: &str) -> Result<(), CommandError> {
    if cx.lookup(&["assets".into(), asset_id.into()]).is_none() {
        return Err(CommandError::Invalid("Media not found".into()));
    }
    let comps: Vec<String> = match cx.root().get("comps").map(pm_model::Node::kind) {
        Some(pm_model::NodeKind::Object(m)) => m
            .keys()
            .filter_map(|k| k.as_str().map(str::to_owned))
            .collect(),
        _ => Vec::new(),
    };
    for comp in comps {
        let layers = cx.layers(Some(&comp));
        let doomed: Vec<String> = layers
            .iter()
            .filter(|l| layer_asset(l) == Some(asset_id))
            .filter_map(|l| values::text(l, "id").map(str::to_owned))
            .collect();
        if doomed.is_empty() {
            continue;
        }
        let next: Vec<Value> = layers
            .into_iter()
            .filter(|l| !values::text(l, "id").is_some_and(|i| doomed.iter().any(|d| d == i)))
            .map(|mut l| {
                if values::text(&l, "parent").is_some_and(|p| doomed.iter().any(|d| d == p)) {
                    values::obj(&mut l).insert("parent", Value::Null);
                }
                l
            })
            .collect();
        super::layers::write_layers(cx, Some(&comp), next)?;
    }
    cx.remove(vec!["assets".into(), asset_id.into()])
}
