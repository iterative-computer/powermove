//! The media of an export as another machine opens it: the person's own file
//! where every machine reads it alike, and one made here where only a Mac
//! does.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use pm_export::render::ExportJob;
use pm_media::image::{self, ImageFormat, sequence};
use pm_media::interpret::Interpretation;
use pm_render::media::ProbeIssue;
use pm_vector::render::svg::SvgDocument;

use super::{File, Locked, Media, Refusal, name};
use crate::Stop;
use crate::contract::{Asset, Hash, Sequence, leads_away, limits, write_new};
use crate::reading::Reading;

#[derive(Default)]
pub struct Ready {
    pub assets: BTreeMap<String, Asset>,
    /// The person's own files that are sent, by hash.
    pub originals: BTreeMap<Hash, (std::path::PathBuf, File)>,
    pub lengths: BTreeMap<Hash, u64>,
    pub refused: Vec<Refusal>,
}

/// One file of the person's, ready to be sent.
struct Sent {
    hash: Hash,
    length: u64,
    /// It was made here, and is in the folder.
    made: bool,
}

/// Gets every asset ready. Files that are made go into `files`.
pub fn ready(
    locked: &Locked,
    job: &ExportJob,
    files: &Path,
    cancel: &AtomicBool,
) -> Result<Ready, Stop> {
    let records = pm_eval::node::member(job.document.root(), "assets");
    let raw = read_raw(job);
    // One for each file: a sequence has as many as frames.
    let mut each = vec![];
    for (id, media) in &locked.media {
        let record = pm_eval::node::member(records, id);
        let interp = record.and_then(pm_render::footage::interpretation).unwrap_or_default();
        match media {
            Media::File(path) => each.push((id, path, interp)),
            Media::Sequence(_, frames) => {
                each.extend(frames.iter().map(|(_, path)| (id, path, interp.clone())));
            }
        }
    }
    let sent = pm_model::parallel::map(each.len(), |i| {
        let (id, path, interp) = &each[i];
        if cancel.load(Ordering::Relaxed) {
            return Err(Stop::Cancelled);
        }
        one(&locked.files[*path], path, interp, raw.contains(*id), files)
    });
    let mut sent = each.iter().zip(sent);
    let mut out = Ready::default();
    for (id, media) in &locked.media {
        let count = match media {
            Media::File(_) => 1,
            Media::Sequence(_, frames) => frames.len(),
        };
        let mut hashes = vec![];
        for ((_, path, _), sent) in sent.by_ref().take(count) {
            let sent = match sent? {
                Ok(sent) => sent,
                Err(refusal) => {
                    out.refused.push(refusal);
                    continue;
                }
            };
            if !sent.made {
                let original = ((*path).clone(), locked.files[*path].clone());
                out.originals.insert(sent.hash.clone(), original);
            }
            out.lengths.insert(sent.hash.clone(), sent.length);
            hashes.push(sent.hash);
        }
        if hashes.len() != count {
            continue;
        }
        let asset = match media {
            Media::File(path) => {
                let hash = hashes.remove(0);
                match reads(path, &hash, out.originals.contains_key(&hash), files) {
                    Ok(reads) => Asset::File { file: hash, reads },
                    Err(why) => {
                        let asset = name(path);
                        out.refused.push(Refusal::Media { asset, why });
                        continue;
                    }
                }
            }
            Media::Sequence(path, frames) => {
                let numbers = sequence::Manifest::read(path).ok().flatten();
                let numbers = numbers.ok_or_else(|| Stop::Changed(name(path)))?;
                Asset::Sequence(Sequence {
                    first: numbers.first,
                    last: numbers.last,
                    rate: numbers.rate,
                    frames: frames.iter().map(|(n, _)| *n).zip(hashes).collect(),
                })
            }
        };
        out.assets.insert(id.clone(), asset);
    }
    let total: u64 = out.lengths.values().sum();
    if total > limits::BYTES {
        let why = format!("its media is {} GB, and {} GB fit", total >> 30, limits::BYTES >> 30);
        out.refused.push(Refusal::TooLarge(why));
    }
    if out.lengths.len() > limits::FILES || out.assets.len() > limits::ASSETS {
        out.refused.push(Refusal::TooLarge("it has too many files".into()));
    }
    Ok(out)
}

/// The assets an effect (a LUT, an image) or a 3D object (a model, a texture)
/// reads by itself. It opens the file its own way, so the file goes as it is.
fn read_raw(job: &ExportJob) -> BTreeSet<String> {
    use pm_model::NodeKind;
    let mut out = BTreeSet::new();
    let mut look: Vec<_> = job.document.root().into_iter().collect();
    while let Some(node) = look.pop() {
        match node.kind() {
            NodeKind::Array(items) => look.extend(items.iter()),
            NodeKind::Object(map) => {
                for (key, value) in map.iter() {
                    if key.as_str() == Some("assetId")
                        && let Some(id) = pm_eval::node::string(Some(value))
                    {
                        out.insert(id.to_string_lossy());
                    }
                    // A 3D object names its textures by their ids alone.
                    if matches!(key.as_str(), Some("data" | "extrusion")) {
                        strings(value, &mut out);
                    }
                    look.push(value);
                }
            }
            _ => {}
        }
    }
    out
}

/// Every string in `node`: any of them may be an asset's id.
fn strings(node: &pm_model::Node, out: &mut BTreeSet<String>) {
    match node.kind() {
        pm_model::NodeKind::String(s) => _ = out.insert(s.to_string_lossy()),
        pm_model::NodeKind::Array(items) => items.iter().for_each(|item| strings(item, out)),
        pm_model::NodeKind::Object(map) => map.iter().for_each(|(_, item)| strings(item, out)),
        _ => {}
    }
}

/// The file at `path` for another machine, or why it can't have one.
fn one(
    file: &File,
    path: &Path,
    interp: &Interpretation,
    raw: bool,
    files: &Path,
) -> Result<Result<Sent, Refusal>, Stop> {
    let failed = |e: std::io::Error| Stop::Failed(format!("{}: {e}", name(path)));
    let refused = |why: String| Ok(Err(Refusal::Media { asset: name(path), why }));
    if leads_away(path) {
        return refused("it leads to other files".into());
    }
    let mut head = Vec::new();
    std::fs::File::open(path)
        .and_then(|file| file.take(4096).read_to_end(&mut head))
        .map_err(failed)?;
    let made = match image::sniff(&head) {
        ImageFormat::Svg => {
            let bytes = std::fs::read(path).map_err(failed)?;
            match SvgDocument::text_as_shapes(&bytes) {
                Ok(shapes) => shapes,
                Err(why) => {
                    let (asset, why) = (name(path), why.0);
                    return Ok(Err(Refusal::SvgText { asset, why }));
                }
            }
        }
        ImageFormat::Other => None,
        // A picture nothing reads here stops this Mac's export too.
        _ => match pm_render::media::opened_still(path, interp) {
            Ok(opened) => opened,
            Err(ProbeIssue::Unsupported(what)) => return refused(what.to_string()),
            Err(ProbeIssue::Unreadable(why)) => return refused(why),
        },
    };
    if made.is_some() && raw {
        return refused("an effect or a 3D object reads it, and only a Mac opens it".into());
    }
    Ok(Ok(match made {
        Some(bytes) => Sent {
            hash: write_new(files, &bytes).map_err(failed)?,
            length: bytes.len() as u64,
            made: true,
        },
        None => Sent {
            hash: file.hash.clone().expect("every file was read"),
            length: file.version.len,
            made: false,
        },
    }))
}

/// How this Mac reads the file as it is sent: under a name that says nothing.
fn reads(path: &Path, hash: &Hash, original: bool, files: &Path) -> Result<Reading, String> {
    if !original {
        return Reading::of(&files.join(hash.as_str()));
    }
    let link = crate::contract::part(files);
    std::path::absolute(path)
        .and_then(|path| std::os::unix::fs::symlink(path, &link))
        .map_err(|e| e.to_string())?;
    let sent = Reading::of(&link);
    let _ = std::fs::remove_file(&link);
    let sent = sent?;
    if Reading::of(path)? != sent {
        return Err("it is read by its name".into());
    }
    Ok(sent)
}
